import { expect, test } from "nsh/test";
import { memoryBackend, Speech, speechError, type SpeechBackend } from "nsh-text-to-speech";

async function delivered(): Promise<void> {
  for (let turn = 0; turn < 4; turn += 1) await Promise.resolve();
}

function remember(speech: Speech): string[] {
  const seen: string[] = [];
  speech.addEventListener("tts-start", (event) => seen.push(`start ${event.utteranceId}`));
  speech.addEventListener("tts-finish", (event) => seen.push(`finish ${event.utteranceId}`));
  speech.addEventListener("tts-cancel", (event) => seen.push(`cancel ${event.utteranceId}`));
  return seen;
}

test("speaks_and_finishes_once", async () => {
  const backend = memoryBackend();
  const speech = new Speech({ backend });
  const seen = remember(speech);
  const id = await speech.speak("Hello from Native Shell");
  expect(seen).toEqual([`start ${id}`]);
  expect(backend.finishUtterance()).toBe(true);
  await delivered();
  expect(seen).toEqual([`start ${id}`, `finish ${id}`]);
  expect(backend.finishUtterance()).toBe(false);
  await delivered();
  expect(seen).toEqual([`start ${id}`, `finish ${id}`]);
});

test("speak_rejects_empty_text", async () => {
  const backend = memoryBackend();
  const speech = new Speech({ backend });
  await expect(speech.speak("")).rejects.toMatchObject({ code: "ERR_TTS_INVALID_ARGUMENT" });
  expect(backend.speaks()).toBe(0);
});

test("speak_rejects_blank_text", async () => {
  const backend = memoryBackend();
  const speech = new Speech({ backend });
  await expect(speech.speak("  \n\t ")).rejects.toMatchObject({ code: "ERR_TTS_INVALID_ARGUMENT" });
  expect(backend.speaks()).toBe(0);
});

test("speak_rejects_oversize_text", async () => {
  const backend = memoryBackend({ maxSpeechInputLength: 10 });
  const speech = new Speech({ backend });
  const id = await speech.speak("a".repeat(10));
  expect(typeof id).toBe("number");
  await expect(speech.speak("a".repeat(11))).rejects.toMatchObject({ code: "ERR_TTS_INVALID_ARGUMENT" });
  expect(backend.speaks()).toBe(1);
});

test("speak_queues_while_speaking", async () => {
  const backend = memoryBackend();
  const speech = new Speech({ backend });
  const seen = remember(speech);
  const first = await speech.speak("First");
  const second = await speech.speak("Second", false);
  expect(second).not.toBe(first);
  expect(seen).toEqual([`start ${first}`]);
  expect(backend.finishUtterance()).toBe(true);
  await delivered();
  expect(seen).toEqual([`start ${first}`, `finish ${first}`, `start ${second}`]);
  expect(backend.finishUtterance()).toBe(true);
  await delivered();
  expect(seen).toEqual([`start ${first}`, `finish ${first}`, `start ${second}`, `finish ${second}`]);
});

test("speak_interrupts_current_utterance", async () => {
  const backend = memoryBackend();
  const speech = new Speech({ backend });
  const seen = remember(speech);
  speech.awaitSpeakCompletion(true);
  const first = speech.speak("First");
  first.catch(() => {});
  await delivered();
  const second = speech.speak("Second");
  await expect(first).rejects.toMatchObject({ code: "ERR_TTS_CANCELLED" });
  expect(backend.interrupts()).toBe(1);
  await delivered();
  expect(seen).toEqual(["start 1", "cancel 1", "start 2"]);
  expect(backend.finishUtterance()).toBe(true);
  expect(await second).toBe(2);
});

test("awaited_speak_resolves_once_on_finish", async () => {
  const backend = memoryBackend();
  const speech = new Speech({ backend });
  let finished = -1;
  speech.addEventListener("tts-finish", (event) => {
    finished = event.utteranceId;
  });
  speech.awaitSpeakCompletion(true);
  const call = speech.speak("Hello");
  await delivered();
  backend.finishUtterance();
  expect(await call).toBe(finished);
  backend.failUtterance("ERR_TTS_SYNTHESIS_FAILED");
  expect(backend.finishUtterance()).toBe(false);
  const next = speech.speak("Again");
  await delivered();
  backend.finishUtterance();
  expect(await next).toBe(2);
});

