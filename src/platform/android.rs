use std::{
    collections::{HashMap, VecDeque},
    ffi::c_void,
    panic::{AssertUnwindSafe, catch_unwind},
    sync::{
        Arc, Mutex, OnceLock, PoisonError,
        mpsc::{self, RecvTimeoutError},
    },
    thread,
    time::{Duration, Instant},
};

use jni::{
    Env, JavaVM, NativeMethod, jni_sig, jni_str, native_method,
    objects::{Global, JClass, JObject, JString},
    sys::{jboolean, jint, jlong},
};
use tokio::sync::oneshot;

use super::{
    android_codes::{PlatformId, call_result, init_result, language_result, parse_id, queue_mode},
    queue::{Delivery, Play, Queue, Step},
    rate_multiplier,
};
use crate::{
    backend::{Backend, BackendFuture, EventSink},
    error::{ErrorKind, SpeechError},
    options::{Engine, UtteranceEventKind, UtteranceId, Voice},
};

#[rustfmt::skip]
const BRIDGE_DEX: &[u8] = &[
    0x64, 0x65, 0x78, 0x0a, 0x30, 0x33, 0x38, 0x00, 0x90, 0xad, 0x43, 0x7a, 0x28, 0x01, 0x0d, 0x40,
    0x26, 0xb9, 0xa6, 0x80, 0xc0, 0x99, 0x29, 0x5e, 0x39, 0x92, 0x12, 0xab, 0x47, 0x4f, 0x2e, 0x49,
    0x14, 0x04, 0x00, 0x00, 0x70, 0x00, 0x00, 0x00, 0x78, 0x56, 0x34, 0x12, 0x00, 0x00, 0x00, 0x00,
    0x00, 0x00, 0x00, 0x00, 0x80, 0x03, 0x00, 0x00, 0x14, 0x00, 0x00, 0x00, 0x70, 0x00, 0x00, 0x00,
    0x07, 0x00, 0x00, 0x00, 0xc0, 0x00, 0x00, 0x00, 0x05, 0x00, 0x00, 0x00, 0xdc, 0x00, 0x00, 0x00,
    0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x08, 0x00, 0x00, 0x00, 0x18, 0x01, 0x00, 0x00,
    0x01, 0x00, 0x00, 0x00, 0x58, 0x01, 0x00, 0x00, 0x9c, 0x02, 0x00, 0x00, 0x78, 0x01, 0x00, 0x00,
    0xc0, 0x01, 0x00, 0x00, 0xc8, 0x01, 0x00, 0x00, 0xd5, 0x01, 0x00, 0x00, 0xd8, 0x01, 0x00, 0x00,
    0x0a, 0x02, 0x00, 0x00, 0x3a, 0x02, 0x00, 0x00, 0x55, 0x02, 0x00, 0x00, 0x69, 0x02, 0x00, 0x00,
    0x6c, 0x02, 0x00, 0x00, 0x70, 0x02, 0x00, 0x00, 0x74, 0x02, 0x00, 0x00, 0x7b, 0x02, 0x00, 0x00,
    0x80, 0x02, 0x00, 0x00, 0x83, 0x02, 0x00, 0x00, 0x8b, 0x02, 0x00, 0x00, 0x94, 0x02, 0x00, 0x00,
    0x9c, 0x02, 0x00, 0x00, 0xaa, 0x02, 0x00, 0x00, 0xb3, 0x02, 0x00, 0x00, 0xbb, 0x02, 0x00, 0x00,
    0x02, 0x00, 0x00, 0x00, 0x03, 0x00, 0x00, 0x00, 0x04, 0x00, 0x00, 0x00, 0x05, 0x00, 0x00, 0x00,
    0x06, 0x00, 0x00, 0x00, 0x07, 0x00, 0x00, 0x00, 0x0c, 0x00, 0x00, 0x00, 0x07, 0x00, 0x00, 0x00,
    0x05, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x08, 0x00, 0x00, 0x00, 0x05, 0x00, 0x00, 0x00,
    0x9c, 0x01, 0x00, 0x00, 0x09, 0x00, 0x00, 0x00, 0x05, 0x00, 0x00, 0x00, 0xa4, 0x01, 0x00, 0x00,
    0x0a, 0x00, 0x00, 0x00, 0x05, 0x00, 0x00, 0x00, 0xac, 0x01, 0x00, 0x00, 0x0b, 0x00, 0x00, 0x00,
    0x05, 0x00, 0x00, 0x00, 0xb8, 0x01, 0x00, 0x00, 0x02, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
    0x03, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x03, 0x00, 0x02, 0x00, 0x0d, 0x00, 0x00, 0x00,
    0x03, 0x00, 0x02, 0x00, 0x0e, 0x00, 0x00, 0x00, 0x03, 0x00, 0x01, 0x00, 0x0f, 0x00, 0x00, 0x00,
    0x03, 0x00, 0x03, 0x00, 0x10, 0x00, 0x00, 0x00, 0x03, 0x00, 0x02, 0x00, 0x11, 0x00, 0x00, 0x00,
    0x03, 0x00, 0x04, 0x00, 0x12, 0x00, 0x00, 0x00, 0x03, 0x00, 0x00, 0x00, 0x11, 0x00, 0x00, 0x00,
    0x02, 0x00, 0x00, 0x00, 0x94, 0x01, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
    0x5d, 0x03, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x01, 0x00, 0x01, 0x00, 0x01, 0x00, 0x00, 0x00,
    0x90, 0x01, 0x00, 0x00, 0x04, 0x00, 0x00, 0x00, 0x70, 0x10, 0x00, 0x00, 0x00, 0x00, 0x0e, 0x00,
    0x0d, 0x00, 0x0e, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00,
    0x00, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x04, 0x00, 0x00, 0x00, 0x04, 0x00, 0x00, 0x00,
    0x04, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x02, 0x00, 0x00, 0x00, 0x04, 0x00, 0x06, 0x00,
    0x06, 0x3c, 0x69, 0x6e, 0x69, 0x74, 0x3e, 0x00, 0x0b, 0x42, 0x72, 0x69, 0x64, 0x67, 0x65, 0x2e,
    0x6a, 0x61, 0x76, 0x61, 0x00, 0x01, 0x49, 0x00, 0x30, 0x4c, 0x61, 0x6e, 0x64, 0x72, 0x6f, 0x69,
    0x64, 0x2f, 0x73, 0x70, 0x65, 0x65, 0x63, 0x68, 0x2f, 0x74, 0x74, 0x73, 0x2f, 0x54, 0x65, 0x78,
    0x74, 0x54, 0x6f, 0x53, 0x70, 0x65, 0x65, 0x63, 0x68, 0x24, 0x4f, 0x6e, 0x49, 0x6e, 0x69, 0x74,
    0x4c, 0x69, 0x73, 0x74, 0x65, 0x6e, 0x65, 0x72, 0x3b, 0x00, 0x2e, 0x4c, 0x61, 0x6e, 0x64, 0x72,
    0x6f, 0x69, 0x64, 0x2f, 0x73, 0x70, 0x65, 0x65, 0x63, 0x68, 0x2f, 0x74, 0x74, 0x73, 0x2f, 0x55,
    0x74, 0x74, 0x65, 0x72, 0x61, 0x6e, 0x63, 0x65, 0x50, 0x72, 0x6f, 0x67, 0x72, 0x65, 0x73, 0x73,
    0x4c, 0x69, 0x73, 0x74, 0x65, 0x6e, 0x65, 0x72, 0x3b, 0x00, 0x19, 0x4c, 0x64, 0x65, 0x76, 0x2f,
    0x73, 0x75, 0x70, 0x65, 0x72, 0x6e, 0x73, 0x68, 0x2f, 0x74, 0x74, 0x73, 0x2f, 0x42, 0x72, 0x69,
    0x64, 0x67, 0x65, 0x3b, 0x00, 0x12, 0x4c, 0x6a, 0x61, 0x76, 0x61, 0x2f, 0x6c, 0x61, 0x6e, 0x67,
    0x2f, 0x53, 0x74, 0x72, 0x69, 0x6e, 0x67, 0x3b, 0x00, 0x01, 0x56, 0x00, 0x02, 0x56, 0x49, 0x00,
    0x02, 0x56, 0x4c, 0x00, 0x05, 0x56, 0x4c, 0x49, 0x49, 0x49, 0x00, 0x03, 0x56, 0x4c, 0x5a, 0x00,
    0x01, 0x5a, 0x00, 0x06, 0x6f, 0x6e, 0x44, 0x6f, 0x6e, 0x65, 0x00, 0x07, 0x6f, 0x6e, 0x45, 0x72,
    0x72, 0x6f, 0x72, 0x00, 0x06, 0x6f, 0x6e, 0x49, 0x6e, 0x69, 0x74, 0x00, 0x0c, 0x6f, 0x6e, 0x52,
    0x61, 0x6e, 0x67, 0x65, 0x53, 0x74, 0x61, 0x72, 0x74, 0x00, 0x07, 0x6f, 0x6e, 0x53, 0x74, 0x61,
    0x72, 0x74, 0x00, 0x06, 0x6f, 0x6e, 0x53, 0x74, 0x6f, 0x70, 0x00, 0x9f, 0x01, 0x7e, 0x7e, 0x44,
    0x38, 0x7b, 0x22, 0x62, 0x61, 0x63, 0x6b, 0x65, 0x6e, 0x64, 0x22, 0x3a, 0x22, 0x64, 0x65, 0x78,
    0x22, 0x2c, 0x22, 0x63, 0x6f, 0x6d, 0x70, 0x69, 0x6c, 0x61, 0x74, 0x69, 0x6f, 0x6e, 0x2d, 0x6d,
    0x6f, 0x64, 0x65, 0x22, 0x3a, 0x22, 0x72, 0x65, 0x6c, 0x65, 0x61, 0x73, 0x65, 0x22, 0x2c, 0x22,
    0x68, 0x61, 0x73, 0x2d, 0x63, 0x68, 0x65, 0x63, 0x6b, 0x73, 0x75, 0x6d, 0x73, 0x22, 0x3a, 0x66,
    0x61, 0x6c, 0x73, 0x65, 0x2c, 0x22, 0x6d, 0x69, 0x6e, 0x2d, 0x61, 0x70, 0x69, 0x22, 0x3a, 0x32,
    0x36, 0x2c, 0x22, 0x73, 0x68, 0x61, 0x2d, 0x31, 0x22, 0x3a, 0x22, 0x61, 0x37, 0x61, 0x64, 0x31,
    0x38, 0x61, 0x37, 0x30, 0x34, 0x36, 0x30, 0x62, 0x37, 0x39, 0x39, 0x64, 0x30, 0x34, 0x38, 0x32,
    0x65, 0x34, 0x39, 0x37, 0x63, 0x31, 0x30, 0x39, 0x61, 0x37, 0x35, 0x62, 0x66, 0x37, 0x66, 0x39,
    0x31, 0x64, 0x65, 0x22, 0x2c, 0x22, 0x76, 0x65, 0x72, 0x73, 0x69, 0x6f, 0x6e, 0x22, 0x3a, 0x22,
    0x38, 0x2e, 0x31, 0x30, 0x2e, 0x39, 0x2d, 0x64, 0x65, 0x76, 0x22, 0x7d, 0x00, 0x00, 0x00, 0x01,
    0x06, 0x01, 0x81, 0x80, 0x04, 0xf8, 0x02, 0x02, 0x81, 0x02, 0x00, 0x01, 0x81, 0x02, 0x00, 0x01,
    0x81, 0x02, 0x00, 0x01, 0x81, 0x02, 0x00, 0x01, 0x81, 0x02, 0x00, 0x01, 0x81, 0x02, 0x00, 0x00,
    0x0c, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
    0x01, 0x00, 0x00, 0x00, 0x14, 0x00, 0x00, 0x00, 0x70, 0x00, 0x00, 0x00, 0x02, 0x00, 0x00, 0x00,
    0x07, 0x00, 0x00, 0x00, 0xc0, 0x00, 0x00, 0x00, 0x03, 0x00, 0x00, 0x00, 0x05, 0x00, 0x00, 0x00,
    0xdc, 0x00, 0x00, 0x00, 0x05, 0x00, 0x00, 0x00, 0x08, 0x00, 0x00, 0x00, 0x18, 0x01, 0x00, 0x00,
    0x06, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x58, 0x01, 0x00, 0x00, 0x01, 0x20, 0x00, 0x00,
    0x01, 0x00, 0x00, 0x00, 0x78, 0x01, 0x00, 0x00, 0x03, 0x20, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00,
    0x90, 0x01, 0x00, 0x00, 0x01, 0x10, 0x00, 0x00, 0x05, 0x00, 0x00, 0x00, 0x94, 0x01, 0x00, 0x00,
    0x02, 0x20, 0x00, 0x00, 0x14, 0x00, 0x00, 0x00, 0xc0, 0x01, 0x00, 0x00, 0x00, 0x20, 0x00, 0x00,
    0x01, 0x00, 0x00, 0x00, 0x5d, 0x03, 0x00, 0x00, 0x00, 0x10, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00,
    0x80, 0x03, 0x00, 0x00,
];

