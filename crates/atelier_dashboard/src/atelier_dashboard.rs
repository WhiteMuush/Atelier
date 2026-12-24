mod actions;
mod agent;
mod agent_context;
mod agent_map;
mod agent_map_view;
mod ansible;
mod ansible_project;
mod ansible_view;
mod ci;
mod cluster;
mod cluster_advice;
mod cluster_view;
mod commands;
mod container_files;
mod docker;
mod docker_actions;
mod form;
mod kube;
mod kube_actions;
mod kube_network;
mod launcher;
mod live;
mod log_view;
mod map;
mod map_links;
mod map_scope;
mod map_view;
mod motion;
mod nav_bar;
mod pan;
mod pipeline;
mod pipeline_view;
mod probes;
mod production;
mod security;
mod skills;
mod state;
mod terraform;
mod terraform_view;

use std::{
    collections::HashMap,
    path::{Path, PathBuf},
};

use editor::Editor;
use gpui::{
    Action, Anchor, AnyElement, App, AsyncWindowContext, ClickEvent, Context, Entity, EventEmitter,
    FocusHandle, Focusable, Pixels, Render, SharedString, Task, WeakEntity, Window, actions, px,
};
use probes::{CiRun, Probe, RunState, Snapshot};
use schemars::JsonSchema;
use security::Severity;
use serde::Deserialize;
use task::{HideStrategy, RevealStrategy, RevealTarget, Shell, SpawnInTerminal, TaskId};
use ui::{
    ContextMenu, Indicator, ListItem, ListItemSpacing, PopoverMenu, Tab, Tooltip, prelude::*,
};
use util::ResultExt as _;
use workspace::{
    OpenOptions, Workspace,
    dock::{DockPosition, Panel, PanelEvent},
};

pub use launcher::Launcher;
pub use nav_bar::NavBar;
pub use state::{DevOpsState, Tool};

actions!(
    atelier_dashboard,
    [
        /// Toggles focus on the Atelier DevOps panel.
        ToggleFocus,
        /// Reloads the state of every DevOps tool.
        Refresh,
        /// Opens or closes the round launcher of DevOps tools.
        ToggleLauncher,
        /// Gives the AI agent Atelier's DevOps skills, or takes them back.
        ToggleAgentSkills,
        /// Shows the animated diagram of the project's CI/CD pipeline.
        ShowPipeline,
        /// Shows the map of the project's whole DevOps chain, with what to fix, add or remove.
        ShowMap,
        /// Shows what the nodes and the applications of the cluster use, and what to improve.
        ShowCluster,
        /// Shows the pipeline diagram at its normal size again.
        ResetZoom,
        /// Runs atelier-update in a terminal: it installs the latest release of Atelier.
        UpdateAtelier,
    ]
);

/// Opens the DevOps panel on one tool, or closes it when that tool is already shown.
#[derive(PartialEq, Clone, Default, Debug, Deserialize, JsonSchema, Action)]
#[action(namespace = atelier_dashboard)]
#[serde(deny_unknown_fields)]
pub struct OpenTool {
    pub tool: Tool,
}

/// Shows the map centered on one tool, with the rest of the chain faded.
#[derive(PartialEq, Clone, Default, Debug, Deserialize, JsonSchema, Action)]
#[action(namespace = atelier_dashboard)]
#[serde(deny_unknown_fields)]
pub struct ShowToolMap {
    pub tool: Tool,
}

pub fn init(cx: &mut App) {
    agent::init(cx);
    cx.observe_new(|workspace: &mut Workspace, window, cx| {
        workspace.register_action(|_, _: &ToggleAgentSkills, window, cx| {
            let enabled = !agent::skills_enabled(cx).unwrap_or(false);
            agent::set_skills_enabled(enabled, cx);
            let message = if enabled {
                "The AI agent now gets Atelier's DevOps skills in new threads."
            } else {
                "The AI agent no longer gets Atelier's DevOps skills."
            };
            drop(window.prompt(gpui::PromptLevel::Info, message, None, &["OK"], cx));
        });
        workspace.register_action(|workspace, _: &ToggleFocus, window, cx| {
            workspace.toggle_panel_focus::<DashboardPanel>(window, cx);
        });
        workspace.register_action(open_tool);
        workspace.register_action(show_pipeline);
        workspace.register_action(update_atelier);
        workspace.register_action(
            |workspace, _: &zed_actions::agent::ShowSessions, window, cx| {
                show_map(workspace, None, Some(true), window, cx)
            },
        );
        workspace.register_action(|workspace, _: &ShowMap, window, cx| {
            show_map(workspace, None, None, window, cx)
        });
        workspace.register_action(show_cluster);
        workspace.register_action(|workspace, action: &ShowToolMap, window, cx| {
            show_map(workspace, Some(action.tool), Some(false), window, cx)
        });
        workspace.register_action(|workspace, _: &ToggleLauncher, _, cx| {
            if let Some(launcher) = workspace.status_bar().read(cx).item_of_type::<Launcher>() {
                launcher.update(cx, |launcher, cx| launcher.toggle(cx));
            }
        });

        let Some(window) = window else {
            return;
        };
        let project = workspace.project().clone();
        let state = cx.new(|cx| DevOpsState::new(project.clone(), cx));
        agent::register(&project, &state, cx);
        agent::ask_about_skills(window, cx);
        let launcher = cx.new(|cx| Launcher::new(state.clone(), cx));
        let nav_bar = cx.new(|cx| NavBar::new(workspace, state, cx));
        workspace.status_bar().update(cx, |status_bar, cx| {
            status_bar.add_left_item(nav_bar, window, cx);
            status_bar.add_right_item(launcher, window, cx);
        });
    })
    .detach();
}

