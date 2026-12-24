---
name: azure-cloud-advisor
description: Azure architecture and deployment choices. Use to pick between App Service, Container Apps, Functions and AKS, for managed identities, private networking, costs. Triggers on "Azure", "Container Apps", "App Service", "Azure Functions", "AKS", "az cli".
---

# Azure guide

Ask first: type of load, expected traffic, where the data must live, budget, and whether the team already runs Kubernetes. Prices, SKUs and runtimes change often: check them with the CLI or the calculator, never quote them from memory.

## Compute

| Need | Service |
|---|---|
| Web application or API, team without container habits | App Service |
| Containers, variable traffic, scale to zero | Container Apps |
| Short code started by an event | Functions, **Flex Consumption** plan |
| Operators, custom networking, many teams, Kubernetes skills | AKS |
| Legacy software or full control of the system | Virtual machines, in a scale set |

Start with the simplest one that fits. AKS costs mostly the time to run it.

Already announced: the Linux Consumption plan of Functions and Azure Cache for Redis (Basic, Standard, Premium) both retire on 30 September 2028. For new work, use Flex Consumption and Azure Managed Redis.

## Container Apps

```bash
RG=rg-shop-prod LOCATION=westeurope ACR=acmeregistry
az group create -n "$RG" -l "$LOCATION"
az identity create -g "$RG" -n id-shop-api
ID=$(az identity show -g "$RG" -n id-shop-api --query id -o tsv)
PRINCIPAL=$(az identity show -g "$RG" -n id-shop-api --query principalId -o tsv)
az role assignment create --assignee-object-id "$PRINCIPAL" --assignee-principal-type ServicePrincipal \
  --role AcrPull --scope "$(az acr show -n "$ACR" --query id -o tsv)"
az containerapp env create -g "$RG" -n cae-shop -l "$LOCATION"
az containerapp create -g "$RG" -n shop-api --environment cae-shop \
  --image "$ACR.azurecr.io/shop/api:1.4.0" --user-assigned "$ID" \
  --registry-server "$ACR.azurecr.io" --registry-identity "$ID" \
  --target-port 8080 --ingress internal --min-replicas 1 --max-replicas 10
```

- A user-assigned identity exists before the application, so it can pull the first image. A system-assigned one cannot.
- `--ingress external` only for what the public must reach.
- `--min-replicas 0` saves money and adds a cold start.
- The CLI is for a trial. Production goes through Bicep or Terraform: `terraform-guide`.

Zero-downtime release: deployment slots on App Service (`az webapp deployment slot swap`), revisions with traffic split on Container Apps.

## Identity and secrets

- Managed identity everywhere Azure talks to Azure. No password, no key to rotate.
- Azure SQL: `Authentication=Active Directory Default` in the connection string, with a database user made for the identity.
- Remaining secrets in Key Vault, with Azure RBAC, purge protection, and a reference from the application (`@Microsoft.KeyVault(SecretUri=...)` on App Service).
- CI: workload identity federation (OIDC), never a client secret.
- Roles on a resource or a resource group. `Contributor` on the subscription is almost never needed.

## Network

- Private Endpoint **and** `publicNetworkAccess: Disabled` on databases, storage and Key Vault. The endpoint alone leaves the public door open.
- Private Endpoint needs its private DNS zone linked to the network. A name that still resolves to a public address is the first thing to check.
- Front Door or Application Gateway with WAF in front of public applications, and the origin locked to it.

## Reliability and cost

- Availability zones first. A second region only when the business needs it, and tested.
- A backup counts once a restore has been tried.
- One Log Analytics workspace per environment, with a daily cap and short retention: logs are often the surprise on the bill.
- Budget with an alert on each subscription, and owner and environment tags enforced by Azure Policy.
- Order of savings: delete what is unused, resize (`az advisor recommendation list --category Cost`), stop development at night, then commit with reservations.

## Before production

- [ ] No secret in application settings, managed identities in place
- [ ] No database, storage or vault reachable from the internet
- [ ] Zones, backup and a tested restore
- [ ] Alerts on errors, latency, saturation and budget
- [ ] Defender for Cloud on, recommendations read
- [ ] Everything described in code

Sources: learn.microsoft.com/azure/architecture, learn.microsoft.com/azure/well-architected, azure.microsoft.com/updates (retirements).
