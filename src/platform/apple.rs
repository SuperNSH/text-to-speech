use std::{
    collections::HashMap,
    future::ready,
    panic::{AssertUnwindSafe, catch_unwind},
    ptr::NonNull,
    slice,
    sync::{
        Arc, Mutex, MutexGuard, OnceLock, PoisonError,
        mpsc::{Receiver, RecvTimeoutError, Sender, channel},
    },
    thread,
    time::{Duration, Instant},
};

use block2::RcBlock;
use objc2::{
    AllocAnyThread, DefinedClass, define_class, msg_send,
    rc::Retained,
    runtime::{AnyClass, AnyObject, ProtocolObject},
    sel,
};
#[cfg(not(target_os = "macos"))]
use objc2_avf_audio::{
    AVAudioSession, AVAudioSessionCategoryOptions, AVAudioSessionCategoryPlayback,
    AVAudioSessionCategorySoloAmbient, AVAudioSessionSetActiveOptions,
};
use objc2_avf_audio::{
    AVSpeechBoundary, AVSpeechSynthesisVoice, AVSpeechSynthesizer, AVSpeechSynthesizerDelegate,
    AVSpeechUtterance,
};
use objc2_foundation::{NSObject, NSObjectProtocol, NSRange, NSString};
use tokio::sync::oneshot;

use super::{line::Line, rate_multiplier};

use crate::{
    backend::{Backend, BackendFuture, EventSink},
    error::{ErrorKind, SpeechError},
    options::{Engine, UtteranceEvent, UtteranceEventKind, UtteranceId, Voice},
};

pub(crate) struct NativeBackend;

static RUNTIME: OnceLock<Result<Sender<Command>, SpeechError>> = OnceLock::new();

type Reply<T> = oneshot::Sender<Result<T, SpeechError>>;

enum Command {
    Advance,
    SynthesisDone,
    Speak {
        text: String,
        interrupt: bool,
        sink: EventSink,
        reply: Reply<u64>,
    },
    Stop {
        reply: Reply<()>,
    },
    Pause {
        reply: Reply<()>,
    },
    Resume {
        reply: Reply<()>,
    },
    IsSpeaking {
        reply: Reply<bool>,
    },
    Init {
        reply: Reply<()>,
    },
    Synthesize {
        text: String,
        reply: Reply<Vec<u8>>,
    },
    Voices {
        reply: Reply<Vec<Voice>>,
    },
    Languages {
        reply: Reply<Vec<String>>,
    },
    SetLanguage {
        tag: String,
        reply: Reply<()>,
    },
    SetVoice {
        id: String,
        reply: Reply<()>,
    },
    ClearVoice {
        reply: Reply<()>,
    },
    #[cfg(not(target_os = "macos"))]
    SetDucking {
        on: bool,
        reply: Reply<()>,
    },
    #[cfg(not(target_os = "macos"))]
    SetIgnoreSilentSwitch {
        on: bool,
        reply: Reply<()>,
    },
    SetRate {
        rate: f32,
        reply: Reply<()>,
    },
    SetPitch {
        pitch: f32,
        reply: Reply<()>,
    },
    SetVolume {
        volume: f32,
        reply: Reply<()>,
    },
    SetSilence {
        ms: u32,
        reply: Reply<()>,
    },
}

#[derive(Debug)]
enum DelegateEvent {
    Start(usize),
    Progress(usize, u64, u64),
    Finish(usize),
    Cancel(usize),
}

#[derive(Debug)]
struct DelegateIvars {
    events: Sender<DelegateEvent>,
}

define_class!(
    #[derive(Debug)]
    #[unsafe(super(NSObject))]
    #[name = "NSHTTSSpeechSynthesizerDelegate"]
    #[ivars = DelegateIvars]
    struct Delegate;

    unsafe impl NSObjectProtocol for Delegate {}

    unsafe impl AVSpeechSynthesizerDelegate for Delegate {
        #[unsafe(method(speechSynthesizer:didStartSpeechUtterance:))]
        fn did_start(&self, _synthesizer: &AVSpeechSynthesizer, utterance: &AVSpeechUtterance) {
            let _ = self
                .ivars()
                .events
                .send(DelegateEvent::Start(address(utterance)));
        }

        #[unsafe(method(speechSynthesizer:willSpeakRangeOfSpeechString:utterance:))]
        fn will_speak_range(
            &self,
            _synthesizer: &AVSpeechSynthesizer,
            character_range: NSRange,
            utterance: &AVSpeechUtterance,
        ) {
            let _ = self.ivars().events.send(DelegateEvent::Progress(
                address(utterance),
                character_range.location as u64,
                character_range.length as u64,
            ));
        }

        #[unsafe(method(speechSynthesizer:didFinishSpeechUtterance:))]
        fn did_finish(&self, _synthesizer: &AVSpeechSynthesizer, utterance: &AVSpeechUtterance) {
            let _ = self
                .ivars()
                .events
                .send(DelegateEvent::Finish(address(utterance)));
        }

        #[unsafe(method(speechSynthesizer:didCancelSpeechUtterance:))]
        fn did_cancel(&self, _synthesizer: &AVSpeechSynthesizer, utterance: &AVSpeechUtterance) {
            let _ = self
                .ivars()
                .events
                .send(DelegateEvent::Cancel(address(utterance)));
        }
    }
);

type Registry = Mutex<HashMap<usize, Active>>;

struct Active {
    id: u64,
    sink: Arc<Mutex<EventSink>>,
    settled: bool,
    _utterance: PinnedUtterance,
}

struct PinnedUtterance {
    _utterance: Retained<AVSpeechUtterance>,
}

// SAFETY: only the reference count crosses threads — ObjC's final release may run on any
unsafe impl Send for PinnedUtterance {}

struct Parameters {
    language: Option<String>,
    voice_id: Option<String>,
    rate: f32,
    pitch: f32,
    volume: f32,
    silence_ms: u32,
}

impl Parameters {
    fn new() -> Self {
        Self {
            language: None,
            voice_id: None,
            rate: 0.5,
            pitch: 1.0,
            volume: 1.0,
            silence_ms: 0,
        }
    }
}

struct Pending {
    id: u64,
    text: String,
    sink: EventSink,
}

struct Runtime {
    synth: Retained<AVSpeechSynthesizer>,
    _delegate: Retained<Delegate>,
    params: Parameters,
    queue: Line<Pending>,
    next_id: u64,
    registry: Arc<Registry>,
    synthesizing: bool,
    commands: Sender<Command>,
    #[cfg(not(target_os = "macos"))]
    audio: AudioSession,
}

#[cfg(not(target_os = "macos"))]
#[derive(Default)]
struct AudioSession {
    ducking: bool,
    ignore_silent: bool,
    configured: bool,
    active: bool,
}

#[cfg(not(target_os = "macos"))]
impl AudioSession {
    fn apply(&mut self) -> Result<(), SpeechError> {
        let wanted = self.ducking || self.ignore_silent;
        if !wanted && !self.configured {
            return Ok(());
        }
        // SAFETY: framework constants, present on every target that has an audio session.
        let category = unsafe {
            if wanted {
                AVAudioSessionCategoryPlayback
            } else {
                AVAudioSessionCategorySoloAmbient
            }
        }
        .ok_or_else(|| SpeechError::new(ErrorKind::NotAvailable))?;
        let options = if self.ducking {
            AVAudioSessionCategoryOptions::DuckOthers
        } else {
            AVAudioSessionCategoryOptions::empty()
        };
        if !wanted {
            self.release();
        }
        // SAFETY: the shared session is thread-safe and the category is a framework constant.
        unsafe {
            AVAudioSession::sharedInstance().setCategory_withOptions_error(category, options)
        }
        .map_err(|error| SpeechError::new(ErrorKind::Backend).with_status(error.code() as i64))?;
        self.configured = wanted;
        Ok(())
    }

    fn hold(&mut self) {
        if self.configured && !self.active {
            // SAFETY: the shared session is thread-safe.
            self.active = unsafe { AVAudioSession::sharedInstance().setActive_error(true) }.is_ok();
        }
    }

    fn release(&mut self) {
        if self.active {
            // SAFETY: the shared session is thread-safe.
            let _ = unsafe {
                AVAudioSession::sharedInstance().setActive_withOptions_error(
                    false,
                    AVAudioSessionSetActiveOptions::NotifyOthersOnDeactivation,
                )
            };
            self.active = false;
        }
    }
}

#[cfg_attr(test, derive(Debug, PartialEq))]
enum Chunk {
    F32 {
        channels: u16,
        rate: u32,
        samples: Vec<f32>,
    },
    I16 {
        channels: u16,
        rate: u32,
        samples: Vec<i16>,
    },
    Done,
    Unsupported,
}

const COMMON_FORMAT_FLOAT32: isize = 1;
const COMMON_FORMAT_INT16: isize = 3;

const SYNTHESIS_START_TIMEOUT: Duration = Duration::from_secs(10);
const SYNTHESIS_CHUNK_TIMEOUT: Duration = Duration::from_secs(30);

impl NativeBackend {
    fn commands() -> Result<&'static Sender<Command>, SpeechError> {
        match RUNTIME.get_or_init(start_runtime) {
            Ok(commands) => Ok(commands),
            Err(error) => Err(error.clone()),
        }
    }

    async fn request<T>(build: impl FnOnce(Reply<T>) -> Command) -> Result<T, SpeechError> {
        Self::ask(Self::commands()?, build).await
    }

    async fn ask<T>(
        commands: &Sender<Command>,
        build: impl FnOnce(Reply<T>) -> Command,
    ) -> Result<T, SpeechError> {
        let (reply, answered) = oneshot::channel();
        commands.send(build(reply)).map_err(service_gone)?;
        answered.await.map_err(service_gone)?
    }
}