const KEY_PARAM_VOLUME: &str = "volume";
const KEY_FEATURE_NOT_INSTALLED: &str = "notInstalled";
const AUDIO_SERVICE: &str = "audio";
const AUDIOFOCUS_GAIN_TRANSIENT_MAY_DUCK: jint = 3;
const INIT_TIMEOUT: Duration = Duration::from_secs(10);
const SYNTHESIS_TIMEOUT: Duration = Duration::from_secs(120);
const HEARTBEAT: Duration = Duration::from_secs(2);

impl From<jni::errors::Error> for SpeechError {
    fn from(_: jni::errors::Error) -> Self {
        SpeechError::new(ErrorKind::Backend)
    }
}

type Job = Box<dyn FnOnce(&mut Worker) + Send>;
type Audio = oneshot::Sender<Result<Vec<u8>, SpeechError>>;

enum Message {
    Job(Job),
    Callback(Callback),
}

enum Callback {
    Start(PlatformId),
    Range(PlatformId, u64, u64),
    Done(PlatformId),
    Stopped(PlatformId),
    Failed(PlatformId),
}

struct Tts {
    context: Global<JObject<'static>>,
    tts: Global<JObject<'static>>,
}

struct Synthesis {
    text: String,
    path: String,
    attempt: u32,
    deadline: Instant,
    answer: Audio,
}

