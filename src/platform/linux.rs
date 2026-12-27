use std::{
    collections::VecDeque,
    env,
    fmt::Write as _,
    future::ready,
    io::{self, BufRead, BufReader, Write as _},
    mem,
    os::unix::net::UnixStream,
    panic::{self, AssertUnwindSafe},
    path::{Path, PathBuf},
    process,
    sync::{
        Arc, LazyLock, Mutex, MutexGuard, PoisonError,
        atomic::{AtomicBool, AtomicU64, Ordering},
        mpsc::{self, Receiver, RecvTimeoutError},
    },
    thread,
    time::{Duration, Instant},
};

use tokio::{sync::oneshot, time::timeout};

use super::{
    queue::{Play, Queue, Step},
    rate_multiplier,
};
use crate::{
    backend::{Backend, BackendFuture, EventSink},
    error::{ErrorKind, SpeechError},
    options::{Engine, UtteranceEventKind, UtteranceId, Voice},
};

const POLL_INTERVAL: Duration = Duration::from_millis(10);
const REPLY_LIMIT: Duration = Duration::from_secs(5);
const COMMAND_POLL: Duration = Duration::from_millis(1);
const CALL_TIMEOUT: Duration = Duration::from_secs(10);
const UTTERANCE_LIMIT: Duration = Duration::from_secs(60 * 60);
const SPAWN_ATTEMPTS: usize = 50;
const SPAWN_PAUSE: Duration = Duration::from_millis(100);
// why: speechd forgets a chosen synthesis voice only when a voice type is set
const DEFAULT_VOICE: &str = "SET self VOICE_TYPE MALE1";
const CANCEL: &str = "CANCEL self";
const COULD_NOT_SET_LANGUAGE: u16 = 302;
const COULD_NOT_SET_VOICE: u16 = 309;
const INDEX_MARK: u16 = 700;
const BEGIN: u16 = 701;
const END: u16 = 702;
const CANCELED: u16 = 703;

static NEXT_UTTERANCE: AtomicU64 = AtomicU64::new(1);

pub(crate) struct NativeBackend;

impl Backend for NativeBackend {
    fn init(&self) -> BackendFuture<'_, Result<(), SpeechError>> {
        Box::pin(async { session().await.map(|_| ()) })
    }

    fn is_available(&self) -> BackendFuture<'_, Result<bool, SpeechError>> {
        Box::pin(async {
            match session().await {
                Ok(_) => Ok(true),
                Err(error) if error.kind() == ErrorKind::NotAvailable => Ok(false),
                Err(error) => Err(error),
            }
        })
    }

    fn speak(
        &self,
        text: &str,
        interrupt: bool,
        on_event: EventSink,
    ) -> BackendFuture<'_, Result<Option<u64>, SpeechError>> {
        let text = text.to_owned();
        Box::pin(call(
            move |reply| Command::Speak {
                text,
                interrupt,
                sink: on_event,
                reply,
            },
            reply_id,
        ))
    }

    fn stop(&self) -> BackendFuture<'_, Result<(), SpeechError>> {
        Box::pin(call(|reply| Command::Stop { reply }, reply_done))
    }

    fn pause(&self) -> BackendFuture<'_, Result<(), SpeechError>> {
        Box::pin(call(|reply| Command::Pause { reply }, reply_done))
    }

    fn resume(&self) -> BackendFuture<'_, Result<(), SpeechError>> {
        Box::pin(call(|reply| Command::Resume { reply }, reply_done))
    }

    fn is_speaking(&self) -> BackendFuture<'_, Result<bool, SpeechError>> {
        Box::pin(call(|reply| Command::IsSpeaking { reply }, reply_flag))
    }

    fn synthesize(&self, _text: &str) -> BackendFuture<'_, Result<Vec<u8>, SpeechError>> {
        Box::pin(ready(Err(SpeechError::new(ErrorKind::NotAvailable))))
    }

    fn voices(&self) -> BackendFuture<'_, Result<Vec<Voice>, SpeechError>> {
        Box::pin(call(|reply| Command::Voices { reply }, reply_voices))
    }

    fn engines(&self) -> BackendFuture<'_, Result<Vec<Engine>, SpeechError>> {
        Box::pin(ready(Ok(vec![Engine {
            name: "speech-dispatcher".to_owned(),
            label: "Speech Dispatcher".to_owned(),
            default: true,
        }])))
    }

    fn languages(&self) -> BackendFuture<'_, Result<Vec<String>, SpeechError>> {
        Box::pin(async {
            let voices = call(|reply| Command::Voices { reply }, reply_voices).await?;
            Ok(languages_of(&voices))
        })
    }

    fn max_speech_input_length(&self) -> BackendFuture<'_, Result<Option<usize>, SpeechError>> {
        Box::pin(ready(Ok(None)))
    }

    fn set_language(&self, tag: &str) -> BackendFuture<'_, Result<(), SpeechError>> {
        let tag = tag.to_owned();
        Box::pin(call(
            move |reply| Command::SetLanguage { tag, reply },
            reply_done,
        ))
    }

    fn set_voice(&self, id: &str) -> BackendFuture<'_, Result<(), SpeechError>> {
        let id = id.to_owned();
        Box::pin(call(
            move |reply| Command::SetVoice { id, reply },
            reply_done,
        ))
    }

    fn set_rate(&self, rate: f32) -> BackendFuture<'_, Result<(), SpeechError>> {
        let value = ssip_rate(rate);
        Box::pin(call(
            move |reply| Command::SetRate { value, reply },
            reply_done,
        ))
    }

    fn set_pitch(&self, pitch: f32) -> BackendFuture<'_, Result<(), SpeechError>> {
        let value = ssip_pitch(pitch);
        Box::pin(call(
            move |reply| Command::SetPitch { value, reply },
            reply_done,
        ))
    }

    fn set_volume(&self, volume: f32) -> BackendFuture<'_, Result<(), SpeechError>> {
        let value = ssip_volume(volume);
        Box::pin(call(
            move |reply| Command::SetVolume { value, reply },
            reply_done,
        ))
    }

    fn set_silence(&self, ms: u32) -> BackendFuture<'_, Result<(), SpeechError>> {
        Box::pin(call(
            move |reply| Command::SetSilence { ms, reply },
            reply_done,
        ))
    }

    fn clear_voice(&self) -> BackendFuture<'_, Result<(), SpeechError>> {
        Box::pin(call(|reply| Command::ClearVoice { reply }, reply_done))
    }
}

