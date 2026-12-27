use std::{
    future::Future,
    sync::{Arc, Mutex, MutexGuard, PoisonError},
    thread,
    time::{Duration, Instant},
};

use nsh_text_to_speech::{Speech, SpeechError, UtteranceEvent, UtteranceEventKind, UtteranceId};

const SENTENCE: &str = "one two three four five six seven eight nine ten";
const BOUND: Duration = Duration::from_secs(60);
const HAS_SYNTHESIS: bool = cfg!(not(target_os = "linux"));
const SUITE_BOUND: Duration = Duration::from_secs(150);

#[cfg(target_vendor = "apple")]
mod main_run_loop {
    use std::{ffi::c_void, thread, time::Duration};

    #[link(name = "CoreFoundation", kind = "framework")]
    unsafe extern "C" {
        static kCFRunLoopDefaultMode: *const c_void;
        fn CFRunLoopRunInMode(
            mode: *const c_void,
            seconds: f64,
            return_after_source_handled: u8,
        ) -> i32;
    }

    const FINISHED: i32 = 1;

    pub fn run_for_a_moment() {
        // SAFETY: the mode is a CoreFoundation constant and the call runs this thread's own loop.
        let ended = unsafe { CFRunLoopRunInMode(kCFRunLoopDefaultMode, 0.05, 0) };
        if ended == FINISHED {
            thread::sleep(Duration::from_millis(10));
        }
    }
}

fn main() {
    let arguments: Vec<String> = std::env::args().skip(1).collect();
    let exact = arguments.iter().any(|argument| argument == "--exact");
    let filters: Vec<&String> = arguments
        .iter()
        .filter(|argument| !argument.starts_with('-'))
        .collect();
    let tests: &[(&str, fn())] = &[
        (
            "an_awaited_speak_reports_start_progress_and_finish",
            an_awaited_speak_reports_start_progress_and_finish,
        ),
        #[cfg(windows)]
        (
            "speaking_without_an_audio_output_is_not_available",
            speaking_without_an_audio_output_is_not_available,
        ),
        (
            "queued_utterances_are_all_spoken_in_order",
            queued_utterances_are_all_spoken_in_order,
        ),
        (
            "an_interrupt_replaces_the_current_one_and_keeps_the_queue",
            an_interrupt_replaces_the_current_one_and_keeps_the_queue,
        ),
        (
            "stop_cancels_the_current_one_and_the_queue",
            stop_cancels_the_current_one_and_the_queue,
        ),
        #[cfg(not(target_os = "android"))]
        (
            "pause_holds_the_utterance_until_resume",
            pause_holds_the_utterance_until_resume,
        ),
        (
            "a_stop_after_an_early_pause_leaves_the_next_utterance_audible",
            a_stop_after_an_early_pause_leaves_the_next_utterance_audible,
        ),
        ("silence_delays_the_speech", silence_delays_the_speech),
        (
            "voices_and_languages_are_listed_without_a_second_init",
            voices_and_languages_are_listed_without_a_second_init,
        ),
        (
            "rate_one_is_about_three_times_normal_and_zero_about_half",
            rate_one_is_about_three_times_normal_and_zero_about_half,
        ),
        (
            "a_language_set_after_a_voice_wins",
            a_language_set_after_a_voice_wins,
        ),
        (
            "synthesis_works_while_speech_plays",
            synthesis_works_while_speech_plays,
        ),
    ];
    let chosen: Vec<(&str, fn())> = tests
        .iter()
        .copied()
        .filter(|(name, _)| {
            filters.is_empty()
                || filters.iter().any(|filter| {
                    if exact {
                        name == filter
                    } else {
                        name.contains(filter.as_str())
                    }
                })
        })
        .collect();
    thread::spawn(|| {
        thread::sleep(SUITE_BOUND);
        println!("FAILED: the platform tests ran past {SUITE_BOUND:?}");
        std::process::exit(101);
    });
    #[cfg(target_vendor = "apple")]
    without_a_main_run_loop();
    let worker = thread::spawn(move || {
        let mut failed = Vec::new();
        for (name, test) in &chosen {
            println!("test {name} ...");
            match std::panic::catch_unwind(test) {
                Ok(()) => println!("test {name} ... ok"),
                Err(_) => {
                    println!("test {name} ... FAILED");
                    failed.push(*name);
                }
            }
        }
        let passed = chosen.len() - failed.len();
        println!("{passed} passed; {} failed: {failed:?}", failed.len());
        failed.is_empty()
    });
    #[cfg(target_vendor = "apple")]
    while !worker.is_finished() {
        main_run_loop::run_for_a_moment();
    }
    if !worker.join().unwrap_or(false) {
        std::process::exit(101);
    }
}

