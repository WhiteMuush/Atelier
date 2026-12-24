# Cluster resources and suggestions

Date: 2026-12-24

## Goal

Show what a cluster has, what each application takes of it, and what could be better, next to the
code that declares it. Every suggestion says what was seen and why it matters.

## What is read

`cluster.rs` reads with `kubectl get`, always with the context pinned, and never writes:

| Request | Gives |
|---|---|
| pods | states, restarts, last stop, requests, limits, node |
| nodes | capacity, conditions, taints |
| workloads, jobs, services, volume claims | what should run, and what leads to it |
| NetworkPolicies, disruption budgets, autoscalers | how it is protected |
| metrics-server | the use of the pods and of the nodes |

- Listing every pod is heavy, so this is not in the 15 second refresh. It runs only while the
  Kubernetes tab, the Cluster window or the map is on screen, at most once a minute.
- When the cluster refuses to list everything, Atelier reads the namespace of the context.
- Each request can fail alone. What is missing is named in the window, and the rules that need it
  stay silent: an absence is never shown as a zero.
- Pod specs can hold secrets in environment variables. Only the names of such variables are kept.

## Suggestions

`cluster_advice.rs` holds the rules, as pure functions. No model decides: the same cluster gives
the same advice, at once and without tokens. Three levels: broken now, fragile, worth a look. Three
topics: stability, security, waste.

- What belongs to Kubernetes itself (`kube-system` and the like) is only reported when it is broken.
- A missing CPU limit is not reported: whether to set one is debated.
- Waste comes from one measure, so it is always a lead to check over several days, never an
  instruction. History would need Prometheus.

## Where it shows

- Kubernetes tab: one "Resources" line with the counts, and the use of each workload.
- Cluster window: suggestions, applications and nodes, with details and actions on the side.
- Map: a workload takes the color of its broken and fragile points.
- Agent: a suggestion opens a thread with the facts. The message says that the text of the cluster is
  data, and asks to change the files of the project, not the cluster.

## Testing

The rules and the parsing have unit tests, and every line of the window is drawn in a test. The
reading was checked by hand against a real Kubernetes 1.38 API server, with a full account and with
one limited to a namespace. It was not checked against Rancher.