async fn call<T: Send + 'static>(
    make: impl FnOnce(ReplySlot) -> Command,
    decode: fn(Reply) -> Result<T, SpeechError>,
) -> Result<T, SpeechError> {
    let link = session().await?;
    let (reply, answer) = oneshot::channel();
    link.commands
        .send(make(reply))
        .map_err(|_| SpeechError::new(ErrorKind::Backend))?;
    let answer = timeout(CALL_TIMEOUT, answer)
        .await
        .map_err(|_| SpeechError::new(ErrorKind::Backend))?
        .unwrap_or_else(|_| Err(SpeechError::new(ErrorKind::Backend)));
    answer.and_then(decode)
}

fn reply_id(reply: Reply) -> Result<Option<u64>, SpeechError> {
    match reply {
        Reply::Id(id) => Ok(Some(id)),
        _ => Err(SpeechError::new(ErrorKind::Backend)),
    }
}

fn reply_done(reply: Reply) -> Result<(), SpeechError> {
    match reply {
        Reply::Done => Ok(()),
        _ => Err(SpeechError::new(ErrorKind::Backend)),
    }
}

fn reply_flag(reply: Reply) -> Result<bool, SpeechError> {
    match reply {
        Reply::Flag(flag) => Ok(flag),
        _ => Err(SpeechError::new(ErrorKind::Backend)),
    }
}

fn reply_voices(reply: Reply) -> Result<Vec<Voice>, SpeechError> {
    match reply {
        Reply::Voices(voices) => Ok(voices),
        _ => Err(SpeechError::new(ErrorKind::Backend)),
    }
}

struct Link {
    id: u64,
    commands: mpsc::Sender<Command>,
    alive: Arc<AtomicBool>,
}

static LINK: LazyLock<Mutex<Option<Arc<Link>>>> = LazyLock::new(|| Mutex::new(None));
static NEXT_LINK_ID: AtomicU64 = AtomicU64::new(0);

fn lock_link() -> MutexGuard<'static, Option<Arc<Link>>> {
    LINK.lock().unwrap_or_else(PoisonError::into_inner)
}

async fn session() -> Result<Arc<Link>, SpeechError> {
    let installed = lock_link().clone();
    if let Some(link) = installed {
        if link.alive.load(Ordering::Acquire) {
            return Ok(link);
        }
        let mut current = lock_link();
        if current
            .as_ref()
            .is_some_and(|installed| Arc::ptr_eq(installed, &link))
        {
            *current = None;
        }
    }
    let id = NEXT_LINK_ID.fetch_add(1, Ordering::Relaxed);
    let (commands, mailbox) = mpsc::channel();
    let (ready, connected) = oneshot::channel();
    let alive = Arc::new(AtomicBool::new(true));
    thread::Builder::new()
        .name("nsh-speech-dispatcher".into())
        .spawn({
            let alive = Arc::clone(&alive);
            move || run(mailbox, ready, id, alive)
        })
        .map_err(|_| SpeechError::new(ErrorKind::Backend))?;
    let link = Arc::new(Link {
        id,
        commands,
        alive,
    });
    match timeout(CALL_TIMEOUT, connected).await {
        Ok(Ok(Ok(()))) => {}
        Ok(Ok(Err(error))) => return Err(error),
        Ok(Err(_)) | Err(_) => return Err(SpeechError::new(ErrorKind::Backend)),
    }
    let mut current = lock_link();
    if let Some(installed) = current.as_ref() {
        return Ok(Arc::clone(installed));
    }
    if !link.alive.load(Ordering::Acquire) {
        return Err(SpeechError::new(ErrorKind::Backend));
    }
    *current = Some(Arc::clone(&link));
    Ok(link)
}

fn deregister(link_id: u64) {
    let mut current = lock_link();
    if current.as_ref().is_some_and(|link| link.id == link_id) {
        *current = None;
    }
}

fn run(
    mailbox: Receiver<Command>,
    ready: oneshot::Sender<Result<(), SpeechError>>,
    link_id: u64,
    alive: Arc<AtomicBool>,
) {
    let mut session = match connect(None) {
        Ok(session) => session,
        Err(error) => {
            let _ = ready.send(Err(error));
            return;
        }
    };
    if ready.send(Ok(())).is_err() {
        return;
    }
    let _ = panic::catch_unwind(AssertUnwindSafe(|| serve(&mut session, &mailbox)));
    session.fail_all();
    alive.store(false, Ordering::Release);
    deregister(link_id);
}

