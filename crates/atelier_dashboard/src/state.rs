use std::{path::PathBuf, sync::Arc, time::Duration};

use gpui::{App, AppContext as _, Context, SharedString, Task, WeakEntity};
use schemars::JsonSchema;
use serde::Deserialize;
use ui::{Color, IconName};
use util::ResultExt as _;
use workspace::Workspace;

use crate::probes::{self, RunState, Snapshot};

const POLL_INTERVAL: Duration = Duration::from_secs(15);

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Tool {
    #[default]
    Ci,
    Docker,
    Kubernetes,
    Helm,
    Terraform,
}

impl Tool {
    pub const ALL: [Tool; 5] = [
        Tool::Ci,
        Tool::Docker,
        Tool::Kubernetes,
        Tool::Helm,
        Tool::Terraform,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Tool::Ci => "CI",
            Tool::Docker => "Docker",
            Tool::Kubernetes => "Kubernetes",
            Tool::Helm => "Helm",
            Tool::Terraform => "Terraform",
        }
    }

    pub fn icon(self) -> IconName {
        match self {
            Tool::Ci => IconName::Rerun,
            Tool::Docker => IconName::Box,
            Tool::Kubernetes => IconName::Server,
            Tool::Helm => IconName::Blocks,
            Tool::Terraform => IconName::FileCode,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Health {
    Success,
    Warning,
    Error,
}

impl Health {
    pub fn color(self) -> Color {
        match self {
            Health::Success => Color::Success,
            Health::Warning => Color::Warning,
            Health::Error => Color::Error,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct ToolSummary {
    pub health: Health,
    pub count: Option<SharedString>,
}

impl ToolSummary {
    fn new(health: Health) -> Self {
        Self {
            health,
            count: None,
        }
    }
}

/// `None` means the tool is irrelevant for the project and gets no entry.
pub fn summary(snapshot: &Snapshot, tool: Tool) -> Option<ToolSummary> {
    let error = ToolSummary::new(Health::Error);
    match tool {
        Tool::Ci => match snapshot.ci.as_ref()? {
            Err(_) => Some(error),
            Ok(runs) => Some(ToolSummary::new(
                match runs.first().map(|run| run.state()) {
                    Some(RunState::Failure) => Health::Error,
                    Some(RunState::Running) => Health::Warning,
                    Some(RunState::Success) | Some(RunState::Neutral) | None => Health::Success,
                },
            )),
        },
        Tool::Docker => match snapshot.docker.as_ref()? {
            Err(_) => Some(error),
            Ok(docker) => {
                let total = docker.containers.len();
                let running = docker
                    .containers
                    .iter()
                    .filter(|container| container.is_running())
                    .count();
                Some(ToolSummary {
                    health: if running == total {
                        Health::Success
                    } else {
                        Health::Warning
                    },
                    count: Some(format!("{running}/{total}").into()),
                })
            }
        },
        Tool::Kubernetes => match snapshot.kubernetes.as_ref()? {
            Err(_) => Some(error),
            Ok(kubernetes) => match &kubernetes.deployments {
                Err(_) => Some(error),
                Ok(deployments) => {
                    let not_ready = deployments
                        .iter()
                        .filter(|deployment| deployment.ready < deployment.desired)
                        .count();
                    Some(if not_ready == 0 {
                        ToolSummary::new(Health::Success)
                    } else {
                        ToolSummary {
                            health: Health::Warning,
                            count: Some(not_ready.to_string().into()),
                        }
                    })
                }
            },
        },
        Tool::Helm => match snapshot.helm.as_ref()? {
            Err(_) => Some(error),
            Ok(helm) => match &helm.releases {
                Err(_) => Some(error),
                Ok(releases) => Some(ToolSummary::new(
                    if releases.iter().any(|release| release.status == "failed") {
                        Health::Error
                    } else if releases.iter().all(|release| release.status == "deployed") {
                        Health::Success
                    } else {
                        Health::Warning
                    },
                )),
            },
        },
        Tool::Terraform => match snapshot.terraform.as_ref()? {
            Err(_) => Some(error),
            Ok(terraform) => Some(ToolSummary::new(if terraform.initialized {
                Health::Success
            } else {
                Health::Warning
            })),
        },
    }
}

/// Shared by the navigation bar and the DevOps panel of one workspace.
pub struct DevOpsState {
    workspace: WeakEntity<Workspace>,
    pub snapshot: Option<Arc<Snapshot>>,
    pub refreshing: bool,
    pub active_tool: Tool,
    refresh_task: Task<()>,
    _poll_task: Task<()>,
}

impl DevOpsState {
    pub fn new(workspace: WeakEntity<Workspace>, cx: &mut Context<Self>) -> Self {
        // Spawned rather than run inline: this is created while the workspace is leased,
        // and `refresh` reads the workspace.
        let poll_task = cx.spawn(async move |this, cx| {
            loop {
                if this.update(cx, |this, cx| this.refresh(cx)).is_err() {
                    break;
                }
                cx.background_executor().timer(POLL_INTERVAL).await;
            }
        });
        Self {
            workspace,
            snapshot: None,
            refreshing: false,
            active_tool: Tool::default(),
            refresh_task: Task::ready(()),
            _poll_task: poll_task,
        }
    }

    pub fn root(&self, cx: &App) -> Option<PathBuf> {
        let workspace = self.workspace.upgrade()?;
        let project = workspace.read(cx).project().read(cx);
        if !project.is_local() {
            return None;
        }
        project.first_project_directory(cx)
    }

    pub fn workspace(&self) -> &WeakEntity<Workspace> {
        &self.workspace
    }

    pub fn summary(&self, tool: Tool) -> Option<ToolSummary> {
        summary(self.snapshot.as_ref()?, tool)
    }

    /// The active tool, or the first relevant one when the active tool does not apply.
    pub fn visible_tool(&self) -> Option<Tool> {
        if self.summary(self.active_tool).is_some() {
            return Some(self.active_tool);
        }
        Tool::ALL
            .into_iter()
            .find(|tool| self.summary(*tool).is_some())
    }

    pub fn refresh(&mut self, cx: &mut Context<Self>) {
        let Some(root) = self.root(cx) else {
            self.snapshot = None;
            cx.notify();
            return;
        };
        let executor = cx.background_executor().clone();
        self.refreshing = true;
        cx.notify();
        // Replacing the task drops the previous refresh, which kills its child processes.
        self.refresh_task = cx.spawn(async move |this, cx| {
            let snapshot = cx.background_spawn(probes::snapshot(executor, root)).await;
            this.update(cx, |this, cx| {
                this.snapshot = Some(Arc::new(snapshot));
                this.refreshing = false;
                cx.notify();
            })
            .log_err();
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::probes::{Container, Docker, Terraform};

    fn container(name: &str, state: &str) -> Container {
        Container {
            name: name.to_string(),
            state: state.to_string(),
            status: String::new(),
            image: String::new(),
        }
    }

    #[test]
    fn irrelevant_tools_have_no_summary() {
        let snapshot = Snapshot::default();
        for tool in Tool::ALL {
            assert_eq!(summary(&snapshot, tool), None);
        }
    }

    #[test]
    fn docker_counts_running_containers() {
        let snapshot = Snapshot {
            docker: Some(Ok(Docker {
                engine: "docker",
                compose: true,
                containers: vec![container("web", "running"), container("db", "exited")],
            })),
            ..Snapshot::default()
        };
        let docker = summary(&snapshot, Tool::Docker).expect("docker is relevant");
        assert_eq!(docker.health, Health::Warning);
        assert_eq!(docker.count.as_deref(), Some("1/2"));
    }

    #[test]
    fn probe_errors_are_reported_as_errors() {
        let snapshot = Snapshot {
            ci: Some(Err("gh is not authenticated".into())),
            terraform: Some(Ok(Terraform {
                binary: "terraform",
                workspace: "default".into(),
                initialized: false,
            })),
            ..Snapshot::default()
        };
        assert_eq!(
            summary(&snapshot, Tool::Ci).map(|summary| summary.health),
            Some(Health::Error)
        );
        assert_eq!(
            summary(&snapshot, Tool::Terraform).map(|summary| summary.health),
            Some(Health::Warning)
        );
    }
}