/// The update command installed next to the editor: `<app>/bin/atelier-update`. An editor
/// started from `target/` has none.
fn update_command() -> Option<PathBuf> {
    let executable = std::env::current_exe().ok()?;
    let command = executable.parent()?.parent()?.join("bin/atelier-update");
    command.is_file().then_some(command)
}

fn update_atelier(
    workspace: &mut Workspace,
    _: &UpdateAtelier,
    window: &mut Window,
    cx: &mut Context<Workspace>,
) {
    // The terminal of a remote project would run the update on the remote machine.
    let is_local = workspace.project().read(cx).is_local();
    let Some(command) = update_command().filter(|_| is_local) else {
        let message = "To update Atelier, run atelier-update in a terminal of this computer.";
        drop(window.prompt(gpui::PromptLevel::Info, message, None, &["OK"], cx));
        return;
    };
    let command = probes::shell_quote(&command.to_string_lossy());
    let spawn = SpawnInTerminal {
        id: TaskId("atelier-update".into()),
        full_label: "Update Atelier".into(),
        label: "Update Atelier".into(),
        command: Some(command.clone()),
        command_label: command,
        use_new_terminal: true,
        reveal: RevealStrategy::Always,
        reveal_target: RevealTarget::Dock,
        hide: HideStrategy::Never,
        shell: Shell::System,
        show_summary: true,
        show_command: true,
        show_rerun: true,
        ..Default::default()
    };
    workspace.spawn_in_terminal(spawn, window, cx).detach();
}

fn show_pipeline(
    workspace: &mut Workspace,
    _: &ShowPipeline,
    window: &mut Window,
    cx: &mut Context<Workspace>,
) {
    let Some(root) = devops_state(workspace, cx).and_then(|state| state.read(cx).root(cx)) else {
        return;
    };
    let handle = cx.weak_entity();
    workspace.toggle_modal(window, cx, |_, cx| {
        pipeline_view::PipelineModal::new(handle, root, cx)
    });
}

fn show_cluster(
    workspace: &mut Workspace,
    _: &ShowCluster,
    window: &mut Window,
    cx: &mut Context<Workspace>,
) {
    let Some(state) = devops_state(workspace, cx) else {
        return;
    };
    let Some(root) = state.read(cx).root(cx) else {
        return;
    };
    let handle = cx.weak_entity();
    workspace.toggle_modal(window, cx, |_, cx| {
        cluster_view::ClusterModal::new(handle, state, root, cx)
    });
}

/// `agents`: the AI sessions rather than the project, or what was shown last time.
fn show_map(
    workspace: &mut Workspace,
    tool: Option<Tool>,
    agents: Option<bool>,
    window: &mut Window,
    cx: &mut Context<Workspace>,
) {
    let Some(state) = devops_state(workspace, cx) else {
        return;
    };
    let Some(root) = state.read(cx).root(cx) else {
        return;
    };
    let handle = cx.weak_entity();
    workspace.toggle_modal(window, cx, |_, cx| {
        map_view::MapModal::new(handle, state, root, tool, agents, cx)
    });
}

fn devops_state(workspace: &Workspace, cx: &App) -> Option<Entity<DevOpsState>> {
    let nav_bar = workspace.status_bar().read(cx).item_of_type::<NavBar>()?;
    Some(nav_bar.read(cx).state.clone())
}

fn open_tool(
    workspace: &mut Workspace,
    action: &OpenTool,
    window: &mut Window,
    cx: &mut Context<Workspace>,
) {
    let Some(state) = devops_state(workspace, cx) else {
        return;
    };
    let shown = is_panel_visible::<DashboardPanel>(workspace, cx)
        && state.read(cx).visible_tool() == Some(action.tool);
    if shown {
        workspace.close_panel::<DashboardPanel>(window, cx);
        return;
    }
    state.update(cx, |state, cx| {
        state.active_tool = action.tool;
        cx.notify();
    });
    workspace.open_panel::<DashboardPanel>(window, cx);
}

fn is_panel_visible<T: Panel>(workspace: &Workspace, cx: &App) -> bool {
    let Some(panel) = workspace.panel::<T>(cx) else {
        return false;
    };
    [
        workspace.left_dock(),
        workspace.bottom_dock(),
        workspace.right_dock(),
    ]
    .into_iter()
    .any(|dock| {
        let dock = dock.read(cx);
        dock.is_open()
            && dock
                .visible_panel()
                .is_some_and(|visible| visible.panel_id() == panel.entity_id())
    })
}

pub struct DashboardPanel {
    workspace: WeakEntity<Workspace>,
    state: Entity<DevOpsState>,
    /// The project `terraform`, `ansible` and `action_error` are about.
    root: Option<PathBuf>,
    focus_handle: FocusHandle,
    position: DockPosition,
    pending_action: Option<SharedString>,
    action_error: Option<SharedString>,
    action_task: Task<()>,
    port_forwards: Vec<kube_actions::RunningForward>,
    next_forward_id: usize,
    images_open: bool,
    /// The panel is on screen.
    active: bool,
    terraform: terraform_view::TerraformView,
    ansible: ansible_view::AnsibleView,
    parked_views: HashMap<PathBuf, (terraform_view::TerraformView, ansible_view::AnsibleView)>,
}

