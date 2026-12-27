use std::{
    collections::VecDeque,
    future::ready,
    sync::{Arc, LazyLock, Mutex, MutexGuard, PoisonError},
    thread,
    time::{Duration, Instant},
};

use windows::{
    Foundation::TypedEventHandler,
    Media::{
        Core::{MediaCueEventArgs, MediaSource, SpeechCue},
        Playback::{
            MediaPlaybackItem, MediaPlaybackTimedMetadataTrackList, MediaPlayer,
            MediaPlayerAudioCategory, MediaPlayerFailedEventArgs,
            TimedMetadataTrackPresentationMode,
        },
        SpeechSynthesis::{SpeechSynthesisStream, SpeechSynthesizer, VoiceInformation},
    },
    Storage::Streams::DataReader,
    Win32::Foundation::REGDB_E_CLASSNOTREG,
    core::{Error as WinError, HSTRING, Interface, Ref},
};

use super::rate_multiplier;
use crate::{
    backend::{Backend, BackendFuture, EventSink},
    error::{ErrorKind, SpeechError},
    options::{Engine, UtteranceEvent, UtteranceEventKind, UtteranceId, Voice},
};

pub(crate) struct NativeBackend;

const SILENCE_SLICE: Duration = Duration::from_millis(10);

const MF_E_CANNOT_CREATE_SINK: i32 = 0xC00D_36FA_u32 as i32;

struct Outlet {
    sink: EventSink,
    closed: bool,
}

type Sink = Arc<Mutex<Outlet>>;

struct Held {
    id: UtteranceId,
    text: String,
    sink: Sink,
}

#[derive(Clone)]
struct Settings {
    rate: f32,
    pitch: f32,
    volume: f32,
    language: Option<VoiceInformation>,
    voice: Option<VoiceInformation>,
    silence_ms: u32,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            rate: 0.5,
            pitch: 1.0,
            volume: 1.0,
            language: None,
            voice: None,
            silence_ms: 0,
        }
    }
}

struct Inner {
    pending_start: Option<Held>,
    waiting: VecDeque<Held>,
    starting: bool,
    revoke_start: bool,
    playing: Option<Held>,
    paused: bool,
    ended_token: Option<i64>,
    failed_token: Option<i64>,
    next_id: UtteranceId,
    settings: Settings,
}

static INNER: LazyLock<Mutex<Inner>> = LazyLock::new(|| {
    Mutex::new(Inner {
        pending_start: None,
        waiting: VecDeque::new(),
        starting: false,
        revoke_start: false,
        playing: None,
        paused: false,
        ended_token: None,
        failed_token: None,
        next_id: 1,
        settings: Settings::default(),
    })
});

#[derive(Clone)]
struct Objects {
    synth: SpeechSynthesizer,
    player: MediaPlayer,
}

static OBJECTS: LazyLock<Result<Objects, SpeechError>> = LazyLock::new(create_objects);

fn create_objects() -> Result<Objects, SpeechError> {
    let synth = SpeechSynthesizer::new().map_err(engine_error)?;
    let player = MediaPlayer::new().map_err(win_error)?;
    player.SetRealTimePlayback(true).map_err(win_error)?;
    player
        .SetAudioCategory(MediaPlayerAudioCategory::Speech)
        .map_err(win_error)?;
    Ok(Objects { synth, player })
}

fn lock() -> MutexGuard<'static, Inner> {
    INNER.lock().unwrap_or_else(PoisonError::into_inner)
}

fn objects() -> Result<Objects, SpeechError> {
    (*OBJECTS).clone()
}

fn winrt_rate(rate: f32) -> f64 {
    f64::from(rate_multiplier(rate))
}

fn platform_error(status: i64) -> SpeechError {
    let kind = if status == i64::from(MF_E_CANNOT_CREATE_SINK) {
        ErrorKind::NotAvailable
    } else {
        ErrorKind::Backend
    };
    SpeechError::new(kind).with_status(status)
}

fn win_error(error: WinError) -> SpeechError {
    platform_error(i64::from(error.code().0))
}

fn engine_error(error: WinError) -> SpeechError {
    if error.code() == REGDB_E_CLASSNOTREG {
        SpeechError::new(ErrorKind::EngineMissing).with_status(i64::from(error.code().0))
    } else {
        win_error(error)
    }
}

