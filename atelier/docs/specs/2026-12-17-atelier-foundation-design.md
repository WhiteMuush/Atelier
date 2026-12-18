# Atelier: vision and foundation

Date: 2026-12-17
Status: design approved by the owner on 2026-12-17.

## Vision

Atelier is a free, open source, lightweight code editor written in Rust,
built for DevOps and DevSecOps work. It brings into one place what a
DevOps engineer otherwise spreads across a dozen tools: Kubernetes, CI/CD,
git and forges, Terraform, Ansible, containers and security scanning.

It is an independent editor built from the Zed source code, rebranded, with every Zed Industries
service removed, and with DevOps modules built in.

### Principles

1. **Free software.** Atelier is licensed GPL-3.0-or-later, like the Zed
   code it derives from. Anyone may use, study, modify and redistribute it;
   any distributed modified version must stay free, with its source.
2. **Nothing leaves the machine without an explicit action.** No telemetry,
   no crash upload, no account, no background update check. A user's code
   stays on their machine. Network traffic only happens when the user acts
   (install an extension, push, run kubectl) or turns a feature on (an AI
   provider). This is proven by a test, not just promised.
3. **No Zed branding.** Zed is a trademark of Zed Industries; the GPL grants
   no trademark rights. Atelier has its own name, icon and identifiers.
   Copyright notices of the original code are kept, as the GPL requires.
4. **DevOps first.** The modules below are the point of the project, not
   add-ons.

### Roadmap

Each step ships something usable and gets its own spec and plan.

| Step | Content |
|---|---|
| 0. Foundation | This document: source layout, rebranding, Zed services removed, build and install on Linux. |
| 1. DevOps shell | Navigation bar and panel framework (started in `editor/atelier_dashboard`, see `2026-12-17-unified-nav-bar-design.md`). |
| 2. Kubernetes | Cluster explorer, live logs, exec into a pod, port-forward, scale and restart, with confirmation before any change. |
| 3. CI/CD | GitLab and GitHub pipelines, job logs, retry, cancel, trigger. |
| 4. Git and forges | Zed's git panel plus an overview of maintained repositories: merge requests, pull requests, issues. |
| 5. Infrastructure as code | Terraform (readable plan, apply, state, drift) and Ansible (inventory, playbooks, per-host results). |
| 6. DevSecOps | Security panel orchestrating trivy, gitleaks, semgrep, osv-scanner, shellcheck, hadolint; findings shown inline in the code. |
| 7. Containers | Docker and Podman, Compose, logs. |

## Step 0: foundation

### 1. Repository layout

The `Atelier` repository becomes the editor.

- `main` is built on Zed's full git history. A remote `upstream` points to
  `https://github.com/zed-industries/zed`. Once a month, the latest Zed
  stable tag is merged into `main`.
- The first base is the Zed commit already pinned by `editor/build.sh`
  (`71f1c50f1c1986e252728e8a2151b97be1a2dd68`), so the existing dashboard
  crate builds unchanged.
- Atelier's own code lives in its own places, to keep merges small:
  - `crates/atelier_*`: Atelier crates. `editor/atelier_dashboard` moves to
    `crates/atelier_dashboard`, and `editor/zed.patch` is applied as a
    normal commit.
  - `atelier/`: branding assets, rebrand script, installer, default
    settings, Atelier documentation and specs.
- Changes to Zed's own files are kept to the minimum and grouped in
  clearly named commits, so each upstream merge is easy to review.
- The previous Atelier content (installer, `dev` command, settings) moves
  under `atelier/`. Its history is kept by merging the old `main` into the
  new one.
- The repository is licensed GPL-3.0-or-later. Zed's `LICENSE-GPL` and
  `LICENSE-APACHE` stay; the old top-level Apache-2.0 `LICENSE` of the
  installer is replaced.

### 2. Rebranding

Two layers.

**Identity, edited by hand** (a handful of files):

| Item | Zed | Atelier |
|---|---|---|
| Display name | `Zed` (`paths::APP_NAME`, `ReleaseChannel::display_name`) | `Atelier` |
| App id (Linux) | `dev.zed.Zed` | `dev.atelier.Atelier` |
| App id (macOS, Windows) | `dev.zed.Zed`, `ZedIndustries.Zed` | `dev.atelier.Atelier`, `Atelier.Atelier` |
| Binaries | `zed`, `cli` | `atelier` (CLI), `atelier-editor` |
| Config dir | `~/.config/zed` | `~/.config/atelier` |
| Data dir | `~/.local/share/zed` | `~/.local/share/atelier` |
| Icons | `crates/zed/resources/app-icon*.png` | generated from `atelier/assets/logo.svg` |
| Desktop entry | `zed.desktop.in` | `atelier.desktop.in` |

