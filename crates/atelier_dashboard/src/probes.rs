use std::{
    ffi::OsStr,
    path::{Path, PathBuf},
    time::Duration,
};

use anyhow::{Context as _, Result, anyhow};
use gpui::{BackgroundExecutor, SharedString};
use serde::Deserialize;

// Cluster and CI commands can hang on an unreachable server; the dashboard must stay responsive.
const COMMAND_TIMEOUT: Duration = Duration::from_secs(10);

const COMPOSE_FILES: [&str; 4] = [
    "compose.yaml",
    "compose.yml",
    "docker-compose.yaml",
    "docker-compose.yml",
];

/// `None` hides the section: the tool is missing or the project does not use it.
pub type Probe<T> = Option<Result<T, SharedString>>;

#[derive(Default)]
pub struct Snapshot {
    pub docker: Probe<Docker>,
    pub kubernetes: Probe<Kubernetes>,
    pub terraform: Probe<Terraform>,
    pub helm: Probe<Helm>,
    pub ci: Probe<Vec<CiRun>>,
}

pub struct Docker {
    /// `docker`, or `podman` when Docker is not installed.
    pub engine: &'static str,
    pub compose: bool,
    pub containers: Vec<Container>,
}

#[derive(Deserialize)]
pub struct Container {
    #[serde(
        rename = "Name",
        alias = "Names",
        deserialize_with = "deserialize_name"
    )]
    pub name: String,
    #[serde(rename = "State", default)]
    pub state: String,
    #[serde(rename = "Status", default)]
    pub status: String,
    #[serde(rename = "Image", default)]
    pub image: String,
}

// Podman lists every name of a container in an array; Docker gives one string.
fn deserialize_name<'de, D: serde::Deserializer<'de>>(deserializer: D) -> Result<String, D::Error> {
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum Names {
        One(String),
        Many(Vec<String>),
    }
    Ok(match Names::deserialize(deserializer)? {
        Names::One(name) => name,
        Names::Many(names) => names.into_iter().next().unwrap_or_default(),
    })
}

impl Container {
    pub fn is_running(&self) -> bool {
        self.state == "running"
    }
}

pub struct Kubernetes {
    pub context: SharedString,
    pub namespace: SharedString,
    pub contexts: Vec<SharedString>,
    pub deployments: Result<Vec<Deployment>, SharedString>,
}

pub struct Deployment {
    pub name: SharedString,
    pub ready: u32,
    pub desired: u32,
}

pub struct Terraform {
    pub binary: &'static str,
    pub workspace: SharedString,
    pub initialized: bool,
}

pub struct Helm {
    pub chart_in_project: bool,
    pub releases: Result<Vec<HelmRelease>, SharedString>,
}

