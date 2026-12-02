# Requirement Traceability

Which requirements from [spec 0001](../specs/0001-product-requirements.md) and [spec 0003](../specs/0003-satellite-protocol.md) are implemented, where, and how they are verified. Maintained by hand until the traceability tool (TASK-006) exists; status as of 2026-11-07.

Legend: **Done** = implemented and tested. **Partial** = some of the requirement. **Not started**. "Tests" names a module's test group; run them with `scripts/cargo.sh test --workspace`.

## Agent inbox (INB)

| ID | Status | Where | Verified by |
|---|---|---|---|
| INB-001 endpoints | Done | `core::inbox::endpoint`, `core::app`, `core::http` | endpoint, app, and http tests |
| INB-002 per-endpoint revocable token | Done | `endpoint` (hash, rotate, revoke), streams end on rotation | `rotating_the_token_ends_the_stream`, endpoint tests |
| INB-003 event model and adapters | Done | `inbox::adapter`, `adapters/*.json` | adapter tests (Claude Code `Stop`, `Notification`, generic) |
| INB-004 persistence, bounded | Done | `inbox::queue`, `store` | restart and eviction tests |
| INB-005 tone and announce | Partial | announcement text and ordering done; the tone is a satellite concern | queue ordering tests |
| INB-006 defer while busy | Done | `Inbox::plan(device_idle)` | `nothing_is_announced_while_the_device_is_busy` |
| INB-007 hear, details, dismiss, snooze, reply | Done (by text) | `assistant` inbox intents | `the_agent_loop_by_voice` and related |
| INB-008 reply stream, device never calls out | Done | `http` SSE, `bridge` | `agent_loop` end-to-end tests |
| INB-009 outbound subscribe or poll sources | Not started | | |
| INB-010 inbox text is untrusted data | Done | summary prompt fencing; no tool is ever invoked from event text | summary and injection tests |
| INB-011 notification latency <= 3 s | Not measured | push is immediate; the announcer loop ticks every second | |
| INB-012 quiet hours, per-endpoint mute | Done (library) | `EndpointFilter`; no UI yet | queue tests |
| INB-013 integration snippets | Partial | the binary prints Claude Code hook settings; HA and Hermes recipes not written | |
| INB-014 filtering, priority, coalescing | Done | `inbox::queue` | coalescing and filter tests |
| INB-015 reference agent bridge | Done | `crates/bridge` | bridge and `agent_loop` tests |
| INB-016 "what are my agents doing" | Done | `Inbox::status_by_source`, `summary::status_sentence` | status tests |
| INB-017 reply types | Done | `ReplyKind`, assistant intents (`ack`, `instruct`; snooze, dismiss, details are local) | agent-loop tests |
| INB-018 bounded spoken summaries | Partial | prompt, clamp and fallback in `inbox::summary`; the summary asks the conversation model (`llm.model`) through `speaker::summarise` (there is no separate summary model) | summary tests |
| INB-019 "Connect an agent" UI flow | Not started | needs the portal | |
| INB-020 pluggable bridge harnesses | Done (Claude Code only) | `bridge::harness` | harness tests |

## Timers, alarms, reminders (TMR)

| ID | Status | Where | Verified by |
|---|---|---|---|
| TMR-001 timers, alarms, reminders | Done | `core::sched` | sched tests |
| TMR-002 fire within +/- 1 s | Partial | deadlines are exact; the console loop ticks at 1 s | |
| TMR-003 persist, work offline | Done | `sched`, `store` | `state_survives_a_restart` |
| TMR-004 recurrence, dismiss, snooze | Partial (voice done, button not checked) | recurrence in `sched`; "stop" or "dismiss" silences; "snooze [for N]" within 5 minutes of an alarm or timer ringing snoozes it (`Assistant::snooze_ringing`), otherwise it snoozes the open agent event | `a_ringing_alarm_is_snoozed_by_voice_and_the_open_event_is_left_alone`, `a_timer_is_snoozable_while_it_rings_and_not_after_stop_or_the_window` |
| TMR-005 time zone and DST | Done | `IanaZone` with bundled database | DST test across the 2026 spring-forward |
| TMR-006 no firing until the clock is valid | Done | `Clock::wall_clock_valid` | `nothing_fires_until_the_wall_clock_is_valid` |
| TMR-009 unset clock is admitted, not answered from | Done | `assistant::CLOCK_UNSET`, startup warning, status `clock_valid` | `an_unset_clock_is_admitted_not_read_out_as_the_time`, `time_dependent_tools_refuse_an_unset_clock` |
| TMR-007 alarm sounds without providers | Not started | needs a satellite | |
| TMR-008 list, edit, cancel by voice and UI | Partial | list ('list timers', 'what timers do I have') and cancel by voice, answered by the fast path; no edit, no UI | `timers_can_be_listed_in_many_phrasings`, `listing_timers_is_answered_locally` |