Atelier and Zed use different directories, so both can be installed side
by side without touching each other's settings.

Projects keep their `.zed/` folder (`.zed/settings.json`, `.zed/tasks.json`):
many repositories commit one, and the name never shows in the UI.

**Displayed text, by script.** About 470 string literals across 156 files
contain the word Zed. `atelier/rebrand.sh` replaces it with Atelier in
user-facing strings only. It never touches:

- URLs and host names, identifiers, settings keys, file names;
- action namespaces (`zed::OpenSettings`): renaming them would break every
  keymap; the command palette label is mapped to `atelier:` at display time
  instead;
- test fixtures.

The script is idempotent and runs after every upstream merge. Upstream
changes those strings regularly; re-running a script costs a second,
re-editing 470 strings by hand does not scale.

Links to Zed's documentation (`zed.dev/docs/...`) are kept where they are
the only documentation for a feature, and labelled as Zed documentation.
Atelier documentation replaces them over time.

### 3. Zed Industries services removed

Defence in depth: each service is cut where it sends data, a central guard
blocks anything missed, and a test proves the result.

**Cut at the source:**

| Service | Where | Change |
|---|---|---|
| Telemetry | `crates/client/src/telemetry.rs` (`flush_events_inner` posts to `/telemetry/events`) | events are dropped, never queued or sent; the telemetry settings are hidden |
| Crash reports | `crates/zed/src/reliability.rs` (`upload_previous_minidumps`, `upload_minidump`, `upload_build_timings`), crash handler install in `main.rs` | no upload; minidumps are not written |
| Auto update | `crates/auto_update` (`init`, `poll`) | no background check; the update UI is removed. Atelier updates come later from Atelier's own releases, on demand only |
| Account, collaboration | `client::init` sign-in, `collab_ui::init`, `cloud_api_client` | not initialised, sign-in and collaboration UI hidden |
| Zed-hosted AI | `language_models_cloud`, edit predictions served by Zed | provider and its UI removed |
| Extension update check | `extension_host` (`fetch_extensions_with_update_available`, `/extensions/updates`) at start | no automatic check; checked only when the Extensions page is opened |

**Kept, because the user starts it and no code is sent:**

| Feature | Behaviour |
|---|---|
| Extension catalogue | contacted only when the Extensions page is opened or an extension is installed |
| Language server downloads | downloaded from GitHub or npm when a language is first used; a setting turns this off |
| AI agent panel (Claude Code and others) | silent by default: nothing is sent until the user configures an agent or provider, knowing their code then goes to that provider. `disable_ai` stays false by default because it saturates: a true default could never be turned off |
| DevOps tools | git, kubectl, glab, gh, terraform talk to the user's own servers, when the user acts |

**Central guard.** The editor's HTTP client (`crates/reqwest_client`, the
implementation behind the external `http_client` trait) refuses any request
to Zed Industries hosts (`zed.dev` and its subdomains), except the extension
catalogue (`api.zed.dev/extensions...`). The automatic extension update
check is cut at its source, so the catalogue is only reached when the user
opens the Extensions page or installs an extension. A
request refused by the guard is logged with its URL, so a new call added
by a future Zed version shows up in the log instead of leaving silently.

### 4. Build and install on Linux

- Build inside a distrobox Fedora container, never by layering packages
  onto an atomic host image. `atelier/build/deps.sh` installs the build
  dependencies in the container.
- `just build` compiles the release editor (`nice`, capped jobs: one rustc
  per core with thin LTO exhausts 16 GB of RAM).
- `just install` puts the bundle in `~/.local/atelier.app`, links
  `~/.local/bin/atelier`, installs the desktop entry and icons.
- The `dev` command opens projects in Atelier, falling back to Zed only if
  Atelier is not installed.
- The existing installer (settings, extensions list, DevOps tools) keeps
  working and targets `~/.config/atelier`.

### 5. Verification

Before the foundation is handed over:

1. `cargo check`, the existing `atelier_dashboard` tests and clippy pass.
2. The release build starts and runs 30 seconds with no `panicked` in its
   log.
3. **Branding audit:** a script scans the built binary's strings and the
   UI text sources; no user-facing "Zed" remains outside the documented
   exceptions (action namespaces in keymaps, Zed documentation links,
   copyright notices).
4. **Network audit:** Atelier is started with a fresh config and used
   (open a project, edit, save, open settings, open the terminal) while
   every outgoing connection is recorded. Expected: zero connections. Then
   the Extensions page is opened: connections go only to the extension
   catalogue.
5. Zed's own config (`~/.config/zed`) is unchanged after running Atelier.

### Out of scope for step 0

- Atelier's own release pipeline and update channel.
- macOS and Windows builds (identifiers are set so they can come later).
- Atelier documentation site.
- An Atelier-hosted extension catalogue.
