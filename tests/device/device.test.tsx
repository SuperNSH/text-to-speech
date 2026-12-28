import { expect, open, test } from "nsh/test";

test("the device speaks", async () => {
  const app = await open("App.tsx");
  await app.waitFor("text:DONE", { timeout: 600000 });
  const lines = app.texts();
  console.log(lines.join("\n"));
  expect(lines.filter((line) => line.startsWith("FAIL"))).toEqual([]);
}, 660000);