impl Backend for NativeBackend {
    fn init(&self) -> BackendFuture<'_, Result<(), SpeechError>> {
        Box::pin(NativeBackend::request(|reply| Command::Init { reply }))
    }

    fn is_available(&self) -> BackendFuture<'_, Result<bool, SpeechError>> {
        Box::pin(ready(Ok(synthesizer_class().is_some())))
    }

    fn speak(
        &self,
        text: &str,
        interrupt: bool,
        on_event: EventSink,
    ) -> BackendFuture<'_, Result<Option<u64>, SpeechError>> {
        let text = text.to_owned();
        Box::pin(async move {
            NativeBackend::request(move |reply| Command::Speak {
                text,
                interrupt,
                sink: on_event,
                reply,
            })
            .await
            .map(Some)
        })
    }

    fn stop(&self) -> BackendFuture<'_, Result<(), SpeechError>> {
        Box::pin(NativeBackend::request(|reply| Command::Stop { reply }))
    }

    fn pause(&self) -> BackendFuture<'_, Result<(), SpeechError>> {
        Box::pin(NativeBackend::request(|reply| Command::Pause { reply }))
    }

    fn resume(&self) -> BackendFuture<'_, Result<(), SpeechError>> {
        Box::pin(NativeBackend::request(|reply| Command::Resume { reply }))
    }

    fn is_speaking(&self) -> BackendFuture<'_, Result<bool, SpeechError>> {
        Box::pin(NativeBackend::request(|reply| Command::IsSpeaking {
            reply,
        }))
    }

    fn synthesize(&self, text: &str) -> BackendFuture<'_, Result<Vec<u8>, SpeechError>> {
        let text = text.to_owned();
        Box::pin(async move {
            NativeBackend::request(move |reply| Command::Synthesize { text, reply }).await
        })
    }

    fn voices(&self) -> BackendFuture<'_, Result<Vec<Voice>, SpeechError>> {
        Box::pin(NativeBackend::request(|reply| Command::Voices { reply }))
    }

    fn engines(&self) -> BackendFuture<'_, Result<Vec<Engine>, SpeechError>> {
        Box::pin(ready(Ok(vec![engine()])))
    }

    fn languages(&self) -> BackendFuture<'_, Result<Vec<String>, SpeechError>> {
        Box::pin(NativeBackend::request(|reply| Command::Languages { reply }))
    }

    fn max_speech_input_length(&self) -> BackendFuture<'_, Result<Option<usize>, SpeechError>> {
        Box::pin(ready(Ok(None)))
    }

    fn set_language(&self, tag: &str) -> BackendFuture<'_, Result<(), SpeechError>> {
        let tag = tag.to_owned();
        Box::pin(async move {
            NativeBackend::request(move |reply| Command::SetLanguage { tag, reply }).await
        })
    }

    fn set_voice(&self, id: &str) -> BackendFuture<'_, Result<(), SpeechError>> {
        let id = id.to_owned();
        Box::pin(async move {
            NativeBackend::request(move |reply| Command::SetVoice { id, reply }).await
        })
    }

    fn set_rate(&self, rate: f32) -> BackendFuture<'_, Result<(), SpeechError>> {
        Box::pin(NativeBackend::request(move |reply| Command::SetRate {
            rate,
            reply,
        }))
    }

    fn set_pitch(&self, pitch: f32) -> BackendFuture<'_, Result<(), SpeechError>> {
        Box::pin(NativeBackend::request(move |reply| Command::SetPitch {
            pitch,
            reply,
        }))
    }

    fn set_volume(&self, volume: f32) -> BackendFuture<'_, Result<(), SpeechError>> {
        Box::pin(NativeBackend::request(move |reply| Command::SetVolume {
            volume,
            reply,
        }))
    }

    fn set_silence(&self, ms: u32) -> BackendFuture<'_, Result<(), SpeechError>> {
        Box::pin(NativeBackend::request(move |reply| Command::SetSilence {
            ms,
            reply,
        }))
    }

    fn clear_voice(&self) -> BackendFuture<'_, Result<(), SpeechError>> {
        Box::pin(NativeBackend::request(|reply| Command::ClearVoice {
            reply,
        }))
    }

    #[cfg(not(target_os = "macos"))]
    fn set_ducking(&self, on: bool) -> BackendFuture<'_, Result<(), SpeechError>> {
        Box::pin(NativeBackend::request(move |reply| Command::SetDucking {
            on,
            reply,
        }))
    }

    #[cfg(not(target_os = "macos"))]
    fn set_ignore_silent_switch(&self, on: bool) -> BackendFuture<'_, Result<(), SpeechError>> {
        Box::pin(NativeBackend::request(move |reply| {
            Command::SetIgnoreSilentSwitch { on, reply }
        }))
    }
}

fn synthesizer_class() -> Option<&'static AnyClass> {
    AnyClass::get(c"AVSpeechSynthesizer")
}

fn service_gone<E>(_: E) -> SpeechError {
    SpeechError::new(ErrorKind::Backend)
}

fn start_runtime() -> Result<Sender<Command>, SpeechError> {
    if synthesizer_class().is_none() {
        return Err(SpeechError::new(ErrorKind::NotAvailable));
    }
    let (commands, inbox) = channel();
    let (events, reported) = channel();
    let registry: Arc<Registry> = Arc::new(Mutex::new(HashMap::new()));
    let advance = commands.clone();
    let dispatched = Arc::clone(&registry);
    thread::Builder::new()
        .name("nsh-tts-events".into())
        .spawn(move || dispatch(reported, dispatched, advance))
        .map_err(service_gone)?;
    let answering = commands.clone();
    thread::Builder::new()
        .name("nsh-tts-avfoundation".into())
        .spawn(move || run(inbox, events, registry, answering))
        .map_err(service_gone)?;
    Ok(commands)
}

fn run(
    inbox: Receiver<Command>,
    events: Sender<DelegateEvent>,
    registry: Arc<Registry>,
    commands: Sender<Command>,
) {
    let mut runtime = Runtime::new(events, registry, commands);
    loop {
        let heard = match runtime.queue.due() {
            Some(due) => inbox.recv_timeout(due.saturating_duration_since(Instant::now())),
            None => inbox.recv().map_err(|_| RecvTimeoutError::Disconnected),
        };
        match heard {
            Ok(command) => runtime.handle(command),
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => return,
        }
        runtime.elapse(Instant::now());
    }
}

impl Runtime {
    fn new(
        events: Sender<DelegateEvent>,
        registry: Arc<Registry>,
        commands: Sender<Command>,
    ) -> Self {
        // SAFETY: all ObjC here stays on this thread, and each call is thread-safe on its own.
        unsafe {
            let synth = AVSpeechSynthesizer::new();
            let delegate = Delegate::alloc().set_ivars(DelegateIvars { events });
            let delegate: Retained<Delegate> = msg_send![super(delegate), init];
            synth.setDelegate(Some(ProtocolObject::from_ref(&*delegate)));
            Self {
                synth,
                _delegate: delegate,
                params: Parameters::new(),
                queue: Line::new(),
                next_id: 1,
                registry,
                synthesizing: false,
                commands,
                #[cfg(not(target_os = "macos"))]
                audio: AudioSession::default(),
            }
        }
    }

