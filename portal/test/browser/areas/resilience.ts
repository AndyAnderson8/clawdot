// The page under trouble: a device that does not answer when the page opens or stops answering for a while
// (REQ-CFG-087), and a device with no hive (REQ-CFG-088).
// These cut the connection on purpose, which the browser reports as console errors, so they run last and take back
// the errors they cause.
import assert from "node:assert/strict";
import { sleep } from "../chrome.ts";
import type { Ctx } from "../harness.ts";

export async function resilience(c: Ctx): Promise<void> {
  const { b, mock, open, T, eq, section, step } = c;
  const problems = b.problems.length;

  await step("a page opened while the device does not answer waits, retries and recovers (REQ-CFG-087)", async () => {
    let down = true;
    await open("open", "", { drop: (_m: string, path: string) => down && path === "/api/auth" });
    await b.until(`!!T.q('#waiting')`, "the waiting state");
    await eq(`T.text('#waiting h2')`, "Waiting for the device", "it says what is happening");
    await eq(`T.q('#band') === null`, true, "no portal yet");
    await eq(`T.text('#msg')`, "", "no error toast under it");
    // Retry asks at once.
    const tries = () => mock.log.filter((l) => l.path === "/api/auth").length;
    const n = tries();
    await T(`click('#retry')`);
    for (let i = 0; i < 40 && tries() === n; i++) await sleep(25);
    assert.ok(tries() > n, "Retry asked again at once");
    await b.until(`!!T.q('#waiting')`, "still waiting while it is down");
    // Back again: the page comes up by itself, within the next wait of 2 to 8 seconds.
    down = false;
    await b.until(`!!T.q('#band') && T.q('#waiting') === null`, "the portal, without a reload", 10000);
  });

  await step("the error toast goes by itself once the device answers again (REQ-CFG-087)", async () => {
    let down = false;
    await open("open", "#/clock/timers", { drop: () => down });
    await b.until(`!!T.q('#band') && T.rows().length >= 1`, "portal");
    down = true;
    await b.ev(`location.hash = '#/settings/memory'`); // its first fetch finds no device
    await b.until(`(T.text('#msg') ?? '').startsWith('Cannot reach the device')`, "the error toast");
    down = false;
    await b.until(`T.text('#msg') === ''`, "gone after the next refresh", 13000);
  });

  await step("a device without the hive is not asked for its speakers (REQ-CFG-088)", async () => {
    await open("open", "#/settings/speakers");
    await section("speakers", "Speakers");
    await b.until(`!!T.q('#speakersoff')`, "the not-looking state");
    assert.ok(!mock.log.some((l) => l.path === "/api/hive/peers"), "no call that would be refused");
  });

  // The connections cut above are reported as console errors; they were meant.
  b.problems.splice(problems);
}