## Assistant (AST)

| ID | Status | Notes |
|---|---|---|
| AST-010 local fast path | Done | `core::fastpath` and `core::assistant`; speed and pathological-input tests |
| AST-001..003, 005..008, 011..014 (009 removed in 0.68) | Not started | need the LLM client (OpenAI-compatible, streaming, tools, MCP, limits) |
| AST-004 built-in tools | Partial | timers, alarms, reminders, and inbox control work through the fast path; LLM tool versions not built |

## Satellite protocol (SAT)

| ID | Status | Where |
|---|---|---|
| SAT-001 framing | Done | `protocol::frame` (limits, sticky errors, fuzz-style test) |
| SAT-002, 003 hello, welcome, capabilities | Types done; handshake logic not wired into the core | `protocol::message` |
| SAT-004..007 formats, events, commands | Types done | `protocol::message` |
| SAT-008 keepalive and reconnect | Types only | |
| SAT-009 versioning | Done | `Version::compatible_with` |
| SAT-010 token auth | Field only | |
| SAT-011 namespaced extensions | Done | `kind::*` |
| SAT-012 conformance harness and schemas | Not started | |
| SAT-013 minimal capability set | Done (types) | |
| SAT-014..016 Wyoming bridge, reference satellites, display events | Not started | |

## Voice (VOI), config (CFG), music (MUS), extensions (EXT)

Not started, except: **CFG-014..017** (listen default and bind failure message, bind before token and endpoint commands exit, snippet URL from `--listen`, console `quit`) are Done in `crates/core/src/cli.rs`, `commands.rs` and `main.rs` and verified by `crates/core/tests/binary.rs` (`a_taken_port_fails_without_revealing_a_token`, `snippets_follow_the_listen_address`, `quit_leaves_the_console`); **CFG-085** (SIGTERM, SIGINT and Ctrl-C end the program with the same orderly stop as `quit`, the wait for queued writes bounded) is Done in `shutdown.rs` and `app_loop.rs` and verified by `crates/core/tests/binary.rs` (`sigterm_stops_the_program_with_its_changes_on_disk`, `sigint_stops_the_program_with_its_changes_on_disk`) and `app::persist::tests::flush_within_gives_up_at_its_limit_and_reports_whether_all_is_written`; **CFG-005, 015, 018..024** (first-run setup, password hashing and sessions, open mode on private networks only with a banner, private-peer setup rule (no setup code), `--reset-admin`, legacy token migration, password change) are Done in `core::admin`, `core::ui`, `core::app`, and `portal/` (built to `crates/core/src/ui.html`), verified by the `admin::tests` and `http::tests` groups (`first_run_offers_setup_and_refuses_everything_else`, `a_password_signs_in_for_a_session_and_can_be_changed`, `open_mode_needs_no_sign_in_but_webhooks_still_need_tokens`, `setup_needs_no_code_when_listening_beyond_loopback`, `open_mode_is_refused_on_a_public_listen_address`, `sign_in_attempts_are_rate_limited`, `an_old_administrator_token_signs_in_like_a_password`) and by `crates/core/tests/binary.rs` (`the_web_ui_api_shows_status_and_makes_the_speaker_talk`, `setup_prints_the_url_and_a_warning_but_no_code`, `legacy_token_migration_and_reset_admin`); the page itself (banner, forms) is checked by the portal browser smoke test (`portal/test/browser`); **EXT-001** (no loaded third-party code) holds trivially, **EXT-004** (adapters as data) is Done, and **SEC-007** (no telemetry) holds because nothing sends anything. The voice pipeline needs audio hardware and a wake-word runtime (SPIKE-002, SPIKE-006), the portal is M4, and music is M5. **CFG-025..031** (tabbed portal, plain names, reminders management, webhook snippets, tools and connections listings, settings overview, coming-soon states): API and page content are Done and tested in `ui::tests` (`the_portal_manages_timers_alarms_and_reminders`, `every_portal_listing_needs_a_sign_in`, `the_page_uses_plain_names_and_no_radio`) and `assistant::schedule_api::tests`; tab behaviour, forms and copy are covered by the portal browser smoke test and unit tests (layout by hand). **CFG-032..036** (tools, connections, skills managed from the portal): Done in `core::extensions`, `app::portal`, `core::ui`, and `core::runtime`, verified by `extensions::tests`, `mcp::tests::servers_can_be_added_and_removed_while_running`, and `ui::tests::the_portal_manages_tools_connections_and_skills`; the forms were checked by hand in headless Chrome only. Not covered: a live MCP server (only fakes), and per-skill tool enforcement (the list is advisory by design).

