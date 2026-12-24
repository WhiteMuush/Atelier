---
name: kubernetes-guide
description: Kubernetes workloads and troubleshooting. Use to write Deployments, probes, resources, Services, Gateway routes, and to find why a pod fails. Triggers on "kubectl", "pod", "CrashLoopBackOff", "ImagePullBackOff", "OOMKilled", "Pending", "manifest", "Deployment".
---

# Kubernetes guide

## Before any command

`kubectl config current-context`, and `-n` on each command. On production, read first, and show a change with `kubectl diff -f` before applying it.

## Find why a pod fails

Follow this order. It answers most cases in four commands.

```bash
kubectl get pods -n shop -o wide
kubectl describe pod api-7d9 -n shop          # State, Last State, Exit Code, Events
kubectl logs api-7d9 -n shop --previous       # the container that died, not the new one
kubectl get events -n shop --sort-by=.lastTimestamp | tail -20
```

| What you see | Usual cause | Next step |
|---|---|---|
| `Pending` | Not enough requests free, taint, unbound volume | The scheduler says why in the events |
| `ImagePullBackOff` | Wrong name or tag, missing `imagePullSecrets`, registry limit | Read the exact error in the events |
| `CreateContainerConfigError` | ConfigMap, Secret or key missing | `kubectl get configmap,secret -n shop` |
| `CrashLoopBackOff` | The application stops | `logs --previous`, then the exit code |
| Exit code 137, `OOMKilled` | Above the memory limit | Measure, then fix the leak or raise the limit |
| Exit code 137, not `OOMKilled` | Killed after a failed liveness probe or a slow stop | Look for `Unhealthy` in the events |
| Exit code 1 or 2 | Application error, often configuration | Logs |
| Exit code 126 or 127 | Command not executable or not found | Check `command` and the architecture of the image |
| `Running` but not `Ready` | Readiness probe fails | Test the path from inside the pod |
| `Terminating` for a long time | Finalizer, or lost node | Find who owns the finalizer before removing it |
| `Evicted` | Disk or memory pressure on the node | `kubectl describe node` |

**A Service does not answer:** `kubectl get endpointslices -n shop -l kubernetes.io/service-name=api`. Empty means that the selector does not match or that no pod is ready. Filled means a wrong `targetPort` or a NetworkPolicy.

**Image without a shell:** `kubectl debug -it api-7d9 -n shop --image=busybox:1.37 --target=api`.

**After a deployment:** `kubectl rollout status`, then `kubectl rollout undo deployment/api -n shop`. With Argo CD, revert in Git instead.

Change one thing at a time, and write what proved the cause. Deleting the pod often hides the problem and its logs.

## Reference workload

```yaml
apiVersion: apps/v1
kind: Deployment
metadata:
  name: api
  namespace: shop
  labels: { app.kubernetes.io/name: api }
spec:
  replicas: 3
  selector:
    matchLabels: { app.kubernetes.io/name: api }
  strategy:
    rollingUpdate: { maxUnavailable: 0, maxSurge: 1 }
  template:
    metadata:
      labels: { app.kubernetes.io/name: api }
    spec:
      serviceAccountName: api
      automountServiceAccountToken: false
      securityContext:
        runAsNonRoot: true
        seccompProfile: { type: RuntimeDefault }
      topologySpreadConstraints:
        - maxSkew: 1
          topologyKey: topology.kubernetes.io/zone
          whenUnsatisfiable: ScheduleAnyway
          labelSelector:
            matchLabels: { app.kubernetes.io/name: api }
      containers:
        - name: api
          image: registry.example.com/shop/api:1.4.0
          ports: [{ name: http, containerPort: 8080 }]
          securityContext:
            allowPrivilegeEscalation: false
            readOnlyRootFilesystem: true
            capabilities: { drop: [ALL] }
          resources:
            requests: { cpu: 100m, memory: 256Mi }
            limits: { memory: 256Mi }
          startupProbe:
            httpGet: { path: /health/live, port: http }
            periodSeconds: 5
            failureThreshold: 30
          livenessProbe:
            httpGet: { path: /health/live, port: http }
            periodSeconds: 10
          readinessProbe:
            httpGet: { path: /health/ready, port: http }
            periodSeconds: 5
          lifecycle:
            preStop:
              sleep: { seconds: 5 }
          volumeMounts: [{ name: tmp, mountPath: /tmp }]
      volumes:
        - name: tmp
          emptyDir: {}
---
apiVersion: v1
kind: ServiceAccount
metadata: { name: api, namespace: shop }
---
apiVersion: v1
kind: Service
metadata: { name: api, namespace: shop }
spec:
  selector: { app.kubernetes.io/name: api }
  ports: [{ name: http, port: 80, targetPort: http }]
---
apiVersion: policy/v1
kind: PodDisruptionBudget
metadata: { name: api, namespace: shop }
spec:
  maxUnavailable: 1
  selector:
    matchLabels: { app.kubernetes.io/name: api }
```

- **Liveness never checks the database.** If it does, one slow database restarts every pod at once. That check belongs to readiness.
- **Memory:** limit equal to request. **CPU:** a request always, a limit only with a reason, because it slows the application even on an idle node.
- **`preStop` sleep:** traffic still arrives for a few seconds after the stop begins. The application must also handle SIGTERM.
- A disruption budget with `maxUnavailable: 0`, or `minAvailable` equal to the replicas, blocks every node upgrade.
- With an autoscaler, remove `replicas` from the manifest.

## Traffic from outside

The community `ingress-nginx` controller is retired since March 2026 and gets no security fix. The Ingress API still works with other controllers. For new work, use the Gateway API; `ingress2gateway` converts what exists.

```yaml
apiVersion: gateway.networking.k8s.io/v1
kind: HTTPRoute
metadata: { name: api, namespace: shop }
spec:
  parentRefs: [{ name: public, namespace: gateway }]
  hostnames: [api.example.com]
  rules:
    - matches: [{ path: { type: PathPrefix, value: / } }]
      backendRefs: [{ name: api, port: 80 }]
```

## Check

`kubeconform -strict -summary`, `kubectl apply --dry-run=server -f`, `kube-linter lint`, and `pluto detect-files` before an upgrade for removed APIs. Upgrade one minor version at a time, control plane first.

Access, isolation, policies: `kubernetes-hardening`. Charts: `helm-chart-builder`.

Sources: kubernetes.io/docs/tasks/debug, kubernetes.io/docs/concepts/configuration, gateway-api.sigs.k8s.io.
