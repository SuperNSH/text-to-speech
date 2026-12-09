# Changelog

## [Unreleased]

- Move to the unified root layout: the crate is the root package, TypeScript lives in `tsx/`, the examples live under `examples/`, and each example depends on the root by path.
- Require NSH 0.9.0: `nsh-core` 0.9.0 and `NSH_VERSION: v0.9.0` in CI.
- Serialize the Apple platform tests that share the process-wide speech synthesizer, so `isSpeaking` cannot observe another test's utterance.

## [0.1.0] - 2026-11-24

- First release on crates.io.
