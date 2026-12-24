---
name: kubernetes-hardening
description: Kubernetes security. Use for RBAC, Pod Security Standards, NetworkPolicy, admission policies, Kyverno, audit logs, Falco, CIS checks. Triggers on "RBAC", "Pod Security", "NetworkPolicy", "Kyverno", "Falco", "harden the cluster", "kube-bench".
---

# Kubernetes hardening

Go in this order: each step stops more attacks than the next one, for less work. The secure pod template is in `kubernetes-guide`.

## 1. Pods: Pod Security Standards

```yaml
apiVersion: v1
kind: Namespace
metadata:
  name: shop
  labels:
    pod-security.kubernetes.io/enforce: baseline
    pod-security.kubernetes.io/warn: restricted
    pod-security.kubernetes.io/audit: restricted
```

See what would break before enforcing: `kubectl label --dry-run=server --overwrite ns shop pod-security.kubernetes.io/enforce=restricted`. Fix, then move `enforce` to `restricted`. Only system namespaces that need the node (CNI, storage, Falco) stay `privileged`.

## 2. Access: RBAC

```yaml
apiVersion: rbac.authorization.k8s.io/v1
kind: Role
metadata: { name: deployer, namespace: shop }
rules:
  - apiGroups: [apps]
    resources: [deployments]
    verbs: [get, list, watch, patch]
---
apiVersion: rbac.authorization.k8s.io/v1
kind: RoleBinding
metadata: { name: deployer, namespace: shop }
subjects: [{ kind: Group, name: shop-team, apiGroup: rbac.authorization.k8s.io }]
roleRef: { kind: Role, name: deployer, apiGroup: rbac.authorization.k8s.io }
```

Rights that lead to full control, even if they look small:

- `create` on pods: mounts any Secret and uses any service account of the namespace.
- `list` or `watch` on secrets: returns the values, like `get`.
- `escalate`, `bind`, `impersonate`, and `create` on `serviceaccounts/token`.
- `nodes/proxy`, persistent volumes with `hostPath`, admission webhooks, `patch` on namespaces (removes the Pod Security labels).

`RoleBinding` rather than `ClusterRoleBinding`, no `*`, nobody in `system:masters`. Check with `kubectl auth can-i --list -n shop --as=system:serviceaccount:shop:api`.

## 3. Network: deny, then allow

```yaml
apiVersion: networking.k8s.io/v1
kind: NetworkPolicy
metadata: { name: default-deny, namespace: shop }
spec:
  podSelector: {}
  policyTypes: [Ingress, Egress]
---
apiVersion: networking.k8s.io/v1
kind: NetworkPolicy
metadata: { name: allow-dns, namespace: shop }
spec:
  podSelector: {}
  policyTypes: [Egress]
  egress:
    - to:
        - namespaceSelector:
            matchLabels: { kubernetes.io/metadata.name: kube-system }
          podSelector:
            matchLabels: { k8s-app: kube-dns }
      ports: [{ protocol: UDP, port: 53 }, { protocol: TCP, port: 53 }]
---
apiVersion: networking.k8s.io/v1
kind: NetworkPolicy
metadata: { name: api-from-gateway, namespace: shop }
spec:
  podSelector:
    matchLabels: { app.kubernetes.io/name: api }
  policyTypes: [Ingress]
  ingress:
    - from:
        - namespaceSelector:
            matchLabels: { kubernetes.io/metadata.name: gateway }
      ports: [{ protocol: TCP, port: 8080 }]
```

- Blocking egress without the DNS rule breaks every name lookup.
- A CNI without support accepts the policies and enforces nothing. Test with a real connection.
- In `from`, two selectors in one item mean "and", two items mean "or".
- Block the cloud metadata address, `169.254.169.254`, for pods that do not need it.

## 4. Policies at admission

Simple rules need no extra tool: `ValidatingAdmissionPolicy` is built in.

```yaml
apiVersion: admissionregistration.k8s.io/v1
kind: ValidatingAdmissionPolicy
metadata: { name: trusted-registry }
spec:
  matchConstraints:
    resourceRules:
      - apiGroups: [""]
        apiVersions: [v1]
        operations: [CREATE, UPDATE]
        resources: [pods]
  validations:
    - expression: >-
        (object.spec.containers + object.spec.?initContainers.orValue([]))
        .all(c, c.image.startsWith('registry.example.com/'))
      message: Images must come from registry.example.com.
---
apiVersion: admissionregistration.k8s.io/v1
kind: ValidatingAdmissionPolicyBinding
metadata: { name: trusted-registry }
spec:
  policyName: trusted-registry
  validationActions: [Warn, Audit]
  matchResources:
    namespaceSelector:
      matchExpressions:
        - { key: kubernetes.io/metadata.name, operator: NotIn, values: [kube-system] }
```

Kyverno adds signature checks, changes, generated resources and reports. **`ClusterPolicy` was removed in Kyverno 1.20**: use `ValidatingPolicy`, `MutatingPolicy`, `GeneratingPolicy` and `ImageValidatingPolicy`. Most examples online still use the old format. Migrate before the upgrade, or the cluster runs without policies.

Always start with `Warn` and `Audit`, read the results for a week, then `Deny`. Exclude the system namespaces, or a failing policy engine can lock the cluster.

Signature check of images: `supply-chain-security`.

## 5. Secrets, API and nodes

- Encrypt Secrets in etcd, with a KMS when possible. The API always shows them decrypted: check in etcd that the value starts with `k8s:enc:`.
- API server reachable from known addresses only, anonymous access off, short-lived credentials through SSO.
- `automountServiceAccountToken: false` unless the pod calls the API.
- Supported minor version, nodes replaced rather than patched by hand.
- Untrusted code: gVisor or Kata through `runtimeClassName`.

## 6. Detect

- Audit log sent outside the cluster: `Metadata` level by default, never request bodies for Secrets.
- Falco or Tetragon: start with a shell in a container, a write in a binary folder, access to a service account token, an unexpected outgoing connection.
- An alert without an owner and a procedure is noise. Isolate the pod with a NetworkPolicy and keep it for the investigation, rather than deleting it.

## Check

```bash
kube-bench run --targets node                        # CIS; managed clusters have their own profile
trivy k8s --report summary --severity HIGH,CRITICAL
kyverno test ./policies
```

Sources: kubernetes.io/docs/concepts/security (Pod Security Standards, RBAC good practices, checklist), kyverno.io/docs/policy-types, NSA/CISA Kubernetes Hardening Guide, CIS Kubernetes Benchmark.