#[derive(Default)]
struct Settings {
    engine: Option<String>,
    language: Option<String>,
    voice: Option<String>,
    rate: Option<f32>,
    pitch: Option<f32>,
    volume: Option<f32>,
    silence_ms: u32,
    ducking: bool,
}

struct Worker {
    vm: JavaVM,
    tts: Option<Arc<Tts>>,
    queue: Queue,
    settings: Settings,
    syntheses: HashMap<u64, Synthesis>,
    next_synthesis: u64,
    focus: Option<Global<JObject<'static>>>,
    events: mpsc::Sender<Delivery>,
}

static BRIDGE: OnceLock<Global<JClass<'static>>> = OnceLock::new();
static INBOX: OnceLock<mpsc::Sender<Message>> = OnceLock::new();
static STARTING: Mutex<()> = Mutex::new(());
static PENDING_INIT: Mutex<Option<(Global<JObject<'static>>, mpsc::SyncSender<jint>)>> =
    Mutex::new(None);

fn vm_and_context() -> Result<(JavaVM, *mut c_void), SpeechError> {
    static PROBING: Mutex<()> = Mutex::new(());
    let _probe = PROBING.lock().unwrap_or_else(PoisonError::into_inner);
    let previous = std::panic::take_hook();
    std::panic::set_hook(Box::new(|_| {}));
    let probe = catch_unwind(AssertUnwindSafe(ndk_context::android_context));
    std::panic::set_hook(previous);
    let context = probe.map_err(|_| SpeechError::new(ErrorKind::NotAvailable))?;
    let (vm, context) = (context.vm(), context.context());
    if vm.is_null() || context.is_null() {
        return Err(SpeechError::new(ErrorKind::NotAvailable));
    }
    // SAFETY: the runtime that published ndk-context owns the VM for the process's lifetime.
    Ok((unsafe { JavaVM::from_raw(vm.cast()) }, context))
}

fn backend_error() -> SpeechError {
    SpeechError::new(ErrorKind::Backend)
}

fn inbox() -> Result<&'static mpsc::Sender<Message>, SpeechError> {
    if let Some(inbox) = INBOX.get() {
        return Ok(inbox);
    }
    let _starting = STARTING.lock().unwrap_or_else(PoisonError::into_inner);
    if let Some(inbox) = INBOX.get() {
        return Ok(inbox);
    }
    let (vm, _) = vm_and_context()?;
    let (events, deliveries) = mpsc::channel::<Delivery>();
    thread::Builder::new()
        .name("nsh-tts-events".to_owned())
        .spawn(move || deliveries.into_iter().for_each(Delivery::send))
        .map_err(|_| backend_error())?;
    let (sender, receiver) = mpsc::channel();
    let worker = Worker {
        vm,
        tts: None,
        queue: Queue::new(),
        settings: Settings::default(),
        syntheses: HashMap::new(),
        next_synthesis: 1,
        focus: None,
        events,
    };
    thread::Builder::new()
        .name("nsh-tts".to_owned())
        .spawn(move || worker.run(&receiver))
        .map_err(|_| backend_error())?;
    Ok(INBOX.get_or_init(|| sender))
}

fn submit<T: Send + 'static>(
    job: impl FnOnce(&mut Worker, oneshot::Sender<Result<T, SpeechError>>) + Send + 'static,
) -> BackendFuture<'static, Result<T, SpeechError>> {
    let (answer, answered) = oneshot::channel();
    let sent = inbox().and_then(|inbox| {
        inbox
            .send(Message::Job(Box::new(move |worker| job(worker, answer))))
            .map_err(|_| backend_error())
    });
    Box::pin(async move {
        sent?;
        answered.await.unwrap_or_else(|_| Err(backend_error()))
    })
}

fn call<T: Send + 'static>(
    job: impl FnOnce(&mut Worker) -> Result<T, SpeechError> + Send + 'static,
) -> BackendFuture<'static, Result<T, SpeechError>> {
    submit(move |worker, answer| {
        let _ = answer.send(job(worker));
    })
}

impl Worker {
    fn run(mut self, inbox: &mpsc::Receiver<Message>) {
        let mut beat = Instant::now();
        loop {
            let busy = self.queue.is_speaking() || !self.syntheses.is_empty();
            let message = if busy {
                inbox.recv_timeout(beat.saturating_duration_since(Instant::now()))
            } else {
                let message = inbox.recv().map_err(|_| RecvTimeoutError::Disconnected);
                beat = Instant::now() + HEARTBEAT;
                message
            };
            match message {
                Ok(Message::Job(job)) => {
                    let _ = catch_unwind(AssertUnwindSafe(|| job(&mut self)));
                }
                Ok(Message::Callback(callback)) => self.hear(callback),
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => return,
            }
            if Instant::now() >= beat {
                self.beat();
                beat = Instant::now() + HEARTBEAT;
            }
        }
    }