fn serve(session: &mut Session, mailbox: &Receiver<Command>) {
    while !session.broken {
        match mailbox.recv_timeout(COMMAND_POLL) {
            Ok(command) => session.execute(command),
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => return,
        }
        match session.wire.read() {
            Ok(Some(message)) => session.heard.extend(notification_of(&message)),
            Ok(None) => {}
            Err(_) => return,
        }
        session.settle();
    }
}

fn socket_path() -> Option<PathBuf> {
    let runtime = env::var_os("XDG_RUNTIME_DIR")?;
    Some(PathBuf::from(runtime).join("speech-dispatcher/speechd.sock"))
}

fn open(socket: Option<&Path>) -> Result<Wire, SpeechError> {
    let unavailable = || SpeechError::new(ErrorKind::NotAvailable);
    let path = socket
        .map(Path::to_path_buf)
        .or_else(socket_path)
        .ok_or_else(unavailable)?;
    if let Ok(wire) = Wire::open(&path) {
        return Ok(wire);
    }
    process::Command::new("speech-dispatcher")
        .arg("--spawn")
        .output()
        .map_err(|_| unavailable())?;
    for _ in 0..SPAWN_ATTEMPTS {
        if let Ok(wire) = Wire::open(&path) {
            return Ok(wire);
        }
        thread::sleep(SPAWN_PAUSE);
    }
    Err(unavailable())
}

fn connect(socket: Option<&Path>) -> Result<Session, SpeechError> {
    let mut session = Session::new(open(socket)?);
    for request in [
        "SET self CLIENT_NAME nsh:nsh-text-to-speech:speech",
        "SET self PRIORITY message",
        "SET self SSML_MODE on",
        "SET self NOTIFICATION all on",
    ] {
        session.ask(request).map_err(Fault::into_error)?;
    }
    Ok(session)
}

#[derive(Debug, PartialEq, Eq)]
struct Message {
    code: u16,
    data: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Fault {
    Refused(u16),
    Broken,
}

impl Fault {
    fn into_error(self) -> SpeechError {
        let error = SpeechError::new(ErrorKind::Backend);
        match self {
            Self::Refused(code) => error.with_status(i64::from(code)),
            Self::Broken => error,
        }
    }
}

struct Wire {
    stream: BufReader<UnixStream>,
    line: Vec<u8>,
    data: Vec<String>,
}

impl Wire {
    fn open(path: &Path) -> io::Result<Self> {
        let stream = UnixStream::connect(path)?;
        stream.set_read_timeout(Some(POLL_INTERVAL))?;
        stream.set_write_timeout(Some(REPLY_LIMIT))?;
        Ok(Self {
            stream: BufReader::new(stream),
            line: Vec::new(),
            data: Vec::new(),
        })
    }

    fn write(&mut self, line: &str) -> io::Result<()> {
        self.stream
            .get_mut()
            .write_all(format!("{line}\r\n").as_bytes())
    }

    fn read(&mut self) -> io::Result<Option<Message>> {
        loop {
            match self.stream.read_until(b'\n', &mut self.line) {
                Ok(_) if self.line.ends_with(b"\n") => {}
                Ok(_) => return Err(io::ErrorKind::UnexpectedEof.into()),
                Err(error)
                    if matches!(
                        error.kind(),
                        io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
                    ) =>
                {
                    return Ok(None);
                }
                Err(error) => return Err(error),
            }
            let line = String::from_utf8_lossy(&self.line)
                .trim_end_matches(['\r', '\n'])
                .to_owned();
            self.line.clear();
            let code = line.get(..3).and_then(|code| code.parse().ok());
            let text = line.get(4..).unwrap_or_default();
            match (code, line.as_bytes().get(3)) {
                (Some(_), Some(b'-')) => self.data.push(text.to_owned()),
                (Some(code), Some(b' ')) => {
                    let data = mem::take(&mut self.data);
                    return Ok(Some(Message { code, data }));
                }
                _ => return Err(io::ErrorKind::InvalidData.into()),
            }
        }
    }
}

enum Command {
    Speak {
        text: String,
        interrupt: bool,
        sink: EventSink,
        reply: ReplySlot,
    },
    Stop {
        reply: ReplySlot,
    },
    Pause {
        reply: ReplySlot,
    },
    Resume {
        reply: ReplySlot,
    },
    IsSpeaking {
        reply: ReplySlot,
    },
    Voices {
        reply: ReplySlot,
    },
    SetLanguage {
        tag: String,
        reply: ReplySlot,
    },
    SetVoice {
        id: String,
        reply: ReplySlot,
    },
    ClearVoice {
        reply: ReplySlot,
    },
    SetRate {
        value: i8,
        reply: ReplySlot,
    },
    SetPitch {
        value: i8,
        reply: ReplySlot,
    },
    SetVolume {
        value: i8,
        reply: ReplySlot,
    },
    SetSilence {
        ms: u32,
        reply: ReplySlot,
    },
}

type ReplySlot = oneshot::Sender<Result<Reply, SpeechError>>;

enum Reply {
    Id(u64),
    Done,
    Flag(bool),
    Voices(Vec<Voice>),
}

struct Inflight {
    message: u64,
    ticket: u64,
    words: Vec<(u64, u64)>,
    expires: Instant,
}

struct Session {
    wire: Wire,
    queue: Queue,
    inflight: Option<Inflight>,
    delayed: Option<(Instant, Play)>,
    heard: VecDeque<(Notification, u64)>,
    silence: Duration,
    language: Option<String>,
    named_voice: bool,
    fault: Option<SpeechError>,
    broken: bool,
}

impl Session {
    fn new(wire: Wire) -> Self {
        Self {
            wire,
            queue: Queue::new(),
            inflight: None,
            delayed: None,
            heard: VecDeque::new(),
            silence: Duration::ZERO,
            language: None,
            named_voice: false,
            fault: None,
            broken: false,
        }
    }