impl DashboardPanel {
    pub async fn load(
        workspace: WeakEntity<Workspace>,
        mut cx: AsyncWindowContext,
    ) -> anyhow::Result<Entity<Self>> {
        workspace.update_in(&mut cx, |workspace, _, cx| {
            let state = devops_state(workspace, cx)
                .ok_or_else(|| anyhow::anyhow!("the Atelier navigation bar is missing"))?;
            let workspace = cx.weak_entity();
            anyhow::Ok(cx.new(|cx| {
                cx.observe(&state, |this: &mut Self, state, cx| {
                    this.follow_project(state.read(cx).shown_root().map(Path::to_path_buf));
                    this.read_cluster(cx);
                    cx.notify();
                })
                .detach();
                let root = state.read(cx).shown_root().map(Path::to_path_buf);
                Self {
                    workspace,
                    root,
                    state,
                    focus_handle: cx.focus_handle(),
                    position: DockPosition::Right,
                    pending_action: None,
                    action_error: None,
                    action_task: Task::ready(()),
                    port_forwards: Vec::new(),
                    next_forward_id: 0,
                    images_open: false,
                    active: false,
                    terraform: Default::default(),
                    ansible: Default::default(),
                    parked_views: HashMap::new(),
                }
            }))
        })?
    }

    /// Shows another project. The views of the previous one are kept, not dropped: dropping
    /// them would kill the plan or the playbook that runs in them.
    fn follow_project(&mut self, root: Option<PathBuf>) {
        if self.root == root {
            return;
        }
        let (terraform, ansible) = root
            .as_ref()
            .and_then(|root| self.parked_views.remove(root))
            .unwrap_or_default();
        let previous = (
            std::mem::replace(&mut self.terraform, terraform),
            std::mem::replace(&mut self.ansible, ansible),
        );
        if let Some(previous_root) = std::mem::replace(&mut self.root, root) {
            self.parked_views.insert(previous_root, previous);
        }
        self.action_error = None;
    }

    /// The views of `root`, on display or not, for the commands that finish after a switch.
    fn views_of(
        &mut self,
        root: &Path,
    ) -> (
        &mut terraform_view::TerraformView,
        &mut ansible_view::AnsibleView,
    ) {
        if self.root.as_deref() == Some(root) {
            return (&mut self.terraform, &mut self.ansible);
        }
        let (terraform, ansible) = self.parked_views.entry(root.to_path_buf()).or_default();
        (terraform, ansible)
    }

    /// Only for the Kubernetes tab on screen: every state change comes here.
    fn read_cluster(&self, cx: &mut Context<Self>) {
        if self.active && self.state.read(cx).visible_tool() == Some(Tool::Kubernetes) {
            self.state.update(cx, |state, cx| {
                state.read_cluster(cluster_view::READ_EVERY, cx)
            });
        }
    }

    fn refresh(&mut self, cx: &mut Context<Self>) {
        self.state.update(cx, |state, cx| state.refresh(cx));
    }

    fn run_command(
        &mut self,
        label: impl Into<SharedString>,
        program: &'static str,
        args: Vec<String>,
        cx: &mut Context<Self>,
    ) {
        let Some(root) = self.state.read(cx).root(cx) else {
            return;
        };
        let executor = cx.background_executor().clone();
        self.pending_action = Some(label.into());
        self.action_error = None;
        cx.notify();
        self.action_task = cx.spawn(async move |this, cx| {
            let result = cx
                .background_spawn(
                    async move { probes::run(&executor, &root, program, &args).await },
                )
                .await;
            this.update(cx, |this, cx| {
                this.pending_action = None;
                if let Err(error) = result {
                    this.action_error = Some(format!("{program}: {error:#}").into());
                }
                this.refresh(cx);
            })
            .log_err();
        });
    }

    fn run_in_terminal(&mut self, command: String, window: &mut Window, cx: &mut Context<Self>) {
        let spawn = terminal_task(command, self.state.read(cx).root(cx));
        match self.workspace.update(cx, |workspace, cx| {
            workspace.spawn_in_terminal(spawn, window, cx)
        }) {
            Ok(task) => task.detach(),
            Err(error) => {
                self.action_error = Some(format!("{error:#}").into());
                cx.notify();
            }
        }
    }

    fn button(
        &self,
        id: impl Into<SharedString>,
        icon: IconName,
        tooltip: &'static str,
        handler: impl Fn(&mut Self, &mut Window, &mut Context<Self>) + 'static,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        IconButton::new(ElementId::Name(id.into()), icon)
            .icon_size(IconSize::Small)
            .icon_color(Color::Muted)
            .disabled(self.pending_action.is_some())
            .tooltip(Tooltip::text(tooltip))
            .on_click(
                cx.listener(move |this, _: &ClickEvent, window, cx| handler(this, window, cx)),
            )
            .into_any_element()
    }

    fn terminal_button(
        &self,
        id: impl Into<SharedString>,
        icon: IconName,
        tooltip: &'static str,
        command: String,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        self.button(
            id,
            icon,
            tooltip,
            move |this, window, cx| this.run_in_terminal(command.clone(), window, cx),
            cx,
        )
    }

    fn command_button(
        &self,
        id: impl Into<SharedString>,
        icon: IconName,
        tooltip: &'static str,
        program: &'static str,
        args: Vec<String>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let label = SharedString::from(format!("{program} {}", args.join(" ")));
        self.button(
            id,
            icon,
            tooltip,
            move |this, _, cx| this.run_command(label.clone(), program, args.clone(), cx),
            cx,
        )
    }

