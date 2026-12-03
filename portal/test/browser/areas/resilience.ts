// The page against devices that lack something: a device with no hive (REQ-CFG-088). The flows here run last;
// any console error they cause on purpose is taken back.
import assert from "node:assert/strict";
import type { Ctx } from "../harness.ts";

export async function resilience(c: Ctx): Promise<void> {
  const { b, mock, open, section, step } = c;
  const problems = b.problems.length;

  await step("a device without the hive is not asked for its speakers (REQ-CFG-088)", async () => {
    await open("open", "#/settings/speakers");
    await section("speakers", "Speakers");
    await b.until(`!!T.q('#speakersoff')`, "the not-looking state");
    assert.ok(!mock.log.some((l) => l.path === "/api/hive/peers"), "no call that would be refused");
  });

  b.problems.splice(problems);
}
