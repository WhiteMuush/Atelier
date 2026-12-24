---
name: docker-guide
description: Dockerfiles, Compose files and container hardening. Use for multi-stage builds, image size, build secrets, non-root users, health checks, compose hardening. Triggers on "Dockerfile", "docker build", "docker-compose", "compose.yaml", "container image".
---

# Docker guide

Each line of a production Dockerfile must reduce the attack surface, reduce the size, or make the build repeatable.

## Dockerfile

```dockerfile
# syntax=docker/dockerfile:1
FROM node:24-alpine AS build
WORKDIR /app
COPY package*.json ./
RUN npm ci
COPY . .
RUN npm run build && npm prune --omit=dev

FROM node:24-alpine
WORKDIR /app
ENV NODE_ENV=production
COPY --from=build /app/node_modules ./node_modules
COPY --from=build /app/dist ./dist
USER 1000
EXPOSE 3000
HEALTHCHECK --interval=30s --timeout=3s CMD ["node", "-e", "fetch('http://127.0.0.1:3000/health').then(r=>process.exit(r.ok?0:1),()=>process.exit(1))"]
ENTRYPOINT ["node", "dist/main.js"]
```

- **Install all dependencies to build, prune after.** `npm ci --omit=dev` before the build removes the compiler the build needs.
- **Numeric `USER`.** Kubernetes cannot check `runAsNonRoot` against a name and refuses to start the pod.
- **Leave the code owned by root.** The process can read it and cannot rewrite it.
- **Exec form** (`["node", ...]`): the shell form does not pass SIGTERM on, so every stop waits for the kill timeout.
- **Copy the lock file before the sources**, or each code change reinstalls everything.
- Pin the exact version, and the digest in production (`image:1.2.3@sha256:...`). Let Renovate or Dependabot update it. Never `latest`.
- Compiled languages: end on distroless or `scratch`. Debug with `docker debug` or `kubectl debug`, not with a shell in the image.

`.dockerignore` is required: `.git`, `.env*`, `*.pem`, `*.key`, `node_modules`, `.ssh`.

## Build secrets

`ARG`, `ENV`, a copied `.env`, or a file deleted in a later `RUN` all stay readable in the image.

```dockerfile
RUN --mount=type=secret,id=npm_token,env=NPM_TOKEN npm ci
```

```bash
docker build --secret id=npm_token,src=./npm_token.txt -t app:1.0.0 .
```

At runtime, mount secrets as files. See `secrets-management`.

## Compose

```yaml
services:
  app:
    image: registry.example.com/app:1.0.0
    user: "1000:1000"
    read_only: true
    tmpfs: [/tmp]
    cap_drop: [ALL]
    security_opt: ["no-new-privileges:true"]
    ports: ["127.0.0.1:3000:3000"]
    restart: unless-stopped
    deploy:
      resources:
        limits: { cpus: "0.50", memory: 256M }
    depends_on:
      db: { condition: service_healthy }
  db:
    image: postgres:18-alpine
    environment:
      POSTGRES_PASSWORD_FILE: /run/secrets/db_password
    secrets: [db_password]
    volumes: ["db-data:/var/lib/postgresql"]
    healthcheck:
      test: ["CMD-SHELL", "pg_isready -U postgres"]
      interval: 10s
      retries: 5
volumes:
  db-data:
secrets:
  db_password:
    file: ./secrets/db_password.txt
```

## Traps

| Trap | What happens |
|---|---|
| `ports: "3000:3000"` | Published on every interface, and Docker's rules bypass `ufw`. Bind to `127.0.0.1` |
| Health check with `curl` | Missing from alpine and distroless images, so the container is always unhealthy |
| Expecting a restart when unhealthy | Docker alone only reports it. Swarm and Kubernetes act, and Kubernetes ignores `HEALTHCHECK` |
| Adding back `NET_BIND_SERVICE` | Only needed below port 1024 |
| Mounting `/var/run/docker.sock` | Same as giving root on the host |
| `privileged`, `network_mode: host`, `seccomp=unconfined` | Removes the isolation. Needs a written reason |
| Postgres 18 volume on `/var/lib/postgresql/data` | The image moved its data folder: mount `/var/lib/postgresql` |

## Check

```bash
hadolint Dockerfile
docker compose config --quiet
trivy image --severity HIGH,CRITICAL --ignore-unfixed --exit-code 1 app:1.0.0
docker run --rm --entrypoint id app:1.0.0      # must not be uid=0
```

Scans in CI: `devsecops-pipeline`. SBOM and signature: `supply-chain-security`.

Sources: docs.docker.com/build/building/best-practices, docs.docker.com/build/building/secrets, CIS Docker Benchmark.