test("stop_cancels_awaited_speak_once", async () => {
  const backend = memoryBackend();
  const speech = new Speech({ backend });
  const seen = remember(speech);
  speech.awaitSpeakCompletion(true);
  const call = speech.speak("Hello");
  call.catch(() => {});
  await delivered();
  await speech.stop();
  await expect(call).rejects.toMatchObject({ code: "ERR_TTS_CANCELLED" });
  expect(seen).toEqual(["start 1", "cancel 1"]);
  expect(backend.stops()).toBe(1);
  expect(backend.finishUtterance()).toBe(false);
  await speech.stop();
  expect(backend.stops()).toBe(2);
});

test("stop_clears_the_queue", async () => {
  const backend = memoryBackend();
  const speech = new Speech({ backend });
  const seen = remember(speech);
  speech.awaitSpeakCompletion(true);
  const first = speech.speak("First", false);
  first.catch(() => {});
  await delivered();
  const second = speech.speak("Second", false);
  second.catch(() => {});
  await delivered();
  await speech.stop();
  await expect(first).rejects.toMatchObject({ code: "ERR_TTS_CANCELLED" });
  await expect(second).rejects.toMatchObject({ code: "ERR_TTS_CANCELLED" });
  expect(seen).toEqual(["start 1", "cancel 1", "cancel 2"]);
  expect(await speech.isSpeaking()).toBe(false);
  expect(backend.finishUtterance()).toBe(false);
});

test("pause_and_resume_round_trip", async () => {
  const backend = memoryBackend();
  const speech = new Speech({ backend });
  await speech.speak("Hello");
  await speech.pause();
  await speech.resume();
  expect(backend.pauses()).toBe(1);
  expect(backend.resumes()).toBe(1);
  expect(await speech.isSpeaking()).toBe(true);
});

test("pause_when_idle_reports_not_speaking", async () => {
  const backend = memoryBackend();
  const speech = new Speech({ backend });
  await expect(speech.pause()).rejects.toMatchObject({ code: "ERR_TTS_NOT_SPEAKING" });
  expect(backend.pauses()).toBe(0);
});

test("resume_when_not_paused_reports_not_speaking", async () => {
  const backend = memoryBackend();
  const speech = new Speech({ backend });
  await speech.speak("Hello");
  await expect(speech.resume()).rejects.toMatchObject({ code: "ERR_TTS_NOT_SPEAKING" });
  expect(backend.resumes()).toBe(0);
});

test("set_rate_rejects_out_of_range", async () => {
  const backend = memoryBackend();
  const speech = new Speech({ backend });
  for (const rate of [-0.1, 1.01, Number.NaN]) {
    await expect(speech.setSpeechRate(rate)).rejects.toMatchObject({ code: "ERR_TTS_INVALID_ARGUMENT" });
  }
  expect(backend.lastRate()).toBeUndefined();
  await speech.setSpeechRate(0.5);
  expect(backend.lastRate()).toBe(0.5);
  await speech.setSpeechRate(0);
  await speech.setSpeechRate(1);
  expect(backend.lastRate()).toBe(1);
});

test("set_pitch_rejects_out_of_range", async () => {
  const backend = memoryBackend();
  const speech = new Speech({ backend });
  for (const pitch of [0.4, 2.1, Number.NaN]) {
    await expect(speech.setPitch(pitch)).rejects.toMatchObject({ code: "ERR_TTS_INVALID_ARGUMENT" });
  }
  expect(backend.lastPitch()).toBeUndefined();
  await speech.setPitch(1);
  expect(backend.lastPitch()).toBe(1);
  await speech.setPitch(0.5);
  await speech.setPitch(2);
  expect(backend.lastPitch()).toBe(2);
});

test("set_volume_rejects_out_of_range", async () => {
  const backend = memoryBackend();
  const speech = new Speech({ backend });
  for (const volume of [-0.1, 1.1, Number.NaN]) {
    await expect(speech.setVolume(volume)).rejects.toMatchObject({ code: "ERR_TTS_INVALID_ARGUMENT" });
  }
  expect(backend.lastVolume()).toBeUndefined();
  await speech.setVolume(0.75);
  expect(backend.lastVolume()).toBe(0.75);
  await speech.setVolume(0);
  await speech.setVolume(1);
  expect(backend.lastVolume()).toBe(1);
});

test("set_language_rejects_empty", async () => {
  const backend = memoryBackend();
  const speech = new Speech({ backend });
  await expect(speech.setLanguage("")).rejects.toMatchObject({ code: "ERR_TTS_INVALID_ARGUMENT" });
  await expect(speech.setLanguage("   ")).rejects.toMatchObject({ code: "ERR_TTS_INVALID_ARGUMENT" });
  expect(backend.lastLanguage()).toBeUndefined();
  await speech.setLanguage("en-US");
  expect(backend.lastLanguage()).toBe("en-US");
});

