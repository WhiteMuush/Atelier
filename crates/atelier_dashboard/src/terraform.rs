//! Terraform and OpenTofu outputs read as data: state addresses, the stored plan, diagnostics
//! and workspaces. Every parser reads the `-json` form, never the text meant for people.

use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
};

use serde::Deserialize;
use serde_json::Value;

/// The plan file Atelier writes and applies, so Apply never replans silently.
pub const PLAN_FILE: &str = "tfplan";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StateResource {
    pub address: String,
    /// `module.vpc`, or `None` for the root module.
    pub module: Option<String>,
    pub kind: String,
    pub name: String,
    /// The address to reach a machine at, read from its attributes in the state.
    pub ip: Option<String>,
    /// Its `name` attribute or `Name` tag, to match an Ansible host.
    pub label: Option<String>,
    /// Its provider id, so other resources can point at it.
    pub id: Option<String>,
    /// The ids it points at through `*_id` and `*_ids` attributes (subnet, network...).
    pub refs: Vec<String>,
}

/// Parses `show -json` (the whole state): every resource with its IP and label.
pub fn parse_state_show(show_json: &str) -> anyhow::Result<Vec<StateResource>> {
    let state: Value = serde_json::from_str(show_json)?;
    let mut resources = Vec::new();
    collect_resources(&state["values"]["root_module"], &mut resources);
    Ok(resources)
}

fn collect_resources(module: &Value, resources: &mut Vec<StateResource>) {
    for resource in module["resources"].as_array().into_iter().flatten() {
        let Some(address) = resource["address"].as_str() else {
            continue;
        };
        let Some(mut parsed) = parse_address(address) else {
            continue;
        };
        let values = &resource["values"];
        parsed.ip = find_ip(values);
        parsed.label = scalar(&values["name"])
            .or_else(|| scalar(&values["tags"]["Name"]))
            .or_else(|| scalar(&values["input"]["name"]));
        parsed.id = scalar(&values["id"]);
        collect_refs(values, true, &mut parsed.refs);
        resources.push(parsed);
    }
    for child in module["child_modules"].as_array().into_iter().flatten() {
        collect_resources(child, resources);
    }
}

/// Every id under a `*_id` or `*_ids` key, nested blocks included (the top `id` is its own).
fn collect_refs(values: &Value, top: bool, refs: &mut Vec<String>) {
    match values {
        Value::Object(map) => {
            for (key, value) in map {
                if top && key == "id" {
                    continue;
                }
                if key.ends_with("_id") || key.ends_with("_ids") {
                    let ids: Vec<&Value> = match value {
                        Value::Array(items) => items.iter().collect(),
                        other => vec![other],
                    };
                    for id in ids.into_iter().filter_map(Value::as_str) {
                        if !id.is_empty() && !refs.iter().any(|known| known == id) {
                            refs.push(id.to_string());
                        }
                    }
                } else if value.is_object() || value.is_array() {
                    collect_refs(value, false, refs);
                }
            }
        }
        Value::Array(items) => {
            for item in items {
                collect_refs(item, false, refs);
            }
        }
        _ => {}
    }
}

/// Resource types that hold other resources on a diagram: networks, then subnets.
pub fn network_rank(kind: &str, name: &str) -> Option<u8> {
    // Generic resources (terraform_data, null_resource) say what they stand for in their name.
    let kind = if kind == "terraform_data" || kind == "null_resource" {
        name.to_lowercase()
    } else {
        kind.to_lowercase()
    };
    let excluded = [
        "interface",
        "acl",
        "security",
        "peering",
        "route",
        "gateway",
        "endpoint",
    ];
    if excluded.iter().any(|word| kind.contains(word)) {
        return None;
    }
    if kind.contains("subnet") {
        Some(1)
    } else if kind.contains("vpc") || kind.contains("network") || kind.contains("vnet") {
        Some(0)
    } else {
        None
    }
}

