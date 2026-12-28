mod backend;
mod error;
mod fake;
mod options;
mod platform;
mod speech;
mod watch;

use nsh_core::prelude::*;
use tokio::sync::mpsc;

pub use backend::{Backend, BackendFuture, EventSink};
pub use error::{ErrorKind, SpeechError};
pub use fake::FakeBackend;
pub use options::{Engine, UtteranceEvent, UtteranceEventKind, UtteranceId, Voice};
pub use speech::Speech;
pub use watch::Device;

#[derive(JsObject, Clone, Debug)]
pub struct NativeVoice {
    pub id: String,
    pub name: String,
    pub language: String,
    pub network_required: bool,
    pub installed: bool,
}

#[derive(JsObject, Clone, Debug)]
pub struct NativeEngine {
    pub name: String,
    pub label: String,
    pub default: bool,
}

#[derive(JsObject, Clone, Debug)]
pub struct NativeUtteranceEvent {
    pub utterance_id: u64,
    pub kind: String,
    #[prop(skip_none)]
    pub location: Option<f64>,
    #[prop(skip_none)]
    pub length: Option<f64>,
    #[prop(skip_none)]
    pub error_code: Option<String>,
    #[prop(skip_none)]
    pub error_message: Option<String>,
    #[prop(skip_none)]
    pub error_status: Option<f64>,
}

#[class]
pub struct NativeSpeech {
    speech: Speech,
}

#[class]
impl NativeSpeech {
    pub fn new() -> Result<NativeSpeech, JsError> {
        Ok(NativeSpeech {
            speech: Speech::new().map_err(into_js)?,
        })
    }

    pub async fn init(this: Instance<Self>) -> Result<(), JsError> {
        let speech = this.with(|native| native.speech.clone());
        speech.init().await.map_err(into_js)
    }

    pub async fn speak(
        this: Instance<Self>,
        text: String,
        interrupt: bool,
    ) -> Result<u64, JsError> {
        let speech = this.with(|native| native.speech.clone());
        speech.speak(&text, interrupt).await.map_err(into_js)
    }

    pub fn await_speak_completion(this: Instance<Self>, wait: bool) {
        let speech = this.with(|native| native.speech.clone());
        speech.await_speak_completion(wait);
    }

    pub async fn stop(this: Instance<Self>) -> Result<(), JsError> {
        let speech = this.with(|native| native.speech.clone());
        speech.stop().await.map_err(into_js)
    }

    pub async fn pause(this: Instance<Self>) -> Result<(), JsError> {
        let speech = this.with(|native| native.speech.clone());
        speech.pause().await.map_err(into_js)
    }

    pub async fn resume(this: Instance<Self>) -> Result<(), JsError> {
        let speech = this.with(|native| native.speech.clone());
        speech.resume().await.map_err(into_js)
    }

    pub async fn is_speaking(this: Instance<Self>) -> Result<bool, JsError> {
        let speech = this.with(|native| native.speech.clone());
        speech.is_speaking().await.map_err(into_js)
    }

    pub async fn synthesize(this: Instance<Self>, text: String) -> Result<Vec<u8>, JsError> {
        let speech = this.with(|native| native.speech.clone());
        speech.synthesize(&text).await.map_err(into_js)
    }

    pub async fn set_language(this: Instance<Self>, language: String) -> Result<(), JsError> {
        let speech = this.with(|native| native.speech.clone());
        speech.set_language(&language).await.map_err(into_js)
    }

    pub async fn set_voice(this: Instance<Self>, voice: String) -> Result<(), JsError> {
        let speech = this.with(|native| native.speech.clone());
        speech.set_voice(&voice).await.map_err(into_js)
    }

    pub async fn is_available(this: Instance<Self>) -> Result<bool, JsError> {
        let speech = this.with(|native| native.speech.clone());
        Ok(speech.is_available().await)
    }

    pub async fn clear_voice(this: Instance<Self>) -> Result<(), JsError> {
        let speech = this.with(|native| native.speech.clone());
        speech.clear_voice().await.map_err(into_js)
    }