    fn with_env<T>(
        &self,
        work: impl FnOnce(&mut Env<'_>) -> Result<T, SpeechError>,
    ) -> Result<T, SpeechError> {
        self.vm.attach_current_thread(|env| {
            let answer = work(env);
            if env.exception_check() {
                env.exception_clear();
            }
            answer
        })
    }

    fn ready(&mut self) -> Result<Arc<Tts>, SpeechError> {
        if let Some(tts) = &self.tts {
            return Ok(Arc::clone(tts));
        }
        let (_, context) = vm_and_context()?;
        let engine = self.settings.engine.clone();
        let (sender, initialized) = mpsc::sync_channel(1);
        let built = self.with_env(|env| construct(env, context, engine.as_deref(), sender));
        let status = built.and_then(|tts| match initialized.recv_timeout(INIT_TIMEOUT) {
            Ok(status) => Ok((tts, init_result(status))),
            Err(_) => Ok((tts, Err(backend_error()))),
        });
        PENDING_INIT
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
        let (tts, initialized) = status?;
        if let Err(error) = initialized {
            let _ = self.with_env(|env| shutdown(env, &tts));
            return Err(error);
        }
        let tts = Arc::new(tts);
        self.tts = Some(Arc::clone(&tts));
        self.restore(&tts);
        Ok(tts)
    }

    fn restore(&self, tts: &Tts) {
        let settings = &self.settings;
        let _ = self.with_env(|env| {
            let tts = tts.tts.as_obj();
            if let Some(language) = settings.language.as_deref() {
                let _ = apply_language(env, tts, language);
            }
            if let Some(voice) = settings.voice.as_deref() {
                let _ = apply_voice(env, tts, voice);
            }
            if let Some(rate) = settings.rate {
                let _ = apply_rate(env, tts, rate);
            }
            if let Some(pitch) = settings.pitch {
                let _ = apply_pitch(env, tts, pitch);
            }
            Ok(())
        });
    }

    fn disconnect(&mut self) {
        if let Some(tts) = self.tts.take() {
            let _ = self.with_env(|env| shutdown(env, &tts));
        }
        for (_, synthesis) in self.syntheses.drain() {
            let _ = std::fs::remove_file(&synthesis.path);
            let _ = synthesis.answer.send(Err(backend_error()));
        }
    }

    fn apply(&mut self, steps: Vec<Step>) -> Vec<(UtteranceId, SpeechError)> {
        let mut failures = Vec::new();
        let mut flushed = false;
        let mut steps = VecDeque::from(steps);
        while let Some(step) = steps.pop_front() {
            match step {
                Step::Emit(delivery) => {
                    if let UtteranceEventKind::Error(error) = &delivery.kind {
                        failures.push((delivery.id, error.clone()));
                    }
                    let _ = self.events.send(delivery);
                }
                Step::Play(play) => {
                    flushed |= play.replaces;
                    if let Err(error) = self.play(&play) {
                        self.disconnect();
                        let kind = UtteranceEventKind::Error(error);
                        steps.extend(self.queue.ended(play.ticket, kind));
                    }
                }
                Step::Halt => {
                    flushed = true;
                    if self.halt().is_err() {
                        self.disconnect();
                    }
                }
            }
        }
        if flushed {
            self.resubmit_syntheses();
        }
        self.update_focus();
        failures
    }

    fn play(&mut self, play: &Play) -> Result<(), SpeechError> {
        let tts = self.ready()?;
        let Settings {
            silence_ms, volume, ..
        } = self.settings;
        self.with_env(|env| {
            let tts = tts.tts.as_obj();
            let mut mode = queue_mode(play.replaces);
            if play.lead && silence_ms > 0 {
                silence(env, tts, silence_ms, mode)?;
                mode = queue_mode(false);
            }
            let id = PlatformId::Speech(play.ticket).to_string();
            speak(env, tts, &play.text, mode, volume, &id)
        })
    }

    fn halt(&mut self) -> Result<(), SpeechError> {
        let Some(tts) = self.tts.clone() else {
            return Ok(());
        };
        self.with_env(|env| {
            let code = env
                .call_method(tts.tts.as_obj(), jni_str!("stop"), jni_sig!("()I"), &[])?
                .i()?;
            call_result(code)
        })
    }

    fn engine_speaking(&self) -> bool {
        let Some(tts) = self.tts.clone() else {
            return false;
        };
        self.with_env(|env| {
            Ok(env
                .call_method(
                    tts.tts.as_obj(),
                    jni_str!("isSpeaking"),
                    jni_sig!("()Z"),
                    &[],
                )?
                .z()?)
        })
        .unwrap_or(false)
    }

    fn beat(&mut self) {
        if self.queue.is_audible() {
            let speaking = self.engine_speaking();
            let steps = self.queue.heartbeat(speaking);
            if !steps.is_empty() {
                self.disconnect();
                self.apply(steps);
            }
        }
        let now = Instant::now();
        let expired: Vec<u64> = self
            .syntheses
            .iter()
            .filter(|(_, synthesis)| synthesis.deadline <= now)
            .map(|(id, _)| *id)
            .collect();
        for id in expired {
            self.end_synthesis(id, Err(backend_error()));
        }
    }

    fn hear(&mut self, callback: Callback) {
        let steps = match callback {
            Callback::Start(PlatformId::Speech(ticket)) => self.queue.started(ticket),
            Callback::Range(PlatformId::Speech(ticket), start, end) => {
                self.queue.range(ticket, start, end)
            }
            Callback::Done(PlatformId::Speech(ticket)) => {
                self.queue.ended(ticket, UtteranceEventKind::Finish)
            }
            Callback::Stopped(PlatformId::Speech(ticket)) => {
                self.queue.ended(ticket, UtteranceEventKind::Cancel)
            }
            Callback::Failed(PlatformId::Speech(ticket)) => {
                let error = SpeechError::new(ErrorKind::SynthesisFailed);
                self.queue.ended(ticket, UtteranceEventKind::Error(error))
            }
            Callback::Done(PlatformId::Synthesis { id, attempt }) => {
                return self.finish_synthesis(id, attempt, Ok(()));
            }
            Callback::Stopped(PlatformId::Synthesis { id, attempt }) => {
                let error = SpeechError::new(ErrorKind::Cancelled);
                return self.finish_synthesis(id, attempt, Err(error));
            }
            Callback::Failed(PlatformId::Synthesis { id, attempt }) => {
                let error = SpeechError::new(ErrorKind::SynthesisFailed);
                return self.finish_synthesis(id, attempt, Err(error));
            }
            _ => return,
        };
        self.apply(steps);
    }

    fn start_synthesis(&mut self, text: String, answer: Audio) {
        let id = self.next_synthesis;
        self.next_synthesis += 1;
        let path = self
            .ready()
            .and_then(|tts| self.with_env(|env| cache_path(env, tts.context.as_obj(), id)));
        let path = match path {
            Ok(path) => path,
            Err(error) => {
                let _ = answer.send(Err(error));
                return;
            }
        };
        let synthesis = Synthesis {
            text,
            path,
            attempt: 0,
            deadline: Instant::now() + SYNTHESIS_TIMEOUT,
            answer,
        };
        self.syntheses.insert(id, synthesis);
        self.submit_synthesis(id);
    }

    fn submit_synthesis(&mut self, id: u64) {
        let volume = self.settings.volume;
        let submitted = self.ready().and_then(|tts| {
            let Some(synthesis) = self.syntheses.get(&id) else {
                return Ok(());
            };
            let platform_id = PlatformId::Synthesis {
                id,
                attempt: synthesis.attempt,
            }
            .to_string();
            self.with_env(|env| {
                synthesize_to_file(
                    env,
                    tts.tts.as_obj(),
                    &synthesis.text,
                    &synthesis.path,
                    volume,
                    &platform_id,
                )
            })
        });
        if let Err(error) = submitted {
            self.end_synthesis(id, Err(error));
        }
    }

    fn resubmit_syntheses(&mut self) {
        let mut ids: Vec<u64> = self.syntheses.keys().copied().collect();
        ids.sort_unstable();
        for id in ids {
            if let Some(synthesis) = self.syntheses.get_mut(&id) {
                synthesis.attempt += 1;
                self.submit_synthesis(id);
            }
        }
    }

    fn finish_synthesis(&mut self, id: u64, attempt: u32, result: Result<(), SpeechError>) {
        if self
            .syntheses
            .get(&id)
            .is_some_and(|synthesis| synthesis.attempt == attempt)
        {
            self.end_synthesis(id, result);
        }
    }

    fn end_synthesis(&mut self, id: u64, result: Result<(), SpeechError>) {
        let Some(synthesis) = self.syntheses.remove(&id) else {
            return;
        };
        let audio = result.and_then(|()| {
            std::fs::read(&synthesis.path).map_err(|_| SpeechError::new(ErrorKind::SynthesisFailed))
        });
        let _ = std::fs::remove_file(&synthesis.path);
        let _ = synthesis.answer.send(audio);
    }

    fn stop(&mut self) {
        let steps = self.queue.stop();
        let ids: Vec<u64> = self.syntheses.keys().copied().collect();
        for id in ids {
            self.end_synthesis(id, Err(SpeechError::new(ErrorKind::Cancelled)));
        }
        self.apply(steps);
    }

    fn update_focus(&mut self) {
        let wanted = self.settings.ducking && self.queue.is_audible();
        if wanted && self.focus.is_none() {
            let context = self.tts.clone();
            self.focus = context.and_then(|tts| {
                self.with_env(|env| request_focus(env, tts.context.as_obj()))
                    .ok()
                    .flatten()
            });
        } else if !wanted && let Some(request) = self.focus.take() {
            let context = self.tts.clone();
            if let Some(tts) = context {
                let _ =
                    self.with_env(|env| abandon_focus(env, tts.context.as_obj(), request.as_obj()));
            }
        }
    }

    fn set_engine(&mut self, name: &str) -> Result<(), SpeechError> {
        let tts = self.ready()?;
        let engines = self.with_env(|env| engines_of(env, tts.tts.as_obj()))?;
        let Some(engine) = engines.iter().find(|engine| engine.name == name) else {
            return Err(SpeechError::new(ErrorKind::EngineMissing));
        };
        let in_use = match &self.settings.engine {
            Some(current) => current == name,
            None => engine.default,
        };
        if in_use {
            return Ok(());
        }
        self.stop();
        self.disconnect();
        let previous = self.settings.engine.replace(name.to_owned());
        let voice = self.settings.voice.take();
        if let Err(error) = self.ready() {
            self.settings.engine = previous;
            self.settings.voice = voice;
            return Err(error);
        }
        Ok(())
    }

    fn with_tts<T>(
        &mut self,
        work: impl FnOnce(&mut Env<'_>, &JObject<'_>) -> Result<T, SpeechError>,
    ) -> Result<T, SpeechError> {
        let tts = self.ready()?;
        self.with_env(|env| work(env, tts.tts.as_obj()))
    }
}

fn bridge(
    env: &mut Env<'_>,
    context: &JObject<'_>,
) -> Result<&'static Global<JClass<'static>>, SpeechError> {
    if let Some(class) = BRIDGE.get() {
        return Ok(class);
    }
    let parent = env
        .call_method(
            context,
            jni_str!("getClassLoader"),
            jni_sig!("()Ljava/lang/ClassLoader;"),
            &[],
        )?
        .l()?;
    let dex: &'static mut [u8] = Box::leak(Box::from(BRIDGE_DEX));
    let buffer = unsafe { env.new_direct_byte_buffer(dex.as_mut_ptr(), dex.len())? };
    let loader = env.new_object(
        jni_str!("dalvik/system/InMemoryDexClassLoader"),
        jni_sig!("(Ljava/nio/ByteBuffer;Ljava/lang/ClassLoader;)V"),
        &[(&buffer).into(), (&parent).into()],
    )?;
    let name = env.new_string("dev.supernsh.tts.Bridge")?;
    let class = env
        .call_method(
            &loader,
            jni_str!("loadClass"),
            jni_sig!("(Ljava/lang/String;)Ljava/lang/Class;"),
            &[(&name).into()],
        )?
        .l()?;
    let class = env.cast_local::<JClass>(class)?;
    unsafe { env.register_native_methods(&class, BRIDGE_METHODS)? };
    let class = env.new_global_ref(&class)?;
    Ok(BRIDGE.get_or_init(move || class))
}

fn construct(
    env: &mut Env<'_>,
    context_raw: *mut c_void,
    engine: Option<&str>,
    initialized: mpsc::SyncSender<jint>,
) -> Result<Tts, SpeechError> {
    // SAFETY: ndk-context holds a global reference to the application context.
    let context = unsafe { JObject::from_raw(env, context_raw.cast()) };
    let app = env
        .call_method(
            &context,
            jni_str!("getApplicationContext"),
            jni_sig!("()Landroid/content/Context;"),
            &[],
        )?
        .l()?;
    let context = if app.is_null() {
        env.new_global_ref(&context)?
    } else {
        env.new_global_ref(&app)?
    };
    let class = bridge(env, context.as_obj())?;
    let listener = env.new_object(class, jni_sig!("()V"), &[])?;
    let pending = env.new_global_ref(&listener)?;
    *PENDING_INIT.lock().unwrap_or_else(PoisonError::into_inner) = Some((pending, initialized));
    let tts = match engine {
        None => env.new_object(
            jni_str!("android/speech/tts/TextToSpeech"),
            jni_sig!(
                "(Landroid/content/Context;Landroid/speech/tts/TextToSpeech$OnInitListener;)V"
            ),
            &[context.as_obj().into(), (&listener).into()],
        )?,
        Some(engine) => {
            let engine = env.new_string(engine)?;
            env.new_object(
                jni_str!("android/speech/tts/TextToSpeech"),
                jni_sig!(
                    "(Landroid/content/Context;Landroid/speech/tts/TextToSpeech$OnInitListener;Ljava/lang/String;)V"
                ),
                &[
                    context.as_obj().into(),
                    (&listener).into(),
                    (&engine).into(),
                ],
            )?
        }
    };
    let code = env
        .call_method(
            &tts,
            jni_str!("setOnUtteranceProgressListener"),
            jni_sig!("(Landroid/speech/tts/UtteranceProgressListener;)I"),
            &[(&listener).into()],
        )?
        .i()?;
    call_result(code)?;
    let tts = env.new_global_ref(&tts)?;
    Ok(Tts { context, tts })
}

fn shutdown(env: &mut Env<'_>, tts: &Tts) -> Result<(), SpeechError> {
    env.call_method(tts.tts.as_obj(), jni_str!("shutdown"), jni_sig!("()V"), &[])?;
    Ok(())
}

fn volume_bundle<'local>(
    env: &mut Env<'local>,
    volume: Option<f32>,
) -> Result<Option<JObject<'local>>, SpeechError> {
    let Some(volume) = volume else {
        return Ok(None);
    };
    let bundle = env.new_object(jni_str!("android/os/Bundle"), jni_sig!("()V"), &[])?;
    let key = env.new_string(KEY_PARAM_VOLUME)?;
    env.call_method(
        &bundle,
        jni_str!("putFloat"),
        jni_sig!("(Ljava/lang/String;F)V"),
        &[(&key).into(), volume.into()],
    )?;
    Ok(Some(bundle))
}

