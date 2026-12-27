---
title: Speaking & Events
summary: Queue and interrupt, wait for completion, follow events, pause and stop.
---

## Queue or interrupt

`speak` cuts off the current utterance by default in TSX. Pass `false` to add to the queue. Rust always takes the flag.

```tsx
import { Speech } from "nsh-text-to-speech";

export async function readSteps(speech: Speech, steps: string[]): Promise<void> {
  await speech.stop();
  for (const step of steps) await speech.speak(step, false);
}
```

```rust
use nsh_text_to_speech::{Speech, SpeechError};

pub async fn read_steps(speech: &Speech, steps: &[String]) -> Result<(), SpeechError> {
    speech.stop().await?;
    for step in steps {
        speech.speak(step, false).await?;
    }
    Ok(())
}
```

Each call returns an utterance id. It returns as soon as the utterance is accepted.

## Wait until it finishes

Turn on completion waiting and `speak` resolves when the speech ends. A stopped or interrupted utterance fails with `ERR_TTS_CANCELLED`.

```tsx
import { Speech, SpeechError } from "nsh-text-to-speech";

export async function announce(speech: Speech, text: string): Promise<boolean> {
  speech.awaitSpeakCompletion(true);
  try {
    await speech.speak(text);
    return true;
  } catch (error) {
    if (error instanceof SpeechError && error.code === "ERR_TTS_CANCELLED") return false;
    throw error;
  }
}
```

```rust
use nsh_text_to_speech::{ErrorKind, Speech, SpeechError};

pub async fn announce(speech: &Speech, text: &str) -> Result<bool, SpeechError> {
    speech.await_speak_completion(true);
    match speech.speak(text, true).await {
        Ok(_) => Ok(true),
        Err(error) if error.kind() == ErrorKind::Cancelled => Ok(false),
        Err(error) => Err(error),
    }
}
```

## Events

There are five events: start, progress, finish, cancel and error. TSX names them `tts-start` to `tts-error`. Rust has one handler, and setting a new one replaces it.

```tsx
import { signal } from "nsh";
import { Speech, type UtteranceEvent } from "nsh-text-to-speech";

export const position = signal(0);

export function follow(speech: Speech): () => void {
  const onProgress = (event: UtteranceEvent) => {
    if (event.kind.type === "progress") position.set(event.kind.location);
  };
  speech.addEventListener("tts-progress", onProgress);
  return () => speech.removeEventListener("tts-progress", onProgress);
}
```

```rust
use nsh_text_to_speech::{Speech, UtteranceEventKind};

pub fn follow(speech: &Speech) {
    speech.set_event_handler(|event| {
        if let UtteranceEventKind::Progress { location, length } = event.kind {
            println!("{} {location} {length}", event.utterance_id);
        }
    });
}
```

Progress gives the position and length of the word being spoken. Windows and Linux send no progress events.

## Pause, resume and stop

`pause` fails with `ERR_TTS_NOT_SPEAKING` when nothing is playing. `resume` fails the same way when nothing is paused. On Android both are unsupported: pausing while speaking fails with `ERR_TTS_BACKEND`, and `resume` fails with `ERR_TTS_NOT_SPEAKING`. `stop` works everywhere and cancels the queue too.

## Error codes

| Code | Meaning |
| --- | --- |
| `ERR_TTS_NOT_AVAILABLE` | Speech, or that feature, is not available here |
| `ERR_TTS_ENGINE_MISSING` | No speech engine or voice installed |
| `ERR_TTS_VOICE_NOT_FOUND` | Unknown or uninstalled voice |
| `ERR_TTS_LANGUAGE_NOT_SUPPORTED` | The platform does not support the language |
| `ERR_TTS_LANGUAGE_MISSING_DATA` | The voice data needs downloading |
| `ERR_TTS_NOT_SPEAKING` | Nothing to pause or resume |
| `ERR_TTS_INVALID_ARGUMENT` | Blank text, text too long, or a value out of range |
| `ERR_TTS_BUSY` | A synthesis is already running |
| `ERR_TTS_CANCELLED` | Stopped before it finished |
| `ERR_TTS_SYNTHESIS_FAILED` | The platform could not make the audio |
| `ERR_TTS_BACKEND` | Any other platform failure |
