import { render } from "preact";
import { App } from "./App.tsx";
import { get, load, start } from "./store.ts";

const root = document.getElementById("root");
if (!root) throw new Error("index.html lost its #root element");
render(<App />, root);
void start();
// Keep what is on screen fresh while the page is open and visible. A load can take up to 30 seconds on a slow device;
// a tick that comes while one is still out is skipped rather than piling another on top. Nothing is asked while the
// sign-in box is open over the page: the device would refuse it (REQ-CFG-086).
let loading = false;
setInterval(() => {
  if (loading || get().view !== "app" || get().relogin || document.hidden) return;
  loading = true;
  void load().finally(() => {
    loading = false;
  });
}, 10000);
