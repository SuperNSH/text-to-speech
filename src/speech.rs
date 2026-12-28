use std::{
    sync::{Arc, Mutex, MutexGuard, PoisonError, Weak},
    time::Duration,
};

use tokio::sync::oneshot;

use crate::{
    backend::{Backend, EventSink},
    error::{ErrorKind, SpeechError},
    options::{Engine, UtteranceEvent, UtteranceEventKind, UtteranceId, Voice},
    watch::{self, Alarm, Audible, Device},
};

type EventHandler = Arc<dyn Fn(UtteranceEvent) + Send + Sync>;

struct SpeechState {
    await_completion: bool,
    paused: bool,
    synthesizing: bool,
    next_local_id: UtteranceId,
    start_limit: Duration,
    synthesis_limit: Duration,
    silence: Duration,
}

struct Shared {
    backend: Arc<dyn Backend>,
    device: Device,
    state: Mutex<SpeechState>,
    handler: Mutex<Option<EventHandler>>,
}

struct Watched {
    shared: Arc<Shared>,
    report: Mutex<Report>,
}

struct Report {
    sender: Option<oneshot::Sender<Result<(), SpeechError>>>,
    audible: Audible,
    given_up: bool,
}

impl Watched {
    fn hear(&self, event: UtteranceEvent, give_up: bool) {
        let result = terminal(&event.kind);
        let sender = {
            let mut report = self.report.lock().unwrap_or_else(PoisonError::into_inner);
            if report.given_up {
                return;
            }
            report.given_up = give_up;
            report.audible.hear(&event.kind);
            result.as_ref().and_then(|_| report.sender.take())
        };
        if let Some(result) = result {
            if let Some(sender) = sender {
                let _ = sender.send(result);
            }
            self.shared
                .state
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .paused = false;
        }
        let handler = self
            .shared
            .handler
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone();
        if let Some(handler) = handler {
            handler(event);
        }
    }
}

#[derive(Clone)]
pub struct Speech {
    shared: Arc<Shared>,
}

impl Speech {
    pub fn new() -> Result<Self, SpeechError> {
        let backend = crate::platform::platform_backend()?;
        Ok(Self::from_arc(Arc::from(backend), Device::platform()))
    }

    pub fn with_backend(backend: Box<dyn Backend>) -> Self {
        let device = backend.device();
        Self::from_arc(Arc::from(backend), device)
    }

    fn from_arc(backend: Arc<dyn Backend>, device: Device) -> Self {
        Self {
            shared: Arc::new(Shared {
                backend,
                device,
                state: Mutex::new(SpeechState {
                    await_completion: false,
                    paused: false,
                    synthesizing: false,
                    next_local_id: 1,
                    start_limit: watch::START_LIMIT,
                    synthesis_limit: watch::SYNTHESIS_LIMIT,
                    silence: Duration::ZERO,
                }),
                handler: Mutex::new(None),
            }),
        }
    }