Audio interface (added 2026-11-09). Tested with scripted child processes and recordings; no real audio device has been used.

| ID | Status | Where | Verified by |
|---|---|---|---|
| VOI-013 audio in/out traits, distinct errors | Done | `satellite::audio` | `audio` and `front` tests |
| VOI-014 argv-only command backend, bounded, kill on stop, stall and EOF | Done | `satellite::command` | `req_voi_014_*` (cat, sleep and sh as fake devices; unix only) |
| VOI-015 PATH discovery per OS, override | Done | `command::pick_capture`, `pick_playback` | `req_voi_015_*` (injected PATH) |
| VOI-016 WAV backend | Done | `audio::WavIn`, `WavOut` | `req_voi_016_*`, `e2e/tests/audio_turn.rs` |
| VOI-017 push-to-talk, wake seam | Done (key); wake word is A3 | `front::Trigger`, `LineTrigger` | `req_voi_017_*` |
| VOI-018 pings during playback, honest `playback-done` | Done | `Device::playback_idle` in `run` | `req_voi_018_*` |
| VOI-019 optional lights, buttons, output capabilities | Done (traits and null versions; no board file yet) | `satellite::hw` | `req_voi_019_*` |

## Device layer (DEV)

Spec [0006](../specs/0006-device-layer-contract.md); the daemon is `crates/device` (see [device-daemon](../architecture/device-daemon.md)). The daemon is a skeleton: command audio, console LEDs and terminal-key buttons only. Nothing here has run on a device. The "Verified by" column names unit tests; the conformance suite (`crates/device-conformance`) also runs a case per requirement against three board files.

