//! The Map window: the project's whole DevOps chain drawn as cards and links, with what is
//! wrong, what is missing and what could go, and the actions of each card one click away.

use std::{
    path::{Path, PathBuf},
    sync::Arc,
    time::Instant,
};

use db::kvp::KeyValueStore;
use editor::Editor;
use gpui::{
    Bounds, ClickEvent, DismissEvent, Entity, EventEmitter, FocusHandle, Focusable, Hsla,
    PathBuilder, PathPromptOptions, Pixels, Point, PromptLevel, ScrollHandle, Subscription, Task,
    WeakEntity, canvas, point, px, quad, size,
};
use task::{HideStrategy, RevealStrategy, RevealTarget, Shell, SpawnInTerminal, TaskId};
use ui::{Tooltip, prelude::*, utils::WithRemSize};
use util::ResultExt as _;
use workspace::{ModalView, OpenOptions, Workspace};

use crate::{
    DevOpsState, Tool, agent,
    agent_map_view::AgentMap,
    ansible, ansible_project, commands,
    map::{self, Input, Layer, Map, Node, Status, Target},
    map_scope::{self, Scope},
    motion,
    pan::{self, Pan},
    pipeline,
    pipeline_view::bezier,
    probes::{self, Snapshot},
    terraform,
};

const METRICS: map::Metrics = map::Metrics {
    card_w: 220.,
    card_h: 74.,
    gap: 14.,
    header: 34.,
    zone_gap: 48.,
    row_gap: 110.,
    padding: 28.,
    arc_room: 64.,
    columns: 3,
};
/// Under this zoom the cards only show their name.
const FAR: f32 = 0.6;
/// The names stop shrinking here, to stay readable.
const FAR_TEXT: f32 = 0.55;
/// Seconds one card takes to spring into place.
const ENTER: f32 = 0.64;

pub struct MapModal {
    workspace: WeakEntity<Workspace>,
    state: Entity<DevOpsState>,
    root: PathBuf,
    /// Everything found; `map` is the part on screen.
    full: Option<Map>,
    map: Option<Map>,
    engine: &'static str,
    inventory: Option<ansible::Inventory>,
    inventory_arg: Option<String>,
    /// How the project itself runs its playbooks.
    ansible_project: ansible_project::Project,
    opened: Instant,
    selected: Vec<usize>,
    hovered: Option<usize>,
    problems: bool,
    suggestions: bool,
    /// Also show what belongs to other projects. Remembered for each project.
    outside: bool,
    /// How many resources belong to other projects.
    outside_count: usize,
    /// Nothing that runs belongs to the project.
    undeployed: bool,
    /// The folders whose resources are shown with those of the project.
    linked: Vec<PathBuf>,
    /// The AI sessions, once they were asked for.
    agents: Option<(Entity<AgentMap>, Subscription)>,
    /// The map shows the AI sessions instead of the project. Remembered for each project.
    showing_agents: bool,
    zoom: f32,
    /// How many cards wide the zones are, chosen to fill the view.
    columns: usize,
    /// The whole map stays in view until the user moves or zooms.
    fitting: bool,
    /// The number of cards and the view it was last fitted for.
    fitted: Option<(usize, gpui::Size<Pixels>)>,
    /// The tool the map was opened from: its cards stand out until "Whole chain".
    tool: Option<Tool>,
    /// The view still has to move to the cards of `tool`.
    centering: bool,
    /// `map` holds what the tools answered, not only what the files say.
    complete: bool,
    status: Option<(SharedString, Color)>,
    scroll: ScrollHandle,
    pan: Pan,
    focus_handle: FocusHandle,
    build_task: Task<()>,
    action_task: Task<()>,
    _observe: Subscription,
}

impl EventEmitter<DismissEvent> for MapModal {}
impl ModalView for MapModal {
    fn fade_out_background(&self) -> bool {
        true
    }
}

impl Focusable for MapModal {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

/// Everything the map is built from, read off the snapshot and the project's files.
fn collect(root: &Path, snapshot: Option<&Snapshot>) -> Input {
    let read = |name: &str| std::fs::read_to_string(root.join(name)).ok();
    let mut input = Input {
        root_name: root
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_default(),
        dockerfile: read("Dockerfile"),
        dockerignore: root.join(".dockerignore").is_file(),
        ..Input::default()
    };
    if let Some(Ok(pipeline)) = pipeline::load(root) {
        let checks = pipeline::audit(&pipeline);
        input.pipeline = Some((pipeline, checks));
    }
    input.chart_images = probes::chart_images(root);
    input.charts = probes::chart_dirs(root, probes::CHART_DEPTH)
        .into_iter()
        .filter_map(|dir| {
            let path = dir.join("Chart.yaml");
            let text = std::fs::read_to_string(root.join(&path)).ok()?;
            let info = commands::chart_info(&text)?;
            Some(map::Chart {
                name: info.name,
                version: info.version,
                path,
            })
        })
        .collect();
    let Some(snapshot) = snapshot else {
        return input;
    };
    if let Some(Ok(docker)) = &snapshot.docker {
        input.images = docker
            .files
            .images
            .iter()
            .filter(|image| image.path != Path::new("Dockerfile"))
            .map(|image| (image.name.clone(), image.path.clone()))
            .collect();
        input.containers = docker
            .containers
            .iter()
            .map(|container| {
                (
                    container.name.clone(),
                    container.state.clone(),
                    container.status.clone(),
                    container.image.clone(),
                )
            })
            .collect();
        input.container_links = docker
            .containers
            .iter()
            .map(|container| {
                // A path is a folder of the computer, not a volume.
                let volumes = container.mounts.iter().filter(|name| !name.contains('/'));
                (
                    container.name.clone(),
                    volumes.cloned().collect(),
                    container.networks.clone(),
                )
            })
            .collect();
        if let Ok(images) = &docker.images {
            input.dangling_images = images
                .iter()
                .filter(|image| image.reference.contains("<none>"))
                .count();
        }
    }
    if let Some(Ok(tf)) = &snapshot.terraform {
        let texts: Vec<String> = terraform::tf_files(root, 3)
            .into_iter()
            .filter_map(|file| std::fs::read_to_string(file).ok())
            .collect();
        let resources = tf.resources.clone().unwrap_or_default();
        input.terraform = Some((resources, terraform::config_facts(&texts)));
    }
    if let Some(Ok(ansible)) = &snapshot.ansible
        && let Ok(inventory) = &ansible.inventory
    {
        let playbooks = ansible
            .playbooks
            .iter()
            .map(|path| {
                let hosts = read(path)
                    .map(|text| ansible::playbook_hosts(&text))
                    .unwrap_or_default();
                (path.clone(), hosts)
            })
            .collect();
        input.ansible = Some((inventory.clone(), playbooks));
    }
    if let Some(Ok(kubernetes)) = &snapshot.kubernetes
        && let Ok(workloads) = &kubernetes.workloads
    {
        input.workloads = workloads.clone();
        input.network = kubernetes.network.clone();
    }
    if let Some(Ok(helm)) = &snapshot.helm
        && let Ok(releases) = &helm.releases
    {
        input.releases = releases
            .iter()
            .map(|release| map::Release {
                name: release.name.clone(),
                namespace: release.namespace.clone(),
                status: release.status.clone(),
                chart: release.chart.clone(),
            })
            .collect();
    }
    input
}

fn node_icon(node: &Node) -> IconName {
    match (&node.target, node.layer) {
        (_, _) if node.status == Status::Ghost => IconName::Plus,
        (Target::Machine { .. }, _) => IconName::Server,
        (Target::Container { .. }, _) | (Target::DanglingImages, _) => IconName::Box,
        (Target::Workload { .. }, _) => IconName::Server,
        (Target::ClusterObject { resource, .. }, _) => match resource.split('/').next() {
            Some("ingress") => IconName::Public,
            Some("persistentvolumeclaim") => IconName::Archive,
            _ => IconName::Link,
        },
        (Target::Release { .. }, _) => IconName::Blocks,
        (Target::Playbook { .. }, _) => IconName::ListTree,
        (Target::Resource { .. }, _) => IconName::FileCode,
        (_, Layer::Ci) => IconName::Rerun,
        (_, Layer::Build) => IconName::ToolHammer,
        _ => IconName::Settings,
    }
}

fn zone_icon(node: &Node) -> IconName {
    match (&node.target, node.layer) {
        (Target::Resource { .. }, _) => IconName::Hash,
        (_, Layer::Ci) => IconName::Rerun,
        (_, Layer::Build) => IconName::Box,
        (_, Layer::Config) => IconName::ListTree,
        (_, Layer::Runtime) => IconName::Server,
        _ => IconName::Blocks,
    }
}

fn status_color(status: Status) -> Color {
    match status {
        Status::Ok => Color::Success,
        Status::Warning => Color::Warning,
        Status::Error => Color::Error,
        Status::Ghost => Color::Accent,
        Status::Remove => Color::Muted,
    }
}

fn status_label(status: Status) -> &'static str {
    match status {
        Status::Ok => "In place",
        Status::Warning => "To fix",
        Status::Error => "Broken",
        Status::Ghost => "Missing: worth adding",
        Status::Remove => "Could be removed",
    }
}

