//! The Map: the whole DevOps chain of a project as cards and links, from the CI to what runs.
//! Every card says what is in place and what is wrong; ghost cards say what is missing and
//! struck cards what could go. Each verdict comes from a written rule and carries its reason.

use std::path::PathBuf;

use crate::{
    ansible::Inventory,
    pipeline::{Check, Pipeline, Role},
    probes::Workload,
    terraform::{self, ConfigFacts, StateResource},
};

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Layer {
    Ci,
    Build,
    Config,
    Infra,
    Runtime,
}

impl Layer {
    pub const ALL: [Layer; 5] = [
        Layer::Ci,
        Layer::Build,
        Layer::Config,
        Layer::Infra,
        Layer::Runtime,
    ];

    pub fn title(self) -> &'static str {
        match self {
            Layer::Ci => "Code & CI",
            Layer::Build => "Build",
            Layer::Config => "Configuration",
            Layer::Infra => "Infrastructure",
            Layer::Runtime => "Runtime",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Status {
    Ok,
    Warning,
    Error,
    /// Missing: worth adding.
    Ghost,
    /// In place but useless or stale: worth removing.
    Remove,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Target {
    None,
    File {
        path: PathBuf,
        line: Option<u32>,
    },
    Container {
        name: String,
    },
    DanglingImages,
    Resource {
        address: String,
    },
    Machine {
        /// The Terraform address, when Terraform created it.
        address: Option<String>,
        /// The Ansible inventory name, when the inventory knows it.
        host: Option<String>,
        ssh: String,
        playbooks: Vec<String>,
    },
    Playbook {
        path: String,
    },
    Workload {
        namespace: String,
        resource: String,
    },
    Release {
        name: String,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Node {
    pub layer: Layer,
    pub title: String,
    pub detail: String,
    pub status: Status,
    /// Why the card is not plainly fine, one short sentence each.
    pub reasons: Vec<String>,
    pub target: Target,
    /// What to ask the agent, for cards it can act on.
    pub prompt: Option<String>,
}

impl Node {
    fn new(
        layer: Layer,
        title: impl Into<String>,
        detail: impl Into<String>,
        target: Target,
    ) -> Self {
        Node {
            layer,
            title: title.into(),
            detail: detail.into(),
            status: Status::Ok,
            reasons: Vec::new(),
            target,
            prompt: None,
        }
    }

    fn ghost(layer: Layer, title: &str, reason: &str) -> Self {
        let mut node = Node::new(layer, title, "missing", Target::None);
        node.status = Status::Ghost;
        node.reasons.push(reason.to_string());
        node.prompt = Some(format!(
            "Add this to the project: {title}. Why it matters: {reason} Follow the conventions \
             already in the repository, keep the change minimal, and explain what you changed."
        ));
        node
    }

    /// Adds a problem: the card turns orange, or red for `error`, and never back to fine.
    fn flag(&mut self, reason: impl Into<String>, error: bool) {
        self.reasons.push(reason.into());
        self.status = match (self.status, error) {
            (Status::Error, _) | (_, true) => Status::Error,
            (Status::Ok, false) => Status::Warning,
            (status, false) => status,
        };
    }

    fn mark_removable(&mut self, reason: impl Into<String>, prompt: Option<String>) {
        self.reasons.push(reason.into());
        self.status = Status::Remove;
        self.prompt = prompt;
    }
}

#[derive(Default)]
pub struct Input {
    pub root_name: String,
    pub pipeline: Option<(Pipeline, Vec<Check>)>,
    pub dockerfile: Option<String>,
    pub dockerignore: bool,
    /// `(name, state, status, image)` of every container.
    pub containers: Vec<(String, String, String, String)>,
    pub dangling_images: usize,
    pub terraform: Option<(Vec<StateResource>, ConfigFacts)>,
    /// The inventory and every playbook with the `hosts:` of its plays.
    pub ansible: Option<(Inventory, Vec<(String, Vec<String>)>)>,
    pub workloads: Vec<Workload>,
    /// `(name, status, chart)` of every Helm release.
    pub releases: Vec<(String, String, String)>,
    /// The image repository of the chart in the project, from `values.yaml`.
    pub chart_image: Option<String>,
}

#[derive(Default, Debug)]
pub struct Map {
    pub nodes: Vec<Node>,
    /// `(from, to)` indices into `nodes`, always from an earlier layer or the same one.
    pub edges: Vec<(usize, usize)>,
}

impl Map {
    /// `(fine, to fix, to add, to remove)`.
    pub fn counts(&self) -> (usize, usize, usize, usize) {
        self.nodes
            .iter()
            .fold((0, 0, 0, 0), |(ok, fix, add, remove), node| {
                match node.status {
                    Status::Ok => (ok + 1, fix, add, remove),
                    Status::Warning | Status::Error => (ok, fix + 1, add, remove),
                    Status::Ghost => (ok, fix, add + 1, remove),
                    Status::Remove => (ok, fix, add, remove + 1),
                }
            })
    }

    fn push(&mut self, node: Node) -> usize {
        self.nodes.push(node);
        self.nodes.len() - 1
    }

    fn link(&mut self, from: usize, to: usize) {
        if from != to && !self.edges.contains(&(from, to)) {
            self.edges.push((from, to));
        }
    }
}

const MONITORING: [&str; 7] = [
    "prometheus",
    "grafana",
    "datadog",
    "victoria",
    "loki",
    "netdata",
    "zabbix",
];

pub fn build(input: Input) -> Map {
    let mut map = Map::default();
    let source = input
        .pipeline
        .as_ref()
        .map(|(pipeline, _)| pipeline.source.to_lowercase())
        .unwrap_or_default();

    // Code & CI: one card per job, ghosts for what the DevSecOps audit misses.
    let mut build_jobs = Vec::new();
    let mut deploy_jobs = Vec::new();
    match &input.pipeline {
        Some((pipeline, checks)) => {
            for job in &pipeline.jobs {
                let mut node = Node::new(
                    Layer::Ci,
                    job.name.clone(),
                    job.stage.clone(),
                    Target::File {
                        path: job.file.clone(),
                        line: job.line,
                    },
                );
                if job.role == Role::Deploy && job.environment.is_none() {
                    node.flag(
                        "Deploys without a declared environment: no approval gate",
                        false,
                    );
                }
                let index = map.push(node);
                match job.role {
                    Role::Build | Role::SupplyChain => build_jobs.push(index),
                    Role::Deploy => deploy_jobs.push(index),
                    _ => {}
                }
            }
            for check in checks.iter().filter(|check| !check.passed) {
                map.push(Node::ghost(
                    Layer::Ci,
                    check.label,
                    "The DevSecOps audit of the pipeline expects it.",
                ));
            }
        }
        None => {
            map.push(Node::ghost(
                Layer::Ci,
                "CI pipeline",
                "Nothing tests or builds the project on each push.",
            ));
        }
    }

    // Build: the project's own image.
    let project_image = input.dockerfile.as_ref().map(|dockerfile| {
        let mut node = Node::new(
            Layer::Build,
            input.root_name.clone(),
            "image built from the Dockerfile",
            Target::File {
                path: PathBuf::from("Dockerfile"),
                line: None,
            },
        );
        for (number, line) in dockerfile.lines().enumerate() {
            let words: Vec<&str> = line.split_whitespace().collect();
            if let ["FROM", image, ..] = words.as_slice()
                && (image.ends_with(":latest") || !image.contains(':'))
                && !image.contains('@')
                && *image != "scratch"
            {
                node.flag(
                    format!("Base image {image} is not pinned (line {})", number + 1),
                    false,
                );
            }
        }
        if !dockerfile
            .lines()
            .any(|line| line.trim_start().starts_with("USER "))
        {
            node.flag("Runs as root: no USER instruction", false);
        }
        node.prompt = Some(
            "Harden the project's Dockerfile: pin the base image, run as a non-root user, and \
             keep the image small. Explain each change."
                .to_string(),
        );
        map.push(node)
    });
    if input.dockerfile.is_some() && !input.dockerignore {
        map.push(Node::ghost(
            Layer::Build,
            ".dockerignore",
            "Without it, the whole folder (.git, secrets, caches) goes into the build context.",
        ));
    }
    if input.dangling_images > 0 {
        let mut node = Node::new(
            Layer::Build,
            format!("{} dangling images", input.dangling_images),
            "untagged leftovers of old builds",
            Target::DanglingImages,
        );
        node.mark_removable("They take disk space and nothing uses them.", None);
        map.push(node);
    }
    if let Some(image) = project_image {
        for job in &build_jobs {
            map.link(*job, image);
        }
    }

    // Configuration and infrastructure: playbooks, machines, the rest of the state.
    let inventory = input.ansible.as_ref().map(|(inventory, _)| inventory);
    let mut machine_of_host: Vec<(String, usize)> = Vec::new();
    let mut machines_without_host = Vec::new();
    if let Some((resources, facts)) = &input.terraform {
        if !facts.remote_backend {
            map.push(Node::ghost(
                Layer::Infra,
                "Remote state with locking",
                "The state lives on one machine: two applies can corrupt it, and losing it \
                 loses track of the infrastructure.",
            ));
        }
        if !facts.pinned_version {
            map.push(Node::ghost(
                Layer::Infra,
                "Pinned Terraform version",
                "Without required_version, another Terraform version can rewrite the state.",
            ));
        }
        for resource in resources {
            let short = format!("{}.{}", resource.kind, resource.name);
            if terraform::is_machine(&resource.kind) {
                let host = inventory.and_then(|inventory| {
                    inventory.hostvars.keys().find(|host| {
                        let address = inventory.var_of(host, "ansible_host");
                        resource.ip.is_some() && address == resource.ip
                            || Some(host.as_str()) == resource.label.as_deref()
                            || **host == resource.name
                    })
                });
                let ssh = match (host, inventory) {
                    (Some(host), Some(inventory)) => inventory.ssh_command(host),
                    _ => format!(
                        "ssh {}",
                        resource.ip.clone().unwrap_or_else(|| resource.name.clone())
                    ),
                };
                let detail = resource
                    .ip
                    .clone()
                    .unwrap_or_else(|| "no address yet".into());
                let node = Node::new(
                    Layer::Infra,
                    resource
                        .label
                        .clone()
                        .unwrap_or_else(|| resource.name.clone()),
                    format!("{} · {detail}", resource.kind),
                    Target::Machine {
                        address: Some(resource.address.clone()),
                        host: host.cloned(),
                        ssh,
                        playbooks: Vec::new(),
                    },
                );
                let index = map.push(node);
                match host {
                    Some(host) => machine_of_host.push((host.clone(), index)),
                    None => machines_without_host.push(index),
                }
            } else {
                let mut node = Node::new(
                    Layer::Infra,
                    resource.name.clone(),
                    match &resource.module {
                        Some(module) => format!("{} · {module}", resource.kind),
                        None => resource.kind.clone(),
                    },
                    Target::Resource {
                        address: resource.address.clone(),
                    },
                );
                if terraform::is_stateful(&resource.kind) && !facts.protected.contains(&short) {
                    node.flag(
                        "Holds data but has no prevent_destroy: one plan can delete it",
                        false,
                    );
                    node.prompt = Some(format!(
                        "Protect the Terraform resource {} against accidental destruction \
                         (lifecycle prevent_destroy) and explain the trade-off.",
                        resource.address
                    ));
                }
                map.push(node);
            }
        }
    }

    if let Some((inventory, playbooks)) = &input.ansible {
        // Hosts that no Terraform machine stands for get their own card.
        for host in inventory.hostvars.keys() {
            if machine_of_host.iter().any(|(known, _)| known == host) {
                continue;
            }
            let node = Node::new(
                Layer::Infra,
                host.clone(),
                format!("server · {}", inventory.address(host)),
                Target::Machine {
                    address: None,
                    host: Some(host.clone()),
                    ssh: inventory.ssh_command(host),
                    playbooks: Vec::new(),
                },
            );
            let index = map.push(node);
            machine_of_host.push((host.clone(), index));
        }
        let mut configured = Vec::new();
        for (path, hosts) in playbooks {
            let targeted = inventory.targeted(hosts);
            let mut node = Node::new(
                Layer::Config,
                path.clone(),
                match targeted.len() {
                    1 => "1 host".to_string(),
                    count => format!("{count} hosts"),
                },
                Target::Playbook { path: path.clone() },
            );
            if targeted.is_empty() {
                node.mark_removable(
                    format!("Targets {} but no inventory host matches", hosts.join(", ")),
                    Some(format!(
                        "The Ansible playbook {path} targets no host of the inventory. Check \
                         whether it is dead code: if so remove it, otherwise fix its hosts \
                         pattern. Explain your conclusion."
                    )),
                );
            }
            let index = map.push(node);
            for host in &targeted {
                if let Some((_, machine)) = machine_of_host.iter().find(|(known, _)| known == host)
                {
                    map.link(index, *machine);
                    configured.push(*machine);
                    if let Target::Machine { playbooks, .. } = &mut map.nodes[*machine].target {
                        playbooks.push(path.clone());
                    }
                }
            }
            if source.contains("ansible") {
                for job in &deploy_jobs {
                    map.link(*job, index);
                }
            }
        }
        for (_, machine) in &machine_of_host {
            if !configured.contains(machine) {
                map.nodes[*machine].flag("No playbook configures it", false);
            }
        }
        for machine in &machines_without_host {
            map.nodes[*machine].flag("Not in the Ansible inventory: nothing configures it", false);
        }
    } else if !machines_without_host.is_empty() {
        map.push(Node::ghost(
            Layer::Config,
            "Configuration management",
            "Terraform creates machines but nothing configures them in a repeatable way.",
        ));
    }

    // Runtime: containers, workloads, releases.
    let image_matches = |image: &str| {
        let image = image.to_lowercase();
        let own = !input.root_name.is_empty() && image.contains(&input.root_name.to_lowercase());
        let chart = input
            .chart_image
            .as_ref()
            .is_some_and(|repository| image.contains(&repository.to_lowercase()));
        own || chart
    };
    let mut runtime_images = Vec::new();
    for (name, state, status, image) in &input.containers {
        let mut node = Node::new(
            Layer::Runtime,
            name.clone(),
            format!("container · {image}"),
            Target::Container { name: name.clone() },
        );
        if state == "exited" || state == "created" {
            node.mark_removable(format!("Stopped: {status}"), None);
        } else if status.contains("unhealthy") {
            node.flag("Its health check fails", true);
        } else if state == "restarting" {
            node.flag("Restarts in a loop", true);
        }
        let index = map.push(node);
        runtime_images.push(image.clone());
        if let Some(image_node) = project_image
            && image_matches(image)
        {
            map.link(image_node, index);
        }
    }
    for workload in &input.workloads {
        let mut node = Node::new(
            Layer::Runtime,
            workload.name.to_string(),
            format!(
                "{} · {} · {}/{} ready",
                workload.kind.resource(),
                workload.namespace,
                workload.ready,
                workload.desired
            ),
            Target::Workload {
                namespace: workload.namespace.to_string(),
                resource: format!("{}/{}", workload.kind.resource(), workload.name),
            },
        );
        if workload.desired > 0 && workload.ready == 0 {
            node.flag("No replica is ready", true);
        } else if workload.ready < workload.desired {
            node.flag(
                format!("{} of {} replicas ready", workload.ready, workload.desired),
                false,
            );
        }
        let index = map.push(node);
        if let Some(image) = &workload.image {
            runtime_images.push(image.clone());
            if let Some(image_node) = project_image
                && image_matches(image)
            {
                map.link(image_node, index);
            }
        }
        if source.contains("kubectl") {
            for job in &deploy_jobs {
                map.link(*job, index);
            }
        }
    }
    for (name, status, chart) in &input.releases {
        let mut node = Node::new(
            Layer::Runtime,
            name.clone(),
            format!("helm · {chart} · {status}"),
            Target::Release { name: name.clone() },
        );
        match status.as_str() {
            "deployed" => {}
            "failed" => node.flag("The last upgrade failed", true),
            other => node.flag(format!("Stuck in {other}"), false),
        }
        let index = map.push(node);
        runtime_images.push(chart.clone());
        if source.contains("helm") {
            for job in &deploy_jobs {
                map.link(*job, index);
            }
        }
        if let Some(image_node) = project_image
            && input.chart_image.is_some()
        {
            map.link(image_node, index);
        }
    }
    let runs_something = input
        .containers
        .iter()
        .any(|(_, state, _, _)| state == "running")
        || !input.workloads.is_empty()
        || !input.releases.is_empty();
    let monitored = runtime_images
        .iter()
        .chain(map.nodes.iter().map(|node| &node.title))
        .any(|text| {
            MONITORING
                .iter()
                .any(|tool| text.to_lowercase().contains(tool))
        });
    if runs_something && !monitored {
        map.push(Node::ghost(
            Layer::Runtime,
            "Monitoring",
            "Things run, but no metrics or dashboards show whether they are healthy.",
        ));
    }
    map
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        ansible::parse_inventory,
        pipeline::{Job, Provider},
        probes::WorkloadKind,
    };

    fn job(name: &str, role: Role) -> Job {
        Job {
            name: name.into(),
            stage: "stage".into(),
            needs: Vec::new(),
            image: None,
            environment: None,
            manual: false,
            role,
            file: ".github/workflows/ci.yml".into(),
            line: Some(1),
        }
    }

    fn resource(address: &str, ip: Option<&str>) -> StateResource {
        let mut resource = terraform::parse_state_list(address).remove(0);
        resource.ip = ip.map(String::from);
        resource
    }

    const INVENTORY: &str = r#"{"_meta":{"hostvars":{"web1":{"ansible_host":"203.0.113.7","ansible_user":"deploy"},"bastion":{"ansible_host":"192.0.2.1"}}},
"all":{"children":["web","ungrouped"]},"web":{"hosts":["web1"]},"ungrouped":{"hosts":["bastion"]}}"#;

    fn input() -> Input {
        let pipeline = Pipeline {
            provider: Provider::GitHub,
            columns: vec!["build".into(), "deploy".into()],
            layout: vec![vec![0], vec![1]],
            jobs: vec![job("build", Role::Build), job("deploy", Role::Deploy)],
            edges: vec![(0, 1)],
            source: "run: ansible-playbook site.yml && helm upgrade".into(),
        };
        let checks = vec![Check {
            label: "Secret scanning",
            passed: false,
            missing_role: Some(Role::Security),
        }];
        Input {
            root_name: "shop".into(),
            pipeline: Some((pipeline, checks)),
            dockerfile: Some("FROM node:latest\nCMD node app.js\n".into()),
            dockerignore: false,
            containers: vec![
                (
                    "shop-web".into(),
                    "running".into(),
                    "Up 2 hours".into(),
                    "ghcr.io/acme/shop:1.2".into(),
                ),
                (
                    "old-db".into(),
                    "exited".into(),
                    "Exited (0) 3 weeks ago".into(),
                    "postgres:15".into(),
                ),
            ],
            dangling_images: 2,
            terraform: Some((
                vec![
                    resource("aws_instance.web", Some("203.0.113.7")),
                    resource("aws_instance.worker", Some("203.0.113.8")),
                    resource("aws_db_instance.main", None),
                ],
                ConfigFacts::default(),
            )),
            ansible: Some((
                parse_inventory(INVENTORY).unwrap(),
                vec![
                    ("site.yml".into(), vec!["web".into()]),
                    ("old.yml".into(), vec!["legacy".into()]),
                ],
            )),
            workloads: vec![Workload {
                kind: WorkloadKind::Deployment,
                namespace: "default".into(),
                name: "api".into(),
                ready: 0,
                desired: 2,
                image: Some("ghcr.io/acme/shop:1.2".into()),
                container: None,
                port: None,
                created: None,
            }],
            releases: vec![("shop".into(), "failed".into(), "shop-0.1.0".into())],
            chart_image: None,
        }
    }

    fn find<'a>(map: &'a Map, title: &str) -> (usize, &'a Node) {
        map.nodes
            .iter()
            .enumerate()
            .find(|(_, node)| node.title == title)
            .unwrap_or_else(|| panic!("no card {title}: {:#?}", map.nodes))
    }

    #[test]
    fn links_the_chain_from_ci_to_runtime() {
        let map = build(input());
        let (build_job, _) = find(&map, "build");
        let (deploy_job, _) = find(&map, "deploy");
        let (image, _) = find(&map, "shop");
        let (playbook, _) = find(&map, "site.yml");
        let (web, web_node) = find(&map, "web");
        let (container, _) = find(&map, "shop-web");
        let (api, _) = find(&map, "api");
        assert!(map.edges.contains(&(build_job, image)));
        assert!(map.edges.contains(&(image, container)));
        assert!(map.edges.contains(&(image, api)));
        assert!(map.edges.contains(&(deploy_job, playbook)));
        assert!(map.edges.contains(&(playbook, web)));
        // The Terraform machine and the Ansible host are one card, with the inventory's SSH.
        assert_eq!(
            web_node.target,
            Target::Machine {
                address: Some("aws_instance.web".into()),
                host: Some("web1".into()),
                ssh: "ssh deploy@203.0.113.7".into(),
                playbooks: vec!["site.yml".into()],
            }
        );
        assert_eq!(web_node.status, Status::Ok);
        assert!(
            map.edges
                .iter()
                .all(|&(from, to)| map.nodes[from].layer <= map.nodes[to].layer)
        );
    }

    #[test]
    fn says_what_is_wrong() {
        let map = build(input());
        let (_, image) = find(&map, "shop");
        assert_eq!(image.status, Status::Warning);
        assert_eq!(image.reasons.len(), 2);
        let (_, deploy) = find(&map, "deploy");
        assert_eq!(deploy.status, Status::Warning);
        let (_, worker) = find(&map, "worker");
        assert!(worker.reasons[0].contains("Ansible inventory"));
        let (_, database) = find(&map, "main");
        assert!(database.reasons[0].contains("prevent_destroy"));
        let (_, bastion) = find(&map, "bastion");
        assert_eq!(bastion.reasons, ["No playbook configures it"]);
        assert_eq!(find(&map, "api").1.status, Status::Error);
        assert_eq!(find(&map, "shop-web").1.status, Status::Ok);
        let releases: Vec<_> = map
            .nodes
            .iter()
            .filter(|node| matches!(node.target, Target::Release { .. }))
            .collect();
        assert_eq!(releases[0].status, Status::Error);
    }

    #[test]
    fn suggests_what_to_add_and_to_remove() {
        let map = build(input());
        let ghosts: Vec<&str> = map
            .nodes
            .iter()
            .filter(|node| node.status == Status::Ghost)
            .map(|node| node.title.as_str())
            .collect();
        assert_eq!(
            ghosts,
            [
                "Secret scanning",
                ".dockerignore",
                "Remote state with locking",
                "Pinned Terraform version",
                "Monitoring"
            ]
        );
        assert!(
            map.nodes
                .iter()
                .filter(|node| node.status == Status::Ghost)
                .all(|node| node.prompt.is_some())
        );
        let removable: Vec<&str> = map
            .nodes
            .iter()
            .filter(|node| node.status == Status::Remove)
            .map(|node| node.title.as_str())
            .collect();
        assert_eq!(removable, ["2 dangling images", "old.yml", "old-db"]);
        let (fine, fix, add, remove) = map.counts();
        assert_eq!((add, remove), (5, 3));
        assert_eq!(fine + fix + add + remove, map.nodes.len());
    }

    #[test]
    fn an_empty_project_only_asks_for_a_pipeline() {
        let map = build(Input::default());
        assert_eq!(map.nodes.len(), 1);
        assert_eq!(map.nodes[0].title, "CI pipeline");
        assert_eq!(map.nodes[0].status, Status::Ghost);
    }

    #[test]
    fn machines_without_configuration_call_for_it() {
        let map = build(Input {
            terraform: Some((
                vec![resource("aws_instance.web", Some("203.0.113.7"))],
                ConfigFacts {
                    remote_backend: true,
                    pinned_version: true,
                    protected: Vec::new(),
                },
            )),
            ..Input::default()
        });
        let (_, ghost) = find(&map, "Configuration management");
        assert_eq!(ghost.layer, Layer::Config);
        assert_eq!(find(&map, "web").1.detail, "aws_instance · 203.0.113.7");
    }
}
