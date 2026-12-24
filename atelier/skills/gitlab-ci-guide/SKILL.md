---
name: gitlab-ci-guide
description: GitLab CI/CD pipelines. Use for .gitlab-ci.yml jobs, rules, needs, cache, artifacts, runners, components, environments, review apps, OIDC tokens. Triggers on "GitLab CI", ".gitlab-ci.yml", "GitLab runner", "GitLab pipeline".
---

# GitLab CI guide

## Base pipeline

```yaml
workflow:
  rules:
    - if: $CI_PIPELINE_SOURCE == "merge_request_event"
    - if: $CI_COMMIT_BRANCH && $CI_OPEN_MERGE_REQUESTS
      when: never
    - if: $CI_COMMIT_BRANCH

stages: [build, test, deploy]

default:
  image: node:24-alpine
  interruptible: true
  timeout: 15 minutes

build:app:
  stage: build
  script:
    - npm ci --cache .npm --prefer-offline
    - npm run build
  cache:
    key: { files: [package-lock.json] }
    paths: [.npm/]
  artifacts:
    paths: [dist/]
    expire_in: 1 day

test:unit:
  stage: test
  needs: []
  script:
    - npm ci --cache .npm --prefer-offline
    - npm test
  artifacts:
    when: always
    reports: { junit: junit.xml }
    expire_in: 7 days

deploy:production:
  stage: deploy
  needs: [build:app, test:unit]
  interruptible: false
  resource_group: production
  script: ./scripts/deploy.sh
  environment: { name: production, url: "https://app.example.com" }
  rules:
    - if: $CI_COMMIT_BRANCH == $CI_DEFAULT_BRANCH
      when: manual
      allow_failure: true
```

- `workflow:rules` avoids the double pipeline, one for the branch and one for the merge request.
- `resource_group` runs one deployment at a time. `interruptible: false` stops a new push from cutting it halfway.
- Cache speeds up and may be missing. Artifacts carry results between jobs. Never pass a build result by cache.
- Cache `.npm/`, not `node_modules/`: `npm ci` deletes that folder.

## Reuse

```yaml
include:
  - component: $CI_SERVER_FQDN/platform/components/docker-build@1.4.0
    inputs: { stage: build }
  - project: platform/ci-templates
    ref: 8f3c1e2a9b7d4c5e6f708192a3b4c5d6e7f80912
    file: /templates/deploy.yml

trigger:backend:
  trigger:
    include: backend/.gitlab-ci.yml
    strategy: mirror
  rules:
    - changes: ["backend/**/*"]
```

Pin a component to a version and an included project to a commit. `ref: main` lets another project change this pipeline without review.

## Cloud access without stored keys

```yaml
deploy:aws:
  id_tokens:
    AWS_TOKEN: { aud: "https://gitlab.example.com" }
  script: ./scripts/assume-role-and-deploy.sh
```

On the cloud side, limit the trust to the project and to the protected branch (`sub` claim). A trust on the whole instance gives every project the role.

Variables that remain: masked, hidden and protected, limited to one environment. `echo`, `set -x` or `CI_DEBUG_TRACE` can still leak them.

## Security templates

```yaml
include:
  - template: Jobs/SAST.gitlab-ci.yml
  - template: Jobs/Secret-Detection.gitlab-ci.yml
  - template: Jobs/Dependency-Scanning.v2.gitlab-ci.yml
  - template: Jobs/Container-Scanning.gitlab-ci.yml
```

These jobs report and do not block (`allow_failure: true`). Blocking needs a merge request approval policy or your own job: see `devsecops-pipeline`. The dependency template without `v2` uses Gemnasium, which is deprecated. Some scanners depend on the GitLab tier.

## Runners

```bash
gitlab-runner register --non-interactive --url https://gitlab.example.com \
  --token "$RUNNER_TOKEN" --executor docker --docker-image alpine:3.23
```

- With a `glrt-` token, tags, protection and locking are set in GitLab when the runner is created. `--tag-list` no longer applies.
- `privileged = true` gives a job root on the host. Keep it on an isolated runner that only serves protected branches, or build with BuildKit rootless.
- Never share a runner between public forks and production deployments.
- `docker+machine` is deprecated: use the autoscaler (Fleeting) or the Kubernetes executor.

## Traps

| Trap | Fix |
|---|---|
| `only` / `except` | `rules:`. The two cannot be mixed in one job |
| `rules:` without a match | The job disappears silently. Read the rules from top to bottom: the first match wins |
| Manual job that blocks the pipeline | With `rules`, a manual job is blocking unless `allow_failure: true` |
| Cleanup job skipped after a failure | `when: always` |
| Review app never removed | `environment:on_stop` and `auto_stop_in: 1 week` |

## Check

`glab ci lint`, or the pipeline editor. `gitlab-ci-local` runs jobs on your machine. `gitlab-runner exec` no longer exists.

Sources: docs.gitlab.com/ci/yaml, docs.gitlab.com/ci/components, docs.gitlab.com/ci/secrets/id_token_authentication.
