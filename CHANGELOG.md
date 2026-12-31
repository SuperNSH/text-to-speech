# Changelog

## [0.6.2] - 2026-12-31

- Require NSH 0.12.0.

## [0.6.1] - 2026-12-30

- Require NSH 0.12.0.

## [0.6.0] - 2026-12-28

- **Breaking:** `rate` means the same speed everywhere: 0 is half speed, 0.5 is normal and 1 is three times normal.
- **Breaking:** an awaited `speak` that no utterance ever starts for fails with `ERR_TTS_BACKEND` after 15 s plus the set silence, and `synthesize` after 150 s (10 s without a first buffer on Apple). `set_time_limits` in Rust, and `startLimitMs` and `synthesisLimitMs` in TSX, change this.
- New in Rust and TSX: `isAvailable`, `clearVoice`, `setEngine`, `setDucking` (Android and iOS) and `setIgnoreSilentSwitch` (iOS). New in Rust: `Device` and `Backend::device`.
- Android: events keep arriving after the first one, `interrupt` and queueing are no longer swapped, a failed start is retried, and `pause` and `resume` replay from the last word.
- Linux: queued utterances are no longer cancelled by the next one, speech-dispatcher is started when it is not running, and a dropped connection no longer deadlocks.
- Linux and Windows: `progress` events report words. `setSilence` works on Linux, Windows, Apple and the web.
- Windows: an interrupt during synthesis goes ahead of the queue. Without an audio output, speaking fails with `ERR_TTS_NOT_AVAILABLE`.
- Apple: an interrupt or stop reports `cancel` immediately. `setLanguage` after `setVoice` wins over the voice, as it now does on every platform.
- Web: `voices` and `languages` wait for the browser to load them.
- Known limit: when the system never reports the end of an utterance that started, that `speak` keeps waiting. Linux gives up after an hour.
- The macOS job's commands passed locally on 2026-12-28 while GitHub's macOS runners were busy.

## [0.5.0] - 2026-12-27

- Require NSH 0.11.1.

## [0.4.0] - 2026-12-24

- Require NSH 0.11.0.

## [0.3.0] - 2026-12-18

- Require NSH 0.10.1.

## [0.2.0] - 2026-12-09

- Move to the unified root layout: the crate is the root package, TypeScript lives in `tsx/`, the examples live under `examples/`, and each example depends on the root by path.
- Require NSH 0.9.0: `nsh-core` 0.9.0 and `NSH_VERSION: v0.9.0` in CI.
- Serialize the Apple platform tests that share the process-wide speech synthesizer, so `isSpeaking` cannot observe another test's utterance.
- CI run [48341564932](https://github.com/SuperNSH/text-to-speech/actions/runs/48341564932) was green on every job on 2026-12-09.

## [0.1.0] - 2026-11-24

- First release on crates.io.
