<img src="https://cdn.simpleicons.org/zedindustries/084CCF" width="80" align="left" alt="" />

### DevZedOps

**A ready-to-use Zed setup for Dev and Ops work, installed with one command.**

<br clear="all" />

Zed is a fast, open source code editor written in Rust. This repository turns a fresh Zed into a DevOps workstation: Ansible, Terraform, Docker, Helm, Kubernetes, Go and Python, with linters wired in and errors shown inline.

## Quick install

```bash
curl -fsSL https://raw.githubusercontent.com/WhiteMuush/DevZedOps/main/install.sh | bash
```

Options go after `bash -s --`, for example a dry run:

```bash
curl -fsSL https://raw.githubusercontent.com/WhiteMuush/DevZedOps/main/install.sh | bash -s -- --dry-run
```

Prefer to read before running? Clone it instead:

```bash
git clone https://github.com/WhiteMuush/DevZedOps.git
cd DevZedOps
bash install.sh
```

Then open a project:

```bash
dev ~/projects/my-app   # opens that folder in Zed
dev                     # opens the root of the git repository you are in
```

Zed installs the extensions on its first start.

Want to see what would change first? Run `bash install.sh --dry-run`.

## What the installer does

1. **Installs Zed** with the official installer from zed.dev, into `~/.local`, if it is not there yet. Zed then keeps itself up to date.
2. **Writes the settings** to `~/.config/zed/settings.json`. An existing file is kept as `settings.json.bak.<date>` before being replaced.
3. **Adds the `dev` command** to `~/.local/bin`. A `dev` that already exists and is not this one is left alone.
4. **Installs the tools** the language servers call, with Homebrew, only when they are missing: `go`, `gopls`, `golangci-lint`, `ansible`, `ansible-lint`, `shellcheck`. Skip this step with `--no-tools`.

It is safe to run again: what is already in place is left alone, and the final recap shows `changed=0`.

```
TASK [tools : linters and toolchains on PATH] ************************
ok:        [go] /home/linuxbrew/.linuxbrew/bin/go
changed:   [gopls] installed with brew

PLAY RECAP ***********************************************************
devzedops  : ok=7   changed=1   skipped=0   failed=0
```

## What you get

| Area | How |
|---|---|
| Ansible | `ansible` extension, ansible-lint, playbooks and roles detected by path |
| Terraform | `terraform` extension (terraform-ls) |
| Docker | `dockerfile` and `docker-compose` extensions, `Containerfile` and `Dockerfile.*` recognised |
| Kubernetes | YAML schema validation for files under `k8s/` and `manifests/` |
| Helm | `helm` extension (helm-ls), chart templates and values detected by path |
| Go | gopls (built in) plus `golangci-lint` |
| Python | basedpyright and Ruff (built in), Ruff formats on save |
| Also | nginx, Makefile, TOML, `.env`, log files, git files |

Plus a few habits: autosave after one second, format on save, errors at the end of the line (like Error Lens), VS Code keybindings, Gruvbox theme following the system light or dark mode, and Claude Code available in the Agent panel.

## Contents

```
install.sh          # entry point
bin/
└── dev             # dev <folder>: open a project in Zed
lib/
├── output.sh       # TASK / PLAY RECAP console output
├── zed.sh          # Zed and its settings file
├── launcher.sh     # installs the dev command
└── tools.sh        # Homebrew tools
zed/
└── settings.json   # the configuration itself, commented
Makefile            # make install, make dry-run, make lint
```

## Customising

Everything lives in `zed/settings.json`, with comments. Edit it, then run `bash install.sh` again. To add an extension, put its id under `auto_install_extensions`: ids are listed on [zed.dev/extensions](https://zed.dev/extensions).

## Requirements

Linux or macOS, `curl`, and [Homebrew](https://brew.sh) for the tools step. Terraform itself is not installed (its license keeps it out of Homebrew core): get it from HashiCorp, or use OpenTofu.

## License

Apache-2.0