fn remembered(choice: &str, root: &Path, cx: &App) -> bool {
    KeyValueStore::global(cx)
        .read_kvp(&format!("atelier:{choice}:{}", root.display()))
        .log_err()
        .flatten()
        .is_some_and(|value| value == "1")
}

fn remember(choice: &str, root: &Path, value: bool, cx: &App) {
    let key = format!("atelier:{choice}:{}", root.display());
    let value = if value { "1" } else { "0" };
    let kvp = KeyValueStore::global(cx);
    db::write_and_log(
        cx,
        move || async move { kvp.write_kvp(key, value.into()).await },
    );
}

impl MapModal {
    pub fn new(
        workspace: WeakEntity<Workspace>,
        state: Entity<DevOpsState>,
        root: PathBuf,
        tool: Option<Tool>,
        agents: Option<bool>,
        cx: &mut Context<Self>,
    ) -> Self {
        let observe = cx.observe(&state, |this, _, cx| this.rebuild(cx));
        let outside = remembered("map-outside", &root, cx);
        let mut this = Self {
            workspace,
            state,
            root,
            full: None,
            map: None,
            engine: "docker",
            inventory: None,
            inventory_arg: None,
            ansible_project: Default::default(),
            opened: Instant::now(),
            selected: Vec::new(),
            hovered: None,
            problems: false,
            // The security cards are mostly the missing ones.
            suggestions: tool == Some(Tool::Security),
            outside,
            outside_count: 0,
            undeployed: false,
            linked: Vec::new(),
            agents: None,
            showing_agents: false,
            zoom: 1.,
            columns: METRICS.columns,
            fitting: tool.is_none(),
            fitted: None,
            tool,
            centering: tool.is_some(),
            complete: false,
            status: None,
            scroll: ScrollHandle::new(),
            pan: Pan::default(),
            focus_handle: cx.focus_handle(),
            build_task: Task::ready(()),
            action_task: Task::ready(()),
            _observe: observe,
        };
        if agents.unwrap_or_else(|| remembered("map-agents", &this.root, cx)) {
            this.show_agents(true, cx);
        }
        this.rebuild(cx);
        this
    }

    fn show_agents(&mut self, shown: bool, cx: &mut Context<Self>) {
        self.showing_agents = shown;
        if shown && self.agents.is_none() {
            let workspace = self.workspace.clone();
            let agents = cx.new(|cx| AgentMap::new(workspace, cx));
            let dismissed = cx.subscribe(&agents, |_, _, _: &DismissEvent, cx| {
                cx.emit(DismissEvent);
            });
            self.agents = Some((agents, dismissed));
        }
        cx.notify();
    }

    fn choose_agents(&mut self, shown: bool, cx: &mut Context<Self>) {
        remember("map-agents", &self.root, shown, cx);
        self.show_agents(shown, cx);
    }

    fn shown_agents(&self) -> Option<Entity<AgentMap>> {
        let (agents, _) = self.agents.as_ref().filter(|_| self.showing_agents)?;
        Some(agents.clone())
    }

    fn select_agent(&mut self, step: isize, cx: &mut Context<Self>) {
        if let Some(agents) = self.shown_agents() {
            agents.update(cx, |agents, cx| agents.select_by(step, cx));
        }
    }

    fn confirm(&mut self, _: &menu::Confirm, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(agents) = self.shown_agents() {
            agents.update(cx, |agents, cx| agents.open_selected(window, cx));
        }
    }

    fn rebuild(&mut self, cx: &mut Context<Self>) {
        // The state follows the active repository; this window stays on the one it opened for.
        if self
            .state
            .read(cx)
            .shown_root()
            .is_some_and(|root| root != self.root)
        {
            return;
        }
        let snapshot: Option<Arc<Snapshot>> = self.state.read(cx).snapshot.clone();
        if let Some(snapshot) = &snapshot {
            if let Some(Ok(docker)) = &snapshot.docker {
                self.engine = docker.engine;
            }
            if let Some(Ok(ansible)) = &snapshot.ansible {
                self.inventory = ansible.inventory.as_ref().ok().cloned();
                self.inventory_arg = ansible.inventory_arg.clone();
                self.ansible_project = ansible.project.clone();
            }
        }
        let root = self.root.clone();
        let complete = snapshot.is_some();
        let outside = self.outside;
        self.build_task = cx.spawn(async move |this, cx| {
            let (map, outside_count, undeployed, linked) = cx
                .background_spawn(async move {
                    let linked = map_scope::linked_projects(&root)
                        .log_err()
                        .unwrap_or_default();
                    let compose = snapshot
                        .as_deref()
                        .and_then(|snapshot| snapshot.docker.as_ref()?.as_ref().ok())
                        .is_some_and(|docker| docker.compose);
                    let mut input = collect(&root, snapshot.as_deref());
                    let count = Scope::read(&root, &linked).apply(&mut input, compose);
                    let undeployed = input.workloads.is_empty()
                        && input.releases.is_empty()
                        && input.containers.is_empty();
                    if outside {
                        input = collect(&root, snapshot.as_deref());
                    }
                    (map::build(input), count, undeployed, linked)
                })
                .await;
            this.update(cx, |this, cx| {
                this.full = Some(map);
                this.outside_count = outside_count;
                this.undeployed = undeployed;
                this.linked = linked;
                this.complete = complete;
                this.apply_view(cx);
            })
            .log_err();
        });
    }

    fn toggle_outside(&mut self, cx: &mut Context<Self>) {
        self.outside = !self.outside;
        remember("map-outside", &self.root, self.outside, cx);
        self.rebuild(cx);
    }

