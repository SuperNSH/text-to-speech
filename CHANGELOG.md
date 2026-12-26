# Changelog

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