#[cfg(target_vendor = "apple")]
fn without_a_main_run_loop() {
    run(async |speech, log| {
        speech.await_speak_completion(true);
        let spoken = bounded(speech.speak("one two", true)).await;
        let events = log.seen().clone();
        println!("without a running main loop: speak {spoken:?}, events {events:?}");
        if let Err(error) = spoken {
            assert_eq!(error.code(), "ERR_TTS_BACKEND");
        }
        let wav = bounded(speech.synthesize("one two"))
            .await
            .map(|wav| wav.len());
        println!("without a running main loop: synthesize {wav:?}");
        if let Err(error) = wav {
            assert_eq!(error.code(), "ERR_TTS_BACKEND");
        }
    });
}

fn real() -> bool {
    std::env::var_os("NSH_TTS_REAL").is_some()
}

fn turn() -> MutexGuard<'static, ()> {
    static TURN: Mutex<()> = Mutex::new(());
    TURN.lock().unwrap_or_else(PoisonError::into_inner)
}

fn run(test: impl AsyncFnOnce(Speech, Log)) {
    if !real() {
        return;
    }
    let _turn = turn();
    tokio::runtime::Builder::new_current_thread()
        .enable_time()
        .build()
        .unwrap()
        .block_on(async {
            let speech = Speech::new().expect("this target has a backend");
            bounded(speech.init()).await.expect("the engine starts");
            reset(&speech).await;
            let log = Log::default();
            let sink = log.clone();
            speech.set_event_handler(move |event| sink.push(event));
            test(speech.clone(), log).await;
            bounded(speech.stop()).await.expect("stop");
        });
}

async fn reset(speech: &Speech) {
    bounded(speech.stop()).await.expect("stop");
    bounded(speech.set_speech_rate(0.5)).await.expect("rate");
    bounded(speech.set_silence(0)).await.expect("silence");
    let _ = bounded(speech.clear_voice()).await;
    let quiet = std::env::var_os("NSH_TTS_QUIET").is_some();
    bounded(speech.set_volume(if quiet { 0.0 } else { 1.0 }))
        .await
        .expect("volume");
}

#[cfg(windows)]
fn sound_output() -> bool {
    use windows::Media::Devices::{AudioDeviceRole, MediaDevice};
    !MediaDevice::GetDefaultAudioRenderId(AudioDeviceRole::Default)
        .expect("Windows names its default audio output")
        .is_empty()
}

#[cfg(not(windows))]
fn sound_output() -> bool {
    true
}

fn play(test: impl AsyncFnOnce(Speech, Log)) {
    if real() && !sound_output() {
        println!("NOT TESTED: this machine has no audio output, so nothing can be played");
        return;
    }
    run(test);
}

async fn bounded<T>(future: impl Future<Output = T>) -> T {
    tokio::time::timeout(BOUND, future)
        .await
        .expect("the call settles")
}

#[derive(Clone, Default)]
struct Log(Arc<Mutex<Vec<(Instant, UtteranceEvent)>>>);

impl Log {
    fn seen(&self) -> MutexGuard<'_, Vec<(Instant, UtteranceEvent)>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn push(&self, event: UtteranceEvent) {
        self.seen().push((Instant::now(), event));
    }

    fn kinds(&self, id: UtteranceId) -> Vec<&'static str> {
        self.seen()
            .iter()
            .filter(|(_, event)| event.utterance_id == id)
            .map(|(_, event)| name(&event.kind))
            .collect()
    }

    fn ends(&self) -> Vec<(UtteranceId, &'static str)> {
        self.seen()
            .iter()
            .filter(|(_, event)| {
                matches!(
                    event.kind,
                    UtteranceEventKind::Finish
                        | UtteranceEventKind::Cancel
                        | UtteranceEventKind::Error(_)
                )
            })
            .map(|(_, event)| (event.utterance_id, name(&event.kind)))
            .collect()
    }

    fn ranges(&self, id: UtteranceId) -> Vec<(u64, u64)> {
        self.seen()
            .iter()
            .filter(|(_, event)| event.utterance_id == id)
            .filter_map(|(_, event)| match event.kind {
                UtteranceEventKind::Progress { location, length } => Some((location, length)),
                _ => None,
            })
            .collect()
    }

    async fn until(&self, what: &str, done: impl Fn(&Log) -> bool) {
        let started = Instant::now();
        while !done(self) {
            if started.elapsed() >= BOUND {
                let seen = self.seen().clone();
                panic!("timed out waiting for {what}; saw {seen:?}");
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }

    async fn started(&self, id: UtteranceId) {
        self.until("the start", |log| log.kinds(id).contains(&"start"))
            .await;
    }

    async fn ended(&self, count: usize) {
        self.until("the ends", |log| log.ends().len() >= count)
            .await;
    }
}

fn name(kind: &UtteranceEventKind) -> &'static str {
    match kind {
        UtteranceEventKind::Start => "start",
        UtteranceEventKind::Progress { .. } => "progress",
        UtteranceEventKind::Finish => "finish",
        UtteranceEventKind::Cancel => "cancel",
        UtteranceEventKind::Error(_) => "error",
    }
}