fn silence(env: &mut Env<'_>, tts: &JObject<'_>, ms: u32, mode: jint) -> Result<(), SpeechError> {
    let id = env.new_string(PlatformId::Silence.to_string())?;
    let code = env
        .call_method(
            tts,
            jni_str!("playSilentUtterance"),
            jni_sig!("(JILjava/lang/String;)I"),
            &[jlong::from(ms).into(), mode.into(), (&id).into()],
        )?
        .i()?;
    call_result(code)
}

fn speak(
    env: &mut Env<'_>,
    tts: &JObject<'_>,
    text: &str,
    mode: jint,
    volume: Option<f32>,
    id: &str,
) -> Result<(), SpeechError> {
    let text = env.new_string(text)?;
    let id = env.new_string(id)?;
    let bundle = volume_bundle(env, volume)?;
    let null = JObject::null();
    let bundle = match &bundle {
        Some(bundle) => bundle.into(),
        None => (&null).into(),
    };
    let code = env
        .call_method(
            tts,
            jni_str!("speak"),
            jni_sig!("(Ljava/lang/CharSequence;ILandroid/os/Bundle;Ljava/lang/String;)I"),
            &[(&text).into(), mode.into(), bundle, (&id).into()],
        )?
        .i()?;
    call_result(code)
}

