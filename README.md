# nsh-text-to-speech

Read text aloud for [Native Shell](https://nsh.dev) apps in Rust and in TSX, over each platform's own speech engine. Behavior and names follow Flutter's [`flutter_tts`](https://pub.dev/packages/flutter_tts), with [`react-native-tts`](https://github.com/ak1394/react-native-tts)'s event names.

What it does:

- Speaks with queue or interrupt, pauses, resumes and stops through `AVSpeechSynthesizer` on Apple, `android.speech.tts` on Android, `Windows.Media.SpeechSynthesis` on Windows, speech-dispatcher on Linux and the Web Speech API on the web.
- Synthesizes text to WAV bytes without playing it.
- Lists voices, engines and languages, and sets the language, voice, rate, pitch, volume and pre-utterance silence.
- Reports one `UtteranceEvent` stream (start, progress, finish, cancel, error) in Rust and the five `tts-*` events in TSX.
- Fails with stable `ERR_TTS_*` codes, and carries a platform's own status where it has one.
- Exposes `#[native_module("nsh-text-to-speech/native")]` with `NativeSpeech`, `rustBackend`, `memoryBackend`, `Speech` and the error helpers in TSX.

[docs/parity.md](docs/parity.md) maps every reference API, and [docs/goals.md](docs/goals.md) records the error table and the named edge-case tests.

## Install

In the app's directory:

```sh
nsh add nsh-text-to-speech
```

Needs NSH 0.11.1 or later.

The TSX imports are `nsh-text-to-speech`, `nsh-text-to-speech/rust` and `nsh-text-to-speech/memory`.

## Try the demo

The demo in `examples/demo` speaks through the memory engine by default, and one press swaps in the device's own engine. It can speak with interrupt or queue, pause, resume, stop, synthesize to WAV, pick a voice, a language and the settings, and it shows every event. Open it on the web at https://supernsh.github.io/text-to-speech/, or download a build of the latest `master`:

| Platform | Download |
|---|---|
| macOS (Apple silicon) | [text-to-speech-demo-macos-arm64.zip](https://github.com/SuperNSH/text-to-speech/releases/latest/download/text-to-speech-demo-macos-arm64.zip) |
| macOS (Intel) | [text-to-speech-demo-macos-x86_64.zip](https://github.com/SuperNSH/text-to-speech/releases/latest/download/text-to-speech-demo-macos-x86_64.zip) |
| Linux x86_64 | [text-to-speech-demo-linux-x86_64.tar.gz](https://github.com/SuperNSH/text-to-speech/releases/latest/download/text-to-speech-demo-linux-x86_64.tar.gz) |
| Linux arm64 | [text-to-speech-demo-linux-arm64.tar.gz](https://github.com/SuperNSH/text-to-speech/releases/latest/download/text-to-speech-demo-linux-arm64.tar.gz) |
| Windows x86_64 | [text-to-speech-demo-windows-x86_64.zip](https://github.com/SuperNSH/text-to-speech/releases/latest/download/text-to-speech-demo-windows-x86_64.zip) |
| Windows arm64 | [text-to-speech-demo-windows-arm64.zip](https://github.com/SuperNSH/text-to-speech/releases/latest/download/text-to-speech-demo-windows-arm64.zip) |
| iOS simulator | [text-to-speech-demo-ios-simulator.zip](https://github.com/SuperNSH/text-to-speech/releases/latest/download/text-to-speech-demo-ios-simulator.zip) |
| Android (arm64) | [text-to-speech-demo-android.apk](https://github.com/SuperNSH/text-to-speech/releases/latest/download/text-to-speech-demo-android.apk) |
| Web (static site) | [text-to-speech-demo-web.tar.gz](https://github.com/SuperNSH/text-to-speech/releases/latest/download/text-to-speech-demo-web.tar.gz) |

- **macOS:** the app is signed ad hoc, not notarized, and needs macOS 14 or later. Clear the browser quarantine before opening it: `xattr -dr com.apple.quarantine <the unzipped .app>`.
- **iOS simulator:** an arm64 simulator build, so it needs Xcode with an iOS simulator runtime on an Apple silicon Mac. Unzip and install it on a booted simulator with `xcrun simctl install booted <the unzipped .app>`, or drag the `.app` onto the simulator window.

## Install and use it in Rust

Add the crate to `Cargo.toml`:

```toml
[dependencies]
nsh-text-to-speech = "0.5"
```

```rust
use nsh_text_to_speech::{Speech, SpeechError};

async fn greet(speech: &Speech) -> Result<(), SpeechError> {
    speech.set_language("en-US").await?;
    speech.set_speech_rate(0.5).await?;
    speech.speak("Hello from Native Shell", true).await?;
    Ok(())
}
```

Match on `error.code()` for the cases an app handles, such as `ERR_TTS_ENGINE_MISSING` or `ERR_TTS_CANCELLED`. Every utterance event reaches one handler: `speech.set_event_handler(|event| ...)`.

## Install and use it in TSX

After `nsh add nsh-text-to-speech`, import as below. From a local checkout instead, add a path dependency in the app's `nsh.json`:

```json
{
  "name": "My app",
  "id": "com.example.app",
  "version": "0.1.0",
  "build": 1,
  "entry": "App.tsx",
  "dependencies": {
    "nsh-text-to-speech": { "path": "path/to/text-to-speech" }
  }
}
```

```tsx
import { mount, Text, View } from "nsh";
import { Speech, SpeechError } from "nsh-text-to-speech";

const speech = new Speech();

function App() {
  const say = () => {
    speech.speak("Hello from Native Shell").then(
      (id) => console.log("speaking", id),
      (error: unknown) => console.log(error instanceof SpeechError ? error.code : "unknown error"),
    );
  };
  return (
    <View class="flex-1 p-4">
      <Text role="button" onPress={say} class="rounded-(--radius) bg-muted px-3 py-2">Speak</Text>
    </View>
  );
}

mount(App);
```

`error.code` carries the same stable `ERR_TTS_*` codes as Rust. Events arrive through `addEventListener` under react-native-tts's five names, `tts-start` through `tts-error`.

`examples/demo` is a complete app built on the package and carries its own `nsh test` suite. `examples/tsx-app` holds the TSX example and unit test suite, and `examples/rust-app` holds the Rust example and headless test.

## Platform support

| Platform | Engine | What the bridge does |
|---|---|---|
| Apple (iOS, macOS) | `AVSpeechSynthesizer` | Speak, pause, resume, stop; voice list; rate, pitch, volume; silence as the pre-utterance delay; synthesis to WAV |
| Android | `android.speech.tts.TextToSpeech` | Queue or interrupt; engine list and default; voices and languages; `LANG_MISSING_DATA` and `LANG_NOT_SUPPORTED` |
| Windows | `Windows.Media.SpeechSynthesis` | Voices; rate, pitch, volume; synthesis to WAV; synthesis faults as `ERR_TTS_SYNTHESIS_FAILED` |
| Linux | speech-dispatcher over SSIP | Speak, stop, pause, resume; rate, pitch, volume; the server's language list |
| Web | Web Speech API | Queue or cancel; voice list; `onerror`, `onboundary` progress |
| Anything else | none | No backend: `Speech::new()` fails with `ERR_TTS_NOT_AVAILABLE` |

CI compiles the Android and web bridges for their targets; it has no device or browser runner, so their runtime behavior stays unverified here. No CI job plays audio. The demo builds are unsigned.

## Layout

- `src/`: the Rust crate and native module. `lib.rs` registers the `nsh-text-to-speech/native` module; `speech.rs`, `backend.rs`, `options.rs`, `error.rs` and `fake.rs` hold the API, the backend trait and the scripted test backend; `src/platform/` holds the apple, android, windows, linux, web and unsupported bridges.
- `tsx/`: the TypeScript module (`index.ts`, `speech.ts`, `rust.ts`, `backend.ts`, `memory.ts`, `options.ts`, `errors.ts`).
- `tests/`: the Rust integration suite (`speech.rs`).
- `examples/demo/`: the NSH demo app, its `nsh test` suite, and the nine-target package.
- `examples/tsx-app/`: the TSX example and `nsh test` suite.
- `examples/rust-app/`: the Rust example and `nsh_testing::Headless` test.
- `docs/`: `brief.md`, `goals.md`, `decisions.md`, `parity.md` and `audit.md`.

## Docs

- [docs/goals.md](docs/goals.md): goals, acceptance gates, error codes, edge cases and platform coverage.
- [docs/parity.md](docs/parity.md): every `flutter_tts` and `react-native-tts` API and what it does here.
- [docs/decisions.md](docs/decisions.md): what was chosen and why.
- [docs/audit.md](docs/audit.md): every doc claim checked against the code and the CI runs.
- [docs/brief.md](docs/brief.md): the research brief this started from.

## What CI does, and what it does not

CI runs on every push to `master` and on pull requests:

- **Format**: `cargo fmt --all -- --check` at the root and `cargo fmt --check` in `examples/rust-app`.
- **Rust** on Linux, macOS and Windows: Clippy with `-D warnings` over all targets and the test suite for `nsh-text-to-speech`, plus Clippy and the tests in `examples/rust-app`.
- **Package**: `scripts/publish-crates.sh verify` and `scripts/check-nsh-add.sh`, which installs the packaged `.crate` into a fresh TSX app with `nsh add --path` and checks the `Speech`, `rustBackend` and `memoryBackend` exports.
- **Cross-check** for iOS, the iOS simulator, Android, wasm and wasip1: Clippy for each target, which compiles each platform's code. `wasm32-wasip1` is the unsupported target, so its not-available path and test compile here. The two iOS targets run in the macOS leg of the Rust job.
- **TypeScript**: `nsh check`, `nsh build` with no warnings, and `nsh test` in `examples/tsx-app`, plus `nsh check` and `nsh test` in `examples/demo`.

On pushes to `master` only, after those jobs:

- **Demo**: a nine-platform matrix packages `examples/demo` — macOS on arm64 and x86_64, Linux on x86_64 and arm64, Windows on x86_64 and arm64, the iOS simulator, Android (arm64-v8a) and the web.
- **Publish**: replaces the `latest` release with those nine builds — the downloads in [Try the demo](#try-the-demo).
- **Pages**: deploys the demo's web build to GitHub Pages at https://supernsh.github.io/text-to-speech/.

## Development

Nothing builds on a developer's machine. Compile, test and package in CI, and read the results with `gh run`. `cargo fmt` is the only local command the repo expects.

## License

MIT, as in [LICENSE](LICENSE).

Repository: https://github.com/SuperNSH/text-to-speech
