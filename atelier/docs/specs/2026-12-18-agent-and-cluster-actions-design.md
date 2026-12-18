# Agent context, DevOps skills and cluster actions

Date: 2026-12-18
Status: implemented on branch agent-devops

## Goal

The AI agent in Atelier (Claude Code through ACP first) knows it runs inside Atelier and uses the DevOps skills that ship with Atelier. Security findings and failing workloads go to the agent in one click, with everything needed to investigate. The Kubernetes, Helm and container tabs cover the daily actions with visible labels, and nothing changes a production cluster by accident.

## Scope

In scope:

1. Agent context at session start.
2. DevOps skills bundled with Atelier, enabled by a first-start question.
3. "Send to agent" on security findings, and an incident bundle for failing workloads.
4. Kubernetes actions through a labelled menu, and apply of the open manifest.
5. Full Helm lifecycle: dependencies, package, push, pull, deploy, values, upgrade, rollback, uninstall.
6. Container images: build, tag, push.
7. Production guard on every action that changes a cluster or a registry.

Out of scope: an MCP server, scaling replicas, the ideas in [`../ideas.md`](../ideas.md).

## 1. Agent context

When Atelier opens an agent session, it adds a short context text to the agent's instructions:

- the agent runs inside Atelier, a DevOps editor, and the panel tabs it has (CI, containers, Kubernetes, Helm, Terraform, Security);
- the tools found on the machine (kubectl, helm, terraform, trivy, docker or podman);
- the project state: Kubernetes context and selected namespace, Helm chart present, CI provider;
- when skills are enabled, the skills index (section 2).

Transport: the standard ACP `systemPrompt` field of `session/new`, mode `append`, sent only to agents that advertise `sessionCapabilities.systemPrompt` (the Claude adapter does, checked on version 0.118.1). The editor exposes a `SessionInstructions` global in `agent_servers`; the DevOps panel provides it.

The text is built by one pure function (`agent_context(&Snapshot, &Settings) -> String`), unit tested.

## 2. Bundled DevOps skills

- The 17 DevOps skills live in `atelier/skills/<name>/` (Markdown, with their reference files): ansible-playbook-builder, argocd-guide, azure-cloud-advisor, bash-script-builder, building-obsidian-doc-vault, docker-guide, docker-swarm-guide, drawing-architecture-diagrams, github-actions-expert, gitlab-ci-guide, helm-chart-builder, logging-setup, makefile-builder, metrics-setup, prometheus-grafana-setup, terraform-guide, tracing-setup.
- `install-editor.sh` copies them to `~/.local/atelier.app/share/atelier/skills`, so they are in every release archive.
- They are plain files. Nothing is written to `~/.claude` or to the user's projects; the agent only learns about them from the Atelier context, so outside Atelier it never sees them.
- The context lists each skill as `name: description (path to SKILL.md)`, read from the front matter, with the skills matching the project's files first (`.tf` → terraform-guide, `Chart.yaml` → helm-chart-builder, `.gitlab-ci.yml` → gitlab-ci-guide, `Dockerfile` → docker-guide, and so on). The agent reads a skill only when the task needs it.
- At first start, Atelier asks once: "Give the AI agent Atelier's DevOps skills?" The answer is saved in Atelier's key-value store; the command "atelier dashboard: toggle agent skills" changes it.

## 3. Send to agent

- Each security finding gets "Send to agent". Each workload that is not ready gets "Ask the agent why".
- The action opens a new thread in the agent panel (`new_agent_thread_with_external_source_prompt`) with a prompt built by a pure function:
  - finding: file and line, rule or CVE, severity, installed and fixed versions, the instruction "propose a fix";
  - workload (incident bundle): context, namespace, kind and name, ready count, the last 100 log lines of each failing pod (and of its previous container when it restarted), the recent events, the describe output, the image running, the Helm release and revision when there is one, the current commit of the project, and the instruction "find why it is not ready and propose a fix". Atelier gathers these with kubectl before opening the thread; a part that fails is replaced by its error message.
- The thread is not sent automatically: the user reads it and presses Enter.

## 4. Kubernetes actions

