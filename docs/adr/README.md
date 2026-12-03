# Architecture Decision Records

An ADR captures one significant decision, its context, and its consequences, so future contributors understand *why*. Format follows [MADR](https://adr.github.io/madr/), shortened.

| ADR | Title | Status |
|---|---|---|
| [0001](0001-record-architecture-decisions.md) | Record architecture decisions | Accepted |
| [0002](0002-implementation-language-rust.md) | Implementation language: Rust | Proposed |
| [0003](0003-reference-hardware-budget.md) | Echo Dot Gen 2 as the reference resource budget | Accepted |
| [0004](0004-process-kanban-spec-driven.md) | Kanban with spec-driven development | Accepted |
| [0005](0005-satellite-core-separation.md) | Separate satellite and core via a protocol | Accepted |
| [0006](0006-inbox-transport.md) | Inbox transport: push-first with device-initiated fallback | Proposed |
| [0007](0007-license.md) | Project license: Apache-2.0 | Accepted |
| [0008](0008-wyoming-compatible-framing.md) | Wyoming-compatible framing for the satellite protocol (refines 0005) | Proposed |
| [0009](0009-project-name.md) | Project name: ClawDot | Accepted |
| [0010](0010-extension-model.md) | Extension model: no loadable code; MCP, HTTP tools, packs, sidecars | Proposed |
| [0011](0011-git-flow-merge-commits.md) | Git flow with merge commits and gated landing | Accepted |
| [0012](0012-board-support-layer.md) | Board support layer: a small `Board` trait, optional boards, per-device data | Proposed |
| [0013](0013-first-run-admin-setup.md) | First-run administrator setup instead of a printed token | Proposed |
| [0014](0014-language-rust-core-polyglot-edges.md) | Language: Rust core; Go, Python or others allowed at the edges | Proposed |
| [0015](0015-own-the-device-layer.md) | Own the device layer: one portable daemon, board files, image recipes | Proposed |
| [0016](0016-portal-typescript-stack.md) | Portal source language and framework: TypeScript with Preact, built by esbuild, output committed | Proposed |
| [0017](0017-portal-design-system-astryx.md) | Portal design system: the Astryx token contract on Preact, native controls, no Astryx runtime | Proposed |
| [0018](0018-landing-gate-mode.md) | Landing gate mode: a temporary stabilization mode for dev | Proposed |
| [0019](0019-updates-and-remote-access.md) | Updates (daily check, install on confirmation, signed releases) and what a smart speaker should not share (SSH opt-in, no USB storage, no SMB) | Withdrawn (the updater was removed; sharing moved to 0022) |
| [0020](0020-realtime-voice-provider.md) | Realtime voice as an optional provider: feature-gated, tools and confirmation stay in ClawDot, audio time counted in the spend cap, no new dependency | Withdrawn (2026-12-03, cut from scope) |
| [0021](0021-turns-as-tasks.md) | Turns, realtime sessions and speech run as tasks beside the main loop, which keeps one owner of the state; one bounded conversation per speaker; one gate for the turn and realtime | Proposed |
| [0022](0022-what-a-speaker-shares.md) | What a smart speaker shares: SSH only from the device image, no USB storage, no SMB (from ADR-0019) | Proposed |

## Rules
- ADRs are immutable once Accepted. To change a decision, write a new ADR that **supersedes** it.
- Statuses: Proposed → Accepted → (Deprecated | Superseded by ADR-NNNN). A Proposed decision that is dropped is **Withdrawn**, with the date and the reason on its status line.
- Write an ADR when a decision is hard to reverse, affects multiple components, or involves a real trade-off.
- Start from [`0000-template.md`](0000-template.md).