const IP_KEYS: [&str; 9] = [
    "public_ip",
    "ipv4_address",
    "access_ip_v4",
    "default_ipv4_address",
    "nat_ip",
    "ip_address",
    "public_ip_address",
    "private_ip",
    "private_ip_address",
];

/// The first IPv4 address under a well-known key, public addresses first, nested blocks included.
fn find_ip(values: &Value) -> Option<String> {
    for key in IP_KEYS {
        if let Some(ip) = values[key].as_str().filter(|ip| is_ipv4(ip)) {
            return Some(ip.to_string());
        }
    }
    let children: Vec<&Value> = match values {
        Value::Object(map) => map.values().collect(),
        Value::Array(items) => items.iter().collect(),
        _ => return None,
    };
    children
        .into_iter()
        .filter(|child| child.is_object() || child.is_array())
        .find_map(find_ip)
}

fn is_ipv4(text: &str) -> bool {
    let parts: Vec<&str> = text.split('.').collect();
    parts.len() == 4 && parts.iter().all(|part| part.parse::<u8>().is_ok())
}

/// Resource types that are machines one can SSH into.
pub fn is_machine(kind: &str) -> bool {
    const MACHINES: [&str; 12] = [
        "aws_instance",
        "google_compute_instance",
        "azurerm_linux_virtual_machine",
        "azurerm_virtual_machine",
        "digitalocean_droplet",
        "hcloud_server",
        "linode_instance",
        "vultr_instance",
        "scaleway_instance_server",
        "openstack_compute_instance_v2",
        "proxmox_vm_qemu",
        "libvirt_domain",
    ];
    MACHINES.contains(&kind) || kind == "proxmox_virtual_environment_vm"
}

/// Resource types that hold data: destroying one loses it.
pub fn is_stateful(kind: &str) -> bool {
    [
        "db_instance",
        "rds_cluster",
        "sql_database",
        "sql_database_instance",
        "s3_bucket",
        "storage_bucket",
        "storage_account",
        "ebs_volume",
        "compute_disk",
        "managed_disk",
        "dynamodb_table",
        "elasticache",
        "efs_file_system",
        "volume",
        "database",
    ]
    .iter()
    .any(|pattern| kind.ends_with(pattern) || kind.contains(&format!("_{pattern}_")))
}

/// What the configuration itself says, read from the `.tf` files' text.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ConfigFacts {
    pub remote_backend: bool,
    pub pinned_version: bool,
    /// `type.name` of resources with `prevent_destroy = true`.
    pub protected: Vec<String>,
}

pub fn config_facts(files: &[String]) -> ConfigFacts {
    let mut facts = ConfigFacts::default();
    for text in files {
        let mut current: Option<String> = None;
        for line in text.lines() {
            let trimmed = line.trim();
            let words: Vec<&str> = trimmed.split_whitespace().collect();
            if !line.starts_with(char::is_whitespace) && !trimmed.is_empty() {
                current = match words.as_slice() {
                    ["resource", kind, name, ..] => Some(format!(
                        "{}.{}",
                        kind.trim_matches('"'),
                        name.trim_matches('"')
                    )),
                    _ => None,
                };
            }
            if words.first() == Some(&"backend") || trimmed.starts_with("cloud {") {
                facts.remote_backend = true;
            }
            if trimmed.starts_with("required_version") {
                facts.pinned_version = true;
            }
            let compact: String = trimmed.chars().filter(|c| !c.is_whitespace()).collect();
            if compact.starts_with("prevent_destroy=true")
                && let Some(current) = &current
            {
                facts.protected.push(current.clone());
            }
        }
    }
    facts
}

/// Parses `state list`: one address per line, `data.` sources included.
#[cfg(test)]
pub fn parse_state_list(output: &str) -> Vec<StateResource> {
    output
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .filter_map(parse_address)
        .collect()
}

