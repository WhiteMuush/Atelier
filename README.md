
<div align="center">

<h1><img src="atelier/assets/logo.svg" width="44" align="absmiddle" alt="" />&nbsp;Atelier</h1>

**Your DevOps workshop. Your code never leaves your machine.**

[![Release](https://img.shields.io/github/v/release/WhiteMuush/Atelier?label=release)](https://github.com/WhiteMuush/Atelier/releases/latest)
[![License](https://img.shields.io/badge/license-GPL--3.0--or--later-blue)](LICENSE-GPL)
![Rust](https://img.shields.io/badge/Rust-1.100-dea584?logo=rust&logoColor=white)
![GPUI](https://img.shields.io/badge/UI-GPUI-black)
![Linux](https://img.shields.io/badge/platform-Linux%20x86__64-fcc624?logo=linux&logoColor=black)
![Telemetry](https://img.shields.io/badge/telemetry-none-2ea44f)

</div>

[Latest release](https://github.com/WhiteMuush/Atelier/releases/latest) - [Install](#install-linux-x86_64) - [Update](#update)

A DevOps engineer keeps a dozen windows open: the editor, a terminal per
cluster, the CI page, the cloud console, a Terraform plan scrolling somewhere.
The state of the project is spread across all of them.

Atelier is a code editor written in Rust that brings that state back next to
the code. Kubernetes, CI/CD, git and forges, Terraform, Ansible, containers and
security scanning live in a DevOps panel built into the editor, and every
action on a shared environment goes through a production guard.

<img src="atelier/assets/readme/demo-map.webp" width="100%" alt="Opening the map of the demo project, dragging across the diagram and selecting the image card" />

## Status

Atelier is young and moves fast. The current version and its changes are on
the [Releases page](https://github.com/WhiteMuush/Atelier/releases). Design
documents live in [`atelier/docs/specs`](atelier/docs/specs).

## Features

### Map

- The whole DevOps chain of the project as one diagram: pipeline, built image,
  Ansible playbooks, Terraform state and servers
- Each card says what is in place, what to fix, what is worth adding and what
  could be removed
- Click a card to open it in the editor or hand it to the agent

### CI/CD pipeline

- The workflow drawn as an animated diagram, simulated step by step or fed
  with the live state from `gh` and `glab`
- A DevSecOps audit beside it: SAST, secret detection, dependency and image
  scans, SBOM, image signing, production gate
- Failed job logs open in the editor at the first error, with rerun and local
  lint (`glab ci lint`, `actionlint`)

<img src="atelier/assets/readme/demo-pipeline.webp" width="100%" alt="Opening the CI/CD pipeline diagram from a GitHub Actions workflow, with the simulation running and the DevSecOps audit on the side" />

### DevOps panel

One launcher (`Ctrl+Alt+O`) opens every tool. Each tab shows the real state
of the resources and acts on them:

| Tab         | What it does                                                                |
| ----------- | --------------------------------------------------------------------------- |
| Kubernetes  | Workloads, resources and suggestions, scale, port-forwards, live manifests   |
| Terraform   | State by module, stored plan, guarded apply, workspaces, `validate`         |
| Ansible     | Inventory by group, playbooks with a per-host recap, ad-hoc, SSH, lint      |
| Docker      | Containers (logs, shell, restart), compose, images, with Docker or Podman   |
| Helm        | Releases of the current cluster                                             |
| Security    | On-demand Trivy scan, findings open at their line                           |
| Agents      | The AI agent panel, with DevOps context and bundled skills                  |

<img src="atelier/assets/readme/demo-tools.webp" width="100%" alt="Opening the tools launcher and picking the Terraform panel, which lists the state by module" />

### Cluster resources

"Resources" in the Kubernetes tab (or the command "atelier dashboard: show
cluster") opens what the cluster has and what could be better:

- CPU and memory of every node and application: what is reserved, what is used
- Pods with their restarts, scheduled jobs, autoscalers and volumes
- Suggestions from written rules, each with its reason: what is broken, what is
  fragile, what is unsafe, what is wasted
- One click to open the manifest, or to hand the suggestion to the agent

It only reads. The real use needs
[metrics-server](https://github.com/kubernetes-sigs/metrics-server) in the
cluster, and an account limited to one namespace sees that namespace.

### Production guard

A cluster, namespace, registry or host whose name contains `prod`, `prd` or
`live` is treated as production: applying a plan, scaling, deleting or running
a playbook there asks you to type its name first.

## Privacy model

Atelier makes no request you did not ask for: no telemetry, no crash upload,
no account, no background update check. The AI agent is off until you turn it
on and pick a provider. Your code and your cluster credentials stay on your
machine.

## Tech stack

- Rust 1.100, built from the source of the [Zed](https://github.com/zed-industries/zed) editor
- GPUI, Zed's GPU-accelerated UI framework
- The tools' own machine-readable output (`terraform -json`,
  `ansible-inventory --list`, `kubectl`, `gh`, `glab`) parsed by tested pure
  functions
- Releases built and published by [GitHub Actions](.github/workflows/atelier_release.yml);
  local builds run in a [distrobox](https://distrobox.it) container, driven by `just`

## Getting started

### Install (Linux x86_64)

Nothing to compile: GitHub builds every release. This command needs `curl` and
`zstd`, no root access, and also works to repair or update an installation:

```bash
curl -fsSL https://raw.githubusercontent.com/WhiteMuush/Atelier/main/atelier/bin/atelier-update | bash
```

It installs the latest release in `~/.local/atelier.app`, adds the `atelier`
and `atelier-update` commands to `~/.local/bin`, and the entry in the app menu.

Works on distributions with glibc 2.35 or newer: Ubuntu 22.04, Debian 12,
Fedora 36 and later.

### Update

```bash
atelier-update
```

Or click **Update** in the launcher (`Ctrl+Alt+O`). Then close Atelier and
open it again.

| Command                     | What it does                                                 |
| --------------------------- | ------------------------------------------------------------ |
| `atelier-update`            | Downloads the latest release, verifies it and installs it    |
| `atelier-update --check`    | Only says which version is installed and which one is available |
| `atelier-update --rollback` | Returns to the version active before the last update         |

- The download is checked against its SHA-256, and the new version must start
  before it replaces the current one.
- The two versions are swapped in one step: if anything fails, the current
  version stays as it is.
- The previous version is kept in `~/.local/atelier.app.previous`.
- Nothing runs in the background: Atelier only looks for an update when you ask.

<details>
<summary>Install by hand, without the script</summary>

```bash
curl -L https://github.com/WhiteMuush/Atelier/releases/latest/download/atelier-linux-x86_64.tar.zst | tar -I zstd -x -C ~/.local
mkdir -p ~/.local/bin
ln -sfn ~/.local/atelier.app/bin/atelier ~/.local/bin/atelier
```

</details>

### Build from source (optional)

Only needed to work on Atelier itself. The build takes about an hour the first
time and a lot of memory. It runs inside a [distrobox](https://distrobox.it)
container, so nothing is layered onto your system.

```bash
git clone https://github.com/WhiteMuush/Atelier.git
cd Atelier
just deps      # once: build container and its packages
just install   # release build, then ~/.local/atelier.app and the `atelier` command
just setup     # optional: DevOps settings, extensions list, CLI tools
```

Open a project with `atelier .`, or with `dev`, which opens the root of the git repository you are in.

## Contributing

Contributions are welcome. Read [CONTRIBUTING.md](CONTRIBUTING.md) and the
[code of conduct](CODE_OF_CONDUCT.md) first.

## License

Free software under [GPL-3.0-or-later](LICENSE-GPL), with some components
under [Apache-2.0](LICENSE-APACHE) as marked in their crates. Every release
contains these texts and the licenses of its libraries, in
`~/.local/atelier.app/share/atelier/licenses`.

Atelier is an independent editor built from the source code of the
[Zed](https://github.com/zed-industries/zed) code editor by Zed Industries,
Inc., whose copyright notices are kept. Zed is a trademark of Zed Industries;
Atelier is not affiliated with or endorsed by Zed Industries.