test("unknown_language_reports_unavailable", async () => {
  const backend = memoryBackend({ languages: ["en-US", "de-DE"] });
  const speech = new Speech({ backend });
  expect(await speech.isLanguageAvailable("en-US")).toBe(true);
  expect(await speech.isLanguageAvailable("fr-FR")).toBe(false);
});

test("language_matching_ignores_case", async () => {
  const speech = new Speech({ backend: memoryBackend({ languages: ["en-US"] }) });
  expect(await speech.isLanguageAvailable("en-US")).toBe(true);
  expect(await speech.isLanguageAvailable("en-us")).toBe(true);
  expect(await speech.isLanguageAvailable("EN-us")).toBe(true);
  expect(await speech.isLanguageAvailable("de-DE")).toBe(false);
});

test("set_unknown_voice_reports_voice_not_found", async () => {
  const backend = memoryBackend({ voices: [{ id: "v1", name: "Samantha", language: "en-US", networkRequired: false, installed: true }] });
  const speech = new Speech({ backend });
  await expect(speech.setVoice("nope")).rejects.toMatchObject({ code: "ERR_TTS_VOICE_NOT_FOUND" });
  expect(backend.lastVoice()).toBeUndefined();
  await speech.setVoice("v1");
  expect(backend.lastVoice()).toBe("v1");
});

test("uninstalled_voice_reports_voice_not_found", async () => {
  const backend = memoryBackend({ voices: [{ id: "v2", name: "Remote", language: "en-US", networkRequired: true, installed: false }] });
  const speech = new Speech({ backend });
  await expect(speech.setVoice("v2")).rejects.toMatchObject({ code: "ERR_TTS_VOICE_NOT_FOUND" });
  expect(backend.lastVoice()).toBeUndefined();
});

test("set_voice_propagates_a_failed_voice_list", async () => {
  const backend = memoryBackend({ voicesError: { code: "ERR_TTS_BACKEND", status: 500 } });
  const speech = new Speech({ backend });
  await expect(speech.setVoice("v1")).rejects.toMatchObject({ code: "ERR_TTS_BACKEND", status: 500 });
  expect(backend.lastVoice()).toBeUndefined();
});

test("init_reports_missing_engine", async () => {
  const speech = new Speech({ backend: memoryBackend({ initError: "ERR_TTS_ENGINE_MISSING" }) });
  await expect(speech.init()).rejects.toMatchObject({ code: "ERR_TTS_ENGINE_MISSING" });
});

test("backend_failure_carries_status", async () => {
  const speech = new Speech({ backend: memoryBackend({ speakError: { code: "ERR_TTS_BACKEND", status: 42 } }) });
  await expect(speech.speak("Hello")).rejects.toMatchObject({ code: "ERR_TTS_BACKEND", status: 42 });
});

test("concurrent_synthesize_reports_busy", async () => {
  const backend = memoryBackend();
  const speech = new Speech({ backend });
  const first = speech.synthesize("One");
  const second = speech.synthesize("Two");
  second.catch(() => {});
  await expect(second).rejects.toMatchObject({ code: "ERR_TTS_BUSY" });
  await first;
  const again = await speech.synthesize("Three");
  expect(again.length).toBeGreaterThan(0);
});

test("synthesize_returns_wav_bytes", async () => {
  const speech = new Speech({ backend: memoryBackend() });
  const bytes = await speech.synthesize("Hello");
  expect(Array.from(bytes.slice(0, 4))).toEqual([82, 73, 70, 70]);
  expect(Array.from(bytes.slice(8, 12))).toEqual([87, 65, 86, 69]);
});

test("progress_events_report_location", async () => {
  const backend = memoryBackend();
  const speech = new Speech({ backend });
  const seen: unknown[] = [];
  speech.addEventListener("tts-progress", (event) => seen.push(event));
  const id = await speech.speak("Hello");
  backend.emitProgress(120, 480);
  await delivered();
  expect(seen).toEqual([{ utteranceId: id, kind: { type: "progress", location: 120, length: 480 } }]);
});

test("set_silence_reaches_backend", async () => {
  const backend = memoryBackend();
  const speech = new Speech({ backend });
  await speech.setSilence(250);
  expect(backend.lastSilence()).toBe(250);
  await speech.setSilence(0);
  expect(backend.lastSilence()).toBe(0);
});

