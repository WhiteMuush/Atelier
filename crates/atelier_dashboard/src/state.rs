use std::{
    path::{Path, PathBuf},
    sync::Arc,
    time::{Duration, Instant},
};

use gpui::{App, AppContext as _, Context, Entity, SharedString, Subscription, Task};
use project::{Project, git_store::GitStoreEvent};
use schemars::JsonSchema;
use serde::Deserialize;
use ui::{Color, Icon, IconName};
use util::ResultExt as _;

use crate::{
    cluster::{self, Cluster},
    cluster_advice::{self, Advice},
    pipeline::Provider,
    probes::{self, Kubernetes, RunState, Snapshot},
    security::{self, Finding, Severity},
};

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
    Ansible,
    Security,
}

impl Tool {
    pub const ALL: [Tool; 7] = [
        Tool::Ci,
        Tool::Docker,
        Tool::Kubernetes,
        Tool::Helm,
        Tool::Terraform,
        Tool::Ansible,
        Tool::Security,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Tool::Ci => "CI",
            Tool::Docker => "Containers",
            Tool::Kubernetes => "Kubernetes",
            Tool::Helm => "Helm",
            Tool::Terraform => "Terraform",
            Tool::Ansible => "Ansible",
            Tool::Security => "Security",
        }
    }

    /// The logo of the tool, drawn in the theme's text color so it reads on light and dark.
    /// The CI has none until its provider is known.
    pub fn logo(self, provider: Option<Provider>) -> Option<&'static str> {
        Some(match (self, provider) {
            (Tool::Ci, Some(Provider::GitHub)) => "icons/logos/github_actions.svg",
            (Tool::Ci, Some(Provider::GitLab)) => "icons/logos/gitlab.svg",
            (Tool::Ci, None) => return None,
            (Tool::Docker, _) => "icons/logos/docker.svg",
            (Tool::Kubernetes, _) => "icons/logos/kubernetes.svg",
            (Tool::Helm, _) => "icons/logos/helm.svg",
            (Tool::Terraform, _) => "icons/logos/terraform.svg",
            (Tool::Ansible, _) => "icons/logos/ansible.svg",
            (Tool::Security, _) => "icons/logos/trivy.svg",
        })
    }

    pub fn icon(self, provider: Option<Provider>) -> Icon {
        match self.logo(provider) {
            Some(logo) => Icon::from_path(logo),
            None => Icon::new(IconName::Rerun),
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
                    // Nothing started is a choice, not a problem.
                    health: if running == total || running == 0 {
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
            Ok(kubernetes) => match &kubernetes.workloads {
                Err(_) => Some(error),
                Ok(workloads) => {
                    let not_ready = workloads
                        .iter()
                        .filter(|workload| !workload.is_ready())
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
        Tool::Ansible => match snapshot.ansible.as_ref()? {
            Ok(ansible) if ansible.inventory.is_ok() => Some(ToolSummary::new(Health::Success)),
            _ => Some(error),
        },
        Tool::Security => None,
    }
}

/// `None` hides the tool when trivy is missing. Before the first scan the entry stays neutral.
pub fn security_summary(
    installed: bool,
    scan: Option<&Result<Vec<Finding>, SharedString>>,
) -> Option<ToolSummary> {
    if !installed {
        return None;
    }
    let findings = match scan {
        None => return Some(ToolSummary::new(Health::Success)),
        Some(Err(_)) => return Some(ToolSummary::new(Health::Error)),
        Some(Ok(findings)) => findings,
    };
    let serious = findings
        .iter()
        .filter(|finding| finding.severity >= Severity::High)
        .count();
    let (health, count) = if serious > 0 {
        (Health::Error, serious)
    } else if findings.is_empty() {
        (Health::Success, 0)
    } else {
        (Health::Warning, findings.len())
    };
    Some(ToolSummary {
        health,
        count: (count > 0).then(|| count.to_string().into()),
    })
}

/// Namespaces that hold at least one workload, sorted and without duplicates.
pub fn namespaces(kubernetes: &Kubernetes) -> Vec<SharedString> {
    let Ok(workloads) = &kubernetes.workloads else {
        return Vec::new();
    };
    let mut namespaces: Vec<SharedString> = workloads
        .iter()
        .map(|workload| workload.namespace.clone())
        .collect();
    namespaces.sort_by(|left, right| left.as_ref().cmp(right.as_ref()));
    namespaces.dedup();
    namespaces
}

/// The filter, or `None` (every namespace) when the filtered namespace is gone, as after a context switch.
pub fn effective_namespace(
    kubernetes: &Kubernetes,
    filter: Option<&SharedString>,
) -> Option<SharedString> {
    let filter = filter?;
    namespaces(kubernetes)
        .into_iter()
        .find(|namespace| namespace == filter)
}

/// The folder the tools read: the active repository when it sits inside an opened folder.
/// An opened folder that is only a part of its repository stays the project, as the user chose it.
fn project_root(folders: &[PathBuf], repository: Option<&Path>) -> Option<PathBuf> {
    if let Some(repository) = repository {
        if folders.iter().any(|folder| repository.starts_with(folder)) {
            return Some(repository.to_path_buf());
        }
        if let Some(folder) = folders.iter().find(|folder| folder.starts_with(repository)) {
            return Some(folder.clone());
        }
    }
    folders.first().cloned()
}

/// The resources of a cluster, and what could be better.
pub struct ClusterReport {
    pub cluster: Cluster,
    pub advice: Vec<Advice>,
}

/// Shared by the navigation bar and the DevOps panel of one workspace.
pub struct DevOpsState {
    project: Entity<Project>,
    /// The folder `snapshot` and `security` describe.
    shown_root: Option<PathBuf>,
    pub snapshot: Option<Arc<Snapshot>>,
    pub refreshing: bool,
    pub active_tool: Tool,
    /// `None` shows every namespace.
    pub kubernetes_namespace: Option<SharedString>,
    /// The last one read. Kept with `cluster_error` when a later read fails.
    pub cluster: Option<Arc<ClusterReport>>,
    pub cluster_error: Option<SharedString>,
    pub reading_cluster: bool,
    /// The context `cluster` and `cluster_error` are about, and when it was last asked.
    cluster_asked: Option<(SharedString, Instant)>,
    cluster_task: Task<()>,
    trivy_installed: bool,
    pub security: Option<Result<Vec<Finding>, SharedString>>,
    pub scanning: bool,
    scan_task: Task<()>,
    refresh_task: Task<()>,
    _poll_task: Task<()>,
    _git_subscription: Subscription,
}

impl DevOpsState {
    pub fn new(project: Entity<Project>, cx: &mut Context<Self>) -> Self {
        let git_store = project.read(cx).git_store().clone();
        let git_subscription = cx.subscribe(&git_store, |this, _, event, cx| {
            if matches!(event, GitStoreEvent::ActiveRepositoryChanged(_))
                && this.root(cx) != this.shown_root
            {
                this.refresh(cx);
            }
        });
        let poll_task = cx.spawn(async move |this, cx| {
            loop {
                if this.update(cx, |this, cx| this.refresh(cx)).is_err() {
                    break;
                }
                cx.background_executor().timer(POLL_INTERVAL).await;
            }
        });
        Self {
            project,
            shown_root: None,
            snapshot: None,
            refreshing: false,
            active_tool: Tool::default(),
            kubernetes_namespace: None,
            cluster: None,
            cluster_error: None,
            reading_cluster: false,
            cluster_asked: None,
            cluster_task: Task::ready(()),
            trivy_installed: which::which("trivy").is_ok(),
            security: None,
            scanning: false,
            scan_task: Task::ready(()),
            refresh_task: Task::ready(()),
            _poll_task: poll_task,
            _git_subscription: git_subscription,
        }
    }

    pub fn root(&self, cx: &App) -> Option<PathBuf> {
        let project = self.project.read(cx);
        if !project.is_local() {
            return None;
        }
        let folders: Vec<PathBuf> = project
            .visible_worktrees(cx)
            .map(|worktree| worktree.read(cx))
            .filter(|worktree| worktree.root_entry().is_some_and(|entry| entry.is_dir()))
            .map(|worktree| worktree.abs_path().to_path_buf())
            .collect();
        let repository = project
            .active_repository(cx)
            .map(|repository| repository.read(cx).work_directory_abs_path.clone());
        project_root(&folders, repository.as_deref())
    }

    /// The folder on display, which changes when another repository becomes active.
    pub fn shown_root(&self) -> Option<&Path> {
        self.shown_root.as_deref()
    }

    pub fn project_name(&self, cx: &App) -> Option<SharedString> {
        let root = self.root(cx)?;
        Some(root.file_name()?.to_string_lossy().into_owned().into())
    }

    pub fn summary(&self, tool: Tool) -> Option<ToolSummary> {
        if tool == Tool::Security {
            return security_summary(self.trivy_installed, self.security.as_ref());
        }
        summary(self.snapshot.as_ref()?, tool)
    }

    /// Runs only when asked: trivy downloads its vulnerability database from the internet.
    pub fn scan(&mut self, cx: &mut Context<Self>) {
        let Some(root) = self.root(cx) else {
            return;
        };
        let executor = cx.background_executor().clone();
        self.scanning = true;
        cx.notify();
        self.scan_task = cx.spawn(async move |this, cx| {
            let result = cx
                .background_spawn(async move { security::scan(&executor, &root).await })
                .await
                .map_err(|error| SharedString::from(format!("{error:#}")));
            this.update(cx, |this, cx| {
                this.security = Some(result);
                this.scanning = false;
                cx.notify();
            })
            .log_err();
        });
    }

    fn forget_cluster(&mut self) {
        self.cluster = None;
        self.cluster_error = None;
        self.reading_cluster = false;
        self.cluster_asked = None;
        self.cluster_task = Task::ready(());
    }

    /// Reads the resources of the current cluster, unless they were asked for less than `age` ago.
    /// Listing every pod is heavier than the rest of the snapshot: only what shows them asks.
    pub fn read_cluster(&mut self, age: Duration, cx: &mut Context<Self>) {
        let Some(root) = self.shown_root.clone() else {
            return;
        };
        let Some(Ok(kubernetes)) = self
            .snapshot
            .as_ref()
            .and_then(|snapshot| snapshot.kubernetes.as_ref())
        else {
            return;
        };
        let (context, namespace) = (kubernetes.context.clone(), kubernetes.namespace.clone());
        match &self.cluster_asked {
            Some((asked, _)) if *asked != context => self.forget_cluster(),
            Some((_, at)) if self.reading_cluster || at.elapsed() < age => return,
            _ => {}
        }
        self.cluster_asked = Some((context.clone(), Instant::now()));
        self.reading_cluster = true;
        cx.notify();
        let executor = cx.background_executor().clone();
        self.cluster_task = cx.spawn(async move |this, cx| {
            let report = cx
                .background_spawn(async move {
                    let cluster = cluster::read(&executor, &root, &context, &namespace).await?;
                    let advice = cluster_advice::advise(&cluster, chrono::Utc::now());
                    anyhow::Ok(ClusterReport { cluster, advice })
                })
                .await;
            this.update(cx, |this, cx| {
                this.reading_cluster = false;
                match report {
                    Ok(report) => {
                        this.cluster = Some(Arc::new(report));
                        this.cluster_error = None;
                    }
                    Err(error) => this.cluster_error = Some(format!("{error:#}").into()),
                }
                cx.notify();
            })
            .log_err();
        });
    }

    pub fn ci_provider(&self) -> Option<Provider> {
        self.snapshot.as_ref()?.ci_provider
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
        let root = self.root(cx);
        if root != self.shown_root {
            self.shown_root = root.clone();
            self.snapshot = None;
            self.kubernetes_namespace = None;
            self.forget_cluster();
            self.security = None;
            self.scanning = false;
            self.scan_task = Task::ready(());
        }
        let Some(root) = root else {
            self.refreshing = false;
            self.refresh_task = Task::ready(());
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
    use crate::probes::{Workload, WorkloadKind};
    use fs::FakeFs;
    use gpui::TestAppContext;
    use serde_json::json;
    use settings::SettingsStore;
    use util::path;

    fn finding(severity: Severity) -> Finding {
        Finding {
            severity,
            kind: security::Kind::Secret,
            id: "id".into(),
            title: "title".into(),
            target: ".env".into(),
            line: Some(1),
        }
    }

    #[test]
    fn security_summary_counts_serious_findings_first() {
        assert_eq!(security_summary(false, None), None);
        assert_eq!(
            security_summary(true, None),
            Some(ToolSummary::new(Health::Success))
        );
        let findings = Ok(vec![
            finding(Severity::Critical),
            finding(Severity::High),
            finding(Severity::Low),
        ]);
        assert_eq!(
            security_summary(true, Some(&findings)),
            Some(ToolSummary {
                health: Health::Error,
                count: Some("2".into()),
            })
        );
        let minor = Ok(vec![finding(Severity::Medium)]);
        assert_eq!(
            security_summary(true, Some(&minor)),
            Some(ToolSummary {
                health: Health::Warning,
                count: Some("1".into()),
            })
        );
        assert_eq!(
            security_summary(true, Some(&Ok(Vec::new()))),
            Some(ToolSummary::new(Health::Success))
        );
    }
    use crate::probes::{Container, Docker, Terraform};

    fn container(name: &str, state: &str) -> Container {
        Container {
            name: name.to_string(),
            state: state.to_string(),
            status: String::new(),
            image: String::new(),
            mounts: Vec::new(),
            networks: Vec::new(),
            labels: Default::default(),
        }
    }

    #[test]
    fn the_root_is_the_active_repository_of_the_opened_folder() {
        let folders = [PathBuf::from("/work"), PathBuf::from("/mono/app")];
        let root = |repository: Option<&str>| project_root(&folders, repository.map(Path::new));
        assert_eq!(root(Some("/work/shop")), Some("/work/shop".into()));
        assert_eq!(root(Some("/work")), Some("/work".into()));
        assert_eq!(root(Some("/mono")), Some("/mono/app".into()));
        assert_eq!(root(None), Some("/work".into()));
        assert_eq!(project_root(&[], None), None);
    }

    #[gpui::test]
    async fn follows_the_active_repository(cx: &mut TestAppContext) {
        cx.update(|cx| {
            let settings = SettingsStore::test(cx);
            cx.set_global(settings);
        });
        let fs = FakeFs::new(cx.executor());
        fs.insert_tree(
            path!("/work"),
            json!({
                "api": { ".git": {}, "a.txt": "" },
                "shop": { ".git": {}, "b.txt": "" },
            }),
        )
        .await;
        let project = Project::test(fs, [path!("/work").as_ref()], cx).await;
        project
            .update(cx, |project, cx| project.git_scans_complete(cx))
            .await;
        cx.run_until_parked();
        let activate = |name: &str, cx: &mut TestAppContext| {
            let path = Path::new(path!("/work")).join(name);
            let repository = project.read_with(cx, |project, cx| {
                project
                    .repositories(cx)
                    .values()
                    .find(|repository| {
                        repository.read(cx).work_directory_abs_path.as_ref() == path.as_path()
                    })
                    .cloned()
                    .expect("the repository is detected")
            });
            repository.update(cx, |repository, cx| repository.set_as_active_repository(cx));
            path
        };

        let api = activate("api", cx);
        let state = cx.new(|cx| DevOpsState::new(project.clone(), cx));
        state.update(cx, |state, cx| {
            state.refresh(cx);
            state.security = Some(Ok(vec![finding(Severity::High)]));
            state.scanning = true;
        });
        state.read_with(cx, |state, _| {
            assert_eq!(state.shown_root(), Some(api.as_path()))
        });

        let shop = activate("shop", cx);
        state.read_with(cx, |state, cx| {
            assert_eq!(state.root(cx), Some(shop.clone()));
            assert_eq!(state.shown_root(), Some(shop.as_path()));
            assert_eq!(state.project_name(cx), Some("shop".into()));
            assert!(state.security.is_none());
            assert!(!state.scanning);
        });
    }

    #[test]
    fn every_tool_has_an_embedded_logo() {
        let icons = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../assets");
        for provider in [Provider::GitHub, Provider::GitLab] {
            for tool in Tool::ALL {
                let logo = tool.logo(Some(provider)).expect("the tool has a logo");
                assert!(icons.join(logo).is_file(), "{logo}");
            }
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
                compose_installed: true,
                files: Default::default(),
                others: Vec::new(),
                containers: vec![container("web", "running"), container("db", "exited")],
                images: Ok(Vec::new()),
            })),
            ..Snapshot::default()
        };
        let docker = summary(&snapshot, Tool::Docker).expect("docker is relevant");
        assert_eq!(docker.health, Health::Warning);
        assert_eq!(docker.count.as_deref(), Some("1/2"));
    }

    fn workload(namespace: &str, name: &str, ready: u32, desired: u32) -> Workload {
        Workload {
            labels: Default::default(),
            claims: Vec::new(),
            kind: WorkloadKind::Deployment,
            namespace: namespace.to_string().into(),
            name: name.to_string().into(),
            ready,
            desired,
            image: None,
            container: None,
            port: None,
            created: None,
            release: None,
        }
    }

    fn kubernetes(workloads: Result<Vec<Workload>, SharedString>) -> Snapshot {
        Snapshot {
            kubernetes: Some(Ok(Kubernetes {
                context: "prod".into(),
                contexts: Vec::new(),
                namespace: "default".into(),
                workloads,
                network: None,
            })),
            ..Snapshot::default()
        }
    }

    #[test]
    fn kubernetes_counts_workloads_not_ready_in_every_namespace() {
        let snapshot = kubernetes(Ok(vec![
            workload("web", "api", 1, 2),
            workload("data", "db", 0, 1),
            workload("data", "cache", 1, 1),
        ]));
        let kubernetes_summary =
            summary(&snapshot, Tool::Kubernetes).expect("kubernetes is relevant");
        assert_eq!(kubernetes_summary.health, Health::Warning);
        assert_eq!(kubernetes_summary.count.as_deref(), Some("2"));

        let unreachable = kubernetes(Err("connection refused".into()));
        assert_eq!(
            summary(&unreachable, Tool::Kubernetes).map(|summary| summary.health),
            Some(Health::Error)
        );
    }

    #[test]
    fn namespace_filter_falls_back_to_every_namespace() {
        let snapshot = kubernetes(Ok(vec![
            workload("web", "api", 1, 1),
            workload("data", "db", 1, 1),
            workload("web", "front", 1, 1),
        ]));
        let Some(Ok(kubernetes)) = snapshot.kubernetes.as_ref() else {
            panic!("the snapshot has kubernetes");
        };
        assert_eq!(namespaces(kubernetes), vec!["data", "web"]);
        assert_eq!(
            effective_namespace(kubernetes, Some(&"web".into())),
            Some("web".into())
        );
        assert_eq!(effective_namespace(kubernetes, Some(&"gone".into())), None);
        assert_eq!(effective_namespace(kubernetes, None), None);
    }

    #[test]
    fn probe_errors_are_reported_as_errors() {
        let snapshot = Snapshot {
            ci: Some(Err("gh is not authenticated".into())),
            terraform: Some(Ok(Terraform {
                binary: "terraform",
                workspace: "default".into(),
                initialized: false,
                workspaces: Vec::new(),
                resources: Ok(Vec::new()),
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