fn synthesis_error(error: WinError) -> SpeechError {
    SpeechError::new(ErrorKind::SynthesisFailed).with_status(i64::from(error.code().0))
}

fn language_matches(voice_language: &str, tag: &str) -> bool {
    voice_language.eq_ignore_ascii_case(tag)
}

fn outlet(sink: EventSink) -> Sink {
    Arc::new(Mutex::new(Outlet {
        sink,
        closed: false,
    }))
}

fn fire(sink: &Sink, id: UtteranceId, kind: UtteranceEventKind) {
    let mut outlet = sink.lock().unwrap_or_else(PoisonError::into_inner);
    if outlet.closed {
        return;
    }
    outlet.closed = matches!(
        kind,
        UtteranceEventKind::Finish | UtteranceEventKind::Cancel | UtteranceEventKind::Error(_)
    );
    (outlet.sink)(UtteranceEvent {
        utterance_id: id,
        kind,
    });
}

fn word_progress(first: i32, last: i32) -> Option<UtteranceEventKind> {
    let length = last.checked_sub(first)?.checked_add(1)?;
    Some(UtteranceEventKind::Progress {
        location: u64::try_from(first).ok()?,
        length: u64::try_from(length).ok().filter(|length| *length > 0)?,
    })
}

fn register_tracks(
    tracks: &MediaPlaybackTimedMetadataTrackList,
    id: UtteranceId,
    sink: &Sink,
) -> Result<(), WinError> {
    for index in 0..tracks.Size()? {
        let mode = tracks.GetPresentationMode(index)?;
        if mode == TimedMetadataTrackPresentationMode::ApplicationPresented {
            continue;
        }
        let track = tracks.GetAt(index)?;
        if track.Id()? != "SpeechWord" {
            continue;
        }
        let sink = Arc::clone(sink);
        track.CueEntered(&TypedEventHandler::new(
            move |_, args: Ref<'_, MediaCueEventArgs>| {
                if let Some(args) = args.as_ref() {
                    let cue: SpeechCue = args.Cue()?.cast()?;
                    let first = cue.StartPositionInInput()?.Value()?;
                    let last = cue.EndPositionInInput()?.Value()?;
                    if let Some(kind) = word_progress(first, last) {
                        fire(&sink, id, kind);
                    }
                }
                Ok(())
            },
        ))?;
        tracks.SetPresentationMode(
            index,
            TimedMetadataTrackPresentationMode::ApplicationPresented,
        )?;
    }
    Ok(())
}

fn follow_words(item: &MediaPlaybackItem, id: UtteranceId, sink: Sink) -> Result<(), WinError> {
    register_tracks(&item.TimedMetadataTracks()?, id, &sink)?;
    item.TimedMetadataTracksChanged(&TypedEventHandler::new(
        move |item: Ref<'_, MediaPlaybackItem>, _| {
            if let Some(item) = item.as_ref() {
                register_tracks(&item.TimedMetadataTracks()?, id, &sink)?;
            }
            Ok(())
        },
    ))?;
    Ok(())
}

fn installed_voices() -> Result<Vec<VoiceInformation>, SpeechError> {
    Ok(SpeechSynthesizer::AllVoices()
        .map_err(win_error)?
        .into_iter()
        .collect())
}

fn to_voice(voice: VoiceInformation) -> Result<Voice, SpeechError> {
    Ok(Voice {
        id: voice.Id().map_err(win_error)?.to_string(),
        name: voice.DisplayName().map_err(win_error)?.to_string(),
        language: voice.Language().map_err(win_error)?.to_string(),
        network_required: false,
        installed: true,
    })
}

fn voice_for_language(tag: &str) -> Result<Option<VoiceInformation>, SpeechError> {
    for voice in installed_voices()? {
        let language = voice.Language().map_err(win_error)?.to_string();
        if language_matches(&language, tag) {
            return Ok(Some(voice));
        }
    }
    Ok(None)
}

fn voice_for_id(id: &str) -> Result<Option<VoiceInformation>, SpeechError> {
    for voice in installed_voices()? {
        if voice.Id().map_err(win_error)? == id {
            return Ok(Some(voice));
        }
    }
    Ok(None)
}