fn cache_path(env: &mut Env<'_>, context: &JObject<'_>, id: u64) -> Result<String, SpeechError> {
    let dir = env
        .call_method(
            context,
            jni_str!("getCacheDir"),
            jni_sig!("()Ljava/io/File;"),
            &[],
        )?
        .l()?;
    let dir = env
        .call_method(
            &dir,
            jni_str!("getAbsolutePath"),
            jni_sig!("()Ljava/lang/String;"),
            &[],
        )?
        .l()?;
    let dir = env.cast_local::<JString>(dir)?.try_to_string(env)?;
    Ok(format!("{dir}/nsh-tts-synthesis-{id}.wav"))
}

fn synthesize_to_file(
    env: &mut Env<'_>,
    tts: &JObject<'_>,
    text: &str,
    path: &str,
    volume: Option<f32>,
    id: &str,
) -> Result<(), SpeechError> {
    let bundle = volume_bundle(env, volume)?;
    let text = env.new_string(text)?;
    let path = env.new_string(path)?;
    let file = env.new_object(
        jni_str!("java/io/File"),
        jni_sig!("(Ljava/lang/String;)V"),
        &[(&path).into()],
    )?;
    let id = env.new_string(id)?;
    let null = JObject::null();
    let bundle = match &bundle {
        Some(bundle) => bundle.into(),
        None => (&null).into(),
    };
    let code = env
        .call_method(
            tts,
            jni_str!("synthesizeToFile"),
            jni_sig!(
                "(Ljava/lang/CharSequence;Landroid/os/Bundle;Ljava/io/File;Ljava/lang/String;)I"
            ),
            &[(&text).into(), bundle, (&file).into(), (&id).into()],
        )?
        .i()?;
    call_result(code)
}

fn audio_manager<'local>(
    env: &mut Env<'local>,
    context: &JObject<'_>,
) -> Result<JObject<'local>, SpeechError> {
    let name = env.new_string(AUDIO_SERVICE)?;
    Ok(env
        .call_method(
            context,
            jni_str!("getSystemService"),
            jni_sig!("(Ljava/lang/String;)Ljava/lang/Object;"),
            &[(&name).into()],
        )?
        .l()?)
}

fn request_focus(
    env: &mut Env<'_>,
    context: &JObject<'_>,
) -> Result<Option<Global<JObject<'static>>>, SpeechError> {
    let manager = audio_manager(env, context)?;
    let builder = env.new_object(
        jni_str!("android/media/AudioFocusRequest$Builder"),
        jni_sig!("(I)V"),
        &[AUDIOFOCUS_GAIN_TRANSIENT_MAY_DUCK.into()],
    )?;
    let request = env
        .call_method(
            &builder,
            jni_str!("build"),
            jni_sig!("()Landroid/media/AudioFocusRequest;"),
            &[],
        )?
        .l()?;
    let granted = env
        .call_method(
            &manager,
            jni_str!("requestAudioFocus"),
            jni_sig!("(Landroid/media/AudioFocusRequest;)I"),
            &[(&request).into()],
        )?
        .i()?;
    if granted == 0 {
        return Ok(None);
    }
    Ok(Some(env.new_global_ref(&request)?))
}

fn abandon_focus(
    env: &mut Env<'_>,
    context: &JObject<'_>,
    request: &JObject<'_>,
) -> Result<(), SpeechError> {
    let manager = audio_manager(env, context)?;
    env.call_method(
        &manager,
        jni_str!("abandonAudioFocusRequest"),
        jni_sig!("(Landroid/media/AudioFocusRequest;)I"),
        &[request.into()],
    )?;
    Ok(())
}

fn voice_of(env: &mut Env<'_>, voice: &JObject<'_>) -> Result<Voice, SpeechError> {
    let name = env
        .call_method(
            voice,
            jni_str!("getName"),
            jni_sig!("()Ljava/lang/String;"),
            &[],
        )?
        .l()?;
    let name = env.cast_local::<JString>(name)?.try_to_string(env)?;
    let locale = env
        .call_method(
            voice,
            jni_str!("getLocale"),
            jni_sig!("()Ljava/util/Locale;"),
            &[],
        )?
        .l()?;
    let tag = env
        .call_method(
            &locale,
            jni_str!("toLanguageTag"),
            jni_sig!("()Ljava/lang/String;"),
            &[],
        )?
        .l()?;
    let tag = env.cast_local::<JString>(tag)?.try_to_string(env)?;
    let network_required = env
        .call_method(
            voice,
            jni_str!("isNetworkConnectionRequired"),
            jni_sig!("()Z"),
            &[],
        )?
        .z()?;
    let features = env
        .call_method(
            voice,
            jni_str!("getFeatures"),
            jni_sig!("()Ljava/util/Set;"),
            &[],
        )?
        .l()?;
    let installed = if features.is_null() {
        true
    } else {
        let marker = env.new_string(KEY_FEATURE_NOT_INSTALLED)?;
        !env.call_method(
            &features,
            jni_str!("contains"),
            jni_sig!("(Ljava/lang/Object;)Z"),
            &[(&marker).into()],
        )?
        .z()?
    };
    Ok(Voice {
        id: name.clone(),
        name,
        language: tag,
        network_required,
        installed,
    })
}

fn for_each_element(
    env: &mut Env<'_>,
    collection: &JObject<'_>,
    mut visit: impl FnMut(&mut Env<'_>, JObject<'_>) -> Result<(), SpeechError>,
) -> Result<(), SpeechError> {
    if collection.is_null() {
        return Ok(());
    }
    let iterator = env
        .call_method(
            collection,
            jni_str!("iterator"),
            jni_sig!("()Ljava/util/Iterator;"),
            &[],
        )?
        .l()?;
    while env
        .call_method(&iterator, jni_str!("hasNext"), jni_sig!("()Z"), &[])?
        .z()?
    {
        let element = env
            .call_method(
                &iterator,
                jni_str!("next"),
                jni_sig!("()Ljava/lang/Object;"),
                &[],
            )?
            .l()?;
        if !element.is_null() {
            visit(env, element)?;
        }
    }
    Ok(())
}

