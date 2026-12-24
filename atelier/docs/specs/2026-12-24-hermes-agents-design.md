# Hermes: a DevOps master agent, and a map that shows its work

Date: 2026-12-24
Status: draft, awaiting the owner's review

## Goal

The user gives one mission to Hermes, for example "the shop deployment fails, find why and secure
the pipeline". Hermes splits it between specialists. The agent map shows, live, who does what, on
which resource, and what needs the user.

Two priorities, in this order:

1. **See what happens.** At any moment the map answers four questions without a click: what is the
   mission, who is working, on what, and what waits for me.
2. **Know DevOps and DevSecOps.** Hermes and its specialists work from Atelier's own guides, and
   check their answers with the real tools. They refuse work that is not DevOps.

Hermes is [Hermes Agent](https://github.com/NousResearch/hermes-agent) by Nous Research, MIT
licensed. Atelier does not ship it: the user installs it and picks the model, local or hosted.

## What was checked

Read in the source of Hermes 1.0.6 (commit 82c4cc63) and of Atelier (bfd6478). Nothing was run.

| Question | Answer |
|---|---|
| Can Atelier talk to Hermes? | Yes. `hermes acp` speaks the protocol Atelier already uses for Claude Code. |
| Can Atelier show subagents? | Partly. It receives ACP `subagent_update` and links each child to its parent, but the agent map draws one card per root session. |
| Does Hermes announce its subagents over ACP? | **No.** Its adapter shows `delegate_task` as one tool call. The events exist inside Hermes. |
| Does Hermes get Atelier's DevOps context? | **No.** Atelier sends it only to agents that advertise `sessionCapabilities.systemPrompt`. The Hermes adapter does not. |
| Can Hermes have specialists? | Yes. With the `profile_routes` delegation backend, a subagent runs as a Hermes profile with its own instructions, skills and model. |
| Can a command be stopped before it runs? | Yes. A Hermes plugin can block a tool call, or ask for approval, with `pre_tool_call`. |

The two "No" are the core of this work. A small Hermes plugin, written and shipped by Atelier,
solves both without a fork of Hermes.

## 1. The map

The agents side of the map gets a mission view. Sessions without subagents keep the cards of today.

### Layout

- **Hermes at the top:** the mission in one sentence, its plan with the steps done, the elapsed time.
- **Specialists below**, one card each, linked to the agent that started them.
- **Resources at the bottom:** the cluster, pipeline, chart or files each specialist works on. Red
  when it is production, by the rule of `production.rs`.
- **Side panel:** the selected agent, with its task, its commands in order, its result and the proof.

### A specialist card

| Line | Content | Example |
|---|---|---|
| 1 | Domain logo, name, state | Kubernetes, working |
| 2 | The task Hermes gave it | Find why `api` restarts |
| 3 | What it does now | `kubectl logs api-7d9 --previous` |
| 4 | Time, number of actions, checks passed | 1 min 20, 6 actions, 2/2 checks |

### States and motion

The states are those of `agent_map::State`, with one more, **blocked**: the guard refused a command.

| State | Card | Link |
|---|---|---|
| Working | accent | particles move from Hermes to the agent |
| Waiting for you | orange, sorted first | orange, still |
| Blocked by the guard | red, with the command | red, still |
| Failed | red, with the reason | red, still |
| Done | muted, with its result in one line | one pulse back to Hermes, then still |

- Color is never alone: each state also has its label and icon.
- Movement means work is going on. Nothing moves when nobody works, and nothing moves when the
  system asks for reduced motion.
- The drawing reuses the pipeline diagram: curved links, particles, pan and zoom.
- The map refreshes at most every 150 ms, as today. An event never waits for the 15 second refresh
  of the DevOps panel.

### What needs the user

One line stays at the top of the map: `1 waiting for you · 3 working · 1 blocked`. A click selects
the first agent concerned. The answer is given there, with the exact command on screen.

### After the mission

The mission stays readable: result, commands run, files changed, checks passed. The first version
has no replay.

### Edge cases

- More than eight specialists: the finished ones fold into one card, "5 done".
- Subagents of subagents: one more level, no deeper. The first version keeps Hermes' default depth.
- Hermes stops or the connection drops: running cards become "unknown", never "done".
- Hermes is missing: the view says so, with the link to its install guide. No automatic install.

## 2. The knowledge

A name and a prompt do not make an expert. The knowledge has four layers.

### Specialists

Atelier writes one Hermes profile for the master and one per specialist, after the user agrees.
Their names start with `atelier-`. The user's own profiles are never touched.

| Agent | Works on | Guides |
|---|---|---|
| Hermes (master) | Splits, checks, sums up. Does not change files itself | the index of all guides |
| Kubernetes | Workloads, Helm, Argo CD | helm-chart-builder, argocd-guide, **kubernetes-guide** |
| Pipeline | GitLab CI, GitHub Actions | gitlab-ci-guide, github-actions-expert |
| Infrastructure | Terraform, Ansible, Azure | terraform-guide, ansible-playbook-builder, azure-cloud-advisor |
| Containers | Images, Compose, Swarm | docker-guide, docker-swarm-guide |
| Security | Scans, secrets, supply chain, policies | **the DevSecOps guides below** |
| Observability | Metrics, logs, traces | metrics-setup, logging-setup, tracing-setup, prometheus-grafana-setup |

Bold: guides that do not exist yet.

### Missing guides

The 17 bundled skills are strong on DevOps and thin on DevSecOps. No guide mentions semgrep,
osv-scanner, hadolint, Kyverno, Falco or SLSA, and none is about Kubernetes itself. To write:

1. `kubernetes-guide`: workloads, probes, limits, network, and a method for each common failure.
2. `devsecops-pipeline`: SAST, secrets, dependencies, images, and what blocks a merge.
3. `secrets-management`: detect, revoke, rotate, then sops or a vault.
4. `supply-chain-security`: SBOM, signing, provenance, pinned versions.
5. `kubernetes-hardening`: RBAC, Pod Security, network policies, Kyverno, runtime detection.

Each guide cites its sources (official documentation, CIS, OWASP, NIST) with the date it was
checked. A guide without sources is not merged.

### The state of the project

The plugin gives Hermes the text of `agent_context::instructions`: tools installed, Kubernetes
context, CI, chart, production rule. It is the text Claude Code already gets, so both know the same.

### Proof

A specialist does not say "fixed" without proof. It runs the check of its domain, and the card shows
it: `terraform validate`, `kubectl apply --dry-run=server`, `helm lint`, `actionlint`, `hadolint`,
`trivy`. When the tool is missing, the card says "not checked".

### DevOps only

The master's instructions limit it to DevOps, DevSecOps and the code of the project. It answers
anything else with one sentence and no work. This is an instruction to a model, not a lock.

### Measure it

"The great expert" must be a number. An exam of 50 cases with known answers, in
`atelier/evals/devops`: broken manifests, failed CI logs, unsafe Dockerfiles, Terraform mistakes,
leaked secrets, and 5 questions outside DevOps that it must refuse. Each model gets a score before
Atelier recommends it. The first run sets the baseline.

## 3. Safety

Today the production guard protects Atelier's buttons. It does not see the commands an agent types.
With several agents at once, that gap must close first.

- **The guard moves into the plugin.** `pre_tool_call` reads each command before it runs, with the
  rules of `production.rs`. If the plugin fails or times out, the command is refused.
- **On production, specialists only read.** A change goes back to Hermes, which asks the user with
  the exact command.
- **Automatic approval of subagents stays off** (`delegation.subagent_auto_approve: false`).
- **Secrets:** the plugin hides known secret formats before an event reaches the map or the disk.
- **Limits:** three specialists at once by default. A Stop button ends the whole mission.
- **Limit of the guard:** it reads the text of commands. A script that calls `kubectl` inside can
  escape it. The real protection stays a Kubernetes account without write access to production.
- **Privacy:** with a hosted model, the code goes to that provider. The view names the model and
  says "local" or "hosted".

## 4. How it fits together

```
user -> Atelier -- ACP --> hermes acp -> Hermes -> specialists
           ^                                |
           +---- events of the plugin <-----+
```

- **The plugin** (Python, in `atelier/hermes/`) uses the public hooks `subagent_start`,
  `subagent_stop`, `pre_tool_call` and `post_tool_call`. It writes one JSON line per event in the
  folder of the `atelier-` profile.
- **Why a file:** Hermes can run the session in its gateway, outside the process Atelier starts. A
  variable or a pipe given to `hermes acp` may not reach the plugin.
- **Atelier** reads the file in `crates/atelier_dashboard/src/hermes.rs`. Pure functions turn the
  events into a tree, tested on recorded events.
- **Later:** propose `subagent_update` to the Hermes project. Atelier already understands it, so the
  file could go.

## 5. Delivery

Each step is usable alone and stops for the owner's review.

| Step | Content | Done when |
|---|---|---|
| 0. Trial | Real Hermes in Atelier, a bare plugin, no interface | Two specialists run, their events are recorded, and one forbidden command is refused |
| 1. Map | Mission view from recorded, then live, events | The four questions of the goal are answered without a click |
| 2. Guard | Production rules and secrets in the plugin | Each rule has a test, and a plugin failure refuses the command |
| 3. Knowledge | Specialists, five guides, the exam | The exam has a baseline score for at least one local and one hosted model |
| 4. Other agents | Claude Code and Codex under Hermes | Has its own spec |

Step 0 can stop the project: if the events cannot be tied to the right session, the visual falls
back to what Hermes shows in its `delegate_task` call, and this spec must change. Until step 2 is
done, Hermes is only used on projects without access to production.

## Out of scope

Training a model, shipping Hermes with Atelier, missions that run while Atelier is closed, talking
to a specialist directly.

## Open questions

1. Which model for the master, and which for the specialists?
2. Three specialists at once, or more?
3. Which domain first? This spec proposes Security with Pipeline, where the guides are the thinnest.