    fn handle(&mut self, command: Command) {
        match command {
            Command::Advance => self.advance(),
            Command::SynthesisDone => self.synthesizing = false,
            Command::Speak {
                text,
                interrupt,
                sink,
                reply,
            } => {
                let id = self.next_id;
                self.next_id += 1;
                let pending = Pending { id, text, sink };
                if interrupt {
                    self.halt();
                    if let Some(held) = self.queue.cut() {
                        cancel_sink(&held.sink, held.id);
                    }
                    self.feed(pending);
                } else {
                    let speaking = self.busy();
                    if let Some(pending) = self.queue.join(pending, speaking) {
                        self.feed(pending);
                    }
                }
                let _ = reply.send(Ok(id));
            }
            Command::Stop { reply } => {
                self.halt();
                for pending in self.queue.drain() {
                    cancel_sink(&pending.sink, pending.id);
                }
                self.rest();
                let _ = reply.send(Ok(()));
            }
            Command::Pause { reply } => {
                // SAFETY: the synthesizer is paused on the thread that owns it.
                let paused = self.queue.pause()
                    || unsafe {
                        self.synth
                            .pauseSpeakingAtBoundary(AVSpeechBoundary::Immediate)
                    };
                let _ = reply.send(pause_answer(paused));
            }
            Command::Resume { reply } => {
                // SAFETY: the synthesizer is resumed on the thread that owns it.
                let resumed =
                    self.queue.resume(Instant::now()) || unsafe { self.synth.continueSpeaking() };
                let _ = reply.send(pause_answer(resumed));
            }
            Command::IsSpeaking { reply } => {
                let speaking = self.busy() || !self.queue.is_empty();
                let _ = reply.send(Ok(speaking));
            }
            Command::Init { reply } => {
                // SAFETY: a class-method query, safe from any thread.
                let _ = reply.send(init_answer(&unsafe { system_voices() }));
            }
            Command::Synthesize { text, reply } => {
                self.start_synthesis(&text, reply);
            }
            Command::Voices { reply } => {
                // SAFETY: a class-method query, safe from any thread.
                let _ = reply.send(Ok(unsafe { system_voices() }));
            }
            Command::Languages { reply } => {
                // SAFETY: a class-method query, safe from any thread.
                let voices = unsafe { system_voices() };
                let _ = reply.send(Ok(languages_of(&voices)));
            }
            Command::SetLanguage { tag, reply } => {
                // SAFETY: a class-method query, safe from any thread.
                let answer = match unsafe {
                    AVSpeechSynthesisVoice::voiceWithLanguage(Some(&NSString::from_str(&tag)))
                } {
                    Some(_) => {
                        self.params.language = Some(tag);
                        self.params.voice_id = None;
                        Ok(())
                    }
                    None => Err(SpeechError::new(ErrorKind::LanguageNotSupported)),
                };
                let _ = reply.send(answer);
            }
            Command::SetVoice { id, reply } => {
                // SAFETY: a class-method query, safe from any thread.
                let answer = match unsafe {
                    AVSpeechSynthesisVoice::voiceWithIdentifier(&NSString::from_str(&id))
                } {
                    Some(_) => {
                        self.params.voice_id = Some(id);
                        Ok(())
                    }
                    None => Err(SpeechError::new(ErrorKind::VoiceNotFound)),
                };
                let _ = reply.send(answer);
            }
            Command::ClearVoice { reply } => {
                self.params.voice_id = None;
                let _ = reply.send(Ok(()));
            }
            #[cfg(not(target_os = "macos"))]
            Command::SetDucking { on, reply } => {
                self.audio.ducking = on;
                let _ = reply.send(self.audio.apply());
            }
            #[cfg(not(target_os = "macos"))]
            Command::SetIgnoreSilentSwitch { on, reply } => {
                self.audio.ignore_silent = on;
                let _ = reply.send(self.audio.apply());
            }
            Command::SetRate { rate, reply } => {
                self.params.rate = rate;
                let _ = reply.send(Ok(()));
            }
            Command::SetPitch { pitch, reply } => {
                self.params.pitch = pitch;
                let _ = reply.send(Ok(()));
            }
            Command::SetVolume { volume, reply } => {
                self.params.volume = volume;
                let _ = reply.send(Ok(()));
            }
            Command::SetSilence { ms, reply } => {
                self.params.silence_ms = ms;
                let _ = reply.send(Ok(()));
            }
        }
    }

    fn advance(&mut self) {
        if self.busy() || self.queue.holds() {
            return;
        }
        match self.queue.pop() {
            Some(pending) => self.feed(pending),
            None => self.rest(),
        }
    }

    fn busy(&self) -> bool {
        lock(&self.registry).values().any(|active| !active.settled)
    }

    fn halt(&mut self) {
        // SAFETY: the synthesizer is stopped on the thread that owns it.
        unsafe {
            self.synth
                .stopSpeakingAtBoundary(AVSpeechBoundary::Immediate)
        };
        let cancelled: Vec<_> = lock(&self.registry)
            .values_mut()
            .filter(|active| !active.settled)
            .map(|active| {
                active.settled = true;
                (active.id, Arc::clone(&active.sink))
            })
            .collect();
        for (id, sink) in cancelled {
            run_sink(
                &sink,
                UtteranceEvent {
                    utterance_id: id,
                    kind: UtteranceEventKind::Cancel,
                },
            );
        }
    }

    fn rest(&mut self) {
        #[cfg(not(target_os = "macos"))]
        self.audio.release();
    }

    fn feed(&mut self, pending: Pending) {
        let silence = Duration::from_millis(self.params.silence_ms.into());
        if let Some(pending) = self.queue.lead(pending, silence, Instant::now()) {
            self.utter(pending);
        }
    }

    fn elapse(&mut self, now: Instant) {
        if let Some(pending) = self.queue.elapsed(now) {
            self.utter(pending);
        }
    }

    fn utter(&mut self, pending: Pending) {
        // SAFETY: the utterance is built and spoken on this thread.
        let utterance = unsafe { build_utterance(&self.params, &pending.text) };
        let address = std::ptr::from_ref(&*utterance) as usize;
        let Pending { id, sink, .. } = pending;
        #[cfg(not(target_os = "macos"))]
        self.audio.hold();
        lock(&self.registry).insert(
            address,
            Active {
                id,
                sink: Arc::new(Mutex::new(sink)),
                settled: false,
                _utterance: PinnedUtterance {
                    _utterance: utterance.clone(),
                },
            },
        );
        // SAFETY: speakUtterance runs on the thread that owns the synthesizer.
        unsafe { self.synth.speakUtterance(&utterance) };
    }

    fn start_synthesis(&mut self, text: &str, reply: Reply<Vec<u8>>) {
        let capable = self
            .synth
            .respondsToSelector(sel!(writeUtterance:toBufferCallback:));
        if let Some(error) = synthesis_refusal(capable, self.synthesizing) {
            let _ = reply.send(Err(error));
            return;
        }
        self.synthesizing = true;
        // SAFETY: the utterance is built on this thread.
        let utterance = unsafe { build_utterance(&self.params, text) };
        let (chunks, assembled) = channel();
        let block = chunk_block(chunks);
        let synth: &AVSpeechSynthesizer = &self.synth;
        // SAFETY: the selector was checked above, and AVFoundation copies the block for the
        unsafe {
            let _: () = msg_send![
                synth,
                writeUtterance: &*utterance,
                toBufferCallback: RcBlock::as_ptr(&block)
            ];
        }
        let done = self.commands.clone();
        let started = thread::Builder::new()
            .name("nsh-tts-synthesis".into())
            .spawn(move || settle_synthesis(&assembled, reply, done));
        if started.is_err() {
            self.synthesizing = false;
        }
    }
}

fn dispatch(events: Receiver<DelegateEvent>, registry: Arc<Registry>, commands: Sender<Command>) {
    for event in events {
        let terminal = match event {
            DelegateEvent::Start(address) => {
                deliver(&registry, address, UtteranceEventKind::Start, false);
                false
            }
            DelegateEvent::Progress(address, location, length) => {
                deliver(
                    &registry,
                    address,
                    UtteranceEventKind::Progress { location, length },
                    false,
                );
                false
            }
            DelegateEvent::Finish(address) => {
                deliver(&registry, address, UtteranceEventKind::Finish, true);
                true
            }
            DelegateEvent::Cancel(address) => {
                deliver(&registry, address, UtteranceEventKind::Cancel, true);
                true
            }
        };
        if terminal {
            let _ = commands.send(Command::Advance);
        }
    }
}

fn deliver(registry: &Registry, address: usize, kind: UtteranceEventKind, terminal: bool) {
    let found = {
        let mut entries = lock(registry);
        match terminal {
            true => entries
                .remove(&address)
                .filter(|active| !active.settled)
                .map(|active| (active.id, active.sink)),
            false => entries
                .get(&address)
                .filter(|active| !active.settled)
                .map(|active| (active.id, Arc::clone(&active.sink))),
        }
    };
    if let Some((id, sink)) = found {
        run_sink(
            &sink,
            UtteranceEvent {
                utterance_id: id,
                kind,
            },
        );
    }
}

fn run_sink(sink: &Mutex<EventSink>, event: UtteranceEvent) {
    let sink = lock(sink);
    let _ = catch_unwind(AssertUnwindSafe(|| sink(event)));
}

fn cancel_sink(sink: &EventSink, id: UtteranceId) {
    let _ = catch_unwind(AssertUnwindSafe(|| {
        sink(UtteranceEvent {
            utterance_id: id,
            kind: UtteranceEventKind::Cancel,
        })
    }));
}

fn address(utterance: &AVSpeechUtterance) -> usize {
    std::ptr::from_ref(utterance) as usize
}

fn lock<T>(held: &Mutex<T>) -> MutexGuard<'_, T> {
    held.lock().unwrap_or_else(PoisonError::into_inner)
}

#[cfg(test)]
pub(crate) fn test_turn() -> MutexGuard<'static, ()> {
    static TURN: Mutex<()> = Mutex::new(());
    TURN.lock().unwrap_or_else(PoisonError::into_inner)
}

fn init_answer(voices: &[Voice]) -> Result<(), SpeechError> {
    if voices.is_empty() {
        Err(SpeechError::new(ErrorKind::EngineMissing))
    } else {
        Ok(())
    }
}

fn pause_answer(accepted: bool) -> Result<(), SpeechError> {
    if accepted {
        Ok(())
    } else {
        Err(SpeechError::new(ErrorKind::NotSpeaking))
    }
}

fn synthesis_refusal(capable: bool, gathering: bool) -> Option<SpeechError> {
    if !capable {
        return Some(SpeechError::new(ErrorKind::NotAvailable));
    }
    if gathering {
        return Some(SpeechError::new(ErrorKind::Busy));
    }
    None
}

// why: AVSpeechUtterance.rate is not linear in speed; these are speeds measured on standard voices
const AV_RATE_CURVE: [(f32, f32); 8] = [
    (0.5, 0.0),
    (0.77, 0.25),
    (1.0, 0.5),
    (1.59, 0.6),
    (1.96, 0.66),
    (2.11, 0.7),
    (2.81, 0.8),
    (4.04, 1.0),
];

