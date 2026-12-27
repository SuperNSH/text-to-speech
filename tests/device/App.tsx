import { mount, Scroll, signal, Text } from "nsh";
import { Speech, SpeechError, type UtteranceEvent, type UtteranceId } from "nsh-text-to-speech";

const SENTENCE = "one two three four five six seven eight nine ten";
const BOUND_MS = 30000;
const END = new Set(["finish", "cancel", "error"]);

const lines = signal<string[]>([]);
const speech = new Speech();
let seen: UtteranceEvent[] = [];

for (const name of ["tts-start", "tts-progress", "tts-finish", "tts-cancel", "tts-error"] as const) {
  speech.addEventListener(name, (event) => seen.push(event));
}

function report(line: string): void {
  console.log(line);
  lines.update((all) => [...all, line]);
}

const sleep = (ms: number) => new Promise<void>((resolve) => setTimeout(resolve, ms));

async function bounded<T>(what: string, call: Promise<T>): Promise<T> {
  let timer: number | undefined;
  const late = new Promise<never>((_, reject) => {
    timer = setTimeout(() => reject(new Error(`${what} did not settle`)), BOUND_MS);
  });
  try {
    return await Promise.race([call, late]);
  } finally {
    clearTimeout(timer);
  }
}

async function until(what: string, done: () => boolean): Promise<void> {
  const started = Date.now();
  while (!done()) {
    if (Date.now() - started > BOUND_MS) throw new Error(`timed out waiting for ${what}: ${trace()}`);
    await sleep(20);
  }
}

const trace = () => seen.map((event) => `${event.kind.type} ${event.utteranceId}`).join(", ");
const ends = () =>
  seen.filter((event) => END.has(event.kind.type)).map((event) => `${event.kind.type} ${event.utteranceId}`);
const kinds = (id: UtteranceId) => seen.filter((event) => event.utteranceId === id).map((event) => event.kind.type);
const say = (text: string, interrupt: boolean) => bounded("speak", speech.speak(text, interrupt));
const started = (id: UtteranceId) => until(`start ${id}`, () => kinds(id).includes("start"));
const ended = (count: number) => until(`${count} ends`, () => ends().length >= count);

function same(actual: unknown, expected: unknown): void {
  const [a, b] = [JSON.stringify(actual), JSON.stringify(expected)];
  if (a !== b) throw new Error(`expected ${b}, got ${a}`);
}

function truth(value: boolean, what: string): void {
  if (!value) throw new Error(`${what}: ${trace()}`);
}

async function timed(text: string): Promise<number> {
  const before = ends().length;
  const from = Date.now();
  await say(text, true);
  await ended(before + 1);
  return Date.now() - from;
}

const scenarios: Array<[string, () => Promise<void>]> = [
  [
    "voices are listed before any init",
    async () => {
      const voices = await bounded("voices", speech.voices());
      report(`INFO voices ${voices.length}`);
      truth(voices.length > 0, "no voices");
      await bounded("setLanguage", speech.setLanguage("en-US"));
    },
  ],
  [
    "the engine is visible",
    async () => {
      await bounded("init", speech.init());
      const engines = await bounded("engines", speech.engines());
      report(`INFO engines ${engines.map((engine) => engine.name).join(" ")}`);
      truth(engines.length > 0, "no engines");
    },
  ],
  [
    "an awaited speak reports start, progress and finish",
    async () => {
      speech.awaitSpeakCompletion(true);
      const id = await say(SENTENCE, true);
      speech.awaitSpeakCompletion(false);
      await ended(1);
      const reported = kinds(id);
      same([reported[0], reported.at(-1)], ["start", "finish"]);
      truth(reported.includes("progress"), "no progress");
    },
  ],
  [
    "queued utterances are all spoken in order",
    async () => {
      const a = await say("first of the list", true);
      const b = await say("second of the list", false);
      const c = await say("third of the list", false);
      await ended(3);
      same(ends(), [`finish ${a}`, `finish ${b}`, `finish ${c}`]);
    },
  ],
  [
    "an interrupt replaces the current one and keeps the queue",
    async () => {
      const a = await say(SENTENCE, true);
      const b = await say("waiting in line", false);
      await started(a);
      const c = await say("breaking in", true);
      await ended(3);
      same(ends(), [`cancel ${a}`, `finish ${c}`, `finish ${b}`]);
    },
  ],
  [
    "stop cancels the current one and the queue",
    async () => {
      const a = await say(SENTENCE, true);
      const b = await say("waiting in line", false);
      await started(a);
      await bounded("stop", speech.stop());
      await ended(2);
      same([...ends()].sort(), [`cancel ${a}`, `cancel ${b}`].sort());
      same(await bounded("isSpeaking", speech.isSpeaking()), false);
    },
  ],
  [
    "pause holds the utterance until resume",
    async () => {
      const a = await say(SENTENCE, true);
      await started(a);
      await bounded("pause", speech.pause());
      await sleep(6000);
      same(ends(), []);
      same(await bounded("isSpeaking", speech.isSpeaking()), true);
      await bounded("resume", speech.resume());
      await ended(1);
      same(ends(), [`finish ${a}`]);
      same(kinds(a).filter((kind) => kind === "start").length, 1);
    },
  ],
  [
    "silence delays the speech",
    async () => {
      await timed("warm up");
      const plain = await timed("hello");
      await bounded("setSilence", speech.setSilence(3000));
      const delayed = await timed("hello");
      await bounded("setSilence", speech.setSilence(0));
      truth(delayed > plain + 2300, `plain ${plain} ms, delayed ${delayed} ms`);
    },
  ],
  [
    "a rate of zero is accepted",
    async () => {
      await bounded("setSpeechRate", speech.setSpeechRate(0));
      await bounded("setSpeechRate", speech.setSpeechRate(0.5));
    },
  ],
  [
    "synthesize answers a WAV and does not block timers",
    async () => {
      let ticks = 0;
      const timer = setInterval(() => (ticks += 1), 50);
      const from = Date.now();
      const bytes = await bounded("synthesize", speech.synthesize(Array(20).fill(SENTENCE).join(". ")));
      clearInterval(timer);
      const took = Date.now() - from;
      report(`INFO synthesis ${bytes.length} bytes in ${took} ms with ${ticks} ticks`);
      same(String.fromCharCode(...bytes.slice(0, 4)), "RIFF");
      truth(took < 500 || ticks > took / 200, `only ${ticks} ticks in ${took} ms`);
    },
  ],
];

async function main(): Promise<void> {
  await speech.setVolume(0);
  for (const [name, run] of scenarios) {
    try {
      await bounded("stop", speech.stop());
      await sleep(300);
      seen = [];
      await run();
      report(`PASS ${name}`);
    } catch (error) {
      const code = error instanceof SpeechError ? `${error.code} ${error.status ?? ""}` : String(error);
      report(`FAIL ${name}: ${code}`);
    }
  }
  report("DONE");
}

mount(() => (
  <Scroll class="flex-1" contentClass="gap-1 p-4">
    <Each of={lines()}>{(line) => <Text class="text-xs text-foreground">{line()}</Text>}</Each>
  </Scroll>
));
void main();
