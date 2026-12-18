<img src="atelier/assets/logo.svg" width="80" align="left" alt="Atelier logo" />

### Atelier

**Your DevOps workshop. Free, fast, and your code never leaves your machine.**

<br clear="all" />

Atelier is a free and open source code editor written in Rust, built for
DevOps and DevSecOps work. It gathers in one window what is usually spread
across a dozen tools: Kubernetes, CI/CD, git and forges, Terraform,
Ansible, containers and security scanning.

## Principles

- **Free software.** GPL-3.0-or-later. Use it, study it, change it, share
  it. Any shared modified version stays free.
- **Nothing leaves your machine without you.** No telemetry, no crash
  upload, no account, no background update check. AI is off until you
  turn it on and pick a provider.
- **DevOps first.** The DevOps panel and navigation bar are built in, not
  plugins.

## Build and install (Linux)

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

| Step | Status |
|---|---|
| Foundation: own identity, Zed services removed, audits | in progress |
| DevOps shell: navigation bar, tabbed DevOps panel | started |
| Kubernetes, CI/CD, git and forges, Terraform and Ansible, DevSecOps, containers | planned |

Design documents live in [`atelier/docs/specs`](atelier/docs/specs).

## Origin and license

Atelier is an independent editor built from the source code of the
[Zed](https://github.com/zed-industries/zed) code editor by Zed Industries,
Inc., whose copyright notices are kept. Zed is a
trademark of Zed Industries; Atelier is not affiliated with or endorsed by
Zed Industries.

Licensed under [GPL-3.0-or-later](LICENSE-GPL), with some components under
[Apache-2.0](LICENSE-APACHE) as marked in their crates.