fn apply_settings(objects: &Objects, settings: &Settings) -> Result<(), SpeechError> {
    let options = objects.synth.Options().map_err(win_error)?;
    options
        .SetSpeakingRate(winrt_rate(settings.rate))
        .map_err(win_error)?;
    options
        .SetAudioPitch(f64::from(settings.pitch))
        .map_err(win_error)?;
    options
        .SetAudioVolume(f64::from(settings.volume))
        .map_err(win_error)?;
    let _ = options.SetIncludeWordBoundaryMetadata(true);
    let voice = match settings.voice.as_ref().or(settings.language.as_ref()) {
        Some(voice) => voice.clone(),
        None => SpeechSynthesizer::DefaultVoice().map_err(win_error)?,
    };
    objects.synth.SetVoice(&voice).map_err(win_error)?;
    Ok(())
}

async fn render(
    objects: &Objects,
    settings: &Settings,
    text: &str,
) -> Result<SpeechSynthesisStream, SpeechError> {
    apply_settings(objects, settings)?;
    let spoken = HSTRING::from(text);
    objects
        .synth
        .SynthesizeTextToStreamAsync(&spoken)
        .map_err(synthesis_error)?
        .await
        .map_err(synthesis_error)
}

fn render_blocking(
    objects: &Objects,
    settings: &Settings,
    text: &str,
) -> Result<SpeechSynthesisStream, SpeechError> {
    apply_settings(objects, settings)?;
    let spoken = HSTRING::from(text);
    objects
        .synth
        .SynthesizeTextToStreamAsync(&spoken)
        .map_err(synthesis_error)?
        .join()
        .map_err(synthesis_error)
}

fn to_source(stream: &SpeechSynthesisStream) -> Result<MediaSource, SpeechError> {
    let content_type = stream.ContentType().map_err(win_error)?;
    MediaSource::CreateFromStream(stream, &content_type).map_err(win_error)
}

async fn read_all(stream: &SpeechSynthesisStream) -> Result<Vec<u8>, SpeechError> {
    let size = stream.Size().map_err(win_error)?;
    let size = u32::try_from(size).map_err(|_| SpeechError::new(ErrorKind::Backend))?;
    let input = stream.GetInputStreamAt(0).map_err(win_error)?;
    let reader = DataReader::CreateDataReader(&input).map_err(win_error)?;
    reader
        .LoadAsync(size)
        .map_err(win_error)?
        .await
        .map_err(win_error)?;
    let mut bytes = vec![0u8; size as usize];
    reader.ReadBytes(&mut bytes).map_err(win_error)?;
    Ok(bytes)
}

fn nudge(id: Option<UtteranceId>) -> Result<(), SpeechError> {
    let mut inner = lock();
    let needed = !inner.starting
        && inner.playing.is_none()
        && (inner.pending_start.is_some() || !inner.waiting.is_empty());
    if !needed {
        return Ok(());
    }
    let (settled, error) = match thread::Builder::new().spawn(start_queue_blocking) {
        Ok(_detached) => return Ok(()),
        Err(_) => (
            id.and_then(|id| take_held_by_id(&mut inner, id)),
            SpeechError::new(ErrorKind::Backend),
        ),
    };
    drop(inner);
    if let Some(held) = settled {
        fire(
            &held.sink,
            held.id,
            UtteranceEventKind::Error(error.clone()),
        );
    }
    Err(error)
}

fn claim_front() -> Option<(Held, Settings, StartClaim)> {
    let mut inner = lock();
    if inner.starting || inner.playing.is_some() {
        return None;
    }
    let held = inner
        .pending_start
        .take()
        .or_else(|| inner.waiting.pop_front())?;
    inner.starting = true;
    Some((held, inner.settings.clone(), StartClaim::granted()))
}

#[derive(Debug, PartialEq, Eq)]
enum StopRoute {
    RevokeStarter,
    TakeHeld,
}

fn stop_route(starting: bool, playing: bool) -> StopRoute {
    if starting && !playing {
        StopRoute::RevokeStarter
    } else {
        StopRoute::TakeHeld
    }
}