fn av_rate(rate: f32) -> f32 {
    let speed = rate_multiplier(rate);
    let [(mut slower, mut low), ..] = AV_RATE_CURVE;
    if speed <= slower {
        return low;
    }
    for (faster, high) in AV_RATE_CURVE {
        if speed <= faster {
            return low + (speed - slower) / (faster - slower) * (high - low);
        }
        (slower, low) = (faster, high);
    }
    low
}

fn av_pitch(pitch: f32) -> f32 {
    pitch.clamp(0.5, 2.0)
}

fn av_volume(volume: f32) -> f32 {
    volume.clamp(0.0, 1.0)
}

fn voice_from_system(id: &str, name: &str, language: &str) -> Voice {
    Voice {
        id: id.to_owned(),
        name: name.to_owned(),
        language: language.to_owned(),
        network_required: false,
        installed: true,
    }
}

fn languages_of(voices: &[Voice]) -> Vec<String> {
    let mut tags: Vec<String> = voices.iter().map(|voice| voice.language.clone()).collect();
    tags.sort();
    tags.dedup();
    tags
}

fn engine() -> Engine {
    Engine {
        name: "com.apple.avspeechsynthesis".to_owned(),
        label: "AVSpeechSynthesizer".to_owned(),
        default: true,
    }
}

unsafe fn system_voices() -> Vec<Voice> {
    // SAFETY: see the safety note on the function.
    unsafe { AVSpeechSynthesisVoice::speechVoices() }
        .iter()
        .map(|voice| {
            // SAFETY: getters on a valid voice object.
            let id = unsafe { voice.identifier() }.to_string();
            let name = unsafe { voice.name() }.to_string();
            let language = unsafe { voice.language() }.to_string();
            voice_from_system(&id, &name, &language)
        })
        .collect()
}

unsafe fn build_utterance(params: &Parameters, text: &str) -> Retained<AVSpeechUtterance> {
    // SAFETY: see the safety note on the function.
    unsafe {
        let ns_text = NSString::from_str(text);
        let utterance = AVSpeechUtterance::initWithString(AVSpeechUtterance::alloc(), &ns_text);
        utterance.setRate(av_rate(params.rate));
        utterance.setPitchMultiplier(av_pitch(params.pitch));
        utterance.setVolume(av_volume(params.volume));
        let voice = params
            .voice_id
            .as_deref()
            .and_then(|id| AVSpeechSynthesisVoice::voiceWithIdentifier(&NSString::from_str(id)))
            .or_else(|| {
                params.language.as_deref().and_then(|tag| {
                    AVSpeechSynthesisVoice::voiceWithLanguage(Some(&NSString::from_str(tag)))
                })
            });
        if let Some(voice) = voice {
            utterance.setVoice(Some(&voice));
        }
        utterance
    }
}

fn chunk_block(chunks: Sender<Chunk>) -> RcBlock<dyn Fn(NonNull<AnyObject>)> {
    RcBlock::new(move |buffer: NonNull<AnyObject>| {
        // SAFETY: the buffer is valid for the call, and read_chunk checks its class.
        let chunk = unsafe { read_chunk(buffer.as_ref()) };
        let _ = chunks.send(chunk);
    })
}

unsafe fn read_chunk(buffer: &AnyObject) -> Chunk {
    // SAFETY: selectors and types match the AVAudioPCMBuffer interface; a missing class or a
    unsafe {
        let Some(pcm) = AnyClass::get(c"AVAudioPCMBuffer") else {
            return Chunk::Unsupported;
        };
        let is_pcm: bool = msg_send![buffer, isKindOfClass: pcm];
        if !is_pcm {
            return Chunk::Unsupported;
        }
        let frames: u32 = msg_send![buffer, frameLength];
        if frames == 0 {
            return Chunk::Done;
        }
        let format: Retained<AnyObject> = msg_send![buffer, format];
        let rate: f64 = msg_send![&*format, sampleRate];
        let channels: u32 = msg_send![&*format, channelCount];
        let common: isize = msg_send![&*format, commonFormat];
        let stride: usize = msg_send![buffer, stride];
        if !(0.0..=1_000_000.0).contains(&rate) || channels > u32::from(u16::MAX) {
            return Chunk::Unsupported;
        }
        let rate = rate as u32;
        let channels = channels as u16;
        match common {
            COMMON_FORMAT_FLOAT32 => {
                let data: *mut NonNull<f32> = msg_send![buffer, floatChannelData];
                if data.is_null() {
                    return Chunk::Unsupported;
                }
                let samples = gather(data, channels.into(), frames as usize, stride);
                Chunk::F32 {
                    channels,
                    rate,
                    samples,
                }
            }
            COMMON_FORMAT_INT16 => {
                let data: *mut NonNull<i16> = msg_send![buffer, int16ChannelData];
                if data.is_null() {
                    return Chunk::Unsupported;
                }
                let samples = gather(data, channels.into(), frames as usize, stride);
                Chunk::I16 {
                    channels,
                    rate,
                    samples,
                }
            }
            _ => Chunk::Unsupported,
        }
    }
}

unsafe fn gather<T: Copy>(
    data: *mut NonNull<T>,
    channels: usize,
    frames: usize,
    stride: usize,
) -> Vec<T> {
    // SAFETY: see the safety note on the function.
    unsafe {
        let pointers = slice::from_raw_parts(data, channels);
        let mut samples = Vec::with_capacity(frames * pointers.len());
        for frame in 0..frames {
            for pointer in pointers {
                samples.push(*pointer.as_ptr().add(frame * stride));
            }
        }
        samples
    }
}

#[derive(Default)]
struct Pcm {
    channels: u16,
    rate: u32,
    samples: Vec<i16>,
}

impl Pcm {
    fn push_f32(&mut self, channels: u16, rate: u32, samples: &[f32]) -> Result<(), SpeechError> {
        self.set_format(channels, rate)?;
        self.samples
            .extend(samples.iter().map(|sample| quantize(*sample)));
        Ok(())
    }

    fn push_i16(&mut self, channels: u16, rate: u32, samples: &[i16]) -> Result<(), SpeechError> {
        self.set_format(channels, rate)?;
        self.samples.extend_from_slice(samples);
        Ok(())
    }

    fn set_format(&mut self, channels: u16, rate: u32) -> Result<(), SpeechError> {
        if channels == 0 || rate == 0 {
            return Err(failed_synthesis());
        }
        if self.samples.is_empty() && self.rate == 0 {
            self.channels = channels;
            self.rate = rate;
        } else if self.channels != channels || self.rate != rate {
            return Err(failed_synthesis());
        }
        Ok(())
    }

    fn wav(&self) -> Result<Vec<u8>, SpeechError> {
        if self.samples.is_empty() {
            return Err(failed_synthesis());
        }
        Ok(encode_wav(&self.samples, self.channels, self.rate))
    }
}

fn failed_synthesis() -> SpeechError {
    SpeechError::new(ErrorKind::SynthesisFailed)
}

fn assemble(chunks: &Receiver<Chunk>) -> Result<Vec<u8>, SpeechError> {
    let mut pcm = Pcm::default();
    let mut wait = SYNTHESIS_START_TIMEOUT;
    loop {
        let chunk = chunks
            .recv_timeout(wait)
            .map_err(|_| SpeechError::new(ErrorKind::Backend))?;
        wait = SYNTHESIS_CHUNK_TIMEOUT;
        match chunk {
            Chunk::Done => return pcm.wav(),
            Chunk::Unsupported => return Err(failed_synthesis()),
            Chunk::F32 {
                channels,
                rate,
                samples,
            } => pcm.push_f32(channels, rate, &samples)?,
            Chunk::I16 {
                channels,
                rate,
                samples,
            } => pcm.push_i16(channels, rate, &samples)?,
        }
    }
}

fn settle_synthesis(chunks: &Receiver<Chunk>, reply: Reply<Vec<u8>>, done: Sender<Command>) {
    let _free_slot = SynthesisDoneGuard(done);
    let _ = reply.send(assemble(chunks));
}

struct SynthesisDoneGuard(Sender<Command>);

impl Drop for SynthesisDoneGuard {
    fn drop(&mut self) {
        let _ = self.0.send(Command::SynthesisDone);
    }
}

fn quantize(sample: f32) -> i16 {
    (sample.clamp(-1.0, 1.0) * 32767.0) as i16
}

fn encode_wav(samples: &[i16], channels: u16, sample_rate: u32) -> Vec<u8> {
    let data_len = (samples.len() as u32) * 2;
    let block_align = channels * 2;
    let byte_rate = sample_rate * u32::from(block_align);
    let mut wav = Vec::with_capacity(44 + data_len as usize);
    wav.extend_from_slice(b"RIFF");
    wav.extend_from_slice(&(36 + data_len).to_le_bytes());
    wav.extend_from_slice(b"WAVE");
    wav.extend_from_slice(b"fmt ");
    wav.extend_from_slice(&16u32.to_le_bytes());
    wav.extend_from_slice(&1u16.to_le_bytes());
    wav.extend_from_slice(&channels.to_le_bytes());
    wav.extend_from_slice(&sample_rate.to_le_bytes());
    wav.extend_from_slice(&byte_rate.to_le_bytes());
    wav.extend_from_slice(&block_align.to_le_bytes());
    wav.extend_from_slice(&16u16.to_le_bytes());
    wav.extend_from_slice(b"data");
    wav.extend_from_slice(&data_len.to_le_bytes());
    for sample in samples {
        wav.extend_from_slice(&sample.to_le_bytes());
    }
    wav
}

