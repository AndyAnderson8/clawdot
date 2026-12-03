import assert from "node:assert/strict";
import type { Ctx } from "../harness.ts";

export async function media(c: Ctx): Promise<void> {
  const { b, mock, open, eq, shot, step } = c;
  await step("Media: nothing to play yet, and points to Settings", async () => {
    await open("open", "#/media");
    await b.until(`!!T.q('#mediacard')`, "the page");
    await eq(`T.text('#mediacard .blank h3')`, "Nothing to play yet", "says so");
    await eq(`T.q('#mediasettings').getAttribute('href')`, "#/settings/media", "and says where to set it up");
    await eq(`T.q('#btcard') === null && T.q('#btdevices') === null`, true, "no Bluetooth controls that do nothing");
    assert.ok(
      mock.log.every((l) => !l.path.includes("bluetooth")),
      "no made-up request",
    );
    await open("open", "#/bluetooth");
    await b.until(`!!T.q('#mediacard')`, "the old Bluetooth address lands on Media");
    await open("open", "#/settings/media");
    await b.until(`!!T.q('#mediaproviders')`, "the providers");
    await eq(`T.all('#mediaproviders select').every((x) => x.disabled)`, true, "none can be chosen yet");
    await shot("settings-media");
    await open("open", "#/settings/lights");
    await b.until(`T.text('.tabs a[aria-current="page"]') === 'General'`, "the old Lights address opens General");
    await eq(`T.q('#lightscard') === null`, true, "with no ring preview");
  });
}
