---
name: docker-swarm-guide
description: Docker Swarm clusters, stacks and services. Use for quorum, overlay networks, rolling updates, rollbacks, Swarm secrets, node maintenance. Triggers on "Docker Swarm", "docker stack", "docker service", "overlay network".
---

# Docker Swarm guide

Swarm fits a small team that already has Compose files and a few nodes. Choose Kubernetes for autoscaling, fine-grained access rights, operators or many teams.

## Cluster

```bash
docker swarm init --advertise-addr 10.0.0.10
docker swarm join-token worker
docker node update --availability drain manager-1   # managers run no workload
```

- Odd number of managers: 3 survive one failure, 5 survive two. Never more than 7.
- Open between nodes only: 2377/tcp, 7946/tcp+udp, 4789/udp.
- `docker swarm update --autolock=true` protects the Raft keys on disk. Keep the unlock key elsewhere.
- **Quorum lost:** running services keep running, but nothing can be changed. On a surviving manager: `docker swarm init --force-new-cluster --advertise-addr <ip>`, then add managers again.

## Stack

```yaml
services:
  api:
    image: registry.example.com/api:${API_VERSION:?set API_VERSION}
    networks: [front, back]
    ports:
      - { target: 3000, published: 8080, protocol: tcp }
    secrets:
      - { source: db_password_v1, target: db_password }
    healthcheck:
      test: ["CMD", "wget", "-qO-", "http://127.0.0.1:3000/health"]
      interval: 10s
      timeout: 5s
      retries: 3
      start_period: 20s
    deploy:
      replicas: 3
      update_config:
        parallelism: 1
        order: start-first
        failure_action: rollback
        monitor: 30s
      restart_policy: { condition: on-failure, delay: 5s }
      resources:
        limits: { cpus: "0.50", memory: 256M }
        reservations: { memory: 128M }
      placement:
        constraints: ["node.role == worker"]
networks:
  front:
    driver: overlay
  back:
    driver: overlay
    driver_opts: { encrypted: "true" }
secrets:
  db_password_v1:
    external: true
```

```bash
API_VERSION=1.4.0 docker stack deploy --with-registry-auth --prune -c stack.yml shop
docker stack ps shop --no-trunc          # the reason a task failed is here
docker service logs --tail 100 -f shop_api
docker service rollback shop_api
```

## Secrets

```bash
openssl rand -base64 32 | tr -d '\n' | docker secret create db_password_v1 -
```

A secret cannot be changed in place. Create `db_password_v2`, update the service with `--secret-rm` and `--secret-add source=db_password_v2,target=db_password`, then remove the old one. `echo` adds a line break to the value and leaves it in the shell history.

## Traps

| Trap | Fix |
|---|---|
| Default `order: stop-first` | `start-first` for stateless services. Keep `stop-first` for a database: two copies on one volume corrupt it |
| No health check | A task counts as healthy as soon as it starts, so the rollback never triggers |
| Local volume and several nodes | The data stays on the first node. Pin the service with a label, or use network storage |
| `latest` | Nodes can run different versions, and rollback means nothing |
| `depends_on` | Ignored by `stack deploy`: the application must retry its connections |
| Drained node comes back | Tasks do not move back alone: `docker service update --force <service>` |

Maintenance: drain, wait for `docker node ps <node>` to be empty, update, set `--availability active`. One manager at a time.

Images: `docker-guide`. Sources: docs.docker.com/engine/swarm, docs.docker.com/engine/swarm/admin_guide.
