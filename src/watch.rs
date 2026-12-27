use std::{
    future::{Future, poll_fn},
    pin::Pin,
    sync::{
        Arc, OnceLock,
        atomic::{AtomicU64, AtomicUsize, Ordering},
    },
    task::Poll,
    time::Duration,
};

use tokio::sync::oneshot;

use crate::{
    error::{ErrorKind, SpeechError},
    options::UtteranceEventKind,
};

pub(crate) const START_LIMIT: Duration = Duration::from_secs(15);
pub(crate) const SYNTHESIS_LIMIT: Duration = Duration::from_secs(150);

#[derive(Default)]
struct Activity {
    heard: AtomicU64,
    speaking: AtomicUsize,
}

#[derive(Clone, Default)]
pub struct Device(Arc<Activity>);

impl Device {
    pub(crate) fn platform() -> Self {
        static PLATFORM: OnceLock<Device> = OnceLock::new();
        PLATFORM.get_or_init(Self::default).clone()
    }

    pub(crate) fn audible(&self) -> Audible {
        Audible {
            device: self.clone(),
            on: false,
        }
    }

    pub(crate) fn heard(&self) -> u64 {
        self.0.heard.load(Ordering::SeqCst)
    }

    pub(crate) fn anyone_speaking(&self) -> bool {
        self.0.speaking.load(Ordering::SeqCst) > 0
    }
}

pub(crate) struct Audible {
    device: Device,
    on: bool,
}

impl Audible {
    pub(crate) fn hear(&mut self, kind: &UtteranceEventKind) {
        self.device.0.heard.fetch_add(1, Ordering::SeqCst);
        match kind {
            UtteranceEventKind::Start => self.set(true),
            UtteranceEventKind::Progress { .. } => {}
            UtteranceEventKind::Finish
            | UtteranceEventKind::Cancel
            | UtteranceEventKind::Error(_) => self.set(false),
        }
    }

    fn set(&mut self, on: bool) {
        if self.on == on {
            return;
        }
        self.on = on;
        if on {
            self.device.0.speaking.fetch_add(1, Ordering::SeqCst);
        } else {
            self.device.0.speaking.fetch_sub(1, Ordering::SeqCst);
        }
    }
}

impl Drop for Audible {
    fn drop(&mut self) {
        self.set(false);
    }
}

pub(crate) struct Alarm {
    rang: oneshot::Receiver<()>,
    #[cfg(not(all(target_arch = "wasm32", target_os = "unknown")))]
    _cancel: std::sync::mpsc::Sender<()>,
}

impl Alarm {
    #[cfg(not(all(target_arch = "wasm32", target_os = "unknown")))]
    pub(crate) fn after(delay: Duration) -> Result<Self, SpeechError> {
        let (ring, rang) = oneshot::channel();
        let (cancel, cancelled) = std::sync::mpsc::channel::<()>();
        std::thread::Builder::new()
            .name("nsh-tts-alarm".into())
            .spawn(move || {
                if cancelled.recv_timeout(delay) == Err(std::sync::mpsc::RecvTimeoutError::Timeout)
                {
                    let _ = ring.send(());
                }
            })
            .map_err(|_| SpeechError::new(ErrorKind::Backend))?;
        Ok(Self {
            rang,
            _cancel: cancel,
        })
    }

    #[cfg(all(target_arch = "wasm32", target_os = "unknown"))]
    pub(crate) fn after(delay: Duration) -> Result<Self, SpeechError> {
        use wasm_bindgen::{JsCast, closure::Closure};

        let failed = || SpeechError::new(ErrorKind::Backend);
        let (ring, rang) = oneshot::channel();
        let wake = Closure::once_into_js(move || {
            let _ = ring.send(());
        });
        let millis = i32::try_from(delay.as_millis()).unwrap_or(i32::MAX);
        web_sys::window()
            .ok_or_else(failed)?
            .set_timeout_with_callback_and_timeout_and_arguments_0(wake.unchecked_ref(), millis)
            .map_err(|_| failed())?;
        Ok(Self { rang })
    }
}

pub(crate) async fn before<F: Future + Unpin>(
    mut future: F,
    mut alarm: Alarm,
) -> Option<F::Output> {
    poll_fn(move |context| {
        if let Poll::Ready(output) = Pin::new(&mut future).poll(context) {
            return Poll::Ready(Some(output));
        }
        Pin::new(&mut alarm.rang).poll(context).map(|_| None)
    })
    .await
}