    fn render_header(
        &self,
        tool: Option<Tool>,
        actions: Vec<AnyElement>,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let refreshing = self.state.read(cx).refreshing;
        let title = tool.map_or("DevOps", Tool::label);
        let project_name = self.state.read(cx).project_name(cx);
        let context = matches!(tool, Some(Tool::Kubernetes | Tool::Helm))
            .then(|| self.kube_context(cx))
            .flatten();

        h_flex()
            .h(Tab::container_height(cx))
            .flex_none()
            .px_2()
            .gap_2()
            .justify_between()
            .border_b_1()
            .border_color(cx.theme().colors().border)
            .child(
                h_flex()
                    .min_w_0()
                    .gap_2()
                    .when_some(tool, |this, tool| {
                        this.child(
                            tool.icon(self.state.read(cx).ci_provider())
                                .size(IconSize::Small)
                                .color(Color::Muted),
                        )
                    })
                    .child(Label::new(title).size(LabelSize::Small))
                    .when_some(project_name, |this, name| {
                        this.child(
                            Button::new("atelier-project", name)
                                .label_size(LabelSize::Small)
                                .color(Color::Muted)
                                .truncate(true)
                                .tooltip(Tooltip::text("Switch repository"))
                                .on_click(|_, window, cx| {
                                    window.dispatch_action(
                                        zed_actions::git::SelectRepo.boxed_clone(),
                                        cx,
                                    )
                                }),
                        )
                    })
                    .when_some(context, |this, context| {
                        let production = production::is_production(&context);
                        this.child(
                            Label::new(if production {
                                format!("{context} · production")
                            } else {
                                context.to_string()
                            })
                            .size(LabelSize::Small)
                            .color(if production {
                                Color::Error
                            } else {
                                Color::Muted
                            })
                            .truncate(),
                        )
                    })
                    .when_some(self.pending_action.clone(), |this, action| {
                        this.child(
                            LoadingLabel::new(action)
                                .size(LabelSize::Small)
                                .color(Color::Muted)
                                .truncate(),
                        )
                    }),
            )
            .child(
                h_flex()
                    .child(
                        Button::new("atelier-show-map", "Map")
                            .label_size(LabelSize::Small)
                            .start_icon(Icon::new(IconName::Blocks).size(IconSize::XSmall))
                            .tooltip(Tooltip::text(match tool {
                                Some(tool) => format!("Open the map on {}", tool.label()),
                                None => "Open the map of the project".to_string(),
                            }))
                            .on_click(move |_, window, cx| {
                                let action = match tool {
                                    Some(tool) => ShowToolMap { tool }.boxed_clone(),
                                    None => ShowMap.boxed_clone(),
                                };
                                window.dispatch_action(action, cx)
                            }),
                    )
                    .children(actions)
                    .child(
                        IconButton::new("atelier-dashboard-refresh", IconName::RotateCw)
                            .icon_size(IconSize::Small)
                            .icon_color(Color::Muted)
                            .disabled(refreshing)
                            .tooltip(Tooltip::text("Refresh"))
                            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.refresh(cx))),
                    ),
            )
    }

    /// Header actions and rows of one tool.
    fn render_tool(
        &self,
        tool: Tool,
        snapshot: &Snapshot,
        cx: &mut Context<Self>,
    ) -> (Vec<AnyElement>, Vec<AnyElement>) {
        match tool {
            Tool::Ci => (
                vec![
                    Button::new("ci-show-pipeline", "Pipeline")
                        .label_size(LabelSize::Small)
                        .start_icon(Icon::new(IconName::PlayFilled).size(IconSize::XSmall))
                        .tooltip(Tooltip::text(
                            "Draw the jobs, their order and what the audit finds missing",
                        ))
                        .on_click(|_, window, cx| {
                            window.dispatch_action(ShowPipeline.boxed_clone(), cx)
                        })
                        .into_any_element(),
                ],
                self.render_ci(&snapshot.ci, cx),
            ),
            Tool::Docker => self.render_docker(&snapshot.docker, cx),
            Tool::Kubernetes => self.render_kubernetes(&snapshot.kubernetes, cx),
            Tool::Helm => self.render_helm(&snapshot.helm, cx),
            Tool::Terraform => self.render_terraform(&snapshot.terraform, cx),
            Tool::Ansible => self.render_ansible(&snapshot.ansible, cx),
            Tool::Security => self.render_security(cx),
        }
    }

    fn render_ci(&self, probe: &Probe<Vec<CiRun>>, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let runs = match probe {
            None => return Vec::new(),
            Some(Err(error)) => return vec![message(error.clone())],
            Some(Ok(runs)) => runs,
        };
        if runs.is_empty() {
            return vec![message(
                "No GitHub run to list. Pipeline above draws the configured jobs.".into(),
            )];
        }

        runs.iter()
            .map(|run| {
                let state = run.state();
                let color = match state {
                    RunState::Success => Color::Success,
                    RunState::Failure => Color::Error,
                    RunState::Running => Color::Warning,
                    RunState::Neutral => Color::Muted,
                };
                let id = run.database_id.to_string();
                let mut actions = Vec::new();
                match state {
                    RunState::Running => actions.push(self.terminal_button(
                        format!("ci-watch-{id}"),
                        IconName::Eye,
                        "Watch in terminal",
                        format!("gh run watch {id}"),
                        cx,
                    )),
                    RunState::Failure => {
                        let (run_id, url, name) =
                            (id.clone(), run.url.clone(), run.workflow_name.clone());
                        actions.push(self.button(
                            format!("ci-log-{id}"),
                            IconName::Terminal,
                            "Open the failed log here",
                            move |this, window, cx| {
                                this.open_run_log(
                                    run_id.clone(),
                                    url.clone(),
                                    name.clone(),
                                    window,
                                    cx,
                                )
                            },
                            cx,
                        ));
                        actions.push(self.command_button(
                            format!("ci-rerun-{id}"),
                            IconName::Rerun,
                            "Re-run failed jobs",
                            "gh",
                            vec!["run".into(), "rerun".into(), id.clone(), "--failed".into()],
                            cx,
                        ));
                    }
                    RunState::Success | RunState::Neutral => {}
                }
                let url = run.url.clone();
                row(
                    format!("ci-{id}"),
                    Some(color),
                    run.display_title.clone(),
                    format!("{} · {}", run.workflow_name, run.head_branch),
                )
                .on_click(move |_, _, cx| cx.open_url(&url))
                .when(!actions.is_empty(), |row| {
                    row.end_slot_on_hover(h_flex().children(actions))
                })
                .into_any_element()
            })
            .collect()
    }

    fn open_run_log(
        &mut self,
        run_id: String,
        url: String,
        workflow: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(root) = self.state.read(cx).root(cx) else {
            return;
        };
        let job = live::LiveJob {
            id: String::new(),
            run_id: run_id.clone(),
            name: workflow,
            status: live::LiveStatus::Failed,
            url: url.clone(),
        };
        let run = live::LiveRun {
            id: format!("#{run_id}"),
            status: live::LiveStatus::Failed,
            url,
            sha: String::new(),
            jobs: vec![job.clone()],
        };
        log_view::open(
            self.workspace.clone(),
            root,
            pipeline::Provider::GitHub,
            run,
            job,
            window,
            cx,
        );
    }

    fn render_kubernetes(
        &self,
        probe: &Probe<probes::Kubernetes>,
        cx: &mut Context<Self>,
    ) -> (Vec<AnyElement>, Vec<AnyElement>) {
        let kubernetes = match probe {
            None => return (Vec::new(), Vec::new()),
            Some(Err(error)) => return (Vec::new(), vec![message(error.clone())]),
            Some(Ok(kubernetes)) => kubernetes,
        };
        let namespaces = state::namespaces(kubernetes);
        let filter = state::effective_namespace(
            kubernetes,
            self.state.read(cx).kubernetes_namespace.as_ref(),
        );

        let mut header_actions = Vec::new();
        if namespaces.len() > 1 {
            header_actions.push(
                self.render_namespace_menu(namespaces.clone(), filter.clone())
                    .into_any_element(),
            );
        }
        let manifest = self.open_manifest(cx);
        let missing = match (&manifest, &kubernetes.workloads) {
            (Some(Ok(resources)), Ok(workloads)) => resources.iter().any(|resource| {
                kube::live_state(resource, workloads, &kubernetes.namespace)
                    == kube::LiveState::Missing
            }),
            _ => false,
        };
        if let Some(apply) = self.render_apply_button(&kubernetes.context, missing, cx) {
            header_actions.push(apply);
        }
        if kubernetes.contexts.len() > 1 {
            header_actions.push(self.render_context_menu(kubernetes, cx).into_any_element());
        }

        let scope = match (&filter, namespaces.as_slice()) {
            (Some(namespace), _) | (None, [namespace]) => namespace.to_string(),
            (None, namespaces) => format!("{} namespaces", namespaces.len()),
        };
        let mut rows = vec![
            row(
                "kubernetes-context",
                None,
                kubernetes.context.clone(),
                scope,
            )
            .into_any_element(),
        ];
        let report = self
            .state
            .read(cx)
            .cluster
            .clone()
            .filter(|report| report.cluster.context == kubernetes.context.as_ref() as &str);
        rows.push(self.render_cluster_summary(report.as_deref(), cx));
        rows.extend(self.render_port_forwards(cx));
        if let (Some(manifest), Ok(workloads)) = (&manifest, &kubernetes.workloads) {
            rows.extend(self.render_manifest_state(manifest, workloads, &kubernetes.namespace));
        }
        let workloads = match &kubernetes.workloads {
            Err(error) => {
                rows.push(message(error.clone()));
                return (header_actions, rows);
            }
            Ok(workloads) => workloads,
        };
        if workloads.is_empty() {
            rows.push(message(
                "No Deployment or StatefulSet in reachable namespaces".into(),
            ));
            return (header_actions, rows);
        }

        let mut current_namespace: Option<&SharedString> = None;
        for workload in workloads.iter().filter(|workload| {
            filter
                .as_ref()
                .is_none_or(|namespace| &workload.namespace == namespace)
        }) {
            if current_namespace != Some(&workload.namespace) {
                current_namespace = Some(&workload.namespace);
                rows.push(group_heading(workload.namespace.clone()));
            }
            rows.push(self.render_workload(&kubernetes.context, workload, report.as_deref(), cx));
        }
        (header_actions, rows)
    }

    /// Opens the Cluster window, and says in one line whether it is worth it.
    fn render_cluster_summary(
        &self,
        report: Option<&state::ClusterReport>,
        cx: &App,
    ) -> AnyElement {
        let state = self.state.read(cx);
        let (color, detail) = match report {
            Some(report) => {
                let broken = report
                    .advice
                    .iter()
                    .filter(|advice| advice.level == cluster_advice::Level::Error)
                    .count();
                let color = if broken > 0 {
                    Color::Error
                } else if report.advice.is_empty() {
                    Color::Success
                } else {
                    Color::Accent
                };
                let mut parts = Vec::new();
                if broken > 0 {
                    parts.push(format!("{broken} broken"));
                }
                parts.push(format!("{} suggestions", report.advice.len()));
                if let Some(memory) = report.cluster.used().and_then(|used| {
                    cluster_advice::percent(used.memory, report.cluster.allocatable().memory)
                }) {
                    parts.push(format!("memory {memory}%"));
                }
                (Some(color), parts.join(" · "))
            }
            None if state.reading_cluster => (None, "Reading the cluster…".to_string()),
            None => match &state.cluster_error {
                Some(error) => (Some(Color::Error), error.to_string()),
                None => (None, "CPU, memory and suggestions".to_string()),
            },
        };
        row("kubernetes-resources", color, "Resources", detail)
            .tooltip(Tooltip::text(
                "Open what the nodes and the applications use, and what to improve",
            ))
            .end_slot(
                Icon::new(IconName::ArrowUpRight)
                    .size(IconSize::Small)
                    .color(Color::Muted),
            )
            .on_click(|_, window, cx| window.dispatch_action(ShowCluster.boxed_clone(), cx))
            .into_any_element()
    }

    fn render_workload(
        &self,
        context: &SharedString,
        workload: &probes::Workload,
        report: Option<&state::ClusterReport>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let id = format!(
            "{}-{}-{}",
            workload.namespace,
            workload.kind.resource(),
            workload.name
        );
        let app = report.and_then(|report| {
            report.cluster.app(
                workload.kind.resource(),
                &workload.namespace,
                &workload.name,
            )
        });
        let broken = app.zip(report).is_some_and(|(app, report)| {
            report.advice.iter().any(|advice| {
                advice.level == cluster_advice::Level::Error && advice.subject.is(app)
            })
        });
        let used = app
            .and_then(cluster::App::used)
            .map(|used| {
                format!(
                    " · {} · {}",
                    cluster::cpu_text(used.cpu),
                    cluster::memory_text(used.memory)
                )
            })
            .unwrap_or_default();
        let color = if workload.desired == 0 {
            Color::Muted
        } else if broken {
            Color::Error
        } else if workload.is_ready() {
            Color::Success
        } else {
            Color::Warning
        };
        let kind = match workload.kind {
            probes::WorkloadKind::Deployment => "",
            probes::WorkloadKind::StatefulSet => "StatefulSet, ",
        };
        row(
            format!("workload-{id}"),
            Some(color),
            workload.name.clone(),
            format!("{kind}{}/{} ready{used}", workload.ready, workload.desired),
        )
        .end_slot(self.render_workload_menu(context, workload, &id, cx))
        .into_any_element()
    }

    fn render_namespace_menu(
        &self,
        namespaces: Vec<SharedString>,
        filter: Option<SharedString>,
    ) -> impl IntoElement {
        let state = self.state.downgrade();
        PopoverMenu::new("kubernetes-namespace-menu")
            .trigger_with_tooltip(
                IconButton::new("kubernetes-namespace-trigger", IconName::Filter)
                    .icon_size(IconSize::Small)
                    .icon_color(if filter.is_some() {
                        Color::Accent
                    } else {
                        Color::Muted
                    }),
                Tooltip::text("Filter namespace"),
            )
            .anchor(Anchor::TopRight)
            .menu(move |window, cx| {
                let state = state.clone();
                let namespaces = namespaces.clone();
                let filter = filter.clone();
                Some(ContextMenu::build(window, cx, move |menu, _, _| {
                    let entries = std::iter::once(None).chain(namespaces.into_iter().map(Some));
                    entries.fold(menu, |menu, namespace: Option<SharedString>| {
                        let state = state.clone();
                        let toggled = namespace == filter;
                        let label = namespace.clone().unwrap_or_else(|| "All namespaces".into());
                        menu.toggleable_entry(
                            label,
                            toggled,
                            IconPosition::Start,
                            None,
                            move |_, cx| {
                                state
                                    .update(cx, |state, cx| {
                                        state.kubernetes_namespace = namespace.clone();
                                        cx.notify();
                                    })
                                    .log_err();
                            },
                        )
                    })
                }))
            })
    }

    fn render_context_menu(
        &self,
        kubernetes: &probes::Kubernetes,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let panel = cx.weak_entity();
        let contexts = kubernetes.contexts.clone();
        let current = kubernetes.context.clone();
        PopoverMenu::new("kubernetes-context-menu")
            .trigger_with_tooltip(
                IconButton::new("kubernetes-context-trigger", IconName::ChevronUpDown)
                    .icon_size(IconSize::Small)
                    .icon_color(Color::Muted)
                    .disabled(self.pending_action.is_some()),
                Tooltip::text("Switch context"),
            )
            .anchor(Anchor::TopRight)
            .menu(move |window, cx| {
                let panel = panel.clone();
                let contexts = contexts.clone();
                let current = current.clone();
                Some(ContextMenu::build(window, cx, move |mut menu, _, _| {
                    for context in contexts {
                        let panel = panel.clone();
                        let toggled = context == current;
                        let name = context.to_string();
                        menu = menu.toggleable_entry(
                            context,
                            toggled,
                            IconPosition::Start,
                            None,
                            move |_, cx| {
                                panel
                                    .update(cx, |panel, cx| {
                                        panel.state.update(cx, |state, _| {
                                            state.kubernetes_namespace = None;
                                        });
                                        panel.run_command(
                                            format!("use-context {name}"),
                                            "kubectl",
                                            vec![
                                                "config".into(),
                                                "use-context".into(),
                                                name.clone(),
                                            ],
                                            cx,
                                        )
                                    })
                                    .log_err();
                            },
                        );
                    }
                    menu
                }))
            })
    }

    fn render_helm(
        &self,
        probe: &Probe<probes::Helm>,
        cx: &mut Context<Self>,
    ) -> (Vec<AnyElement>, Vec<AnyElement>) {
        let helm = match probe {
            None => return (Vec::new(), Vec::new()),
            Some(Err(error)) => return (Vec::new(), vec![message(error.clone())]),
            Some(Ok(helm)) => helm,
        };

        let header_actions = vec![self.render_chart_menu(helm.charts.clone(), cx)];

        let rows = match &helm.releases {
            Err(error) => vec![message(error.clone())],
            Ok(releases) if releases.is_empty() => {
                vec![message("No releases found in the cluster".into())]
            }
            Ok(releases) => releases
                .iter()
                .map(|release| {
                    let name = release.name.clone();
                    let color = match release.status.as_str() {
                        "deployed" => Color::Success,
                        "failed" => Color::Error,
                        _ => Color::Warning,
                    };
                    let menu = self.render_release_menu(release, cx);
                    row(
                        format!("helm-{}-{name}", release.namespace),
                        Some(color),
                        name,
                        format!(
                            "{} · {} · rev {}",
                            release.namespace, release.chart, release.revision
                        ),
                    )
                    .end_slot(menu)
                    .into_any_element()
                })
                .collect(),
        };
        (header_actions, rows)
    }

    fn render_security(&self, cx: &mut Context<Self>) -> (Vec<AnyElement>, Vec<AnyElement>) {
        let (scanning, scan) = {
            let state = self.state.read(cx);
            (state.scanning, state.security.clone())
        };
        let header_actions = vec![
            IconButton::new("atelier-security-scan", IconName::PlayFilled)
                .icon_size(IconSize::Small)
                .icon_color(Color::Muted)
                .disabled(scanning)
                .tooltip(Tooltip::text("Scan with trivy"))
                .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                    this.state.update(cx, |state, cx| state.scan(cx));
                }))
                .into_any_element(),
        ];
        let rows = match (scanning, scan) {
            (true, _) => vec![message(
                "Scanning dependencies, secrets and configuration…".into(),
            )],
            (false, None) => vec![message(
                "Not scanned yet. Your code stays here: trivy only downloads its vulnerability database."
                    .into(),
            )],
            (false, Some(Err(error))) => vec![message(error)],
            (false, Some(Ok(findings))) if findings.is_empty() => {
                vec![message("No vulnerability, secret or misconfiguration".into())]
            }
            (false, Some(Ok(findings))) => findings
                .into_iter()
                .enumerate()
                .map(|(index, finding)| {
                    let color = match finding.severity {
                        Severity::Critical | Severity::High => Color::Error,
                        Severity::Medium => Color::Warning,
                        Severity::Low | Severity::Unknown => Color::Muted,
                    };
                    let location = match finding.line {
                        Some(line) => format!("{}:{line}", finding.target),
                        None => finding.target.to_string(),
                    };
                    let target = finding.target.clone();
                    let line = finding.line;
                    let sent = finding.clone();
                    let send = IconButton::new(
                        SharedString::from(format!("atelier-security-agent-{index}")),
                        IconName::Sparkle,
                    )
                    .icon_size(IconSize::Small)
                    .icon_color(Color::Muted)
                    .tooltip(Tooltip::text("Send to the agent"))
                    .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                        this.send_finding(&sent, window, cx);
                    }));
                    row(
                        format!("atelier-security-{index}"),
                        Some(color),
                        finding.title,
                        format!("{location} · {}", finding.id),
                    )
                    .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                        this.open_finding(target.clone(), line, window, cx);
                    }))
                    .end_slot(send)
                    .into_any_element()
                })
                .collect(),
        };
        (header_actions, rows)
    }

    fn open_finding(
        &mut self,
        target: SharedString,
        line: Option<u32>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(root) = self.state.read(cx).root(cx) else {
            return;
        };
        open_in_editor(
            &self.workspace,
            root.join(target.as_ref()),
            line,
            window,
            cx,
        );
    }
}