test("error_codes_are_stable_and_unique", async () => {
  const speech = new Speech({ backend: memoryBackend() });
  const failing = new Speech({ backend: memoryBackend({ speakError: { code: "ERR_TTS_SYNTHESIS_FAILED", status: 3 } }) });
  const stopping = new Speech({ backend: memoryBackend() });
  stopping.awaitSpeakCompletion(true);
  const stopped = stopping.speak("Hello");
  stopped.catch(() => {});
  await delivered();
  await stopping.stop();
  const first = speech.synthesize("One");
  const busy = speech.synthesize("Two");
  busy.catch(() => {});
  await first;

  const seen: string[] = [];
  const failures: Array<[string, Promise<unknown>]> = [
    ["ERR_TTS_INVALID_ARGUMENT", speech.speak("")],
    ["ERR_TTS_NOT_SPEAKING", speech.pause()],
    ["ERR_TTS_VOICE_NOT_FOUND", speech.setVoice("none")],
    ["ERR_TTS_ENGINE_MISSING", new Speech({ backend: memoryBackend({ initError: "ERR_TTS_ENGINE_MISSING" }) }).init()],
    ["ERR_TTS_SYNTHESIS_FAILED", failing.speak("Hello")],
    ["ERR_TTS_BUSY", busy],
    ["ERR_TTS_CANCELLED", stopped],
  ];
  for (const [, failure] of failures) failure.catch(() => {});
  for (const [code, failure] of failures) {
    await expect(failure).rejects.toMatchObject({ code });
    seen.push(code);
  }
  for (const code of [
    "ERR_TTS_NOT_AVAILABLE",
    "ERR_TTS_LANGUAGE_NOT_SUPPORTED",
    "ERR_TTS_LANGUAGE_MISSING_DATA",
    "ERR_TTS_BACKEND",
  ] as const) {
    expect(speechError(code).code).toBe(code);
    seen.push(code);
  }
  expect(seen.length).toBe(11);
  expect(new Set(seen).size).toBe(11);
});

test("missing_voice_list_is_empty", async () => {
  const empty = new Speech({ backend: memoryBackend({ voices: [] }) });
  expect(await empty.voices()).toEqual([]);
  const failed = new Speech({ backend: memoryBackend({ voicesError: { code: "ERR_TTS_BACKEND", status: 500 } }) });
  expect(await failed.voices()).toEqual([]);
});

test("backend_rejections_carry_codes", async () => {
  const memory = memoryBackend();
  const backend: SpeechBackend = {
    ...memory,
    setLanguage: () => Promise.reject(new Error("wedge")),
    setRate: () => Promise.reject(new Error("wedge")),
    isSpeaking: () => Promise.reject(new Error("wedge")),
  };
  const speech = new Speech({ backend });
  await expect(speech.setLanguage("en-US")).rejects.toMatchObject({ code: "ERR_TTS_BACKEND" });
  await expect(speech.setSpeechRate(0.5)).rejects.toMatchObject({ code: "ERR_TTS_BACKEND" });
  await expect(speech.isSpeaking()).rejects.toMatchObject({ code: "ERR_TTS_BACKEND" });
});

test("engines_and_languages_read_a_failed_list_as_empty", async () => {
  const memory = memoryBackend();
  const backend: SpeechBackend = {
    ...memory,
    engines: () => Promise.reject(new Error("wedge")),
    languages: () => Promise.reject(new Error("wedge")),
  };
  const speech = new Speech({ backend });
  expect(await speech.engines()).toEqual([]);
  expect(await speech.languages()).toEqual([]);
  expect(await speech.isLanguageAvailable("en-US")).toBe(false);
});

test("is_available_reads_the_backend_and_a_fault_as_false", async () => {
  expect(await new Speech({ backend: memoryBackend() }).isAvailable()).toBe(true);
  expect(await new Speech({ backend: memoryBackend({ available: false }) }).isAvailable()).toBe(false);
  const wedged: SpeechBackend = { ...memoryBackend(), isAvailable: () => Promise.reject(new Error("wedge")) };
  expect(await new Speech({ backend: wedged }).isAvailable()).toBe(false);
});

