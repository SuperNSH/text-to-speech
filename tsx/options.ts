import type { SpeechError } from "./errors";

export type UtteranceId = number;

export interface Voice {
  id: string;
  name: string;
  language: string;
  networkRequired: boolean;
  installed: boolean;
}

export interface Engine {
  name: string;
  label: string;
  default: boolean;
}

export type UtteranceKind =
  | { type: "start" }
  | { type: "progress"; location: number; length: number }
  | { type: "finish" }
  | { type: "cancel" }
  | { type: "error"; error: SpeechError };

export interface UtteranceEvent {
  utteranceId: UtteranceId;
  kind: UtteranceKind;
}

export type UtteranceEventName = "tts-start" | "tts-progress" | "tts-finish" | "tts-cancel" | "tts-error";