/// `command` in a new terminal, in the folder of the project and with its kubeconfig.
fn terminal_task(command: String, root: Option<PathBuf>) -> SpawnInTerminal {
    SpawnInTerminal {
        id: TaskId(format!("atelier-dashboard: {command}")),
        full_label: command.clone(),
        label: command.clone(),
        command: Some(command.clone()),
        command_label: command,
        env: root
            .as_deref()
            .and_then(probes::kubeconfig_env)
            .into_iter()
            .collect(),
        cwd: root,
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
    }
}

/// Opens a file of the project, at a line when it is known.
fn open_in_editor<T: 'static>(
    workspace: &WeakEntity<Workspace>,
    path: PathBuf,
    line: Option<u32>,
    window: &mut Window,
    cx: &mut Context<T>,
) {
    let Ok(open) = workspace.update(cx, |workspace, cx| {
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

fn row(
    id: impl Into<SharedString>,
    state: Option<Color>,
    label: impl Into<SharedString>,
    detail: impl Into<SharedString>,
) -> ListItem {
    ListItem::new(ElementId::Name(id.into()))
        .spacing(ListItemSpacing::Dense)
        // Rows without a state keep an empty slot so every label stays aligned.
        .start_slot(
            div()
                .w(px(8.))
                .flex_none()
                .children(state.map(|color| Indicator::dot().color(color))),
        )
        .child(
            h_flex()
                .min_w_0()
                .gap_2()
                .child(Label::new(label).truncate())
                .child(
                    Label::new(detail)
                        .size(LabelSize::Small)
                        .color(Color::Muted)
                        .truncate(),
                ),
        )
}

/// The title of a section of a panel: a line above it and capitals, so the eye finds it.
fn namespace_heading(title: SharedString) -> AnyElement {
    v_flex()
        .pt_3()
        .child(ui::Divider::horizontal())
        .child(
            h_flex().px_2().pt_2().pb_1().child(
                Label::new(title.to_uppercase())
                    .size(LabelSize::XSmall)
                    .weight(gpui::FontWeight::SEMIBOLD)
                    .color(Color::Default)
                    .truncate(),
            ),
        )
        .into_any_element()
}

/// A group inside a section (a namespace, an inventory group, a module), set in from it.
fn group_heading(title: SharedString) -> AnyElement {
    h_flex()
        .pl_3()
        .pr_2()
        .pt_1p5()
        .gap_1()
        .child(
            Icon::new(IconName::ChevronDown)
                .size(IconSize::XSmall)
                .color(Color::Muted),
        )
        .child(
            Label::new(title)
                .size(LabelSize::Small)
                .color(Color::Muted)
                .truncate(),
        )
        .into_any_element()
}

fn message(text: SharedString) -> AnyElement {
    h_flex()
        .px_2()
        .py_0p5()
        .child(
            Label::new(text)
                .size(LabelSize::Small)
                .color(Color::Muted)
                .truncate(),
        )
        .into_any_element()
}

impl Render for DashboardPanel {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let (snapshot, tool, has_root) = {
            let state = self.state.read(cx);
            (
                state.snapshot.clone(),
                state.visible_tool(),
                state.root(cx).is_some(),
            )
        };
        let (actions, body) = match (snapshot, tool) {
            (None, _) if !has_root => (
                Vec::new(),
                vec![message(
                    "Open a local folder to see its DevOps tools".into(),
                )],
            ),
            (None, _) => (Vec::new(), vec![message("Loading…".into())]),
            (Some(_), None) => (
                Vec::new(),
                vec![message("No DevOps tool found for this project".into())],
            ),
            (Some(snapshot), Some(tool)) => self.render_tool(tool, &snapshot, cx),
        };

        v_flex()
            .id("atelier-dashboard")
            .key_context("AtelierDashboard")
            .track_focus(&self.focus_handle)
            .on_action(cx.listener(|this, _: &Refresh, _, cx| this.refresh(cx)))
            .size_full()
            .bg(cx.theme().colors().panel_background)
            .child(self.render_header(tool, actions, cx))
            .when_some(self.action_error.clone(), |this, error| {
                this.child(
                    h_flex()
                        .px_2()
                        .py_1()
                        .gap_2()
                        .justify_between()
                        .border_b_1()
                        .border_color(cx.theme().colors().border)
                        .child(
                            Label::new(error)
                                .size(LabelSize::Small)
                                .color(Color::Error)
                                .truncate(),
                        )
                        .child(
                            IconButton::new("atelier-dashboard-dismiss", IconName::Close)
                                .icon_size(IconSize::Small)
                                .icon_color(Color::Muted)
                                .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                                    this.action_error = None;
                                    cx.notify();
                                })),
                        ),
                )
            })
            .child(
                v_flex()
                    .id("atelier-dashboard-rows")
                    .flex_1()
                    .min_h_0()
                    .py_1()
                    .overflow_y_scroll()
                    .children(body),
            )
    }
}

