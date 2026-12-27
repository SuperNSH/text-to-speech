---
title: Voices, Settings & WAV
summary: Pick a voice and language, set rate, pitch and volume, and synthesize to bytes.
---

## Pick a voice

A voice has `id`, `name`, `language`, a network flag and an installed flag. `setVoice` accepts only an installed voice from the list, else it fails with `ERR_TTS_VOICE_NOT_FOUND`.

```tsx
import { Speech } from "nsh-text-to-speech";

export async function useOfflineVoice(speech: Speech, language: string): Promise<boolean> {
  const voices = await speech.voices();
  const voice = voices.find((item) => item.language === language && item.installed && !item.networkRequired);
  if (voice === undefined) return false;
  await speech.setVoice(voice.id);
  return true;
}
```

```rust
use nsh_text_to_speech::{Speech, SpeechError};

pub async fn use_offline_voice(speech: &Speech, language: &str) -> Result<bool, SpeechError> {
    let voices = speech.voices().await;
    let Some(voice) = voices
        .iter()
        .find(|item| item.language == language && item.installed && !item.network_required)
    else {
        return Ok(false);
    };
    speech.set_voice(&voice.id).await?;
    Ok(true)
}
```

`voices`, `engines` and `languages` return an empty list when the platform call fails. An empty list does not tell you why. Call `init()` to get the reason.

## Settings

| Setting | TSX | Rust | Range |
| --- | --- | --- | --- |
| Rate | `setSpeechRate` | `set_speech_rate` | 0.0 to 1.0 |
| Pitch | `setPitch` | `set_pitch` | 0.5 to 2.0 |
| Volume | `setVolume` | `set_volume` | 0.0 to 1.0 |
| Silence before speech | `setSilence` | `set_silence` | milliseconds |
| Language | `setLanguage` | `set_language` | a tag such as `en-US` |

A value outside its range fails with `ERR_TTS_INVALID_ARGUMENT`. Silence has no effect on Windows, Linux or the web.

## Synthesize to WAV

`synthesize` returns the audio without playing it. One synthesis runs at a time, and a second call fails with `ERR_TTS_BUSY`. Linux and the web fail with `ERR_TTS_NOT_AVAILABLE`. Saving the bytes is up to you.

```tsx
import { Speech, SpeechError } from "nsh-text-to-speech";

export async function render(speech: Speech, text: string): Promise<Uint8Array | null> {
  try {
    return await speech.synthesize(text);
  } catch (error) {
    if (error instanceof SpeechError && error.code === "ERR_TTS_NOT_AVAILABLE") return null;
    throw error;
  }
}
```

```rust
use nsh_text_to_speech::{ErrorKind, Speech, SpeechError};

pub async fn render(speech: &Speech, text: &str) -> Result<Option<Vec<u8>>, SpeechError> {
    match speech.synthesize(text).await {
        Ok(wav) => Ok(Some(wav)),
        Err(error) if error.kind() == ErrorKind::NotAvailable => Ok(None),
        Err(error) => Err(error),
    }
}
```
