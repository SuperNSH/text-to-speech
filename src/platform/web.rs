use std::{cell::RefCell, collections::VecDeque, future::ready, rc::Rc};

use tokio::sync::oneshot;
use wasm_bindgen::{JsCast, JsValue, closure::Closure, prelude::wasm_bindgen};
use web_sys::{
    SpeechSynthesis, SpeechSynthesisEvent, SpeechSynthesisUtterance, SpeechSynthesisVoice,
};

use super::rate_multiplier;
use crate::{
    backend::{Backend, BackendFuture, EventSink},
    error::{ErrorKind, SpeechError},
    options::{Engine, UtteranceEvent, UtteranceEventKind, UtteranceId, Voice},
};

#[wasm_bindgen]
unsafe extern "C" {
    #[wasm_bindgen(js_name = "SpeechSynthesisErrorEvent")]
    type ErrorEvent;

    #[wasm_bindgen(method, getter)]
    fn error(this: &ErrorEvent) -> String;
}

pub(crate) struct NativeBackend;

#[derive(Clone)]
struct Settings {
    rate: Option<f32>,
    pitch: Option<f32>,
    volume: Option<f32>,
    language: Option<String>,
    voice: Option<String>,
    silence_ms: u32,
}

struct Waiting {
    id: UtteranceId,
    text: String,
    sink: EventSink,
}

struct Live {
    sink: Rc<dyn Fn(UtteranceEvent) + Send>,
    terminal: bool,
}

struct WebState {
    settings: Settings,
    next_id: UtteranceId,
    current: Option<(UtteranceId, Rc<RefCell<Live>>)>,
    queue: VecDeque<Waiting>,
    paused: bool,
}

std::thread_local! {
    static STATE: RefCell<WebState> = const { RefCell::new(WebState {
        settings: Settings {
            rate: None,
            pitch: None,
            volume: None,
            language: None,
            voice: None,
            silence_ms: 0,
        },
        next_id: 1,
        current: None,
        queue: VecDeque::new(),
        paused: false,
    }) };
}

fn with_state<T>(run: impl FnOnce(&mut WebState) -> T) -> T {
    STATE.with(|state| run(&mut state.borrow_mut()))
}

fn synthesis() -> Option<SpeechSynthesis> {
    web_sys::window().and_then(|window| {
        window
            .speech_synthesis()
            .ok()
            .filter(|synthesis| !JsValue::from(synthesis.clone()).is_undefined())
    })
}

fn report(live: &Rc<RefCell<Live>>, id: UtteranceId, kind: UtteranceEventKind, terminal: bool) {
    let sink = {
        let mut live = live.borrow_mut();
        if live.terminal {
            return;
        }
        if terminal {
            live.terminal = true;
        }
        Rc::clone(&live.sink)
    };
    sink(UtteranceEvent {
        utterance_id: id,
        kind,
    });
}

fn set_current(id: UtteranceId, live: &Rc<RefCell<Live>>) {
    with_state(|state| state.current = Some((id, Rc::clone(live))));
}

fn clear_current(id: UtteranceId) {
    with_state(|state| {
        if state
            .current
            .as_ref()
            .is_some_and(|(current, _)| *current == id)
        {
            state.current = None;
        }
    });
}

fn is_current(id: UtteranceId) -> bool {
    with_state(|state| {
        state
            .current
            .as_ref()
            .is_some_and(|(current, _)| *current == id)
    })
}

fn unlatch() {
    if with_state(|state| state.paused) {
        with_state(|state| state.paused = false);
        if let Some(synthesis) = synthesis() {
            synthesis.resume();
        }
    }
}

fn finished(live: &Rc<RefCell<Live>>, id: UtteranceId, kind: UtteranceEventKind) {
    report(live, id, kind, true);
    clear_current(id);
    unlatch();
    run_queue();
}

fn speak(text: &str, interrupt: bool, sink: EventSink) -> Result<Option<UtteranceId>, SpeechError> {
    let Some(synthesis) = synthesis() else {
        return Err(SpeechError::new(ErrorKind::NotAvailable));
    };
    let (id, queued, settings, cancelled) = with_state(|state| {
        let id = state.next_id;
        state.next_id += 1;
        let cancelled = if interrupt {
            state.current.take()
        } else {
            None
        };
        (
            id,
            state.current.is_some(),
            state.settings.clone(),
            cancelled,
        )
    });
    if queued {
        with_state(|state| {
            state.queue.push_back(Waiting {
                id,
                text: text.to_owned(),
                sink,
            })
        });
        return Ok(Some(id));
    }
    if let Some((old_id, old_live)) = cancelled {
        synthesis.cancel();
        unlatch();
        report(&old_live, old_id, UtteranceEventKind::Cancel, true);
    }
    if !begin(settings, id, text.to_owned(), sink) {
        run_queue();
    }
    Ok(Some(id))
}