| ID | Status | Where | Verified by |
|---|---|---|---|
| DEV-001 one daemon, no per-device code | Done | `board::ConfiguredBoard` over `BoardFile` | `board` tests |
| DEV-002 native protocol, declare capabilities | Done | `caps::Declared`, `Device::capabilities` | `daemon` tests |
| DEV-003 audio in and out | Partial | command and default backends from `clawdot-satellite`; no `alsa` backend | `board` tests |
| DEV-004 LED state set | Done (console driver only) | `led` | `led` tests |
| DEV-005 stop without the wake word, local first | Done (the core is not told yet) | `daemon::DaemonDevice` | `daemon` tests |
| DEV-006 quiet hours local | Done (set by flag; no wire message yet) | `quiet`, `daemon` | `quiet` and `daemon` tests |
| DEV-007 signed updates | Not started | image recipe (B5) | |
| DEV-008 board file validation | Done | `board_file`, `schemas/board/board-1.schema.json` | `board_file` tests |
| DEV-009, 010, 018 follow-up, Wi-Fi, clock trust | Not started (09 is core-driven) | | |
| DEV-011 conformance suite | Done on the desktop, Raspberry Pi and Echo Dot 2 files (recordings, not hardware); not run on a unit | `crates/device-conformance`, [device-conformance](../architecture/device-conformance.md) | the suite, and `tests/catches.rs` (faulty boards must fail) |
| DEV-012 unsupported boards | Done | `hardware` checks in `board_file` | `board_file` tests |
| DEV-013 equivalents | Done | `caps::Capability::equivalent` | `caps` tests |
| DEV-014 local tones | Done | `tone`, `daemon` | `tone` and `daemon` tests |
| DEV-015 honest mute | Done | `daemon`, `caps` | `daemon` and `caps` tests |
| DEV-016 ducking | Not built: declared absent; one sound at a time stands in for ducking its own audio | `caps`, the `AudioOut::duck` hook | `caps` tests, conformance case 016 (skip) |
| DEV-017 push-to-talk and wake seam | Done; first engine behind the `mww` feature | `wake`, `wake_mww`, `button` | `wake` and `wake_mww` tests |
| DEV-019 forbidden paths | Done | `BoardFile::path_allowed` | `board_file` tests |
| DEV-020 bounded queues, local functions offline | Done | `button::KeyButtons`, `daemon::run_forever` | `button` and `daemon` tests |
| DEV-021 no C in the default build | Done | manifest | inspection |
| DEV-022 resource profile | Binary size measured (649 KiB armv7); RSS and CPU not measured | | |
| DEV-023, 024 Bluetooth, Spotify Connect | Not started (optional) | | |
| DEV-032..037 image recipe, installer, kernel update safety, GPL source, licence manifest | Not started (B4b; the image repository does not exist) | | |

## Wake-word runtime (WAK)

| ID | Status | Where | Verified by |
|---|---|---|---|
| WAK-001 operators, reference arithmetic, refuse others | Done | `clawdot-wake` `model`, `kernels`, `interp` | `model` tests, golden interpreter tests (bit-exact under the library rounding) |
| WAK-002 hostile model files | Done | `flat`, `model`, `interp` | `hostile` tests: truncations and 12,000 corruptions, no panic |
| WAK-003 memory from the model, no allocation | Done (no-allocation by construction, not measured) | `interp` | `req_wak_003` test: 8 KB, constant |
| WAK-004 frontend | Done, 99.3 to 99.8 % identical | `frontend` | `golden` tests |
| WAK-005 streaming state, chunk invariance, reset | Done | `interp`, `engine` | `engine` tests |
| WAK-006 detection rule | Done | `engine` | `engine` tests |
| WAK-007 sensitivity, shared frontend | Done | `wake_mww`, `engine` | `wake_mww` tests |
| WAK-008 feature-gated adapter, refractory, provenance | Done | `crates/device/src/wake_mww.rs` | `wake_mww` tests |
| WAK-009 no dependencies, no unsafe | Done | manifest | inspection |
| WAK-010 model provenance, no recordings | Done | `crates/wake/tests/golden/PROVENANCE.txt` | inspection |
| WAK-011 agreement with the reference | Done, figures in [wake-word-runtime](../architecture/wake-word-runtime.md) | tests above | `golden`, `engine` tests |
| WAK-012 CPU on an A53 | Estimated only (1.5 to 3 %), not measured on a device | | |

## Security and non-functional

| ID | Status | Notes |
|---|---|---|
| SEC-004 inbound limits, no panics on malformed input | Done for HTTP and framing | body, connection, stream, and rate limits; random-garbage test; `unwrap`/`expect`/`panic` are lint errors |
| SEC-001 TLS to providers | Not started | no outbound provider calls yet |
| NFR-008 atomic writes | Done | `store` |
| NFR-010 schema versions | Partial | versioned and refuses newer data; no migrations yet |
| NFR-110 bounded everything | Done | queues, bodies, connections, streams, replies, history of handled ids |
| NFR-001, 101..103 budget | Measured 2026-11-07 after MCP and the UI status page (x86_64 musl, load of 400 hooks): binary 2.62 MiB (armv7: 2.10 MiB), idle RSS 3.0 MiB, peak RSS 4.3 MiB, state 114 KiB. The load test does not include live audio sessions. ARM memory and all CPU limits unmeasured | `scripts/budget.sh` |