    pub async fn set_engine(this: Instance<Self>, engine: String) -> Result<(), JsError> {
        let speech = this.with(|native| native.speech.clone());
        speech.set_engine(&engine).await.map_err(into_js)
    }

    pub async fn set_ducking(this: Instance<Self>, on: bool) -> Result<(), JsError> {
        let speech = this.with(|native| native.speech.clone());
        speech.set_ducking(on).await.map_err(into_js)
    }

    pub async fn set_ignore_silent_switch(this: Instance<Self>, on: bool) -> Result<(), JsError> {
        let speech = this.with(|native| native.speech.clone());
        speech.set_ignore_silent_switch(on).await.map_err(into_js)
    }

    pub async fn set_speech_rate(this: Instance<Self>, rate: f32) -> Result<(), JsError> {
        let speech = this.with(|native| native.speech.clone());
        speech.set_speech_rate(rate).await.map_err(into_js)
    }

    pub async fn set_pitch(this: Instance<Self>, pitch: f32) -> Result<(), JsError> {
        let speech = this.with(|native| native.speech.clone());
        speech.set_pitch(pitch).await.map_err(into_js)
    }

    pub async fn set_volume(this: Instance<Self>, volume: f32) -> Result<(), JsError> {
        let speech = this.with(|native| native.speech.clone());
        speech.set_volume(volume).await.map_err(into_js)
    }

    pub async fn set_silence(this: Instance<Self>, silence_ms: u32) -> Result<(), JsError> {
        let speech = this.with(|native| native.speech.clone());
        speech.set_silence(silence_ms).await.map_err(into_js)
    }

    pub async fn voices(this: Instance<Self>) -> Result<Vec<NativeVoice>, JsError> {
        let speech = this.with(|native| native.speech.clone());
        let voices = speech.voices().await;
        Ok(voices.into_iter().map(to_native_voice).collect())
    }

    pub async fn engines(this: Instance<Self>) -> Result<Vec<NativeEngine>, JsError> {
        let speech = this.with(|native| native.speech.clone());
        let engines = speech.engines().await;
        Ok(engines.into_iter().map(to_native_engine).collect())
    }

    pub async fn languages(this: Instance<Self>) -> Result<Vec<String>, JsError> {
        let speech = this.with(|native| native.speech.clone());
        Ok(speech.languages().await)
    }

    pub async fn is_language_available(
        this: Instance<Self>,
        language: String,
    ) -> Result<bool, JsError> {
        let speech = this.with(|native| native.speech.clone());
        Ok(speech.is_language_available(&language).await)
    }

    pub async fn max_speech_input_length(this: Instance<Self>) -> Result<Option<usize>, JsError> {
        let speech = this.with(|native| native.speech.clone());
        Ok(speech.max_speech_input_length().await)
    }

    #[overload(fn(handler: Callback<NativeUtteranceEvent>))]
    pub fn set_event_handler(
        this: Instance<Self>,
        #[args(handler)] handler: Callback<NativeUtteranceEvent>,
        cx: CallCx<'_>,
    ) {
        let speech = this.with(|native| native.speech.clone());
        let receiver = wire(&speech);
        cx.start(deliver(receiver, move |event| handler.post(event)));
    }
}

fn wire(speech: &Speech) -> mpsc::UnboundedReceiver<NativeUtteranceEvent> {
    let (sender, receiver) = mpsc::unbounded_channel();
    speech.set_event_handler(move |event| {
        let _ = sender.send(to_native_event(event));
    });
    receiver
}

async fn deliver(
    mut receiver: mpsc::UnboundedReceiver<NativeUtteranceEvent>,
    post: impl Fn(NativeUtteranceEvent),
) {
    while let Some(event) = receiver.recv().await {
        post(event);
    }
}

fn into_js(error: SpeechError) -> JsError {
    let thrown = JsError::Error(error.message().to_owned()).with_code(error.code());
    match error.status() {
        Some(status) => thrown.with("status", status),
        None => thrown,
    }
}