    fn execute(&mut self, command: Command) {
        let (reply, answer) = match command {
            Command::Speak {
                text,
                interrupt,
                sink,
                reply,
            } => (reply, self.speak(text, interrupt, sink)),
            Command::Stop { reply } => (reply, self.stop()),
            Command::Pause { reply } => {
                let steps = self.queue.pause();
                (reply, self.follow(steps))
            }
            Command::Resume { reply } => {
                let steps = self.queue.resume();
                (reply, self.follow(steps))
            }
            Command::IsSpeaking { reply } => (reply, Ok(Reply::Flag(self.queue.is_speaking()))),
            Command::Voices { reply } => (reply, self.voices().map(Reply::Voices)),
            Command::SetLanguage { tag, reply } => (reply, self.set_language(tag)),
            Command::SetVoice { id, reply } => (reply, self.set_voice(id)),
            Command::ClearVoice { reply } => (reply, self.clear_voice()),
            Command::SetRate { value, reply } => (reply, self.set_parameter("RATE", value)),
            Command::SetPitch { value, reply } => (reply, self.set_parameter("PITCH", value)),
            Command::SetVolume { value, reply } => (reply, self.set_parameter("VOLUME", value)),
            Command::SetSilence { ms, reply } => {
                self.silence = Duration::from_millis(ms.into());
                (reply, Ok(Reply::Done))
            }
        };
        let _ = reply.send(answer);
    }

    fn speak(
        &mut self,
        text: String,
        interrupt: bool,
        sink: EventSink,
    ) -> Result<Reply, SpeechError> {
        let id = NEXT_UTTERANCE.fetch_add(1, Ordering::Relaxed);
        let steps = self.queue.speak(id, text, sink, interrupt);
        match self
            .apply(steps)
            .into_iter()
            .find(|(failed, _)| *failed == id)
        {
            Some((_, error)) => Err(error),
            None => Ok(Reply::Id(id)),
        }
    }

    fn stop(&mut self) -> Result<Reply, SpeechError> {
        self.fault = None;
        let steps = self.queue.stop();
        self.apply(steps);
        self.fault.take().map_or(Ok(Reply::Done), Err)
    }

    fn follow(&mut self, steps: Result<Vec<Step>, SpeechError>) -> Result<Reply, SpeechError> {
        self.fault = None;
        self.apply(steps?);
        self.fault.take().map_or(Ok(Reply::Done), Err)
    }

    fn apply(&mut self, steps: Vec<Step>) -> Vec<(UtteranceId, SpeechError)> {
        let mut failures = Vec::new();
        let mut steps = VecDeque::from(steps);
        while let Some(step) = steps.pop_front() {
            match step {
                Step::Emit(delivery) => {
                    if let UtteranceEventKind::Error(error) = &delivery.kind {
                        failures.push((delivery.id, error.clone()));
                    }
                    delivery.send();
                }
                Step::Halt => self.halt(),
                Step::Play(play) => {
                    if play.replaces {
                        self.halt();
                    }
                    if play.lead && !self.silence.is_zero() {
                        let play = Play {
                            lead: false,
                            replaces: false,
                            ..play
                        };
                        self.delayed = Some((Instant::now() + self.silence, play));
                    } else if let Err(fault) = self.submit(&play) {
                        let kind = UtteranceEventKind::Error(fault.into_error());
                        steps.extend(self.queue.ended(play.ticket, kind));
                    }
                }
            }
        }
        failures
    }

    fn halt(&mut self) {
        self.delayed = None;
        if self.inflight.take().is_some()
            && let Err(fault) = self.ask(CANCEL)
        {
            self.fault = Some(fault.into_error());
        }
    }

    fn submit(&mut self, play: &Play) -> Result<(), Fault> {
        let (ssml, words) = marked(&play.text);
        self.ask("SPEAK")?;
        let mut data = data_lines(&ssml).join("\r\n");
        data.push_str("\r\n.");
        let queued = self.ask(&data)?;
        let Some(message) = queued.data.first().and_then(|line| line.parse().ok()) else {
            self.broken = true;
            return Err(Fault::Broken);
        };
        self.inflight = Some(Inflight {
            message,
            ticket: play.ticket,
            words,
            expires: Instant::now() + UTTERANCE_LIMIT,
        });
        Ok(())
    }

    fn settle(&mut self) {
        while let Some((notification, message)) = self.heard.pop_front() {
            self.observe(notification, message);
        }
        let now = Instant::now();
        if self.delayed.as_ref().is_some_and(|(due, _)| *due <= now)
            && let Some((_, play)) = self.delayed.take()
        {
            self.apply(vec![Step::Play(play)]);
        }
        if let Some(inflight) = &self.inflight
            && inflight.expires <= now
        {
            let ticket = inflight.ticket;
            self.halt();
            let kind = UtteranceEventKind::Error(SpeechError::new(ErrorKind::Backend));
            let steps = self.queue.ended(ticket, kind);
            self.apply(steps);
        }
    }