fn take_cancelled(inner: &mut Inner) -> Option<Held> {
    inner.paused = false;
    match stop_route(inner.starting, inner.playing.is_some()) {
        StopRoute::RevokeStarter => {
            inner.revoke_start = true;
            inner.pending_start.take()
        }
        StopRoute::TakeHeld => {
            if let Ok(objects) = &*OBJECTS {
                let _ = objects.player.Pause();
            }
            inner.pending_start.take().or_else(|| inner.playing.take())
        }
    }
}

fn take_stopped(inner: &mut Inner) -> (Option<Held>, VecDeque<Held>) {
    (take_cancelled(inner), std::mem::take(&mut inner.waiting))
}

fn take_held_by_id(inner: &mut Inner, id: UtteranceId) -> Option<Held> {
    if inner
        .pending_start
        .as_ref()
        .is_some_and(|held| held.id == id)
    {
        return inner.pending_start.take();
    }
    let index = inner.waiting.iter().position(|held| held.id == id)?;
    inner.waiting.remove(index)
}

fn admits_to_pending_start(inner: &Inner) -> bool {
    inner.playing.is_none() && !inner.starting && inner.pending_start.is_none()
}

fn admit(inner: &mut Inner, held: Held, interrupt: bool) -> Option<Held> {
    if interrupt {
        let cancelled = take_cancelled(inner);
        inner.pending_start = Some(held);
        return cancelled;
    }
    if admits_to_pending_start(inner) {
        inner.pending_start = Some(held);
    } else {
        inner.waiting.push_back(held);
    }
    None
}

fn register_events(
    inner: &mut Inner,
    player: &MediaPlayer,
    id: UtteranceId,
) -> Result<(), WinError> {
    if let Some(token) = inner.ended_token.take() {
        player.RemoveMediaEnded(token)?;
    }
    if let Some(token) = inner.failed_token.take() {
        player.RemoveMediaFailed(token)?;
    }
    let ended = player.MediaEnded(&TypedEventHandler::new(move |_, _| handle_ended(id)))?;
    match player.MediaFailed(&TypedEventHandler::new(move |_, args| {
        handle_failed(id, args)
    })) {
        Ok(failed) => {
            inner.ended_token = Some(ended);
            inner.failed_token = Some(failed);
            Ok(())
        }
        Err(error) => {
            let _ = player.RemoveMediaEnded(ended);
            Err(error)
        }
    }
}

enum Attached {
    Playing,
    Cancelled(Held),
    Failed(Held, SpeechError),
}

fn attach(
    inner: &mut Inner,
    player: &MediaPlayer,
    source: &MediaSource,
    held: Held,
    claim: &mut StartClaim,
) -> Attached {
    if inner.revoke_start {
        inner.revoke_start = false;
        return Attached::Cancelled(held);
    }
    let id = held.id;
    let attached = register_events(inner, player, id)
        .and_then(|()| MediaPlaybackItem::Create(source))
        .and_then(|item| {
            let _ = follow_words(&item, id, Arc::clone(&held.sink));
            player.SetSource(&item)
        })
        .and_then(|()| if inner.paused { Ok(()) } else { player.Play() });
    match attached {
        Ok(()) => {
            inner.playing = Some(held);
            claim.end(inner);
            Attached::Playing
        }
        Err(error) => Attached::Failed(held, win_error(error)),
    }
}

struct StartClaim {
    active: bool,
}

impl StartClaim {
    fn granted() -> Self {
        Self { active: true }
    }

    fn end(&mut self, inner: &mut Inner) {
        inner.starting = false;
        inner.revoke_start = false;
        self.active = false;
    }
}

impl Drop for StartClaim {
    fn drop(&mut self) {
        if self.active {
            self.end(&mut lock());
        }
    }
}

fn revoked() -> bool {
    lock().revoke_start
}

fn fail(held: &Held, error: SpeechError) {
    let kind = if revoked() {
        UtteranceEventKind::Cancel
    } else {
        UtteranceEventKind::Error(error)
    };
    fire(&held.sink, held.id, kind);
}

fn wait_silence(ms: u32) -> bool {
    let until = Instant::now() + Duration::from_millis(ms.into());
    loop {
        if revoked() {
            return false;
        }
        let left = until.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return true;
        }
        thread::sleep(left.min(SILENCE_SLICE));
    }
}

