---
name: argocd-guide
description: GitOps with Argo CD. Use for Applications, projects, sync policies, waves and hooks, ApplicationSets, rollback, access rights. Triggers on "Argo CD", "ArgoCD", "GitOps", "ApplicationSet", "app of apps".
---

# Argo CD guide

Git describes the cluster, and Argo CD applies it. A `kubectl edit` or a change in the interface is drift.

Only the last three minor versions get security fixes. Check yours, and read the upgrade notes of each minor version you cross.

## Application

```yaml
apiVersion: argoproj.io/v1alpha1
kind: Application
metadata:
  name: shop-prod
  namespace: argocd
spec:
  project: shop
  source:
    repoURL: https://git.example.com/platform/gitops.git
    targetRevision: main
    path: apps/shop/overlays/prod
  destination:
    server: https://kubernetes.default.svc
    namespace: shop
  syncPolicy:
    automated:
      prune: false
      selfHeal: true
    syncOptions:
      - CreateNamespace=true
      - ServerSideApply=true
    retry:
      limit: 3
      backoff: { duration: 5s, factor: 2, maxDuration: 3m }
```

| Environment | Automated | `prune` | Protection |
|---|---|---|---|
| Development | yes | yes | none |
| Production | yes, when `main` is protected and reviewed | no, delete by hand | sync window and review of the overlay |

- **`prune: true` deletes what leaves Git.** A renamed folder becomes an outage. Protect volumes and namespaces with the annotation `argocd.argoproj.io/sync-options: Prune=false,Delete=false`.
- **`resources-finalizer.argocd.argoproj.io`** deletes the workloads with the Application. Useful on review environments, dangerous in production.
- The CI writes the new image digest in the GitOps repository. It never needs access to the cluster.

## Project: the real boundary

```yaml
apiVersion: argoproj.io/v1alpha1
kind: AppProject
metadata:
  name: shop
  namespace: argocd
spec:
  sourceRepos: ["https://git.example.com/platform/gitops.git"]
  destinations:
    - { server: "https://kubernetes.default.svc", namespace: "shop" }
  clusterResourceWhitelist: []
  roles:
    - name: deployer
      policies:
        - p, proj:shop:deployer, applications, sync, shop/*, allow
      groups: [shop-team]
```

The `default` project allows every repository and every namespace. Empty it, and give each team its own.

## Order inside a sync

Phases come first (`PreSync`, `Sync`, `PostSync`), waves order resources **inside** a phase. A `PreSync` job runs before every `Sync` resource, whatever its wave.

| Need | Do |
|---|---|
| Migration before the application | Job with `argocd.argoproj.io/hook: PreSync` and `hook-delete-policy: BeforeHookCreation` |
| Migration that needs a ConfigMap or a Secret of the same sync | Not `PreSync`, they do not exist yet. Normal Job, wave `0`, application in wave `1` |
| CRD, then its resources | Wave `-1` for the CRD, and `SkipDryRunOnMissingResource=true` on the resource |

## Many applications

```yaml
apiVersion: argoproj.io/v1alpha1
kind: ApplicationSet
metadata:
  name: shop
  namespace: argocd
spec:
  goTemplate: true
  goTemplateOptions: ["missingkey=error"]
  generators:
    - clusters:
        selector:
          matchLabels: { env: production }
  template:
    metadata:
      name: "shop-{{ .name }}"
    spec:
      project: shop
      source:
        repoURL: https://git.example.com/platform/gitops.git
        targetRevision: main
        path: "apps/shop/overlays/{{ .metadata.labels.env }}"
      destination: { server: "{{ .server }}", namespace: shop }
```

A generator that returns less than expected deletes Applications. In production, set `spec.syncPolicy.applicationsSync: create-update`. App of apps remains the simple choice to start one cluster.

## Rollback

1. **Revert the commit in Git.** This is the normal path, and it leaves a trace.
2. In an emergency, `argocd app rollback` refuses to run while automated sync is on. Turn it off first, roll back, then fix Git before turning it on again:

```bash
argocd app set shop-prod --sync-policy none
argocd app history shop-prod
argocd app rollback shop-prod 42
```

## Traps

- Endless `OutOfSync`: a controller or a default value changes the field. Use `ignoreDifferences` on that field, not on the whole resource.
- Custom resource with no health: write a Lua check, or the waves do not wait for it.
- Alerts: `argocd_app_info{health_status!="Healthy"}` and `argocd_app_info{sync_status="OutOfSync"}`. `argocd_app_health_status` no longer exists since 3.0.
- Local `admin` account: disable it once SSO works. `policy.default: ""` rather than `role:readonly`, which shows every project.
- Secrets never in Git in clear text: `secrets-management`.

Check: `argocd app diff shop-prod`, `kustomize build apps/shop/overlays/prod | kubeconform -strict`.

Sources: argo-cd.readthedocs.io (Automated Sync, Sync Phases and Waves, Projects), endoflife.date/argo-cd.