fn begin(settings: Settings, id: UtteranceId, text: String, sink: EventSink) -> bool {
    let live = Rc::new(RefCell::new(Live {
        sink: Rc::from(sink),
        terminal: false,
    }));
    set_current(id, &live);
    let Some(window) = web_sys::window() else {
        finished(
            &live,
            id,
            UtteranceEventKind::Error(SpeechError::new(ErrorKind::NotAvailable)),
        );
        return false;
    };
    let silence = i32::try_from(settings.silence_ms).unwrap_or(i32::MAX);
    let hand_over = Closure::<dyn Fn()>::new({
        let live = Rc::clone(&live);
        move || {
            if !is_current(id) {
                return;
            }
            let Some(synthesis) = synthesis() else {
                finished(
                    &live,
                    id,
                    UtteranceEventKind::Error(SpeechError::new(ErrorKind::NotAvailable)),
                );
                return;
            };
            if !start(&synthesis, &settings, id, &text, &live) {
                finished(
                    &live,
                    id,
                    UtteranceEventKind::Error(SpeechError::new(ErrorKind::Backend)),
                );
            }
        }
    });
    if window
        .set_timeout_with_callback_and_timeout_and_arguments_0(
            hand_over.into_js_value().unchecked_ref(),
            silence,
        )
        .is_err()
    {
        finished(
            &live,
            id,
            UtteranceEventKind::Error(SpeechError::new(ErrorKind::Backend)),
        );
        return false;
    }
    true
}

fn start(
    synthesis: &SpeechSynthesis,
    settings: &Settings,
    id: UtteranceId,
    text: &str,
    live: &Rc<RefCell<Live>>,
) -> bool {
    let Ok(utterance) = SpeechSynthesisUtterance::new_with_text(text) else {
        return false;
    };
    if let Some(rate) = settings.rate {
        utterance.set_rate(map_rate(rate));
    }
    if let Some(pitch) = settings.pitch {
        utterance.set_pitch(map_pitch(pitch));
    }
    if let Some(volume) = settings.volume {
        utterance.set_volume(volume);
    }
    if let Some(language) = &settings.language {
        utterance.set_lang(language);
    }
    if let Some(voice_id) = &settings.voice {
        for voice in synthesis.get_voices().to_vec() {
            let Ok(voice) = voice.dyn_into::<SpeechSynthesisVoice>() else {
                continue;
            };
            if voice.voice_uri() == *voice_id {
                utterance.set_voice(Some(&voice));
                break;
            }
        }
    }
    wire(&utterance, id, live);
    synthesis.speak(&utterance);
    schedule_heartbeat(id);
    true
}

fn wire(utterance: &SpeechSynthesisUtterance, id: UtteranceId, live: &Rc<RefCell<Live>>) {
    let onstart = Closure::<dyn Fn(JsValue)>::new({
        let live = Rc::clone(live);
        move |_event: JsValue| report(&live, id, UtteranceEventKind::Start, false)
    });
    utterance.set_onstart(Some(onstart.into_js_value().unchecked_ref()));
    let onboundary = Closure::<dyn Fn(JsValue)>::new({
        let live = Rc::clone(live);
        move |event: JsValue| {
            let Ok(event) = event.dyn_into::<SpeechSynthesisEvent>() else {
                return;
            };
            report(
                &live,
                id,
                UtteranceEventKind::Progress {
                    location: u64::from(event.char_index()),
                    length: u64::from(event.char_length().unwrap_or(0)),
                },
                false,
            );
        }
    });
    utterance.set_onboundary(Some(onboundary.into_js_value().unchecked_ref()));
    let onend = Closure::<dyn Fn(JsValue)>::new({
        let live = Rc::clone(live);
        move |_event: JsValue| finished(&live, id, UtteranceEventKind::Finish)
    });
    utterance.set_onend(Some(onend.into_js_value().unchecked_ref()));
    let onerror = Closure::<dyn Fn(JsValue)>::new({
        let live = Rc::clone(live);
        move |event: JsValue| {
            let kind = event.dyn_into::<ErrorEvent>().ok().map_or_else(
                || UtteranceEventKind::Error(SpeechError::new(ErrorKind::Backend)),
                |event| terminal_for_error(&event.error()),
            );
            finished(&live, id, kind);
        }
    });
    utterance.set_onerror(Some(onerror.into_js_value().unchecked_ref()));
}

