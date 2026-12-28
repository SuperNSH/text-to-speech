import { mount, signal, Text, View } from "nsh";
import { memoryBackend, Speech, SpeechError } from "nsh-text-to-speech";

const usingDevice = signal(true);
const status = signal("idle");

function makeSpeech(): Speech {
  if (usingDevice()) {
    try {
      return new Speech();
    } catch {
      usingDevice.set(false);
    }
  }
  return new Speech({ backend: memoryBackend() });
}

let speech = makeSpeech();

function codeOf(error: unknown): string {
  return error instanceof SpeechError ? error.code : "unknown error";
}

function App() {
  const speak = () => {
    speech.speak("Hello from Native Shell").then(
      (id) => status.set(`speaking ${id}`),
      (error: unknown) => status.set(codeOf(error)),
    );
  };
  const toggle = () => {
    speech.stop().catch(() => {});
    usingDevice.update((device) => !device);
    speech = makeSpeech();
    status.set("idle");
  };
  return (
    <View class="flex-1 gap-3 p-4">
      <Text testID="title" class="text-foreground">nsh-text-to-speech</Text>
      <Text testID="status" class="text-foreground">{status()}</Text>
      <Text testID="backend" role="button" onPress={toggle} class="rounded-(--radius) bg-muted px-3 py-2">
        {usingDevice() ? "Device" : "Memory"}
      </Text>
      <Text testID="speak" role="button" onPress={speak} class="rounded-(--radius) bg-muted px-3 py-2">
        Speak
      </Text>
    </View>
  );
}

mount(App);
