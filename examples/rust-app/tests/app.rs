use std::sync::OnceLock;
use std::time::SystemTime;

use nsh_core::prelude::*;
use nsh_engine::{Clock, EngineConfig, Root};
use nsh_testing::Headless;
use nsh_text_to_speech::{FakeBackend, Speech};

static FAKE: OnceLock<FakeBackend> = OnceLock::new();

fn fake() -> FakeBackend {
    FAKE.get_or_init(FakeBackend::new).clone()
}

#[component]
pub fn TestApp() -> impl IntoElement {
    rust_app::screen(Speech::with_backend(Box::new(fake())))
}

#[test]
fn speaking_reaches_the_backend_and_stop_clears_it() -> Result<(), String> {
    let backend = fake();
    let config = EngineConfig {
        clock: Clock::manual(SystemTime::UNIX_EPOCH),
        ..EngineConfig::new(Root::of::<TestApp>())
    };
    let mut app = Headless::start(config).map_err(|e| format!("the engine did not start: {e}"))?;
    app.wait_for("idle")?;

    app.press("id:speak").map_err(|e| e.to_string())?;
    app.wait_for("speaking 1")?;
    assert_eq!(backend.speaks(), 1);
    assert_eq!(
        backend.last_text().as_deref(),
        Some("Hello from Native Shell")
    );
    assert_eq!(backend.pending_id(), Some(1));

    app.press("id:stop").map_err(|e| e.to_string())?;
    app.wait_for("stopped")?;
    assert_eq!(backend.stops(), 1);
    assert_eq!(backend.pending_id(), None);
    Ok(())
}