const HEARTBEAT_MS: i32 = 5000;

fn schedule_heartbeat(id: UtteranceId) {
    let Some(window) = web_sys::window() else {
        return;
    };
    let tick = Closure::<dyn Fn()>::new(move || {
        if !is_current(id) {
            return;
        }
        if !with_state(|state| state.paused)
            && let Some(synthesis) = synthesis()
        {
            synthesis.resume();
        }
        schedule_heartbeat(id);
    });
    let _ = window.set_timeout_with_callback_and_timeout_and_arguments_0(
        tick.into_js_value().unchecked_ref(),
        HEARTBEAT_MS,
    );
}

fn run_queue() {
    loop {
        let next = with_state(|state| {
            if state.current.is_none() {
                state
                    .queue
                    .pop_front()
                    .map(|waiting| (waiting, state.settings.clone()))
            } else {
                None
            }
        });
        let Some((Waiting { id, text, sink }, settings)) = next else {
            return;
        };
        if begin(settings, id, text, sink) {
            return;
        }
    }
}

fn map_rate(rate: f32) -> f32 {
    rate_multiplier(rate)
}

fn map_pitch(pitch: f32) -> f32 {
    pitch.clamp(0.0, 2.0)
}

const VOICE_WAIT_MS: i32 = 2000;

fn listed_voices(synthesis: &SpeechSynthesis) -> Vec<SpeechSynthesisVoice> {
    synthesis
        .get_voices()
        .to_vec()
        .into_iter()
        .filter_map(|value| value.dyn_into::<SpeechSynthesisVoice>().ok())
        .collect()
}

async fn loaded_voices() -> Result<Vec<SpeechSynthesisVoice>, SpeechError> {
    let unavailable = || SpeechError::new(ErrorKind::NotAvailable);
    let synthesis = synthesis().ok_or_else(unavailable)?;
    let voices = listed_voices(&synthesis);
    if !voices.is_empty() {
        return Ok(voices);
    }
    let window = web_sys::window().ok_or_else(unavailable)?;
    let (sender, changed) = oneshot::channel::<()>();
    let sender = RefCell::new(Some(sender));
    let wake = Closure::<dyn Fn()>::new(move || {
        if let Some(sender) = sender.borrow_mut().take() {
            let _ = sender.send(());
        }
    })
    .into_js_value();
    synthesis
        .add_event_listener_with_callback("voiceschanged", wake.unchecked_ref())
        .map_err(|_| SpeechError::new(ErrorKind::Backend))?;
    let timer = window
        .set_timeout_with_callback_and_timeout_and_arguments_0(wake.unchecked_ref(), VOICE_WAIT_MS);
    if timer.is_ok() {
        let _ = changed.await;
    }
    let _ = synthesis.remove_event_listener_with_callback("voiceschanged", wake.unchecked_ref());
    Ok(listed_voices(&synthesis))
}

fn language_matches(voice: &str, tag: &str) -> bool {
    let normal = |tag: &str| tag.replace('_', "-").to_ascii_lowercase();
    let (voice, tag) = (normal(voice), normal(tag));
    let narrows = |long: &str, short: &str| {
        long.strip_prefix(short)
            .is_some_and(|rest| rest.is_empty() || rest.starts_with('-'))
    };
    narrows(&voice, &tag) || narrows(&tag, &voice)
}

fn terminal_for_error(error: &str) -> UtteranceEventKind {
    match error {
        "canceled" | "interrupted" => UtteranceEventKind::Cancel,
        "language-unavailable" => {
            UtteranceEventKind::Error(SpeechError::new(ErrorKind::LanguageNotSupported))
        }
        "voice-unavailable" => {
            UtteranceEventKind::Error(SpeechError::new(ErrorKind::VoiceNotFound))
        }
        "synthesis-failed" | "text-too-long" | "invalid-argument" => {
            UtteranceEventKind::Error(SpeechError::new(ErrorKind::SynthesisFailed))
        }
        _ => UtteranceEventKind::Error(SpeechError::new(ErrorKind::Backend)),
    }
}