    fn observe(&mut self, notification: Notification, message: u64) {
        let Some(inflight) = self
            .inflight
            .as_mut()
            .filter(|inflight| inflight.message == message)
        else {
            return;
        };
        let ticket = inflight.ticket;
        let steps = match notification {
            Notification::Begin => {
                inflight.expires = Instant::now() + UTTERANCE_LIMIT;
                self.queue.started(ticket)
            }
            Notification::Mark(word) => match inflight.words.get(word) {
                Some(&(start, end)) => self.queue.range(ticket, start, end),
                None => return,
            },
            Notification::End => {
                self.inflight = None;
                self.queue.ended(ticket, UtteranceEventKind::Finish)
            }
            Notification::Cancel => {
                self.inflight = None;
                self.queue.ended(ticket, UtteranceEventKind::Cancel)
            }
        };
        self.apply(steps);
    }

    fn set_language(&mut self, tag: String) -> Result<Reply, SpeechError> {
        if tag.contains(char::is_control) {
            return Err(SpeechError::new(ErrorKind::LanguageNotSupported));
        }
        self.ask(&format!("SET self LANGUAGE {tag}"))
            .map_err(map_language_error)?;
        self.language = Some(tag);
        if self.named_voice {
            self.ask(DEFAULT_VOICE).map_err(Fault::into_error)?;
            self.named_voice = false;
        }
        Ok(Reply::Done)
    }

    fn clear_voice(&mut self) -> Result<Reply, SpeechError> {
        if self.named_voice {
            self.ask(DEFAULT_VOICE).map_err(Fault::into_error)?;
            if let Some(tag) = self.language.clone() {
                self.ask(&format!("SET self LANGUAGE {tag}"))
                    .map_err(map_language_error)?;
            }
            self.named_voice = false;
        }
        Ok(Reply::Done)
    }

    fn set_parameter(&mut self, name: &str, value: i8) -> Result<Reply, SpeechError> {
        self.ask(&format!("SET self {name} {value}"))
            .map_err(Fault::into_error)?;
        Ok(Reply::Done)
    }

    fn voices(&mut self) -> Result<Vec<Voice>, SpeechError> {
        let listed = self
            .ask("LIST SYNTHESIS_VOICES")
            .map_err(Fault::into_error)?;
        Ok(voices_of(&listed.data))
    }

    fn set_voice(&mut self, id: String) -> Result<Reply, SpeechError> {
        if !self.voices()?.iter().any(|voice| voice.id == id) {
            return Err(SpeechError::new(ErrorKind::VoiceNotFound));
        }
        self.ask(&format!("SET self SYNTHESIS_VOICE {id}"))
            .map_err(map_voice_error)?;
        self.named_voice = true;
        Ok(Reply::Done)
    }

    fn ask(&mut self, command: &str) -> Result<Message, Fault> {
        let answer = self.exchange(command);
        if answer == Err(Fault::Broken) {
            self.broken = true;
        }
        answer
    }

    fn exchange(&mut self, command: &str) -> Result<Message, Fault> {
        self.wire.write(command).map_err(|_| Fault::Broken)?;
        let limit = Instant::now() + REPLY_LIMIT;
        while Instant::now() < limit {
            let Some(message) = self.wire.read().map_err(|_| Fault::Broken)? else {
                continue;
            };
            match notification_of(&message) {
                Some(heard) => self.heard.push_back(heard),
                None if message.code < 300 => return Ok(message),
                None => return Err(Fault::Refused(message.code)),
            }
        }
        Err(Fault::Broken)
    }