fn parse_address(address: &str) -> Option<StateResource> {
    let parts = split_address(address);
    let mut index = 0;
    let mut modules = Vec::new();
    while parts.get(index) == Some(&"module") {
        modules.push(format!("module.{}", parts.get(index + 1)?));
        index += 2;
    }
    let rest = &parts[index..];
    let (kind, name) = match rest {
        ["data", kind, name] => (format!("data.{kind}"), name.to_string()),
        [kind, name] => (kind.to_string(), name.to_string()),
        _ => return None,
    };
    Some(StateResource {
        address: address.to_string(),
        module: (!modules.is_empty()).then(|| modules.join(".")),
        kind,
        name,
        ip: None,
        label: None,
        id: None,
        refs: Vec::new(),
    })
}

/// Splits on dots outside `[...]`, so `aws_s3_bucket.b["a.b"]` stays two parts.
fn split_address(address: &str) -> Vec<&str> {
    let mut parts = Vec::new();
    let mut depth = 0;
    let mut start = 0;
    for (index, char) in address.char_indices() {
        match char {
            '[' => depth += 1,
            ']' => depth -= 1,
            '.' if depth == 0 => {
                parts.push(&address[start..index]);
                start = index + 1;
            }
            _ => {}
        }
    }
    parts.push(&address[start..]);
    parts
}

/// Resources grouped by module (root first), then by type.
pub fn group_state(
    resources: &[StateResource],
) -> BTreeMap<Option<String>, BTreeMap<String, Vec<StateResource>>> {
    let mut groups: BTreeMap<_, BTreeMap<_, Vec<_>>> = BTreeMap::new();
    for resource in resources {
        groups
            .entry(resource.module.clone())
            .or_default()
            .entry(resource.kind.clone())
            .or_default()
            .push(resource.clone());
    }
    groups
}

/// The attributes worth a glance in a resource card, read from `show -json` (the whole state).
pub fn resource_card(show_json: &str, address: &str) -> anyhow::Result<Vec<(String, String)>> {
    let state: Value = serde_json::from_str(show_json)?;
    let resource = find_resource(&state["values"]["root_module"], address)
        .ok_or_else(|| anyhow::anyhow!("{address} is not in the state"))?;
    let values = &resource["values"];
    let mut card = Vec::new();
    for key in [
        "id",
        "name",
        "arn",
        "region",
        "location",
        "zone",
        "self_link",
    ] {
        if let Some(value) = scalar(&values[key]) {
            card.push((key.to_string(), value));
        }
    }
    if let Some(tags) = values["tags"].as_object() {
        let tags: Vec<String> = tags
            .iter()
            .filter_map(|(key, value)| Some(format!("{key}={}", scalar(value)?)))
            .collect();
        if !tags.is_empty() {
            card.push(("tags".into(), tags.join(", ")));
        }
    }
    if card.is_empty() {
        // Without the usual keys, the first plain values still tell what the resource is.
        if let Some(values) = values.as_object() {
            card.extend(
                values
                    .iter()
                    .filter_map(|(key, value)| Some((key.clone(), scalar(value)?)))
                    .take(6),
            );
        }
    }
    Ok(card)
}

fn find_resource<'a>(module: &'a Value, address: &str) -> Option<&'a Value> {
    if let Some(resource) = module["resources"]
        .as_array()?
        .iter()
        .find(|resource| resource["address"] == address)
    {
        return Some(resource);
    }
    module["child_modules"]
        .as_array()
        .into_iter()
        .flatten()
        .find_map(|child| find_resource(child, address))
}