fn voice_of(voice: SpeechSynthesisVoice) -> Voice {
    Voice {
        id: voice.voice_uri(),
        name: voice.name(),
        language: voice.lang(),
        network_required: !voice.local_service(),
        installed: true,
    }
}

impl Backend for NativeBackend {
    fn init(&self) -> BackendFuture<'_, Result<(), SpeechError>> {
        Box::pin(ready(if synthesis().is_some() {
            Ok(())
        } else {
            Err(SpeechError::new(ErrorKind::NotAvailable))
        }))
    }

    fn is_available(&self) -> BackendFuture<'_, Result<bool, SpeechError>> {
        Box::pin(ready(Ok(synthesis().is_some())))
    }

    fn speak(
        &self,
        text: &str,
        interrupt: bool,
        on_event: EventSink,
    ) -> BackendFuture<'_, Result<Option<u64>, SpeechError>> {
        Box::pin(ready(speak(text, interrupt, on_event)))
    }

    fn stop(&self) -> BackendFuture<'_, Result<(), SpeechError>> {
        let (current, waiting) = with_state(|state| {
            (
                state.current.take(),
                std::mem::take(&mut state.queue)
                    .into_iter()
                    .collect::<Vec<_>>(),
            )
        });
        if let Some((id, live)) = current {
            if let Some(synthesis) = synthesis() {
                synthesis.cancel();
            }
            unlatch();
            report(&live, id, UtteranceEventKind::Cancel, true);
        }
        for Waiting { id, sink, .. } in waiting {
            sink(UtteranceEvent {
                utterance_id: id,
                kind: UtteranceEventKind::Cancel,
            });
        }
        Box::pin(ready(Ok(())))
    }

    fn pause(&self) -> BackendFuture<'_, Result<(), SpeechError>> {
        let current = with_state(|state| state.current.is_some());
        Box::pin(ready(match synthesis() {
            Some(synthesis) if current || synthesis.speaking() => {
                with_state(|state| state.paused = true);
                synthesis.pause();
                Ok(())
            }
            Some(_) => Err(SpeechError::new(ErrorKind::NotSpeaking)),
            None => Err(SpeechError::new(ErrorKind::NotAvailable)),
        }))
    }

    fn resume(&self) -> BackendFuture<'_, Result<(), SpeechError>> {
        let paused = with_state(|state| state.paused);
        Box::pin(ready(match synthesis() {
            Some(synthesis) if paused => {
                with_state(|state| state.paused = false);
                synthesis.resume();
                Ok(())
            }
            Some(_) => Err(SpeechError::new(ErrorKind::NotSpeaking)),
            None => Err(SpeechError::new(ErrorKind::NotAvailable)),
        }))
    }

    fn is_speaking(&self) -> BackendFuture<'_, Result<bool, SpeechError>> {
        let queued = with_state(|state| state.current.is_some() || !state.queue.is_empty());
        let speaking = queued || synthesis().is_some_and(|synthesis| synthesis.speaking());
        Box::pin(ready(Ok(speaking)))
    }

    fn synthesize(&self, _text: &str) -> BackendFuture<'_, Result<Vec<u8>, SpeechError>> {
        Box::pin(ready(Err(SpeechError::new(ErrorKind::NotAvailable))))
    }

    fn voices(&self) -> BackendFuture<'_, Result<Vec<Voice>, SpeechError>> {
        Box::pin(async { Ok(loaded_voices().await?.into_iter().map(voice_of).collect()) })
    }

    fn engines(&self) -> BackendFuture<'_, Result<Vec<Engine>, SpeechError>> {
        Box::pin(ready(if synthesis().is_some() {
            Ok(vec![Engine {
                name: "web-speech".to_owned(),
                label: "Web Speech API".to_owned(),
                default: true,
            }])
        } else {
            Err(SpeechError::new(ErrorKind::NotAvailable))
        }))
    }

    fn languages(&self) -> BackendFuture<'_, Result<Vec<String>, SpeechError>> {
        Box::pin(async {
            let mut languages: Vec<String> = loaded_voices()
                .await?
                .into_iter()
                .map(|voice| voice.lang())
                .collect();
            languages.sort();
            languages.dedup();
            Ok(languages)
        })
    }

    fn max_speech_input_length(&self) -> BackendFuture<'_, Result<Option<usize>, SpeechError>> {
        Box::pin(ready(Ok(None)))
    }

    fn set_language(&self, tag: &str) -> BackendFuture<'_, Result<(), SpeechError>> {
        let tag = tag.to_owned();
        Box::pin(async move {
            let voices = loaded_voices().await?;
            if !voices.is_empty()
                && !voices
                    .iter()
                    .any(|voice| language_matches(&voice.lang(), &tag))
            {
                return Err(SpeechError::new(ErrorKind::LanguageNotSupported));
            }
            with_state(|state| {
                state.settings.language = Some(tag);
                state.settings.voice = None;
            });
            Ok(())
        })
    }

    fn set_voice(&self, id: &str) -> BackendFuture<'_, Result<(), SpeechError>> {
        with_state(|state| state.settings.voice = Some(id.to_owned()));
        Box::pin(ready(Ok(())))
    }

    fn set_rate(&self, rate: f32) -> BackendFuture<'_, Result<(), SpeechError>> {
        with_state(|state| state.settings.rate = Some(rate));
        Box::pin(ready(Ok(())))
    }

    fn set_pitch(&self, pitch: f32) -> BackendFuture<'_, Result<(), SpeechError>> {
        with_state(|state| state.settings.pitch = Some(pitch));
        Box::pin(ready(Ok(())))
    }

    fn set_volume(&self, volume: f32) -> BackendFuture<'_, Result<(), SpeechError>> {
        with_state(|state| state.settings.volume = Some(volume));
        Box::pin(ready(Ok(())))
    }

    fn set_silence(&self, ms: u32) -> BackendFuture<'_, Result<(), SpeechError>> {
        with_state(|state| state.settings.silence_ms = ms);
        Box::pin(ready(Ok(())))
    }

    fn clear_voice(&self) -> BackendFuture<'_, Result<(), SpeechError>> {
        with_state(|state| state.settings.voice = None);
        Box::pin(ready(Ok(())))
    }
}

