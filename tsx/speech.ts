import type { SpeechBackend } from "./backend";
import { asSpeechError, speechError } from "./errors";
import type { Engine, UtteranceEvent, UtteranceEventName, UtteranceId, UtteranceKind, Voice } from "./options";
import { rustBackend } from "./rust";

export interface SpeechOptions {
  backend?: SpeechBackend;
  startLimitMs?: number;
  synthesisLimitMs?: number;
}

const START_LIMIT_MS = 15_000;
const SYNTHESIS_LIMIT_MS = 150_000;

interface Activity {
  heard: number;
  speaking: number;
}

const activities = new WeakMap<object, Activity>();

function activityOf(device: object): Activity {
  let activity = activities.get(device);
  if (activity === undefined) {
    activity = { heard: 0, speaking: 0 };
    activities.set(device, activity);
  }
  return activity;
}

function eventName(type: UtteranceKind["type"]): UtteranceEventName {
  if (type === "start") return "tts-start";
  if (type === "progress") return "tts-progress";
  if (type === "finish") return "tts-finish";
  if (type === "cancel") return "tts-cancel";
  return "tts-error";
}

export class Speech {
  private readonly backend: SpeechBackend;
  private readonly listeners = new Map<UtteranceEventName, Set<(event: UtteranceEvent) => void>>();
  private awaitCompletion = false;
  private paused = false;
  private synthesizing = false;
  private localIds = 0;
  private silenceMs = 0;
  private readonly startLimitMs: number;
  private readonly synthesisLimitMs: number;
  private readonly activity: Activity;

  constructor(options: SpeechOptions = {}) {
    this.backend = options.backend ?? rustBackend();
    this.startLimitMs = options.startLimitMs ?? START_LIMIT_MS;
    this.synthesisLimitMs = options.synthesisLimitMs ?? SYNTHESIS_LIMIT_MS;
    this.activity = activityOf(this.backend.device ?? this.backend);
  }

  addEventListener(name: UtteranceEventName, listener: (event: UtteranceEvent) => void): void {
    let named = this.listeners.get(name);
    if (named === undefined) {
      named = new Set();
      this.listeners.set(name, named);
    }
    named.add(listener);
  }

  removeEventListener(name: UtteranceEventName, listener: (event: UtteranceEvent) => void): void {
    this.listeners.get(name)?.delete(listener);
  }

  private emit(event: UtteranceEvent): void {
    const named = this.listeners.get(eventName(event.kind.type));
    if (named === undefined) return;
    for (const listener of [...named]) listener(event);
  }

  init(): Promise<void> {
    return this.settle(() => this.backend.init());
  }

  async isAvailable(): Promise<boolean> {
    try {
      return await this.settle(() => this.backend.isAvailable());
    } catch {
      return false;
    }
  }

  async speak(text: string, interrupt = true): Promise<UtteranceId> {
    if (text.trim() === "") throw speechError("ERR_TTS_INVALID_ARGUMENT");
    const limit = await this.settle(() => this.backend.maxSpeechInputLength());
    if (limit !== null && text.length > limit) throw speechError("ERR_TTS_INVALID_ARGUMENT");

    return new Promise<UtteranceId>((resolve, reject) => {
      let settled = false;
      let givenUp = false;
      let speaking = false;
      let timer: ReturnType<typeof setTimeout> | undefined;
      const settle = (): boolean => {
        if (settled) return false;
        settled = true;
        if (timer !== undefined) clearTimeout(timer);
        return true;
      };
      const done = (id: UtteranceId) => {
        if (settle()) resolve(id);
      };
      const cancelled = () => {
        if (settle()) reject(speechError("ERR_TTS_CANCELLED"));
      };
      const failed = (error: unknown) => {
        if (settle()) reject(asSpeechError(error));
      };
      const mark = (on: boolean) => {
        if (speaking === on) return;
        speaking = on;
        this.activity.speaking += on ? 1 : -1;
      };
      const sink = (event: UtteranceEvent) => {
        if (givenUp) return;
        this.activity.heard += 1;
        if (event.kind.type === "start") mark(true);
        else if (event.kind.type !== "progress") mark(false);
        this.emit(event);
        if (event.kind.type === "finish") {
          this.paused = false;
          done(event.utteranceId);
        } else if (event.kind.type === "cancel") {
          this.paused = false;
          cancelled();
        } else if (event.kind.type === "error") {
          this.paused = false;
          failed(event.kind.error);
        }
      };
      const watch = (id: UtteranceId) => {
        const heard = this.activity.heard;
        timer = setTimeout(() => {
          if (settled) return;
          if (this.paused || this.activity.speaking > 0 || this.activity.heard !== heard) {
            watch(id);
            return;
          }
          sink({ utteranceId: id, kind: { type: "error", error: speechError("ERR_TTS_BACKEND") } });
          givenUp = true;
          this.backend.stop().catch(() => {});
        }, this.startLimitMs + this.silenceMs);
      };
      let started: Promise<UtteranceId | null>;
      try {
        started = this.backend.speak(text, interrupt, sink);
      } catch (error) {
        started = Promise.reject(error);
      }
      started.then(
        (id) => {
          if (!this.awaitCompletion) done(id ?? this.nextLocalId());
          else if (!settled) watch(id ?? this.nextLocalId());
        },
        (error: unknown) => failed(error),
      );
    });
  }

