# Atelier foundation: implementation plan

Spec: `docs/specs/2026-12-17-atelier-foundation-design.md`.
Executed inline, task by task; each task ends compiling and committed.

Constraints: GPL-3.0-or-later; nothing leaves the machine without a user
action; no user-facing "Zed"; minimal edits to Zed files; build only inside
the `atelier-build` distrobox (Fedora 44), never on the host image.

| # | Task | Files | Done when |
|---|---|---|---|
| 1 | Restructure the repository: new `main` from upstream `71f1c50f1c`, old `main` merged with its files moved under `atelier/`, `editor/atelier_dashboard` moved to `crates/atelier_dashboard`, `editor/zed.patch` applied as a commit, license switched to GPL | repo root, `Cargo.toml` (workspace member), `atelier/` | `git log` shows both histories; push without force |
| 2 | Build environment: `atelier-build` distrobox, `atelier/build/deps.sh`, `justfile` recipes run inside the container | `atelier/build/deps.sh`, `justfile` | `cargo check -p atelier_dashboard` and its tests pass |
| 3 | Identity: `APP_NAME`, release channel names and app ids, binary names, desktop entry, icons from the logo, `atelier/build/bundle.sh` | `crates/paths`, `crates/release_channel`, `crates/zed/Cargo.toml`, `crates/cli/Cargo.toml`, `crates/zed/resources/` | `cargo check -p zed` passes |
| 4 | Egress guard in `http_client`: refuse `zed.dev` and subdomains unless the request is marked user-initiated; log refusals | `crates/http_client` | unit tests (written first) pass |
| 5 | Cut Zed services: telemetry send, minidump upload and handler, auto update, sign-in and collab init, Zed-hosted AI, extension update check at start; mark extension catalogue requests user-initiated | `crates/client`, `crates/zed/src/{main,reliability}.rs`, `crates/auto_update`, `crates/extension_host` | `cargo check -p zed` passes |
| 6 | `atelier/rebrand.sh` for user-facing strings, command palette shows `atelier:` | script, `crates/command_palette` | script idempotent (second run changes nothing); check passes |
| 7 | Release build, `just install` to `~/.local/atelier.app`, `dev` opens Atelier, installer writes `~/.config/atelier` | `atelier/build/`, `atelier/bin/dev`, `atelier/lib/` | `atelier` launches from the app menu and the terminal |
| 8 | Audits: no `panicked` in 30 s; branding scan of binary strings; network audit with `strace -f -e trace=connect` (zero connections in normal use, only the catalogue when Extensions opens); `~/.config/zed` unchanged | `atelier/audit/` | all four audits pass |
