use std::{
    collections::VecDeque,
    future::ready,
    sync::{Arc, Mutex, MutexGuard, PoisonError},
};

use tokio::sync::Notify;

use crate::{
    backend::{Backend, BackendFuture, EventSink},
    error::{ErrorKind, SpeechError},
    options::{Engine, UtteranceEvent, UtteranceEventKind, UtteranceId, Voice},
    watch::Device,
};

#[derive(Clone)]
pub struct FakeBackend {
    state: Arc<Mutex<FakeState>>,
    device: Device,
}

struct Pending {
    id: UtteranceId,
    sink: EventSink,
}

struct FakeState {
    init: Result<(), SpeechError>,
    available: Result<bool, SpeechError>,
    pause: Result<(), SpeechError>,
    resume: Result<(), SpeechError>,
    next_speak_error: Option<SpeechError>,
    pending: Option<Pending>,
    queue: VecDeque<Pending>,
    next_id: UtteranceId,
    synth: Result<Vec<u8>, SpeechError>,
    synth_hold: Option<Arc<Notify>>,
    voices: Result<Vec<Voice>, SpeechError>,
    engines: Result<Vec<Engine>, SpeechError>,
    languages: Vec<String>,
    max_len: Option<usize>,
    speaks: usize,
    stops: usize,
    pauses: usize,
    resumes: usize,
    synth_calls: usize,
    last_text: Option<String>,
    last_interrupt: Option<bool>,
    last_language: Option<String>,
    last_voice: Option<String>,
    last_rate: Option<f32>,
    last_pitch: Option<f32>,
    last_volume: Option<f32>,
    last_silence: Option<u32>,
    last_engine: Option<String>,
    ducking: bool,
    ignores_silent_switch: bool,
    silent: bool,
}

impl Default for FakeBackend {
    fn default() -> Self {
        Self::new()
    }
}

impl FakeBackend {
    pub fn new() -> Self {
        Self {
            device: Device::default(),
            state: Arc::new(Mutex::new(FakeState {
                init: Ok(()),
                available: Ok(true),
                pause: Ok(()),
                resume: Ok(()),
                next_speak_error: None,
                pending: None,
                queue: VecDeque::new(),
                next_id: 1,
                synth: Ok(wav_header()),
                synth_hold: None,
                voices: Ok(vec![
                    Voice {
                        id: "fake-voice".to_owned(),
                        name: "Fake Voice".to_owned(),
                        language: "en-US".to_owned(),
                        network_required: false,
                        installed: true,
                    },
                    Voice {
                        id: "fake-net-voice".to_owned(),
                        name: "Fake Network Voice".to_owned(),
                        language: "en-GB".to_owned(),
                        network_required: true,
                        installed: false,
                    },
                ]),
                engines: Ok(vec![Engine {
                    name: "com.fake.tts".to_owned(),
                    label: "Fake TTS".to_owned(),
                    default: true,
                }]),
                languages: vec!["en-US".to_owned(), "en-GB".to_owned()],
                max_len: Some(4000),
                speaks: 0,
                stops: 0,
                pauses: 0,
                resumes: 0,
                synth_calls: 0,
                last_text: None,
                last_interrupt: None,
                last_language: None,
                last_voice: None,
                last_rate: None,
                last_pitch: None,
                last_volume: None,
                last_silence: None,
                last_engine: None,
                ducking: false,
                ignores_silent_switch: false,
                silent: false,
            })),
        }
    }

