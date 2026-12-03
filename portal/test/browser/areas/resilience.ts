// The page under trouble: a session that ends while something is being typed (REQ-CFG-086), a device that does not
// answer when the page opens or stops answering for a while (REQ-CFG-087), and a device with no hive (REQ-CFG-088).
// These cut the connection on purpose, which the browser reports as console errors, so they run last and take back
// the errors they cause.
import assert from "node:assert/strict";
import { sleep } from "../chrome.ts";
import { PASSWORD } from "../mock-api.ts";
import type { Ctx } from "../harness.ts";

export async function resilience(c: Ctx): Promise<void> {
  const { b, mock, open, T, eq, section, step } = c;
  const problems = b.problems.length;

  await step("a session that ends mid-edit keeps the open dialog and what was typed (REQ-CFG-086)", async () => {
    await open("password");
    await b.until(`!!T.q('#pw')`, "sign-in screen");
    await T(`set('#pw', ${JSON.stringify(PASSWORD)})`);
    await T(`submit('#loginform')`);
    await b.until(`!!T.q('#band')`, "portal");
    await b.ev(`location.hash = '#/clock/timers'`);
    await T(`click('#addclock')`);
    await b.until(`T.q('#clockdialog').open === true`, "the add dialog");
    await T(`set('#rlabel', 'typed before the restart')`);
    await T(`set('#ramount', '7')`);
    mock.state["session"] = "restarted"; // the device restarted and forgot every session
    const before = mock.state["schedule"] as unknown[];
    await T(`submit('#clockdialog form')`);
    await b.until(`T.q('#relogin')?.open === true`, "the sign-in box");
    await eq(`T.q('#clockdialog').open`, true, "the add dialog is still open under it");
    await eq(`T.q('#rlabel').value`, "typed before the restart", "with what was typed");
    await eq(`T.q('#ramount').value`, "7", "all of it");
    await eq(`T.q('#login') === null && !!T.q('#band')`, true, "no switch to the sign-in page");
    assert.equal((mock.state["schedule"] as unknown[]).length, before.length, "nothing was added");
    // Escape does not close it: the page needs a sign-in to go on.
    await b.ev(`T.q('#relogin').dispatchEvent(new Event('cancel', { cancelable: true }))`);
    await eq(`T.q('#relogin').open`, true, "Escape does not close it");
    // While it is open the page asks the device nothing.
    const asked = mock.log.length;
    await T(`set('#rpw', ${JSON.stringify(PASSWORD)})`);
    assert.equal(mock.log.length, asked, "no polling under the box");
    await T(`submit('#reloginform')`);
    await b.until(`T.q('#relogin') === null`, "signed in again");
    await eq(`T.q('#clockdialog').open && T.q('#rlabel').value`, "typed before the restart", "the dialog goes on");
    await T(`submit('#clockdialog form')`);
    await b.until(`T.q('#clockdialog').open === false`, "saved after signing in, without typing again");
    const post = mock.log.filter((l) => l.method === "POST" && l.path === "/api/schedule").pop()!;
    assert.deepEqual(post.body, { kind: "timer", label: "typed before the restart", seconds: 420 });
    assert.equal(post.auth, "Bearer sess-login", "with the new session");
  });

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
