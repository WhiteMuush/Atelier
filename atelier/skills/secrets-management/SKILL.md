---
name: secrets-management
description: Secrets, leaks and rotation. Use when a password, token or key appears in code, or to choose between SOPS, Vault, External Secrets and OIDC. Triggers on "secret", "leaked token", "password in git", "SOPS", "Vault", "OpenBao", "External Secrets", "rotation".
---

# Secrets management

The best secret is the one that does not exist. Before storing one, look for an identity: OIDC in CI, managed identity in the cloud, workload identity in Kubernetes.

## A secret has leaked

Pushed, logged, or pasted in a chat: treat it as known by an attacker. **Order matters.**

1. **Revoke or rotate it now.** Before any cleanup of Git.
2. **Read the access logs** of the service since the date of the leak, and look for unknown use.
3. **Look for the same value elsewhere**: other environments, CI variables, images, backups.
4. **Clean the history** if it is worth it (`git filter-repo --replace-text`). Forks, clones, caches and pull requests keep the old commits: this never replaces step 1.
5. **Block the next one**: a hook and a CI check.

Never print the value in a ticket, a log or an answer. Name it by its type and its location.

```bash
gitleaks git . --redact            # the whole history
gitleaks dir . --redact            # files, even outside Git
gitleaks git --pre-commit --staged --redact
```

Also turn on push protection on GitHub or GitLab. A local hook can be skipped, the server check cannot.

## Choose

| Situation | Solution |
|---|---|
| CI to cloud | OIDC, nothing stored |
| Small team, GitOps | SOPS with age or a cloud KMS |
| Kubernetes, secrets already in a cloud vault | External Secrets Operator |
| Many teams, short-lived credentials, audit | Vault or OpenBao |
| Ansible only | ansible-vault |
| Local development | `.env` ignored by Git, with an `.env.example` without values |

Vault is under the BSL licence since 2023. OpenBao is the open source fork.

## SOPS

```yaml
# .sops.yaml
creation_rules:
  - path_regex: secrets/prod/.*\.yaml$
    encrypted_regex: ^(data|stringData)$
    age: age1ql3z7hjy54pw3hyww5ayyfg7zqgvc7w3j2elw8zmrj2kg5sfn9aqmcac8p
```

```bash
sops encrypt -i secrets/prod/db.yaml
sops edit secrets/prod/db.yaml
sops updatekeys secrets/prod/db.yaml && sops rotate -i secrets/prod/db.yaml   # when someone leaves
```

Someone who had the key can still read the old commits. When they leave, change the secrets too.

## External Secrets

```yaml
apiVersion: external-secrets.io/v1
kind: ExternalSecret
metadata: { name: db, namespace: shop }
spec:
  refreshInterval: 1h
  secretStoreRef: { kind: SecretStore, name: vault }
  target: { name: db, creationPolicy: Owner }
  data:
    - secretKey: password
      remoteRef: { key: shop/prod/db, property: password }
```

One `SecretStore` per namespace, limited to its own path. A `ClusterSecretStore` open to all lets each namespace read everything. The result is a normal Kubernetes Secret: protect it with RBAC and etcd encryption, see `kubernetes-hardening`.

## Give it to the application

- **A mounted file** rather than an environment variable: variables show up in crash reports, child processes and `docker inspect`.
- A file is updated without a restart, except with `subPath`. A variable needs one.
- Never as a command argument, visible in `ps`.
- Base64 is an encoding, not a protection.

## Rotate without an outage

1. Create the second credential while the first one still works.
2. Deploy it everywhere.
3. Check in the logs that the old one is no longer used.
4. Remove the old one.

Rehearse this before the day of the leak. Short-lived credentials from Vault or OpenBao, or IAM database authentication, remove the problem.

## Checklist

- [ ] No long-lived cloud key in CI
- [ ] One secret per application and per environment
- [ ] Each secret has an owner and a known rotation procedure
- [ ] Secret detection on push and in CI
- [ ] Production secrets unreadable from development

Sources: cheatsheetseries.owasp.org (Secrets Management), getsops.io, external-secrets.io, openbao.org.