#[cfg(test)]
mod tests {
    use std::{future::Future, sync::mpsc};

    use objc2_avf_audio::{AVAudioCommonFormat, AVAudioFormat, AVAudioPCMBuffer};
    use tokio::time::timeout;

    use super::*;

    const CALL_BOUND: Duration = Duration::from_secs(45);

    fn my_turn() -> MutexGuard<'static, ()> {
        super::test_turn()
    }

    fn drive<T>(future: impl Future<Output = T>) -> T {
        tokio::runtime::Builder::new_current_thread()
            .enable_time()
            .build()
            .unwrap()
            .block_on(async {
                timeout(CALL_BOUND, future)
                    .await
                    .expect("the call settled in time")
            })
    }

    #[test]
    fn speech_rate_follows_the_shared_speed_curve() {
        let near = |rate: f32, wanted: f32| {
            let got = av_rate(rate);
            assert!((got - wanted).abs() < 0.001, "rate {rate} gave {got}");
        };
        near(-1.0, 0.0);
        near(0.0, 0.0);
        near(0.5, 0.5);
        near(1.0, 0.831);
        near(2.0, 1.0);
    }

    #[cfg(not(target_os = "macos"))]
    #[test]
    fn ducking_and_the_silent_switch_choose_the_audio_category() {
        let _turn = my_turn();
        // SAFETY: the shared session and its category constants are read on this thread.
        let (session, playback, solo) = unsafe {
            (
                AVAudioSession::sharedInstance(),
                AVAudioSessionCategoryPlayback.unwrap().to_string(),
                AVAudioSessionCategorySoloAmbient.unwrap().to_string(),
            )
        };
        let state = || {
            // SAFETY: getters on the shared session.
            unsafe {
                (
                    session.category().to_string(),
                    session
                        .categoryOptions()
                        .contains(AVAudioSessionCategoryOptions::DuckOthers),
                )
            }
        };
        let mut audio = AudioSession {
            ignore_silent: true,
            ..AudioSession::default()
        };
        audio.apply().unwrap();
        assert_eq!(state(), (playback.clone(), false));
        audio.ducking = true;
        audio.apply().unwrap();
        assert_eq!(state(), (playback, true));
        audio.ducking = false;
        audio.ignore_silent = false;
        audio.apply().unwrap();
        assert_eq!(state(), (solo, false));
    }

    #[test]
    fn out_of_range_params_clamp_to_avfoundation() {
        assert_eq!(av_pitch(0.1), 0.5);
        assert_eq!(av_pitch(1.0), 1.0);
        assert_eq!(av_pitch(2.5), 2.0);
        assert_eq!(av_volume(-1.0), 0.0);
        assert_eq!(av_volume(0.25), 0.25);
        assert_eq!(av_volume(1.5), 1.0);
    }

    #[test]
    fn listed_voices_are_installed_and_offline() {
        let voice = voice_from_system("com.apple.voice.siri.Ava", "Ava", "en-US");
        assert!(voice.installed);
        assert!(!voice.network_required);
        assert_eq!(voice.language, "en-US");
    }

    #[test]
    fn languages_dedup_and_sort() {
        let voices = [
            voice_from_system("b", "B", "fr-FR"),
            voice_from_system("a", "A", "en-US"),
            voice_from_system("c", "C", "en-US"),
        ];
        assert_eq!(languages_of(&voices), ["en-US", "fr-FR"]);
    }

    #[test]
    fn apple_reports_the_one_engine() {
        let engine = engine();
        assert!(engine.default);
        assert_eq!(engine.label, "AVSpeechSynthesizer");
    }

    #[test]
    fn wav_bytes_carry_a_16_bit_pcm_header() {
        let wav = encode_wav(&[0, -1], 1, 22050);
        assert_eq!(&wav[0..4], b"RIFF");
        assert_eq!(&wav[8..12], b"WAVE");
        assert_eq!(&wav[12..16], b"fmt ");
        assert_eq!(&wav[36..40], b"data");
        assert_eq!(wav.len(), 48);
        let word = |from: usize| u32::from_le_bytes(wav[from..from + 4].try_into().unwrap());
        let half = |from: usize| u16::from_le_bytes(wav[from..from + 2].try_into().unwrap());
        assert_eq!(word(4), 36 + 4);
        assert_eq!(half(20), 1);
        assert_eq!(half(22), 1);
        assert_eq!(word(24), 22050);
        assert_eq!(word(28), 22050 * 2);
        assert_eq!(half(32), 2);
        assert_eq!(half(34), 16);
        assert_eq!(word(40), 4);
    }

    #[test]
    fn floats_quantize_inside_the_16_bit_range() {
        assert_eq!(quantize(0.0), 0);
        assert_eq!(quantize(0.5), 16383);
        assert_eq!(quantize(2.0), 32767);
        assert_eq!(quantize(-2.0), -32767);
    }

    #[test]
    fn pcm_rejects_empty_and_mismatched_audio() {
        let mut pcm = Pcm::default();
        assert!(pcm.wav().is_err());
        pcm.push_f32(1, 22050, &[0.5]).unwrap();
        assert!(pcm.push_f32(2, 22050, &[0.5, -0.5]).is_err());
        assert!(pcm.push_i16(1, 44100, &[1]).is_err());
    }

    #[test]
    fn pcm_keeps_int16_samples_untouched() {
        let mut pcm = Pcm::default();
        pcm.push_i16(2, 44100, &[-32768, 32767]).unwrap();
        let wav = pcm.wav().unwrap();
        assert_eq!(wav.len(), 44 + 4);
        assert_eq!(&wav[44..46], &(-32768i16).to_le_bytes());
        assert_eq!(&wav[46..48], &32767i16.to_le_bytes());
    }

    #[test]
    fn assemble_encodes_the_streamed_buffers() {
        let (chunks, assembled) = mpsc::channel();
        chunks
            .send(Chunk::F32 {
                channels: 1,
                rate: 22050,
                samples: vec![0.0, 1.0],
            })
            .unwrap();
        chunks
            .send(Chunk::F32 {
                channels: 1,
                rate: 22050,
                samples: vec![-1.0],
            })
            .unwrap();
        chunks.send(Chunk::Done).unwrap();
        drop(chunks);
        let wav = assemble(&assembled).unwrap();
        assert_eq!(wav.len(), 44 + 6);
        assert_eq!(&wav[44..46], &0i16.to_le_bytes());
    }

    #[test]
    fn assemble_reports_failed_and_stalled_writes() {
        let (chunks, assembled) = mpsc::channel();
        drop(chunks);
        assert_eq!(assemble(&assembled).unwrap_err().kind(), ErrorKind::Backend);
        let (chunks, assembled) = mpsc::channel();
        chunks.send(Chunk::Unsupported).unwrap();
        drop(chunks);
        assert_eq!(
            assemble(&assembled).unwrap_err().kind(),
            ErrorKind::SynthesisFailed
        );
    }

    #[test]
    fn a_settled_synthesis_answers_then_frees_the_slot() {
        let (chunks, assembled) = mpsc::channel();
        chunks
            .send(Chunk::I16 {
                channels: 1,
                rate: 22050,
                samples: vec![0, -1],
            })
            .unwrap();
        chunks.send(Chunk::Done).unwrap();
        drop(chunks);
        let (answer, mut answered) = oneshot::channel();
        let (commands, inbox) = channel();
        settle_synthesis(&assembled, answer, commands);
        assert_eq!(answered.try_recv().unwrap().unwrap().len(), 44 + 4);
        assert!(matches!(inbox.try_recv(), Ok(Command::SynthesisDone)));
    }

    #[test]
    fn the_done_guard_frees_the_slot_when_unwound() {
        let (commands, inbox) = channel();
        let blown = catch_unwind(AssertUnwindSafe(|| {
            let _free = SynthesisDoneGuard(commands);
            panic!("gather bug");
        }));
        assert!(blown.is_err());
        assert!(matches!(
            inbox.recv_timeout(Duration::from_secs(5)),
            Ok(Command::SynthesisDone)
        ));
    }

    #[test]
    #[cfg(debug_assertions)]
    fn a_panicking_gather_still_frees_the_slot_and_settles_the_caller() {
        let (chunks, assembled) = mpsc::channel();
        chunks
            .send(Chunk::I16 {
                channels: u16::MAX,
                rate: 22050,
                samples: vec![0],
            })
            .unwrap();
        chunks.send(Chunk::Done).unwrap();
        drop(chunks);
        let (answer, mut answered) = oneshot::channel();
        let (commands, inbox) = channel();
        let blown = catch_unwind(AssertUnwindSafe(|| {
            settle_synthesis(&assembled, answer, commands)
        }));
        assert!(
            blown.is_err(),
            "the overflow should have unwound the gather"
        );
        assert!(
            matches!(
                inbox.recv_timeout(Duration::from_secs(5)),
                Ok(Command::SynthesisDone)
            ),
            "the unwound gather must free the slot, or every later synthesize answers Busy"
        );
        assert_eq!(
            answered
                .try_recv()
                .map_err(service_gone)
                .unwrap_err()
                .kind(),
            ErrorKind::Backend
        );
    }

    #[test]
    fn terminal_events_reach_one_sink_once() {
        let registry: Registry = Mutex::new(HashMap::new());
        // SAFETY: an allocated utterance, never spoken; only its address is used.
        let utterance =
            unsafe { AVSpeechUtterance::speechUtteranceWithString(&NSString::from_str("x")) };
        let seen: Arc<Mutex<Vec<UtteranceEventKind>>> = Arc::new(Mutex::new(Vec::new()));
        let recorded = Arc::clone(&seen);
        let sink: EventSink = Box::new(move |event| recorded.lock().unwrap().push(event.kind));
        lock(&registry).insert(
            address(&utterance),
            Active {
                id: 3,
                sink: Arc::new(Mutex::new(sink)),
                settled: false,
                _utterance: PinnedUtterance {
                    _utterance: utterance.clone(),
                },
            },
        );
        deliver(
            &registry,
            address(&utterance),
            UtteranceEventKind::Start,
            false,
        );
        deliver(
            &registry,
            address(&utterance),
            UtteranceEventKind::Progress {
                location: 2,
                length: 5,
            },
            false,
        );
        deliver(
            &registry,
            address(&utterance),
            UtteranceEventKind::Finish,
            true,
        );
        deliver(
            &registry,
            address(&utterance),
            UtteranceEventKind::Cancel,
            true,
        );
        assert_eq!(
            *seen.lock().unwrap(),
            [
                UtteranceEventKind::Start,
                UtteranceEventKind::Progress {
                    location: 2,
                    length: 5
                },
                UtteranceEventKind::Finish,
            ]
        );
    }

    #[test]
    fn a_panicking_handler_does_not_stop_delivery() {
        let sink: Mutex<EventSink> = Mutex::new(Box::new(|_| panic!("handler bug")));
        let event = UtteranceEvent {
            utterance_id: 4,
            kind: UtteranceEventKind::Finish,
        };
        run_sink(&sink, event.clone());
        let seen = Arc::new(Mutex::new(false));
        let recorded = Arc::clone(&seen);
        *lock(&sink) = Box::new(move |_| *recorded.lock().unwrap() = true);
        run_sink(&sink, event);
        assert!(*seen.lock().unwrap());
    }

    #[test]
    fn unheld_pause_or_resume_reports_not_speaking() {
        assert!(pause_answer(true).is_ok());
        assert_eq!(
            pause_answer(false).unwrap_err().kind(),
            ErrorKind::NotSpeaking
        );
    }

    #[test]
    fn a_gathering_synthesis_refuses_a_second() {
        assert_eq!(synthesis_refusal(true, false), None);
        assert_eq!(
            synthesis_refusal(true, true),
            Some(SpeechError::new(ErrorKind::Busy))
        );
        assert_eq!(
            synthesis_refusal(false, true),
            Some(SpeechError::new(ErrorKind::NotAvailable))
        );
    }

    #[test]
    fn pcm_rejects_zero_channels_or_rate() {
        let mut pcm = Pcm::default();
        assert_eq!(
            pcm.push_i16(0, 22050, &[0]).unwrap_err().kind(),
            ErrorKind::SynthesisFailed
        );
        assert_eq!(
            pcm.push_f32(1, 0, &[0.0]).unwrap_err().kind(),
            ErrorKind::SynthesisFailed
        );
    }

    #[test]
    fn gather_interleaves_the_channels() {
        let left = [0.0f32, 1.0];
        let right = [-1.0f32, 0.5];
        let channels = [NonNull::from(&left[0]), NonNull::from(&right[0])];
        // SAFETY: two pointers to two readable samples each, stride 1, as AVAudioPCMBuffer
        let samples = unsafe { gather(NonNull::from(&channels[0]).as_ptr(), 2, 2, 1) };
        assert_eq!(samples, [0.0, -1.0, 1.0, 0.5]);
    }

    #[test]
    fn a_non_pcm_buffer_reads_as_unsupported() {
        let plain = NSString::from_str("not a buffer");
        // SAFETY: an upcast to the root object type is always valid; read_chunk checks the
        let object: Retained<AnyObject> = unsafe { Retained::cast_unchecked(plain) };
        assert!(matches!(unsafe { read_chunk(&object) }, Chunk::Unsupported));
    }

    #[test]
    fn the_dispatcher_delivers_events_and_advances_on_terminals() {
        let registry: Arc<Registry> = Arc::new(Mutex::new(HashMap::new()));
        let (events, reported) = channel();
        let (commands, inbox) = channel();
        // SAFETY: an allocated utterance, never spoken; only its address is used.
        let utterance =
            unsafe { AVSpeechUtterance::speechUtteranceWithString(&NSString::from_str("x")) };
        let seen: Arc<Mutex<Vec<UtteranceEventKind>>> = Arc::new(Mutex::new(Vec::new()));
        let recorded = Arc::clone(&seen);
        let sink: EventSink = Box::new(move |event| recorded.lock().unwrap().push(event.kind));
        lock(&registry).insert(
            address(&utterance),
            Active {
                id: 7,
                sink: Arc::new(Mutex::new(sink)),
                settled: false,
                _utterance: PinnedUtterance {
                    _utterance: utterance.clone(),
                },
            },
        );
        events
            .send(DelegateEvent::Start(address(&utterance)))
            .unwrap();
        events
            .send(DelegateEvent::Progress(address(&utterance), 1, 1))
            .unwrap();
        events
            .send(DelegateEvent::Finish(address(&utterance)))
            .unwrap();
        events
            .send(DelegateEvent::Cancel(address(&utterance)))
            .unwrap();
        drop(events);
        dispatch(reported, Arc::clone(&registry), commands);
        assert_eq!(
            *seen.lock().unwrap(),
            [
                UtteranceEventKind::Start,
                UtteranceEventKind::Progress {
                    location: 1,
                    length: 1
                },
                UtteranceEventKind::Finish,
            ]
        );
        assert!(matches!(inbox.try_recv(), Ok(Command::Advance)));
        assert!(matches!(inbox.try_recv(), Ok(Command::Advance)));
        assert!(lock(&registry).is_empty());
    }

    #[test]
    fn advance_on_an_idle_runtime_changes_nothing() {
        let _turn = my_turn();
        let (commands, _inbox) = channel();
        let (events, reported) = channel();
        drop(reported);
        let registry: Arc<Registry> = Arc::new(Mutex::new(HashMap::new()));
        let mut runtime = Runtime::new(events, registry, commands);
        runtime.handle(Command::Advance);
        let (reply, answered) = oneshot::channel();
        runtime.handle(Command::IsSpeaking { reply });
        assert!(!answered.blocking_recv().unwrap().unwrap());
    }

    #[test]
    fn an_empty_utterance_takes_the_speak_path_without_audio() {
        let _turn = my_turn();
        let (commands, _inbox) = channel();
        let (events, reported) = channel();
        drop(reported);
        let registry: Arc<Registry> = Arc::new(Mutex::new(HashMap::new()));
        let mut runtime = Runtime::new(events, Arc::clone(&registry), commands);
        let (reply, answered) = oneshot::channel();
        runtime.handle(Command::Speak {
            text: String::new(),
            interrupt: false,
            sink: Box::new(|_| ()),
            reply,
        });
        assert_eq!(answered.blocking_recv().unwrap().unwrap(), 1);
        assert_eq!(lock(&registry).len(), 1);
    }

    #[test]
    fn queries_answer_headlessly() {
        let _turn = my_turn();
        let backend = NativeBackend;
        assert_eq!(drive(backend.is_available()), Ok(true));
        assert_eq!(drive(backend.engines()), Ok(vec![engine()]));
        assert_eq!(drive(backend.max_speech_input_length()), Ok(None));
    }

    #[test]
    fn voices_list_installed_offline_system_voices() {
        let _turn = my_turn();
        for voice in drive(NativeBackend.voices()).unwrap() {
            assert!(voice.installed);
            assert!(!voice.network_required);
            assert!(!voice.id.is_empty());
        }
    }

    #[test]
    fn languages_match_the_listed_voices_exactly() {
        let _turn = my_turn();
        let voices = drive(NativeBackend.voices()).unwrap();
        assert_eq!(
            drive(NativeBackend.languages()).unwrap(),
            languages_of(&voices)
        );
    }

    #[test]
    fn init_answers_ready_where_the_system_has_voices() {
        let _turn = my_turn();
        let voices = drive(NativeBackend.voices()).unwrap();
        let expected = if voices.is_empty() {
            Err(ErrorKind::EngineMissing)
        } else {
            Ok(())
        };
        assert_eq!(
            drive(NativeBackend.init()).map_err(|error| error.kind()),
            expected
        );
    }

    #[test]
    fn numeric_setters_accept_their_values() {
        let _turn = my_turn();
        let backend = NativeBackend;
        assert_eq!(drive(backend.set_rate(0.25)), Ok(()));
        assert_eq!(drive(backend.set_pitch(1.5)), Ok(()));
        assert_eq!(drive(backend.set_volume(0.75)), Ok(()));
        assert_eq!(drive(backend.set_silence(250)), Ok(()));
    }

    #[test]
    fn unknown_tags_and_voices_are_refused() {
        let _turn = my_turn();
        let backend = NativeBackend;
        assert_eq!(
            drive(backend.set_language("no-such-language"))
                .unwrap_err()
                .kind(),
            ErrorKind::LanguageNotSupported
        );
        assert_eq!(
            drive(backend.set_voice("no.such.voice"))
                .unwrap_err()
                .kind(),
            ErrorKind::VoiceNotFound
        );
    }

    #[test]
    fn listed_voices_and_languages_set_cleanly() {
        let _turn = my_turn();
        let backend = NativeBackend;
        let voices = drive(backend.voices()).unwrap();
        let Some(voice) = voices.first() else {
            return;
        };
        assert_eq!(drive(backend.set_language(&voice.language)), Ok(()));
        assert_eq!(drive(backend.set_voice(&voice.id)), Ok(()));
    }

    #[test]
    fn idle_controls_settle_without_speaking() {
        let _turn = my_turn();
        let backend = NativeBackend;
        assert_eq!(drive(backend.is_speaking()), Ok(false));
        assert_eq!(drive(backend.stop()), Ok(()));
        assert_eq!(
            drive(backend.pause()).unwrap_err().kind(),
            ErrorKind::NotSpeaking
        );
        assert_eq!(
            drive(backend.resume()).unwrap_err().kind(),
            ErrorKind::NotSpeaking
        );
    }

    #[test]
    fn synthesize_settles_once_with_wav_or_a_coded_fault() {
        let _turn = my_turn();
        match drive(NativeBackend.synthesize("synthesized, not spoken")) {
            Ok(bytes) => {
                assert_eq!(&bytes[0..4], b"RIFF");
                assert_eq!(&bytes[8..12], b"WAVE");
                assert!(bytes.len() > 44, "the write produced no audio");
            }
            Err(error) => assert!(
                matches!(error.kind(), ErrorKind::Backend | ErrorKind::NotAvailable),
                "unexpected error: {error:?}"
            ),
        }
    }

    fn pcm_buffer(
        common: AVAudioCommonFormat,
        channels: u32,
        frames: u32,
    ) -> Retained<AVAudioPCMBuffer> {
        // SAFETY: the format is PCM, so the buffer init raises nothing, and the length set
        unsafe {
            let format = AVAudioFormat::initWithCommonFormat_sampleRate_channels_interleaved(
                AVAudioFormat::alloc(),
                common,
                22050.0,
                channels,
                false,
            )
            .expect("a PCM format");
            let buffer = AVAudioPCMBuffer::initWithPCMFormat_frameCapacity(
                AVAudioPCMBuffer::alloc(),
                &format,
                frames.max(1),
            )
            .expect("a PCM buffer");
            buffer.setFrameLength(frames);
            buffer
        }
    }

    fn as_object(buffer: &AVAudioPCMBuffer) -> &AnyObject {
        // SAFETY: every Objective-C object is a valid AnyObject.
        unsafe { &*std::ptr::from_ref(buffer).cast::<AnyObject>() }
    }

    unsafe fn fill_channel<T: Copy>(data: *mut NonNull<T>, channel: usize, samples: &[T]) {
        // SAFETY: see the safety note on the function.
        unsafe {
            let frames = (*data.add(channel)).as_ptr();
            for (frame, sample) in samples.iter().enumerate() {
                *frames.add(frame) = *sample;
            }
        }
    }

    #[test]
    fn a_float_buffer_reads_as_interleaved_f32() {
        let buffer = pcm_buffer(AVAudioCommonFormat::PCMFormatFloat32, 2, 2);
        // SAFETY: the buffer owns two channels of two writable float frames each.
        unsafe {
            let data = buffer.floatChannelData();
            fill_channel(data, 0, &[0.0f32, 1.0]);
            fill_channel(data, 1, &[-1.0f32, 0.5]);
        }
        let object = as_object(&buffer);
        // SAFETY: the buffer is a live AVAudioPCMBuffer.
        let chunk = unsafe { read_chunk(object) };
        let expected = Chunk::F32 {
            channels: 2,
            rate: 22050,
            samples: vec![0.0, -1.0, 1.0, 0.5],
        };
        assert_eq!(chunk, expected);
    }

    #[test]
    fn an_int16_buffer_reads_as_i16() {
        let buffer = pcm_buffer(AVAudioCommonFormat::PCMFormatInt16, 1, 3);
        // SAFETY: the buffer owns one channel of three writable int16 frames.
        unsafe { fill_channel(buffer.int16ChannelData(), 0, &[i16::MIN, i16::MAX, 7]) };
        let object = as_object(&buffer);
        // SAFETY: the buffer is a live AVAudioPCMBuffer.
        let chunk = unsafe { read_chunk(object) };
        let expected = Chunk::I16 {
            channels: 1,
            rate: 22050,
            samples: vec![i16::MIN, i16::MAX, 7],
        };
        assert_eq!(chunk, expected);
    }

    #[test]
    fn an_empty_buffer_ends_the_write_and_other_formats_are_unsupported() {
        let empty = pcm_buffer(AVAudioCommonFormat::PCMFormatFloat32, 1, 0);
        let object = as_object(&empty);
        // SAFETY: the buffer is a live AVAudioPCMBuffer.
        assert!(matches!(unsafe { read_chunk(object) }, Chunk::Done));
        let wide = pcm_buffer(AVAudioCommonFormat::PCMFormatInt32, 1, 1);
        let object = as_object(&wide);
        // SAFETY: the buffer is a live AVAudioPCMBuffer.
        assert!(matches!(unsafe { read_chunk(object) }, Chunk::Unsupported));
    }

    #[test]
    fn an_absurd_sample_rate_is_unsupported() {
        // SAFETY: plain allocations; the format is PCM, so the buffer init raises nothing.
        let buffer = unsafe {
            let format = AVAudioFormat::initWithCommonFormat_sampleRate_channels_interleaved(
                AVAudioFormat::alloc(),
                AVAudioCommonFormat::PCMFormatFloat32,
                2_000_000.0,
                1,
                false,
            )
            .expect("a PCM format");
            let buffer = AVAudioPCMBuffer::initWithPCMFormat_frameCapacity(
                AVAudioPCMBuffer::alloc(),
                &format,
                1,
            )
            .expect("a PCM buffer");
            buffer.setFrameLength(1);
            buffer
        };
        // SAFETY: the buffer is a live AVAudioPCMBuffer.
        let chunk = unsafe { read_chunk(as_object(&buffer)) };
        assert_eq!(chunk, Chunk::Unsupported);
    }

    #[test]
    fn a_voiceless_system_reports_the_engine_missing() {
        assert_eq!(
            init_answer(&[]).unwrap_err().kind(),
            ErrorKind::EngineMissing
        );
        assert_eq!(init_answer(&[voice_from_system("a", "A", "en-US")]), Ok(()));
    }

    #[test]
    fn a_vanished_voice_falls_back_to_the_language_voice() {
        // SAFETY: class-method queries and an utterance built and read on this thread.
        unsafe {
            if let Some(listed) = system_voices().first() {
                let mut params = Parameters::new();
                params.voice_id = Some("no.such.voice".to_owned());
                params.language = Some(listed.language.clone());
                let voice = build_utterance(&params, "").voice();
                let language = voice.map(|voice| voice.language().to_string());
                assert_eq!(language, Some(listed.language.clone()));
            }
        }
    }

    #[test]
    fn the_write_callback_turns_each_buffer_into_a_chunk() {
        let (chunks, assembled) = channel();
        let block = chunk_block(chunks);
        let audio = pcm_buffer(AVAudioCommonFormat::PCMFormatFloat32, 1, 2);
        // SAFETY: the buffer owns one channel of two writable float frames.
        unsafe { fill_channel(audio.floatChannelData(), 0, &[0.5f32, -0.5]) };
        let end = pcm_buffer(AVAudioCommonFormat::PCMFormatFloat32, 1, 0);
        for buffer in [&audio, &end] {
            let object = as_object(buffer);
            block.call((NonNull::from(object),));
        }
        drop(block);
        let wav = assemble(&assembled).unwrap();
        assert_eq!(wav.len(), 44 + 4);
        assert_eq!(&wav[44..46], &quantize(0.5).to_le_bytes());
        assert_eq!(&wav[46..48], &quantize(-0.5).to_le_bytes());
    }

    struct Rig {
        runtime: Runtime,
        registry: Arc<Registry>,
        reported: Receiver<DelegateEvent>,
        commands: Sender<Command>,
        inbox: Receiver<Command>,
        seen: Arc<Mutex<Vec<UtteranceEvent>>>,
    }

    impl Rig {
        fn new() -> Self {
            let (commands, inbox) = channel();
            let (events, reported) = channel();
            let registry: Arc<Registry> = Arc::new(Mutex::new(HashMap::new()));
            Self {
                runtime: Runtime::new(events, Arc::clone(&registry), commands.clone()),
                registry,
                reported,
                commands,
                inbox,
                seen: Arc::new(Mutex::new(Vec::new())),
            }
        }

        fn speak(&mut self, interrupt: bool) -> u64 {
            let seen = Arc::clone(&self.seen);
            let (reply, answered) = oneshot::channel();
            self.runtime.handle(Command::Speak {
                text: String::new(),
                interrupt,
                sink: Box::new(move |event| lock(&seen).push(event)),
                reply,
            });
            answered.blocking_recv().unwrap().unwrap()
        }

        fn report(&mut self, id: u64, event: fn(usize) -> DelegateEvent) {
            let utterance = lock(&self.registry)
                .values()
                .find(|active| active.id == id)
                .map(|active| active._utterance._utterance.clone())
                .expect("the utterance is registered while it speaks");
            let delegate: &Delegate = &self.runtime._delegate;
            let synth: &AVSpeechSynthesizer = &self.runtime.synth;
            // SAFETY: the delegate implements each selector with these argument types.
            unsafe {
                match event(0) {
                    DelegateEvent::Start(_) => {
                        let _: () = msg_send![
                            delegate,
                            speechSynthesizer: synth,
                            didStartSpeechUtterance: &*utterance
                        ];
                    }
                    DelegateEvent::Progress(..) => {
                        let _: () = msg_send![
                            delegate,
                            speechSynthesizer: synth,
                            willSpeakRangeOfSpeechString: NSRange::new(2, 5),
                            utterance: &*utterance
                        ];
                    }
                    DelegateEvent::Finish(_) => {
                        let _: () = msg_send![
                            delegate,
                            speechSynthesizer: synth,
                            didFinishSpeechUtterance: &*utterance
                        ];
                    }
                    DelegateEvent::Cancel(_) => {
                        let _: () = msg_send![
                            delegate,
                            speechSynthesizer: synth,
                            didCancelSpeechUtterance: &*utterance
                        ];
                    }
                }
            }
            let (forward, forwarded) = channel();
            for event in self.reported.try_iter() {
                forward.send(event).unwrap();
            }
            drop(forward);
            dispatch(forwarded, Arc::clone(&self.registry), self.commands.clone());
            for command in self.inbox.try_iter() {
                self.runtime.handle(command);
            }
        }

        fn is_speaking(&mut self) -> bool {
            let (reply, answered) = oneshot::channel();
            self.runtime.handle(Command::IsSpeaking { reply });
            answered.blocking_recv().unwrap().unwrap()
        }

        fn registered(&self) -> Vec<u64> {
            let mut ids: Vec<u64> = lock(&self.registry)
                .values()
                .filter(|active| !active.settled)
                .map(|active| active.id)
                .collect();
            ids.sort_unstable();
            ids
        }

        fn seen(&self) -> Vec<(u64, UtteranceEventKind)> {
            lock(&self.seen)
                .iter()
                .map(|event| (event.utterance_id, event.kind.clone()))
                .collect()
        }
    }

    fn progress(address: usize) -> DelegateEvent {
        DelegateEvent::Progress(address, 0, 0)
    }

    #[test]
    fn delegate_messages_carry_one_utterance_from_start_to_finish() {
        let mut rig = Rig::new();
        let id = rig.speak(false);
        rig.report(id, DelegateEvent::Start);
        rig.report(id, progress);
        assert_eq!(rig.registered(), [id]);
        rig.report(id, DelegateEvent::Finish);
        assert_eq!(
            rig.seen(),
            [
                (id, UtteranceEventKind::Start),
                (
                    id,
                    UtteranceEventKind::Progress {
                        location: 2,
                        length: 5
                    }
                ),
                (id, UtteranceEventKind::Finish),
            ]
        );
        assert!(rig.registered().is_empty());
        assert!(rig.runtime.queue.is_empty());
    }

    #[test]
    fn an_interrupt_cancels_the_running_utterance_and_jumps_the_queue() {
        let mut rig = Rig::new();
        let first = rig.speak(false);
        let second = rig.speak(false);
        let third = rig.speak(true);
        assert_eq!(rig.seen(), [(first, UtteranceEventKind::Cancel)]);
        assert_eq!(rig.runtime.queue.len(), 1);
        assert_eq!(rig.registered(), [third]);
        assert!(rig.is_speaking());
        rig.report(first, DelegateEvent::Cancel);
        assert_eq!(rig.registered(), [third]);
        rig.report(third, DelegateEvent::Start);
        rig.report(third, DelegateEvent::Finish);
        assert_eq!(rig.registered(), [second]);
        rig.report(second, DelegateEvent::Finish);
        assert_eq!(
            rig.seen(),
            [
                (first, UtteranceEventKind::Cancel),
                (third, UtteranceEventKind::Start),
                (third, UtteranceEventKind::Finish),
                (second, UtteranceEventKind::Finish),
            ]
        );
        assert!(rig.registered().is_empty());
        assert!(rig.runtime.queue.is_empty());
    }

    #[test]
    fn stop_cancels_the_running_utterance_and_drains_the_queue() {
        let mut rig = Rig::new();
        let running = rig.speak(false);
        let first = rig.speak(false);
        let second = rig.speak(false);
        let (reply, answered) = oneshot::channel();
        rig.runtime.handle(Command::Stop { reply });
        assert_eq!(answered.blocking_recv().unwrap(), Ok(()));
        assert!(
            rig.runtime.queue.is_empty(),
            "the queue is drained, not kept"
        );
        let cancelled = [
            (running, UtteranceEventKind::Cancel),
            (first, UtteranceEventKind::Cancel),
            (second, UtteranceEventKind::Cancel),
        ];
        assert_eq!(rig.seen(), cancelled);
        assert!(!rig.is_speaking());
        rig.report(running, DelegateEvent::Cancel);
        assert_eq!(rig.seen(), cancelled);
        assert!(lock(&rig.registry).is_empty());
    }

    const SILENCE: Duration = Duration::from_secs(3);

    impl Rig {
        fn silent() -> Self {
            let mut rig = Self::new();
            rig.runtime.params.silence_ms = 3000;
            rig
        }

        fn stop(&mut self) {
            let (reply, answered) = oneshot::channel();
            self.runtime.handle(Command::Stop { reply });
            assert_eq!(answered.blocking_recv().unwrap(), Ok(()));
        }

        fn pause(&mut self) -> Result<(), SpeechError> {
            let (reply, answered) = oneshot::channel();
            self.runtime.handle(Command::Pause { reply });
            answered.blocking_recv().unwrap()
        }

        fn resume(&mut self) -> Result<(), SpeechError> {
            let (reply, answered) = oneshot::channel();
            self.runtime.handle(Command::Resume { reply });
            answered.blocking_recv().unwrap()
        }

        fn outlast_the_silence(&mut self) {
            self.runtime.elapse(Instant::now() + SILENCE);
        }
    }

    #[test]
    fn a_silence_keeps_the_utterance_from_the_synthesizer_until_it_is_over() {
        let mut rig = Rig::silent();
        let first = rig.speak(false);
        let second = rig.speak(false);
        rig.runtime.elapse(Instant::now());
        assert!(rig.registered().is_empty());
        assert!(rig.is_speaking());
        rig.runtime.handle(Command::Advance);
        assert!(rig.registered().is_empty());
        rig.outlast_the_silence();
        assert_eq!(rig.registered(), [first]);
        rig.report(first, DelegateEvent::Finish);
        assert!(
            rig.registered().is_empty(),
            "the next one has a silence too"
        );
        rig.outlast_the_silence();
        assert_eq!(rig.registered(), [second]);
    }

    #[test]
    fn a_stop_during_the_silence_cancels_without_ever_speaking() {
        let mut rig = Rig::silent();
        let first = rig.speak(false);
        let second = rig.speak(false);
        rig.stop();
        rig.outlast_the_silence();
        assert!(rig.registered().is_empty());
        assert!(!rig.is_speaking());
        assert_eq!(
            rig.seen(),
            [
                (first, UtteranceEventKind::Cancel),
                (second, UtteranceEventKind::Cancel),
            ]
        );
    }

    #[test]
    fn an_interrupt_during_the_silence_cancels_the_held_utterance() {
        let mut rig = Rig::silent();
        let first = rig.speak(false);
        let second = rig.speak(true);
        assert_eq!(rig.seen(), [(first, UtteranceEventKind::Cancel)]);
        rig.outlast_the_silence();
        assert_eq!(rig.registered(), [second]);
    }

    #[test]
    fn a_pause_during_the_silence_holds_the_utterance_until_resume() {
        let mut rig = Rig::silent();
        let id = rig.speak(false);
        assert_eq!(rig.pause(), Ok(()));
        rig.outlast_the_silence();
        assert!(rig.registered().is_empty());
        assert!(rig.is_speaking());
        assert!(rig.seen().is_empty());
        assert_eq!(rig.resume(), Ok(()));
        rig.outlast_the_silence();
        assert_eq!(rig.registered(), [id]);
    }

    #[test]
    fn a_gathering_runtime_answers_busy_until_the_synthesis_is_done() {
        let mut rig = Rig::new();
        rig.runtime.synthesizing = true;
        let (reply, answered) = oneshot::channel();
        rig.runtime.handle(Command::Synthesize {
            text: String::new(),
            reply,
        });
        assert_eq!(
            answered.blocking_recv().unwrap().unwrap_err().kind(),
            ErrorKind::Busy
        );
        rig.runtime.handle(Command::SynthesisDone);
        assert!(!rig.runtime.synthesizing);
    }

    #[test]
    fn a_dead_runtime_settles_the_call_as_a_backend_fault() {
        let (commands, inbox) = channel();
        drop(inbox);
        assert_eq!(
            drive(NativeBackend::ask(&commands, |reply| Command::Stop {
                reply
            }))
            .unwrap_err()
            .kind(),
            ErrorKind::Backend
        );
        let (commands, inbox) = channel();
        let dying = thread::spawn(move || drop(inbox.recv()));
        assert_eq!(
            drive(NativeBackend::ask(&commands, |reply| Command::Stop {
                reply
            }))
            .unwrap_err()
            .kind(),
            ErrorKind::Backend
        );
        dying.join().unwrap();
    }

    #[test]
    fn speak_settles_with_the_utterance_id() {
        let _turn = my_turn();
        let id = drive(NativeBackend.speak("", false, Box::new(|_| ())))
            .unwrap()
            .expect("Apple numbers every utterance");
        assert!(id >= 1);
        drive(NativeBackend.stop()).unwrap();
    }
}