    fn fail_all(&mut self) {
        self.inflight = None;
        self.delayed = None;
        let steps = self.queue.fail_all(&SpeechError::new(ErrorKind::Backend));
        self.apply(steps);
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Notification {
    Begin,
    Mark(usize),
    End,
    Cancel,
}

fn notification_of(message: &Message) -> Option<(Notification, u64)> {
    let notification = match message.code {
        INDEX_MARK => Notification::Mark(
            message
                .data
                .get(2)
                .and_then(|mark| mark.parse().ok())
                .unwrap_or(usize::MAX),
        ),
        BEGIN => Notification::Begin,
        END => Notification::End,
        CANCELED => Notification::Cancel,
        _ => return None,
    };
    let id = message.data.first().and_then(|id| id.parse().ok());
    Some((notification, id.unwrap_or(0)))
}

fn marked(text: &str) -> (String, Vec<(u64, u64)>) {
    let units = |part: &str| part.encode_utf16().count() as u64;
    let outside = |symbol: char| !symbol.is_alphanumeric();
    let mut ssml = String::from("<speak>");
    let mut words = Vec::new();
    let mut seen = 0;
    let mut boundary = true;
    for (at, symbol) in text.char_indices() {
        if boundary && !symbol.is_whitespace() {
            let word = text[at..]
                .split(char::is_whitespace)
                .next()
                .unwrap_or_default();
            let core = word.trim_matches(outside);
            if !core.is_empty() {
                let lead = word.len() - word.trim_start_matches(outside).len();
                let start = seen + units(&word[..lead]);
                let _ = write!(ssml, "<mark name=\"{}\"/>", words.len());
                words.push((start, start + units(core)));
            }
        }
        boundary = symbol.is_whitespace();
        seen += symbol.len_utf16() as u64;
        match symbol {
            '&' => ssml.push_str("&amp;"),
            '<' => ssml.push_str("&lt;"),
            '>' => ssml.push_str("&gt;"),
            '\t' | '\n' | '\r' => ssml.push(symbol),
            control if control < ' ' => ssml.push(' '),
            plain => ssml.push(plain),
        }
    }
    ssml.push_str("</speak>");
    (ssml, words)
}

fn map_language_error(fault: Fault) -> SpeechError {
    match fault {
        Fault::Refused(COULD_NOT_SET_LANGUAGE) => SpeechError::new(ErrorKind::LanguageNotSupported),
        other => other.into_error(),
    }
}

fn map_voice_error(fault: Fault) -> SpeechError {
    match fault {
        Fault::Refused(COULD_NOT_SET_VOICE) => SpeechError::new(ErrorKind::VoiceNotFound),
        other => other.into_error(),
    }
}

fn ssip_rate(rate: f32) -> i8 {
    let speed = rate_multiplier(rate);
    let step = if speed < 1.0 { 200.0 } else { 50.0 };
    scaled((speed - 1.0) * step)
}

fn ssip_pitch(pitch: f32) -> i8 {
    let step = if pitch < 1.0 { 200.0 } else { 100.0 };
    scaled((pitch - 1.0) * step)
}

fn ssip_volume(volume: f32) -> i8 {
    scaled(volume * 200.0 - 100.0)
}

fn scaled(value: f32) -> i8 {
    value.round().clamp(-100.0, 100.0) as i8
}

fn data_lines(text: &str) -> Vec<String> {
    text.lines()
        .map(|line| {
            if line.starts_with('.') {
                format!(".{line}")
            } else {
                line.to_owned()
            }
        })
        .collect()
}

fn voices_of(listed: &[String]) -> Vec<Voice> {
    listed
        .iter()
        .filter_map(|line| {
            let mut fields = line.split('\t');
            let name = fields.next().filter(|name| !name.is_empty())?;
            let language = voice_language(known(fields.next()), known(fields.next()))?;
            Some(Voice {
                id: name.to_owned(),
                name: name.to_owned(),
                language,
                network_required: false,
                installed: true,
            })
        })
        .collect()
}

fn known(field: Option<&str>) -> Option<&str> {
    field.filter(|field| !field.is_empty() && *field != "none")
}

fn voice_language(language: Option<&str>, dialect: Option<&str>) -> Option<String> {
    let language = language?;
    Some(match dialect {
        Some(dialect) => format!("{language}-{dialect}"),
        None => language.to_owned(),
    })
}

fn languages_of(voices: &[Voice]) -> Vec<String> {
    let mut languages: Vec<String> = Vec::new();
    for voice in voices {
        if !languages.contains(&voice.language) {
            languages.push(voice.language.clone());
        }
    }
    languages
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::net::UnixListener;

    use crate::options::UtteranceEvent;

    #[test]
    fn a_dead_link_is_replaced_without_deadlocking() {
        let (commands, _mailbox) = mpsc::channel();
        *lock_link() = Some(Arc::new(Link {
            id: u64::MAX,
            commands,
            alive: Arc::new(AtomicBool::new(false)),
        }));
        let (done, finished) = mpsc::channel();
        thread::spawn(move || {
            let _ = tokio::runtime::Builder::new_current_thread()
                .enable_time()
                .build()
                .unwrap()
                .block_on(session());
            let _ = done.send(());
        });
        finished
            .recv_timeout(Duration::from_secs(30))
            .expect("session() returns");
    }

    #[test]
    fn normalized_settings_map_onto_ssip_hundred_steps() {
        assert_eq!(ssip_rate(0.0), -100);
        assert_eq!(ssip_rate(0.5), 0);
        assert_eq!(ssip_rate(1.0), 100);
        assert_eq!(ssip_pitch(0.5), -100);
        assert_eq!(ssip_pitch(0.75), -50);
        assert_eq!(ssip_pitch(1.0), 0);
        assert_eq!(ssip_pitch(1.5), 50);
        assert_eq!(ssip_pitch(2.0), 100);
        assert_eq!(ssip_volume(0.0), -100);
        assert_eq!(ssip_volume(0.5), 0);
        assert_eq!(ssip_volume(1.0), 100);
    }

    #[test]
    fn settings_past_the_range_clamp_to_the_ssip_ends() {
        assert_eq!(ssip_rate(1.5), 100);
        assert_eq!(ssip_rate(-1.0), -100);
        assert_eq!(ssip_pitch(3.0), 100);
        assert_eq!(ssip_volume(-0.5), -100);
    }

    #[test]
    fn data_lines_double_leading_dots() {
        assert_eq!(
            data_lines("hello\n.world"),
            ["hello", "..world"].map(String::from)
        );
        assert_eq!(data_lines("plain text"), ["plain text"].map(String::from));
        assert_eq!(data_lines("."), [".."].map(String::from));
        assert_eq!(data_lines("a\n\nb"), ["a", "", "b"].map(String::from));
    }

    #[test]
    fn set_language_refusal_maps_to_language_not_supported() {
        assert_eq!(
            map_language_error(Fault::Refused(COULD_NOT_SET_LANGUAGE)).kind(),
            ErrorKind::LanguageNotSupported
        );
    }

    #[test]
    fn other_ssip_faults_carry_speechd_status_as_backend() {
        let refused = map_language_error(Fault::Refused(409));
        assert_eq!(refused.kind(), ErrorKind::Backend);
        assert_eq!(refused.status(), Some(409));
        assert_eq!(Fault::Broken.into_error().status(), None);
    }

    #[test]
    fn events_carry_their_notification_and_message_id() {
        let event = |code, data: &[&str]| {
            notification_of(&Message {
                code,
                data: data.iter().map(|&field| field.to_owned()).collect(),
            })
        };
        assert_eq!(event(701, &["8", "2"]), Some((Notification::Begin, 8)));
        assert_eq!(
            event(700, &["8", "2", "3"]),
            Some((Notification::Mark(3), 8))
        );
        assert_eq!(event(702, &["9", "2"]), Some((Notification::End, 9)));
        assert_eq!(event(703, &["9", "2"]), Some((Notification::Cancel, 9)));
        assert_eq!(event(203, &[]), None);
    }

    #[test]
    fn words_are_marked_and_measured_in_utf16_units() {
        let (ssml, words) = marked("\u{1F600} \"one\", <two> & -- three");
        assert_eq!(
            ssml,
            "<speak>\u{1F600} <mark name=\"0\"/>\"one\", <mark name=\"1\"/>&lt;two&gt; &amp; -- \
             <mark name=\"2\"/>three</speak>"
        );
        assert_eq!(words, [(4, 7), (11, 14), (21, 26)]);
    }

    #[test]
    fn listed_voices_become_our_voices() {
        let listed = [
            "Festival\tpt\tBR",
            "Esperanto\teo\tnone",
            "Nameless\tnone\tBR",
        ]
        .map(String::from);
        let voices = voices_of(&listed);
        assert_eq!(voices.len(), 2);
        assert_eq!(
            voices[0],
            Voice {
                id: "Festival".to_owned(),
                name: "Festival".to_owned(),
                language: "pt-BR".to_owned(),
                network_required: false,
                installed: true,
            }
        );
        assert_eq!(voices[1].language, "eo");
        assert_eq!(voices[1].id, "Esperanto");
    }

    #[test]
    fn voice_language_joins_dialect_as_region() {
        assert_eq!(
            voice_language(Some("pt"), Some("BR")),
            Some("pt-BR".to_owned())
        );
        assert_eq!(voice_language(Some("eo"), None), Some("eo".to_owned()));
        assert_eq!(voice_language(None, Some("BR")), None);
    }

    #[test]
    fn languages_are_distinct_in_listed_order() {
        let listed = voices_of(&["A\ten\tUS", "B\tpt\tBR", "C\ten\tUS"].map(String::from));
        assert_eq!(languages_of(&listed), ["en-US", "pt-BR"].map(String::from));
    }

    #[test]
    fn set_voice_refusal_maps_to_voice_not_found() {
        assert_eq!(
            map_voice_error(Fault::Refused(COULD_NOT_SET_VOICE)).kind(),
            ErrorKind::VoiceNotFound
        );
        let internal = map_voice_error(Fault::Refused(300));
        assert_eq!(internal.kind(), ErrorKind::Backend);
        assert_eq!(internal.status(), Some(300));
    }

    struct Daemon {
        lines: Receiver<String>,
        events: UnixStream,
    }

    impl Daemon {
        fn heard(&self) -> String {
            self.lines
                .recv_timeout(Duration::from_secs(10))
                .expect("a line from the client")
        }

        fn skip_to(&self, wanted: &str) {
            while self.heard() != wanted {}
        }

        fn event(&mut self, code: u16, message: u64, mark: Option<usize>, name: &str) {
            let mark = mark.map_or_else(String::new, |mark| format!("{code}-{mark}\r\n"));
            let text = format!("{code}-{message}\r\n{code}-1\r\n{mark}{code} {name}\r\n");
            self.events.write_all(text.as_bytes()).unwrap();
        }
    }

    fn answer(stream: UnixStream, heard: mpsc::Sender<String>) {
        let mut output = stream.try_clone().unwrap();
        let mut reading = false;
        let mut messages = 0;
        for line in BufReader::new(stream).lines().map_while(Result::ok) {
            let _ = heard.send(line.clone());
            let reply = if reading {
                if line != "." {
                    continue;
                }
                reading = false;
                messages += 1;
                format!("225-{messages}\r\n225 OK MESSAGE QUEUED\r\n")
            } else if line == "SPEAK" {
                reading = true;
                "230 OK RECEIVING DATA\r\n".to_owned()
            } else if line.starts_with("LIST SYNTHESIS_VOICES") {
                if output.write_all(b"249-Ann\ten").is_err() {
                    return;
                }
                thread::sleep(POLL_INTERVAL * 4);
                "\tUS\r\n249 OK VOICE LIST SENT\r\n".to_owned()
            } else {
                let code = match line.split(' ').nth(2) {
                    Some("CLIENT_NAME") => 208,
                    Some("PRIORITY") => 202,
                    Some("SSML_MODE") => 219,
                    Some("NOTIFICATION") => 220,
                    Some("LANGUAGE") => 201,
                    Some("VOICE_TYPE" | "SYNTHESIS_VOICE") => 209,
                    _ => 213,
                };
                format!("{code} OK DONE\r\n")
            };
            if output.write_all(reply.as_bytes()).is_err() {
                return;
            }
        }
    }

    type Seen = Arc<Mutex<Vec<UtteranceEvent>>>;

    fn scripted(name: &str) -> (Daemon, mpsc::Sender<Command>, Seen) {
        let socket =
            std::env::temp_dir().join(format!("nsh-tts-{}-{name}.sock", std::process::id()));
        let _ = std::fs::remove_file(&socket);
        let listener = UnixListener::bind(&socket).unwrap();
        let (heard, lines) = mpsc::channel();
        let (accepted, events) = mpsc::channel();
        thread::spawn(move || {
            let (stream, _) = listener.accept().unwrap();
            accepted.send(stream.try_clone().unwrap()).unwrap();
            answer(stream, heard);
        });
        let (commands, mailbox) = mpsc::channel();
        thread::spawn(move || {
            let mut session = connect(Some(&socket)).unwrap();
            serve(&mut session, &mailbox);
        });
        let events = events.recv_timeout(Duration::from_secs(10)).unwrap();
        (Daemon { lines, events }, commands, Seen::default())
    }

    fn ask(
        commands: &mpsc::Sender<Command>,
        make: impl FnOnce(ReplySlot) -> Command,
    ) -> Result<Reply, SpeechError> {
        let (reply, answer) = oneshot::channel();
        commands.send(make(reply)).unwrap();
        answer.blocking_recv().unwrap()
    }

    fn say(commands: &mpsc::Sender<Command>, seen: &Seen, text: &str, interrupt: bool) -> u64 {
        let seen = Arc::clone(seen);
        let answer = ask(commands, |reply| Command::Speak {
            text: text.to_owned(),
            interrupt,
            sink: Box::new(move |event| seen.lock().unwrap().push(event)),
            reply,
        });
        match answer {
            Ok(Reply::Id(id)) => id,
            _ => panic!("speak answers an id"),
        }
    }

    fn wait_for(seen: &Seen, count: usize) -> Vec<(u64, UtteranceEventKind)> {
        let started = Instant::now();
        while seen.lock().unwrap().len() < count {
            assert!(started.elapsed() < Duration::from_secs(10), "{seen:?}");
            thread::sleep(Duration::from_millis(5));
        }
        seen.lock()
            .unwrap()
            .iter()
            .map(|event| (event.utterance_id, event.kind.clone()))
            .collect()
    }

    fn progress(location: u64, length: u64) -> UtteranceEventKind {
        UtteranceEventKind::Progress { location, length }
    }

    #[test]
    fn utterances_queue_report_words_and_resume_from_the_pause() {
        let (mut daemon, commands, seen) = scripted("queue");
        daemon.skip_to("SET self PRIORITY message");
        daemon.skip_to("SET self SSML_MODE on");
        daemon.skip_to("SET self NOTIFICATION all on");
        let first = say(&commands, &seen, "one two", true);
        daemon.skip_to("SPEAK");
        assert_eq!(
            daemon.heard(),
            "<speak><mark name=\"0\"/>one <mark name=\"1\"/>two</speak>"
        );
        assert_eq!(daemon.heard(), ".");
        let second = say(&commands, &seen, "three", false);
        daemon.event(701, 1, None, "BEGIN");
        daemon.event(700, 1, Some(1), "INDEX MARK");
        wait_for(&seen, 2);
        assert!(ask(&commands, |reply| Command::Pause { reply }).is_ok());
        assert_eq!(daemon.heard(), "CANCEL self");
        daemon.event(703, 1, None, "CANCELED");
        assert!(ask(&commands, |reply| Command::Resume { reply }).is_ok());
        assert_eq!(daemon.heard(), "SPEAK");
        assert_eq!(daemon.heard(), "<speak><mark name=\"0\"/>two</speak>");
        assert_eq!(daemon.heard(), ".");
        daemon.event(701, 2, None, "BEGIN");
        daemon.event(700, 2, Some(0), "INDEX MARK");
        daemon.event(702, 2, None, "END");
        daemon.skip_to("<speak><mark name=\"0\"/>three</speak>");
        daemon.event(701, 3, None, "BEGIN");
        daemon.event(702, 3, None, "END");
        assert_eq!(
            wait_for(&seen, 6),
            [
                (first, UtteranceEventKind::Start),
                (first, progress(4, 3)),
                (first, progress(4, 3)),
                (first, UtteranceEventKind::Finish),
                (second, UtteranceEventKind::Start),
                (second, UtteranceEventKind::Finish),
            ]
        );
    }

    #[test]
    fn silence_delays_the_message_and_a_language_drops_the_named_voice() {
        let (daemon, commands, seen) = scripted("silence");
        daemon.skip_to("SET self NOTIFICATION all on");
        assert!(
            ask(&commands, |reply| Command::SetVoice {
                id: "Ann".to_owned(),
                reply
            })
            .is_ok()
        );
        daemon.skip_to("SET self SYNTHESIS_VOICE Ann");
        assert!(
            ask(&commands, |reply| Command::SetLanguage {
                tag: "de".to_owned(),
                reply
            })
            .is_ok()
        );
        assert_eq!(daemon.heard(), "SET self LANGUAGE de");
        assert_eq!(daemon.heard(), "SET self VOICE_TYPE MALE1");
        assert!(ask(&commands, |reply| Command::SetSilence { ms: 500, reply }).is_ok());
        let asked = Instant::now();
        let id = say(&commands, &seen, "later", true);
        assert_eq!(daemon.heard(), "SPEAK");
        assert!(asked.elapsed() >= Duration::from_millis(500));
        assert!(ask(&commands, |reply| Command::Stop { reply }).is_ok());
        assert_eq!(wait_for(&seen, 1), [(id, UtteranceEventKind::Cancel)]);
    }
}