    fn lock_state(&self) -> MutexGuard<'_, SpeechState> {
        self.shared
            .state
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }

    pub fn set_event_handler(&self, handler: impl Fn(UtteranceEvent) + Send + Sync + 'static) {
        *self
            .shared
            .handler
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = Some(Arc::new(handler));
    }

    pub fn set_time_limits(&self, start: Duration, synthesis: Duration) {
        let mut state = self.lock_state();
        state.start_limit = start;
        state.synthesis_limit = synthesis;
    }

    async fn ended(
        &self,
        id: UtteranceId,
        mut receiver: oneshot::Receiver<Result<(), SpeechError>>,
        watched: Weak<Watched>,
    ) -> Result<(), SpeechError> {
        let lost = || SpeechError::new(ErrorKind::Backend);
        let limit = loop {
            let heard = self.shared.device.heard();
            let limit = {
                let state = self.lock_state();
                state.start_limit + state.silence
            };
            if let Some(answer) = watch::before(&mut receiver, Alarm::after(limit)?).await {
                return answer.unwrap_or_else(|_| Err(lost()));
            }
            let paused = self.lock_state().paused;
            let device = &self.shared.device;
            if !paused && !device.anyone_speaking() && device.heard() == heard {
                break limit;
            }
        };
        if let Some(watched) = watched.upgrade() {
            let event = UtteranceEvent {
                utterance_id: id,
                kind: UtteranceEventKind::Error(lost()),
            };
            watched.hear(event, true);
        }
        let _ = watch::before(self.shared.backend.stop(), Alarm::after(limit)?).await;
        receiver.try_recv().unwrap_or_else(|_| Err(lost()))
    }

    pub async fn init(&self) -> Result<(), SpeechError> {
        self.shared.backend.init().await
    }

    pub async fn is_available(&self) -> bool {
        self.shared.backend.is_available().await.unwrap_or(false)
    }

    pub async fn speak(&self, text: &str, interrupt: bool) -> Result<UtteranceId, SpeechError> {
        if text.trim().is_empty() {
            return Err(SpeechError::new(ErrorKind::InvalidArgument));
        }
        if let Some(max) = self
            .shared
            .backend
            .max_speech_input_length()
            .await
            .ok()
            .flatten()
            && text.encode_utf16().count() > max
        {
            return Err(SpeechError::new(ErrorKind::InvalidArgument));
        }
        let (sender, receiver) = oneshot::channel();
        let watched = Arc::new(Watched {
            shared: Arc::clone(&self.shared),
            report: Mutex::new(Report {
                sender: Some(sender),
                audible: self.shared.device.audible(),
                given_up: false,
            }),
        });
        let watching = Arc::downgrade(&watched);
        let sink: EventSink = Box::new(move |event| watched.hear(event, false));
        let started = self.shared.backend.speak(text, interrupt, sink).await?;
        let id = started.unwrap_or_else(|| {
            let mut state = self.lock_state();
            let id = state.next_local_id;
            state.next_local_id += 1;
            id
        });
        if !self.lock_state().await_completion {
            return Ok(id);
        }
        self.ended(id, receiver, watching).await.map(|()| id)
    }

    pub fn await_speak_completion(&self, wait: bool) {
        self.lock_state().await_completion = wait;
    }

    pub async fn stop(&self) -> Result<(), SpeechError> {
        self.lock_state().paused = false;
        self.shared.backend.stop().await
    }

    pub async fn pause(&self) -> Result<(), SpeechError> {
        if !self.shared.backend.is_speaking().await? {
            return Err(SpeechError::new(ErrorKind::NotSpeaking));
        }
        self.shared.backend.pause().await?;
        self.lock_state().paused = true;
        Ok(())
    }

    pub async fn resume(&self) -> Result<(), SpeechError> {
        if !self.lock_state().paused {
            return Err(SpeechError::new(ErrorKind::NotSpeaking));
        }
        self.shared.backend.resume().await?;
        self.lock_state().paused = false;
        Ok(())
    }

    pub async fn is_speaking(&self) -> Result<bool, SpeechError> {
        self.shared.backend.is_speaking().await
    }

    pub async fn synthesize(&self, text: &str) -> Result<Vec<u8>, SpeechError> {
        if text.trim().is_empty() {
            return Err(SpeechError::new(ErrorKind::InvalidArgument));
        }
        {
            let mut state = self.lock_state();
            if state.synthesizing {
                return Err(SpeechError::new(ErrorKind::Busy));
            }
            state.synthesizing = true;
        }
        let _gate = SynthGate {
            shared: Arc::clone(&self.shared),
        };
        let limit = self.lock_state().synthesis_limit;
        watch::before(self.shared.backend.synthesize(text), Alarm::after(limit)?)
            .await
            .unwrap_or_else(|| Err(SpeechError::new(ErrorKind::Backend)))
    }

    pub async fn set_language(&self, tag: &str) -> Result<(), SpeechError> {
        if tag.trim().is_empty() {
            return Err(SpeechError::new(ErrorKind::InvalidArgument));
        }
        self.shared.backend.set_language(tag).await
    }

    pub async fn set_voice(&self, id: &str) -> Result<(), SpeechError> {
        let installed = self
            .shared
            .backend
            .voices()
            .await?
            .into_iter()
            .any(|voice| voice.installed && voice.id == id);
        if !installed {
            return Err(SpeechError::new(ErrorKind::VoiceNotFound));
        }
        self.shared.backend.set_voice(id).await
    }

    pub async fn clear_voice(&self) -> Result<(), SpeechError> {
        self.shared.backend.clear_voice().await
    }

    pub async fn set_engine(&self, name: &str) -> Result<(), SpeechError> {
        if name.trim().is_empty() {
            return Err(SpeechError::new(ErrorKind::InvalidArgument));
        }
        let installed = self
            .shared
            .backend
            .engines()
            .await?
            .into_iter()
            .any(|engine| engine.name == name);
        if !installed {
            return Err(SpeechError::new(ErrorKind::EngineMissing));
        }
        self.shared.backend.set_engine(name).await
    }

    pub async fn set_ducking(&self, on: bool) -> Result<(), SpeechError> {
        self.shared.backend.set_ducking(on).await
    }

    pub async fn set_ignore_silent_switch(&self, on: bool) -> Result<(), SpeechError> {
        self.shared.backend.set_ignore_silent_switch(on).await
    }

    pub async fn set_speech_rate(&self, rate: f32) -> Result<(), SpeechError> {
        if !(0.0..=1.0).contains(&rate) {
            return Err(SpeechError::new(ErrorKind::InvalidArgument));
        }
        self.shared.backend.set_rate(rate).await
    }

    pub async fn set_pitch(&self, pitch: f32) -> Result<(), SpeechError> {
        if !(0.5..=2.0).contains(&pitch) {
            return Err(SpeechError::new(ErrorKind::InvalidArgument));
        }
        self.shared.backend.set_pitch(pitch).await
    }

    pub async fn set_volume(&self, volume: f32) -> Result<(), SpeechError> {
        if !(0.0..=1.0).contains(&volume) {
            return Err(SpeechError::new(ErrorKind::InvalidArgument));
        }
        self.shared.backend.set_volume(volume).await
    }

    pub async fn set_silence(&self, ms: u32) -> Result<(), SpeechError> {
        self.shared.backend.set_silence(ms).await?;
        self.lock_state().silence = Duration::from_millis(ms.into());
        Ok(())
    }

    pub async fn voices(&self) -> Vec<Voice> {
        self.shared.backend.voices().await.unwrap_or_default()
    }

    pub async fn engines(&self) -> Vec<Engine> {
        self.shared.backend.engines().await.unwrap_or_default()
    }

    pub async fn languages(&self) -> Vec<String> {
        self.shared.backend.languages().await.unwrap_or_default()
    }

    pub async fn is_language_available(&self, tag: &str) -> bool {
        self.shared
            .backend
            .languages()
            .await
            .ok()
            .is_some_and(|languages| {
                languages
                    .iter()
                    .any(|language| language.eq_ignore_ascii_case(tag))
            })
    }

    pub async fn max_speech_input_length(&self) -> Option<usize> {
        self.shared
            .backend
            .max_speech_input_length()
            .await
            .ok()
            .flatten()
    }
}

struct SynthGate {
    shared: Arc<Shared>,
}

impl Drop for SynthGate {
    fn drop(&mut self) {
        self.shared
            .state
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .synthesizing = false;
    }
}

fn terminal(kind: &UtteranceEventKind) -> Option<Result<(), SpeechError>> {
    match kind {
        UtteranceEventKind::Finish => Some(Ok(())),
        UtteranceEventKind::Cancel => Some(Err(SpeechError::new(ErrorKind::Cancelled))),
        UtteranceEventKind::Error(error) => Some(Err(error.clone())),
        UtteranceEventKind::Start | UtteranceEventKind::Progress { .. } => None,
    }
}