    fn link_project(&mut self, cx: &mut Context<Self>) {
        let folders = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: true,
            prompt: Some("Link to this project".into()),
        });
        cx.spawn(async move |this, cx| {
            let Some(folders) = folders
                .await
                .ok()
                .and_then(|picked| picked.log_err())
                .flatten()
            else {
                return;
            };
            this.update(cx, |this, cx| this.set_links(folders, true, cx))
                .log_err();
        })
        .detach();
    }

    fn set_links(&mut self, folders: Vec<PathBuf>, linked: bool, cx: &mut Context<Self>) {
        let root = self.root.clone();
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_spawn(async move {
                    folders
                        .iter()
                        .try_for_each(|folder| map_scope::set_link(&root, folder, linked))
                })
                .await;
            this.update(cx, |this, cx| {
                this.status = result
                    .err()
                    .map(|error| (format!("{error:#}").into(), Color::Error));
                this.rebuild(cx);
                cx.notify();
            })
            .log_err();
        })
        .detach();
    }

    fn apply_view(&mut self, cx: &mut Context<Self>) {
        let map = self
            .full
            .as_ref()
            .map(|full| full.view(self.problems, self.suggestions));
        // A refresh can shorten the map: drop selections that no longer exist.
        let len = map.as_ref().map_or(0, |map| map.nodes.len());
        self.selected.retain(|&index| index < len);
        self.hovered = None;
        self.map = map;
        cx.notify();
    }

    fn cancel(&mut self, _: &menu::Cancel, _: &mut Window, cx: &mut Context<Self>) {
        cx.emit(DismissEvent);
    }

    fn select(&mut self, index: usize, event: &ClickEvent, cx: &mut Context<Self>) {
        if self.pan.take_drag() {
            return;
        }
        let modifiers = event.modifiers();
        if modifiers.shift || modifiers.control || modifiers.platform {
            if let Some(position) = self.selected.iter().position(|&i| i == index) {
                self.selected.remove(position);
            } else {
                self.selected.push(index);
            }
        } else if self.selected == [index] {
            self.selected.clear();
        } else {
            self.selected = vec![index];
        }
        cx.notify();
    }

    fn terminal(&mut self, command: String, window: &mut Window, cx: &mut Context<Self>) {
        let spawn = SpawnInTerminal {
            id: TaskId(format!("atelier-map: {command}")),
            full_label: command.clone(),
            label: command.clone(),
            command: Some(command.clone()),
            command_label: command,
            cwd: Some(self.root.clone()),
            env: probes::kubeconfig_env(&self.root).into_iter().collect(),
            use_new_terminal: true,
            allow_concurrent_runs: true,
            reveal: RevealStrategy::Always,
            reveal_target: RevealTarget::Dock,
            hide: HideStrategy::Never,
            shell: Shell::System,
            show_summary: true,
            show_command: true,
            show_rerun: true,
            ..Default::default()
        };
        cx.emit(DismissEvent);
        if let Ok(task) = self.workspace.update(cx, |workspace, cx| {
            workspace.spawn_in_terminal(spawn, window, cx)
        }) {
            task.detach();
        }
    }

    /// Runs `command` in a terminal, after a warning when it touches production hosts.
    /// A playbook the project prepares, or that misses something, would fail on its own.
    fn runs_directly(&self, playbook: &str) -> bool {
        let project = &self.ansible_project;
        project.missing.is_empty()
            && !project
                .commands
                .iter()
                .any(|command| command.playbooks.iter().any(|used| used == playbook))
    }

    fn playbook_line(&self, args: &[String]) -> String {
        let mut line = ansible::shell_line(&self.ansible_project.playbook_program, args);
        if self.ansible_project.ask_vault {
            line.push_str(" --ask-vault-pass");
        }
        line
    }

    fn guarded_terminal(
        &mut self,
        production: Option<String>,
        command: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(name) = production else {
            self.terminal(command, window, cx);
            return;
        };
        let answer = window.prompt(
            PromptLevel::Critical,
            &format!("This targets the production host {name}"),
            Some(&command),
            &["Run on production", "Cancel"],
            cx,
        );
        cx.spawn_in(window, async move |this, cx| {
            if answer.await == Ok(0) {
                this.update_in(cx, |this, window, cx| this.terminal(command, window, cx))
                    .log_err();
            }
        })
        .detach();
    }

    fn open_file(
        &mut self,
        path: PathBuf,
        line: Option<u32>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        cx.emit(DismissEvent);
        let path = self.root.join(path);
        let Ok(open) = self.workspace.update(cx, |workspace, cx| {
            workspace.open_abs_path(path, OpenOptions::default(), window, cx)
        }) else {
            return;
        };
        cx.spawn_in(window, async move |_, cx| {
            let item = open.await?;
            if let (Some(line), Some(editor)) = (line, item.downcast::<Editor>()) {
                editor.update_in(cx, |editor, window, cx| {
                    let point = text::Point::new(line.saturating_sub(1), 0);
                    editor.go_to_singleton_buffer_point(point, window, cx);
                })?;
            }
            anyhow::Ok(())
        })
        .detach_and_log_err(cx);
    }

    fn ask_agent(&mut self, prompt: String, window: &mut Window, cx: &mut Context<Self>) {
        cx.emit(DismissEvent);
        self.workspace
            .update(cx, |workspace, cx| {
                agent::open_thread(workspace, &prompt, window, cx)
            })
            .log_err();
    }

    /// Runs a command in the background, then reloads every tool so the map redraws.
    fn run(
        &mut self,
        label: String,
        program: &'static str,
        args: Vec<String>,
        cx: &mut Context<Self>,
    ) {
        let executor = cx.background_executor().clone();
        let root = self.root.clone();
        self.status = Some((format!("{label}…").into(), Color::Muted));
        cx.notify();
        self.action_task = cx.spawn(async move |this, cx| {
            let result = cx
                .background_spawn(
                    async move { probes::run(&executor, &root, program, &args).await },
                )
                .await;
            this.update(cx, |this, cx| {
                this.status = Some(match result {
                    Ok(_) => (format!("{label}: done").into(), Color::Success),
                    Err(error) => (format!("{label}: {error:#}").into(), Color::Error),
                });
                this.selected.clear();
                this.state.update(cx, |state, cx| state.refresh(cx));
            })
            .log_err();
        });
    }

    fn confirm_run(
        &mut self,
        title: &'static str,
        label: String,
        program: &'static str,
        args: Vec<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let command = format!("{program} {}", args.join(" "));
        let answer = window.prompt(
            PromptLevel::Warning,
            title,
            Some(&command),
            &["Run", "Cancel"],
            cx,
        );
        cx.spawn_in(window, async move |this, cx| {
            if answer.await == Ok(0) {
                this.update(cx, |this, cx| this.run(label, program, args, cx))
                    .log_err();
            }
        })
        .detach();
    }

    fn prompt_for(node: &Node) -> String {
        if let Some(prompt) = &node.prompt {
            return prompt.clone();
        }
        let what = match node.status {
            Status::Remove => "could be removed",
            _ => "has problems",
        };
        format!(
            "In this project, \"{}\" ({}) {what}: {}. Look at the code and the configuration \
             behind it, fix what should be fixed (or remove it if it is dead), and explain \
             what you changed.",
            node.title,
            node.detail,
            node.reasons.join("; ")
        )
    }

    fn metrics(&self) -> map::Metrics {
        map::Metrics {
            columns: self.columns,
            ..METRICS
        }
        .scaled(self.zoom)
    }

    /// Shows the whole map at once, as large as the view allows.
    fn fit(&mut self) {
        let Some(map) = self.map.as_ref().filter(|_| self.fitting) else {
            return;
        };
        let view = self.scroll.bounds().size;
        let key = (map.nodes.len(), view);
        if view.width <= px(0.) || map.nodes.is_empty() || self.fitted == Some(key) {
            return;
        }
        let zoom_with = |columns: usize| {
            let (_, width, height) = map.layout(map::Metrics { columns, ..METRICS });
            (f32::from(view.width) / width).min(f32::from(view.height) / height)
        };
        let mut best = (0., METRICS.columns);
        for columns in 1..=8 {
            let zoom = zoom_with(columns);
            if zoom > best.0 {
                best = (zoom, columns);
            }
        }
        self.zoom = best.0.clamp(pan::MIN_ZOOM, 1.);
        self.columns = best.1;
        self.fitted = Some(key);
        self.scroll.set_offset(Point::default());
    }

    /// Scrolls to the cards of the tool once, when both the cards and the size of the view are known.
    fn center_on_tool(&mut self) {
        let (Some(tool), Some(map)) = (self.tool, &self.map) else {
            return;
        };
        let view = self.scroll.bounds().size;
        if !self.centering || !self.complete || view.width <= px(0.) {
            return;
        }
        self.centering = false;
        if let Some(focus) = map.focus(tool) {
            let (rects, ..) = map.layout(self.metrics());
            let view = (f32::from(view.width), f32::from(view.height));
            let (x, y) = map::offset_to_focus(&rects, &focus, view);
            self.scroll.set_offset(point(px(x), px(y)));
        }
    }

    fn zoom_with_wheel(&mut self, event: &gpui::ScrollEvent, cx: &mut Context<Self>) {
        if !event.modifiers.secondary(cx) {
            return;
        }
        // Past the bounds too: the wheel must not start scrolling while Ctrl is held.
        cx.stop_propagation();
        let zoom = pan::zoom_after(self.zoom, &event.delta);
        if zoom == self.zoom {
            return;
        }
        self.fitting = false;
        let cursor = event.position - self.scroll.bounds().origin;
        let ratio = zoom / self.zoom;
        self.scroll
            .set_offset(pan::offset_after_zoom(self.scroll.offset(), cursor, ratio));
        self.zoom = zoom;
        cx.notify();
    }

    fn render_empty(&self, cx: &mut Context<Self>) -> AnyElement {
        let snapshot = self.state.read(cx).snapshot.clone();
        let kubernetes_error =
            snapshot
                .as_ref()
                .and_then(|snapshot| match snapshot.kubernetes.as_ref()? {
                    Ok(kubernetes) => kubernetes.workloads.as_ref().err().cloned(),
                    Err(error) => Some(error.clone()),
                });
        let (title, detail) = if snapshot.is_none() {
            (
                "Reading the project's tools…".to_string(),
                "The map fills in as they answer.",
            )
        } else {
            (
                format!("Nothing to draw for {}", self.root.display()),
                "The map reads the CI pipeline, the Dockerfile, Helm charts, Terraform, Ansible and the Kubernetes cluster.",
            )
        };
        v_flex()
            .flex_1()
            .h_full()
            .items_center()
            .justify_center()
            .gap_2()
            .p_4()
            .child(Label::new(title))
            .child(
                Label::new(detail)
                    .size(LabelSize::Small)
                    .color(Color::Muted),
            )
            .when_some(kubernetes_error, |this, error| {
                this.child(
                    Label::new(format!("Kubernetes: {error}"))
                        .size(LabelSize::Small)
                        .color(Color::Error),
                )
            })
            .into_any_element()
    }

    fn render_map(&self, map: &Map, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let (rects, width, height) = map.layout(self.metrics());
        let far = self.zoom < FAR;
        let elapsed = self.opened.elapsed().as_secs_f32();
        window.request_animation_frame();
        let colors = cx.theme().colors();
        let status_colors = cx.theme().status();
        let focus = self.hovered.or(match self.selected.as_slice() {
            [one] => Some(*one),
            _ => None,
        });
        let tool_focus = self.tool.and_then(|tool| map.focus(tool));
        let faded = |index: usize| {
            let outside = tool_focus.as_ref().is_some_and(|focus| !focus[index]);
            if outside { 0.35 } else { 1. }
        };
        let connected = |index: usize| {
            focus.is_some_and(|focus| {
                focus == index
                    || map.edges.iter().any(|&(from, to)| {
                        (from == focus && to == index) || (to == focus && from == index)
                    })
            })
        };
        let depth_of = |mut index: usize| {
            let mut depth = 0;
            while let Some(parent) = map.nodes[index].parent
                && depth < map.nodes.len()
            {
                index = parent;
                depth += 1;
            }
            depth
        };
        let corner = |rect: map::Rect, fx: f32, fy: f32| {
            point(px(rect.x + rect.w * fx), px(rect.y + rect.h * fy))
        };

        // Between zones: one arrow per pair, leaving under the source and landing on top of
        // the target, or arching over the row when both sit side by side.
        let mut pairs: Vec<(usize, usize)> = Vec::new();
        for &(from, to) in &map.edges {
            let pair = (map.root_of(from), map.root_of(to));
            if pair.0 != pair.1 && !pairs.contains(&pair) {
                pairs.push(pair);
            }
        }
        let spread = |index: usize, of: &[usize], key: &dyn Fn(usize) -> f32| {
            let mut sorted = of.to_vec();
            sorted.sort_by(|a, b| key(*a).total_cmp(&key(*b)));
            let position = sorted.iter().position(|&i| i == index).unwrap_or(0);
            (position as f32 + 1.) / (sorted.len() as f32 + 1.)
        };
        type Curve = (Point<Pixels>, Point<Pixels>, Point<Pixels>, Point<Pixels>);
        // From left to right, `down` from the top of each side.
        let across = |from: map::Rect, to: map::Rect, down: f32| -> Curve {
            let start = point(px(from.x + from.w), px(from.y + down.min(from.h)));
            let end = point(px(to.x), px(to.y + down.min(to.h)));
            let bend = px((to.x - from.x - from.w).max(0.) * 0.5);
            (
                start,
                start + point(bend, px(0.)),
                end - point(bend, px(0.)),
                end,
            )
        };
        let header_middle = METRICS.header * self.zoom * 0.5;
        let next_to = METRICS.zone_gap * self.zoom * 1.7;
        let curve_between = |from: map::Rect, to: map::Rect, out_at: f32, in_at: f32| -> Curve {
            if to.y >= from.y + from.h {
                let (start, end) = (corner(from, out_at, 1.), corner(to, in_at, 0.));
                let bend = px(((to.y - from.y - from.h) * 0.5).max(24.));
                (
                    start,
                    start + point(px(0.), bend),
                    end - point(px(0.), bend),
                    end,
                )
            } else if from.y >= to.y + to.h {
                let (start, end) = (corner(from, out_at, 0.), corner(to, in_at, 1.));
                let bend = px(((from.y - to.y - to.h) * 0.5).max(24.));
                (
                    start,
                    start - point(px(0.), bend),
                    end + point(px(0.), bend),
                    end,
                )
            } else if to.x >= from.x + from.w && to.x - from.x - from.w <= next_to {
                across(from, to, header_middle)
            } else {
                let (start, end) = (corner(from, out_at, 0.), corner(to, in_at, 0.));
                // The farther, the higher: arcs over the same row stay apart.
                let distance = ((to.x - from.x).abs() / width.max(1.)).min(1.);
                let arc = METRICS.arc_room * self.zoom * (0.45 + 0.75 * distance);
                let arc = px(arc + (from.y - to.y).max(0.));
                (
                    start,
                    start - point(px(0.), arc),
                    end - point(px(0.), arc),
                    end,
                )
            }
        };
        let flows: Vec<(Curve, f32)> = pairs
            .iter()
            .enumerate()
            .map(|(edge_index, &(from, to))| {
                let outgoing: Vec<usize> =
                    pairs.iter().filter(|p| p.0 == from).map(|p| p.1).collect();
                let incoming: Vec<usize> =
                    pairs.iter().filter(|p| p.1 == to).map(|p| p.0).collect();
                let x_of = |i: usize| rects[i].x;
                let curve = curve_between(
                    rects[from],
                    rects[to],
                    spread(to, &outgoing, &x_of),
                    spread(from, &incoming, &x_of),
                );
                let period = 2.8;
                let offset = (edge_index % 4) as f32 * (period / 4.);
                (
                    curve,
                    motion::ease_in_out_sine(((elapsed + offset) % period) / period),
                )
            })
            .collect();
        // From the header of a step to the header of the next one, in turn.
        let steps: Vec<(usize, usize)> = map
            .edges
            .iter()
            .copied()
            .filter(|&(from, to)| map.nodes[from].step && map.nodes[to].step)
            .collect();
        let turn = (elapsed * 1.2) % (steps.len() as f32 + 1.);
        let chain: Vec<(Curve, f32)> = steps
            .iter()
            .enumerate()
            .map(|(index, &(from, to))| {
                (
                    across(rects[from], rects[to], header_middle),
                    motion::ease_in_out_sine((turn - index as f32).clamp(0., 1.)),
                )
            })
            .collect();
        // Between the cards of two steps in a row: who talks to whom.
        let in_step = |index: usize| {
            let parent = map.nodes[index].parent;
            !map.nodes[index].zone && parent.is_some_and(|parent| map.nodes[parent].step)
        };
        let reach = (METRICS.zone_gap * 1.6 + METRICS.gap * 2.) * self.zoom + 1.;
        let links: Vec<(Curve, f32)> = map
            .edges
            .iter()
            .filter(|&&(from, to)| in_step(from) && in_step(to))
            .map(|&(from, to)| (rects[from], rects[to]))
            .filter(|(from, to)| {
                let distance = to.x - from.x - from.w;
                (0. ..=reach).contains(&distance)
            })
            .enumerate()
            .map(|(index, (from, to))| {
                let phase = (elapsed * 0.4 + index as f32 * 0.17) % 1.;
                (
                    across(from, to, from.h * 0.5),
                    motion::ease_in_out_sine(phase),
                )
            })
            .collect();
        // The links of the card under the mouse, drawn over the cards.
        let focused: Vec<(Curve, f32)> = focus
            .map(|focus| {
                map.edges
                    .iter()
                    .filter(|(from, to)| *from == focus || *to == focus)
                    .map(|&(from, to)| {
                        let period = 1.6;
                        let (source, target) = (rects[from], rects[to]);
                        let same_chain =
                            map.root_of(from) == map.root_of(to) && target.x >= source.x + source.w;
                        (
                            if same_chain {
                                across(source, target, source.h * 0.5)
                            } else {
                                curve_between(source, target, 0.5, 0.5)
                            },
                            motion::ease_in_out_sine((elapsed % period) / period),
                        )
                    })
                    .collect()
            })
            .unwrap_or_default();

        let reveal = ((elapsed - 0.45) / 0.6).clamp(0., 1.);
        let paint = move |curves: &[(Curve, f32)],
                          color: Hsla,
                          thickness: f32,
                          origin: Point<Pixels>,
                          window: &mut Window| {
            for ((start, control_a, control_b, end), progress) in curves {
                let (start, control_a, control_b, end) = (
                    *start + origin,
                    *control_a + origin,
                    *control_b + origin,
                    *end + origin,
                );
                let mut builder = PathBuilder::stroke(px(thickness));
                builder.move_to(start);
                let steps = 28;
                let drawn = (steps as f32 * motion::ease_out_cubic(reveal)).ceil() as usize;
                for step in 1..=drawn {
                    builder.line_to(bezier(
                        start,
                        control_a,
                        control_b,
                        end,
                        step as f32 / steps as f32,
                    ));
                }
                if drawn > 0
                    && let Ok(path) = builder.build()
                {
                    window.paint_path(path, color.opacity(0.35 + 0.65 * reveal));
                }
                if reveal >= 1. {
                    for (at, radius) in [
                        (bezier(start, control_a, control_b, end, *progress), 2.),
                        (end, 2.5),
                    ] {
                        let radius = px(radius);
                        let dot =
                            Bounds::new(at - point(radius, radius), size(radius * 2., radius * 2.));
                        window.paint_quad(quad(
                            dot,
                            radius,
                            color,
                            px(0.),
                            color,
                            Default::default(),
                        ));
                    }
                }
            }
        };
        let flow_color = if focus.is_some() {
            colors.border.opacity(0.35)
        } else {
            colors.text_muted.opacity(0.55)
        };
        let highlight = status_colors.info;
        let paint_flows = paint;
        let flows_layer = canvas(
            move |_, _, _| (),
            move |bounds: Bounds<Pixels>, _, window, _| {
                paint_flows(&flows, flow_color, 1.2, bounds.origin, window)
            },
        )
        .absolute()
        .top_0()
        .left_0()
        .size_full();
        let focus_layer = canvas(
            move |_, _, _| (),
            move |bounds: Bounds<Pixels>, _, window, _| {
                paint(&chain, flow_color, 1.2, bounds.origin, window);
                paint(&links, flow_color, 1., bounds.origin, window);
                paint(&focused, highlight, 1.6, bounds.origin, window)
            },
        )
        .absolute()
        .top_0()
        .left_0()
        .size_full();

        let pulse = 0.55 + 0.45 * (elapsed * 3.).sin().abs();
        let breathe = 0.6 + 0.4 * (0.5 + 0.5 * (elapsed * 1.6).sin());
        // Outer zones first so the inner ones and the cards paint over them.
        let mut order: Vec<usize> = (0..map.nodes.len()).collect();
        order.sort_by_key(|&index| (!map.nodes[index].zone, depth_of(index)));
        let items =
            order.into_iter().map(|index| {
                let node = &map.nodes[index];
                let rect = rects[index];
                let depth = depth_of(index);
                let delay = (depth as f32 * 0.09 + index as f32 * 0.012).min(0.7);
                let local = ((elapsed - delay) / ENTER).clamp(0., 1.);
                let appear = motion::ease_out_cubic(local / 0.4);
                let selected = self.selected.contains(&index);
                let hovered = self.hovered == Some(index);
                let dimmed = focus.is_some() && !connected(index);
                if node.zone {
                    let network = node.target != Target::None;
                    let header = h_flex()
                        .id(("map-zone", index))
                        .h(px(METRICS.header * self.zoom))
                        .px_2()
                        .gap_1p5()
                        .rounded_t_md()
                        .cursor_pointer()
                        .when(hovered, |header| header.bg(colors.element_hover))
                        .on_hover(cx.listener(move |this, hovered: &bool, _, cx| {
                            this.hovered = if *hovered {
                                Some(index)
                            } else {
                                this.hovered.filter(|&h| h != index)
                            };
                            cx.notify();
                        }))
                        .on_click(cx.listener(move |this, event: &ClickEvent, _, cx| {
                            this.select(index, event, cx)
                        }))
                        .child(
                            Icon::new(zone_icon(node))
                                .size(IconSize::Small)
                                .color(if network { Color::Accent } else { Color::Muted }),
                        )
                        .child(Label::new(node.title.clone()).size(LabelSize::Small))
                        .when(!node.detail.is_empty(), |header| {
                            header.child(
                                Label::new(node.detail.clone())
                                    .size(LabelSize::XSmall)
                                    .color(Color::Muted)
                                    .truncate(),
                            )
                        });
                    return div()
                        .absolute()
                        .left(px(rect.x))
                        .top(px(rect.y))
                        .w(px(rect.w))
                        .h(px(rect.h))
                        .rounded_lg()
                        .border_1()
                        .when(network, |zone| zone.border_dashed())
                        .border_color(if selected {
                            status_colors.info
                        } else if network {
                            status_colors.info.opacity(0.55)
                        } else {
                            colors.border
                        })
                        .bg(if depth % 2 == 0 {
                            colors.panel_background
                        } else {
                            colors.surface_background
                        })
                        .opacity(appear * faded(index) * if dimmed { 0.55 } else { 1. })
                        .child(header)
                        .into_any_element();
                }
                let position = motion::spring(local);
                let border = match node.status {
                    _ if selected => status_colors.info,
                    Status::Ok => colors.border,
                    Status::Warning => status_colors.warning,
                    Status::Error => status_colors.error.opacity(pulse),
                    Status::Ghost => status_colors.info.opacity(breathe),
                    Status::Remove => colors.border_variant,
                };
                let first_reason = node.reasons.first().cloned();
                div()
                    .id(("map-card", index))
                    .absolute()
                    .left(px(rect.x))
                    .top(px(rect.y + 14. * (1. - position)))
                    .w(px(rect.w))
                    .h(px(rect.h))
                    .when(far, |card| card.px_1().flex().items_center())
                    .when(!far, |card| card.p_2())
                    .overflow_hidden()
                    .rounded_lg()
                    .border_1()
                    .when(
                        matches!(node.status, Status::Ghost | Status::Remove),
                        |card| card.border_dashed(),
                    )
                    .border_color(border)
                    .bg(if selected {
                        colors.element_selected
                    } else if hovered {
                        colors.element_hover
                    } else if node.status == Status::Ghost {
                        colors.panel_background
                    } else {
                        colors.elevated_surface_background
                    })
                    .opacity(
                        appear
                            * faded(index)
                            * if dimmed {
                                0.3
                            } else if node.status == Status::Remove {
                                0.75
                            } else {
                                1.
                            },
                    )
                    .cursor_pointer()
                    .on_hover(cx.listener(move |this, hovered: &bool, _, cx| {
                        this.hovered = if *hovered {
                            Some(index)
                        } else {
                            this.hovered.filter(|&h| h != index)
                        };
                        cx.notify();
                    }))
                    .on_click(cx.listener(move |this, event: &ClickEvent, _, cx| {
                        this.select(index, event, cx)
                    }))
                    .child(
                        v_flex()
                            .gap_0p5()
                            .child(
                                h_flex()
                                    .gap_1()
                                    .child(
                                        Icon::new(node_icon(node))
                                            .size(IconSize::Small)
                                            .color(status_color(node.status)),
                                    )
                                    .child(
                                        Label::new(node.title.clone())
                                            .size(LabelSize::Small)
                                            .when(node.status == Status::Remove, |label| {
                                                label.strikethrough()
                                            })
                                            .color(if node.status == Status::Ghost {
                                                Color::Accent
                                            } else {
                                                Color::Default
                                            })
                                            .truncate(),
                                    ),
                            )
                            // From far, only the names are readable.
                            .when(!far, |card| {
                                card.child(
                                    Label::new(node.detail.clone())
                                        .size(LabelSize::XSmall)
                                        .color(Color::Muted)
                                        .truncate(),
                                )
                            })
                            .when_some(first_reason.filter(|_| !far), |card, reason| {
                                card.child(
                                    Label::new(reason)
                                        .size(LabelSize::XSmall)
                                        .color(status_color(node.status))
                                        .truncate(),
                                )
                            }),
                    )
                    .into_any_element()
            });
        let items: Vec<AnyElement> = items.collect();

        div()
            .id("map-diagram")
            .flex_1()
            .min_w_0()
            .h_full()
            .min_h_0()
            .overflow_scroll()
            .cursor(if self.pan.dragging() {
                gpui::CursorStyle::ClosedHand
            } else {
                gpui::CursorStyle::OpenHand
            })
            .on_mouse_down(
                gpui::MouseButton::Left,
                cx.listener(|this, event: &gpui::MouseDownEvent, _, _| {
                    this.pan.press(event.position, &this.scroll)
                }),
            )
            .on_mouse_move(cx.listener(|this, event: &gpui::MouseMoveEvent, _, cx| {
                let pressed = event.pressed_button == Some(gpui::MouseButton::Left);
                if this.pan.drag(event.position, pressed, &this.scroll) {
                    this.fitting = false;
                    cx.notify();
                }
            }))
            .on_mouse_up(
                gpui::MouseButton::Left,
                cx.listener(|this, _: &gpui::MouseUpEvent, _, cx| {
                    this.pan.release();
                    cx.notify();
                }),
            )
            .on_mouse_up_out(
                gpui::MouseButton::Left,
                cx.listener(|this, _: &gpui::MouseUpEvent, _, cx| {
                    this.pan.release();
                    cx.notify();
                }),
            )
            .track_scroll(&self.scroll)
            .child(
                // A map smaller than the view stays in its middle.
                h_flex()
                    .justify_center()
                    .min_w_full()
                    .min_h_full()
                    .on_scroll(cx.listener(|this, event: &gpui::ScrollEvent, _, cx| {
                        this.zoom_with_wheel(event, cx)
                    }))
                    .w(px(width))
                    .h(px(height))
                    .child(
                        div()
                            .relative()
                            .flex_none()
                            .w(px(width))
                            .h(px(height))
                            .child(flows_layer)
                            .child(
                                // Text, icons and paddings are in rems: scaling them follows
                                // the cards.
                                WithRemSize::new(window.rem_size() * self.zoom.max(FAR_TEXT))
                                    .absolute()
                                    .top_0()
                                    .left_0()
                                    .size_full()
                                    .children(items),
                            )
                            .child(focus_layer),
                    ),
            )
            .into_any_element()
    }

    fn action_button(
        id: impl Into<SharedString>,
        label: impl Into<SharedString>,
        icon: IconName,
        handler: impl Fn(&mut Self, &mut Window, &mut Context<Self>) + 'static,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        Button::new(id.into(), label.into())
            .label_size(LabelSize::Small)
            .start_icon(Icon::new(icon).size(IconSize::XSmall))
            .full_width()
            .on_click(
                cx.listener(move |this, _: &ClickEvent, window, cx| handler(this, window, cx)),
            )
            .into_any_element()
    }

    fn node_actions(&self, node: &Node, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let mut actions = Vec::new();
        let engine = self.engine;
        let inventory_arg = self.inventory_arg.clone();
        match node.target.clone() {
            Target::None => {}
            Target::File { path, line } => actions.push(Self::action_button(
                "map-open",
                "Open in the editor",
                IconName::FileCode,
                move |this, window, cx| this.open_file(path.clone(), line, window, cx),
                cx,
            )),
            Target::Container { name } => {
                let logs = format!("{engine} logs -f --tail 200 {name}");
                actions.push(Self::action_button(
                    "map-logs",
                    "Logs",
                    IconName::Terminal,
                    move |this, window, cx| this.terminal(logs.clone(), window, cx),
                    cx,
                ));
                let shell = format!("{engine} exec -it {name} sh");
                actions.push(Self::action_button(
                    "map-shell",
                    "Shell",
                    IconName::Terminal,
                    move |this, window, cx| this.terminal(shell.clone(), window, cx),
                    cx,
                ));
                if node.status == Status::Remove {
                    actions.push(Self::action_button(
                        "map-rm",
                        "Remove the container",
                        IconName::Trash,
                        move |this, window, cx| {
                            this.confirm_run(
                                "Remove this stopped container?",
                                format!("Removing {name}"),
                                engine,
                                vec!["rm".into(), name.clone()],
                                window,
                                cx,
                            )
                        },
                        cx,
                    ));
                }
            }
            Target::DanglingImages => actions.push(Self::action_button(
                "map-prune",
                "Prune dangling images",
                IconName::Trash,
                move |this, window, cx| {
                    this.confirm_run(
                        "Remove every dangling image?",
                        "Pruning images".into(),
                        engine,
                        vec!["image".into(), "prune".into(), "-f".into()],
                        window,
                        cx,
                    )
                },
                cx,
            )),
            Target::Resource { address } => actions.push(Self::action_button(
                "map-declaration",
                "Open the declaration",
                IconName::FileCode,
                move |this, window, cx| match terraform::find_declaration(&this.root, &address) {
                    Some((file, line)) => this.open_file(file, Some(line), window, cx),
                    None => {
                        this.status = Some((
                            format!("No .tf file declares {address}").into(),
                            Color::Warning,
                        ));
                        cx.notify();
                    }
                },
                cx,
            )),
            Target::Machine {
                address,
                host,
                ssh,
                playbooks,
            } => {
                actions.push(Self::action_button(
                    "map-ssh",
                    "SSH",
                    IconName::Terminal,
                    move |this, window, cx| this.terminal(ssh.clone(), window, cx),
                    cx,
                ));
                let production = host
                    .as_ref()
                    .and_then(|host| self.inventory.as_ref()?.production_target(host));
                if let Some(host) = host.clone() {
                    let inventory_arg = inventory_arg.clone();
                    actions.push(Self::action_button(
                        "map-ping",
                        "Ping",
                        IconName::Rerun,
                        move |this, window, cx| {
                            if let Ok(args) = ansible::ping_args(&host, inventory_arg.as_deref()) {
                                this.terminal(ansible::shell_line("ansible", &args), window, cx)
                            }
                        },
                        cx,
                    ));
                }
                let playbooks: Vec<String> = playbooks
                    .into_iter()
                    .filter(|playbook| self.runs_directly(playbook))
                    .collect();
                for (index, playbook) in playbooks.into_iter().enumerate() {
                    let (host, production, inventory_arg) =
                        (host.clone(), production.clone(), inventory_arg.clone());
                    actions.push(Self::action_button(
                        format!("map-play-{index}"),
                        format!("Run {playbook}"),
                        IconName::PlayFilled,
                        move |this, window, cx| {
                            if let Ok(args) = ansible::playbook_args(
                                &playbook,
                                host.as_deref(),
                                inventory_arg.as_deref(),
                            ) {
                                this.guarded_terminal(
                                    production.clone(),
                                    this.playbook_line(&args),
                                    window,
                                    cx,
                                )
                            }
                        },
                        cx,
                    ));
                }
                if let Some(address) = address {
                    actions.push(Self::action_button(
                        "map-declaration",
                        "Open the declaration",
                        IconName::FileCode,
                        move |this, window, cx| {
                            if let Some((file, line)) =
                                terraform::find_declaration(&this.root, &address)
                            {
                                this.open_file(file, Some(line), window, cx)
                            }
                        },
                        cx,
                    ));
                }
            }
            Target::Playbook { path } => {
                let production = self
                    .inventory
                    .as_ref()
                    .and_then(|inventory| inventory.production_target("all"));
                for (index, command) in self.ansible_project.commands.iter().enumerate() {
                    // The Ansible tab asks for the values, where there is a form for them.
                    if !command.playbooks.contains(&path) || !command.variables.is_empty() {
                        continue;
                    }
                    let line = command.line.clone();
                    let guard = command.production.clone().filter(|_| !command.dry_run);
                    actions.push(Self::action_button(
                        format!("map-command-{index}"),
                        line.clone(),
                        IconName::PlayFilled,
                        move |this, window, cx| {
                            this.guarded_terminal(guard.clone(), line.clone(), window, cx)
                        },
                        cx,
                    ));
                }
                let direct: &[(&'static str, &'static str, &'static str)] =
                    if self.runs_directly(&path) {
                        &[
                            ("map-run", "Run", ""),
                            ("map-check", "Check (dry run)", " --check --diff"),
                        ]
                    } else {
                        &[]
                    };
                for &(id, label, extra) in direct {
                    let (path, production, inventory_arg) =
                        (path.clone(), production.clone(), inventory_arg.clone());
                    actions.push(Self::action_button(
                        id,
                        label,
                        IconName::PlayFilled,
                        move |this, window, cx| {
                            if let Ok(args) =
                                ansible::playbook_args(&path, None, inventory_arg.as_deref())
                            {
                                let command = format!("{}{extra}", this.playbook_line(&args));
                                let guard = if extra.is_empty() {
                                    production.clone()
                                } else {
                                    None
                                };
                                this.guarded_terminal(guard, command, window, cx)
                            }
                        },
                        cx,
                    ));
                }
                actions.push(Self::action_button(
                    "map-open",
                    "Open in the editor",
                    IconName::FileCode,
                    move |this, window, cx| this.open_file(PathBuf::from(&path), None, window, cx),
                    cx,
                ));
            }
            Target::Workload {
                namespace,
                resource,
            } => {
                let logs = format!("kubectl logs -f --tail 200 -n {namespace} {resource}");
                actions.push(Self::action_button(
                    "map-logs",
                    "Logs",
                    IconName::Terminal,
                    move |this, window, cx| this.terminal(logs.clone(), window, cx),
                    cx,
                ));
                let describe = format!("kubectl describe -n {namespace} {resource}");
                actions.push(Self::action_button(
                    "map-describe",
                    "Describe",
                    IconName::Terminal,
                    move |this, window, cx| this.terminal(describe.clone(), window, cx),
                    cx,
                ));
            }
            Target::ClusterObject {
                namespace,
                resource,
            } => {
                let describe = format!("kubectl describe -n {namespace} {resource}");
                actions.push(Self::action_button(
                    "map-describe",
                    "Describe",
                    IconName::Terminal,
                    move |this, window, cx| this.terminal(describe.clone(), window, cx),
                    cx,
                ));
            }
            Target::Release { name, namespace } => {
                let history = format!("helm history {name} --namespace {namespace}");
                actions.push(Self::action_button(
                    "map-history",
                    "History",
                    IconName::Terminal,
                    move |this, window, cx| this.terminal(history.clone(), window, cx),
                    cx,
                ));
            }
        }
        let agent_label = match node.status {
            Status::Ok if node.prompt.is_none() => None,
            Status::Ok => Some("Improve with the agent"),
            Status::Ghost => Some("Add with the agent"),
            Status::Remove => Some("Remove with the agent"),
            Status::Warning | Status::Error => Some("Fix with the agent"),
        };
        if let Some(label) = agent_label {
            let prompt = Self::prompt_for(node);
            actions.push(Self::action_button(
                "map-agent",
                label,
                IconName::ZedAssistant,
                move |this, window, cx| this.ask_agent(prompt.clone(), window, cx),
                cx,
            ));
        }
        actions
    }

    fn render_side(&self, cx: &mut Context<Self>) -> AnyElement {
        let side = v_flex()
            .id("map-side")
            .w(px(300.))
            .flex_none()
            .h_full()
            .min_h_0()
            .overflow_y_scroll()
            .p_3()
            .gap_2()
            .border_l_1()
            .border_color(cx.theme().colors().border);
        let Some(map) = &self.map else {
            return side
                .child(Label::new("Reading the project…").color(Color::Muted))
                .into_any_element();
        };
        match self.selected.as_slice() {
            [] => {
                let (fine, fix, add, remove) =
                    self.full.as_ref().map(Map::counts).unwrap_or_default();
                side.child(Label::new("Overview").size(LabelSize::Small))
                    .child(Label::new(format!("{fine} in place")).color(Color::Success))
                    .child(Label::new(format!("{fix} to fix")).color(if fix > 0 { Color::Warning } else { Color::Muted }))
                    .child(Label::new(format!("{add} worth adding")).color(Color::Accent))
                    .child(Label::new(format!("{remove} could be removed")).color(Color::Muted))
                    .child(
                        Label::new("Click a card for its problems and actions. Shift-click selects several to send to the agent.")
                            .size(LabelSize::XSmall)
                            .color(Color::Muted),
                    )
                    .into_any_element()
            }
            [index] => {
                let node = map.nodes[*index].clone();
                let actions = self.node_actions(&node, cx);
                side.child(
                    h_flex()
                        .gap_1()
                        .child(
                            Icon::new(node_icon(&node))
                                .size(IconSize::Small)
                                .color(status_color(node.status)),
                        )
                        .child(Label::new(node.title.clone())),
                )
                .child(
                    Label::new(format!(
                        "{} · {}",
                        node.layer.title(),
                        status_label(node.status)
                    ))
                    .size(LabelSize::XSmall)
                    .color(status_color(node.status)),
                )
                .child(
                    Label::new(node.detail.clone())
                        .size(LabelSize::Small)
                        .color(Color::Muted),
                )
                .children(node.reasons.iter().map(|reason| {
                    h_flex()
                        .gap_1()
                        .items_start()
                        .child(
                            Label::new("•")
                                .size(LabelSize::Small)
                                .color(status_color(node.status)),
                        )
                        .child(Label::new(reason.clone()).size(LabelSize::Small))
                }))
                .child(v_flex().pt_2().gap_1().children(actions))
                .into_any_element()
            }
            many => {
                let nodes: Vec<Node> = many.iter().map(|&index| map.nodes[index].clone()).collect();
                let prompt = format!(
                    "Handle these items of the project's DevOps setup, one by one, and explain \
                     what you changed:\n{}",
                    nodes
                        .iter()
                        .map(|node| format!("- {}", Self::prompt_for(node)))
                        .collect::<Vec<_>>()
                        .join("\n")
                );
                side.child(Label::new(format!("{} cards selected", nodes.len())))
                    .children(nodes.iter().map(|node| {
                        h_flex()
                            .gap_1()
                            .child(
                                Icon::new(node_icon(node))
                                    .size(IconSize::XSmall)
                                    .color(status_color(node.status)),
                            )
                            .child(
                                Label::new(node.title.clone())
                                    .size(LabelSize::Small)
                                    .truncate(),
                            )
                    }))
                    .child(Self::action_button(
                        "map-agent-many",
                        "Send to the agent",
                        IconName::ZedAssistant,
                        move |this, window, cx| this.ask_agent(prompt.clone(), window, cx),
                        cx,
                    ))
                    .child(Self::action_button(
                        "map-clear",
                        "Clear the selection",
                        IconName::Close,
                        |this, _, cx| {
                            this.selected.clear();
                            cx.notify();
                        },
                        cx,
                    ))
                    .into_any_element()
            }
        }
    }
}

impl Render for MapModal {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.fit();
        self.center_on_tool();
        let viewport = window.viewport_size();
        let counts = self.full.as_ref().map(Map::counts);
        let (fix, suggest) = counts.map_or((0, 0), |(_, fix, add, remove)| (fix, add + remove));
        let problems_button = Button::new(
            "map-problems",
            if fix > 0 {
                format!("Problems · {fix}")
            } else {
                "Problems".to_string()
            },
        )
        .label_size(LabelSize::Small)
        .toggle_state(self.problems)
        .color(if fix > 0 {
            Color::Warning
        } else {
            Color::Muted
        })
        .tooltip(Tooltip::text("Color what is wrong on the diagram"))
        .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
            this.problems = !this.problems;
            this.apply_view(cx);
        }));
        let suggestions_button = Button::new(
            "map-suggestions",
            if suggest > 0 {
                format!("Suggestions · {suggest}")
            } else {
                "Suggestions".to_string()
            },
        )
        .label_size(LabelSize::Small)
        .toggle_state(self.suggestions)
        .color(if suggest > 0 {
            Color::Accent
        } else {
            Color::Muted
        })
        .tooltip(Tooltip::text("Show what is worth adding or removing"))
        .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
            this.suggestions = !this.suggestions;
            this.apply_view(cx);
        }));
        let outside_button = Button::new(
            "map-outside",
            format!("Other projects · {}", self.outside_count),
        )
        .label_size(LabelSize::Small)
        .toggle_state(self.outside)
        .color(Color::Muted)
        .tooltip(Tooltip::text(
            "Show what runs here without a link to this project",
        ))
        .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
            this.toggle_outside(cx);
        }));
        let linked_buttons: Vec<_> = self
            .linked
            .iter()
            .enumerate()
            .map(|(index, folder)| {
                let name = folder
                    .file_name()
                    .map(|name| name.to_string_lossy().into_owned())
                    .unwrap_or_default();
                let folder = folder.clone();
                Button::new(("map-linked", index), format!("+ {name}"))
                    .label_size(LabelSize::Small)
                    .color(Color::Accent)
                    .tooltip(Tooltip::text("Linked project: click to remove the link"))
                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        this.set_links(vec![folder.clone()], false, cx);
                    }))
            })
            .collect();
        let agents = self.shown_agents();
        let project = agents.is_none();
        let body = match agents {
            Some(agents) => div().size_full().child(agents).into_any_element(),
            None => {
                let map = match &self.map {
                    Some(map) if map.nodes.is_empty() => self.render_empty(cx),
                    Some(map) => self.render_map(map, window, cx),
                    None => div().flex_1().into_any_element(),
                };
                h_flex()
                    .size_full()
                    .items_start()
                    .child(map)
                    .child(self.render_side(cx))
                    .into_any_element()
            }
        };
        let show_buttons = [("Project", false), ("Agents", true)].map(|(label, agents)| {
            Button::new(label, label)
                .label_size(LabelSize::Small)
                .toggle_state(self.showing_agents == agents)
                .on_click(
                    cx.listener(move |this, _: &ClickEvent, _, cx| this.choose_agents(agents, cx)),
                )
        });
        v_flex()
            .key_context("AtelierMap")
            .track_focus(&self.focus_handle)
            .on_action(cx.listener(Self::cancel))
            .on_action(cx.listener(Self::confirm))
            .on_action(cx.listener(|this, _: &menu::SelectNext, _, cx| this.select_agent(1, cx)))
            .on_action(
                cx.listener(|this, _: &menu::SelectPrevious, _, cx| this.select_agent(-1, cx)),
            )
            .elevation_3(cx)
            .w(viewport.width * 0.98)
            .h(viewport.height * 0.94)
            .overflow_hidden()
            .child(
                h_flex()
                    .flex_none()
                    .px_3()
                    .py_2()
                    .gap_2()
                    .justify_between()
                    .border_b_1()
                    .border_color(cx.theme().colors().border)
                    .child(
                        h_flex()
                            .gap_2()
                            .min_w_0()
                            .child(Headline::new("Map").size(HeadlineSize::Small))
                            .children(show_buttons)
                            .when_some(counts.filter(|_| project), |row, (fine, ..)| {
                                row.child(
                                    Label::new(format!("{fine} in place"))
                                        .size(LabelSize::Small)
                                        .color(Color::Muted),
                                )
                            })
                            .when(
                                project
                                    && self.undeployed
                                    && self.outside_count > 0
                                    && !self.outside,
                                |row| {
                                    row.child(
                                        Label::new("Nothing running here belongs to this project")
                                            .size(LabelSize::Small)
                                            .color(Color::Muted),
                                    )
                                },
                            )
                            .when(project, |row| row.children(linked_buttons))
                            .when_some(self.status.clone(), |row, (status, color)| {
                                row.child(
                                    div().max_w(px(280.)).child(
                                        Label::new(status)
                                            .size(LabelSize::XSmall)
                                            .color(color)
                                            .truncate(),
                                    ),
                                )
                            }),
                    )
                    .child(
                        h_flex()
                            .gap_1()
                            .when(project, |row| {
                                row.when(self.tool.is_some(), |row| {
                                    row.child(
                                        Button::new("map-whole-chain", "Whole chain")
                                            .label_size(LabelSize::Small)
                                            .tooltip(Tooltip::text(
                                                "Show every tool at full strength",
                                            ))
                                            .on_click(cx.listener(
                                                |this, _: &ClickEvent, _, cx| {
                                                    this.tool = None;
                                                    cx.notify();
                                                },
                                            )),
                                    )
                                })
                                .when(self.outside_count > 0, |row| row.child(outside_button))
                                .child(
                                    IconButton::new("map-link", IconName::Link)
                                        .icon_size(IconSize::Small)
                                        .tooltip(Tooltip::text("Link another project to this one"))
                                        .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                                            this.link_project(cx)
                                        })),
                                )
                                .child(
                                    Button::new(
                                        "map-fit",
                                        format!("{}%", (self.zoom * 100.).round()),
                                    )
                                    .label_size(LabelSize::Small)
                                    .tooltip(Tooltip::text(
                                        "Show the whole map. Ctrl and the wheel zoom.",
                                    ))
                                    .on_click(cx.listener(
                                        |this, _: &ClickEvent, _, cx| {
                                            this.fitting = true;
                                            this.fitted = None;
                                            cx.notify();
                                        },
                                    )),
                                )
                                .child(problems_button)
                                .child(suggestions_button)
                                .child(
                                    IconButton::new("map-refresh", IconName::RotateCw)
                                        .icon_size(IconSize::Small)
                                        .tooltip(Tooltip::text("Reload every tool"))
                                        .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                                            this.state.update(cx, |state, cx| state.refresh(cx));
                                        })),
                                )
                            })
                            .child(
                                IconButton::new("map-close", IconName::Close)
                                    .icon_size(IconSize::Small)
                                    .on_click(cx.listener(|_, _: &ClickEvent, _, cx| {
                                        cx.emit(DismissEvent)
                                    })),
                            ),
                    ),
            )
            .child(div().flex_1().min_h_0().child(body))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use fs::FakeFs;
    use gpui::TestAppContext;
    use project::Project;
    use settings::SettingsStore;

    #[gpui::test]
    async fn remembers_for_each_project_that_the_others_are_shown(cx: &mut TestAppContext) {
        cx.update(|cx| {
            let settings = SettingsStore::test(cx);
            cx.set_global(settings);
        });
        let project = Project::test(FakeFs::new(cx.executor()), [], cx).await;
        let state = cx.new(|cx| DevOpsState::new(project, cx));
        let open = |root: &str, cx: &mut TestAppContext| {
            let root = PathBuf::from(root);
            cx.new(|cx| {
                MapModal::new(
                    WeakEntity::new_invalid(),
                    state.clone(),
                    root,
                    None,
                    None,
                    cx,
                )
            })
        };
        let shown =
            |map: &Entity<MapModal>, cx: &TestAppContext| map.read_with(cx, |map, _| map.outside);

        let map = open("/map-test/shop", cx);
        assert!(!shown(&map, cx));
        map.update(cx, |map, cx| map.toggle_outside(cx));
        cx.run_until_parked();
        drop(map);

        let map = open("/map-test/shop", cx);
        assert!(shown(&map, cx));
        assert!(!shown(&open("/map-test/api", cx), cx));
        map.update(cx, |map, cx| map.toggle_outside(cx));
        cx.run_until_parked();
        assert!(!shown(&open("/map-test/shop", cx), cx));
    }
}
