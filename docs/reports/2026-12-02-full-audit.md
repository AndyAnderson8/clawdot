# Full audit, 2026-12-02

A pass over the whole repository for bugs, vulnerabilities, dead code and smells, on the branch `bugfix/full-audit`. The areas the [open issues list](2026-11-13-open-issues.md) named as never read were read in full this time: the ESPHome wire format, the hive, the reply parser, the device, satellite, wake, bridge and eval crates, the Python bridges and the portal. Each finding was checked against the code before it was fixed, and each behaviour fix has a test.

Tools run: `cargo deny` (advisories, bans, licences, sources: clean), `npm audit` on the portal (0 vulnerabilities), clippy with warnings as errors, shellcheck, the policy tests, the portal unit and browser tests, and the whole workspace test suite (1,580 tests, up from 1,548).

Decisions taken during the pass, to confirm or reverse:

- **Dead things are removed** (the maintainer's instruction). That settled S7 and D7 (no fallback or summary model) and the unused board-file fields of S18.
- **Alarm snooze was wired, not removed**: REQ-TMR-004 (Must) requires snooze by voice, and the code existed with no caller.
- **One private-address rule**, the broader one: 100.64.0.0/10 (Tailscale, carrier NAT) and IPv4-mapped addresses count as private everywhere (REQ-SEC-001).
- **The board schema stays `board-1`** although keys were removed, because no release shipped it.
- **`deny.toml` keeps its two unused licence allowances** (BSD-2-Clause, CC0-1.0): they are the licence policy, not dead code.

## Vulnerabilities fixed

| Where | Problem | Fix |
|---|---|---|
| `crates/wake/src/model.rs` | A 1 MiB model could make the reader copy one shared string about 4,000 times (4 GiB, an abort on the Dot); a zero dimension could hide huge ones | Names capped at 256 bytes, a 1 MiB budget for everything copied while reading, bounded non-zero dimensions (spec 0007 0.4) |
| `crates/wake/src/interp.rs`, `kernels.rs` | Fully-connected and convolution sizes wrapped on the 32-bit device, bypassing the size and compute limits | Checked arithmetic; a model that would overflow is refused |
| `crates/core/src/llm.rs` | A non-streamed reply's tool calls were uncapped and de-duplicated in cubic time: a hostile model endpoint could freeze the single-threaded runtime | More than 32 calls is refused; ids de-duplicated in linear time |
| `crates/core/src/limit.rs` | One IPv6 host could fill every portal connection slot with its privacy addresses | Portal slots counted per /64; satellites per address (one home shares a /64) |
| `.github/workflows/release.yml` | The gate (every dependency's build script and tests) ran with a write token stored in `.git/config` | Read-only verify job without stored credentials; a separate publish job writes; third-party actions pinned by SHA |
| `.claude/hooks/guard-git.sh` | `git.exe` and quoted program names skipped every rule, including `--no-verify` | Same rules for every spelling |
| `bridges/` | urllib carried the `Authorization` header across redirects, even to plain http | Redirects refused |
| `crates/device/src/board_file.rs` | A forbidden path spelled with `//` or `/./` got past the forbidden list | One spelling per path; a board that names a path it forbids is refused |

## Bugs fixed

- **Device daemon:** a local Stop in always-on mode kept streaming the microphone to the core; a local mute was lost on reconnect; `q` did nothing while the core was away; two wake tones on boards without LEDs; a press lost when two presses fell just outside the double-press window.
- **ESPHome:** progress speech was taken for the reply; a silent abandoned turn swallowed the next reply; announcements were reported spoken on devices that cannot play them (a ringing timer was lost); a write to a vanished device could hang for about 15 minutes.
- **Hive:** an orderly stop sent no goodbye and left the Avahi service file behind.
- **Core:** retired model keys were refused without `llm.url`; an HTTP tool using a placeholder twice always failed; the updater exited 0, so a `Restart=on-failure` unit never came back (now 75).
- **Bridges:** the ntfy bridge died on a cut stream and its unit refused to restart it; `--dry-run` consumed real replies; the Discord bridge shared its rate-limit state across threads.
- **Portal:** partial failures reported as success when adding a source and turning skills on; the update page polled for ever after a failed restart; the sign-in page missed a reset window opened at the speaker; a state named like an object property crashed Home.
- **Scripts and CI:** the commit-message check passed when it could not list its range; the Dot's supervisor wiped the log of a failed start.

## Removed

The fallback and summary model plumbing (S7); ten board-file fields nothing read (S18); the wake tensor trace; unused functions and re-exports across the device, hive, ESPHome, bridge, update, MCP and session code; unused portal type fields, helpers and CSS (P32); and on the maintainer's machine, 76 local branches already merged into `dev`, old worktree logs and a stale WSL build cache.

## Still open

- **S18, rest:** `wake_name` returns the model's phrase rather than a stable word id (a wire decision), and conformance does not check `Cargo.lock`.
- **Python lint:** done after the pass. CI had no Python job, so ruff had never run on `bridges/`. The `python` job now runs the bridge and recipe tests and ruff (pinned by hash) on every push; the first run found six naming and style findings, fixed on the same branch.
- **Workflows:** the new release workflow runs for the first time on the next tag.
- **Dependabot:** done after the pass. It now also opens weekly updates for cargo, the portal's npm packages and the bridges' pip pins.
- Everything else in the [open issues list](2026-11-13-open-issues.md) not marked done there.