    fn lock(&self) -> MutexGuard<'_, FakeState> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn set_init(&self, answer: Result<(), SpeechError>) {
        self.lock().init = answer;
    }

    pub fn set_available(&self, answer: Result<bool, SpeechError>) {
        self.lock().available = answer;
    }

    pub fn set_pause(&self, answer: Result<(), SpeechError>) {
        self.lock().pause = answer;
    }

    pub fn set_resume(&self, answer: Result<(), SpeechError>) {
        self.lock().resume = answer;
    }

    pub fn fail_next_speak(&self, error: SpeechError) {
        self.lock().next_speak_error = Some(error);
    }

    pub fn set_voices(&self, answer: Result<Vec<Voice>, SpeechError>) {
        self.lock().voices = answer;
    }

    pub fn set_engines(&self, answer: Result<Vec<Engine>, SpeechError>) {
        self.lock().engines = answer;
    }

    pub fn set_languages(&self, languages: Vec<String>) {
        self.lock().languages = languages;
    }

    pub fn set_max_speech_input_length(&self, max: Option<usize>) {
        self.lock().max_len = max;
    }

    pub fn set_synthesize(&self, answer: Result<Vec<u8>, SpeechError>) {
        self.lock().synth = answer;
    }

    pub fn hold_synthesize(&self) {
        self.lock().synth_hold = Some(Arc::new(Notify::new()));
    }

    pub fn stay_silent(&self) {
        self.lock().silent = true;
        self.hold_synthesize();
    }

    pub fn release_synthesize(&self) {
        let hold = self.lock().synth_hold.take();
        if let Some(hold) = hold {
            hold.notify_one();
        }
    }

    pub fn speaks(&self) -> usize {
        self.lock().speaks
    }

    pub fn stops(&self) -> usize {
        self.lock().stops
    }

    pub fn pauses(&self) -> usize {
        self.lock().pauses
    }

    pub fn resumes(&self) -> usize {
        self.lock().resumes
    }

    pub fn synth_calls(&self) -> usize {
        self.lock().synth_calls
    }

    pub fn pending_id(&self) -> Option<UtteranceId> {
        self.lock().pending.as_ref().map(|p| p.id)
    }

    pub fn queued(&self) -> usize {
        self.lock().queue.len()
    }

    pub fn last_text(&self) -> Option<String> {
        self.lock().last_text.clone()
    }

    pub fn last_interrupt(&self) -> Option<bool> {
        self.lock().last_interrupt
    }

    pub fn last_language(&self) -> Option<String> {
        self.lock().last_language.clone()
    }

    pub fn last_voice(&self) -> Option<String> {
        self.lock().last_voice.clone()
    }

    pub fn last_rate(&self) -> Option<f32> {
        self.lock().last_rate
    }

    pub fn last_pitch(&self) -> Option<f32> {
        self.lock().last_pitch
    }

    pub fn last_volume(&self) -> Option<f32> {
        self.lock().last_volume
    }

    pub fn last_silence(&self) -> Option<u32> {
        self.lock().last_silence
    }

    pub fn last_engine(&self) -> Option<String> {
        self.lock().last_engine.clone()
    }

    pub fn ducking(&self) -> bool {
        self.lock().ducking
    }

    pub fn ignores_silent_switch(&self) -> bool {
        self.lock().ignores_silent_switch
    }

    pub fn progress_utterance(&self, location: u64, length: u64) -> bool {
        let pending = self.lock().pending.take();
        let Some(pending) = pending else {
            return false;
        };
        let id = pending.id;
        fire(
            &pending.sink,
            id,
            UtteranceEventKind::Progress { location, length },
        );
        self.lock().pending = Some(pending);
        true
    }

    pub fn finish_utterance(&self) -> bool {
        let pending = self.lock().pending.take();
        let Some(pending) = pending else {
            return false;
        };
        fire(&pending.sink, pending.id, UtteranceEventKind::Finish);
        self.advance();
        true
    }

    pub fn error_utterance(&self, error: SpeechError) -> bool {
        let pending = self.lock().pending.take();
        let Some(pending) = pending else {
            return false;
        };
        fire(&pending.sink, pending.id, UtteranceEventKind::Error(error));
        self.advance();
        true
    }

    fn advance(&self) {
        let next = self.lock().queue.pop_front();
        if let Some(next) = next {
            fire(&next.sink, next.id, UtteranceEventKind::Start);
            self.lock().pending = Some(next);
        }
    }
}

fn wav_header() -> Vec<u8> {
    let mut wav = Vec::with_capacity(44);
    wav.extend_from_slice(b"RIFF");
    wav.extend_from_slice(&36u32.to_le_bytes());
    wav.extend_from_slice(b"WAVE");
    wav.extend_from_slice(b"fmt ");
    wav.extend_from_slice(&16u32.to_le_bytes());
    wav.extend_from_slice(&1u16.to_le_bytes());
    wav.extend_from_slice(&1u16.to_le_bytes());
    wav.extend_from_slice(&22050u32.to_le_bytes());
    wav.extend_from_slice(&44100u32.to_le_bytes());
    wav.extend_from_slice(&2u16.to_le_bytes());
    wav.extend_from_slice(&16u16.to_le_bytes());
    wav.extend_from_slice(b"data");
    wav.extend_from_slice(&0u32.to_le_bytes());
    wav
}

fn fire(sink: &EventSink, id: UtteranceId, kind: UtteranceEventKind) {
    sink(UtteranceEvent {
        utterance_id: id,
        kind,
    });
}

impl Backend for FakeBackend {
    fn device(&self) -> Device {
        self.device.clone()
    }

