# Ideas

Ideas for later specs, most valuable first.

## Next spec

- **Commit to cluster**: after a push, one line shows commit, pipeline state, image built and the pods running that tag. Answers "is my fix in production?".
- **See before applying**: `helm diff` before every upgrade, and `terraform plan` as a summary (creations, changes, destructions in red).
- **YAML that knows the cluster**: hovering a `Deployment` in a manifest shows its live state; `helm template` rendered next to the values.
- **CI failure to the agent**: the log of the failed job sent to the agent in one click.

## Later

- Port-forward manager: active forwards listed, each with a stop button.
- Secrets: `gitleaks` before commit, `sops` files opened and edited in place, Kubernetes Secrets decoded.
- Environment switcher: dev, staging, prod switch the Kubernetes context, values file and Terraform workspace together.
- Local CI: validate `.gitlab-ci.yml` before pushing, rerun a failed job.
- Ansible inventory: hosts listed, SSH in one click, ad-hoc commands.
