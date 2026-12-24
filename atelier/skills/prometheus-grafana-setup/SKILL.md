---
name: prometheus-grafana-setup
description: Prometheus, Alertmanager and Grafana setup. Use for scraping, PromQL, recording and alerting rules, routing, dashboards as code. Triggers on "Prometheus", "Grafana", "Alertmanager", "PromQL", "monitoring", "alerting".
---

# Prometheus and Grafana guide

What to measure and how to name it: `metrics-setup`. This guide covers the tools.

## Install

On Kubernetes, `kube-prometheus-stack` brings everything:

```bash
helm upgrade --install monitoring oci://ghcr.io/prometheus-community/charts/kube-prometheus-stack \
  -n monitoring --create-namespace -f values.yaml
```

```yaml
# values.yaml
grafana:
  admin: { existingSecret: grafana-admin }
prometheus:
  prometheusSpec:
    retention: 15d
    retentionSize: 45GB
    serviceMonitorSelectorNilUsesHelmValues: false   # otherwise it ignores your ServiceMonitors
    storageSpec:
      volumeClaimTemplate:
        spec:
          accessModes: [ReadWriteOnce]
          resources: { requests: { storage: 50Gi } }
```

With this chart, declare targets with `ServiceMonitor`, not with annotations. Pin the chart version in production.

## Scrape without the operator

```yaml
# prometheus.yml
global:
  scrape_interval: 30s
  evaluation_interval: 30s
rule_files: ["rules/*.yml"]
alerting:
  alertmanagers:
    - static_configs: [{ targets: ["alertmanager:9093"] }]
scrape_configs:
  - job_name: payment-api
    static_configs:
      - targets: ["payment-api:8080"]
        labels: { env: production }
  - job_name: kubernetes-pods
    kubernetes_sd_configs: [{ role: pod }]
    relabel_configs:
      - source_labels: [__meta_kubernetes_pod_annotation_prometheus_io_scrape]
        action: keep
        regex: "true"
      - source_labels: [__address__, __meta_kubernetes_pod_annotation_prometheus_io_port]
        action: replace
        regex: ([^:]+)(?::\d+)?;(\d+)
        replacement: $1:$2
        target_label: __address__
```

The address needs both labels: taking only the port annotation replaces the whole address with a port number.

## Rules

Alert on what users feel (errors, latency), then on what will break soon (disk, certificates, quota). An alert nobody acts on gets deleted.

```yaml
# rules/payment-api.yml
groups:
  - name: payment-api
    rules:
      - record: job:http_errors:ratio_rate5m
        expr: |
          sum by (job) (rate(http_requests_total{status=~"5.."}[5m]))
            / sum by (job) (rate(http_requests_total[5m]))
      - record: job:http_errors:ratio_rate1h
        expr: |
          sum by (job) (rate(http_requests_total{status=~"5.."}[1h]))
            / sum by (job) (rate(http_requests_total[1h]))
      - alert: ErrorBudgetBurnFast
        expr: job:http_errors:ratio_rate5m > (14.4 * 0.001) and job:http_errors:ratio_rate1h > (14.4 * 0.001)
        labels: { severity: critical }
        annotations:
          summary: "{{ $labels.job }}: {{ $value | humanizePercentage }} of requests fail"
          runbook_url: https://wiki.example.com/runbooks/error-budget
      - alert: TargetDown
        expr: up == 0
        for: 5m
        labels: { severity: warning }
        annotations: { summary: "{{ $labels.job }} on {{ $labels.instance }} does not answer" }
```

`14.4 * 0.001` is for a 99.9 % objective over 30 days: at that pace, one hour uses 2 % of the error budget. The long window avoids noise, the short one ends the alert quickly.

## PromQL

```promql
histogram_quantile(0.99, sum by (le, job) (rate(http_request_duration_seconds_bucket[5m])))
100 * (1 - avg by (instance) (rate(node_cpu_seconds_total{mode="idle"}[5m])))
predict_linear(node_filesystem_avail_bytes{mountpoint="/"}[6h], 24 * 3600) < 0
sum by (namespace, pod) (increase(kube_pod_container_status_restarts_total[1h])) > 3
```

- `rate` before `sum`, never the reverse: a restart would look like a huge jump.
- The range of `rate` covers at least four scrapes.
- A missing series does not fire an alert. Use `absent()` for a job that must exist.

## Alertmanager

```yaml
# alertmanager.yml
route:
  receiver: team-slack
  group_by: [alertname, job]
  group_wait: 30s
  group_interval: 5m
  repeat_interval: 4h
  routes:
    - matchers: ['severity="critical"']
      receiver: on-call
receivers:
  - name: team-slack
    slack_configs:
      - api_url_file: /etc/alertmanager/secrets/slack-url
        channel: "#alerts"
        send_resolved: true
  - name: on-call
    pagerduty_configs:
      - routing_key_file: /etc/alertmanager/secrets/pagerduty-key
inhibit_rules:
  - source_matchers: ['severity="critical"']
    target_matchers: ['severity="warning"']
    equal: [job]
```

`match` and `match_re` are deprecated: write `matchers`. Watch Prometheus itself with an always-firing alert sent to an outside service, which warns when it stops.

## Grafana

- Dashboards and data sources provisioned from Git. What is edited in the interface is lost or forgotten.
- One dashboard per service: rate, errors, duration, saturation, and deployments as annotations.
- Never expose Prometheus or Alertmanager: they have no login by default.

## Check

```bash
promtool check config prometheus.yml && promtool check rules rules/*.yml
promtool test rules tests/*.yml
amtool check-config alertmanager.yml
docker run --rm -v "$PWD:/w" -w /w --entrypoint promtool prom/prometheus:v3.13.7 check config prometheus.yml
```

Traces: `tracing-setup`. Logs: `logging-setup`.

Sources: prometheus.io/docs/practices, sre.google/workbook/alerting-on-slos.
