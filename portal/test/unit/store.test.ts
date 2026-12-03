import assert from "node:assert/strict";
import { test } from "node:test";
import { afterEach, beforeEach } from "node:test";
import { ApiError, keep, UNREACHABLE } from "../../src/api.ts";
import { change, deviceNow, fail, get, load, loadExt, resumed, retryDelay, set } from "../../src/store.ts";
import type { Extensions, Overview, Settings } from "../../src/types.ts";

test("the device's clock is what it reported, not this browser's", () => {
  const before = deviceNow();
  assert.ok(Math.abs(before - Date.now() / 1000) < 5, "until the device has reported, this browser's clock");
  set({ overview: { now: 1234 } as Overview });
  assert.equal(deviceNow(), 1234);
  set({ overview: null });
});

const realFetch = globalThis.fetch;
let calls: string[] = [];
let pending: { resolve: (v: Response) => void }[] = [];
const listing = (name: string) =>
  ({ tools: [{ name }], skills: [], connections: [], problems: [] }) as unknown as Extensions;
const json = (v: unknown) => ({ ok: true, status: 200, json: () => Promise.resolve(v) }) as unknown as Response;
beforeEach(() => {
  calls = [];
  pending = [];
  globalThis.fetch = ((url: string, init: RequestInit) => {
    calls.push((init.method ?? "GET") + " " + url);
    return new Promise<Response>((resolve) => pending.push({ resolve }));
  }) as typeof fetch;
});
afterEach(() => {
  globalThis.fetch = realFetch;
  set({ ext: null });
});

test("asking for the listing twice at once asks the device once", async () => {
  const a = loadExt();
  const b = loadExt();
  assert.equal(calls.length, 1);
  pending[0]!.resolve(json(listing("one")));
  await Promise.all([a, b]);
  assert.equal(get().ext?.tools?.[0]?.name, "one");
});

test("a slow listing cannot put old data back over a change that has come back", async () => {
  const slow = loadExt(); // started first, answered last
  const changed = change("POST", "/api/tools/x/enabled", { enabled: false });
  pending[1]!.resolve(json(listing("after the change")));
  await changed;
  pending[0]!.resolve(json(listing("before the change")));
  await slow;
  assert.equal(get().ext?.tools?.[0]?.name, "after the change");
});

// REQ-CFG-088
test("the status says whether the device looks for other speakers", async () => {
  const done = load();
  pending[0]!.resolve(json({ now: 1, status: null, hive: false }));
  await new Promise((r) => setTimeout(r, 0));
  pending[1]!.resolve(json({ now: 1, endpoints: [], events: [] }));
  await done;
  assert.equal(get().hive, false);
  set({ overview: null, status: null, hive: null });
});

// REQ-CFG-087
test("an unreachable device is asked again after 2, 4 and 8 seconds, then every 15", () => {
  assert.deepEqual([0, 1, 2, 3, 4, 9].map(retryDelay), [2000, 4000, 8000, 15000, 15000, 15000]);
});

// REQ-CFG-086
test("a session that ends under the open portal asks to sign in over it and keeps the page", () => {
  const settings = { fields: {} } as unknown as Settings;
  keep("old");
  set({ view: "app", settings, fresh: { hook: "tok" }, relogin: false });
  fail(new ApiError("Sign in first.", 401, "", "old"));
  assert.equal(get().view, "app", "the portal stays");
  assert.equal(get().settings, settings, "the settings, and the forms drawn from them, stay");
  assert.equal(get().relogin, true, "the sign-in box opens");
  assert.deepEqual(get().fresh, {}, "a webhook token shown to the old session is not shown again");
  assert.equal(get().toast.text, "", "the box says it all; no toast under it");
  set({ view: "", settings: null, relogin: false });
});

// REQ-CFG-086
test("a refusal of a session already replaced by a new sign-in changes nothing", () => {
  keep("new");
  set({ view: "app", relogin: false });
  fail(new ApiError("Sign in first.", 401, "", "old"));
  assert.equal(get().relogin, false);
  keep("");
  set({ view: "" });
});

// REQ-CFG-086
test("nothing is fetched while the sign-in box is open, and signing in fetches again", async () => {
  set({ view: "app", relogin: true });
  await load();
  assert.equal(calls.length, 0, "no call the device would refuse");
  const done = resumed("fresh");
  assert.equal(get().relogin, false, "the box closes");
  await Promise.resolve();
  assert.equal(calls[0], "GET /api/status");
  pending[0]!.resolve(json({ now: 1, status: null }));
  await new Promise((r) => setTimeout(r, 0));
  pending[1]!.resolve(json({ now: 1, endpoints: [], events: [] }));
  await done;
  keep("");
  set({ view: "", overview: null, status: null });
});

// REQ-CFG-087
test("the toast that says the device cannot be reached goes once it answers", async () => {
  set({ view: "app", toast: { text: UNREACHABLE, bad: true } });
  const done = load();
  pending[0]!.resolve(json({ now: 1, status: null }));
  await new Promise((r) => setTimeout(r, 0));
  pending[1]!.resolve(json({ now: 1, endpoints: [], events: [] }));
  await done;
  assert.equal(get().toast.text, "");
  // Any other error stays until it is closed.
  set({ toast: { text: "That name is taken.", bad: true } });
  const again = load();
  pending[2]!.resolve(json({ now: 1, status: null }));
  await new Promise((r) => setTimeout(r, 0));
  pending[3]!.resolve(json({ now: 1, endpoints: [], events: [] }));
  await again;
  assert.equal(get().toast.text, "That name is taken.");
  set({ view: "", toast: { text: "", bad: false }, overview: null, status: null });
});
