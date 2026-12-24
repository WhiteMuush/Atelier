---
name: supply-chain-security
description: Software supply chain. Use for pinned dependencies, SBOM, image signing with cosign, provenance, SLSA, signature checks at deployment. Triggers on "supply chain", "SBOM", "cosign", "sigstore", "SLSA", "provenance", "attestation", "sign the image".
---

# Supply chain security

Two questions: can someone put code in what we build, and can we prove that what runs is what we built?

## 1. What comes in

| Source | Rule |
|---|---|
| Libraries | Lock file in Git, install in frozen mode: `npm ci`, `pip install --require-hashes`, `uv sync --locked` |
| New versions | Renovate or Dependabot, with a delay of a few days: most malicious packages are found quickly |
| Install scripts | Off by default. Recent npm and pnpm block them: allow them package by package |
| Internal packages | Reserved scope or registry, against dependency confusion |
| Actions and CI components | Full commit, see `github-actions-expert` |
| Base images | Digest, from a registry you control |
| Tools downloaded in CI | Fixed version and checksum. Never `curl ... \| bash` on a moving address |

A new dependency is a decision: is it maintained, how many others does it bring, is the name exactly right?

## 2. Build, sign, prove

```yaml
name: Release
on:
  push:
    tags: ["v*"]

permissions: {}

jobs:
  image:
    runs-on: ubuntu-24.04
    timeout-minutes: 30
    permissions:
      contents: read
      packages: write
      id-token: write
      attestations: write
    env:
      IMAGE: ghcr.io/acme/shop-api
    steps:
      - uses: actions/checkout@3d3c42e5aac5ba805825da76410c181273ba90b1 # v7.0.1
        with:
          persist-credentials: false
      - uses: sigstore/cosign-installer@881c63bd87e38389154debd8331404ce7ca8a3ab # v4.1.4
      - name: Log in to the registry
        run: echo "$TOKEN" | docker login ghcr.io -u "$GITHUB_ACTOR" --password-stdin
        env:
          TOKEN: ${{ secrets.GITHUB_TOKEN }}
      - id: build
        uses: docker/build-push-action@c3c9e263c25d99ce0380d002d59b67737d91b0dc # v7.4.0
        with:
          push: true
          tags: ${{ env.IMAGE }}:${{ github.ref_name }}
      - name: Sign the digest
        run: cosign sign --yes "$IMAGE@$DIGEST"
        env:
          DIGEST: ${{ steps.build.outputs.digest }}
      - name: Provenance
        uses: actions/attest@1e69f48acb82d1966a394da916b4c1698aa569d6 # v4.2.2
        with:
          subject-name: ${{ env.IMAGE }}
          subject-digest: ${{ steps.build.outputs.digest }}
          push-to-registry: true
```

- **Sign the digest, never the tag.** A tag can point to another image a second later.
- Signing without a key uses the identity of the workflow: nothing to store or to rotate. The signature is written in a public log, with the name of the repository. For a private project, check that this is acceptable, or use a KMS key.
- The release job uses no cache that a pull request can write.
- cosign 3 writes a new signature format. Update the tools that verify before the ones that sign.

SBOM, made from the final image and attached to it:

```bash
trivy image --format cyclonedx --output sbom.json "$IMAGE@$DIGEST"
cosign attest --yes --type cyclonedx --predicate sbom.json "$IMAGE@$DIGEST"
```

An SBOM is useful the day a vulnerability comes out: keep it where you can search all of them.

## 3. Check before running

A signature that nobody checks protects nothing. Always give the expected identity: without it, a valid signature from anyone is accepted.

```bash
cosign verify "$IMAGE@$DIGEST" \
  --certificate-oidc-issuer https://token.actions.githubusercontent.com \
  --certificate-identity-regexp '^https://github\.com/acme/shop-api/\.github/workflows/release\.yml@refs/tags/v'
gh attestation verify "oci://$IMAGE@$DIGEST" --repo acme/shop-api
```

In the cluster, with Kyverno:

```yaml
apiVersion: policies.kyverno.io/v1
kind: ImageValidatingPolicy
metadata:
  name: signed-by-our-pipeline
spec:
  validationActions: [Audit]
  matchConstraints:
    resourceRules:
      - apiGroups: [""]
        apiVersions: [v1]
        operations: [CREATE, UPDATE]
        resources: [pods]
  matchImageReferences:
    - glob: ghcr.io/acme/*
  attestors:
    - name: pipeline
      cosign:
        keyless:
          identities:
            - issuer: https://token.actions.githubusercontent.com
              subjectRegExp: ^https://github\.com/acme/.+/\.github/workflows/release\.yml@refs/tags/v.+$
  validations:
    - expression: images.containers.map(image, verifyImageSignatures(image, [attestors.pipeline])).all(e, e > 0)
      message: The image is not signed by our release pipeline.
```

`Audit` first, then `Deny`. The policy only covers the images it matches: also refuse the other registries, see `kubernetes-hardening`.

## SLSA in short

| Build level | Means |
|---|---|
| L1 | Provenance exists |
| L2 | Signed by a hosted build service |
| L3 | The build is isolated, and the job cannot forge its own provenance |

The job above reaches L2. For L3, put the build in a reusable workflow that the projects cannot change. The level says how it was built, not that the code is safe.

## Where to start

1. Lock files and pinned actions. 2. Digests in production. 3. Signature and provenance. 4. Check at deployment. 5. SBOM search.

Sources: slsa.dev/spec, docs.sigstore.dev, docs.github.com/actions (artifact attestations), kyverno.io (ImageValidatingPolicy), scorecard.dev.
