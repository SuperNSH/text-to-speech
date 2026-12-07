use nsh_base::theme;
use nsh_core::element::desktop::window;
use nsh_core::prelude::*;
use nsh_text_to_speech::{FakeBackend, Speech};

#[native_module("rust-app/native")]
fn native(registry: &mut Registry) {
    registry.register::<App>();
}

#[component]
pub fn App() -> impl IntoElement {
    window()
        .id("main")
        .content(|| screen(Speech::with_backend(Box::new(FakeBackend::new()))))
}

pub fn screen(speech: Speech) -> impl IntoElement {
    let owner = Owner::current();
    let status = signal("idle".to_owned());
    let inflight = stored(None::<Spawned<()>>);

    let on_speak = {
        let speech = speech.clone();
        move || {
            let speech = speech.clone();
            status.set("speaking".to_owned());
            let task = owner.run(|| {
                spawn(async move {
                    match speech.speak("Hello from Native Shell", true).await {
                        Ok(id) => status.set(format!("speaking {id}")),
                        Err(error) => status.set(error.code().to_owned()),
                    }
                })
            });
            drop(inflight.replace(Some(task)));
        }
    };

    let on_stop = {
        let speech = speech.clone();
        move || {
            let speech = speech.clone();
            status.set("stopping".to_owned());
            let task = owner.run(|| {
                spawn(async move {
                    match speech.stop().await {
                        Ok(()) => status.set("stopped".to_owned()),
                        Err(error) => status.set(error.code().to_owned()),
                    }
                })
            });
            drop(inflight.replace(Some(task)));
        }
    };

    view()
        .flex_1()
        .items_center()
        .justify_center()
        .gap_6()
        .bg(move || theme().background)
        .text_color(move || theme().foreground)
        .child(text("nsh-text-to-speech"))
        .child(text(move || status.get()))
        .child(
            view()
                .test_id("speak")
                .role(AccessibilityRole::Button)
                .label("Speak")
                .on_press(on_speak)
                .child(text("Speak")),
        )
        .child(
            view()
                .test_id("stop")
                .role(AccessibilityRole::Button)
                .label("Stop")
                .on_press(on_stop)
                .child(text("Stop")),
        )
}