fn voices_of(env: &mut Env<'_>, tts: &JObject<'_>) -> Result<Vec<Voice>, SpeechError> {
    let set = env
        .call_method(
            tts,
            jni_str!("getVoices"),
            jni_sig!("()Ljava/util/Set;"),
            &[],
        )?
        .l()?;
    let mut voices = Vec::new();
    for_each_element(env, &set, |env, voice| {
        voices.push(voice_of(env, &voice)?);
        Ok(())
    })?;
    Ok(voices)
}

fn apply_language(env: &mut Env<'_>, tts: &JObject<'_>, tag: &str) -> Result<(), SpeechError> {
    let tag = env.new_string(tag)?;
    let locale = env
        .call_static_method(
            jni_str!("java/util/Locale"),
            jni_str!("forLanguageTag"),
            jni_sig!("(Ljava/lang/String;)Ljava/util/Locale;"),
            &[(&tag).into()],
        )?
        .l()?;
    if locale.is_null() {
        return Err(SpeechError::new(ErrorKind::LanguageNotSupported));
    }
    let rv = env
        .call_method(
            tts,
            jni_str!("setLanguage"),
            jni_sig!("(Ljava/util/Locale;)I"),
            &[(&locale).into()],
        )?
        .i()?;
    language_result(rv)
}

fn apply_voice(env: &mut Env<'_>, tts: &JObject<'_>, id: &str) -> Result<(), SpeechError> {
    let set = env
        .call_method(
            tts,
            jni_str!("getVoices"),
            jni_sig!("()Ljava/util/Set;"),
            &[],
        )?
        .l()?;
    let mut answer: Option<Result<(), SpeechError>> = None;
    for_each_element(env, &set, |env, voice| {
        if answer.is_some() {
            return Ok(());
        }
        let name = env
            .call_method(
                &voice,
                jni_str!("getName"),
                jni_sig!("()Ljava/lang/String;"),
                &[],
            )?
            .l()?;
        let name = env.cast_local::<JString>(name)?.try_to_string(env)?;
        if name == id {
            let rv = env
                .call_method(
                    tts,
                    jni_str!("setVoice"),
                    jni_sig!("(Landroid/speech/tts/Voice;)I"),
                    &[(&voice).into()],
                )?
                .i()?;
            answer = Some(language_result(rv));
        }
        Ok(())
    })?;
    answer.unwrap_or_else(|| Err(SpeechError::new(ErrorKind::VoiceNotFound)))
}

fn apply_rate(env: &mut Env<'_>, tts: &JObject<'_>, rate: f32) -> Result<(), SpeechError> {
    let code = env
        .call_method(
            tts,
            jni_str!("setSpeechRate"),
            jni_sig!("(F)I"),
            &[rate_multiplier(rate).into()],
        )?
        .i()?;
    call_result(code)
}

fn apply_pitch(env: &mut Env<'_>, tts: &JObject<'_>, pitch: f32) -> Result<(), SpeechError> {
    let rv = env
        .call_method(tts, jni_str!("setPitch"), jni_sig!("(F)I"), &[pitch.into()])?
        .i()?;
    call_result(rv)
}

fn restore_default_voice(env: &mut Env<'_>, tts: &JObject<'_>) -> Result<(), SpeechError> {
    let voice = env
        .call_method(
            tts,
            jni_str!("getDefaultVoice"),
            jni_sig!("()Landroid/speech/tts/Voice;"),
            &[],
        )?
        .l()?;
    if voice.is_null() {
        return Ok(());
    }
    let code = env
        .call_method(
            tts,
            jni_str!("setVoice"),
            jni_sig!("(Landroid/speech/tts/Voice;)I"),
            &[(&voice).into()],
        )?
        .i()?;
    call_result(code)
}

fn engines_of(env: &mut Env<'_>, tts: &JObject<'_>) -> Result<Vec<Engine>, SpeechError> {
    let default = env
        .call_method(
            tts,
            jni_str!("getDefaultEngine"),
            jni_sig!("()Ljava/lang/String;"),
            &[],
        )?
        .l()?;
    let default = if default.is_null() {
        None
    } else {
        Some(env.cast_local::<JString>(default)?.try_to_string(env)?)
    };
    let list = env
        .call_method(
            tts,
            jni_str!("getEngines"),
            jni_sig!("()Ljava/util/List;"),
            &[],
        )?
        .l()?;
    let mut engines = Vec::new();
    for_each_element(env, &list, |env, info| {
        let name = env
            .get_field(&info, jni_str!("name"), jni_sig!("Ljava/lang/String;"))?
            .l()?;
        let name = if name.is_null() {
            return Ok(());
        } else {
            env.cast_local::<JString>(name)?.try_to_string(env)?
        };
        let label = env
            .get_field(&info, jni_str!("label"), jni_sig!("Ljava/lang/String;"))?
            .l()?;
        let label = if label.is_null() {
            String::new()
        } else {
            env.cast_local::<JString>(label)?.try_to_string(env)?
        };
        engines.push(Engine {
            default: default.as_deref() == Some(name.as_str()),
            label,
            name,
        });
        Ok(())
    })?;
    Ok(engines)
}

fn post(callback: Callback) {
    if let Some(inbox) = INBOX.get() {
        let _ = inbox.send(Message::Callback(callback));
    }
}

fn utterance(env: &mut Env, id: &JString) -> jni::errors::Result<Option<PlatformId>> {
    Ok(parse_id(&id.try_to_string(env)?))
}

fn on_init(env: &mut Env, this: JObject, status: jint) -> jni::errors::Result<()> {
    let pending = PENDING_INIT.lock().unwrap_or_else(PoisonError::into_inner);
    if let Some((listener, initialized)) = pending.as_ref()
        && env.is_same_object(&this, listener.as_obj())?
    {
        let _ = initialized.try_send(status);
    }
    Ok(())
}

fn on_start(env: &mut Env, _this: JObject, utterance_id: JString) -> jni::errors::Result<()> {
    if let Some(id) = utterance(env, &utterance_id)? {
        post(Callback::Start(id));
    }
    Ok(())
}

fn on_range_start(
    env: &mut Env,
    _this: JObject,
    utterance_id: JString,
    start: jint,
    end: jint,
    _frame: jint,
) -> jni::errors::Result<()> {
    if let Some(id) = utterance(env, &utterance_id)? {
        let start = u64::try_from(start).unwrap_or(0);
        let end = u64::try_from(end).unwrap_or(0);
        post(Callback::Range(id, start, end));
    }
    Ok(())
}

