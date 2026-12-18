# Atelier DevOps 2.0 — real interaction with the resources

Date: 2026-12-18
Status: published as GitHub issues (one per tool + a pilot issue with the common rules)

## Goal

The DevOps panel of Atelier stops being read-only lines: each tool tab shows the real state of the
resources and acts on them, without leaving the editor, behind the production guard. Five tools are
covered: Terraform, Ansible, Docker/Podman, Kubernetes, CI/CD.

## Hard constraint: stay as minimal as Zed

Atelier is a Zed fork and keeps its language: dense `ListItem` rows, actions in the "⋯" menus,
`FormModal` for input, one primary action per row, the terminal for interactive streams, color only
for state. Structured display always comes from machine-readable output (`-json`, plan JSON, API)
parsed by pure functions with real fixtures.

## The pilot issue

`Atelier DevOps 2.0 — interagir vraiment avec les ressources` fixes the common definition of done
(real parsing tested, clippy clean, no TODO, production guard, errors in the panel) and an explicit
anti-minimum rule: a button that only drops a command in the terminal is not an acceptable
implementation.

## The five issues

- **Terraform**: `state list` grouped by module/type, resource sheet, `plan -json` parsed
  (+N/~N/-N summary, per-resource lines, click opens the .tf), apply of the saved plan behind the
  production guard, `validate -json` with clickable errors, tofu everywhere.
- **Ansible**: new `Tool::Ansible` tab, inventory via `ansible-inventory --list` (groups, hosts),
  playbook run with a per-host recap in the panel, "Run playbook on this host…", SSH/ping/ad-hoc in
  the host menu, `ansible-lint --parseable` findings clickable, production guard.
- **Docker/Podman**: container menu (logs, shell, stop/start/restart, remove), images section
  (rmi/pull/prune), compose (up/down/logs) when a compose file exists, errors in the panel.
- **Kubernetes**: Scale…/Delete…/Set image… behind the guard, port-forwards tracked with a stop
  button, the open YAML manifest matched to its live resource (serde_yaml parsing, state in the
  panel).
- **CI/CD**: failed job log opened in a read-only Atelier buffer (jump to the first error), "Send
  to agent" reusing the incident-bundle pattern, "Rerun failed" (gh + glab), local lint
  (`glab ci lint`, `actionlint` when present).

## Out of scope

MCP servers, dashboards with cards, web UIs. Ideas not covered here stay in
[`../ideas.md`](../ideas.md).
