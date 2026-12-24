---
name: github-actions-expert
description: GitHub Actions workflows. Use for triggers, permissions, pinned actions, matrix, cache, reusable workflows, environments, OIDC, and workflow security. Triggers on "GitHub Actions", ".github/workflows", "workflow", "reusable workflow".
---

# GitHub Actions guide

## Base workflow

```yaml
name: CI
on:
  push:
    branches: [main]
  pull_request:

permissions: {}

concurrency:
  group: ci-${{ github.workflow }}-${{ github.event.pull_request.number || github.sha }}
  cancel-in-progress: true

jobs:
  test:
    runs-on: ubuntu-24.04
    timeout-minutes: 15
    permissions:
      contents: read
    strategy:
      fail-fast: false
      matrix:
        node: ["22", "24"]
    steps:
      - uses: actions/checkout@3d3c42e5aac5ba805825da76410c181273ba90b1 # v7.0.1
        with:
          persist-credentials: false
      - uses: actions/setup-node@8fccf151e3ba8038c300f83b40c8fd1e94f9c5ce # v7.2.0
        with:
          node-version: ${{ matrix.node }}
          cache: npm
      - run: npm ci
      - run: npm test
```

- `permissions: {}` at the top, then each job asks for what it needs.
- **Pin every action to a full commit**, with the version as a comment. In March 2026, 76 of the 77 tags of `trivy-action` were moved to a credential stealer: workflows pinned to a commit did not follow them. Dependabot or Renovate keeps the pins current, with a delay of a few days on new releases.
- Find the commit: `git ls-remote --tags https://github.com/actions/cache 'v6*'`. For an annotated tag, take the `^{}` line.
- `timeout-minutes` always: the default is 6 hours.

## Deploy

```yaml
name: Deploy
on:
  push:
    branches: [main]

permissions: {}

concurrency:
  group: deploy-production
  cancel-in-progress: false

jobs:
  deploy:
    runs-on: ubuntu-24.04
    timeout-minutes: 20
    environment: production
    permissions:
      contents: read
      id-token: write
    steps:
      - uses: actions/checkout@3d3c42e5aac5ba805825da76410c181273ba90b1 # v7.0.1
        with:
          persist-credentials: false
      - uses: aws-actions/configure-aws-credentials@789683517d297d8e6dae7a179e3ab5483a61a739 # v6.3.3
        with:
          role-to-assume: arn:aws:iam::123456789012:role/deploy
          aws-region: eu-west-1
      - run: ./deploy.sh
```

- **Never cancel a running deployment.** `cancel-in-progress: true` belongs to CI only.
- `environment` carries the reviewers, the allowed branches and the secrets of production.
- OIDC replaces stored cloud keys. Limit the cloud role to `repo:org/app:environment:production`, not to `repo:org/*`.

## Security of the workflow itself

| Risk | Rule |
|---|---|
| Script injection | A title, a branch name or a comment is attacker input. Pass it by `env:`, then use `"$TITLE"`. Never `${{ github.event... }}` inside `run:` |
| `pull_request_target`, `workflow_run` | They run with secrets. Never check out or run the code of the pull request there |
| Reusable workflow at `@main` | Same rule as actions: pin the commit |
| Cache poisoning | A release job does not restore a cache that pull requests can write |
| Self-hosted runner | Ephemeral, and never on a public repository |
| Changes in `.github/workflows` | Review required through `CODEOWNERS` |
| Which actions may run | Allow-list in the organization settings, with SHA pinning enforced |

## Reuse

```yaml
name: Reusable deploy
on:
  workflow_call:
    inputs:
      environment: { type: string, required: true }
    secrets:
      deploy_token: { required: true }
permissions: {}
jobs:
  deploy:
    runs-on: ubuntu-24.04
    timeout-minutes: 20
    environment: ${{ inputs.environment }}
    steps:
      - run: ./deploy.sh
        env:
          TOKEN: ${{ secrets.deploy_token }}
```

Pass secrets by name. `secrets: inherit` hands over all of them. For steps shared inside one repository, a composite action is simpler.

## Traps

- A required check skipped by `paths:` stays pending and blocks the merge. Filter inside the job, or add a final job that always runs.
- A job skipped by a failed `needs` counts as a success for branch protection. End with a job in `if: always()` that checks `needs.*.result`.
- `GITHUB_TOKEN` commits do not start other workflows.
- Artifacts are public on a public repository, and may contain `.git` with a token if `persist-credentials` was left on.

## Check

`actionlint` for the syntax and the embedded shell, `zizmor .github/workflows` for security. Both run in CI.

Scan jobs: `devsecops-pipeline`. Provenance and signature: `supply-chain-security`.

Sources: docs.github.com/actions/reference/security/secure-use, docs.zizmor.sh, GHSA-69fq-xp46-6x23 (Trivy).
