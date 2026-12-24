---
name: ansible-playbook-builder
description: Ansible playbooks, roles and inventories. Use for idempotent tasks, handlers, variables, Vault, rolling updates, Molecule tests, ansible-lint. Triggers on "Ansible", "playbook", "ansible-playbook", "Ansible role", "ansible-vault".
---

# Ansible guide

## Layout

```
ansible.cfg   requirements.yml   site.yml
inventories/
  production/
    hosts.yml
    group_vars/all/vars.yml      # clear text, refers to vault_* names
    group_vars/all/vault.yml     # encrypted
    group_vars/web.yml
  staging/
roles/nginx/{defaults,tasks,handlers,templates,meta,molecule}/
```

One inventory folder per environment, and no default inventory in `ansible.cfg`: the target must be typed each time. For cloud machines, use a dynamic inventory plugin.

```ini
[defaults]
roles_path = roles
host_key_checking = True
forks = 20
callbacks_enabled = ansible.posix.profile_tasks

[ssh_connection]
pipelining = True
```

## Playbook

```yaml
---
- name: Configure the web servers
  hosts: web
  serial: ["1", "25%"]
  max_fail_percentage: 0
  roles:
    - role: nginx
  post_tasks:
    - name: Check that the site answers
      ansible.builtin.uri:
        url: "https://{{ inventory_hostname }}/health"
        status_code: 200
      delegate_to: localhost
      register: site_health
      until: site_health.status == 200
      retries: 5
      delay: 3
```

`serial: ["1", "25%"]` tries one machine, then a quarter at a time. `max_fail_percentage: 0` stops at the first failure.

## Role

```yaml
---
# roles/nginx/tasks/main.yml
- name: Install nginx
  ansible.builtin.package:
    name: nginx
    state: present
  become: true

- name: Write the configuration
  ansible.builtin.template:
    src: nginx.conf.j2
    dest: /etc/nginx/nginx.conf
    owner: root
    group: root
    mode: "0644"
    validate: nginx -t -c %s
  become: true
  notify: Reload nginx

- name: Start nginx now and at boot
  ansible.builtin.service:
    name: nginx
    state: started
    enabled: true
  become: true
```

```yaml
---
# roles/nginx/handlers/main.yml
- name: Reload nginx
  ansible.builtin.service:
    name: nginx
    state: reloaded
  become: true
```

- Role variables start with the role name (`nginx_port`), with a default in `defaults/`. `vars/` is nearly impossible to override.
- `validate` refuses a broken file before it replaces the good one.
- Facts: `ansible_facts['distribution']`, not `ansible_distribution`. The short form is on its way out.
- A machine without Python fails while facts are gathered, before `pre_tasks`. Bootstrap in a first play with `gather_facts: false` and `ansible.builtin.raw`.

## Commands that are not modules

```yaml
---
- name: Read the cluster state
  ansible.builtin.command: pg_lsclusters --no-header
  register: db_clusters
  changed_when: false
  check_mode: false

- name: Initialize the database
  ansible.builtin.command:
    cmd: /usr/local/bin/init-db
    creates: /var/lib/app/.initialized
  become: true
```

Look for a module first. With `command`, always say what `changed` means. Use `shell` only for a pipe, with `set -o pipefail` and `executable: /bin/bash`.

## Secrets

`ansible-vault encrypt inventories/production/group_vars/all/vault.yml`, and in `vars.yml`: `db_password: "{{ vault_db_password }}"`, so that a search finds where a value comes from.

- `no_log: true` on each task that handles one, and mind `--diff`: it prints templates.
- One vault password per environment (`--vault-id prod@prompt`).
- In CI, read the password from a script or a file, never from an argument.
- For several teams, use a secret manager: `secrets-management`.

## Traps

| Trap | Fix |
|---|---|
| `state: latest` | Upgrades by surprise. `present`, or a pinned version |
| `ignore_errors: true` | `failed_when` with the exact accepted case, or `block` / `rescue` |
| Handler lost after a failure | `--force-handlers`, or `meta: flush_handlers` before a check |
| `when: my_var` with a string | Conditions must be booleans: `my_var \| bool`, `my_list \| length > 0` |
| `mode: 644` | Read as a number. Always `"0644"` |
| Trusting `--check` alone | `command` and tasks that depend on a previous change are not simulated |

## Check

```bash
ansible-galaxy collection install -r requirements.yml     # versions pinned in the file
ansible-lint --profile production
ansible-playbook -i inventories/staging site.yml --check --diff --limit web01
ansible-playbook -i inventories/staging site.yml && ansible-playbook -i inventories/staging site.yml   # second run: changed=0
```

Molecule tests a role in a container: `molecule init scenario`, then `molecule test`, which also checks idempotence. Its Docker and Podman drivers come from `molecule-plugins[docker]`. On systemd, `service_facts` names the service `nginx.service`.

Sources: docs.ansible.com (playbook guide, ansible-lint rules, Molecule).