  awaitSpeakCompletion(wait: boolean): void {
    this.awaitCompletion = wait;
  }

  async stop(): Promise<void> {
    this.paused = false;
    await this.settle(() => this.backend.stop());
  }

  async pause(): Promise<void> {
    if (!(await this.settle(() => this.backend.isSpeaking()))) throw speechError("ERR_TTS_NOT_SPEAKING");
    await this.settle(() => this.backend.pause());
    this.paused = true;
  }

  async resume(): Promise<void> {
    if (!this.paused) throw speechError("ERR_TTS_NOT_SPEAKING");
    await this.settle(() => this.backend.resume());
    this.paused = false;
  }

  isSpeaking(): Promise<boolean> {
    return this.settle(() => this.backend.isSpeaking());
  }

  async synthesize(text: string): Promise<Uint8Array> {
    if (text.trim() === "") throw speechError("ERR_TTS_INVALID_ARGUMENT");
    if (this.synthesizing) throw speechError("ERR_TTS_BUSY");
    this.synthesizing = true;
    try {
      return await this.within(this.synthesisLimitMs, this.settle(() => this.backend.synthesize(text)));
    } finally {
      this.synthesizing = false;
    }
  }

  async setLanguage(language: string): Promise<void> {
    if (language.trim() === "") throw speechError("ERR_TTS_INVALID_ARGUMENT");
    await this.settle(() => this.backend.setLanguage(language));
  }

  async setVoice(voiceId: string): Promise<void> {
    const voices = await this.settle(() => this.backend.voices());
    const voice = voices.find((candidate) => candidate.id === voiceId);
    if (voice === undefined || !voice.installed) throw speechError("ERR_TTS_VOICE_NOT_FOUND");
    await this.settle(() => this.backend.setVoice(voiceId));
  }

  async clearVoice(): Promise<void> {
    if (this.backend.clearVoice === undefined) throw speechError("ERR_TTS_NOT_AVAILABLE");
    await this.settle(async () => this.backend.clearVoice?.());
  }

  async setEngine(name: string): Promise<void> {
    if (name.trim() === "") throw speechError("ERR_TTS_INVALID_ARGUMENT");
    const engines = await this.settle(() => this.backend.engines());
    if (!engines.some((engine) => engine.name === name)) throw speechError("ERR_TTS_ENGINE_MISSING");
    await this.settle(async () => this.backend.setEngine?.(name));
  }

  async setDucking(on: boolean): Promise<void> {
    if (this.backend.setDucking === undefined && on) throw speechError("ERR_TTS_NOT_AVAILABLE");
    await this.settle(async () => this.backend.setDucking?.(on));
  }

  async setIgnoreSilentSwitch(on: boolean): Promise<void> {
    await this.settle(async () => this.backend.setIgnoreSilentSwitch?.(on));
  }

  async setSpeechRate(rate: number): Promise<void> {
    if (!(rate >= 0.0 && rate <= 1.0)) throw speechError("ERR_TTS_INVALID_ARGUMENT");
    await this.settle(() => this.backend.setRate(rate));
  }

  async setPitch(pitch: number): Promise<void> {
    if (!(pitch >= 0.5 && pitch <= 2.0)) throw speechError("ERR_TTS_INVALID_ARGUMENT");
    await this.settle(() => this.backend.setPitch(pitch));
  }

  async setVolume(volume: number): Promise<void> {
    if (!(volume >= 0.0 && volume <= 1.0)) throw speechError("ERR_TTS_INVALID_ARGUMENT");
    await this.settle(() => this.backend.setVolume(volume));
  }

  async setSilence(ms: number): Promise<void> {
    await this.settle(() => this.backend.setSilence(ms));
    this.silenceMs = ms;
  }

  voices(): Promise<Voice[]> {
    return this.quietList(() => this.backend.voices());
  }

  engines(): Promise<Engine[]> {
    return this.quietList(() => this.backend.engines());
  }

  languages(): Promise<string[]> {
    return this.quietList(() => this.backend.languages());
  }

  async isLanguageAvailable(language: string): Promise<boolean> {
    const languages = await this.languages();
    const wanted = language.toLowerCase();
    return languages.some((listed) => listed.toLowerCase() === wanted);
  }

  maxSpeechInputLength(): Promise<number | null> {
    return this.settle(() => this.backend.maxSpeechInputLength());
  }

  private async settle<T>(call: () => Promise<T>): Promise<T> {
    try {
      return await call();
    } catch (error) {
      throw asSpeechError(error);
    }
  }

  private within<T>(limitMs: number, call: Promise<T>): Promise<T> {
    return new Promise<T>((resolve, reject) => {
      const timer = setTimeout(() => reject(speechError("ERR_TTS_BACKEND")), limitMs);
      call.then(
        (value) => {
          clearTimeout(timer);
          resolve(value);
        },
        (error: unknown) => {
          clearTimeout(timer);
          reject(error);
        },
      );
    });
  }

  private async quietList<T>(call: () => Promise<T[]>): Promise<T[]> {
    try {
      return await this.settle(call);
    } catch {
      return [];
    }
  }

  private nextLocalId(): UtteranceId {
    this.localIds += 1;
    return this.localIds;
  }
}
