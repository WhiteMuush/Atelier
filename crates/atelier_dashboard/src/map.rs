//! The Map: the whole DevOps chain of a project as cards and links, from the CI to what runs.
//! Every card says what is in place and what is wrong; ghost cards say what is missing and
//! struck cards what could go. Each verdict comes from a written rule and carries its reason.

use std::{
    collections::{BTreeMap, BTreeSet},
    path::PathBuf,
};

use crate::{
    Tool,
    ansible::Inventory,
    cluster_advice::{Advice, Level, Subject},
    kube_network::Network,
    pipeline::{Check, Job, Pipeline, Provider, Role},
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
    /// What surrounds the workloads: a service, an ingress or a volume claim.
    ClusterObject {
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
    /// A zone that is one step of a chain: its cards are stacked, and the steps follow each
    /// other from left to right.
    pub step: bool,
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
            step: false,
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
                matches!(
                    self.target,
                    Target::Workload { .. } | Target::ClusterObject { .. }
                ) || self.role == Some(Role::Deploy)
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
    /// `(name, Dockerfile)` of the images built from other files than the root's.
    pub images: Vec<(String, PathBuf)>,
    /// `(name, state, status, image)` of every container.
    pub containers: Vec<(String, String, String, String)>,
    pub dangling_images: usize,
    pub terraform: Option<(Vec<StateResource>, ConfigFacts)>,
    /// The inventory and every playbook with the `hosts:` of its plays.
    pub ansible: Option<(Inventory, Vec<(String, Vec<String>)>)>,
    pub workloads: Vec<Workload>,
    pub network: Option<Network>,
    /// What Atelier read in the pods. Only what is wrong is drawn on the map.
    pub cluster_advice: Vec<Advice>,
    /// `(name, volumes, networks)` of the containers.
    pub container_links: Vec<(String, Vec<String>, Vec<String>)>,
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
        let mut placed: Vec<usize> = Vec::new();
        let mut rows: [Vec<usize>; 2] = [
            roots.iter().copied().filter(flow).collect(),
            roots.iter().copied().filter(|index| !flow(index)).collect(),
        ];
        let mut y = metrics.padding + metrics.arc_room;
        let mut width: f32 = 0.;
        for row in rows.iter_mut().filter(|row| !row.is_empty()) {
            // Each zone goes under what it is linked to, so that the arrows do not cross.
            let above = |index: usize| -> f32 {
                let linked: Vec<f32> = self
                    .edges
                    .iter()
                    .map(|&(from, to)| (self.root_of(from), self.root_of(to)))
                    .filter(|&(from, to)| to == index && placed.contains(&from))
                    .map(|(from, _)| rects[from].x + rects[from].w / 2.)
                    .collect();
                if linked.is_empty() {
                    f32::MAX
                } else {
                    linked.iter().sum::<f32>() / linked.len() as f32
                }
            };
            let mut order: Vec<(f32, usize)> =
                row.iter().map(|&index| (above(index), index)).collect();
            order.sort_by(|left, right| left.0.total_cmp(&right.0));
            *row = order.into_iter().map(|(_, index)| index).collect();
            let mut x = metrics.padding;
            let mut tallest: f32 = 0.;
            for &root in row.iter() {
                placed.push(root);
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

/// How many cards a step stacks before it takes another column.
const STEP_ROWS: usize = 8;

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
    let chain = children[index].iter().any(|&child| nodes[child].step);
    let cards_wide = if nodes[index].step {
        let columns = children[index].len().div_ceil(STEP_ROWS).max(1) as f32;
        columns * metrics.card_w + (columns - 1.) * metrics.gap
    } else if chain {
        f32::INFINITY
    } else {
        metrics.columns as f32 * metrics.card_w + (metrics.columns as f32 - 1.) * metrics.gap
    };
    // Between two steps of a chain there is an arrow.
    let gap_after = if chain {
        metrics.zone_gap * 1.6
    } else {
        metrics.gap
    };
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
        x += size.w + gap_after;
        row_h = row_h.max(size.h);
        widest = widest.max(x - gap_after);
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

/// Cards of a pipeline step shown before the rest is folded into one.
const JOBS_SHOWN: usize = 4;
/// Workflows drawn as a chain of their own before the rest is folded into one card.
const WORKFLOWS_SHOWN: usize = 6;

fn job_node(job: &Job, step: &str) -> Node {
    let mut detail = Vec::new();
    if let Some(environment) = &job.environment {
        detail.push(format!("to {environment}"));
    }
    if job.manual {
        detail.push("manual".to_string());
    }
    if let Some(image) = &job.image {
        detail.push(image.clone());
    }
    if detail.is_empty() && job.stage != step {
        detail.push(job.stage.clone());
    }
    let mut node = Node::new(
        Layer::Ci,
        job.name.clone(),
        detail.join(" · "),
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
    node
}

/// Jobs folded into one card, which opens the first of them.
fn folded_node(jobs: &[&Job], title: String) -> Node {
    let names: Vec<&str> = jobs.iter().map(|job| job.name.as_str()).collect();
    let target = jobs.first().map_or(Target::None, |job| Target::File {
        path: job.file.clone(),
        line: job.line,
    });
    Node::new(Layer::Ci, title, names.join(", "), target)
}

/// What the jobs of a step without a name have in common.
fn step_title(jobs: &[usize], pipeline: &Pipeline, column: usize) -> String {
    let mut roles = jobs.iter().map(|&job| pipeline.jobs[job].role);
    let first = roles.next();
    let title = match first.filter(|first| roles.all(|role| role == *first)) {
        Some(Role::Lint) => "Lint",
        Some(Role::Test) => "Test",
        Some(Role::Security) => "Security",
        Some(Role::Build) => "Build",
        Some(Role::SupplyChain) => "Supply chain",
        Some(Role::Deploy) => "Deploy",
        Some(Role::Other) | None => return format!("Step {}", column + 1),
    };
    title.to_string()
}

/// Draws the pipeline as it runs: one zone per step, in order, linked to the next one. Each
/// GitHub workflow is a chain of its own. Returns the cards that build and that deploy.
fn push_pipeline(
    map: &mut Map,
    ci: usize,
    pipeline: &Pipeline,
    checks: &[Check],
) -> (Vec<usize>, Vec<usize>) {
    let mut cards: Vec<Option<usize>> = vec![None; pipeline.jobs.len()];
    let mut files: Vec<&PathBuf> = Vec::new();
    for job in &pipeline.jobs {
        if !files.contains(&&job.file) {
            files.push(&job.file);
        }
    }
    let by_workflow = pipeline.provider == Provider::GitHub && files.len() > 1;
    let ships = |file: &PathBuf| {
        pipeline.jobs.iter().any(|job| {
            &job.file == file && matches!(job.role, Role::Build | Role::SupplyChain | Role::Deploy)
        })
    };
    let chains: Vec<Option<&PathBuf>> = if by_workflow {
        files.sort_by_key(|file| !ships(file));
        files.iter().copied().map(Some).collect()
    } else {
        vec![None]
    };
    let mut steps: Vec<(usize, Vec<Role>)> = Vec::new();
    for file in chains.iter().take(WORKFLOWS_SHOWN) {
        let of_chain = |job: usize| file.is_none_or(|file| &pipeline.jobs[job].file == file);
        let parent = match file {
            Some(file) => {
                let name = file.file_stem().unwrap_or_default().to_string_lossy();
                map.zone(Layer::Ci, &name, "workflow", Some(ci))
            }
            None => ci,
        };
        let mut previous = None;
        for (column, jobs) in pipeline.layout.iter().enumerate() {
            let jobs: Vec<usize> = jobs.iter().copied().filter(|&job| of_chain(job)).collect();
            if jobs.is_empty() {
                continue;
            }
            let title = match pipeline.provider {
                Provider::GitLab => pipeline.columns[column].clone(),
                Provider::GitHub => step_title(&jobs, pipeline, column),
            };
            let count = match jobs.len() {
                1 => "1 job".to_string(),
                count => format!("{count} jobs in parallel"),
            };
            let step = map.zone(Layer::Ci, &title, &count, Some(parent));
            map.nodes[step].step = true;
            // What other cards depend on, or what is wrong, is never folded.
            let plain = |job: usize| {
                !matches!(
                    pipeline.jobs[job].role,
                    Role::Build | Role::SupplyChain | Role::Deploy
                )
            };
            let mut room =
                JOBS_SHOWN.saturating_sub(jobs.iter().filter(|&&job| !plain(job)).count());
            if jobs.iter().filter(|&&job| plain(job)).count() == room + 1 {
                // A card that stands for a single job would take the same place.
                room += 1;
            }
            let mut folded = Vec::new();
            for &index in &jobs {
                let job = &pipeline.jobs[index];
                if plain(index) {
                    if room == 0 {
                        folded.push(job);
                        continue;
                    }
                    room -= 1;
                }
                cards[index] = Some(map.push_in(step, job_node(job, &title)));
            }
            if !folded.is_empty() {
                let title = format!("{} more jobs", folded.len());
                map.push_in(step, folded_node(&folded, title));
            }
            if let Some(previous) = previous.replace(step) {
                map.link(previous, step);
            }
            let roles = jobs.iter().map(|&job| pipeline.jobs[job].role).collect();
            steps.push((step, roles));
        }
    }
    let hidden = chains.get(WORKFLOWS_SHOWN..).unwrap_or_default();
    if !hidden.is_empty() {
        let jobs: Vec<&Job> = pipeline
            .jobs
            .iter()
            .filter(|job| hidden.contains(&Some(&job.file)))
            .collect();
        map.push_in(
            ci,
            folded_node(&jobs, format!("{} more workflows", hidden.len())),
        );
    }
    for &(from, to) in &pipeline.edges {
        if let (Some(from), Some(to)) = (cards[from], cards[to]) {
            map.link(from, to);
        }
    }

    // What the DevSecOps audit misses goes in the step that does the same kind of work.
    let mut missing_step = None;
    for check in checks.iter().filter(|check| !check.passed) {
        let mut ghost = Node::ghost(
            Layer::Ci,
            check.label,
            "The DevSecOps audit of the pipeline expects it.",
        );
        ghost.role = check.missing_role;
        let step = steps
            .iter()
            .find(|(_, roles)| check.missing_role.is_some_and(|role| roles.contains(&role)))
            .map(|(step, _)| *step);
        let step = step.unwrap_or_else(|| {
            *missing_step.get_or_insert_with(|| {
                let zone = map.zone(Layer::Ci, "To add", "no step does it", Some(ci));
                map.nodes[zone].step = !by_workflow;
                zone
            })
        });
        map.push_in(step, ghost);
    }

    let with_role = |wanted: &[Role]| -> Vec<usize> {
        pipeline
            .jobs
            .iter()
            .zip(&cards)
            .filter(|(job, _)| wanted.contains(&job.role))
            .filter_map(|(_, card)| *card)
            .collect()
    };
    (
        with_role(&[Role::Build, Role::SupplyChain]),
        with_role(&[Role::Deploy]),
    )
}

/// A namespace drawn as what a request goes through: ingresses, services, workloads, volumes.
/// The services and claims are kept as `(index in the network, card)`.
struct Namespace {
    name: String,
    apps: usize,
    services: Vec<(usize, usize)>,
    claims: Vec<(usize, usize)>,
}

impl Namespace {
    fn new(
        map: &mut Map,
        cluster: Option<usize>,
        name: &str,
        network: &Network,
        workloads: &[Workload],
    ) -> Self {
        let zone = map.zone(Layer::Runtime, name, "namespace", cluster);
        // In the order of the workloads they lead to, so that the links do not cross.
        let first = |leads: &dyn Fn(&Workload) -> bool| workloads.iter().position(leads);
        let mut services: Vec<(usize, usize)> = network
            .services
            .iter()
            .enumerate()
            .filter(|(_, service)| service.namespace == name)
            .filter_map(|(index, service)| {
                let workload = first(&|workload| service.leads_to(workload));
                let broken = !service.selector.is_empty() && service.answers == Some(false);
                match workload {
                    Some(workload) => Some((workload, index)),
                    None => broken.then_some((usize::MAX, index)),
                }
            })
            .collect();
        services.sort();
        let mut claims: Vec<(usize, usize)> = network
            .claims
            .iter()
            .enumerate()
            .filter_map(|(index, claim)| {
                Some((first(&|workload| claim.is_mounted_by(workload))?, index))
            })
            .collect();
        claims.sort();
        let shown = |service: &String| {
            services
                .iter()
                .position(|(_, index)| network.services[*index].name == *service)
        };
        let exists = |service: &String| {
            network
                .services
                .iter()
                .any(|known| known.namespace == name && known.name == *service)
        };
        let mut ingresses: Vec<(usize, usize)> = network
            .ingresses
            .iter()
            .enumerate()
            .filter(|(_, ingress)| ingress.namespace == name)
            .filter_map(|(index, ingress)| {
                let service = ingress.services.iter().find_map(shown);
                let broken = !ingress.services.iter().all(exists);
                match service {
                    Some(service) => Some((service, index)),
                    None => broken.then_some((usize::MAX, index)),
                }
            })
            .collect();
        ingresses.sort();

        let mut namespace = Self {
            name: name.to_string(),
            apps: zone,
            services: Vec::new(),
            claims: Vec::new(),
        };
        if services.is_empty() && ingresses.is_empty() && claims.is_empty() {
            return namespace;
        }
        let step = |map: &mut Map, title: &str| {
            let step = map.zone(Layer::Runtime, title, "", Some(zone));
            map.nodes[step].step = true;
            step
        };
        let object = |title: &str, detail: String, kind: &str| {
            Node::new(
                Layer::Runtime,
                title,
                detail,
                Target::ClusterObject {
                    namespace: name.to_string(),
                    resource: format!("{kind}/{title}"),
                },
            )
        };
        let entry = (!ingresses.is_empty()).then(|| step(map, "Entry"));
        let service_step = (!services.is_empty()).then(|| step(map, "Services"));
        namespace.apps = step(map, "Apps");
        let storage = (!claims.is_empty()).then(|| step(map, "Volumes"));

        for (_, index) in services {
            let service = &network.services[index];
            let ports: Vec<String> = service.ports.iter().map(u64::to_string).collect();
            let kind = if service.kind.is_empty() {
                "service"
            } else {
                &service.kind
            };
            let mut detail = kind.to_string();
            if !ports.is_empty() {
                detail.push_str(&format!(" · port {}", ports.join(", ")));
            }
            let mut node = object(&service.name, detail, "service");
            if service.answers == Some(false) {
                node.flag("No ready pod answers behind it", true);
            }
            if let Some(step) = service_step {
                namespace.services.push((index, map.push_in(step, node)));
            }
        }
        for (_, index) in ingresses {
            let ingress = &network.ingresses[index];
            let mut node = object(&ingress.name, ingress.hosts.join(", "), "ingress");
            for missing in ingress.services.iter().filter(|service| !exists(service)) {
                node.flag(
                    format!("Sends to the service {missing}, which does not exist"),
                    true,
                );
            }
            let Some(step) = entry else { continue };
            let card = map.push_in(step, node);
            for (service, service_card) in &namespace.services {
                if ingress.services.contains(&network.services[*service].name) {
                    map.link(card, *service_card);
                }
            }
        }
        for (_, index) in claims {
            let claim = &network.claims[index];
            let detail: Vec<&str> = [claim.size.as_str(), claim.class.as_str()]
                .into_iter()
                .filter(|text| !text.is_empty())
                .collect();
            let mut node = object(&claim.name, detail.join(" · "), "persistentvolumeclaim");
            match claim.phase.as_str() {
                "Bound" | "" => {}
                "Lost" => node.flag("Its volume is lost", true),
                phase => node.flag(format!("{phase}: no volume is attached yet"), true),
            }
            if let Some(step) = storage {
                namespace.claims.push((index, map.push_in(step, node)));
            }
        }
        namespace
    }
}

/// The card of the project's own image, with what its Dockerfile should do better.
fn dockerfile_node(name: &str, dockerfile: &str) -> Node {
    let mut node = Node::new(
        Layer::Build,
        name,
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
    node
}

/// The images the project builds, linked to the jobs that build them. Returns the one of the
/// root's Dockerfile.
fn push_images(map: &mut Map, input: &Input, build_jobs: &[usize]) -> Option<usize> {
    let build = map.zone(Layer::Build, "Image", "what the pipeline ships", None);
    let project_image = input
        .dockerfile
        .as_ref()
        .map(|dockerfile| map.push_in(build, dockerfile_node(&input.root_name, dockerfile)));
    for (name, path) in &input.images {
        let node = Node::new(
            Layer::Build,
            name.clone(),
            format!("image · {}", path.display()),
            Target::File {
                path: path.clone(),
                line: None,
            },
        );
        let index = map.push_in(build, node);
        for job in build_jobs {
            map.link(*job, index);
        }
    }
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
        for job in build_jobs {
            map.link(*job, image);
        }
    }
    project_image
}

fn push_charts<'a>(map: &mut Map, project_charts: &'a [Chart]) -> Vec<(&'a Chart, usize)> {
    let zone = (!project_charts.is_empty())
        .then(|| map.zone(Layer::Build, "Helm charts", "in the project", None));
    project_charts
        .iter()
        .map(|chart| {
            let mut node = Node::new(
                Layer::Build,
                chart.name.clone(),
                format!("chart · {}", chart.version),
                Target::File {
                    path: chart.path.clone(),
                    line: None,
                },
            );
            node.parent = zone;
            (chart, map.push(node))
        })
        .collect()
}

/// A Terraform network or subnet drawn as a zone.
struct NetworkZone {
    card: usize,
    rank: u8,
    id: Option<String>,
}

impl NetworkZone {
    fn holds(&self, resource: &StateResource) -> bool {
        self.id
            .as_ref()
            .is_some_and(|id| resource.refs.contains(id))
    }
}

/// Networks become zones, subnets inside their network. The rest goes inside what it points at.
fn push_networks(map: &mut Map, zone: usize, resources: &[StateResource]) -> Vec<NetworkZone> {
    let mut networks: Vec<NetworkZone> = Vec::new();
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
            .find(|network| network.holds(resource))
            .map(|network| network.card)
            .or_else(|| {
                // A subnet with no visible link goes in the only network there is.
                let lower: Vec<usize> = networks
                    .iter()
                    .filter(|network| network.rank < rank)
                    .map(|network| network.card)
                    .collect();
                (lower.len() == 1).then(|| lower[0])
            })
            .unwrap_or(zone);
        node.parent = Some(parent);
        networks.push(NetworkZone {
            card: map.push(node),
            rank,
            id: resource.id.clone(),
        });
    }
    networks
}

/// The card of a machine of the state, and the inventory host that stands for the same one.
fn machine_node(resource: &StateResource, inventory: Option<&Inventory>) -> (Node, Option<String>) {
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
    (node, host.cloned())
}

fn resource_node(resource: &StateResource, facts: &ConfigFacts) -> Node {
    let short = format!("{}.{}", resource.kind, resource.name);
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
    node
}

/// The machines on the map, for the playbooks to point at.
#[derive(Default)]
struct Machines {
    /// `(inventory host, card)`.
    of_host: Vec<(String, usize)>,
    without_host: Vec<usize>,
}

fn push_terraform(
    map: &mut Map,
    resources: &[StateResource],
    facts: &ConfigFacts,
    inventory: Option<&Inventory>,
) -> Machines {
    let zone = map.zone(Layer::Infra, "Terraform", "what the state manages", None);
    let networks = push_networks(map, zone, resources);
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
    let mut machines = Machines::default();
    for resource in resources {
        if terraform::network_rank(&resource.kind, &resource.name).is_some() {
            continue;
        }
        let home = networks
            .iter()
            .rev()
            .find(|network| network.holds(resource))
            .map_or(zone, |network| network.card);
        if !terraform::is_machine(&resource.kind) {
            map.push_in(home, resource_node(resource, facts));
            continue;
        }
        let (node, host) = machine_node(resource, inventory);
        let index = map.push_in(home, node);
        match host {
            Some(host) => machines.of_host.push((host, index)),
            None => machines.without_host.push(index),
        }
    }
    machines
}

/// Hosts that no Terraform machine stands for get their own card, in their group.
fn push_servers(map: &mut Map, servers: usize, inventory: &Inventory, machines: &mut Machines) {
    let mut group_zones: Vec<(String, usize)> = Vec::new();
    for host in inventory.hostvars.keys() {
        if machines.of_host.iter().any(|(known, _)| known == host) {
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
        machines.of_host.push((host.clone(), index));
    }
}

fn push_ansible(
    map: &mut Map,
    inventory: &Inventory,
    playbooks: &[(String, Vec<String>)],
    mut machines: Machines,
    deploy_jobs: &[usize],
) {
    let servers = map.zone(Layer::Infra, "Servers", "Ansible inventory", None);
    let ansible_zone = map.zone(Layer::Config, "Ansible", "configures the servers", None);
    push_servers(map, servers, inventory, &mut machines);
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
            if let Some((_, machine)) = machines.of_host.iter().find(|(known, _)| known == host) {
                map.link(index, *machine);
                configured.push(*machine);
                if let Target::Machine { playbooks, .. } = &mut map.nodes[*machine].target {
                    playbooks.push(path.clone());
                }
            }
        }
        for job in deploy_jobs {
            map.link(*job, index);
        }
    }
    for (_, machine) in &machines.of_host {
        if !configured.contains(machine) {
            map.nodes[*machine].flag("No playbook configures it", false);
        }
    }
    for machine in &machines.without_host {
        map.nodes[*machine].flag("Not in the Ansible inventory: nothing configures it", false);
    }
}

/// The image comes from the project: its own name, or one of its charts.
fn is_project_image(input: &Input, image: &str) -> bool {
    let image = image.to_lowercase();
    let own = !input.root_name.is_empty() && image.contains(&input.root_name.to_lowercase());
    let chart = input
        .chart_images
        .iter()
        .any(|repository| image.contains(&repository.to_lowercase()));
    own || chart
}

fn push_containers(
    map: &mut Map,
    input: &Input,
    computer: Option<usize>,
    project_image: Option<usize>,
) {
    let volumes: BTreeSet<&str> = input
        .container_links
        .iter()
        // Those of containers left out of the map stay out too.
        .filter(|(name, ..)| {
            input
                .containers
                .iter()
                .any(|container| container.0 == *name)
        })
        .flat_map(|(_, volumes, _)| volumes)
        .map(String::as_str)
        .collect();
    // With volumes, the containers are the first of two steps.
    let (containers_zone, volumes_zone) = match computer.filter(|_| !volumes.is_empty()) {
        Some(zone) => {
            let step = |map: &mut Map, title: &str| {
                let step = map.zone(Layer::Runtime, title, "", Some(zone));
                map.nodes[step].step = true;
                step
            };
            (Some(step(map, "Containers")), Some(step(map, "Volumes")))
        }
        None => (computer, None),
    };
    let mut volume_cards: BTreeMap<&str, usize> = BTreeMap::new();
    for volume in &volumes {
        if let Some(zone) = volumes_zone {
            let node = Node::new(Layer::Runtime, *volume, "volume", Target::None);
            volume_cards.insert(*volume, map.push_in(zone, node));
        }
    }
    for (name, state, status, image) in &input.containers {
        let links = input.container_links.iter().find(|link| link.0 == *name);
        let networks = links
            .map(|(_, _, networks)| networks.join(", "))
            .filter(|networks| !networks.is_empty())
            .map(|networks| format!(" · on {networks}"))
            .unwrap_or_default();
        let mut node = Node::new(
            Layer::Runtime,
            name.clone(),
            format!("container · {image}{networks}"),
            Target::Container { name: name.clone() },
        );
        if state == "exited" || state == "created" {
            node.mark_removable(format!("Stopped: {status}"), None);
        } else if status.contains("unhealthy") {
            node.flag("Its health check fails", true);
        } else if state == "restarting" {
            node.flag("Restarts in a loop", true);
        }
        let index = match containers_zone {
            Some(zone) => map.push_in(zone, node),
            None => map.push(node),
        };
        for volume in links.iter().flat_map(|(_, volumes, _)| volumes) {
            if let Some(card) = volume_cards.get(volume.as_str()) {
                map.link(index, *card);
            }
        }
        if let Some(image_node) = project_image
            && is_project_image(input, image)
        {
            map.link(image_node, index);
        }
    }
}

fn workload_node(workload: &Workload) -> Node {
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
    node
}

fn push_workloads(
    map: &mut Map,
    input: &Input,
    cluster: Option<usize>,
    project_image: Option<usize>,
    deploy_jobs: &[usize],
) {
    let network = input.network.clone().unwrap_or_default();
    let mut namespaces: Vec<Namespace> = Vec::new();
    for workload in &input.workloads {
        let known = namespaces
            .iter()
            .position(|namespace| namespace.name == workload.namespace.as_ref() as &str);
        let position = known.unwrap_or_else(|| {
            namespaces.push(Namespace::new(
                map,
                cluster,
                workload.namespace.as_ref(),
                &network,
                &input.workloads,
            ));
            namespaces.len() - 1
        });
        let namespace = &namespaces[position];
        let mut node = workload_node(workload);
        for advice in &input.cluster_advice {
            let about = matches!(&advice.subject, Subject::App { kind, namespace, name }
                if kind.resource() == workload.kind.resource()
                    && *namespace == workload.namespace.as_ref() as &str
                    && *name == workload.name.as_ref() as &str);
            if about && advice.level != Level::Tip {
                node.flag(advice.title.clone(), advice.level == Level::Error);
            }
        }
        let index = map.push_in(namespace.apps, node);
        for (service, card) in &namespace.services {
            if network.services[*service].leads_to(workload) {
                map.link(*card, index);
            }
        }
        for (claim, card) in &namespace.claims {
            if network.claims[*claim].is_mounted_by(workload) {
                map.link(index, *card);
            }
        }
        if let Some(image_node) = project_image
            && workload
                .image
                .as_ref()
                .is_some_and(|image| is_project_image(input, image))
        {
            map.link(image_node, index);
        }
        for job in deploy_jobs {
            map.link(*job, index);
        }
    }
}

fn push_releases(
    map: &mut Map,
    input: &Input,
    cluster: Option<usize>,
    project_image: Option<usize>,
    charts: &[(&Chart, usize)],
    deploy_jobs: &[usize],
) {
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
        for (project_chart, node) in charts {
            if is_release_of(chart, &project_chart.name) {
                map.link(*node, index);
            }
        }
        for job in deploy_jobs {
            map.link(*job, index);
        }
        if let Some(image_node) = project_image
            && !input.chart_images.is_empty()
        {
            map.link(image_node, index);
        }
    }
}

fn push_missing_monitoring(map: &mut Map, input: &Input, zone: Option<usize>) {
    let runs_something = input
        .containers
        .iter()
        .any(|(_, state, _, _)| state == "running")
        || !input.workloads.is_empty()
        || !input.releases.is_empty();
    let monitored = input
        .containers
        .iter()
        .map(|(_, _, _, image)| image)
        .chain(
            input
                .workloads
                .iter()
                .filter_map(|workload| workload.image.as_ref()),
        )
        .chain(input.releases.iter().map(|release| &release.chart))
        .chain(map.nodes.iter().map(|node| &node.title))
        .any(|text| {
            MONITORING
                .iter()
                .any(|tool| text.to_lowercase().contains(tool))
        });
    if runs_something && !monitored {
        let zone = zone.unwrap_or_else(|| map.zone(Layer::Runtime, "Runtime", "", None));
        map.push_in(
            zone,
            Node::ghost(
                Layer::Runtime,
                "Monitoring",
                "Things run, but no metrics or dashboards show whether they are healthy.",
            ),
        );
    }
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
    let ci = map.zone(Layer::Ci, "Pipeline", "step by step", None);
    match &input.pipeline {
        Some((pipeline, checks)) => {
            (build_jobs, deploy_jobs) = push_pipeline(&mut map, ci, pipeline, checks);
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
    // The jobs that deploy with `tool`, as far as the text of the pipeline tells.
    let deployed_with = |tool: &str| -> &[usize] {
        if source.contains(tool) {
            &deploy_jobs
        } else {
            &[]
        }
    };

    let project_image = push_images(&mut map, &input, &build_jobs);
    let charts = push_charts(&mut map, &input.charts);

    let inventory = input.ansible.as_ref().map(|(inventory, _)| inventory);
    let machines = match &input.terraform {
        Some((resources, facts)) => push_terraform(&mut map, resources, facts, inventory),
        None => Machines::default(),
    };
    if let Some((inventory, playbooks)) = &input.ansible {
        let deploy_jobs = deployed_with("ansible");
        push_ansible(&mut map, inventory, playbooks, machines, deploy_jobs);
    } else if !machines.without_host.is_empty() {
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

    let computer = (!input.containers.is_empty())
        .then(|| map.zone(Layer::Runtime, "This computer", "containers", None));
    let cluster = (!input.workloads.is_empty() || !input.releases.is_empty())
        .then(|| map.zone(Layer::Runtime, "Kubernetes", "current context", None));
    push_containers(&mut map, &input, computer, project_image);
    push_workloads(
        &mut map,
        &input,
        cluster,
        project_image,
        deployed_with("kubectl"),
    );
    push_releases(
        &mut map,
        &input,
        cluster,
        project_image,
        &charts,
        deployed_with("helm"),
    );
    push_missing_monitoring(&mut map, &input, cluster.or(computer));
    map
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{ansible::parse_inventory, probes::WorkloadKind};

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
            images: vec![("shop-worker".into(), "worker/Dockerfile".into())],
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
                labels: Default::default(),
                claims: Vec::new(),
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
            network: None,
            cluster_advice: Vec::new(),
            container_links: Vec::new(),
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
    fn a_workload_carries_what_its_pods_say() {
        let mut input = input();
        input.workloads[0].ready = 2;
        let advice = |level, name: &str, title: &str| Advice {
            level,
            topic: crate::cluster_advice::Topic::Stability,
            subject: Subject::App {
                kind: crate::cluster::AppKind::Deployment,
                namespace: "default".into(),
                name: name.into(),
            },
            title: title.into(),
            why: String::new(),
            fix: String::new(),
        };
        input.cluster_advice = vec![
            advice(Level::Error, "api", "Killed for lack of memory"),
            advice(Level::Warning, "other", "No memory limit"),
            advice(Level::Tip, "api", "Only one replica"),
        ];
        let map = build(input);
        let (_, api) = find(&map, "api");
        assert_eq!(api.status, Status::Error);
        assert_eq!(api.reasons, ["Killed for lack of memory"]);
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
    fn a_pipeline_is_a_chain_of_steps_from_left_to_right() {
        let mut jobs: Vec<Job> = (0..7)
            .map(|index| job(&format!("test {index}"), Role::Test))
            .collect();
        jobs.push(job("image", Role::Build));
        let pipeline = Pipeline {
            provider: Provider::GitLab,
            columns: vec!["test".into(), "build".into()],
            layout: vec![(0..7).collect(), vec![7]],
            jobs,
            edges: vec![(0, 7)],
            source: String::new(),
        };
        let map = build(Input {
            pipeline: Some((pipeline, Vec::new())),
            ..Input::default()
        })
        .view(true, true);
        let find = |title: &str| {
            map.nodes
                .iter()
                .position(|node| node.title == title)
                .unwrap_or_else(|| panic!("no {title}"))
        };
        let (test, build) = (find("test"), find("build"));
        assert!(map.edges.contains(&(test, build)));
        assert!(map.edges.contains(&(find("test 0"), find("image"))));
        // Four jobs stay, the three others are one card.
        assert_eq!(
            map.nodes[find("3 more jobs")].detail,
            "test 4, test 5, test 6"
        );

        let (rects, ..) = map.layout(Metrics {
            card_w: 200.,
            card_h: 70.,
            gap: 10.,
            header: 30.,
            zone_gap: 20.,
            row_gap: 100.,
            padding: 20.,
            arc_room: 50.,
            columns: 2,
        });
        assert_eq!(rects[test].y, rects[build].y);
        assert!(rects[build].x > rects[test].x + rects[test].w);
        assert_eq!(rects[find("test 0")].x, rects[find("test 1")].x);
    }

    #[test]
    fn a_namespace_shows_the_way_from_the_ingress_to_the_volume() {
        let mut input = input();
        input.workloads[0].labels = [("app".to_string(), "api".to_string())].into();
        input.workloads[0].claims = vec!["data-api-*".into()];
        input.network = crate::kube_network::parse(crate::kube_network::tests::NETWORK).ok();
        let map = build(input);
        let card = |resource: &str| {
            map.nodes
                .iter()
                .position(|node| match &node.target {
                    Target::Workload { resource: own, .. }
                    | Target::ClusterObject { resource: own, .. } => own == resource,
                    _ => false,
                })
                .unwrap_or_else(|| panic!("no {resource}"))
        };
        let service = card("service/api");
        let workload = card("deployment/api");
        let volume = card("persistentvolumeclaim/data-api-0");
        assert!(map.edges.contains(&(card("ingress/web"), service)));
        assert!(map.edges.contains(&(service, workload)));
        assert!(map.edges.contains(&(workload, volume)));
        assert_eq!(
            map.nodes[card("ingress/web")].reasons,
            ["Sends to the service missing, which does not exist"]
        );
        assert_eq!(
            map.nodes[card("service/idle")].reasons,
            ["No ready pod answers behind it"]
        );
        // Neither another namespace nor a claim that no workload mounts.
        assert!(!map.nodes.iter().any(|node| node.title == "other"));
        assert!(!map.nodes.iter().any(|node| node.title == "data-api-old"));
    }

    #[test]
    fn containers_lead_to_their_volumes() {
        let mut input = input();
        input.container_links = vec![(
            "shop-web".into(),
            vec!["uploads".into()],
            vec!["front".into()],
        )];
        let map = build(input);
        let (container, node) = find(&map, "shop-web");
        assert!(node.detail.ends_with("on front"));
        assert!(map.edges.contains(&(container, find(&map, "uploads").0)));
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
