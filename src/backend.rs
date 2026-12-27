use std::{
    future::{Future, ready},
    pin::Pin,
};

use crate::{
    error::{ErrorKind, SpeechError},
    options::{Engine, UtteranceEvent, Voice},
    watch::Device,
};

pub type BackendFuture<'a, T> = Pin<Box<dyn Future<Output = T> + 'a>>;

pub type EventSink = Box<dyn Fn(UtteranceEvent) + Send>;

pub trait Backend: Send + Sync {
    fn device(&self) -> Device {
        Device::default()
    }

    fn init(&self) -> BackendFuture<'_, Result<(), SpeechError>>;

    fn is_available(&self) -> BackendFuture<'_, Result<bool, SpeechError>>;

    fn speak(
        &self,
        text: &str,
        interrupt: bool,
        on_event: EventSink,
    ) -> BackendFuture<'_, Result<Option<u64>, SpeechError>>;

    fn stop(&self) -> BackendFuture<'_, Result<(), SpeechError>>;

    fn pause(&self) -> BackendFuture<'_, Result<(), SpeechError>>;

    fn resume(&self) -> BackendFuture<'_, Result<(), SpeechError>>;

    fn is_speaking(&self) -> BackendFuture<'_, Result<bool, SpeechError>>;

    fn synthesize(&self, text: &str) -> BackendFuture<'_, Result<Vec<u8>, SpeechError>>;

    fn voices(&self) -> BackendFuture<'_, Result<Vec<Voice>, SpeechError>>;

    fn engines(&self) -> BackendFuture<'_, Result<Vec<Engine>, SpeechError>>;

    fn languages(&self) -> BackendFuture<'_, Result<Vec<String>, SpeechError>>;

    fn max_speech_input_length(&self) -> BackendFuture<'_, Result<Option<usize>, SpeechError>>;

    fn set_language(&self, tag: &str) -> BackendFuture<'_, Result<(), SpeechError>>;

    fn set_voice(&self, id: &str) -> BackendFuture<'_, Result<(), SpeechError>>;

    fn set_rate(&self, rate: f32) -> BackendFuture<'_, Result<(), SpeechError>>;

    fn set_pitch(&self, pitch: f32) -> BackendFuture<'_, Result<(), SpeechError>>;

    fn set_volume(&self, volume: f32) -> BackendFuture<'_, Result<(), SpeechError>>;

    fn set_silence(&self, ms: u32) -> BackendFuture<'_, Result<(), SpeechError>>;

    fn clear_voice(&self) -> BackendFuture<'_, Result<(), SpeechError>> {
        unsupported()
    }

    fn set_engine(&self, _name: &str) -> BackendFuture<'_, Result<(), SpeechError>> {
        done()
    }

    fn set_ducking(&self, on: bool) -> BackendFuture<'_, Result<(), SpeechError>> {
        if on { unsupported() } else { done() }
    }

    fn set_ignore_silent_switch(&self, _on: bool) -> BackendFuture<'_, Result<(), SpeechError>> {
        done()
    }
}

fn done<'a>() -> BackendFuture<'a, Result<(), SpeechError>> {
    Box::pin(ready(Ok(())))
}

fn unsupported<'a>() -> BackendFuture<'a, Result<(), SpeechError>> {
    Box::pin(ready(Err(SpeechError::new(ErrorKind::NotAvailable))))
}
