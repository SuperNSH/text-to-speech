import type { Engine, UtteranceEvent, UtteranceId, Voice } from "./options";

export interface SpeechBackend {
  readonly device?: object;
  init(): Promise<void>;
  isAvailable(): Promise<boolean>;
  speak(text: string, interrupt: boolean, onEvent: (event: UtteranceEvent) => void): Promise<UtteranceId | null>;
  stop(): Promise<void>;
  pause(): Promise<void>;
  resume(): Promise<void>;
  isSpeaking(): Promise<boolean>;
  synthesize(text: string): Promise<Uint8Array>;
  voices(): Promise<Voice[]>;
  engines(): Promise<Engine[]>;
  languages(): Promise<string[]>;
  maxSpeechInputLength(): Promise<number | null>;
  setLanguage(language: string): Promise<void>;
  setVoice(voiceId: string): Promise<void>;
  setRate(rate: number): Promise<void>;
  setPitch(pitch: number): Promise<void>;
  setVolume(volume: number): Promise<void>;
  setSilence(ms: number): Promise<void>;
  clearVoice?(): Promise<void>;
  setEngine?(name: string): Promise<void>;
  setDucking?(on: boolean): Promise<void>;
  setIgnoreSilentSwitch?(on: boolean): Promise<void>;
}