fn on_stop(
    env: &mut Env,
    _this: JObject,
    utterance_id: JString,
    _interrupted: jboolean,
) -> jni::errors::Result<()> {
    if let Some(id) = utterance(env, &utterance_id)? {
        post(Callback::Stopped(id));
    }
    Ok(())
}

fn on_done(env: &mut Env, _this: JObject, utterance_id: JString) -> jni::errors::Result<()> {
    if let Some(id) = utterance(env, &utterance_id)? {
        post(Callback::Done(id));
    }
    Ok(())
}

fn on_error(env: &mut Env, _this: JObject, utterance_id: JString) -> jni::errors::Result<()> {
    if let Some(id) = utterance(env, &utterance_id)? {
        post(Callback::Failed(id));
    }
    Ok(())
}

#[allow(deprecated)]
const BRIDGE_METHODS: &[NativeMethod] = &[
    native_method! { fn on_init(status: jint), },
    native_method! { fn on_start(utterance_id: JString), },
    native_method! { fn on_range_start(utterance_id: JString, start: jint, end: jint, frame: jint), },
    native_method! { fn on_stop(utterance_id: JString, interrupted: jboolean), },
    native_method! { fn on_done(utterance_id: JString), },
    native_method! { fn on_error(utterance_id: JString), },
];

pub(crate) struct NativeBackend;

impl Backend for NativeBackend {
    fn init(&self) -> BackendFuture<'_, Result<(), SpeechError>> {
        call(|worker| worker.ready().map(|_| ()))
    }

    fn is_available(&self) -> BackendFuture<'_, Result<bool, SpeechError>> {
        let answer = call(|worker| Ok(worker.ready().is_ok()));
        Box::pin(async move { Ok(answer.await.unwrap_or(false)) })
    }

    fn speak(
        &self,
        text: &str,
        interrupt: bool,
        on_event: EventSink,
    ) -> BackendFuture<'_, Result<Option<u64>, SpeechError>> {
        static NEXT_UTTERANCE: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
        let id = NEXT_UTTERANCE.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let text = text.to_owned();
        call(move |worker| {
            worker.ready()?;
            let steps = worker.queue.speak(id, text, on_event, interrupt);
            let failed = worker.apply(steps);
            match failed.into_iter().find(|(failed, _)| *failed == id) {
                Some((_, error)) => Err(error),
                None => Ok(Some(id)),
            }
        })
    }

    fn stop(&self) -> BackendFuture<'_, Result<(), SpeechError>> {
        call(|worker| {
            worker.stop();
            Ok(())
        })
    }

    fn pause(&self) -> BackendFuture<'_, Result<(), SpeechError>> {
        call(|worker| {
            let steps = worker.queue.pause()?;
            worker.apply(steps);
            Ok(())
        })
    }

    fn resume(&self) -> BackendFuture<'_, Result<(), SpeechError>> {
        call(|worker| {
            let steps = worker.queue.resume()?;
            worker.apply(steps);
            Ok(())
        })
    }

    fn is_speaking(&self) -> BackendFuture<'_, Result<bool, SpeechError>> {
        call(|worker| Ok(worker.queue.is_speaking()))
    }

    fn synthesize(&self, text: &str) -> BackendFuture<'_, Result<Vec<u8>, SpeechError>> {
        let text = text.to_owned();
        submit(move |worker, answer| worker.start_synthesis(text, answer))
    }

    fn voices(&self) -> BackendFuture<'_, Result<Vec<Voice>, SpeechError>> {
        call(|worker| worker.with_tts(voices_of))
    }

    fn engines(&self) -> BackendFuture<'_, Result<Vec<Engine>, SpeechError>> {
        call(|worker| worker.with_tts(engines_of))
    }

    fn languages(&self) -> BackendFuture<'_, Result<Vec<String>, SpeechError>> {
        call(|worker| {
            let mut languages = Vec::new();
            for voice in worker.with_tts(voices_of)? {
                if !languages.contains(&voice.language) {
                    languages.push(voice.language);
                }
            }
            Ok(languages)
        })
    }

    fn max_speech_input_length(&self) -> BackendFuture<'_, Result<Option<usize>, SpeechError>> {
        call(|worker| {
            worker.with_env(|env| {
                let length = env
                    .call_static_method(
                        jni_str!("android/speech/tts/TextToSpeech"),
                        jni_str!("getMaxSpeechInputLength"),
                        jni_sig!("()I"),
                        &[],
                    )?
                    .i()?;
                Ok(usize::try_from(length).ok())
            })
        })
    }

    fn set_language(&self, tag: &str) -> BackendFuture<'_, Result<(), SpeechError>> {
        let tag = tag.to_owned();
        call(move |worker| {
            worker.with_tts(|env, tts| apply_language(env, tts, &tag))?;
            worker.settings.language = Some(tag);
            worker.settings.voice = None;
            Ok(())
        })
    }

    fn set_voice(&self, id: &str) -> BackendFuture<'_, Result<(), SpeechError>> {
        let id = id.to_owned();
        call(move |worker| {
            worker.with_tts(|env, tts| apply_voice(env, tts, &id))?;
            worker.settings.voice = Some(id);
            Ok(())
        })
    }

    fn clear_voice(&self) -> BackendFuture<'_, Result<(), SpeechError>> {
        call(|worker| {
            let language = worker.settings.language.clone();
            worker.with_tts(|env, tts| match language.as_deref() {
                Some(language) => apply_language(env, tts, language),
                None => restore_default_voice(env, tts),
            })?;
            worker.settings.voice = None;
            Ok(())
        })
    }

    fn set_rate(&self, rate: f32) -> BackendFuture<'_, Result<(), SpeechError>> {
        call(move |worker| {
            worker.with_tts(|env, tts| apply_rate(env, tts, rate))?;
            worker.settings.rate = Some(rate);
            Ok(())
        })
    }

    fn set_pitch(&self, pitch: f32) -> BackendFuture<'_, Result<(), SpeechError>> {
        call(move |worker| {
            worker.with_tts(|env, tts| apply_pitch(env, tts, pitch))?;
            worker.settings.pitch = Some(pitch);
            Ok(())
        })
    }

    fn set_volume(&self, volume: f32) -> BackendFuture<'_, Result<(), SpeechError>> {
        call(move |worker| {
            worker.settings.volume = Some(volume);
            Ok(())
        })
    }

    fn set_silence(&self, ms: u32) -> BackendFuture<'_, Result<(), SpeechError>> {
        call(move |worker| {
            worker.settings.silence_ms = ms;
            Ok(())
        })
    }

    fn set_engine(&self, name: &str) -> BackendFuture<'_, Result<(), SpeechError>> {
        let name = name.to_owned();
        call(move |worker| worker.set_engine(&name))
    }

    fn set_ducking(&self, on: bool) -> BackendFuture<'_, Result<(), SpeechError>> {
        call(move |worker| {
            worker.settings.ducking = on;
            worker.update_focus();
            Ok(())
        })
    }

    fn set_ignore_silent_switch(&self, _on: bool) -> BackendFuture<'_, Result<(), SpeechError>> {
        call(|_| Ok(()))
    }
}
