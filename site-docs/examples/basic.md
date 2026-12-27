---
title: Speak and Stop
summary: A screen with speak and stop buttons and a status line.
---

Completion waiting is on, so the status follows the utterance to its end. Pressing Stop ends the call with `ERR_TTS_CANCELLED`.

```tsx
import { mount, signal, Text, View } from "nsh";
import { Speech, SpeechError } from "nsh-text-to-speech";

const speech = new Speech();
const status = signal("idle");

speech.awaitSpeakCompletion(true);

function codeOf(error: unknown): string {
  return error instanceof SpeechError ? error.code : "unknown error";
}

function say() {
  status.set("speaking");
  speech.speak("Hello from Native Shell").then(
    () => status.set("done"),
    (error: unknown) => status.set(codeOf(error)),
  );
}

function stop() {
  speech.stop().catch((error: unknown) => status.set(codeOf(error)));
}

function App() {
  return (
    <View class="flex-1 gap-3 p-4">
      <Text>{status()}</Text>
      <Text role="button" onPress={say}>Speak</Text>
      <Text role="button" onPress={stop}>Stop</Text>
    </View>
  );
}

mount(App);
```

```rust
use nsh_core::prelude::*;
use nsh_text_to_speech::Speech;

pub fn speech_screen(speech: Speech) -> impl IntoElement {
    let owner = Owner::current();
    let status = signal("idle".to_owned());
    let speaking = stored(None::<Spawned<()>>);
    let stopping = stored(None::<Spawned<()>>);
    speech.await_speak_completion(true);

    let say = {
        let speech = speech.clone();
        move || {
            let speech = speech.clone();
            status.set("speaking".to_owned());
            let task = owner.run(|| {
                spawn(async move {
                    match speech.speak("Hello from Native Shell", true).await {
                        Ok(_) => status.set("done".to_owned()),
                        Err(error) => status.set(error.code().to_owned()),
                    }
                })
            });
            drop(speaking.replace(Some(task)));
        }
    };

    let stop = move || {
        let speech = speech.clone();
        let task = owner.run(|| {
            spawn(async move {
                if let Err(error) = speech.stop().await {
                    status.set(error.code().to_owned());
                }
            })
        });
        drop(stopping.replace(Some(task)));
    };

    view()
        .flex_1()
        .gap_4()
        .p_6()
        .child(text(move || status.get()))
        .child(
            view()
                .role(AccessibilityRole::Button)
                .label("Speak")
                .on_press(say)
                .child(text("Speak")),
        )
        .child(
            view()
                .role(AccessibilityRole::Button)
                .label("Stop")
                .on_press(stop)
                .child(text("Stop")),
        )
}
```

Build the `Speech` with `Speech::new()?` and pass it in. The repo's [demo app](https://github.com/SuperNSH/text-to-speech/blob/master/examples/demo/App.tsx) can switch between the memory engine and the device's own.