fn to_native_voice(voice: Voice) -> NativeVoice {
    NativeVoice {
        id: voice.id,
        name: voice.name,
        language: voice.language,
        network_required: voice.network_required,
        installed: voice.installed,
    }
}

fn to_native_engine(engine: Engine) -> NativeEngine {
    NativeEngine {
        name: engine.name,
        label: engine.label,
        default: engine.default,
    }
}

fn to_native_event(event: UtteranceEvent) -> NativeUtteranceEvent {
    let mut error_status = None;
    let (kind, location, length, error_code, error_message) = match event.kind {
        UtteranceEventKind::Start => ("start", None, None, None, None),
        UtteranceEventKind::Progress { location, length } => (
            "progress",
            Some(location as f64),
            Some(length as f64),
            None,
            None,
        ),
        UtteranceEventKind::Finish => ("finish", None, None, None, None),
        UtteranceEventKind::Cancel => ("cancel", None, None, None, None),
        UtteranceEventKind::Error(error) => {
            error_status = error.status().map(|status| status as f64);
            (
                "error",
                None,
                None,
                Some(error.code().to_owned()),
                Some(error.message().to_owned()),
            )
        }
    };
    NativeUtteranceEvent {
        utterance_id: event.utterance_id,
        kind: kind.to_owned(),
        location,
        length,
        error_code,
        error_message,
        error_status,
    }
}

#[native_module("nsh-text-to-speech/native")]
fn native(registry: &mut Registry) {
    registry.class::<NativeSpeech>();
}

#[cfg(test)]
mod tests {
    use std::future::Future;

    use super::*;

    fn time_limit() -> std::sync::mpsc::Sender<()> {
        let (done, watching) = std::sync::mpsc::channel::<()>();
        let test = std::thread::current().name().unwrap_or("a test").to_owned();
        std::thread::spawn(move || {
            let waited = watching.recv_timeout(std::time::Duration::from_secs(60));
            if waited == Err(std::sync::mpsc::RecvTimeoutError::Timeout) {
                use std::io::Write as _;
                let _ = writeln!(std::io::stderr(), "{test} did not finish within 60 s");
                std::process::exit(101);
            }
        });
        done
    }

    fn run<F: Future>(future: F) -> F::Output {
        let _watchdog = time_limit();
        tokio::runtime::Builder::new_current_thread()
            .enable_time()
            .build()
            .unwrap()
            .block_on(async {
                let local = tokio::task::LocalSet::new();
                local.run_until(future).await
            })
    }

    async fn settle(ready: impl Fn() -> bool) {
        for _ in 0..1000 {
            if ready() {
                return;
            }
            tokio::task::yield_now().await;
        }
        panic!("the utterance never started");
    }

    fn native_with_fake() -> (Instance<NativeSpeech>, FakeBackend) {
        let fake = FakeBackend::new();
        let native = Instance::new(NativeSpeech {
            speech: Speech::with_backend(Box::new(fake.clone())),
        });
        (native, fake)
    }

    #[test]
    fn the_js_error_carries_the_code_and_the_message() {
        let error = into_js(SpeechError::new(ErrorKind::Busy).with_status(7));
        assert_eq!(error.code(), Some("ERR_TTS_BUSY"));
        assert_eq!(error.message(), ErrorKind::Busy.message());
    }

    #[test]
    fn the_js_error_carries_the_engine_status() {
        let error = into_js(SpeechError::new(ErrorKind::Backend).with_status(-8));
        let JsError::Fields(fields) = error else {
            panic!("an error with properties");
        };
        assert_eq!(
            fields.field("status").and_then(|status| status.as_i64()),
            Some(-8)
        );
    }

    #[test]
    fn a_voice_maps_field_for_field() {
        let voice = to_native_voice(Voice {
            id: "v".to_owned(),
            name: "V".to_owned(),
            language: "en-US".to_owned(),
            network_required: true,
            installed: false,
        });
        assert_eq!(voice.id, "v");
        assert_eq!(voice.name, "V");
        assert_eq!(voice.language, "en-US");
        assert!(voice.network_required);
        assert!(!voice.installed);
    }

