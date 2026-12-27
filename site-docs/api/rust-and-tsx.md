---
title: Rust & TSX API
summary: Public exports of the nsh-text-to-speech crate and TSX modules.
---

## Speech

| TSX (`Speech`) | Rust (`Speech`) |
| --- | --- |
| `new Speech({ backend? })` | `Speech::new() -> Result`, `Speech::with_backend(Box<dyn Backend>)` |
| `init()` | `init()` |
| `speak(text, interrupt = true)` | `speak(&str, interrupt)` |
| `awaitSpeakCompletion(wait)` | `await_speak_completion(wait)` |
| `stop()`, `pause()`, `resume()` | `stop()`, `pause()`, `resume()` |
| `isSpeaking()` | `is_speaking()` |
| `synthesize(text): Promise<Uint8Array>` | `synthesize(&str) -> Result<Vec<u8>, _>` |
| `setLanguage`, `setVoice` | `set_language`, `set_voice` |
| `setSpeechRate`, `setPitch`, `setVolume`, `setSilence` | `set_speech_rate`, `set_pitch`, `set_volume`, `set_silence` |
| `voices()`, `engines()`, `languages()` | `voices()`, `engines()`, `languages()` |
| `isLanguageAvailable(tag)` | `is_language_available(tag)` |
| `maxSpeechInputLength(): Promise<number \| null>` | `max_speech_input_length() -> Option<usize>` |
| `addEventListener`, `removeEventListener` | `set_event_handler(handler)` |

Rust methods are `async` except `await_speak_completion` and `set_event_handler`. Only Android reports a maximum input length. TSX counts it in UTF-16 units and Rust in characters.

## Types

| Type | TSX | Rust |
| --- | --- | --- |
| `Voice` | `id`, `name`, `language`, `networkRequired`, `installed` | `id`, `name`, `language`, `network_required`, `installed` |
| `Engine` | `name`, `label`, `default` | `name`, `label`, `default` |
| `UtteranceId` | `number` | `u64` |
| `UtteranceEvent` | `utteranceId`, `kind` | `utterance_id`, `kind` |
| Event kind | `UtteranceKind`, tagged by `type` | `UtteranceEventKind`: `Start`, `Progress`, `Finish`, `Cancel`, `Error` |

## TSX exports

`nsh-text-to-speech`:

- `Speech`, `SpeechOptions`, `SpeechBackend`
- `SpeechError` (has `code` and optional `status`), `SpeechErrorCode`, `speechError(code)`, `asSpeechError(unknown)`
- `Voice`, `Engine`, `UtteranceId`, `UtteranceKind`, `UtteranceEvent`, `UtteranceEventName`
- `rustBackend`, `memoryBackend`, `MemorySpeech`, `MemorySpeechConfig`

`nsh-text-to-speech/memory`: `memoryBackend(config?)`. It has no voices unless you pass some. Drive it with `finishUtterance`, `failUtterance`, `emitProgress` and `setVoices`. Inspect it with `speaks`, `interrupts`, `stops`, `pauses`, `resumes`, `lastLanguage`, `lastVoice`, `lastRate`, `lastPitch`, `lastVolume` and `lastSilence`.

`nsh-text-to-speech/rust`: `rustBackend()`. It also exports `bufferEarly` and `takeHeld`, which the backend uses to order events.

## Rust exports

- `Speech`, `Voice`, `Engine`, `UtteranceId`, `UtteranceEvent`, `UtteranceEventKind`
- `SpeechError` (`new`, `with_status`, `kind`, `status`, `code`, `message`), `ErrorKind` (`code`, `message`)
- `Backend`, `BackendFuture`, `EventSink`, `FakeBackend`
- `NativeSpeech`, `NativeVoice`, `NativeEngine`, `NativeUtteranceEvent`, used by the TSX binding

`FakeBackend` is the scripted backend for tests. Its methods include `finish_utterance`, `error_utterance`, `progress_utterance`, `fail_next_speak`, `set_voices` and `last_text`.

Source: [src/lib.rs](https://github.com/SuperNSH/text-to-speech/blob/master/src/lib.rs) and [tsx/index.ts](https://github.com/SuperNSH/text-to-speech/blob/master/tsx/index.ts).
