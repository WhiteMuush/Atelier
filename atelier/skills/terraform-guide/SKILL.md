---
name: terraform-guide
description: Terraform and OpenTofu code, modules and state. Use for plans, backends, locking, imports, refactoring, providers, drift, tests. Triggers on "Terraform", "OpenTofu", ".tf", "tfstate", "terraform plan", "HCL".
---

# Terraform guide

Commands are the same with `tofu`, but some recent features differ: check which tool the project uses before writing code.

## Workflow

```bash
terraform init                                   # follows .terraform.lock.hcl
terraform fmt -recursive && terraform validate
terraform plan -out=tfplan
terraform show -json tfplan | jq -r '.resource_changes[] | select(.change.actions != ["no-op"]) | "\(.change.actions | join("+")) \(.address)"'
terraform apply tfplan                           # exactly what was reviewed
```

- **Read each `delete` and `delete+create`** before applying. A changed `name` or `location` often replaces the resource, with its data.
- `init -upgrade` changes provider versions: only on purpose, in its own commit.
- `-target` is for repairs, not for daily work: it leaves the rest unverified.
- To remove an environment: `terraform plan -destroy -out=tfplan`, review, apply.
- A saved plan contains secrets in clear text. Short life in CI, never in Git.

## Layout

```
environments/
  prod/      main.tf  backend.tf  versions.tf  terraform.tfvars
  staging/
modules/
  web-app/   main.tf  variables.tf  outputs.tf  versions.tf  tests/
```

One state per environment and per lifecycle (network, data, application). A small state gives a fast plan and a small blast radius. Workspaces share one backend and one set of rights: keep them for short-lived copies, not for production.

## Module

```hcl
terraform {
  required_version = ">= 1.11"
  required_providers {
    azurerm = {
      source  = "hashicorp/azurerm"
      version = "~> 5.0"
    }
  }
}

variable "name" {
  description = "Short application name, used in resource names."
  type        = string
}

variable "environment" {
  description = "Target environment."
  type        = string
  validation {
    condition     = contains(["dev", "staging", "prod"], var.environment)
    error_message = "Use dev, staging or prod."
  }
}

variable "resource_group" {
  description = "Resource group that receives the application."
  type = object({
    name     = string
    location = string
  })
}

resource "azurerm_service_plan" "this" {
  name                = "plan-${var.name}-${var.environment}"
  resource_group_name = var.resource_group.name
  location            = var.resource_group.location
  os_type             = "Linux"
  sku_name            = var.environment == "prod" ? "P1v3" : "B1"
}

resource "azurerm_linux_web_app" "this" {
  name                = "app-${var.name}-${var.environment}"
  resource_group_name = var.resource_group.name
  location            = var.resource_group.location
  service_plan_id     = azurerm_service_plan.this.id
  https_only          = true

  identity {
    type = "SystemAssigned"
  }

  site_config {
    minimum_tls_version = "1.2"
    application_stack {
      dotnet_version = "10.0"
    }
  }
}

output "principal_id" {
  description = "Identity to grant access to."
  value       = azurerm_linux_web_app.this.identity[0].principal_id
}
```

- A module declares its provider needs, never a `provider` block.
- A block on one line holds one argument only. `{ type = string; default = "x" }` is not valid HCL.
- `for_each` on stable keys, not `count` on a list: removing the first element with `count` recreates all the others.
- azurerm 5 no longer registers resource providers by default. Register them, or set `resource_provider_registrations`.

## State

```hcl
terraform {
  backend "s3" {
    bucket       = "acme-tfstate-prod"
    key          = "shop/terraform.tfstate"
    region       = "eu-west-1"
    encrypt      = true
    use_lockfile = true
  }
}
```

`use_lockfile` needs Terraform 1.10 or later and replaces the DynamoDB table, now deprecated. On Azure: `backend "azurerm"` with `use_azuread_auth = true`. Turn on versioning of the bucket: it is the backup.

**The state holds secrets in clear text**, even with `sensitive = true`, which only hides the display. Limit who reads it. For new code, use `ephemeral` values and write-only arguments (`*_wo`), which stay out of the state.

Change the state with code, visible in the plan and in the review, rather than with `state mv`, `state rm` and `import`:

```hcl
moved {
  from = azurerm_service_plan.main
  to   = azurerm_service_plan.this
}

import {
  to = azurerm_resource_group.legacy
  id = "/subscriptions/00000000-0000-0000-0000-000000000000/resourceGroups/legacy"
}

removed {
  from = azurerm_storage_account.old
  lifecycle {
    destroy = false
  }
}
```

A lock left by a dead run: check that nobody is applying, then `terraform force-unlock <id>`. Copy the state first (`terraform state pull > backup.tfstate`).

## CI

Plan on the pull request with a read-only identity, apply after merge with another one, both through OIDC. Apply the plan that was reviewed. A nightly `plan -detailed-exitcode` finds drift: 0 none, 2 changes, 1 error.

`prevent_destroy = true` on databases and storage, plus the deletion lock of the cloud: the first one disappears with the block of code.

## Check

`terraform fmt -check -recursive`, `terraform validate`, `tflint --recursive`, `trivy config .` or `checkov -d .`, and `terraform test` for modules.

Sources: developer.hashicorp.com/terraform/language, opentofu.org/docs, azurerm 5.0 upgrade guide.