    #[test]
    fn an_engine_maps_field_for_field() {
        let engine = to_native_engine(Engine {
            name: "com.example.tts".to_owned(),
            label: "Example TTS".to_owned(),
            default: false,
        });
        assert_eq!(engine.name, "com.example.tts");
        assert_eq!(engine.label, "Example TTS");
        assert!(!engine.default);
    }

    #[test]
    fn every_event_maps_to_the_shape_tsx_reads() {
        let event = |kind| {
            to_native_event(UtteranceEvent {
                utterance_id: 3,
                kind,
            })
        };
        let start = event(UtteranceEventKind::Start);
        assert_eq!((start.kind.as_str(), start.utterance_id), ("start", 3));
        assert_eq!((start.location, start.length), (None, None));
        assert_eq!((start.error_code, start.error_message), (None, None));

        let progress = event(UtteranceEventKind::Progress {
            location: 5,
            length: 11,
        });
        assert_eq!(progress.kind, "progress");
        assert_eq!(
            (progress.location, progress.length),
            (Some(5.0), Some(11.0))
        );

        assert_eq!(event(UtteranceEventKind::Finish).kind, "finish");
        assert_eq!(event(UtteranceEventKind::Cancel).kind, "cancel");

        let error = event(UtteranceEventKind::Error(SpeechError::new(
            ErrorKind::SynthesisFailed,
        )));
        assert_eq!(error.kind, "error");
        assert_eq!(
            error.error_code.as_deref(),
            Some("ERR_TTS_SYNTHESIS_FAILED")
        );
        assert_eq!(
            error.error_message.as_deref(),
            Some(ErrorKind::SynthesisFailed.message())
        );
        assert_eq!(error.error_status, None);

        let refused = SpeechError::new(ErrorKind::Backend).with_status(-8);
        assert_eq!(
            event(UtteranceEventKind::Error(refused)).error_status,
            Some(-8.0)
        );
    }

    #[test]
    fn invalid_arguments_reject_with_the_code_before_the_backend() {
        let (native, fake) = native_with_fake();
        run(async {
            let speak = NativeSpeech::speak(native.clone(), " ".to_owned(), true)
                .await
                .unwrap_err();
            assert_eq!(speak.code(), Some("ERR_TTS_INVALID_ARGUMENT"));
            let language = NativeSpeech::set_language(native.clone(), "\t".to_owned())
                .await
                .unwrap_err();
            assert_eq!(language.code(), Some("ERR_TTS_INVALID_ARGUMENT"));
            let rate = NativeSpeech::set_speech_rate(native.clone(), 1.5)
                .await
                .unwrap_err();
            assert_eq!(rate.code(), Some("ERR_TTS_INVALID_ARGUMENT"));
            let pitch = NativeSpeech::set_pitch(native.clone(), 2.5)
                .await
                .unwrap_err();
            assert_eq!(pitch.code(), Some("ERR_TTS_INVALID_ARGUMENT"));
            let volume = NativeSpeech::set_volume(native.clone(), -0.1)
                .await
                .unwrap_err();
            assert_eq!(volume.code(), Some("ERR_TTS_INVALID_ARGUMENT"));
        });
        assert_eq!(fake.speaks(), 0);
        assert_eq!(fake.last_language(), None);
        assert_eq!(fake.last_rate(), None);
    }

