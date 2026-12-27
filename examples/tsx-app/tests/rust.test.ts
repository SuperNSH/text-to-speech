import { expect, test } from "nsh/test";
import type { NativeUtteranceEvent } from "nsh-text-to-speech/native";
import { bufferEarly, takeHeld, toEvent } from "nsh-text-to-speech/rust";

function event(utteranceId: number, kind: string, extra: Partial<NativeUtteranceEvent> = {}): NativeUtteranceEvent {
  return { utteranceId, kind, ...extra };
}

test("overfull_early_events_rotate_out_only_non_terminals", () => {
  const early: NativeUtteranceEvent[] = [];
  const finish = event(1, "finish");
  bufferEarly(early, finish);
  for (let id = 2; id < 44; id += 1) bufferEarly(early, event(id, "progress", { location: 1, length: 2 }));
  expect(early.length).toBe(32);
  expect(early[0]).toBe(finish);
  expect(early.filter((raw) => raw.kind === "finish")).toEqual([finish]);
});

test("replayed_events_report_the_utterance_ended", () => {
  const early: NativeUtteranceEvent[] = [];
  bufferEarly(early, event(7, "start"));
  bufferEarly(early, event(8, "start"));
  bufferEarly(early, event(7, "progress", { location: 3, length: 9 }));
  const open = takeHeld(early, 7);
  expect(open.held.map((raw) => raw.kind)).toEqual(["start", "progress"]);
  expect(open.ended).toBe(false);
  expect(early.map((raw) => raw.utteranceId)).toEqual([8]);

  const fast: NativeUtteranceEvent[] = [];
  bufferEarly(fast, event(9, "start"));
  bufferEarly(fast, event(9, "finish"));
  const ended = takeHeld(fast, 9);
  expect(ended.held.map((raw) => raw.kind)).toEqual(["start", "finish"]);
  expect(ended.ended).toBe(true);
  expect(fast).toEqual([]);
});

test("an_error_event_keeps_the_platform_status", () => {
  const extra = { errorCode: "ERR_TTS_BACKEND", errorMessage: "refused", errorStatus: -8 };
  expect(toEvent(event(4, "error", extra))).toMatchObject({
    utteranceId: 4,
    kind: { type: "error", error: { code: "ERR_TTS_BACKEND", status: -8 } },
  });
});

test("a_missing_audio_output_keeps_the_not_available_code", () => {
  const extra = { errorCode: "ERR_TTS_NOT_AVAILABLE", errorMessage: "no output", errorStatus: -1072875782 };
  expect(toEvent(event(5, "error", extra))).toMatchObject({
    utteranceId: 5,
    kind: { type: "error", error: { code: "ERR_TTS_NOT_AVAILABLE", status: -1072875782 } },
  });
});