#[cfg(all(test, target_arch = "wasm32"))]
mod tests {
    use wasm_bindgen_futures::JsFuture;
    use wasm_bindgen_test::{wasm_bindgen_test, wasm_bindgen_test_configure};

    use super::*;

    wasm_bindgen_test_configure!(run_in_browser);

    #[wasm_bindgen(inline_js = "
        export function install(loaded) {
            const voice = (uri, lang) => Object.create(SpeechSynthesisVoice.prototype, {
                voiceURI: { value: uri }, name: { value: uri }, lang: { value: lang }, localService: { value: true },
            });
            const all = [voice('fr', 'fr-FR'), voice('de', 'de-DE'), voice('en', 'en-US')];
            const synthesis = new EventTarget();
            let voices = loaded ? all : [];
            synthesis.spoken = [];
            synthesis.speaking = false;
            synthesis.getVoices = () => {
                if (voices.length === 0 && !synthesis.loading) {
                    synthesis.loading = true;
                    setTimeout(() => {
                        voices = all;
                        synthesis.dispatchEvent(new Event('voiceschanged'));
                    }, 50);
                }
                return voices;
            };
            synthesis.speak = (utterance) => synthesis.spoken.push(utterance);
            synthesis.cancel = () => {};
            synthesis.pause = () => {};
            synthesis.resume = () => {};
            Object.defineProperty(window, 'speechSynthesis', { configurable: true, value: synthesis });
            window.SpeechSynthesisUtterance = class {
                constructor(text) { this.text = text; this.lang = ''; this.voice = null; this.pitch = 1; this.rate = 1; }
            };
        }
        export function spoken() {
            return window.speechSynthesis.spoken.map((u) => [u.text, u.voice ? u.voice.voiceURI : '', u.lang, u.pitch, u.rate].join('|'));
        }
        export function later(ms) {
            return new Promise((resolve) => setTimeout(resolve, ms));
        }
    ")]
    unsafe extern "C" {
        fn install(loaded: bool);
        fn spoken() -> Vec<String>;
        fn later(ms: i32) -> js_sys::Promise;
    }

    async fn wait(ms: i32) {
        JsFuture::from(later(ms)).await.unwrap();
    }

    async fn said(text: &str) -> Vec<String> {
        NativeBackend
            .speak(text, true, Box::new(|_| ()))
            .await
            .unwrap();
        wait(20).await;
        spoken()
    }

    #[wasm_bindgen_test]
    async fn voices_wait_for_the_browser_to_load_them() {
        install(false);
        let voices = NativeBackend.voices().await.unwrap();
        assert_eq!(voices.len(), 3);
    }

