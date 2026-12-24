---
name: helm-chart-builder
description: Helm charts and releases. Use for chart structure, templates, values, schema, dependencies, upgrades and rollbacks. Triggers on "helm", "Helm chart", "values.yaml", "Chart.yaml", "helm upgrade".
---

# Helm guide

Start from `helm create`, delete what the application does not need, and expose as a value only what differs between environments. A chart where everything is a value is harder to read than plain YAML.

## Chart

```yaml
# Chart.yaml
apiVersion: v2
name: payment-api
type: application
version: 1.3.0          # changes with the chart
appVersion: "3.2.0"     # changes with the application
dependencies:
  - name: common
    version: 2.1.0
    repository: oci://registry.example.com/charts
```

```yaml
# values.yaml: must work as is on a development cluster
replicaCount: 1
image:
  repository: registry.example.com/payment-api
  tag: ""               # empty: appVersion
  digest: ""            # production: sha256:...
service:
  port: 80
  targetPort: 8080
resources:
  requests: { cpu: 100m, memory: 256Mi }
  limits: { memory: 256Mi }
autoscaling: { enabled: false, minReplicas: 2, maxReplicas: 10 }
```

`values.schema.json` checks types and required values on `lint`, `install` and `upgrade`. It is the cheapest protection against a typo in a values file.

## Deployment template

```yaml
apiVersion: apps/v1
kind: Deployment
metadata:
  name: {{ include "payment-api.fullname" . }}
  labels: {{- include "payment-api.labels" . | nindent 4 }}
spec:
  {{- if not .Values.autoscaling.enabled }}
  replicas: {{ .Values.replicaCount }}
  {{- end }}
  selector:
    matchLabels: {{- include "payment-api.selectorLabels" . | nindent 6 }}
  template:
    metadata:
      labels: {{- include "payment-api.selectorLabels" . | nindent 8 }}
      annotations:
        checksum/config: {{ include (print $.Template.BasePath "/configmap.yaml") . | sha256sum }}
    spec:
      serviceAccountName: {{ include "payment-api.fullname" . }}
      automountServiceAccountToken: false
      securityContext:
        runAsNonRoot: true
        seccompProfile: { type: RuntimeDefault }
      containers:
        - name: {{ .Chart.Name }}
          image: "{{ .Values.image.repository }}{{ if .Values.image.digest }}@{{ .Values.image.digest }}{{ else }}:{{ .Values.image.tag | default .Chart.AppVersion }}{{ end }}"
          securityContext:
            allowPrivilegeEscalation: false
            readOnlyRootFilesystem: true
            capabilities: { drop: [ALL] }
          ports:
            - { name: http, containerPort: {{ .Values.service.targetPort }} }
          envFrom:
            - configMapRef: { name: {{ include "payment-api.fullname" . }} }
          resources: {{- toYaml .Values.resources | nindent 12 }}
```

- `selectorLabels` never change after the first install: the field is immutable, and the upgrade fails. No version in them.
- `replicas` left out when an autoscaler runs, or each upgrade resets it.
- `checksum/config` restarts the pods when the ConfigMap changes.
- Probes, disruption budget, spreading: see `kubernetes-guide`.

## Release

```bash
helm dependency build ./chart            # installs what Chart.lock says; "update" changes the lock
helm lint --strict ./chart -f values-prod.yaml
helm template shop ./chart -f values-prod.yaml | kubeconform -strict -summary -ignore-missing-schemas
helm diff upgrade shop ./chart -n shop -f values-prod.yaml
helm upgrade --install shop ./chart -n shop -f values-prod.yaml --rollback-on-failure --timeout 5m
helm history shop -n shop && helm rollback shop 4 -n shop
```

Helm 4 renamed `--atomic` to `--rollback-on-failure`, and `--force` to `--force-replace`. On a Helm 3 client, use the old names.

## Traps

| Trap | Fix |
|---|---|
| Secret in values or `--set password=` | Readable in the release (`helm get values`) and in the shell history. Reference a Secret made by External Secrets: `secrets-management` |
| Rollback seen as a full undo | It does not undo a database migration or restore a volume |
| CRDs in `crds/` | Installed once, never upgraded nor deleted. Manage them apart |
| Release stuck in `pending-upgrade` | `helm rollback` to the last good revision, never a second upgrade on top |
| Bitnami dependency from an old tutorial | The free catalogue was reduced in 2025. Use the chart of the project itself |
| `ingress-nginx` annotations | That controller is retired since March 2026: `kubernetes-guide` |
| `lookup` in a template | Empty with `helm template` and Argo CD, so the result differs |

Sources: helm.sh/docs/chart_best_practices, helm.sh/docs/topics/charts.