#[derive(Deserialize)]
pub struct HelmRelease {
    pub name: String,
    #[serde(default)]
    pub revision: String,
    #[serde(default)]
    pub status: String,
    #[serde(default)]
    pub chart: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CiRun {
    pub database_id: u64,
    #[serde(default)]
    pub display_title: String,
    #[serde(default)]
    pub workflow_name: String,
    #[serde(default)]
    pub head_branch: String,
    #[serde(default)]
    pub status: String,
    #[serde(default)]
    pub conclusion: String,
    #[serde(default)]
    pub url: String,
}

pub enum RunState {
    Success,
    Failure,
    Running,
    Neutral,
}

impl CiRun {
    pub fn state(&self) -> RunState {
        if self.status != "completed" {
            return RunState::Running;
        }
        match self.conclusion.as_str() {
            "success" => RunState::Success,
            "failure" | "timed_out" | "startup_failure" => RunState::Failure,
            _ => RunState::Neutral,
        }
    }
}

pub async fn run(
    executor: &BackgroundExecutor,
    cwd: &Path,
    program: &str,
    args: &[impl AsRef<OsStr>],
) -> Result<String> {
    run_with_timeout(executor, cwd, program, args, COMMAND_TIMEOUT).await
}

pub async fn run_with_timeout(
    executor: &BackgroundExecutor,
    cwd: &Path,
    program: &str,
    args: &[impl AsRef<OsStr>],
    timeout: Duration,
) -> Result<String> {
    let mut command = util::command::new_command(program);
    command
        .args(args)
        .current_dir(cwd)
        .stdin(util::command::Stdio::null())
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GH_PROMPT_DISABLED", "1")
        .kill_on_drop(true);

    let output = smol::future::or(
        async {
            command
                .output()
                .await
                .with_context(|| format!("failed to run {program}"))
        },
        async {
            executor.timer(timeout).await;
            Err(anyhow!("{program} timed out"))
        },
    )
    .await?;

    if output.status.success() {
        Ok(String::from_utf8_lossy(&output.stdout).into_owned())
    } else {
        let stderr = String::from_utf8_lossy(&output.stderr);
        let message = stderr
            .lines()
            .map(str::trim)
            .find(|line| !line.is_empty())
            .unwrap_or("command failed");
        Err(anyhow!("{message}"))
    }
}

fn installed(program: &str) -> bool {
    which::which(program).is_ok()
}

fn to_shared(error: anyhow::Error) -> SharedString {
    format!("{error:#}").into()
}

pub async fn snapshot(executor: BackgroundExecutor, root: PathBuf) -> Snapshot {
    let (docker, kubernetes, terraform, helm, ci) = futures::join!(
        probe_docker(&executor, &root),
        probe_kubernetes(&executor, &root),
        probe_terraform(&executor, &root),
        probe_helm(&executor, &root),
        probe_ci(&executor, &root),
    );
    Snapshot {
        docker,
        kubernetes,
        terraform,
        helm,
        ci,
    }
}

async fn probe_docker(executor: &BackgroundExecutor, root: &Path) -> Probe<Docker> {
    let compose = COMPOSE_FILES.iter().any(|file| root.join(file).is_file());
    let dockerfile = ["Dockerfile", "Containerfile"]
        .iter()
        .any(|file| root.join(file).is_file());
    if !(compose || dockerfile) {
        return None;
    }
    let engine = ["docker", "podman"]
        .into_iter()
        .find(|engine| installed(engine))?;
    let output = match (engine, compose) {
        ("docker", true) => {
            run(
                executor,
                root,
                engine,
                &["compose", "ps", "--all", "--format", "json"],
            )
            .await
        }
        // `podman compose ps` depends on the installed provider; the project label is stable.
        (_, true) => {
            let filter = format!("label=com.docker.compose.project={}", compose_project(root));
            run(
                executor,
                root,
                engine,
                &[
                    "ps",
                    "--all",
                    "--filter",
                    filter.as_str(),
                    "--format",
                    "json",
                ],
            )
            .await
        }
        (_, false) => run(executor, root, engine, &["ps", "--format", "json"]).await,
    };
    Some(
        output
            .and_then(|output| parse_containers(&output))
            .map(|containers| Docker {
                engine,
                compose,
                containers,
            })
            .map_err(to_shared),
    )
}

/// Compose's default project name: the folder name, lowercased, without special characters.
fn compose_project(root: &Path) -> String {
    root.file_name()
        .map(|name| name.to_string_lossy().to_lowercase())
        .unwrap_or_default()
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_')
        .collect()
}

// Compose prints a JSON array before v2.21 and one object per line since.
fn parse_containers(output: &str) -> Result<Vec<Container>> {
    let output = output.trim();
    if output.starts_with('[') {
        return Ok(serde_json::from_str(output)?);
    }
    output
        .lines()
        .filter(|line| !line.trim().is_empty())
        .map(|line| Ok(serde_json::from_str(line)?))
        .collect()
}

async fn probe_kubernetes(executor: &BackgroundExecutor, root: &Path) -> Probe<Kubernetes> {
    if !installed("kubectl") {
        return None;
    }
    let context = run(executor, root, "kubectl", &["config", "current-context"])
        .await
        .ok()?;
    let (namespace, contexts, deployments) = futures::join!(
        run(
            executor,
            root,
            "kubectl",
            &[
                "config",
                "view",
                "--minify",
                "--output",
                "jsonpath={..namespace}"
            ],
        ),
        run(
            executor,
            root,
            "kubectl",
            &["config", "get-contexts", "--output", "name"],
        ),
        run(
            executor,
            root,
            "kubectl",
            &[
                "get",
                "deployments",
                "--output",
                "json",
                "--request-timeout=5s",
            ],
        ),
    );
    let namespace = namespace
        .ok()
        .map(|namespace| namespace.trim().to_string())
        .filter(|namespace| !namespace.is_empty())
        .unwrap_or_else(|| "default".to_string());
    let contexts = contexts
        .map(|contexts| {
            contexts
                .lines()
                .map(|line| SharedString::from(line.trim().to_string()))
                .filter(|line| !line.is_empty())
                .collect()
        })
        .unwrap_or_default();
    Some(Ok(Kubernetes {
        context: context.trim().to_string().into(),
        namespace: namespace.into(),
        contexts,
        deployments: deployments
            .and_then(|output| parse_deployments(&output))
            .map_err(to_shared),
    }))
}

fn parse_deployments(output: &str) -> Result<Vec<Deployment>> {
    #[derive(Deserialize)]
    struct List {
        items: Vec<Item>,
    }
    #[derive(Deserialize)]
    struct Item {
        metadata: Metadata,
        #[serde(default)]
        spec: Spec,
        #[serde(default)]
        status: Status,
    }
    #[derive(Deserialize)]
    struct Metadata {
        name: String,
    }
    #[derive(Deserialize, Default)]
    struct Spec {
        replicas: Option<u32>,
    }
    #[derive(Deserialize, Default)]
    #[serde(rename_all = "camelCase")]
    struct Status {
        ready_replicas: Option<u32>,
    }

    let list: List = serde_json::from_str(output)?;
    Ok(list
        .items
        .into_iter()
        .map(|item| Deployment {
            name: item.metadata.name.into(),
            ready: item.status.ready_replicas.unwrap_or(0),
            desired: item.spec.replicas.unwrap_or(1),
        })
        .collect())
}

async fn probe_terraform(executor: &BackgroundExecutor, root: &Path) -> Probe<Terraform> {
    let has_tf_files = std::fs::read_dir(root)
        .ok()?
        .filter_map(Result::ok)
        .any(|entry| entry.path().extension().is_some_and(|ext| ext == "tf"));
    if !has_tf_files {
        return None;
    }
    let Some(binary) = ["terraform", "tofu"]
        .into_iter()
        .find(|binary| installed(binary))
    else {
        return Some(Err("terraform or tofu is not installed".into()));
    };
    let workspace = run(executor, root, binary, &["workspace", "show"])
        .await
        .map(|workspace| workspace.trim().to_string())
        .unwrap_or_else(|_| "default".to_string());
    Some(Ok(Terraform {
        binary,
        workspace: workspace.into(),
        initialized: root.join(".terraform").is_dir(),
    }))
}

async fn probe_helm(executor: &BackgroundExecutor, root: &Path) -> Probe<Helm> {
    let chart_in_project = root.join("Chart.yaml").is_file();
    if !installed("helm") {
        return None;
    }
    let releases = run(executor, root, "helm", &["list", "--output", "json"])
        .await
        .and_then(|output| Ok(serde_json::from_str::<Vec<HelmRelease>>(&output)?));
    // Without a chart in the project, an unreachable cluster is noise, not information.
    if !chart_in_project && releases.as_ref().map_or(true, Vec::is_empty) {
        return None;
    }
    Some(Ok(Helm {
        chart_in_project,
        releases: releases.map_err(to_shared),
    }))
}

async fn probe_ci(executor: &BackgroundExecutor, root: &Path) -> Probe<Vec<CiRun>> {
    if !installed("gh") {
        return None;
    }
    let remote = run(executor, root, "git", &["remote", "get-url", "origin"])
        .await
        .ok()?;
    if !remote.contains("github.com") {
        return None;
    }
    let runs = run(
        executor,
        root,
        "gh",
        &[
            "run",
            "list",
            "--limit",
            "5",
            "--json",
            "databaseId,displayTitle,workflowName,headBranch,status,conclusion,url",
        ],
    )
    .await
    .and_then(|output| Ok(serde_json::from_str::<Vec<CiRun>>(&output)?));
    Some(runs.map_err(to_shared))
}

/// Quotes a value for the shell that runs terminal tasks.
pub fn shell_quote(value: &str) -> String {
    let safe = !value.is_empty()
        && value
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "-_./:@=".contains(c));
    if safe {
        value.to_string()
    } else {
        format!("'{}'", value.replace('\'', r"'\''"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_both_compose_formats() {
        let array = r#"[{"Name":"web","State":"running","Status":"Up 2 minutes","Image":"nginx"}]"#;
        let lines = "{\"Name\":\"web\",\"State\":\"running\",\"Status\":\"Up\",\"Image\":\"nginx\"}\n{\"Names\":\"db\",\"State\":\"exited\",\"Status\":\"Exited (0)\",\"Image\":\"postgres\"}\n";
        assert_eq!(parse_containers(array).map(|c| c.len()).ok(), Some(1));
        let containers = parse_containers(lines).expect("lines are parsed");
        assert_eq!(containers[1].name, "db");
        assert!(containers[0].is_running());
        assert!(!containers[1].is_running());
    }

    #[test]
    fn parses_podman_names() {
        let output =
            r#"[{"Names":["demo-web-1"],"State":"running","Status":"Up","Image":"nginx"}]"#;
        let containers = parse_containers(output).expect("podman output is parsed");
        assert_eq!(containers[0].name, "demo-web-1");
        assert_eq!(
            compose_project(Path::new("/tmp/Atelier Demo!")),
            "atelierdemo"
        );
    }

    #[test]
    fn parses_deployments() {
        let output = r#"{"items":[{"metadata":{"name":"api"},"spec":{"replicas":3},"status":{"readyReplicas":2}},{"metadata":{"name":"idle"},"spec":{"replicas":0},"status":{}}]}"#;
        let deployments = parse_deployments(output).expect("deployments are parsed");
        assert_eq!((deployments[0].ready, deployments[0].desired), (2, 3));
        assert_eq!((deployments[1].ready, deployments[1].desired), (0, 0));
    }

    #[test]
    fn quotes_for_the_shell() {
        assert_eq!(shell_quote("web-1"), "web-1");
        assert_eq!(shell_quote("it's"), r"'it'\''s'");
    }
}
