import { Speech } from "nsh-text-to-speech";

const speech = new Speech();

export async function greet(): Promise<void> {
  await speech.setLanguage("en-US");
  await speech.speak("Hello from Native Shell");
}
