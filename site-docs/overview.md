---
title: Overview & Installation
summary: Read text aloud in Native Shell apps with Rust and TSX, using each platform's own speech engine.
---

## What it is

`nsh-text-to-speech` speaks text through the speech engine of the operating system. You can queue or interrupt, pause and stop, listen for events, choose a voice and language, and on some platforms get the audio as WAV bytes. The names follow Flutter's `flutter_tts`.

## Installation

```bash
# TSX
nsh add nsh-text-to-speech

# Rust
cargo add nsh-text-to-speech
```

TSX imports come from `nsh-text-to-speech`, `nsh-text-to-speech/rust` and `nsh-text-to-speech/memory`. The required NSH version is in [nsh.json](https://github.com/SuperNSH/text-to-speech/blob/master/nsh.json).

To use a local checkout in a TSX app, add a path dependency to the app's `nsh.json`:

```json
{
  "dependencies": {
    "nsh-text-to-speech": { "path": "path/to/text-to-speech" }
  }
}
```

## Quick start

```tsx
import { Text } from "nsh";
import { Speech, SpeechError } from "nsh-text-to-speech";

const speech = new Speech();

export function SpeakButton() {
  const say = () => {
    speech.speak("Hello from Native Shell").catch((error: unknown) => {
      console.log(error instanceof SpeechError ? error.code : "unknown error");
    });
  };

  return <Text role="button" onPress={say}>Speak</Text>;
}
```

```rust
use nsh_text_to_speech::{Speech, SpeechError};

pub async fn greet() -> Result<(), SpeechError> {
    let speech = Speech::new()?;
    speech.speak("Hello from Native Shell", true).await?;
    Ok(())
}
```

## Platform support

| Platform | Engine | Pause, resume | WAV synthesis | Progress events | Silence |
| --- | --- | --- | --- | --- | --- |
| iOS, macOS | AVSpeechSynthesizer | Yes | Yes | Yes | Yes |
| Android | TextToSpeech | No. Pause fails with `ERR_TTS_BACKEND`, resume with `ERR_TTS_NOT_SPEAKING` | Yes | Yes | Yes |
| Windows | Windows.Media.SpeechSynthesis | Yes | Yes | No | No effect |
| Linux | speech-dispatcher | Yes | No, fails with `ERR_TTS_NOT_AVAILABLE` | No | No effect |
| Web | Web Speech API | Yes | No, fails with `ERR_TTS_NOT_AVAILABLE` | Yes | No effect |

On any other target, `Speech::new()` fails with `ERR_TTS_NOT_AVAILABLE`.

## Limits

- No CI job plays audio. The Android and web code is compiled there but has not been run on a device or in a browser.
- Android cannot pause. Use `stop`.
- The library does not declare the Android TTS service query, so on Android 11 and later the app may not find the speech engine. Add it to your app's `nsh.json`:

  ```json
  {
    "android": {
      "queries": ["<intent><action android:name=\"android.intent.action.TTS_SERVICE\" /></intent>"]
    }
  }
  ```

- Linux needs a speech-dispatcher server.
- Windows with no installed voice fails `init()` with `ERR_TTS_ENGINE_MISSING`.
- The library does not manage audio focus or audio session settings.

The [parity notes](https://github.com/SuperNSH/text-to-speech/blob/master/docs/parity.md) map it to `flutter_tts` and `react-native-tts`.
