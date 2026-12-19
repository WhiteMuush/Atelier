//! Ansible read as data: project detection, the `ansible-inventory --list` JSON, playbooks,
//! the `PLAY RECAP` of a run and `ansible-lint --parseable`.

use std::{
    collections::{BTreeMap, BTreeSet},
    path::Path,
};

use serde_json::{Map, Value};

use crate::production;

const INVENTORY_FILES: [&str; 7] = [
    "inventory",
    "inventory.ini",
    "inventory.yaml",
    "inventory.yml",
    "hosts",
    "hosts.ini",
    "hosts.yml",
];

/// The inventory to pass with `-i`: none when `ansible.cfg` already names one.
pub fn inventory_arg(root: &Path) -> Option<String> {
    if root.join("ansible.cfg").is_file() {
        return None;
    }
    INVENTORY_FILES
        .iter()
        .find(|name| root.join(name).exists())
        .map(|name| name.to_string())
}

pub fn is_ansible_project(root: &Path) -> bool {
    root.join("ansible.cfg").is_file()
        || root.join("playbooks").is_dir()
        || INVENTORY_FILES.iter().any(|name| root.join(name).exists())
        || !find_playbooks(root).is_empty()
}

/// YAML files of the root and `playbooks/` whose plays start with `- hosts:` or import one.
pub fn find_playbooks(root: &Path) -> Vec<String> {
    let mut playbooks = Vec::new();
    for dir in ["", "playbooks"] {
        let Ok(entries) = std::fs::read_dir(root.join(dir)) else {
            continue;
        };
        let mut found: Vec<String> = entries
            .filter_map(Result::ok)
            .filter(|entry| {
                let path = entry.path();
                path.is_file()
                    && path
                        .extension()
                        .is_some_and(|ext| ext == "yml" || ext == "yaml")
                    && std::fs::read_to_string(&path).is_ok_and(|text| is_playbook(&text))
            })
            .map(|entry| {
                let name = entry.file_name().to_string_lossy().into_owned();
                if dir.is_empty() {
                    name
                } else {
                    format!("{dir}/{name}")
                }
            })
            .collect();
        found.sort();
        playbooks.extend(found);
    }
    playbooks
}

/// The `hosts:` value of every play of a playbook.
pub fn playbook_hosts(text: &str) -> Vec<String> {
    let Ok(serde_yaml::Value::Sequence(plays)) = serde_yaml::from_str::<serde_yaml::Value>(text)
    else {
        return Vec::new();
    };
    plays
        .iter()
        .filter_map(|play| match play.get("hosts")? {
            serde_yaml::Value::String(hosts) => Some(hosts.clone()),
            serde_yaml::Value::Sequence(hosts) => Some(
                hosts
                    .iter()
                    .filter_map(|host| host.as_str())
                    .collect::<Vec<_>>()
                    .join(","),
            ),
            _ => None,
        })
        .collect()
}