fn start_queue_blocking() {
    while let Some((held, settings, mut claim)) = claim_front() {
        let objects = match objects() {
            Ok(objects) => objects,
            Err(error) => {
                fail(&held, error);
                continue;
            }
        };
        let stream = match render_blocking(&objects, &settings, &held.text) {
            Ok(stream) => stream,
            Err(error) => {
                fail(&held, error);
                continue;
            }
        };
        let source = match to_source(&stream) {
            Ok(source) => source,
            Err(error) => {
                fail(&held, error);
                continue;
            }
        };
        if !wait_silence(settings.silence_ms) {
            fire(&held.sink, held.id, UtteranceEventKind::Cancel);
            continue;
        }
        fire(&held.sink, held.id, UtteranceEventKind::Start);
        let outcome = {
            let mut inner = lock();
            attach(&mut inner, &objects.player, &source, held, &mut claim)
        };
        match outcome {
            Attached::Playing => return,
            Attached::Cancelled(held) => fire(&held.sink, held.id, UtteranceEventKind::Cancel),
            Attached::Failed(held, error) => {
                fire(&held.sink, held.id, UtteranceEventKind::Error(error));
            }
        }
    }
}

fn handle_ended(id: UtteranceId) -> Result<(), WinError> {
    let finished = {
        let mut inner = lock();
        if inner.playing.as_ref().map(|held| held.id) != Some(id) {
            return Ok(());
        }
        inner.playing.take()
    };
    if let Some(held) = finished {
        fire(&held.sink, held.id, UtteranceEventKind::Finish);
    }
    start_queue_blocking();
    Ok(())
}

fn playback_error(status: Option<i64>) -> SpeechError {
    status.map_or_else(|| SpeechError::new(ErrorKind::Backend), platform_error)
}

fn handle_failed(
    id: UtteranceId,
    args: Ref<'_, MediaPlayerFailedEventArgs>,
) -> Result<(), WinError> {
    let status = args
        .as_ref()
        .and_then(|args| args.ExtendedErrorCode().ok())
        .map(|code| i64::from(code.0));
    let failed = {
        let mut inner = lock();
        if inner.playing.as_ref().map(|held| held.id) != Some(id) {
            return Ok(());
        }
        inner.playing.take()
    };
    if let Some(held) = failed {
        fire(
            &held.sink,
            held.id,
            UtteranceEventKind::Error(playback_error(status)),
        );
    }
    start_queue_blocking();
    Ok(())
}