async fn say(speech: &Speech, text: &str, interrupt: bool) -> UtteranceId {
    bounded(speech.speak(text, interrupt)).await.expect("speak")
}

fn an_awaited_speak_reports_start_progress_and_finish() {
    play(async |speech, log| {
        speech.await_speak_completion(true);
        let id = say(&speech, SENTENCE, true).await;
        log.ended(1).await;
        let kinds = log.kinds(id);
        assert_eq!(kinds.first(), Some(&"start"), "{kinds:?}");
        assert_eq!(kinds.last(), Some(&"finish"), "{kinds:?}");
        let ranges = log.ranges(id);
        assert!(ranges.len() >= 5, "word progress: {ranges:?}");
        let units = SENTENCE.encode_utf16().count() as u64;
        assert!(
            ranges
                .iter()
                .all(|(location, length)| location + length <= units),
            "{ranges:?}"
        );
        assert!(
            ranges.windows(2).all(|pair| pair[0].0 <= pair[1].0),
            "{ranges:?}"
        );
    });
}

#[cfg(windows)]
fn speaking_without_an_audio_output_is_not_available() {
    if real() && sound_output() {
        println!("NOT TESTED: this machine has an audio output");
        return;
    }
    run(async |speech, _log| {
        speech.await_speak_completion(true);
        let error = bounded(speech.speak("nobody hears this", true))
            .await
            .expect_err("nothing can play it");
        assert_eq!(error.code(), "ERR_TTS_NOT_AVAILABLE");
        assert_eq!(error.status(), Some(i64::from(0xC00D_36FA_u32 as i32)));
    });
}

fn queued_utterances_are_all_spoken_in_order() {
    play(async |speech, log| {
        let a = say(&speech, "first of the list", true).await;
        let b = say(&speech, "second of the list", false).await;
        let c = say(&speech, "third of the list", false).await;
        log.ended(3).await;
        assert_eq!(log.ends(), [(a, "finish"), (b, "finish"), (c, "finish")]);
    });
}

fn an_interrupt_replaces_the_current_one_and_keeps_the_queue() {
    play(async |speech, log| {
        let a = say(&speech, SENTENCE, true).await;
        let b = say(&speech, "waiting in line", false).await;
        log.started(a).await;
        let c = say(&speech, "breaking in", true).await;
        log.ended(3).await;
        assert_eq!(log.ends(), [(a, "cancel"), (c, "finish"), (b, "finish")]);
    });
}

fn stop_cancels_the_current_one_and_the_queue() {
    play(async |speech, log| {
        let a = say(&speech, SENTENCE, true).await;
        let b = say(&speech, "waiting in line", false).await;
        log.started(a).await;
        bounded(speech.stop()).await.expect("stop");
        log.ended(2).await;
        tokio::time::sleep(Duration::from_millis(500)).await;
        let mut ends = log.ends();
        ends.sort_unstable();
        assert_eq!(ends, [(a, "cancel"), (b, "cancel")]);
        assert!(!bounded(speech.is_speaking()).await.expect("is_speaking"));
    });
}

#[cfg(not(target_os = "android"))]
fn pause_holds_the_utterance_until_resume() {
    play(async |speech, log| {
        let a = say(&speech, SENTENCE, true).await;
        log.started(a).await;
        bounded(speech.pause()).await.expect("pause");
        tokio::time::sleep(Duration::from_secs(6)).await;
        assert_eq!(log.ends(), [], "a paused utterance does not end");
        assert!(bounded(speech.is_speaking()).await.expect("is_speaking"));
        bounded(speech.resume()).await.expect("resume");
        log.ended(1).await;
        assert_eq!(log.ends(), [(a, "finish")]);
    });
}

fn a_stop_after_an_early_pause_leaves_the_next_utterance_audible() {
    play(async |speech, log| {
        let a = say(&speech, SENTENCE, true).await;
        let _ = bounded(speech.pause()).await;
        bounded(speech.stop()).await.expect("stop");
        log.ended(1).await;
        let b = say(&speech, "still here", false).await;
        log.ended(2).await;
        assert_eq!(log.ends(), [(a, "cancel"), (b, "finish")]);
    });
}