impl EventEmitter<PanelEvent> for DashboardPanel {}

impl Focusable for DashboardPanel {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Panel for DashboardPanel {
    fn persistent_name() -> &'static str {
        "AtelierDashboard"
    }

    fn panel_key() -> &'static str {
        "AtelierDashboard"
    }

    fn position(&self, _: &Window, _: &App) -> DockPosition {
        self.position
    }

    fn position_is_valid(&self, _: DockPosition) -> bool {
        true
    }

    fn set_position(&mut self, position: DockPosition, _: &mut Window, cx: &mut Context<Self>) {
        self.position = position;
        cx.notify();
    }

    fn default_size(&self, _: &Window, _: &App) -> Pixels {
        px(320.)
    }

    fn icon(&self, _: &Window, _: &App) -> Option<IconName> {
        Some(IconName::Server)
    }

    fn icon_tooltip(&self, _: &Window, _: &App) -> Option<&'static str> {
        Some("DevOps")
    }

    fn toggle_action(&self) -> Box<dyn Action> {
        Box::new(ToggleFocus)
    }

    fn activation_priority(&self) -> u32 {
        4
    }

    fn set_active(&mut self, active: bool, _: &mut Window, cx: &mut Context<Self>) {
        self.active = active;
        self.read_cluster(cx);
    }
}