impl Backend for NativeBackend {
    fn init(&self) -> BackendFuture<'_, Result<(), SpeechError>> {
        Box::pin(async {
            objects()?;
            if installed_voices()?.is_empty() {
                return Err(SpeechError::new(ErrorKind::EngineMissing));
            }
            Ok(())
        })
    }

    fn is_available(&self) -> BackendFuture<'_, Result<bool, SpeechError>> {
        Box::pin(ready(Ok(objects().is_ok())))
    }

    fn speak(
        &self,
        text: &str,
        interrupt: bool,
        on_event: EventSink,
    ) -> BackendFuture<'_, Result<Option<u64>, SpeechError>> {
        let text = text.to_owned();
        Box::pin(async move {
            objects()?;
            let (id, cancelled) = {
                let mut inner = lock();
                let id = inner.next_id;
                inner.next_id += 1;
                let held = Held {
                    id,
                    text,
                    sink: outlet(on_event),
                };
                (id, admit(&mut inner, held, interrupt))
            };
            if let Some(held) = cancelled {
                fire(&held.sink, held.id, UtteranceEventKind::Cancel);
            }
            nudge(Some(id))?;
            Ok(Some(id))
        })
    }

    fn stop(&self) -> BackendFuture<'_, Result<(), SpeechError>> {
        Box::pin(async move {
            let (running, waiting) = {
                let mut inner = lock();
                take_stopped(&mut inner)
            };
            if let Some(held) = running {
                fire(&held.sink, held.id, UtteranceEventKind::Cancel);
            }
            for held in waiting {
                fire(&held.sink, held.id, UtteranceEventKind::Cancel);
            }
            Ok(())
        })
    }

    fn pause(&self) -> BackendFuture<'_, Result<(), SpeechError>> {
        Box::pin(async move {
            let mut inner = lock();
            if inner.playing.is_none() && inner.pending_start.is_none() && !inner.starting {
                return Err(SpeechError::new(ErrorKind::NotSpeaking));
            }
            inner.paused = true;
            if let Ok(objects) = &*OBJECTS {
                let _ = objects.player.Pause();
            }
            Ok(())
        })
    }

    fn resume(&self) -> BackendFuture<'_, Result<(), SpeechError>> {
        Box::pin(async move {
            let mut inner = lock();
            if !inner.paused {
                return Err(SpeechError::new(ErrorKind::NotSpeaking));
            }
            inner.paused = false;
            if inner.playing.is_some()
                && let Ok(objects) = &*OBJECTS
            {
                let _ = objects.player.Play();
            }
            Ok(())
        })
    }

    fn is_speaking(&self) -> BackendFuture<'_, Result<bool, SpeechError>> {
        Box::pin(async move {
            let inner = lock();
            Ok(inner.pending_start.is_some()
                || inner.starting
                || inner.playing.is_some()
                || !inner.waiting.is_empty())
        })
    }

    fn synthesize(&self, text: &str) -> BackendFuture<'_, Result<Vec<u8>, SpeechError>> {
        let text = text.to_owned();
        Box::pin(async move {
            let objects = objects()?;
            let settings = lock().settings.clone();
            let stream = render(&objects, &settings, &text).await?;
            read_all(&stream).await
        })
    }

    fn voices(&self) -> BackendFuture<'_, Result<Vec<Voice>, SpeechError>> {
        Box::pin(async move {
            installed_voices()?
                .into_iter()
                .map(to_voice)
                .collect::<Result<Vec<_>, _>>()
        })
    }

    fn engines(&self) -> BackendFuture<'_, Result<Vec<Engine>, SpeechError>> {
        Box::pin(ready(Ok(vec![Engine {
            name: "Windows.Media.SpeechSynthesis".to_owned(),
            label: "Windows Speech Synthesis".to_owned(),
            default: true,
        }])))
    }

    fn languages(&self) -> BackendFuture<'_, Result<Vec<String>, SpeechError>> {
        Box::pin(async move {
            let mut languages: Vec<String> = Vec::new();
            for voice in installed_voices()? {
                let tag = voice.Language().map_err(win_error)?.to_string();
                if !languages.contains(&tag) {
                    languages.push(tag);
                }
            }
            Ok(languages)
        })
    }

    fn max_speech_input_length(&self) -> BackendFuture<'_, Result<Option<usize>, SpeechError>> {
        Box::pin(ready(Ok(None)))
    }

    fn set_language(&self, tag: &str) -> BackendFuture<'_, Result<(), SpeechError>> {
        let answer = match voice_for_language(tag) {
            Ok(Some(voice)) => {
                let settings = &mut lock().settings;
                settings.language = Some(voice);
                settings.voice = None;
                Ok(())
            }
            Ok(None) => Err(SpeechError::new(ErrorKind::LanguageNotSupported)),
            Err(error) => Err(error),
        };
        Box::pin(ready(answer))
    }

    fn set_voice(&self, id: &str) -> BackendFuture<'_, Result<(), SpeechError>> {
        let answer = match voice_for_id(id) {
            Ok(Some(voice)) => {
                lock().settings.voice = Some(voice);
                Ok(())
            }
            Ok(None) => Err(SpeechError::new(ErrorKind::VoiceNotFound)),
            Err(error) => Err(error),
        };
        Box::pin(ready(answer))
    }

    fn set_rate(&self, rate: f32) -> BackendFuture<'_, Result<(), SpeechError>> {
        lock().settings.rate = rate;
        Box::pin(ready(Ok(())))
    }

    fn set_pitch(&self, pitch: f32) -> BackendFuture<'_, Result<(), SpeechError>> {
        lock().settings.pitch = pitch;
        Box::pin(ready(Ok(())))
    }

    fn set_volume(&self, volume: f32) -> BackendFuture<'_, Result<(), SpeechError>> {
        lock().settings.volume = volume;
        Box::pin(ready(Ok(())))
    }

    fn set_silence(&self, ms: u32) -> BackendFuture<'_, Result<(), SpeechError>> {
        lock().settings.silence_ms = ms;
        Box::pin(ready(Ok(())))
    }

    fn clear_voice(&self) -> BackendFuture<'_, Result<(), SpeechError>> {
        lock().settings.voice = None;
        Box::pin(ready(Ok(())))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::core::HRESULT;

    #[test]
    fn rate_maps_to_winrt_speaking_rate() {
        assert_eq!(winrt_rate(0.0), 0.5);
        assert_eq!(winrt_rate(0.5), 1.0);
        assert_eq!(winrt_rate(1.0), 3.0);
    }

    #[test]
    fn backend_errors_carry_the_hresult_status() {
        let error = win_error(WinError::from_hresult(HRESULT(0x8000_4005_u32 as i32)));
        assert_eq!(error.kind(), ErrorKind::Backend);
        assert_eq!(error.status(), Some(i64::from(0x8000_4005_u32 as i32)));
    }

    #[test]
    fn class_not_registered_reports_engine_missing() {
        let error = engine_error(WinError::from_hresult(REGDB_E_CLASSNOTREG));
        assert_eq!(error.kind(), ErrorKind::EngineMissing);
    }

    #[test]
    fn refused_renders_report_synthesis_failed() {
        let error = synthesis_error(WinError::from_hresult(HRESULT(0x8007_000E_u32 as i32)));
        assert_eq!(error.kind(), ErrorKind::SynthesisFailed);
        assert_eq!(error.status(), Some(i64::from(0x8007_000E_u32 as i32)));
    }

    #[test]
    fn language_tags_match_regardless_of_case() {
        assert!(language_matches("en-US", "en-us"));
        assert!(!language_matches("en-US", "en-GB"));
    }

    #[test]
    fn playback_failures_report_backend() {
        let error = playback_error(Some(i64::from(0x8007_000E_u32 as i32)));
        assert_eq!(error.kind(), ErrorKind::Backend);
        assert_eq!(error.status(), Some(i64::from(0x8007_000E_u32 as i32)));
        assert_eq!(playback_error(None).status(), None);
    }

    #[test]
    fn a_missing_audio_output_reports_not_available() {
        let status = i64::from(MF_E_CANNOT_CREATE_SINK);
        let played = playback_error(Some(status));
        let attached = win_error(WinError::from_hresult(HRESULT(MF_E_CANNOT_CREATE_SINK)));
        for error in [played, attached] {
            assert_eq!(error.kind(), ErrorKind::NotAvailable);
            assert_eq!(error.status(), Some(status));
        }
    }

    fn held_of(id: UtteranceId) -> Held {
        Held {
            id,
            text: format!("text-{id}"),
            sink: outlet(Box::new(|_| ())),
        }
    }

    fn inner_of(waiting: &[UtteranceId]) -> Inner {
        Inner {
            pending_start: None,
            waiting: waiting.iter().copied().map(held_of).collect(),
            starting: false,
            revoke_start: false,
            playing: None,
            paused: false,
            ended_token: None,
            failed_token: None,
            next_id: waiting.iter().copied().max().unwrap_or_default() + 1,
            settings: Settings::default(),
        }
    }

    fn waiting_ids(inner: &Inner) -> Vec<UtteranceId> {
        inner.waiting.iter().map(|held| held.id).collect()
    }

    #[test]
    fn a_stop_takes_attached_audio_even_while_a_claim_reads_set() {
        assert_eq!(stop_route(true, true), StopRoute::TakeHeld);
    }

    #[test]
    fn a_stop_revokes_only_a_starter_whose_utterance_is_not_attached() {
        assert_eq!(stop_route(true, false), StopRoute::RevokeStarter);
        assert_eq!(stop_route(false, true), StopRoute::TakeHeld);
        assert_eq!(stop_route(false, false), StopRoute::TakeHeld);
    }

    #[test]
    fn a_stop_during_synthesis_leaves_nothing_paused() {
        let mut inner = inner_of(&[]);
        inner.starting = true;
        inner.paused = true;
        let _ = take_stopped(&mut inner);
        assert!(!inner.paused);
    }

    #[test]
    fn an_interrupt_during_synthesis_goes_ahead_of_the_queue() {
        let mut inner = inner_of(&[5]);
        inner.starting = true;
        inner.paused = true;
        assert!(admit(&mut inner, held_of(7), true).is_none());
        assert!(inner.revoke_start);
        assert!(!inner.paused);
        let cancelled = admit(&mut inner, held_of(8), true);
        assert_eq!(cancelled.map(|held| held.id), Some(7));
        assert_eq!(inner.pending_start.as_ref().map(|held| held.id), Some(8));
        assert_eq!(waiting_ids(&inner), vec![5]);
    }

    #[test]
    fn a_word_cue_covers_its_last_character() {
        assert_eq!(
            word_progress(4, 6),
            Some(UtteranceEventKind::Progress {
                location: 4,
                length: 3
            })
        );
        assert_eq!(word_progress(4, 3), None);
        assert_eq!(word_progress(-1, 3), None);
    }

    #[test]
    fn nothing_is_reported_after_an_utterance_ends() {
        let seen = Arc::new(Mutex::new(Vec::new()));
        let heard = Arc::clone(&seen);
        let sink = outlet(Box::new(move |event| {
            heard.lock().unwrap().push(event.kind)
        }));
        fire(&sink, 1, UtteranceEventKind::Start);
        fire(&sink, 1, UtteranceEventKind::Cancel);
        fire(&sink, 1, UtteranceEventKind::Finish);
        assert_eq!(
            *seen.lock().unwrap(),
            [UtteranceEventKind::Start, UtteranceEventKind::Cancel]
        );
    }

    #[test]
    fn a_stop_takes_the_whole_waiting_queue_in_order() {
        let mut inner = inner_of(&[5, 9]);
        inner.starting = true;
        let (running, waiting) = take_stopped(&mut inner);
        assert!(
            running.is_none(),
            "the starter fires its utterance's cancel itself"
        );
        assert!(inner.revoke_start);
        assert_eq!(
            waiting.iter().map(|held| held.id).collect::<Vec<_>>(),
            vec![5, 9]
        );
        assert!(inner.waiting.is_empty());
    }

    #[test]
    fn ending_a_claim_clears_the_start_flags_exactly_once() {
        let mut inner = inner_of(&[]);
        inner.starting = true;
        inner.revoke_start = true;
        let mut claim = StartClaim::granted();
        claim.end(&mut inner);
        assert!(!inner.starting);
        assert!(!inner.revoke_start);
        drop(claim);
        assert!(!inner.starting);
        assert!(!inner.revoke_start);
    }

    #[test]
    fn dropping_an_active_claim_releases_it() {
        let mut inner = lock();
        inner.starting = true;
        inner.revoke_start = true;
        drop(inner);
        drop(StartClaim::granted());
        let inner = lock();
        assert!(!inner.starting);
        assert!(!inner.revoke_start);
    }

    #[test]
    fn only_an_idle_queue_admits_to_pending_start() {
        assert!(admits_to_pending_start(&inner_of(&[])));
        let playing = Inner {
            playing: Some(held_of(1)),
            ..inner_of(&[])
        };
        assert!(!admits_to_pending_start(&playing));
        let starting = Inner {
            starting: true,
            ..inner_of(&[])
        };
        assert!(!admits_to_pending_start(&starting));
        let pending = Inner {
            pending_start: Some(held_of(1)),
            ..inner_of(&[])
        };
        assert!(!admits_to_pending_start(&pending));
    }

    #[test]
    fn a_refused_call_takes_its_utterance_back_from_pending_start() {
        let mut inner = inner_of(&[]);
        inner.pending_start = Some(held_of(7));
        let taken = take_held_by_id(&mut inner, 7);
        assert_eq!(taken.map(|held| held.id), Some(7));
        assert!(inner.pending_start.is_none());
    }

    #[test]
    fn a_refused_call_takes_its_utterance_back_from_mid_queue_in_order() {
        let mut inner = inner_of(&[5, 7, 9]);
        let taken = take_held_by_id(&mut inner, 7);
        assert_eq!(taken.map(|held| held.id), Some(7));
        assert_eq!(waiting_ids(&inner), vec![5, 9]);
    }

    #[test]
    fn a_refused_settlement_leaves_other_utterances_queued() {
        let mut inner = inner_of(&[5, 9]);
        assert!(take_held_by_id(&mut inner, 7).is_none());
        assert_eq!(waiting_ids(&inner), vec![5, 9]);
    }
}