    #[test]
    fn settings_reach_the_speech_behind_the_class() {
        let (native, fake) = native_with_fake();
        run(async {
            NativeSpeech::set_speech_rate(native.clone(), 0.5)
                .await
                .unwrap();
            NativeSpeech::set_pitch(native.clone(), 1.5).await.unwrap();
            NativeSpeech::set_volume(native.clone(), 0.25)
                .await
                .unwrap();
            NativeSpeech::set_silence(native.clone(), 250)
                .await
                .unwrap();
            NativeSpeech::set_language(native.clone(), "en-GB".to_owned())
                .await
                .unwrap();
            NativeSpeech::set_voice(native.clone(), "fake-voice".to_owned())
                .await
                .unwrap();
        });
        assert_eq!(fake.last_rate(), Some(0.5));
        assert_eq!(fake.last_pitch(), Some(1.5));
        assert_eq!(fake.last_volume(), Some(0.25));
        assert_eq!(fake.last_silence(), Some(250));
        assert_eq!(fake.last_language().as_deref(), Some("en-GB"));
        assert_eq!(fake.last_voice().as_deref(), Some("fake-voice"));
    }

    #[test]
    fn an_unknown_voice_keeps_its_rejection_code() {
        let (native, fake) = native_with_fake();
        run(async {
            let error = NativeSpeech::set_voice(native.clone(), "no-such-voice".to_owned())
                .await
                .unwrap_err();
            assert_eq!(error.code(), Some("ERR_TTS_VOICE_NOT_FOUND"));
        });
        assert_eq!(fake.last_voice(), None, "the platform is not asked");
    }

    #[test]
    fn the_class_speaks_and_stops_through_the_fake() {
        let (native, fake) = native_with_fake();
        run(async {
            NativeSpeech::await_speak_completion(native.clone(), true);
            let call = {
                let native = native.clone();
                tokio::task::spawn_local(async move {
                    NativeSpeech::speak(native, "Hello".to_owned(), true).await
                })
            };
            settle(|| fake.pending_id().is_some()).await;
            assert!(NativeSpeech::is_speaking(native.clone()).await.unwrap());

            NativeSpeech::stop(native.clone()).await.unwrap();
            let cancelled = call.await.unwrap().unwrap_err();
            assert_eq!(cancelled.code(), Some("ERR_TTS_CANCELLED"));
            assert!(!NativeSpeech::is_speaking(native.clone()).await.unwrap());
        });
    }

    #[test]
    fn the_class_pauses_and_resumes_or_reports_not_speaking() {
        let (native, _fake) = native_with_fake();
        run(async {
            let idle = NativeSpeech::pause(native.clone()).await.unwrap_err();
            assert_eq!(idle.code(), Some("ERR_TTS_NOT_SPEAKING"));
            let unpaused = NativeSpeech::resume(native.clone()).await.unwrap_err();
            assert_eq!(unpaused.code(), Some("ERR_TTS_NOT_SPEAKING"));

            NativeSpeech::speak(native.clone(), "Hello".to_owned(), true)
                .await
                .unwrap();
            NativeSpeech::pause(native.clone()).await.unwrap();
            NativeSpeech::resume(native).await.unwrap();
        });
    }

    #[test]
    fn synthesize_returns_the_wav_without_speaking() {
        let (native, _fake) = native_with_fake();
        run(async {
            let bytes = NativeSpeech::synthesize(native, "hello".to_owned())
                .await
                .unwrap();
            assert!(bytes.starts_with(b"RIFF"));
            assert!(bytes.len() >= 44);
        });
    }

    #[test]
    fn init_passes_the_engine_answer_through() {
        let (native, fake) = native_with_fake();
        run(async {
            NativeSpeech::init(native.clone()).await.unwrap();
            fake.set_init(Err(SpeechError::new(ErrorKind::EngineMissing)));
            let error = NativeSpeech::init(native).await.unwrap_err();
            assert_eq!(error.code(), Some("ERR_TTS_ENGINE_MISSING"));
        });
    }