test("voice_engine_and_audio_settings_reach_the_backend", async () => {
  const voice = { id: "v", name: "V", language: "en-US", networkRequired: false, installed: true };
  const backend = memoryBackend({ voices: [voice] });
  const speech = new Speech({ backend });
  await speech.setVoice("v");
  await speech.clearVoice();
  expect(backend.lastVoice()).toBe(undefined);
  await speech.setEngine("com.google.android.tts");
  expect(backend.lastEngine()).toBe("com.google.android.tts");
  await expect(speech.setEngine("  ")).rejects.toMatchObject({ code: "ERR_TTS_INVALID_ARGUMENT" });
  await expect(speech.setEngine("missing")).rejects.toMatchObject({ code: "ERR_TTS_ENGINE_MISSING" });
  await speech.setDucking(true);
  expect(backend.ducking()).toBe(true);
  await speech.setIgnoreSilentSwitch(true);
  expect(backend.ignoresSilentSwitch()).toBe(true);
});

test("a_backend_without_the_optional_calls_refuses_only_what_it_cannot_do", async () => {
  const backend: SpeechBackend = {
    ...memoryBackend(),
    clearVoice: undefined,
    setEngine: undefined,
    setDucking: undefined,
    setIgnoreSilentSwitch: undefined,
  };
  const speech = new Speech({ backend });
  await expect(speech.clearVoice()).rejects.toMatchObject({ code: "ERR_TTS_NOT_AVAILABLE" });
  await expect(speech.setDucking(true)).rejects.toMatchObject({ code: "ERR_TTS_NOT_AVAILABLE" });
  await speech.setDucking(false);
  await speech.setIgnoreSilentSwitch(true);
  await speech.setEngine("com.google.android.tts");
});

function later(ms: number): Promise<void> {
  return new Promise((resolve) => setTimeout(resolve, ms));
}

test("an_awaited_speak_that_never_starts_fails", async () => {
  const backend = memoryBackend({ silent: true });
  const speech = new Speech({ backend, startLimitMs: 100 });
  const errors: unknown[] = [];
  speech.addEventListener("tts-error", (event) => errors.push(event));
  speech.awaitSpeakCompletion(true);
  await expect(speech.speak("nobody says this")).rejects.toMatchObject({ code: "ERR_TTS_BACKEND" });
  expect(backend.stops()).toBe(1);
  expect(errors.length).toBe(1);
});

test("a_synthesize_that_never_answers_fails_and_frees_the_gate", async () => {
  const backend = memoryBackend({ silent: true });
  const speech = new Speech({ backend, synthesisLimitMs: 100 });
  await expect(speech.synthesize("nobody renders this")).rejects.toMatchObject({ code: "ERR_TTS_BACKEND" });
  await expect(speech.synthesize("again")).rejects.toMatchObject({ code: "ERR_TTS_BACKEND" });
});

test("a_started_utterance_and_the_one_queued_behind_it_outlast_the_start_limit", async () => {
  const backend = memoryBackend();
  const speech = new Speech({ backend, startLimitMs: 100 });
  await speech.speak("long", false);
  speech.awaitSpeakCompletion(true);
  const queued = speech.speak("behind it", false);
  await later(400);
  expect(backend.finishUtterance()).toBe(true);
  await later(400);
  expect(backend.finishUtterance()).toBe(true);
  await queued;
  expect(backend.stops()).toBe(0);
});

test("speech_on_another_device_does_not_hold_back_the_start_limit", async () => {
  const other = new Speech({ backend: memoryBackend() });
  const speech = new Speech({ backend: memoryBackend({ silent: true }), startLimitMs: 100 });
  await other.speak("still talking");
  speech.awaitSpeakCompletion(true);
  await expect(speech.speak("nobody says this")).rejects.toMatchObject({ code: "ERR_TTS_BACKEND" });
});

test("a_speak_behind_another_speech_on_the_same_device_outlasts_the_start_limit", async () => {
  const backend = memoryBackend();
  const first = new Speech({ backend });
  const second = new Speech({ backend, startLimitMs: 100 });
  await first.speak("long", false);
  second.awaitSpeakCompletion(true);
  const queued = second.speak("behind it", false);
  await later(400);
  expect(backend.finishUtterance()).toBe(true);
  expect(backend.finishUtterance()).toBe(true);
  await queued;
  expect(backend.stops()).toBe(0);
});

test("silence_before_the_utterance_extends_the_start_limit", async () => {
  const speech = new Speech({ backend: memoryBackend({ silent: true }), startLimitMs: 100 });
  await speech.setSilence(400);
  speech.awaitSpeakCompletion(true);
  const asked = Date.now();
  await expect(speech.speak("after a pause")).rejects.toMatchObject({ code: "ERR_TTS_BACKEND" });
  expect(Date.now() - asked >= 450).toBe(true);
});
