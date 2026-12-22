> [!IMPORTANT]
> Remove this line to confirm you've reviewed this PR before submitting.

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

[Latest release](https://github.com/WhiteMuush/Atelier/releases/latest) - [Build from source](#build-from-source-linux)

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
| Kubernetes  | Workloads, scale, set image, delete, tracked port-forwards, live manifests |
| Terraform   | State by module, stored plan, guarded apply, workspaces, `validate`         |
| Ansible     | Inventory by group, playbooks with a per-host recap, ad-hoc, SSH, lint      |
| Docker      | Containers (logs, shell, restart), compose, images, with Docker or Podman   |
| Helm        | Releases of the current cluster                                             |
| Security    | On-demand Trivy scan, findings open at their line                           |
| Agents      | The AI agent panel, with DevOps context and bundled skills                  |

<img src="atelier/assets/readme/demo-tools.webp" width="100%" alt="Opening the tools launcher and picking the Terraform panel, which lists the state by module" />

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
- Built in a [distrobox](https://distrobox.it) container, driven by `just`

## Getting started

### Prebuilt release (Linux x86_64)

Download the latest release into `~/.local/atelier.app` (needs `curl` and `zstd`):

```bash
curl -L https://github.com/WhiteMuush/Atelier/releases/latest/download/atelier-linux-x86_64.tar.zst | tar -I zstd -x -C ~/.local
```

Run the same command again to update.

<details>
<summary>First time only: add the atelier command and the app menu entry</summary>

```bash
mkdir -p ~/.local/bin ~/.local/share/applications
ln -sfn ~/.local/atelier.app/bin/atelier ~/.local/bin/atelier
curl -L https://raw.githubusercontent.com/WhiteMuush/Atelier/main/atelier/build/atelier.desktop.in \
  | sed -e "s|@BIN@|$HOME/.local/atelier.app/bin/atelier|g" \
        -e "s|@ICON@|$HOME/.local/atelier.app/share/icons/hicolor/512x512/apps/atelier.png|g" \
  > ~/.local/share/applications/dev.atelier.Atelier.desktop
```

</details>

### Build from source (Linux)

Atelier builds inside a [distrobox](https://distrobox.it) container, so nothing is layered onto your system.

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
under [Apache-2.0](LICENSE-APACHE) as marked in their crates.

Atelier is an independent editor built from the source code of the
[Zed](https://github.com/zed-industries/zed) code editor by Zed Industries,
Inc., whose copyright notices are kept. Zed is a trademark of Zed Industries;
Atelier is not affiliated with or endorsed by Zed Industries.
