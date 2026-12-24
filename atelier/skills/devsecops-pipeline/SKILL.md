---
name: devsecops-pipeline
description: Security scans in CI and what they block. Use to add secret detection, SAST, dependency, IaC and image scans, DAST, triage and exceptions. Triggers on "DevSecOps", "SAST", "semgrep", "gitleaks", "trivy", "security scan", "vulnerability", "CVE", "DAST".
---

# DevSecOps pipeline

A scan is useful when someone fixes what it finds. Start with few checks that block, and make them trusted before adding more.

## What runs, and what blocks

| Stage | Check | Tool | Blocks |
|---|---|---|---|
| Commit | Secrets | gitleaks, plus push protection of the forge | Always |
| Pull request | Vulnerable code | Semgrep or CodeQL | New findings of high severity |
| Pull request | Dependencies | Trivy, osv-scanner | New critical or high, with a fix available |
| Pull request | Terraform, manifests, Dockerfile | Trivy config, Checkov, hadolint | New high findings |
| Pull request | The pipeline itself | zizmor, actionlint | Yes |
| Build | Image | Trivy | Critical with a fix available |
| Release | SBOM, signature, provenance | see `supply-chain-security` | Missing signature |
| Staging | Running application | ZAP baseline | No, creates tickets |
| Every night | Images in production | Trivy on the deployed digests | No, alerts the owner |

The nightly scan matters: an image that was clean at build time gets new vulnerabilities without any change.

## GitHub Actions

```yaml
name: Security
on:
  pull_request:
  push:
    branches: [main]
  schedule:
    - cron: "17 3 * * *"

permissions: {}

jobs:
  scan:
    runs-on: ubuntu-24.04
    timeout-minutes: 15
    permissions:
      contents: read
    steps:
      - uses: actions/checkout@3d3c42e5aac5ba805825da76410c181273ba90b1 # v7.0.1
        with:
          fetch-depth: 0
          persist-credentials: false
      - name: Secrets, in the whole history
        run: docker run --rm -v "$PWD:/repo:ro" ghcr.io/gitleaks/gitleaks:v8.30.1 git /repo --redact
      - name: Vulnerable code
        run: |
          pipx install semgrep==1.190.0
          semgrep scan --config p/default --config p/secrets --severity ERROR --error --metrics off
      - name: Dependencies, infrastructure code
        uses: aquasecurity/trivy-action@ed142fd0673e97e23eac54620cfb913e5ce36c25 # v0.36.0
        with:
          scan-type: fs
          scan-ref: .
          scanners: vuln,misconfig
          severity: CRITICAL,HIGH
          ignore-unfixed: true
          exit-code: "1"
```

GitLab: see the templates in `gitlab-ci-guide`. They report without blocking.

Pin the scanners like any dependency. They read the whole code and often hold tokens, which is why Trivy was attacked in March 2026. Give them read-only access, and no deployment secret.

## Sort the findings

The CVSS score says how bad it could be, not whether it concerns you. Ask in this order:

1. **Exploited today?** Listed in CISA KEV: fix now.
2. **Reachable?** Is the vulnerable function called, is the service exposed?
3. **Likely?** A high EPSS score goes up the list.
4. **Fixable?** An available version means update. None means reduce the exposure, and set a review date.

Suggested delays, to adapt with the team: exploited, 48 hours; critical and exposed, 7 days; high, 30 days; the rest with normal updates.

## Exceptions

Each one has a reason, an owner and an end date. An exception without an end is a hidden vulnerability.

```yaml
# .trivyignore.yaml, passed with --ignorefile
vulnerabilities:
  - id: CVE-2026-00000
    paths: ["usr/lib/libexample.so"]
    statement: "Function not called by the application. Owner: shop team."
    expired_at: 2027-03-01
```

- Semgrep: `# nosemgrep: rule-id` with the reason on the line above.
- gitleaks: the fingerprint in `.gitleaksignore`, only for a proven false positive. A real secret is revoked first: `secrets-management`.
- For customers, publish the decision as VEX next to the SBOM.

## Start on an existing project

1. Run everything without blocking, and count.
2. Block only what is new: `semgrep scan --baseline-commit "$(git merge-base origin/main HEAD)"`.
3. Fix the old findings by group: one base image update often removes most of them.
4. Lower the thresholds step by step.

Blocking hundreds of old findings on the first day teaches the team to skip the check.

## Beyond scanners

Scanners miss access control and business logic. For each new feature that touches money, identity or personal data, spend 30 minutes on: what is being built, what can go wrong, what do we do about it, did it work. Protect logins, webhooks and file uploads with tests.

## Traps

- `allow_failure` or `continue-on-error` left in place: the check looks green and does nothing.
- Findings sent to a dashboard nobody opens. Put them in the pull request.
- Two tools for the same check, with different answers.
- DAST against production, or without a login: it only sees the home page.

Sources: owasp.org (ASVS, CI/CD Security Top 10), NIST SP 800-218 (SSDF), cisa.gov/kev, first.org/epss, trivy.dev/docs.
