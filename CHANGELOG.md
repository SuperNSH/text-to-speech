# Changelog

## [Unreleased]

- Move to the unified root layout: the crate is the root package, TypeScript lives in `tsx/`, the examples live under `examples/`, and each example depends on the root by path.
- Require NSH 0.8.1: `nsh-core` 0.8.1 and `NSH_VERSION: v0.8.1` in CI.
- Require NSH 0.9.
- Serialize the Apple platform tests that share the process-wide speech synthesizer, so `isSpeaking` cannot observe another test's utterance.

## [0.1.0] - 2026-11-24

- First release on crates.io.