fn scalar(value: &Value) -> Option<String> {
    match value {
        Value::String(text) if !text.is_empty() => Some(text.clone()),
        Value::Number(number) => Some(number.to_string()),
        Value::Bool(flag) => Some(flag.to_string()),
        _ => None,
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Change {
    Create,
    Update,
    Delete,
    /// Destroy then create (or the reverse): counts as one create and one destroy.
    Replace,
}

impl Change {
    pub fn symbol(self) -> &'static str {
        match self {
            Change::Create => "+",
            Change::Update => "~",
            Change::Delete => "-",
            Change::Replace => "-/+",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Change::Create => "create",
            Change::Update => "update in place",
            Change::Delete => "destroy",
            Change::Replace => "replace",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlannedChange {
    pub address: String,
    pub change: Change,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Plan {
    pub changes: Vec<PlannedChange>,
}

impl Plan {
    /// `(to create, to change, to destroy)`, counted the way Terraform counts them.
    pub fn summary(&self) -> (usize, usize, usize) {
        self.changes
            .iter()
            .fold((0, 0, 0), |(add, change, destroy), planned| {
                match planned.change {
                    Change::Create => (add + 1, change, destroy),
                    Change::Update => (add, change + 1, destroy),
                    Change::Delete => (add, change, destroy + 1),
                    Change::Replace => (add + 1, change, destroy + 1),
                }
            })
    }
}

/// Parses `show -json tfplan`: every resource change that is not a no-op or a read.
pub fn parse_plan(show_json: &str) -> anyhow::Result<Plan> {
    #[derive(Deserialize)]
    struct Show {
        #[serde(default)]
        resource_changes: Vec<ResourceChange>,
    }
    #[derive(Deserialize)]
    struct ResourceChange {
        address: String,
        change: Actions,
    }
    #[derive(Deserialize)]
    struct Actions {
        actions: Vec<String>,
    }
    let show: Show = serde_json::from_str(show_json)?;
    let changes = show
        .resource_changes
        .into_iter()
        .filter_map(|resource| {
            let actions: Vec<&str> = resource.change.actions.iter().map(String::as_str).collect();
            let change = match actions.as_slice() {
                ["create"] => Change::Create,
                ["update"] => Change::Update,
                ["delete"] => Change::Delete,
                ["delete", "create"] | ["create", "delete"] => Change::Replace,
                _ => return None,
            };
            Some(PlannedChange {
                address: resource.address,
                change,
            })
        })
        .collect();
    Ok(Plan { changes })
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Diagnostic {
    pub error: bool,
    pub summary: String,
    pub detail: String,
    pub file: Option<String>,
    pub line: Option<u32>,
}

#[derive(Deserialize)]
struct RawDiagnostic {
    severity: String,
    summary: String,
    #[serde(default)]
    detail: String,
    range: Option<Range>,
}

#[derive(Deserialize)]
struct Range {
    filename: String,
    start: Position,
}

#[derive(Deserialize)]
struct Position {
    line: u32,
}

impl From<RawDiagnostic> for Diagnostic {
    fn from(raw: RawDiagnostic) -> Self {
        Diagnostic {
            error: raw.severity == "error",
            summary: raw.summary,
            detail: raw.detail,
            file: raw.range.as_ref().map(|range| range.filename.clone()),
            line: raw.range.map(|range| range.start.line),
        }
    }
}

/// Parses `validate -json`.
pub fn parse_validate(output: &str) -> anyhow::Result<Vec<Diagnostic>> {
    #[derive(Deserialize)]
    struct Validate {
        #[serde(default)]
        diagnostics: Vec<RawDiagnostic>,
    }
    let validate: Validate = serde_json::from_str(output)?;
    Ok(validate.diagnostics.into_iter().map(Into::into).collect())
}

/// The diagnostics of a `plan -json` stream (one JSON message per line).
pub fn stream_diagnostics(output: &str) -> Vec<Diagnostic> {
    #[derive(Deserialize)]
    struct Message {
        #[serde(rename = "type")]
        kind: String,
        diagnostic: Option<RawDiagnostic>,
    }
    output
        .lines()
        .filter_map(|line| serde_json::from_str::<Message>(line).ok())
        .filter(|message| message.kind == "diagnostic")
        .filter_map(|message| message.diagnostic.map(Into::into))
        .collect()
}

/// Parses `fmt -check -list=true`: the files that need formatting, one per line.
pub fn parse_fmt_check(output: &str) -> Vec<String> {
    output
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .map(String::from)
        .collect()
}

/// Parses `workspace list`: `(name, current)`, the current one starting with `*`.
pub fn parse_workspaces(output: &str) -> Vec<(String, bool)> {
    output
        .lines()
        .filter_map(|line| {
            let line = line.trim();
            if line.is_empty() {
                return None;
            }
            Some(match line.strip_prefix('*') {
                Some(name) => (name.trim().to_string(), true),
                None => (line.to_string(), false),
            })
        })
        .collect()
}

/// The `.tf` file and line that declare `address`, looked up in the root and its subfolders.
pub fn find_declaration(root: &Path, address: &str) -> Option<(PathBuf, u32)> {
    let resource = parse_address(address)?;
    let name = resource.name.split('[').next()?;
    let (block, kind) = match resource.kind.strip_prefix("data.") {
        Some(kind) => ("data", kind),
        None => ("resource", resource.kind.as_str()),
    };
    let needle = format!("{block} \"{kind}\" \"{name}\"");
    tf_files(root, 3).into_iter().find_map(|file| {
        let text = std::fs::read_to_string(&file).ok()?;
        let index = text.lines().position(|line| {
            line.split_whitespace()
                .collect::<Vec<_>>()
                .join(" ")
                .starts_with(&needle)
        })?;
        Some((file, index as u32 + 1))
    })
}

pub(crate) fn tf_files(dir: &Path, depth: usize) -> Vec<PathBuf> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut files = Vec::new();
    let mut dirs = Vec::new();
    for entry in entries.filter_map(Result::ok) {
        let path = entry.path();
        if path.is_dir() {
            let hidden = entry.file_name().to_string_lossy().starts_with('.');
            if depth > 0 && !hidden {
                dirs.push(path);
            }
        } else if path.extension().is_some_and(|ext| ext == "tf") {
            files.push(path);
        }
    }
    files.sort();
    dirs.sort();
    for dir in dirs {
        files.extend(tf_files(&dir, depth - 1));
    }
    files
}

pub fn plan_args() -> Vec<String> {
    [
        "plan",
        "-input=false",
        "-json",
        &format!("-out={PLAN_FILE}"),
    ]
    .map(String::from)
    .to_vec()
}

pub fn show_plan_args() -> Vec<String> {
    vec!["show".into(), "-json".into(), PLAN_FILE.into()]
}

pub fn workspace_select_args(name: &str) -> anyhow::Result<Vec<String>> {
    let name = name.trim();
    anyhow::ensure!(
        !name.is_empty() && !name.starts_with('-') && !name.contains(char::is_whitespace),
        "a workspace name has no spaces and does not start with -"
    );
    Ok(vec!["workspace".into(), "select".into(), name.into()])
}

/// Only these workspaces are applied without the production guard.
pub fn is_dev_workspace(name: &str) -> bool {
    matches!(
        name.to_lowercase().as_str(),
        "default" | "dev" | "development" | "local" | "sandbox" | "test"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    const STATE_LIST: &str = "data.aws_ami.ubuntu
aws_instance.web[0]
aws_s3_bucket.assets[\"logs.v2\"]
module.vpc.aws_subnet.public_a
module.vpc.module.nat.aws_eip.this
";

    #[test]
    fn parses_and_groups_state_addresses() {
        let resources = parse_state_list(STATE_LIST);
        assert_eq!(resources.len(), 5);
        assert_eq!(resources[0].kind, "data.aws_ami");
        assert_eq!(resources[2].name, "assets[\"logs.v2\"]");
        assert_eq!(
            resources[4].module.as_deref(),
            Some("module.vpc.module.nat")
        );

        let groups = group_state(&resources);
        let modules: Vec<_> = groups.keys().cloned().collect();
        assert_eq!(
            modules,
            [
                None,
                Some("module.vpc".to_string()),
                Some("module.vpc.module.nat".to_string())
            ]
        );
        assert_eq!(groups[&None].len(), 3);
    }

    const SHOW_STATE: &str = r#"{"format_version":"1.0","terraform_version":"1.9.5","values":{"root_module":{"resources":[{"address":"aws_instance.web[0]","mode":"managed","type":"aws_instance","name":"web","index":0,"values":{"id":"i-0abc","ami":"ami-123","instance_type":"t3.micro","tags":{"Name":"web","env":"dev"},"user_data":null}}],"child_modules":[{"address":"module.vpc","resources":[{"address":"module.vpc.aws_subnet.public_a","type":"aws_subnet","name":"public_a","values":{"cidr_block":"10.0.1.0/24","map_public_ip_on_launch":true}}]}]}}}"#;

    #[test]
    fn reads_machines_from_the_state() {
        let show = r#"{"values":{"root_module":{"resources":[
{"address":"aws_instance.web","type":"aws_instance","name":"web","values":{"private_ip":"10.0.1.5","public_ip":"203.0.113.7","tags":{"Name":"web-1"}}},
{"address":"google_compute_instance.api","type":"google_compute_instance","name":"api","values":{"name":"api-1","network_interface":[{"network_ip":"10.1.0.2","access_config":[{"nat_ip":"198.51.100.4"}]}]}},
{"address":"aws_s3_bucket.logs","type":"aws_s3_bucket","name":"logs","values":{"bucket":"logs"}}]}}}"#;
        let resources = parse_state_show(show).unwrap();
        assert_eq!(resources[0].ip.as_deref(), Some("203.0.113.7"));
        assert_eq!(resources[0].label.as_deref(), Some("web-1"));
        assert_eq!(resources[1].ip.as_deref(), Some("198.51.100.4"));
        assert_eq!(resources[1].label.as_deref(), Some("api-1"));
        assert_eq!(resources[2].ip, None);
        assert!(is_machine("aws_instance") && !is_machine("aws_s3_bucket"));
        assert!(is_stateful("aws_s3_bucket") && is_stateful("aws_db_instance"));
        assert!(!is_stateful("aws_instance"));
        assert!(
            parse_state_show(r#"{"format_version":"1.0"}"#)
                .unwrap()
                .is_empty()
        );
    }

    #[test]
    fn reads_config_facts() {
        let main = "terraform {\n  required_version = \">= 1.6\"\n  backend \"s3\" {}\n}\n\nresource \"aws_db_instance\" \"main\" {\n  lifecycle {\n    prevent_destroy = true\n  }\n}\nresource \"aws_s3_bucket\" \"logs\" {}\n".to_string();
        let facts = config_facts(&[main]);
        assert!(facts.remote_backend && facts.pinned_version);
        assert_eq!(facts.protected, ["aws_db_instance.main"]);
        assert_eq!(
            config_facts(&["resource \"a\" \"b\" {}".into()]),
            ConfigFacts::default()
        );
    }

    #[test]
    fn builds_a_resource_card() {
        let card = resource_card(SHOW_STATE, "aws_instance.web[0]").unwrap();
        assert_eq!(
            card,
            [
                ("id".to_string(), "i-0abc".to_string()),
                ("tags".to_string(), "Name=web, env=dev".to_string())
            ]
        );
        let subnet = resource_card(SHOW_STATE, "module.vpc.aws_subnet.public_a").unwrap();
        assert_eq!(subnet[0], ("cidr_block".into(), "10.0.1.0/24".into()));
        assert!(resource_card(SHOW_STATE, "aws_instance.nope").is_err());
    }

    const SHOW_PLAN: &str = r#"{"format_version":"1.2","terraform_version":"1.9.5","resource_changes":[
{"address":"aws_instance.web[0]","type":"aws_instance","name":"web","change":{"actions":["update"]}},
{"address":"aws_s3_bucket.assets","type":"aws_s3_bucket","name":"assets","change":{"actions":["create"]}},
{"address":"aws_iam_role.old","type":"aws_iam_role","name":"old","change":{"actions":["delete"]}},
{"address":"aws_db_instance.main","type":"aws_db_instance","name":"main","change":{"actions":["delete","create"]}},
{"address":"data.aws_ami.ubuntu","type":"aws_ami","name":"ubuntu","change":{"actions":["read"]}},
{"address":"aws_vpc.main","type":"aws_vpc","name":"main","change":{"actions":["no-op"]}}]}"#;

    #[test]
    fn parses_a_plan() {
        let plan = parse_plan(SHOW_PLAN).unwrap();
        let changes: Vec<_> = plan.changes.iter().map(|c| c.change).collect();
        assert_eq!(
            changes,
            [
                Change::Update,
                Change::Create,
                Change::Delete,
                Change::Replace
            ]
        );
        assert_eq!(plan.summary(), (2, 1, 2));
        assert_eq!(
            parse_plan(r#"{"format_version":"1.2"}"#).unwrap(),
            Plan::default()
        );
    }

    const VALIDATE: &str = r#"{"format_version":"1.0","valid":false,"error_count":1,"warning_count":1,"diagnostics":[{"severity":"error","summary":"Unsupported argument","detail":"An argument named \"instance_typ\" is not expected here.","range":{"filename":"main.tf","start":{"line":12,"column":3,"byte":220},"end":{"line":12,"column":15,"byte":232}}},{"severity":"warning","summary":"Deprecated attribute","detail":""}]}"#;

    #[test]
    fn parses_validate_diagnostics() {
        let diagnostics = parse_validate(VALIDATE).unwrap();
        assert_eq!(diagnostics.len(), 2);
        assert!(diagnostics[0].error);
        assert_eq!(diagnostics[0].file.as_deref(), Some("main.tf"));
        assert_eq!(diagnostics[0].line, Some(12));
        assert!(!diagnostics[1].error);
        assert_eq!(diagnostics[1].line, None);
    }

    #[test]
    fn reads_diagnostics_from_a_plan_stream() {
        let stream = r#"{"@level":"info","@message":"Terraform 1.9.5","type":"version"}
{"@level":"error","@message":"Error: No value for required variable","type":"diagnostic","diagnostic":{"severity":"error","summary":"No value for required variable","detail":"The root module input variable \"region\" is not set.","range":{"filename":"variables.tf","start":{"line":1,"column":1,"byte":0}}}}"#;
        let diagnostics = stream_diagnostics(stream);
        assert_eq!(diagnostics.len(), 1);
        assert_eq!(diagnostics[0].file.as_deref(), Some("variables.tf"));
    }

    #[test]
    fn parses_workspaces_and_fmt() {
        assert_eq!(
            parse_workspaces("  default\n* staging\n  prod\n"),
            [
                ("default".to_string(), false),
                ("staging".to_string(), true),
                ("prod".to_string(), false)
            ]
        );
        assert_eq!(parse_fmt_check("main.tf\nmodules/vpc/main.tf\n").len(), 2);
        assert!(workspace_select_args("prod").is_ok());
        assert!(workspace_select_args("-chdir=x").is_err());
        assert!(is_dev_workspace("default"));
        assert!(!is_dev_workspace("staging"));
    }

    #[test]
    fn finds_where_a_resource_is_declared() {
        let root = std::env::temp_dir().join(format!("atelier-tf-{}", std::process::id()));
        std::fs::create_dir_all(root.join("modules/vpc")).unwrap();
        std::fs::write(
            root.join("main.tf"),
            "provider \"aws\" {}\n\nresource  \"aws_instance\" \"web\" {\n}\n",
        )
        .unwrap();
        std::fs::write(
            root.join("modules/vpc/main.tf"),
            "data \"aws_ami\" \"ubuntu\" {}\n",
        )
        .unwrap();
        assert_eq!(
            find_declaration(&root, "aws_instance.web[0]"),
            Some((root.join("main.tf"), 3))
        );
        assert_eq!(
            find_declaration(&root, "module.vpc.data.aws_ami.ubuntu"),
            Some((root.join("modules/vpc/main.tf"), 1))
        );
        assert_eq!(find_declaration(&root, "aws_vpc.main"), None);
        std::fs::remove_dir_all(root).unwrap();
    }
}