/// A playbook is a YAML list of plays: mappings with `hosts`, or imports of other playbooks.
fn is_playbook(text: &str) -> bool {
    let Ok(serde_yaml::Value::Sequence(plays)) = serde_yaml::from_str::<serde_yaml::Value>(text)
    else {
        return false;
    };
    plays.iter().any(|play| {
        [
            "hosts",
            "import_playbook",
            "ansible.builtin.import_playbook",
        ]
        .iter()
        .any(|key| play.get(key).is_some())
    })
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Inventory {
    /// Groups with at least one host, hosts of child groups included, sorted by name.
    pub groups: Vec<(String, Vec<String>)>,
    pub hostvars: BTreeMap<String, Map<String, Value>>,
}

/// Parses `ansible-inventory --list`.
pub fn parse_inventory(json: &str) -> anyhow::Result<Inventory> {
    let root: Map<String, Value> = serde_json::from_str(json)?;
    let hostvars: BTreeMap<String, Map<String, Value>> = root
        .get("_meta")
        .and_then(|meta| meta.get("hostvars"))
        .and_then(Value::as_object)
        .map(|vars| {
            vars.iter()
                .map(|(host, vars)| (host.clone(), vars.as_object().cloned().unwrap_or_default()))
                .collect()
        })
        .unwrap_or_default();
    let mut groups = Vec::new();
    for name in root.keys() {
        if name == "_meta" || name == "all" {
            continue;
        }
        let mut hosts = BTreeSet::new();
        collect_hosts(&root, name, &mut hosts, 0);
        if !hosts.is_empty() {
            groups.push((name.clone(), hosts.into_iter().collect()));
        }
    }
    groups.sort();
    Ok(Inventory { groups, hostvars })
}

fn collect_hosts(
    root: &Map<String, Value>,
    group: &str,
    hosts: &mut BTreeSet<String>,
    depth: usize,
) {
    let Some(group) = root.get(group) else {
        return;
    };
    for host in group["hosts"].as_array().into_iter().flatten() {
        if let Some(host) = host.as_str() {
            hosts.insert(host.to_string());
        }
    }
    if depth < 16 {
        for child in group["children"].as_array().into_iter().flatten() {
            if let Some(child) = child.as_str() {
                collect_hosts(root, child, hosts, depth + 1);
            }
        }
    }
}

impl Inventory {
    fn var(&self, host: &str, key: &str) -> Option<String> {
        match self.hostvars.get(host)?.get(key)? {
            Value::String(text) => Some(text.clone()),
            Value::Number(number) => Some(number.to_string()),
            _ => None,
        }
    }

    /// The address shown next to a host: `ansible_host`, with the port when it is not 22.
    pub fn address(&self, host: &str) -> String {
        let address = self
            .var(host, "ansible_host")
            .unwrap_or_else(|| host.to_string());
        match self.var(host, "ansible_port") {
            Some(port) if port != "22" => format!("{address}:{port}"),
            _ => address,
        }
    }

    /// The variables worth a glance in a host card.
    pub fn card(&self, host: &str) -> Vec<(String, String)> {
        let groups: Vec<&str> = self
            .groups
            .iter()
            .filter(|(_, hosts)| hosts.iter().any(|h| h == host))
            .map(|(name, _)| name.as_str())
            .collect();
        let mut card: Vec<(String, String)> = [
            "ansible_host",
            "ansible_user",
            "ansible_port",
            "ansible_connection",
            "env",
            "environment",
        ]
        .into_iter()
        .filter_map(|key| Some((key.to_string(), self.var(host, key)?)))
        .collect();
        if !groups.is_empty() {
            card.push(("groups".into(), groups.join(", ")));
        }
        card
    }

    pub fn ssh_command(&self, host: &str) -> String {
        let address = self
            .var(host, "ansible_host")
            .unwrap_or_else(|| host.to_string());
        let target = match self.var(host, "ansible_user") {
            Some(user) => format!("{user}@{address}"),
            None => address,
        };
        match self.var(host, "ansible_port") {
            Some(port) if port != "22" => format!("ssh -p {port} {target}"),
            _ => format!("ssh {target}"),
        }
    }

    fn hosts_of(&self, pattern: &str) -> Vec<String> {
        if pattern == "all" || pattern == "*" {
            return self.hostvars.keys().cloned().collect();
        }
        if let Some((_, hosts)) = self.groups.iter().find(|(name, _)| name == pattern) {
            return hosts.clone();
        }
        vec![pattern.to_string()]
    }

    /// The inventory hosts a play's `hosts:` value targets (`a:b`, `a,b`, `!c` and `&d` read
    /// as a plain union, which is enough to draw links).
    pub fn targeted(&self, patterns: &[String]) -> Vec<String> {
        let mut hosts = BTreeSet::new();
        for pattern in patterns {
            for part in pattern.split([':', ',']) {
                let part = part.trim();
                if part.is_empty() || part.starts_with('!') {
                    continue;
                }
                let part = part.trim_start_matches('&');
                for host in self.hosts_of(part) {
                    if self.hostvars.contains_key(&host) {
                        hosts.insert(host);
                    }
                }
            }
        }
        hosts.into_iter().collect()
    }

    pub fn var_of(&self, host: &str, key: &str) -> Option<String> {
        self.var(host, key)
    }

    /// The production name the user must type before acting on `pattern` (a host, a group or
    /// `all`): the pattern itself, a production group of a targeted host, or its `env`.
    pub fn production_target(&self, pattern: &str) -> Option<String> {
        if production::is_production(pattern) {
            return Some(pattern.to_string());
        }
        let targeted = self.hosts_of(pattern);
        for host in &targeted {
            if production::is_production(host) {
                return Some(host.clone());
            }
            for key in ["env", "environment"] {
                if self
                    .var(host, key)
                    .is_some_and(|env| production::is_production(&env))
                {
                    return Some(host.clone());
                }
            }
        }
        self.groups
            .iter()
            .find(|(name, hosts)| {
                production::is_production(name) && hosts.iter().any(|h| targeted.contains(h))
            })
            .map(|(name, _)| name.clone())
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct HostRecap {
    pub host: String,
    pub ok: u32,
    pub changed: u32,
    pub unreachable: u32,
    pub failed: u32,
    pub skipped: u32,
}

impl HostRecap {
    pub fn summary(&self) -> String {
        format!(
            "ok={} changed={} failed={} unreachable={} skipped={}",
            self.ok, self.changed, self.failed, self.unreachable, self.skipped
        )
    }
}

/// The per-host lines after the last `PLAY RECAP` of an `ansible-playbook` output.
pub fn parse_recap(output: &str) -> Vec<HostRecap> {
    let Some(start) = output.rfind("PLAY RECAP") else {
        return Vec::new();
    };
    output[start..]
        .lines()
        .skip(1)
        .filter_map(|line| {
            let (host, counts) = line.split_once(" : ")?;
            let mut recap = HostRecap {
                host: host.trim().to_string(),
                ..HostRecap::default()
            };
            for pair in counts.split_whitespace() {
                let (key, value) = pair.split_once('=')?;
                let value = value.parse().ok()?;
                match key {
                    "ok" => recap.ok = value,
                    "changed" => recap.changed = value,
                    "unreachable" => recap.unreachable = value,
                    "failed" => recap.failed = value,
                    "skipped" => recap.skipped = value,
                    _ => {}
                }
            }
            (!recap.host.is_empty()).then_some(recap)
        })
        .collect()
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LintFinding {
    pub file: String,
    pub line: u32,
    pub rule: String,
    pub message: String,
}

/// Parses `ansible-lint --parseable`: `file:line[:column]: rule: message`, or the older
/// `file:line: [E301] message`.
pub fn parse_lint(output: &str) -> Vec<LintFinding> {
    output
        .lines()
        .filter_map(|line| {
            let (file, rest) = line.split_once(':')?;
            let (line_number, mut rest) = rest.split_once(':')?;
            let line_number: u32 = line_number.trim().parse().ok()?;
            if let Some((column, after)) = rest.split_once(':')
                && column.trim().parse::<u32>().is_ok()
            {
                rest = after;
            }
            let rest = rest.trim();
            let (rule, message) = if let Some(after) = rest.strip_prefix('[') {
                let (rule, message) = after.split_once(']')?;
                (rule.to_string(), message.trim().to_string())
            } else {
                let (rule, message) = rest.split_once(": ")?;
                (rule.trim().to_string(), message.trim().to_string())
            };
            Some(LintFinding {
                file: file.trim().to_string(),
                line: line_number,
                rule,
                message,
            })
        })
        .collect()
}

fn with_inventory(mut args: Vec<String>, inventory: Option<&str>) -> Vec<String> {
    if let Some(inventory) = inventory {
        args.push("-i".into());
        args.push(inventory.into());
    }
    args
}

fn checked_pattern(pattern: &str) -> anyhow::Result<&str> {
    let pattern = pattern.trim();
    anyhow::ensure!(
        !pattern.is_empty() && !pattern.starts_with('-') && !pattern.contains(char::is_whitespace),
        "a host or group name has no spaces and does not start with -"
    );
    Ok(pattern)
}

pub fn inventory_args(inventory: Option<&str>) -> Vec<String> {
    with_inventory(vec!["--list".into()], inventory)
}

pub fn playbook_args(
    playbook: &str,
    limit: Option<&str>,
    inventory: Option<&str>,
) -> anyhow::Result<Vec<String>> {
    let mut args = vec![playbook.to_string()];
    if let Some(limit) = limit {
        args.push("--limit".into());
        args.push(checked_pattern(limit)?.into());
    }
    Ok(with_inventory(args, inventory))
}

pub fn ping_args(pattern: &str, inventory: Option<&str>) -> anyhow::Result<Vec<String>> {
    let args = vec![checked_pattern(pattern)?.into(), "-m".into(), "ping".into()];
    Ok(with_inventory(args, inventory))
}

pub fn shell_args(
    pattern: &str,
    command: &str,
    inventory: Option<&str>,
) -> anyhow::Result<Vec<String>> {
    let command = command.trim();
    anyhow::ensure!(!command.is_empty(), "the command is empty");
    let args = vec![
        checked_pattern(pattern)?.into(),
        "-m".into(),
        "shell".into(),
        "-a".into(),
        command.into(),
    ];
    Ok(with_inventory(args, inventory))
}

/// `program args…` quoted for the terminal's shell.
pub fn shell_line(program: &str, args: &[String]) -> String {
    let mut line = program.to_string();
    for arg in args {
        line.push(' ');
        if arg
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "-_./=:@,".contains(c))
        {
            line.push_str(arg);
        } else {
            line.push('\'');
            line.push_str(&arg.replace('\'', r"'\''"));
            line.push('\'');
        }
    }
    line
}

#[cfg(test)]
mod tests {
    use super::*;

    // `ansible-inventory --list` on an inventory with a parent group, an ungrouped host and vars.
    const INVENTORY: &str = r#"{
    "_meta": {
        "hostvars": {
            "db1": {"ansible_host": "10.0.2.10", "ansible_user": "admin", "env": "production"},
            "web1": {"ansible_host": "10.0.1.11", "ansible_port": 2222, "ansible_user": "deploy"},
            "web2": {"ansible_host": "10.0.1.12"},
            "lab": {}
        }
    },
    "all": {"children": ["ungrouped", "staging", "databases"]},
    "databases": {"hosts": ["db1"]},
    "staging": {"children": ["webservers"]},
    "webservers": {"hosts": ["web1", "web2"], "vars": {"http_port": 80}},
    "ungrouped": {"hosts": ["lab"]}
}"#;

    #[test]
    fn parses_an_inventory() {
        let inventory = parse_inventory(INVENTORY).unwrap();
        let groups: Vec<(&str, usize)> = inventory
            .groups
            .iter()
            .map(|(name, hosts)| (name.as_str(), hosts.len()))
            .collect();
        assert_eq!(
            groups,
            [
                ("databases", 1),
                ("staging", 2),
                ("ungrouped", 1),
                ("webservers", 2)
            ]
        );
        assert_eq!(inventory.address("web1"), "10.0.1.11:2222");
        assert_eq!(inventory.address("lab"), "lab");
        assert_eq!(
            inventory.ssh_command("web1"),
            "ssh -p 2222 deploy@10.0.1.11"
        );
        assert_eq!(inventory.ssh_command("web2"), "ssh 10.0.1.12");
        let card = inventory.card("web1");
        assert_eq!(card[0], ("ansible_host".into(), "10.0.1.11".into()));
        assert_eq!(
            card.last().unwrap(),
            &("groups".into(), "staging, webservers".into())
        );
    }

    #[test]
    fn resolves_play_targets() {
        let inventory = parse_inventory(INVENTORY).unwrap();
        let hosts = playbook_hosts("- hosts: webservers:databases\n  tasks: []\n- hosts: [lab]\n");
        assert_eq!(hosts, ["webservers:databases", "lab"]);
        assert_eq!(inventory.targeted(&hosts), ["db1", "lab", "web1", "web2"]);
        assert_eq!(inventory.targeted(&["all:!db1".into()]).len(), 4);
        assert!(inventory.targeted(&["nothing".into()]).is_empty());
    }

    #[test]
    fn guards_production_targets() {
        let inventory = parse_inventory(INVENTORY).unwrap();
        assert_eq!(inventory.production_target("db1").as_deref(), Some("db1"));
        assert_eq!(
            inventory.production_target("databases").as_deref(),
            Some("db1")
        );
        assert_eq!(inventory.production_target("all").as_deref(), Some("db1"));
        assert_eq!(inventory.production_target("webservers"), None);
        assert_eq!(
            inventory.production_target("prod-web").as_deref(),
            Some("prod-web")
        );
    }

    const RUN: &str = "PLAY [webservers] **************************************************************

TASK [Gathering Facts] *********************************************************
ok: [web1]
fatal: [web2]: UNREACHABLE! => {\"changed\": false, \"unreachable\": true}

PLAY RECAP *********************************************************************
web1                       : ok=4    changed=2    unreachable=0    failed=0    skipped=1    rescued=0    ignored=0
web2                       : ok=0    changed=0    unreachable=1    failed=0    skipped=0    rescued=0    ignored=0
";

    #[test]
    fn parses_a_play_recap() {
        let recap = parse_recap(RUN);
        assert_eq!(recap.len(), 2);
        assert_eq!(
            recap[0],
            HostRecap {
                host: "web1".into(),
                ok: 4,
                changed: 2,
                unreachable: 0,
                failed: 0,
                skipped: 1,
            }
        );
        assert_eq!(recap[1].unreachable, 1);
        assert!(parse_recap("no recap here").is_empty());
    }

    #[test]
    fn parses_lint_findings() {
        let output = "site.yml:4: yaml[truthy]: Truthy value should be one of [false, true]
roles/web/tasks/main.yml:12:7: name[missing]: All tasks should be named.
old.yml:9: [E301] Commands should not change things if nothing needs doing
Passed: 0 failure(s), 3 warning(s)";
        let findings = parse_lint(output);
        assert_eq!(findings.len(), 3);
        assert_eq!(findings[0].rule, "yaml[truthy]");
        assert_eq!(
            findings[0].message,
            "Truthy value should be one of [false, true]"
        );
        assert_eq!(findings[1].file, "roles/web/tasks/main.yml");
        assert_eq!(findings[1].line, 12);
        assert_eq!(findings[2].rule, "E301");
    }

    #[test]
    fn detects_projects_and_playbooks() {
        let root = std::env::temp_dir().join(format!("atelier-ansible-{}", std::process::id()));
        std::fs::create_dir_all(root.join("playbooks")).unwrap();
        std::fs::write(root.join("docker-compose.yml"), "services:\n  web: {}\n").unwrap();
        assert!(!is_ansible_project(&root.join("missing")));
        std::fs::write(
            root.join("tasks.yml"),
            "- name: Not a play\n  apt: {name: git}\n",
        )
        .unwrap();
        std::fs::write(root.join("site.yml"), "---\n- name: Web\n  hosts: web\n").unwrap();
        std::fs::write(root.join("playbooks/db.yaml"), "- hosts: db\n  tasks: []\n").unwrap();
        std::fs::write(
            root.join("playbooks/all.yml"),
            "- import_playbook: db.yaml\n",
        )
        .unwrap();
        assert_eq!(
            find_playbooks(&root),
            ["site.yml", "playbooks/all.yml", "playbooks/db.yaml"]
        );
        assert!(is_ansible_project(&root));
        assert_eq!(inventory_arg(&root), None);
        std::fs::write(root.join("hosts"), "[web]\nweb1\n").unwrap();
        assert_eq!(inventory_arg(&root).as_deref(), Some("hosts"));
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn builds_commands() {
        assert_eq!(
            playbook_args("site.yml", Some("web1"), Some("hosts")).unwrap(),
            ["site.yml", "--limit", "web1", "-i", "hosts"]
        );
        assert!(playbook_args("site.yml", Some("--become"), None).is_err());
        let args = shell_args("web", "df -h /", None).unwrap();
        assert_eq!(
            shell_line("ansible", &args),
            "ansible web -m shell -a 'df -h /'"
        );
        assert!(shell_args("web", "  ", None).is_err());
        assert_eq!(ping_args("all", None).unwrap(), ["all", "-m", "ping"]);
    }
}
