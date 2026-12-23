//! The Map: the whole DevOps chain of a project as cards and links, from the CI to what runs.
//! Every card says what is in place and what is wrong; ghost cards say what is missing and
//! struck cards what could go. Each verdict comes from a written rule and carries its reason.

use std::path::PathBuf;

use crate::{
    Tool,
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
        namespace: String,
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
    /// The zone that holds it on the diagram: a pipeline, a network, a cluster...
    pub parent: Option<usize>,
    /// Drawn as a zone that holds other cards, not as a card.
    pub zone: bool,
    /// What a CI job does, or what a missing one would do.
    pub role: Option<Role>,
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
            parent: None,
            zone: false,
            role: None,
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

    /// Whether the card belongs to `tool`, by itself: zones follow what they hold.
    fn concerns(&self, tool: Tool) -> bool {
        let chart =
            matches!(&self.target, Target::File { path, .. } if path.ends_with("Chart.yaml"));
        match tool {
            Tool::Ci => self.layer == Layer::Ci && !self.zone,
            Tool::Docker => {
                matches!(
                    self.target,
                    Target::Container { .. } | Target::DanglingImages
                ) || self.layer == Layer::Build && !self.zone && !chart
            }
            Tool::Kubernetes => {
                matches!(self.target, Target::Workload { .. }) || self.role == Some(Role::Deploy)
            }
            Tool::Helm => chart || matches!(self.target, Target::Release { .. }),
            Tool::Terraform => matches!(
                self.target,
                Target::Resource { .. }
                    | Target::Machine {
                        address: Some(_),
                        ..
                    }
            ),
            Tool::Ansible => matches!(
                self.target,
                Target::Playbook { .. } | Target::Machine { host: Some(_), .. }
            ),
            Tool::Security => matches!(
                self.role,
                Some(Role::Security | Role::Lint | Role::SupplyChain)
            ),
        }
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

pub struct Release {
    pub name: String,
    pub namespace: String,
    pub status: String,
    pub chart: String,
}

/// A Helm chart in the project's files.
pub struct Chart {
    pub name: String,
    pub version: String,
    /// `Chart.yaml`, relative to the project.
    pub path: PathBuf,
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
    pub releases: Vec<Release>,
    pub charts: Vec<Chart>,
    /// The image repositories of the charts in the project, from their `values.yaml`.
    pub chart_images: Vec<String>,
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
            .filter(|node| !(node.zone && node.target == Target::None))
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

    /// Pushes `node` inside the zone `parent`.
    fn push_in(&mut self, parent: usize, mut node: Node) -> usize {
        node.parent = Some(parent);
        self.push(node)
    }

    fn zone(&mut self, layer: Layer, title: &str, detail: &str, parent: Option<usize>) -> usize {
        let mut node = Node::new(layer, title, detail, Target::None);
        node.zone = true;
        node.parent = parent;
        self.push(node)
    }

    /// The zone at the top of the nesting that holds `index`, or `index` itself.
    pub fn root_of(&self, mut index: usize) -> usize {
        let mut guard = 0;
        while let Some(parent) = self.nodes[index].parent
            && guard < self.nodes.len()
        {
            index = parent;
            guard += 1;
        }
        index
    }

    /// Which nodes belong to `tool`, with the zones around them. `None` when none does.
    pub fn focus(&self, tool: Tool) -> Option<Vec<bool>> {
        let mut focus = vec![false; self.nodes.len()];
        for (index, node) in self.nodes.iter().enumerate() {
            if !node.concerns(tool) {
                continue;
            }
            let mut current = Some(index);
            while let Some(index) = current
                && !focus[index]
            {
                focus[index] = true;
                current = self.nodes[index].parent;
            }
        }
        focus.contains(&true).then_some(focus)
    }

    /// What the diagram shows: only what is in place unless `suggestions` adds what to add
    /// and remove, and problems colored only when `problems` asks for them.
    pub fn view(&self, problems: bool, suggestions: bool) -> Map {
        let len = self.nodes.len();
        let mut keep: Vec<bool> = self
            .nodes
            .iter()
            .map(|node| suggestions || !matches!(node.status, Status::Ghost | Status::Remove))
            .collect();
        // Plain zones with nothing left inside go too.
        loop {
            let mut changed = false;
            for index in 0..len {
                let node = &self.nodes[index];
                if keep[index]
                    && node.zone
                    && node.target == Target::None
                    && !(0..len).any(|child| keep[child] && self.nodes[child].parent == Some(index))
                {
                    keep[index] = false;
                    changed = true;
                }
            }
            if !changed {
                break;
            }
        }
        let mut new_index = vec![None; len];
        let mut map = Map::default();
        for index in 0..len {
            if keep[index] {
                new_index[index] = Some(map.nodes.len());
                let mut node = self.nodes[index].clone();
                if !problems && matches!(node.status, Status::Warning | Status::Error) {
                    node.status = Status::Ok;
                    node.reasons.clear();
                }
                map.nodes.push(node);
            }
        }
        for node in &mut map.nodes {
            node.parent = node.parent.and_then(|parent| new_index[parent]);
        }
        map.edges = self
            .edges
            .iter()
            .filter_map(|&(from, to)| Some((new_index[from]?, new_index[to]?)))
            .collect();
        map
    }

    /// Where every card and zone goes: `(x, y, width, height)`, and the whole size.
    pub fn layout(&self, metrics: Metrics) -> (Vec<Rect>, f32, f32) {
        let len = self.nodes.len();
        let children: Vec<Vec<usize>> = (0..len)
            .map(|parent| {
                let mut kids: Vec<usize> = (0..len)
                    .filter(|&child| self.nodes[child].parent == Some(parent))
                    .collect();
                // Cards first, then the zones they sit next to.
                kids.sort_by_key(|&child| self.nodes[child].zone);
                kids
            })
            .collect();
        let mut rects = vec![Rect::default(); len];
        let roots: Vec<usize> = (0..len)
            .filter(|&index| self.nodes[index].parent.is_none())
            .collect();
        for &root in &roots {
            measure(root, &self.nodes, &children, metrics, &mut rects);
        }
        let flow = |index: &usize| {
            matches!(
                self.nodes[*index].layer,
                Layer::Ci | Layer::Build | Layer::Config
            )
        };
        let rows: [Vec<usize>; 2] = [
            roots.iter().copied().filter(flow).collect(),
            roots.iter().copied().filter(|index| !flow(index)).collect(),
        ];
        let mut y = metrics.padding + metrics.arc_room;
        let mut width: f32 = 0.;
        for row in rows.iter().filter(|row| !row.is_empty()) {
            let mut x = metrics.padding;
            let mut tallest: f32 = 0.;
            for &root in row {
                place(root, x, y, &children, &mut rects);
                x += rects[root].w + metrics.zone_gap;
                tallest = tallest.max(rects[root].h);
            }
            width = width.max(x - metrics.zone_gap + metrics.padding);
            y += tallest + metrics.row_gap;
        }
        let height = y - metrics.row_gap + metrics.padding;
        (rects, width, height)
    }

    fn link(&mut self, from: usize, to: usize) {
        if from != to && !self.edges.contains(&(from, to)) {
            self.edges.push((from, to));
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Rect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

#[derive(Clone, Copy, Debug)]
pub struct Metrics {
    pub card_w: f32,
    pub card_h: f32,
    /// Space between cards, and between a zone's border and what it holds.
    pub gap: f32,
    pub header: f32,
    /// Space between two zones side by side.
    pub zone_gap: f32,
    /// Space between the delivery row and the places things run, for the arrows.
    pub row_gap: f32,
    pub padding: f32,
    /// Room above the first row for arrows between zones of that row.
    pub arc_room: f32,
    /// How many cards wide a zone grows before it wraps.
    pub columns: usize,
}

impl Metrics {
    pub fn scaled(self, zoom: f32) -> Self {
        Self {
            card_w: self.card_w * zoom,
            card_h: self.card_h * zoom,
            gap: self.gap * zoom,
            header: self.header * zoom,
            zone_gap: self.zone_gap * zoom,
            row_gap: self.row_gap * zoom,
            padding: self.padding * zoom,
            arc_room: self.arc_room * zoom,
            columns: self.columns,
        }
    }
}

/// The scroll offset that brings the focused cards to the middle of a `(width, height)` view,
/// or their top-left corner in view when they do not fit.
pub fn offset_to_focus(rects: &[Rect], focus: &[bool], view: (f32, f32)) -> (f32, f32) {
    let focused = || {
        rects
            .iter()
            .zip(focus)
            .filter_map(|(rect, focused)| focused.then_some(rect))
    };
    let offset = |start: f32, end: f32, view: f32| {
        if start > end {
            return 0.;
        }
        (((view - (end - start)) / 2.).max(0.) - start).min(0.)
    };
    let left = focused().map(|rect| rect.x).fold(f32::MAX, f32::min);
    let right = focused().map(|rect| rect.x + rect.w).fold(0., f32::max);
    let top = focused().map(|rect| rect.y).fold(f32::MAX, f32::min);
    let bottom = focused().map(|rect| rect.y + rect.h).fold(0., f32::max);
    (offset(left, right, view.0), offset(top, bottom, view.1))
}

/// Sizes `index` and its zones; children are packed in rows that wrap.
fn measure(
    index: usize,
    nodes: &[Node],
    children: &[Vec<usize>],
    metrics: Metrics,
    rects: &mut [Rect],
) {
    if !nodes[index].zone {
        rects[index] = Rect {
            w: metrics.card_w,
            h: metrics.card_h,
            ..Rect::default()
        };
        return;
    }
    for &child in &children[index] {
        measure(child, nodes, children, metrics, rects);
    }
    let cards_wide =
        metrics.columns as f32 * metrics.card_w + (metrics.columns as f32 - 1.) * metrics.gap;
    let limit = children[index]
        .iter()
        .map(|&child| rects[child].w)
        .fold(cards_wide, f32::max);
    let (mut x, mut y, mut row_h, mut widest) = (0f32, 0f32, 0f32, 0f32);
    let mut previous_zone = None;
    for &child in &children[index] {
        let size = rects[child];
        // Zones start on their own row under the cards.
        let new_kind = previous_zone.is_some_and(|zone| zone != nodes[child].zone);
        if x > 0. && (x + size.w > limit + 0.5 || new_kind) {
            y += row_h + metrics.gap;
            x = 0.;
            row_h = 0.;
        }
        rects[child].x = x;
        rects[child].y = y;
        x += size.w + metrics.gap;
        row_h = row_h.max(size.h);
        widest = widest.max(x - metrics.gap);
        previous_zone = Some(nodes[child].zone);
    }
    let content_h = if children[index].is_empty() {
        0.
    } else {
        y + row_h
    };
    rects[index] = Rect {
        w: (widest + metrics.gap * 2.).max(metrics.card_w + metrics.gap * 2.),
        h: metrics.header + content_h + metrics.gap,
        ..Rect::default()
    };
    // Children hold offsets inside the zone until `place` makes them absolute.
    for &child in &children[index] {
        rects[child].x += metrics.gap;
        rects[child].y += metrics.header;
    }
}

fn place(index: usize, x: f32, y: f32, children: &[Vec<usize>], rects: &mut [Rect]) {
    rects[index].x = x;
    rects[index].y = y;
    for &child in &children[index] {
        let (cx, cy) = (x + rects[child].x, y + rects[child].y);
        place(child, cx, cy, children, rects);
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

/// Helm names a release's chart `name-version`: `traefik` must not match `traefik-crd-1.0`.
pub fn is_release_of(release_chart: &str, chart: &str) -> bool {
    release_chart
        .strip_prefix(chart)
        .and_then(|rest| rest.strip_prefix('-'))
        .is_some_and(|version| version.starts_with(|c: char| c.is_ascii_digit()))
}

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
    let ci = map.zone(Layer::Ci, "Pipeline", "runs on every push", None);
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
                node.role = Some(job.role);
                if job.role == Role::Deploy && job.environment.is_none() {
                    node.flag(
                        "Deploys without a declared environment: no approval gate",
                        false,
                    );
                }
                let index = map.push_in(ci, node);
                match job.role {
                    Role::Build | Role::SupplyChain => build_jobs.push(index),
                    Role::Deploy => deploy_jobs.push(index),
                    _ => {}
                }
            }
            for check in checks.iter().filter(|check| !check.passed) {
                let mut ghost = Node::ghost(
                    Layer::Ci,
                    check.label,
                    "The DevSecOps audit of the pipeline expects it.",
                );
                ghost.role = check.missing_role;
                map.push_in(ci, ghost);
            }
        }
        None => {
            map.push_in(
                ci,
                Node::ghost(
                    Layer::Ci,
                    "CI pipeline",
                    "Nothing tests or builds the project on each push.",
                ),
            );
        }
    }

    // Build: the project's own image.
    let build = map.zone(Layer::Build, "Image", "what the pipeline ships", None);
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
        map.push_in(build, node)
    });
    if input.dockerfile.is_some() && !input.dockerignore {
        map.push_in(
            build,
            Node::ghost(
                Layer::Build,
                ".dockerignore",
                "Without it, the whole folder (.git, secrets, caches) goes into the build context.",
            ),
        );
    }
    if input.dangling_images > 0 {
        let mut node = Node::new(
            Layer::Build,
            format!("{} dangling images", input.dangling_images),
            "untagged leftovers of old builds",
            Target::DanglingImages,
        );
        node.mark_removable("They take disk space and nothing uses them.", None);
        map.push_in(build, node);
    }
    if let Some(image) = project_image {
        for job in &build_jobs {
            map.link(*job, image);
        }
    }

    let charts = (!input.charts.is_empty())
        .then(|| map.zone(Layer::Build, "Helm charts", "in the project", None));
    let mut chart_nodes = Vec::new();
    for chart in &input.charts {
        let mut node = Node::new(
            Layer::Build,
            chart.name.clone(),
            format!("chart · {}", chart.version),
            Target::File {
                path: chart.path.clone(),
                line: None,
            },
        );
        node.parent = charts;
        chart_nodes.push((chart, map.push(node)));
    }

    // Configuration and infrastructure: playbooks, machines, the rest of the state.
    let inventory = input.ansible.as_ref().map(|(inventory, _)| inventory);
    let mut machine_of_host: Vec<(String, usize)> = Vec::new();
    let mut machines_without_host = Vec::new();
    if let Some((resources, facts)) = &input.terraform {
        let zone = map.zone(Layer::Infra, "Terraform", "what the state manages", None);
        // Networks become zones, subnets inside their network, the rest inside what it points at.
        let mut networks: Vec<(usize, u8, Option<String>, Vec<String>)> = Vec::new();
        let mut ranked: Vec<(&StateResource, u8)> = resources
            .iter()
            .filter_map(|resource| {
                terraform::network_rank(&resource.kind, &resource.name).map(|rank| (resource, rank))
            })
            .collect();
        ranked.sort_by_key(|(_, rank)| *rank);
        for (resource, rank) in ranked {
            let mut node = Node::new(
                Layer::Infra,
                resource
                    .label
                    .clone()
                    .unwrap_or_else(|| resource.name.clone()),
                if rank == 0 { "network" } else { "subnet" }.to_string() + " · " + &resource.kind,
                Target::Resource {
                    address: resource.address.clone(),
                },
            );
            node.zone = true;
            let parent = networks
                .iter()
                .find(|(_, _, id, _)| id.as_ref().is_some_and(|id| resource.refs.contains(id)))
                .map(|(index, ..)| *index)
                .or_else(|| {
                    // A subnet with no visible link goes in the only network there is.
                    let lower: Vec<usize> = networks
                        .iter()
                        .filter(|(_, network_rank, ..)| *network_rank < rank)
                        .map(|(index, ..)| *index)
                        .collect();
                    (lower.len() == 1).then(|| lower[0])
                })
                .unwrap_or(zone);
            node.parent = Some(parent);
            let index = map.push(node);
            networks.push((index, rank, resource.id.clone(), resource.refs.clone()));
        }
        let home_of = |resource: &StateResource| {
            networks
                .iter()
                .rev()
                .find(|(_, _, id, _)| id.as_ref().is_some_and(|id| resource.refs.contains(id)))
                .map(|(index, ..)| *index)
                .unwrap_or(zone)
        };
        if !facts.remote_backend {
            map.push_in(
                zone,
                Node::ghost(
                    Layer::Infra,
                    "Remote state with locking",
                    "The state lives on one machine: two applies can corrupt it, and losing it \
                 loses track of the infrastructure.",
                ),
            );
        }
        if !facts.pinned_version {
            map.push_in(
                zone,
                Node::ghost(
                    Layer::Infra,
                    "Pinned Terraform version",
                    "Without required_version, another Terraform version can rewrite the state.",
                ),
            );
        }
        for resource in resources {
            if terraform::network_rank(&resource.kind, &resource.name).is_some() {
                continue;
            }
            let home = home_of(resource);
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
                let index = map.push_in(home, node);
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
                map.push_in(home, node);
            }
        }
    }

    if let Some((inventory, playbooks)) = &input.ansible {
        // Hosts that no Terraform machine stands for get their own card, in their group.
        let servers = map.zone(Layer::Infra, "Servers", "Ansible inventory", None);
        let mut group_zones: Vec<(String, usize)> = Vec::new();
        let ansible_zone = map.zone(Layer::Config, "Ansible", "configures the servers", None);
        for host in inventory.hostvars.keys() {
            if machine_of_host.iter().any(|(known, _)| known == host) {
                continue;
            }
            let group = inventory
                .groups
                .iter()
                .find(|(name, hosts)| name != "all" && name != "ungrouped" && hosts.contains(host))
                .map(|(name, _)| name.clone())
                .unwrap_or_else(|| "ungrouped".to_string());
            let group_zone = match group_zones.iter().find(|(name, _)| *name == group) {
                Some((_, zone)) => *zone,
                None => {
                    let zone = map.zone(Layer::Infra, &group, "group", Some(servers));
                    group_zones.push((group, zone));
                    zone
                }
            };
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
            let index = map.push_in(group_zone, node);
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
            let index = map.push_in(ansible_zone, node);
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
        let config = map.zone(Layer::Config, "Configuration", "", None);
        map.push_in(
            config,
            Node::ghost(
                Layer::Config,
                "Configuration management",
                "Terraform creates machines but nothing configures them in a repeatable way.",
            ),
        );
    }

    // Runtime: containers, workloads, releases.
    let image_matches = |image: &str| {
        let image = image.to_lowercase();
        let own = !input.root_name.is_empty() && image.contains(&input.root_name.to_lowercase());
        let chart = input
            .chart_images
            .iter()
            .any(|repository| image.contains(&repository.to_lowercase()));
        own || chart
    };
    let mut runtime_images = Vec::new();
    let computer = (!input.containers.is_empty())
        .then(|| map.zone(Layer::Runtime, "This computer", "containers", None));
    let cluster = (!input.workloads.is_empty() || !input.releases.is_empty())
        .then(|| map.zone(Layer::Runtime, "Kubernetes", "current context", None));
    let mut namespaces: Vec<(String, usize)> = Vec::new();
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
        let index = match computer {
            Some(zone) => map.push_in(zone, node),
            None => map.push(node),
        };
        runtime_images.push(image.clone());
        if let Some(image_node) = project_image
            && image_matches(image)
        {
            map.link(image_node, index);
        }
    }
    for workload in &input.workloads {
        let namespace = match namespaces
            .iter()
            .find(|(name, _)| name.as_str() == workload.namespace.as_ref() as &str)
        {
            Some((_, zone)) => *zone,
            None => {
                let zone = map.zone(
                    Layer::Runtime,
                    workload.namespace.as_ref(),
                    "namespace",
                    cluster,
                );
                namespaces.push((workload.namespace.to_string(), zone));
                zone
            }
        };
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
        let index = map.push_in(namespace, node);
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
    let helm = (!input.releases.is_empty())
        .then(|| map.zone(Layer::Runtime, "Helm releases", "", cluster));
    for Release {
        name,
        namespace,
        status,
        chart,
    } in &input.releases
    {
        let mut node = Node::new(
            Layer::Runtime,
            name.clone(),
            format!("helm · {chart} · {status}"),
            Target::Release {
                name: name.clone(),
                namespace: namespace.clone(),
            },
        );
        match status.as_str() {
            "deployed" => {}
            "failed" => node.flag("The last upgrade failed", true),
            other => node.flag(format!("Stuck in {other}"), false),
        }
        let index = match helm {
            Some(zone) => map.push_in(zone, node),
            None => map.push(node),
        };
        runtime_images.push(chart.clone());
        for (project_chart, node) in &chart_nodes {
            if is_release_of(chart, &project_chart.name) {
                map.link(*node, index);
            }
        }
        if source.contains("helm") {
            for job in &deploy_jobs {
                map.link(*job, index);
            }
        }
        if let Some(image_node) = project_image
            && !input.chart_images.is_empty()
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
        let zone = cluster
            .or(computer)
            .unwrap_or_else(|| map.zone(Layer::Runtime, "Runtime", "", None));
        map.push_in(
            zone,
            Node::ghost(
                Layer::Runtime,
                "Monitoring",
                "Things run, but no metrics or dashboards show whether they are healthy.",
            ),
        );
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

    fn release(name: &str, chart: &str, status: &str) -> Release {
        Release {
            name: name.into(),
            namespace: "web".into(),
            status: status.into(),
            chart: chart.into(),
        }
    }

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
                release: None,
            }],
            releases: vec![release("shop", "shop-0.1.0", "failed")],
            charts: Vec::new(),
            chart_images: Vec::new(),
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
        let plain_zones = map
            .nodes
            .iter()
            .filter(|node| node.zone && node.target == Target::None)
            .count();
        assert_eq!(fine + fix + add + remove + plain_zones, map.nodes.len());
    }

    #[test]
    fn a_chart_is_drawn_and_linked_to_its_release() {
        let chart = Chart {
            name: "traefik".into(),
            version: "1.0.0".into(),
            path: "charts/traefik/Chart.yaml".into(),
        };
        let map = build(Input {
            charts: vec![chart],
            releases: vec![
                release("edge", "traefik-1.0.0", "deployed"),
                release("edge-crd", "traefik-crd-1.0.0", "deployed"),
            ],
            ..Input::default()
        })
        .view(false, false);
        let (chart, node) = find(&map, "traefik");
        assert_eq!(
            node.target,
            Target::File {
                path: "charts/traefik/Chart.yaml".into(),
                line: None,
            }
        );
        let (edge, _) = find(&map, "edge");
        assert_eq!(map.edges, [(chart, edge)]);
    }

    #[test]
    fn each_tool_owns_its_cards_and_the_zones_around_them() {
        let map = build(input());
        let titles = |tool: Tool| -> Vec<&str> {
            let focus = map.focus(tool).unwrap_or_default();
            map.nodes
                .iter()
                .zip(focus)
                .filter(|(node, focused)| *focused && !node.zone)
                .map(|(node, _)| node.title.as_str())
                .collect()
        };
        assert_eq!(titles(Tool::Security), ["Secret scanning"]);
        assert_eq!(titles(Tool::Kubernetes), ["deploy", "api"]);
        assert!(titles(Tool::Docker).contains(&"shop-web"));
        assert_eq!(
            titles(Tool::Ansible),
            ["web", "bastion", "site.yml", "old.yml"]
        );
        assert!(titles(Tool::Terraform).contains(&"worker"));
        assert!(!titles(Tool::Terraform).contains(&"bastion"));

        let focus = map.focus(Tool::Kubernetes).expect("a workload runs");
        let (cluster, _) = find(&map, "Kubernetes");
        let (computer, _) = find(&map, "This computer");
        assert!(focus[cluster] && !focus[computer]);
        assert_eq!(build(Input::default()).focus(Tool::Helm), None);
    }

    #[test]
    fn opens_on_the_focused_cards() {
        let rect = |x: f32, y: f32| Rect {
            x,
            y,
            w: 100.,
            h: 50.,
        };
        let rects = [rect(0., 0.), rect(1000., 600.)];
        let to = |focus: &[bool]| offset_to_focus(&rects, focus, (500., 250.));
        assert_eq!(to(&[false, true]), (-800., -500.));
        assert_eq!(to(&[true, false]), (0., 0.));
        assert_eq!(to(&[false, false]), (0., 0.));
        assert_eq!(
            offset_to_focus(&rects[1..], &[true], (60., 30.)),
            (-1000., -600.)
        );
    }

    #[test]
    fn an_empty_project_only_asks_for_a_pipeline() {
        let map = build(Input::default()).view(true, true);
        let cards: Vec<&Node> = map.nodes.iter().filter(|node| !node.zone).collect();
        assert_eq!(cards.len(), 1);
        assert_eq!(cards[0].title, "CI pipeline");
        assert_eq!(cards[0].status, Status::Ghost);
    }

    #[test]
    fn networks_hold_what_runs_in_them() {
        let mut vpc = resource("aws_vpc.main", None);
        vpc.id = Some("vpc-1".into());
        let mut subnet = resource("aws_subnet.public", None);
        subnet.id = Some("subnet-1".into());
        subnet.refs = vec!["vpc-1".into()];
        let mut web = resource("aws_instance.web", Some("203.0.113.7"));
        web.refs = vec!["subnet-1".into(), "ami-123".into()];
        let map = build(Input {
            terraform: Some((vec![web, subnet, vpc], ConfigFacts::default())),
            ansible: Some((parse_inventory(INVENTORY).unwrap(), Vec::new())),
            ..Input::default()
        });
        let (vpc, _) = find(&map, "main");
        let (subnet, _) = find(&map, "public");
        let (_, web) = find(&map, "web");
        assert!(map.nodes[vpc].zone);
        assert_eq!(map.nodes[subnet].parent, Some(vpc));
        assert_eq!(web.parent, Some(subnet));
        let (_, bastion) = find(&map, "bastion");
        let group = bastion.parent.unwrap();
        assert_eq!(map.nodes[group].title, "ungrouped");
        assert_eq!(map.nodes[map.root_of(group)].title, "Servers");
    }

    #[test]
    fn shows_only_what_is_in_place_until_asked() {
        let full = build(input());
        let plain = full.view(false, false);
        assert!(plain.nodes.iter().all(|node| node.status == Status::Ok));
        assert!(plain.nodes.len() < full.nodes.len());
        let everything = full.view(true, true);
        let cards = |map: &Map| map.nodes.iter().filter(|node| !node.zone).count();
        assert_eq!(cards(&everything), cards(&full));
        assert!(
            everything
                .nodes
                .iter()
                .any(|node| node.status == Status::Ghost)
        );
        for &(from, to) in &plain.edges {
            assert!(from < plain.nodes.len() && to < plain.nodes.len());
        }
    }

    #[test]
    fn zones_hold_their_cards_without_overlap() {
        let map = build(input()).view(true, true);
        let metrics = Metrics {
            card_w: 200.,
            card_h: 70.,
            gap: 10.,
            header: 30.,
            zone_gap: 20.,
            row_gap: 100.,
            padding: 20.,
            arc_room: 50.,
            columns: 2,
        };
        let (rects, width, height) = map.layout(metrics);
        let inside = |inner: Rect, outer: Rect| {
            inner.x >= outer.x
                && inner.y >= outer.y
                && inner.x + inner.w <= outer.x + outer.w + 0.01
                && inner.y + inner.h <= outer.y + outer.h + 0.01
        };
        let overlap = |a: Rect, b: Rect| {
            a.x < b.x + b.w && b.x < a.x + a.w && a.y < b.y + b.h && b.y < a.y + a.h
        };
        for (index, node) in map.nodes.iter().enumerate() {
            assert!(rects[index].x + rects[index].w <= width + 0.01);
            assert!(rects[index].y + rects[index].h <= height + 0.01);
            if let Some(parent) = node.parent {
                assert!(
                    inside(rects[index], rects[parent]),
                    "{} escapes",
                    node.title
                );
            }
            for other in index + 1..map.nodes.len() {
                if map.nodes[other].parent == node.parent {
                    assert!(
                        !overlap(rects[index], rects[other]),
                        "{} overlaps {}",
                        node.title,
                        map.nodes[other].title
                    );
                }
            }
        }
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