async fn spoken_for(speech: &Speech, log: &Log, text: &str) -> Duration {
    let before = log.ends().len();
    let started = Instant::now();
    say(speech, text, true).await;
    log.ended(before + 1).await;
    assert_eq!(log.ends().last().map(|end| end.1), Some("finish"));
    started.elapsed()
}

fn silence_delays_the_speech() {
    play(async |speech, log| {
        spoken_for(&speech, &log, "warm up").await;
        let plain = spoken_for(&speech, &log, "hello").await;
        bounded(speech.set_silence(3000)).await.expect("silence");
        let delayed = spoken_for(&speech, &log, "hello").await;
        bounded(speech.set_silence(0)).await.expect("silence");
        assert!(
            delayed > plain + Duration::from_millis(2300),
            "plain {plain:?}, delayed {delayed:?}"
        );
    });
}

fn voices_and_languages_are_listed_without_a_second_init() {
    run(async |speech, _log| {
        let voices = bounded(speech.voices()).await;
        assert!(!voices.is_empty());
        assert!(!bounded(speech.languages()).await.is_empty());
        assert!(bounded(speech.is_language_available("en-US")).await);
        bounded(speech.set_language("en-US"))
            .await
            .expect("language");
        assert!(!bounded(speech.engines()).await.is_empty());
    });
}

fn seconds(wav: &[u8]) -> f64 {
    assert_eq!(&wav[0..4], b"RIFF");
    assert_eq!(&wav[8..12], b"WAVE");
    let mut at = 12;
    let mut bytes_per_second = 0;
    while at + 8 <= wav.len() {
        let size = u32::from_le_bytes(wav[at + 4..at + 8].try_into().unwrap()) as usize;
        match &wav[at..at + 4] {
            b"fmt " => {
                bytes_per_second = u32::from_le_bytes(wav[at + 16..at + 20].try_into().unwrap());
            }
            b"data" => {
                let data = size.min(wav.len() - at - 8);
                return data as f64 / f64::from(bytes_per_second);
            }
            _ => {}
        }
        at += 8 + size + size % 2;
    }
    panic!("no data chunk");
}

async fn synthesized(speech: &Speech, text: &str) -> Result<Vec<u8>, SpeechError> {
    bounded(speech.synthesize(text)).await
}

fn rate_one_is_about_three_times_normal_and_zero_about_half() {
    run(async |speech, _log| {
        if !HAS_SYNTHESIS {
            return;
        }
        bounded(speech.set_language("en-US"))
            .await
            .expect("language");
        let text = [SENTENCE; 4].join(" ");
        let mut lengths = Vec::new();
        for rate in [0.0, 0.25, 0.5, 0.75, 1.0] {
            bounded(speech.set_speech_rate(rate)).await.expect("rate");
            lengths.push(seconds(&synthesized(&speech, &text).await.expect("wav")));
        }
        bounded(speech.set_speech_rate(0.5)).await.expect("rate");
        println!("seconds at rate 0, 0.25, 0.5, 0.75, 1: {lengths:?}");
        let speed = |index: usize| lengths[2] / lengths[index];
        assert!((0.4..0.65).contains(&speed(0)), "{lengths:?}");
        assert!((2.4..3.6).contains(&speed(4)), "{lengths:?}");
    });
}

fn a_language_set_after_a_voice_wins() {
    run(async |speech, _log| {
        if !HAS_SYNTHESIS {
            return;
        }
        let voices = bounded(speech.voices()).await;
        let Some(other) = voices
            .iter()
            .find(|voice| voice.installed && !voice.language.to_lowercase().starts_with("en"))
        else {
            println!("no non-English voice on this host");
            return;
        };
        let text = SENTENCE;
        bounded(speech.set_language("en-US"))
            .await
            .expect("language");
        let english = synthesized(&speech, text).await.expect("wav").len();
        bounded(speech.set_voice(&other.id)).await.expect("voice");
        let foreign = synthesized(&speech, text).await.expect("wav").len();
        bounded(speech.set_language("en-US"))
            .await
            .expect("language");
        let back = synthesized(&speech, text).await.expect("wav").len();
        println!(
            "english {english}, {} {foreign}, english again {back}",
            other.id
        );
        assert!(back.abs_diff(english) < back.abs_diff(foreign));
    });
}

fn synthesis_works_while_speech_plays() {
    play(async |speech, log| {
        if !HAS_SYNTHESIS {
            return;
        }
        let a = say(&speech, SENTENCE, true).await;
        log.started(a).await;
        let wav = synthesized(&speech, "rendered on the side")
            .await
            .expect("wav");
        assert!(seconds(&wav) > 0.3);
        log.ended(1).await;
        assert_eq!(log.ends(), [(a, "finish")]);
    });
}
