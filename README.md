<p align="center">
  <img src="atelier/assets/readme/hero.svg" width="100%" alt="Atelier, your DevOps workshop. Free, fast, and your code never leaves your machine." />
</p>

<p align="center">
  <a href="LICENSE-GPL"><img src="https://img.shields.io/badge/license-GPL--3.0--or--later-2E2E33?style=flat-square&labelColor=0B0B0D" alt="License GPL-3.0-or-later" /></a>
  <img src="https://img.shields.io/badge/written_in-Rust-2E2E33?style=flat-square&labelColor=0B0B0D" alt="Written in Rust" />
  <img src="https://img.shields.io/badge/platform-Linux_x86__64-2E2E33?style=flat-square&labelColor=0B0B0D" alt="Linux x86_64" />
</p>

<p align="center">
  A free and open source code editor written in Rust, built for DevOps and DevSecOps.<br />
  Kubernetes, CI/CD, git and forges, Terraform, Ansible, containers and security scanning,<br />
  gathered in one window instead of a dozen tools.
</p>

<br />

<p align="center">
  <img src="atelier/assets/readme/pillars.svg" width="100%" alt="Free software: GPL-3.0-or-later. Stays on your machine: no telemetry, no account, no update ping, AI off until you pick a provider. DevOps first: the DevOps panel and navigation bar are built in, not plugins." />
</p>

<br />

## See it in action

**The map.** The whole DevOps chain of your project as one diagram: pipeline, image, Ansible, Terraform state and servers. Drag to move around, click a card to see what to fix, add or remove.

<p align="center">
  <img src="atelier/assets/readme/demo-map.webp" width="100%" alt="Opening the map of the demo project, dragging across the diagram and selecting the image card" />
</p>

**The pipeline.** Your CI/CD workflow drawn and simulated step by step, next to a DevSecOps audit that lists the missing scans.

<p align="center">
  <img src="atelier/assets/readme/demo-pipeline.webp" width="100%" alt="Opening the CI/CD pipeline diagram from a GitHub Actions workflow, with the simulation running and the DevSecOps audit on the side" />
</p>

**The tools.** One button opens every DevOps panel: CI, Docker, Helm, Terraform, Ansible, Security and Agents.

<p align="center">
  <img src="atelier/assets/readme/demo-tools.webp" width="100%" alt="Opening the tools launcher and picking the Terraform panel, which lists the state by module" />
</p>

<sub>Recorded on the demo project with the default theme.</sub>

## Install a prebuilt release (Linux x86_64)

Download the latest release into `~/.local/atelier.app` (needs `curl` and
`zstd`):

```bash
curl -L https://github.com/WhiteMuush/Atelier/releases/latest/download/atelier-linux-x86_64.tar.zst | tar -I zstd -x -C ~/.local
```

Run the same command again to update.

<details>
<summary>First time: add the <code>atelier</code> command and the app menu entry</summary>

```bash
mkdir -p ~/.local/bin ~/.local/share/applications
ln -sfn ~/.local/atelier.app/bin/atelier ~/.local/bin/atelier
curl -L https://raw.githubusercontent.com/WhiteMuush/Atelier/main/atelier/build/atelier.desktop.in \
  | sed -e "s|@BIN@|$HOME/.local/atelier.app/bin/atelier|g" \
        -e "s|@ICON@|$HOME/.local/atelier.app/share/icons/hicolor/512x512/apps/atelier.png|g" \
  > ~/.local/share/applications/dev.atelier.Atelier.desktop
```

</details>

## Build and install from source (Linux)

Atelier builds inside a [distrobox](https://distrobox.it) container, so
nothing is layered onto your system.

```bash
git clone https://github.com/WhiteMuush/Atelier.git
cd Atelier
just deps      # once: build container and its packages
just install   # release build, then ~/.local/atelier.app and the `atelier` command
just setup     # optional: DevOps settings, extensions list, CLI tools
```

Open a project with `atelier .`, or with `dev`, which opens the root of the
git repository you are in.

## Roadmap

<p align="center">
  <img src="atelier/assets/readme/roadmap.svg" width="100%" alt="Roadmap. Foundation, in progress: own identity, Zed services removed, audits. DevOps shell, started: navigation bar, tabbed DevOps panel. DevOps tooling, planned: Kubernetes, CI/CD, forges, Terraform, Ansible, DevSecOps, containers." />
</p>

Design documents live in [`atelier/docs/specs`](atelier/docs/specs).

## Origin and license

Atelier is an independent editor built from the source code of the
[Zed](https://github.com/zed-industries/zed) code editor by Zed Industries,
Inc., whose copyright notices are kept. Zed is a
trademark of Zed Industries; Atelier is not affiliated with or endorsed by
Zed Industries.

Licensed under [GPL-3.0-or-later](LICENSE-GPL), with some components under
[Apache-2.0](LICENSE-APACHE) as marked in their crates.