- Every workload row gets an always visible "⋯" button with labelled entries: Follow logs, Describe, Events, Shell in a pod, Port-forward, Rollout restart, Ask the agent why.
- Describe, events, exec and port-forward open in the terminal, like logs today. Exec runs `kubectl exec -it <kind>/<name> -- sh`. Port-forward uses the first container port of the workload (read by the probe); a workload without a declared port does not show the entry.
- Rollout restart moves into the menu and goes through the production guard.
- Apply: when the open file is YAML, the Kubernetes tab shows "Apply this file". It runs `kubectl diff -f` in the terminal, then `kubectl apply -f` after confirmation.

## 5. Helm

The project's chart (when `Chart.yaml` is found):

- Lint (exists).
- Update dependencies (`helm dependency update`), shown when `Chart.yaml` declares dependencies.
- Package (`helm package`), to the chart's folder.
- Push (`helm package . && helm push <tgz> oci://<registry>`). The registry is asked the first time and remembered by Atelier per project in its own key-value store, never written to the project. When the push fails, the terminal shows the `helm registry login <registry>` command to run.
- Deploy (`helm upgrade --install --create-namespace`): a modal asks for the release name (default: chart name), the namespace (default: the selected namespace) and the values file (default: `values.yaml`). It shows the exact command, then runs it in the terminal after "Deploy".

Installed releases, in each release's "⋯" menu:

- History and rollback (exist).
- Show applied values (`helm get values`), in a read-only buffer.
- Upgrade to another chart version: a modal with the chart reference and version.
- Uninstall: confirmation by typing the release name.

Pull: "Pull a chart" asks for an `oci://` or repository reference and a target folder, then runs `helm pull <ref> --untar --untardir <folder>`.

## 6. Container images

When the project has a `Dockerfile` (or `Containerfile`), the containers tab shows:

- Build: `<engine> build -t <image>:<short commit> .`, the image name asked the first time and remembered like the Helm registry.
- Push: `<engine> push <image>:<short commit>`, through the production guard when the registry name contains "prod".

## 7. Production guard

- A context is production when its name (Kubernetes context, namespace, registry, image) contains `prod`, `prd` or `live`.
- The current Kubernetes context is always shown in the panel header, in red when it is production.
- Every action that changes something (restart, apply, deploy, upgrade, rollback, uninstall, push) asks for confirmation. On production, the confirmation asks to type the context name.
- The agent context (section 1) states the rule: on a production context, the agent only reads, and changes need the user's explicit approval.

## Testing

- Unit tests for every pure builder: agent context, skills index and ordering, agent prompts and incident bundle, kubectl, helm and image commands, container port parsing, production detection.
- `just test`, `just clippy`, then a manual check on a real cluster before release.

## Delivery

One branch, three releases, each testable on its own:

1. Agent context and bundled skills (sections 1 and 2).
2. Production guard and send to agent with the incident bundle (sections 7 and 3).
3. Kubernetes actions and full Helm (sections 4 and 5).
4. Container images (section 6).

## 8. Pipeline diagram (added 2026-12-18)

- The CI tab shows as soon as the project has `.gitlab-ci.yml` or `.github/workflows/*.yml`, even without runs. Its "Pipeline" button (and the command "atelier dashboard: show pipeline") opens a floating window in the middle of the screen.
- The window draws the whole chain: one column per GitLab stage (or per `needs` depth on GitHub), one card per job (role icon, image, manual lock, environment in red for production), curved links (`needs`, or the whole previous stage).
- It plays the chain in a loop: each column lights up in turn, particles run along the links. Play, pause and replay buttons; hovering a job highlights its links; clicking opens the job at its line. The file is read again every 2 seconds.
- A DevSecOps audit lists 13 checks (lint, tests, SAST, secrets, dependencies, image scan, SBOM, signing, manual production gate, pinned images, no plaintext secret, artifact expiry, cancelled outdated runs). Missing jobs show as dashed ghost cards in the column where they belong.
- "Improve with the agent" sends the gaps and asks it to read the matching CI skill first; without a pipeline, "Create a pipeline with the agent" asks for a full DevSecOps chain.
- Later: live job states from `glab` and `gh`.