    fn init(&self) -> BackendFuture<'_, Result<(), SpeechError>> {
        Box::pin(ready(self.lock().init.clone()))
    }

    fn is_available(&self) -> BackendFuture<'_, Result<bool, SpeechError>> {
        Box::pin(ready(self.lock().available.clone()))
    }

    fn speak(
        &self,
        text: &str,
        interrupt: bool,
        on_event: EventSink,
    ) -> BackendFuture<'_, Result<Option<u64>, SpeechError>> {
        let mut cancelled = None;
        let mut started = None;
        let mut queued = None;
        {
            let mut state = self.lock();
            state.last_text = Some(text.to_owned());
            state.last_interrupt = Some(interrupt);
            state.speaks += 1;
            if let Some(error) = state.next_speak_error.take() {
                return Box::pin(ready(Err(error)));
            }
            if interrupt {
                cancelled = state.pending.take();
            }
            let id = state.next_id;
            state.next_id += 1;
            let pending = Pending { id, sink: on_event };
            if state.pending.is_some() {
                state.queue.push_back(pending);
                queued = Some(id);
            } else if state.silent {
                state.pending = Some(pending);
                queued = Some(id);
            } else {
                started = Some(pending);
            }
        }
        if let Some(old) = cancelled {
            fire(&old.sink, old.id, UtteranceEventKind::Cancel);
        }
        let started_id = started.as_ref().map(|p| p.id);
        if let Some(new) = started {
            fire(&new.sink, new.id, UtteranceEventKind::Start);
            self.lock().pending = Some(new);
        }
        Box::pin(ready(Ok(started_id.or(queued))))
    }

    fn stop(&self) -> BackendFuture<'_, Result<(), SpeechError>> {
        let cancelled = {
            let mut state = self.lock();
            state.stops += 1;
            let mut cancelled = state.pending.take().into_iter().collect::<Vec<_>>();
            cancelled.extend(state.queue.drain(..));
            cancelled
        };
        for pending in cancelled {
            fire(&pending.sink, pending.id, UtteranceEventKind::Cancel);
        }
        Box::pin(ready(Ok(())))
    }

    fn pause(&self) -> BackendFuture<'_, Result<(), SpeechError>> {
        let answer = {
            let mut state = self.lock();
            state.pauses += 1;
            state.pause.clone()
        };
        Box::pin(ready(answer))
    }

    fn resume(&self) -> BackendFuture<'_, Result<(), SpeechError>> {
        let answer = {
            let mut state = self.lock();
            state.resumes += 1;
            state.resume.clone()
        };
        Box::pin(ready(answer))
    }

    fn is_speaking(&self) -> BackendFuture<'_, Result<bool, SpeechError>> {
        let speaking = {
            let state = self.lock();
            state.pending.is_some() || !state.queue.is_empty()
        };
        Box::pin(ready(Ok(speaking)))
    }

    fn synthesize(&self, _text: &str) -> BackendFuture<'_, Result<Vec<u8>, SpeechError>> {
        let (hold, answer) = {
            let mut state = self.lock();
            state.synth_calls += 1;
            (state.synth_hold.clone(), state.synth.clone())
        };
        Box::pin(async move {
            if let Some(hold) = hold {
                hold.notified().await;
            }
            answer
        })
    }

    fn voices(&self) -> BackendFuture<'_, Result<Vec<Voice>, SpeechError>> {
        Box::pin(ready(self.lock().voices.clone()))
    }

    fn engines(&self) -> BackendFuture<'_, Result<Vec<Engine>, SpeechError>> {
        Box::pin(ready(self.lock().engines.clone()))
    }

    fn languages(&self) -> BackendFuture<'_, Result<Vec<String>, SpeechError>> {
        Box::pin(ready(Ok(self.lock().languages.clone())))
    }

    fn max_speech_input_length(&self) -> BackendFuture<'_, Result<Option<usize>, SpeechError>> {
        Box::pin(ready(Ok(self.lock().max_len)))
    }

    fn set_language(&self, tag: &str) -> BackendFuture<'_, Result<(), SpeechError>> {
        let known = self
            .lock()
            .languages
            .iter()
            .any(|language| language.eq_ignore_ascii_case(tag));
        if !known {
            return Box::pin(ready(Err(SpeechError::new(
                ErrorKind::LanguageNotSupported,
            ))));
        }
        self.lock().last_language = Some(tag.to_owned());
        Box::pin(ready(Ok(())))
    }

    fn set_voice(&self, id: &str) -> BackendFuture<'_, Result<(), SpeechError>> {
        self.lock().last_voice = Some(id.to_owned());
        Box::pin(ready(Ok(())))
    }

    fn set_rate(&self, rate: f32) -> BackendFuture<'_, Result<(), SpeechError>> {
        self.lock().last_rate = Some(rate);
        Box::pin(ready(Ok(())))
    }

    fn set_pitch(&self, pitch: f32) -> BackendFuture<'_, Result<(), SpeechError>> {
        self.lock().last_pitch = Some(pitch);
        Box::pin(ready(Ok(())))
    }

    fn set_volume(&self, volume: f32) -> BackendFuture<'_, Result<(), SpeechError>> {
        self.lock().last_volume = Some(volume);
        Box::pin(ready(Ok(())))
    }

    fn set_silence(&self, ms: u32) -> BackendFuture<'_, Result<(), SpeechError>> {
        self.lock().last_silence = Some(ms);
        Box::pin(ready(Ok(())))
    }

    fn clear_voice(&self) -> BackendFuture<'_, Result<(), SpeechError>> {
        self.lock().last_voice = None;
        Box::pin(ready(Ok(())))
    }

    fn set_engine(&self, name: &str) -> BackendFuture<'_, Result<(), SpeechError>> {
        self.lock().last_engine = Some(name.to_owned());
        Box::pin(ready(Ok(())))
    }

    fn set_ducking(&self, on: bool) -> BackendFuture<'_, Result<(), SpeechError>> {
        self.lock().ducking = on;
        Box::pin(ready(Ok(())))
    }

    fn set_ignore_silent_switch(&self, on: bool) -> BackendFuture<'_, Result<(), SpeechError>> {
        self.lock().ignores_silent_switch = on;
        Box::pin(ready(Ok(())))
    }
}
