# Agent context, DevOps skills and cluster actions

Date: 2026-12-18
Status: approved direction, awaiting spec review

## Goal

The AI agent in Atelier (Claude Code through ACP first) knows it runs inside Atelier and uses the DevOps skills that ship with Atelier. Security findings and failing workloads go to the agent in one click. The Kubernetes and Helm tabs offer the actions people need, with visible labels.

## Scope

In scope:

1. Agent context at session start.
2. DevOps skills bundled with Atelier, enabled by a first-start question.
3. "Send to agent" on security findings and on failing workloads.
4. Kubernetes actions: describe, events, exec, port-forward, through a labelled menu.
5. Helm: deploy the chart of the open project, with confirmation.

Out of scope: an MCP server, scaling replicas, editing cluster resources.

## 1. Agent context

When Atelier opens an agent session, it adds a short context text to the agent's instructions:

- the agent runs inside Atelier, a DevOps editor, and the panel tabs it has (CI, containers, Kubernetes, Helm, Terraform, Security);
- the tools found on the machine (kubectl, helm, terraform, trivy, docker or podman);
- the project state: Kubernetes context and selected namespace, Helm chart present, CI provider;
- when skills are enabled, the skills index (section 2).

Transport: the ACP `session/new` request, in the `_meta.systemPrompt.append` field the Claude adapter reads. **First task of the plan: confirm the adapter honours it.** If it does not, the context is prefixed to the first message of each new thread, in a collapsed block.

The text is built by one pure function (`agent_context(&Snapshot, &Settings) -> String`), unit tested.

## 2. Bundled DevOps skills

- The 17 DevOps skills live in `atelier/skills/<name>/` (Markdown, with their reference files): ansible-playbook-builder, argocd-guide, azure-cloud-advisor, bash-script-builder, building-obsidian-doc-vault, docker-guide, docker-swarm-guide, drawing-architecture-diagrams, github-actions-expert, gitlab-ci-guide, helm-chart-builder, logging-setup, makefile-builder, metrics-setup, prometheus-grafana-setup, terraform-guide, tracing-setup.
- `install-editor.sh` copies them to `~/.local/atelier.app/share/atelier/skills`, so they are in every release archive.
- They are plain files. Nothing is written to `~/.claude` or to the user's projects; the agent only learns about them from the Atelier context, so outside Atelier it never sees them.
- The context lists each skill as `name: description (path to SKILL.md)`, read from the front matter, with the skills matching the project's files first (`.tf` → terraform-guide, `Chart.yaml` → helm-chart-builder, `.gitlab-ci.yml` → gitlab-ci-guide, `Dockerfile` → docker-guide, and so on). The agent reads a skill only when the task needs it.
- Setting `atelier.agent_skills` (bool). At first start, Atelier asks once: "Give the AI agent Atelier's DevOps skills?" The answer is saved; it can be changed in settings.

## 3. Send to agent

- Each security finding gets "Send to agent". Each workload that is not ready gets "Ask the agent why".
- The action opens a new thread in the agent panel (`new_agent_thread_with_external_source_prompt`) with a prompt built by a pure function:
  - finding: file and line, rule or CVE, severity, installed and fixed versions, the instruction "propose a fix";
  - workload: context, namespace, kind and name, ready count, the instruction "find why it is not ready, using kubectl describe and events".
- The thread is not sent automatically: the user reads it and presses Enter.

## 4. Kubernetes actions

- Every workload row gets a "⋯" button, also opened by right click, with labelled entries: Follow logs, Describe, Events, Shell in a pod, Port-forward, Rollout restart, Ask the agent why.
- Describe, events, exec and port-forward open in the terminal, like logs today. Exec runs `kubectl exec -it <kind>/<name> -- sh`. Port-forward uses the first container port of the workload (read by the probe); a workload without a declared port does not show the entry.
- Rollout restart moves into the menu.

## 5. Helm deploy

- When the project has a chart, the Helm tab shows "Deploy chart".
- A small modal asks for the release name (default: chart name), the namespace (default: the selected namespace) and the values file (the chart's `values*.yaml` files).
- The modal shows the exact `helm upgrade --install` command and runs it in the terminal only after "Deploy" is clicked.

## Testing

- Unit tests for every pure builder: agent context, skills index and ordering, agent prompts, kubectl and helm commands, container port parsing.
- `just test`, `just clippy`, then a manual check on a real cluster before release.

## Delivery

One branch, three releases, each testable on its own:

1. Agent context and bundled skills (sections 1 and 2).
2. Send to agent (section 3).
3. Kubernetes and Helm actions (sections 4 and 5).
