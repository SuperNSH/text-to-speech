import { open, test } from "nsh/test";

test("the screen speaks on the memory backend and reports the utterance id", async () => {
  const app = await open("../App.tsx");
  await app.waitFor("text:nsh-text-to-speech");
  await app.press("id:backend");
  await app.waitFor("text:Memory");
  await app.press("id:speak");
  await app.waitFor("text:speaking 1");
});