    #[test]
    fn the_lists_map_into_the_shapes_tsx_reads() {
        let (native, _fake) = native_with_fake();
        run(async {
            let voices = NativeSpeech::voices(native.clone()).await.unwrap();
            assert_eq!(voices.len(), 2);
            assert_eq!(voices[0].id, "fake-voice");
            assert_eq!(voices[0].language, "en-US");
            assert!(voices[0].installed);
            assert!(!voices[0].network_required);

            let engines = NativeSpeech::engines(native.clone()).await.unwrap();
            assert_eq!(engines.len(), 1);
            assert_eq!(engines[0].label, "Fake TTS");

            let languages = NativeSpeech::languages(native.clone()).await.unwrap();
            assert_eq!(languages, ["en-US", "en-GB"]);
            assert!(
                NativeSpeech::is_language_available(native.clone(), "en-US".to_owned())
                    .await
                    .unwrap()
            );
            let limit = NativeSpeech::max_speech_input_length(native).await.unwrap();
            assert_eq!(limit, Some(4000));
        });
    }

    #[test]
    fn wired_events_reach_their_post_in_order_until_replaced() {
        let fake = FakeBackend::new();
        let speech = Speech::with_backend(Box::new(fake.clone()));
        let first = wire(&speech);
        let seen = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
        let into_seen = std::rc::Rc::clone(&seen);
        run(async {
            let delivery = tokio::task::spawn_local(deliver(first, move |event| {
                into_seen.borrow_mut().push(event);
            }));
            speech.speak("Hello", false).await.unwrap();
            assert!(fake.progress_utterance(2, 5));
            assert!(fake.finish_utterance());
            settle(|| seen.borrow().len() == 3).await;
            drop(wire(&speech));
            settle(|| delivery.is_finished()).await;
            assert!(delivery.await.is_ok());
        });
        let seen = seen.borrow();
        assert_eq!(
            seen.iter()
                .map(|event| event.kind.as_str())
                .collect::<Vec<_>>(),
            ["start", "progress", "finish"]
        );
        assert!(seen.iter().all(|event| event.utterance_id == 1));
        assert_eq!((seen[1].location, seen[1].length), (Some(2.0), Some(5.0)));
    }

    #[test]
    fn the_native_module_registers_the_speech_class() {
        let mut registry = Registry::new();
        native(&mut registry);
        native(&mut registry);
        let names: Vec<_> = registry
            .class_specs()
            .iter()
            .map(|class| class.name)
            .collect();
        assert_eq!(names, ["NativeSpeech"]);
    }

    #[test]
    #[should_panic(expected = "the utterance never started")]
    fn settle_fails_the_test_when_no_utterance_ever_starts() {
        run(async {
            settle(|| false).await;
        });
    }

    #[test]
    #[cfg(target_vendor = "apple")]
    fn the_platform_backend_answers_queries_without_audio() {
        let _turn = crate::platform::test_turn();
        let native = Instance::new(NativeSpeech::new().expect("this Apple host has speech"));
        let bound = std::time::Duration::from_secs(30);
        run(async {
            let init = tokio::time::timeout(bound, NativeSpeech::init(native.clone())).await;
            assert!(init.is_ok(), "init settles");
            let speaking = tokio::time::timeout(bound, NativeSpeech::is_speaking(native.clone()))
                .await
                .expect("is_speaking settles")
                .unwrap();
            assert!(!speaking);

            let voices = tokio::time::timeout(bound, NativeSpeech::voices(native.clone()))
                .await
                .expect("voices settles")
                .unwrap();
            assert!(!voices.is_empty(), "this host lists its voices");

            let engines = tokio::time::timeout(bound, NativeSpeech::engines(native.clone()))
                .await
                .expect("engines settles")
                .unwrap();
            assert_eq!(
                engines.first().map(|engine| engine.label.as_str()),
                Some("AVSpeechSynthesizer")
            );

            let languages = tokio::time::timeout(bound, NativeSpeech::languages(native.clone()))
                .await
                .expect("languages settles")
                .unwrap();
            assert!(languages.iter().any(|language| language == "en-US"));

            let limit =
                tokio::time::timeout(bound, NativeSpeech::max_speech_input_length(native.clone()))
                    .await
                    .expect("the limit settles")
                    .unwrap();
            assert_eq!(limit, None, "AVFoundation documents no limit");
        });
    }
}