    #[wasm_bindgen_test]
    async fn languages_wait_for_the_browser_to_load_them() {
        install(false);
        let languages = NativeBackend.languages().await.unwrap();
        assert_eq!(languages, ["de-DE", "en-US", "fr-FR"]);
    }

    #[wasm_bindgen_test]
    async fn an_unknown_language_is_refused() {
        install(false);
        let error = NativeBackend.set_language("xx-XX").await.unwrap_err();
        assert_eq!(error.kind(), ErrorKind::LanguageNotSupported);
    }

    #[wasm_bindgen_test]
    async fn a_language_set_after_a_voice_wins() {
        install(true);
        NativeBackend.set_voice("fr").await.unwrap();
        NativeBackend.set_language("de-DE").await.unwrap();
        let spoken = said("hallo").await;
        assert!(
            spoken.last().unwrap().starts_with("hallo||de-DE|"),
            "{spoken:?}"
        );
    }

    #[wasm_bindgen_test]
    async fn clearing_the_voice_returns_to_the_language() {
        install(true);
        NativeBackend.set_language("de-DE").await.unwrap();
        NativeBackend.set_voice("fr").await.unwrap();
        NativeBackend.clear_voice().await.unwrap();
        let spoken = said("hallo").await;
        assert!(
            spoken.last().unwrap().starts_with("hallo||de-DE|"),
            "{spoken:?}"
        );
    }

    #[wasm_bindgen_test]
    async fn silence_holds_the_utterance_back() {
        install(true);
        NativeBackend.set_silence(300).await.unwrap();
        assert!(said("later").await.is_empty());
        wait(400).await;
        assert_eq!(spoken().len(), 1);
        NativeBackend.set_silence(0).await.unwrap();
    }

    #[wasm_bindgen_test]
    fn normal_pitch_is_the_browser_default() {
        assert!(close(map_pitch(1.0), 1.0));
    }

    fn close(left: f32, right: f32) -> bool {
        (left - right).abs() < 1e-4
    }

    #[wasm_bindgen_test]
    fn map_rate_follows_the_shared_speed_curve() {
        for (rate, speed) in [
            (0.0, 0.5),
            (0.25, 0.75),
            (0.5, 1.0),
            (0.75, 2.0),
            (1.0, 3.0),
        ] {
            assert!(close(map_rate(rate), speed), "rate {rate}");
        }
    }

    #[wasm_bindgen_test]
    fn pitch_passes_through_to_the_browser() {
        assert!(close(map_pitch(0.5), 0.5));
        assert!(close(map_pitch(2.0), 2.0));
    }

    #[wasm_bindgen_test]
    fn a_language_tag_matches_its_voices_across_separators() {
        assert!(language_matches("en_US", "en-us"));
        assert!(language_matches("en-GB", "en"));
        assert!(language_matches("de", "de-DE"));
        assert!(!language_matches("en-US", "en-GB"));
        assert!(!language_matches("fil-PH", "fi"));
    }

    #[wasm_bindgen_test]
    fn canceled_and_interrupted_are_cancels() {
        assert_eq!(terminal_for_error("canceled"), UtteranceEventKind::Cancel);
        assert_eq!(
            terminal_for_error("interrupted"),
            UtteranceEventKind::Cancel
        );
    }

    #[wasm_bindgen_test]
    fn language_and_voice_faults_carry_their_own_codes() {
        assert_eq!(
            terminal_for_error("language-unavailable"),
            UtteranceEventKind::Error(SpeechError::new(ErrorKind::LanguageNotSupported))
        );
        assert_eq!(
            terminal_for_error("voice-unavailable"),
            UtteranceEventKind::Error(SpeechError::new(ErrorKind::VoiceNotFound))
        );
    }

    #[wasm_bindgen_test]
    fn synthesis_faults_are_synthesis_failed() {
        for error in ["synthesis-failed", "text-too-long", "invalid-argument"] {
            assert_eq!(
                terminal_for_error(error),
                UtteranceEventKind::Error(SpeechError::new(ErrorKind::SynthesisFailed))
            );
        }
    }

    #[wasm_bindgen_test]
    fn service_faults_are_backend() {
        for error in [
            "audio-busy",
            "audio-hardware",
            "network",
            "synthesis-unavailable",
            "a-code-invented-later",
        ] {
            assert_eq!(
                terminal_for_error(error),
                UtteranceEventKind::Error(SpeechError::new(ErrorKind::Backend))
            );
        }
    }
}
