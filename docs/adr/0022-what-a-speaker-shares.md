# ADR-0022: What a smart speaker shares: SSH only from the device image, no USB storage, no SMB

- **Status:** Proposed
- **Date:** 2026-12-03
- **Deciders:** Maintainer

This keeps the part of [ADR-0019](0019-updates-and-remote-access.md) that is still true after that record was withdrawn with the in-portal updater.

## Context

A speaker is a small, always-on computer that holds secrets: the name of the variable that holds the language-model key, the admin password hash, a log of recent problems, and the person's memory. Every service it exposes is surface that someone on the home network, or a guest, can reach. The device also has no keyboard or screen, so it must be maintainable without a shell on the box. The maintainer asked whether the speaker should offer SSH, file access over USB, or an SMB file share.

## Decision

### SSH: from the device image, key-only; ClawDot does not start it

- ClawDot itself never starts an SSH server and has no switch for one.
- The Echo Dot image ships Dropbear, started by its voice service only while that service's SSH setting is on, and key-only. It is how the maintainer copies a new build to the device (`scripts/dev/dot-push.sh`, [guide](../guides/dot-ssh.md)). The login is root, because no other login can write ClawDot's directory, so the key is kept private per device.
- It is reached from the local network only, with no port forward.

### USB file access and SMB: no

- **USB mass storage** would expose the data directory, which holds keys and the admin hash, to whatever is plugged in, and exporting a filesystem that the speaker is also writing to corrupts it. The Dot's USB port is also its power port.
- **SMB** is a large, historically weak service for a small device, costs memory the budget does not have, and shares the same secrets. There is no use of it that the alternatives do not cover.

What replaces them, all already built: **Save my settings / Load a settings file** in Settings, About (no secrets in the file), **Download diagnostics** on Logs, Problems, and **SSH with scp** for the maintainer.

## Consequences

- No SMB or USB storage code will be written, which closes two questions for good.
- A new build reaches a device only through the maintainer's SSH push; there is no update from the portal.

## Alternatives rejected

- **An SSH switch in the portal:** the image already owns SSH on the Dot, and a second owner would fight it.
- **SSH on by default with a password:** convenient, and the classic way appliances get taken over.
