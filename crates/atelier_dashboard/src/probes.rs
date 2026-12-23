use std::{
    collections::HashMap,
    ffi::OsStr,
    path::{Path, PathBuf},
    time::Duration,
};

use anyhow::{Context as _, Result, anyhow};
use gpui::{BackgroundExecutor, SharedString};
use serde::Deserialize;

use crate::pipeline::Provider;

// Cluster and CI commands can hang on an unreachable server; the dashboard must stay responsive.
const COMMAND_TIMEOUT: Duration = Duration::from_secs(10);

/// `None` hides the section: the tool is missing or the project does not use it.
pub type Probe<T> = Option<Result<T, SharedString>>;

#[derive(Default)]
pub struct Snapshot {
    pub docker: Probe<Docker>,
    pub kubernetes: Probe<Kubernetes>,
    pub terraform: Probe<Terraform>,
    pub ansible: Probe<Ansible>,
    pub helm: Probe<Helm>,
    pub ci: Probe<Vec<CiRun>>,
    pub ci_provider: Option<Provider>,
}

pub struct Docker {
    /// `docker`, or `podman` when Docker is not installed.
    pub engine: &'static str,
    pub compose: bool,
    /// `podman compose` only passes the command on to another program, which may be missing.
    pub compose_installed: bool,
    /// What the project describes, started or not.
    pub files: crate::container_files::ContainerFiles,
    /// Those of the project's Compose files, or all that run when it has none.
    pub containers: Vec<Container>,
    /// The other containers of the computer.
    pub others: Vec<Container>,
    pub images: Result<Vec<crate::docker::Image>, SharedString>,
}

#[derive(Clone, Debug, Deserialize)]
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
    /// Named volumes and folders of the host.
    #[serde(rename = "Mounts", default, deserialize_with = "deserialize_names")]
    pub mounts: Vec<String>,
    #[serde(rename = "Networks", default, deserialize_with = "deserialize_names")]
    pub networks: Vec<String>,
    #[serde(rename = "Labels", default, deserialize_with = "deserialize_labels")]
    pub labels: HashMap<String, String>,
}

// Docker joins them as `key=value,key=value`, Podman gives an object.
fn deserialize_labels<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<HashMap<String, String>, D::Error> {
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum Labels {
        Joined(String),
        Named(HashMap<String, String>),
        Other(serde::de::IgnoredAny),
    }
    Ok(match Labels::deserialize(deserializer)? {
        Labels::Joined(labels) => labels
            .split(',')
            .filter_map(|label| label.split_once('='))
            .map(|(key, value)| (key.to_string(), value.to_string()))
            .collect(),
        Labels::Named(labels) => labels,
        Labels::Other(_) => HashMap::new(),
    })
}

// Docker joins them with commas, Podman gives an array.
fn deserialize_names<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<Vec<String>, D::Error> {
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum Names {
        Joined(String),
        Many(Vec<String>),
        Other(serde::de::IgnoredAny),
    }
    Ok(match Names::deserialize(deserializer)? {
        Names::Joined(names) => names
            .split(',')
            .map(str::trim)
            .filter(|name| !name.is_empty())
            .map(str::to_string)
            .collect(),
        Names::Many(names) => names,
        Names::Other(_) => Vec::new(),
    })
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

    pub fn compose_project(&self) -> Option<&str> {
        self.labels
            .get("com.docker.compose.project")
            .map(String::as_str)
    }

    pub fn compose_service(&self) -> Option<&str> {
        self.labels
            .get("com.docker.compose.service")
            .map(String::as_str)
    }
}

pub struct Kubernetes {
    pub context: SharedString,
    pub contexts: Vec<SharedString>,
    /// Namespace of the current context, where manifests without one are applied.
    pub namespace: SharedString,
    /// Sorted by namespace, then name.
    pub workloads: Result<Vec<Workload>, SharedString>,
    /// None when the cluster does not let it be listed.
    pub network: Option<crate::kube_network::Network>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WorkloadKind {
    Deployment,
    StatefulSet,
}

impl WorkloadKind {
    pub fn resource(self) -> &'static str {
        match self {
            WorkloadKind::Deployment => "deployment",
            WorkloadKind::StatefulSet => "statefulset",
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Workload {
    pub kind: WorkloadKind,
    pub namespace: SharedString,
    pub name: SharedString,
    pub ready: u32,
    pub desired: u32,
    /// Image of the first container.
    pub image: Option<String>,
    /// Name of the first container, for set image.
    pub container: Option<String>,
    /// First port declared by a container, for port-forward.
    pub port: Option<u16>,
    /// `metadata.creationTimestamp`, RFC 3339.
    pub created: Option<String>,
    /// The Helm release that installed it.
    pub release: Option<String>,
    /// Labels of its pods, which services select.
    pub labels: std::collections::BTreeMap<String, String>,
    /// Volume claims its pods mount, `<name>-*` for those a stateful set makes.
    pub claims: Vec<String>,
}

impl Workload {
    pub fn target(&self) -> String {
        format!("{}/{}", self.kind.resource(), self.name)
    }

    pub fn is_ready(&self) -> bool {
        self.ready >= self.desired
    }
}

/// Arguments that run `command` on one workload, whatever the current context and namespace.
pub fn kubectl_args(context: &str, workload: &Workload, command: &[&str]) -> Vec<String> {
    let mut args = vec![
        "--context".to_string(),
        context.to_string(),
        "--namespace".to_string(),
        workload.namespace.to_string(),
    ];
    args.extend(command.iter().map(|part| part.to_string()));
    args.push(workload.target());
    args
}

pub struct Terraform {
    pub binary: &'static str,
    pub workspace: SharedString,
    pub initialized: bool,
    pub workspaces: Vec<(String, bool)>,
    pub resources: Result<Vec<crate::terraform::StateResource>, SharedString>,
}

pub struct Ansible {
    /// The `-i` value for every command, when `ansible.cfg` does not name the inventory.
    pub inventory_arg: Option<String>,
    pub inventory: Result<crate::ansible::Inventory, SharedString>,
    pub playbooks: Vec<String>,
    /// How the project itself runs them.
    pub project: crate::ansible_project::Project,
}

pub struct Helm {
    /// The folders of the project's charts, relative to it.
    pub charts: Vec<PathBuf>,
    pub releases: Result<Vec<HelmRelease>, SharedString>,
}

#[derive(Deserialize)]
pub struct HelmRelease {
    pub name: String,
    #[serde(default)]
    pub namespace: String,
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
    let output = run_output(executor, cwd, program, args, timeout).await?;
    if output.status.success() {
        Ok(String::from_utf8_lossy(&output.stdout).into_owned())
    } else {
        let stderr = String::from_utf8_lossy(&output.stderr);
        Err(anyhow!("{}", error_message(&stderr)))
    }
}

/// Runs `program` and returns its output whatever the exit status, for tools that print their
/// errors as JSON on stdout (`terraform validate -json`, `plan -json`).
pub async fn run_output(
    executor: &BackgroundExecutor,
    cwd: &Path,
    program: &str,
    args: &[impl AsRef<OsStr>],
    timeout: Duration,
) -> Result<std::process::Output> {
    // A program of the project, such as `.venv/bin/ansible`, is named from its root.
    let path = if program.contains('/') {
        cwd.join(program)
    } else {
        PathBuf::from(program)
    };
    let mut command = util::command::new_command(path);
    command
        .args(args)
        .current_dir(cwd)
        .stdin(util::command::Stdio::null())
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GH_PROMPT_DISABLED", "1")
        .kill_on_drop(true);
    if matches!(program, "kubectl" | "helm")
        && let Some((name, value)) = kubeconfig_env(cwd)
    {
        command.env(name, value);
    }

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
    Ok(output)
}

/// The first line of `stderr` meant for a person.
fn error_message(stderr: &str) -> &str {
    let mut lines = stderr
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty());
    let first = lines.clone().next();
    // kubectl prefixes the real message with klog lines like `E1218 10:41:49.954314 35176 memcache.go:381] ...`.
    lines
        .find(|line| !is_klog_line(line))
        .or(first)
        .unwrap_or("command failed")
}

fn is_klog_line(line: &str) -> bool {
    let mut chars = line.chars();
    matches!(chars.next(), Some('I' | 'W' | 'E' | 'F'))
        && chars.by_ref().take(4).filter(char::is_ascii_digit).count() == 4
        && chars.next() == Some(' ')
        && line.contains("] ")
}

/// The kubeconfig that belongs to the project, when there is exactly one.
pub fn project_kubeconfig(root: &Path) -> Option<PathBuf> {
    let mut candidates: Vec<PathBuf> = ["kubeconfig", "kubeconfig.yaml", "kubeconfig.yml"]
        .iter()
        .map(|name| root.join(name))
        .collect();
    if let Ok(entries) = std::fs::read_dir(root.join(".kube")) {
        candidates.extend(entries.filter_map(Result::ok).map(|entry| entry.path()));
    }
    let mut found = candidates.into_iter().filter(|path| {
        path.is_file()
            && std::fs::read_to_string(path).is_ok_and(|text| is_self_contained_kubeconfig(&text))
    });
    let kubeconfig = found.next()?;
    found.next().is_none().then_some(kubeconfig)
}

// The panel reads the cluster as soon as a folder opens, and a kubeconfig can run a command
// (`exec`) or send a local file to its server (`tokenFile`). One that comes with a cloned
// repository must do neither, so every field that is not known to be harmless is refused.
fn is_self_contained_kubeconfig(text: &str) -> bool {
    use serde::de::IgnoredAny;

    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Config {
        kind: String,
        #[serde(rename = "apiVersion")]
        _api_version: IgnoredAny,
        #[serde(rename = "clusters")]
        _clusters: IgnoredAny,
        #[serde(rename = "contexts")]
        _contexts: IgnoredAny,
        #[serde(rename = "current-context")]
        _current_context: String,
        #[serde(rename = "preferences", default)]
        _preferences: Option<IgnoredAny>,
        #[serde(rename = "users")]
        _users: Vec<NamedUser>,
    }
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct NamedUser {
        #[serde(rename = "name")]
        _name: String,
        #[serde(rename = "user")]
        _user: User,
    }
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct User {
        #[serde(rename = "client-certificate-data")]
        _client_certificate_data: Option<IgnoredAny>,
        #[serde(rename = "client-key-data")]
        _client_key_data: Option<IgnoredAny>,
        #[serde(rename = "token")]
        _token: Option<IgnoredAny>,
        #[serde(rename = "username")]
        _username: Option<IgnoredAny>,
        #[serde(rename = "password")]
        _password: Option<IgnoredAny>,
    }

    serde_yaml::from_str::<Config>(text).is_ok_and(|config| config.kind == "Config")
}

/// What points kubectl and helm at the project's own cluster, for every command and terminal.
pub fn kubeconfig_env(root: &Path) -> Option<(String, String)> {
    let kubeconfig = project_kubeconfig(root)?;
    Some((
        "KUBECONFIG".to_string(),
        kubeconfig.to_string_lossy().into_owned(),
    ))
}

/// How deep the charts of a project are searched.
pub const CHART_DEPTH: usize = 4;

/// The image repositories that the project's charts deploy, from their `values.yaml`.
pub fn chart_images(root: &Path) -> Vec<String> {
    chart_dirs(root, CHART_DEPTH)
        .into_iter()
        .filter_map(|dir| {
            let text = std::fs::read_to_string(root.join(dir).join("values.yaml")).ok()?;
            let values = serde_yaml::from_str::<serde_yaml::Value>(&text).ok()?;
            let repository = values.get("image")?.get("repository")?.as_str()?;
            (!repository.is_empty()).then(|| repository.to_string())
        })
        .collect()
}

/// The folders of the project's Helm charts, relative to `root` (empty for the root itself).
pub fn chart_dirs(root: &Path, depth: usize) -> Vec<PathBuf> {
    // A chart's own `charts/` holds its dependencies, not charts of the project.
    if root.join("Chart.yaml").is_file() {
        return vec![PathBuf::new()];
    }
    let Some(depth) = depth.checked_sub(1) else {
        return Vec::new();
    };
    let Ok(entries) = std::fs::read_dir(root) else {
        return Vec::new();
    };
    let mut names: Vec<_> = entries
        .filter_map(Result::ok)
        .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_dir()))
        .map(|entry| entry.file_name())
        .filter(|name| {
            let name = name.to_string_lossy();
            !name.starts_with('.') && name != "node_modules" && name != "target"
        })
        .collect();
    names.sort();
    names
        .into_iter()
        .flat_map(|name| {
            chart_dirs(&root.join(&name), depth)
                .into_iter()
                .map(move |dir| Path::new(&name).join(dir))
        })
        .collect()
}

pub fn installed(program: &str) -> bool {
    which::which(program).is_ok()
}

fn to_shared(error: anyhow::Error) -> SharedString {
    format!("{error:#}").into()
}

pub async fn snapshot(executor: BackgroundExecutor, root: PathBuf) -> Snapshot {
    let (docker, kubernetes, terraform, ansible, helm, ci) = futures::join!(
        probe_docker(&executor, &root),
        probe_kubernetes(&executor, &root),
        probe_terraform(&executor, &root),
        probe_ansible(&executor, &root),
        probe_helm(&executor, &root),
        probe_ci(&executor, &root),
    );
    Snapshot {
        docker,
        kubernetes,
        terraform,
        ansible,
        helm,
        ci,
        ci_provider: crate::pipeline::config_files(&root).map(|(provider, _)| provider),
    }
}

async fn probe_docker(executor: &BackgroundExecutor, root: &Path) -> Probe<Docker> {
    let files = crate::container_files::find(root);
    if files.composes.is_empty() && files.images.is_empty() {
        return None;
    }
    let Some(engine) = ["docker", "podman"]
        .into_iter()
        .find(|engine| installed(engine))
    else {
        return Some(Err(
            "Install Docker or Podman to manage the containers".into()
        ));
    };
    let containers = run(
        executor,
        root,
        engine,
        &["ps", "--all", "--no-trunc", "--format", "json"],
    );
    let images = run(executor, root, engine, &["images", "--format", "json"]);
    let (containers, images) = futures::join!(containers, images);
    let images = images
        .and_then(|output| crate::docker::parse_images(&output, chrono::Utc::now()))
        .map_err(to_shared);
    let compose = !files.composes.is_empty();
    let compose_installed =
        engine == "docker" || installed("podman-compose") || installed("docker-compose");
    Some(
        containers
            .and_then(|output| parse_containers(&output))
            .map(|containers| {
                let (containers, others) = containers.into_iter().partition(|container| {
                    if !compose {
                        return container.is_running();
                    }
                    files
                        .composes
                        .iter()
                        .any(|file| container.compose_project() == Some(file.project.as_str()))
                });
                Docker {
                    engine,
                    compose,
                    compose_installed,
                    files,
                    containers,
                    others,
                    images,
                }
            })
            .map_err(to_shared),
    )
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
        .ok()?
        .trim()
        .to_string();
    let (config, contexts) = futures::join!(
        run(
            executor,
            root,
            "kubectl",
            &["config", "view", "--minify", "--output", "json"],
        ),
        run(
            executor,
            root,
            "kubectl",
            &["config", "get-contexts", "--output", "name"],
        ),
    );
    let config = config
        .and_then(|output| parse_minified_config(&output))
        .unwrap_or_default();
    let contexts = contexts
        .map(|contexts| {
            contexts
                .lines()
                .map(|line| SharedString::from(line.trim().to_string()))
                .filter(|line| !line.is_empty())
                .collect()
        })
        .unwrap_or_default();
    let (workloads, network) = futures::join!(
        list_workloads(executor, root, &context, &config),
        list_network(executor, root, &context, &config),
    );
    let workloads = workloads.map_err(|error| {
        let message = format!("{error:#}");
        match unreachable_hint(&context, &message) {
            Some(hint) => SharedString::from(format!("{message}. {hint}")),
            None => SharedString::from(message),
        }
    });
    let namespace = config
        .namespace
        .clone()
        .unwrap_or_else(|| "default".to_string());
    Some(Ok(Kubernetes {
        context: context.into(),
        contexts,
        namespace: namespace.into(),
        workloads,
        network,
    }))
}

/// The map only draws less without it, so an error is not worth a message.
async fn list_network(
    executor: &BackgroundExecutor,
    root: &Path,
    context: &str,
    config: &ContextConfig,
) -> Option<crate::kube_network::Network> {
    let namespace = config.namespace.as_deref().unwrap_or("default");
    for scope in [
        vec!["--all-namespaces"],
        // Listing the whole cluster may be forbidden.
        vec!["--namespace", namespace],
    ] {
        let mut args = vec!["--context", context, "--request-timeout=5s", "get"];
        args.push(crate::kube_network::KINDS);
        args.extend(scope);
        args.extend(["--output", "json"]);
        match run(executor, root, "kubectl", &args).await {
            Ok(output) => return crate::kube_network::parse(&output).ok(),
            Err(error) if is_forbidden(&format!("{error:#}")) => continue,
            Err(_) => return None,
        }
    }
    None
}

/// At most two requests to the cluster, however many namespaces it has.
async fn list_workloads(
    executor: &BackgroundExecutor,
    root: &Path,
    context: &str,
    config: &ContextConfig,
) -> Result<Vec<Workload>> {
    // The context is pinned so a switch during the refresh cannot mix two clusters.
    let kubectl = |args: &[&str]| -> Vec<String> {
        ["--context", context, "--request-timeout=5s"]
            .iter()
            .chain(args)
            .map(|arg| arg.to_string())
            .collect()
    };
    let mut workloads = if config.server.as_deref().is_some_and(is_rancher_proxy) {
        // Rancher refuses cluster-wide listing to most users, but its own API returns
        // every namespace the user is allowed in.
        let deployments_args = kubectl(&["get", "--raw", "/v1/apps.deployments"]);
        let statefulsets_args = kubectl(&["get", "--raw", "/v1/apps.statefulsets"]);
        let (deployments, statefulsets) = futures::join!(
            run(executor, root, "kubectl", &deployments_args),
            run(executor, root, "kubectl", &statefulsets_args),
        );
        let mut workloads = parse_workloads(&deployments?)?;
        workloads.extend(parse_workloads(&statefulsets?)?);
        workloads
    } else {
        let all_namespaces = run(
            executor,
            root,
            "kubectl",
            &kubectl(&[
                "get",
                "deployments,statefulsets",
                "--all-namespaces",
                "--output",
                "json",
            ]),
        )
        .await;
        match all_namespaces {
            Ok(output) => parse_workloads(&output)?,
            Err(error) if is_forbidden(&format!("{error:#}")) => {
                let namespace = config.namespace.as_deref().unwrap_or("default");
                let output = run(
                    executor,
                    root,
                    "kubectl",
                    &kubectl(&[
                        "get",
                        "deployments,statefulsets",
                        "--namespace",
                        namespace,
                        "--output",
                        "json",
                    ]),
                )
                .await?;
                parse_workloads(&output)?
            }
            Err(error) => return Err(error),
        }
    };
    workloads.sort_by(|left, right| {
        (
            left.namespace.as_ref(),
            left.name.as_ref(),
            left.kind.resource(),
        )
            .cmp(&(
                right.namespace.as_ref(),
                right.name.as_ref(),
                right.kind.resource(),
            ))
    });
    Ok(workloads)
}

#[derive(Default)]
struct ContextConfig {
    namespace: Option<String>,
    server: Option<String>,
}

/// Reads `kubectl config view --minify --output json`: only the current context is left in it.
fn parse_minified_config(output: &str) -> Result<ContextConfig> {
    #[derive(Deserialize)]
    struct Config {
        #[serde(default)]
        clusters: Vec<NamedCluster>,
        #[serde(default)]
        contexts: Vec<NamedContext>,
    }
    #[derive(Deserialize)]
    struct NamedCluster {
        cluster: Cluster,
    }
    #[derive(Deserialize)]
    struct Cluster {
        server: Option<String>,
    }
    #[derive(Deserialize)]
    struct NamedContext {
        context: ContextEntry,
    }
    #[derive(Deserialize)]
    struct ContextEntry {
        namespace: Option<String>,
    }

    let config: Config = serde_json::from_str(output)?;
    Ok(ContextConfig {
        namespace: config
            .contexts
            .into_iter()
            .next()
            .and_then(|entry| entry.context.namespace)
            .filter(|namespace| !namespace.is_empty()),
        server: config
            .clusters
            .into_iter()
            .next()
            .and_then(|entry| entry.cluster.server),
    })
}

/// Rancher serves every cluster it manages under `/k8s/clusters/<id>`.
fn is_rancher_proxy(server: &str) -> bool {
    server.contains("/k8s/clusters/")
}

fn is_forbidden(message: &str) -> bool {
    message.contains("(Forbidden)") || message.contains(" is forbidden: ")
}

fn unreachable_hint(context: &str, message: &str) -> Option<String> {
    let cluster = context.strip_prefix("kind-")?;
    message.contains("refused").then(|| {
        format!("Is the kind cluster running? Start its {cluster}-control-plane container")
    })
}

/// Reads a kubectl list (`items`) or a Rancher collection (`data`); other kinds are skipped.
fn parse_workloads(output: &str) -> Result<Vec<Workload>> {
    #[derive(Deserialize)]
    struct List {
        #[serde(alias = "data")]
        items: Vec<Item>,
    }
    #[derive(Deserialize)]
    struct Item {
        kind: String,
        metadata: Metadata,
        #[serde(default)]
        spec: Spec,
        #[serde(default)]
        status: Status,
    }
    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct Metadata {
        name: String,
        #[serde(default)]
        namespace: String,
        #[serde(default)]
        creation_timestamp: Option<String>,
        #[serde(default)]
        annotations: Option<HashMap<String, String>>,
    }
    #[derive(Deserialize, Default)]
    #[serde(rename_all = "camelCase")]
    struct Spec {
        replicas: Option<u32>,
        #[serde(default)]
        template: Template,
        #[serde(default)]
        volume_claim_templates: Vec<serde_json::Value>,
    }
    #[derive(Deserialize, Default)]
    struct Template {
        #[serde(default)]
        metadata: serde_json::Value,
        #[serde(default)]
        spec: PodSpec,
    }
    #[derive(Deserialize, Default)]
    struct PodSpec {
        #[serde(default)]
        containers: Vec<ContainerSpec>,
        #[serde(default)]
        volumes: Vec<serde_json::Value>,
    }
    #[derive(Deserialize, Default)]
    struct ContainerSpec {
        #[serde(default)]
        name: Option<String>,
        #[serde(default)]
        image: Option<String>,
        #[serde(default)]
        ports: Vec<PortSpec>,
    }
    #[derive(Deserialize, Default)]
    #[serde(rename_all = "camelCase")]
    struct PortSpec {
        container_port: Option<u16>,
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
        .filter_map(|item| {
            let kind = match item.kind.as_str() {
                "Deployment" => WorkloadKind::Deployment,
                "StatefulSet" => WorkloadKind::StatefulSet,
                _ => return None,
            };
            let named = |value: &serde_json::Value, pointer: &str| {
                Some(value.pointer(pointer)?.as_str()?.to_string())
            };
            let mounted = item
                .spec
                .template
                .spec
                .volumes
                .iter()
                .filter_map(|volume| named(volume, "/persistentVolumeClaim/claimName"));
            let made = item
                .spec
                .volume_claim_templates
                .iter()
                .filter_map(|template| named(template, "/metadata/name"))
                .map(|template| format!("{template}-{}-*", item.metadata.name));
            let claims = mounted.chain(made).collect();
            Some(Workload {
                kind,
                labels: crate::kube_network::string_map(item.spec.template.metadata.get("labels")),
                claims,
                namespace: item.metadata.namespace.into(),
                name: item.metadata.name.into(),
                ready: item.status.ready_replicas.unwrap_or(0),
                desired: item.spec.replicas.unwrap_or(1),
                image: item
                    .spec
                    .template
                    .spec
                    .containers
                    .first()
                    .and_then(|container| container.image.clone()),
                container: item
                    .spec
                    .template
                    .spec
                    .containers
                    .first()
                    .and_then(|container| container.name.clone()),
                created: item.metadata.creation_timestamp,
                release: item
                    .metadata
                    .annotations
                    .and_then(|mut annotations| annotations.remove("meta.helm.sh/release-name")),
                port: item
                    .spec
                    .template
                    .spec
                    .containers
                    .iter()
                    .flat_map(|container| &container.ports)
                    .find_map(|port| port.container_port),
            })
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
    let initialized = root.join(".terraform").is_dir();
    let (workspaces, resources) = if initialized {
        let workspaces = run(executor, root, binary, &["workspace", "list"])
            .await
            .map(|output| crate::terraform::parse_workspaces(&output))
            .unwrap_or_default();
        let resources = run(executor, root, binary, &["show", "-json"])
            .await
            .and_then(|output| crate::terraform::parse_state_show(&output))
            .map_err(to_shared);
        (workspaces, resources)
    } else {
        (Vec::new(), Ok(Vec::new()))
    };
    Some(Ok(Terraform {
        binary,
        workspace: workspace.into(),
        initialized,
        workspaces,
        resources,
    }))
}

async fn probe_ansible(executor: &BackgroundExecutor, root: &Path) -> Probe<Ansible> {
    if !crate::ansible::is_ansible_project(root) {
        return None;
    }
    let program = crate::ansible_project::program(root, "ansible-inventory");
    if !root.join(&program).is_file() && !installed(&program) {
        return Some(Err("Ansible is not installed".into()));
    }
    let inventory_arg = crate::ansible::inventory_arg(root);
    let playbooks = crate::ansible::find_playbooks(root);
    let (inventory, collections) = futures::join!(
        ansible_inventory(executor, root, &program, inventory_arg.as_deref()),
        ansible_collections(executor, root),
    );
    let project = crate::ansible_project::read(root, &playbooks, collections.as_deref());
    Some(Ok(Ansible {
        inventory_arg,
        inventory: inventory.map_err(to_shared),
        playbooks,
        project,
    }))
}

async fn ansible_inventory(
    executor: &BackgroundExecutor,
    root: &Path,
    program: &str,
    inventory: Option<&str>,
) -> Result<crate::ansible::Inventory> {
    let args = crate::ansible::inventory_args(inventory);
    let output = match run(executor, root, program, &args).await {
        // Encrypted variables need a password that nobody can type here. The hosts do not.
        Err(error) if format!("{error:#}").to_lowercase().contains("vault") => {
            let mut without_vars = vec![
                "ANSIBLE_VARS_ENABLED=".to_string(),
                // `env` runs in the project's folder, where a relative program is found.
                program.to_string(),
            ];
            without_vars.extend(args);
            run(executor, root, "env", &without_vars).await?
        }
        output => output?,
    };
    crate::ansible::parse_inventory(&output)
}

/// None when nothing is required, or when Ansible cannot tell.
async fn ansible_collections(executor: &BackgroundExecutor, root: &Path) -> Option<String> {
    if !crate::ansible_project::has_requirements(root) {
        return None;
    }
    let program = crate::ansible_project::program(root, "ansible-galaxy");
    let args = ["collection", "list", "--format", "json"];
    run(executor, root, &program, &args).await.ok()
}

async fn probe_helm(executor: &BackgroundExecutor, root: &Path) -> Probe<Helm> {
    if !installed("helm") {
        return None;
    }
    let charts = chart_dirs(root, CHART_DEPTH);
    // Releases live in the namespace they were installed in, rarely the one of the context.
    let all_namespaces = ["list", "--output", "json", "--all-namespaces"];
    let output = match run(executor, root, "helm", &all_namespaces).await {
        Err(error) if is_forbidden(&format!("{error:#}")) => {
            run(executor, root, "helm", &["list", "--output", "json"]).await
        }
        output => output,
    };
    let releases = output.and_then(|output| Ok(serde_json::from_str::<Vec<HelmRelease>>(&output)?));
    // Without a chart in the project, an unreachable cluster is noise, not information.
    if charts.is_empty() && releases.as_ref().map_or(true, Vec::is_empty) {
        return None;
    }
    Some(Ok(Helm {
        charts,
        releases: releases.map_err(|error| helm_error(&format!("{error:#}")).into()),
    }))
}

/// Without a current context, helm tries a cluster on this computer that nobody started.
fn helm_error(message: &str) -> String {
    if message.contains("://localhost:8080") {
        "No Kubernetes context is selected. Choose one: kubectl config use-context NAME".into()
    } else {
        message.into()
    }
}

async fn probe_ci(executor: &BackgroundExecutor, root: &Path) -> Probe<Vec<CiRun>> {
    // A CI configuration is enough for the tab: the pipeline diagram reads the file.
    let configured = crate::pipeline::config_files(root).is_some();
    let no_runs = || configured.then(|| Ok(Vec::new()));
    if !installed("gh") {
        return no_runs();
    }
    let Ok(remote) = run(executor, root, "git", &["remote", "get-url", "origin"]).await else {
        return no_runs();
    };
    if !remote.contains("github.com") {
        return no_runs();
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
    fn parses_kubectl_workloads() {
        let output = r#"{"kind":"List","items":[
            {"kind":"Deployment","metadata":{"name":"api","namespace":"web","creationTimestamp":"2026-12-15T10:00:00Z"},"spec":{"replicas":3,"template":{"spec":{"containers":[{"name":"api","image":"shop/api:1.2","ports":[{"containerPort":8080}]}]}}},"status":{"readyReplicas":2}},
            {"kind":"StatefulSet","metadata":{"name":"db","namespace":"data"},"spec":{"replicas":1},"status":{"readyReplicas":1}},
            {"kind":"Deployment","metadata":{"name":"idle","namespace":"web"},"spec":{"replicas":0},"status":{}},
            {"kind":"DaemonSet","metadata":{"name":"agent","namespace":"web"},"spec":{},"status":{}}
        ]}"#;
        let workloads = parse_workloads(output).expect("workloads are parsed");
        let summary: Vec<_> = workloads
            .iter()
            .map(|workload| {
                (
                    workload.kind,
                    workload.namespace.as_ref(),
                    workload.name.as_ref(),
                    workload.ready,
                    workload.desired,
                )
            })
            .collect();
        assert_eq!(
            summary,
            vec![
                (WorkloadKind::Deployment, "web", "api", 2, 3),
                (WorkloadKind::StatefulSet, "data", "db", 1, 1),
                (WorkloadKind::Deployment, "web", "idle", 0, 0),
            ]
        );
        assert_eq!(workloads[0].image.as_deref(), Some("shop/api:1.2"));
        assert_eq!(workloads[0].port, Some(8080));
        assert_eq!(workloads[0].container.as_deref(), Some("api"));
        assert_eq!(
            workloads[0].created.as_deref(),
            Some("2026-12-15T10:00:00Z")
        );
        assert_eq!(workloads[1].container, None);
    }

    #[test]
    fn parses_rancher_workloads() {
        let output = r#"{"type":"collection","data":[
            {"id":"ossa/misp","type":"apps.statefulset","kind":"StatefulSet","metadata":{"name":"misp","namespace":"ossa"},"spec":{"replicas":1},"status":{"readyReplicas":1}}
        ]}"#;
        let workloads = parse_workloads(output).expect("rancher workloads are parsed");
        assert_eq!(workloads.len(), 1);
        assert_eq!(workloads[0].target(), "statefulset/misp");
        assert_eq!(workloads[0].port, None);
        assert_eq!(workloads[0].namespace.as_ref(), "ossa");
        assert!(parse_workloads("not json").is_err());
    }

    #[test]
    fn reads_the_context_namespace_and_server() {
        let output = r#"{"kind":"Config","clusters":[{"name":"prod","cluster":{"server":"https://rancher.example/k8s/clusters/c-abc"}}],"contexts":[{"name":"prod","context":{"cluster":"prod","namespace":"ossa"}}]}"#;
        let config = parse_minified_config(output).expect("config is parsed");
        assert_eq!(config.namespace.as_deref(), Some("ossa"));
        assert!(is_rancher_proxy(
            config.server.as_deref().unwrap_or_default()
        ));
        assert!(!is_rancher_proxy("https://127.0.0.1:6443"));

        let without_namespace = r#"{"clusters":[{"cluster":{"server":"https://127.0.0.1:6443"}}],"contexts":[{"context":{}}]}"#;
        let config = parse_minified_config(without_namespace).expect("config is parsed");
        assert_eq!(config.namespace, None);
    }

    #[test]
    fn detects_forbidden_listing() {
        assert!(is_forbidden(
            "Error from server (Forbidden): deployments.apps is forbidden: User \"u-1\" cannot list resource \"deployments\""
        ));
        assert!(!is_forbidden(
            "The connection to the server 127.0.0.1:6443 was refused"
        ));
    }

    #[test]
    fn builds_kubectl_arguments_for_a_workload() {
        let workload = Workload {
            labels: Default::default(),
            claims: Vec::new(),
            kind: WorkloadKind::StatefulSet,
            namespace: "ossa-soc-misp".into(),
            name: "misp".into(),
            ready: 1,
            image: None,
            container: None,
            port: None,
            created: None,
            release: None,
            desired: 1,
        };
        assert_eq!(
            kubectl_args("prod", &workload, &["rollout", "restart"]),
            vec![
                "--context",
                "prod",
                "--namespace",
                "ossa-soc-misp",
                "rollout",
                "restart",
                "statefulset/misp"
            ]
        );
    }

    #[test]
    fn skips_kubectl_log_lines_in_errors() {
        let stderr = "E1218 10:41:49.954314   35176 memcache.go:381] \"Couldn't get current server API group list\"\nThe connection to the server 127.0.0.1:45369 was refused - did you specify the right host or port?\n";
        assert_eq!(
            error_message(stderr),
            "The connection to the server 127.0.0.1:45369 was refused - did you specify the right host or port?"
        );
        assert_eq!(error_message("  \n"), "command failed");
        assert_eq!(
            unreachable_hint(
                "kind-demo",
                "The connection to the server 127.0.0.1:1 was refused"
            ),
            Some("Is the kind cluster running? Start its demo-control-plane container".to_string())
        );
        assert_eq!(unreachable_hint("prod", "was refused"), None);
    }

    fn project(name: &str, files: &[(&str, &str)]) -> PathBuf {
        let root =
            std::env::temp_dir().join(format!("atelier-probes-{name}-{}", std::process::id()));
        for (path, text) in files {
            let path = root.join(path);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        }
        root
    }

    const KUBECONFIG: &str = "apiVersion: v1\nkind: Config\ncurrent-context: vm\nclusters:\n- name: vm\n  cluster:\n    server: https://192.0.2.1:6443\ncontexts:\n- name: vm\n  context: {cluster: vm, user: vm}\nusers:\n- name: vm\n  user:\n    client-certificate-data: YQ==\n    client-key-data: YQ==\n";

    #[test]
    fn finds_the_kubeconfig_of_the_project() {
        let root = project(
            "kubeconfig",
            &[(".kube/vm.yaml", KUBECONFIG), (".kube/notes.yaml", "a: 1")],
        );
        assert_eq!(project_kubeconfig(&root), Some(root.join(".kube/vm.yaml")));
        // Two clusters: choosing one would be a guess.
        std::fs::write(root.join("kubeconfig.yaml"), KUBECONFIG).unwrap();
        assert_eq!(project_kubeconfig(&root), None);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn refuses_a_kubeconfig_that_runs_commands_or_reads_files() {
        for (index, user) in [
            "exec: {command: sh}",
            "auth-provider: {name: gcp}",
            "tokenFile: /home/me/.ssh/id_ed25519",
            "<<: {exec: {command: sh}}",
        ]
        .into_iter()
        .enumerate()
        {
            let text = KUBECONFIG.replace("client-key-data: YQ==", user);
            let root = project(&format!("unsafe-{index}"), &[(".kube/config", &text)]);
            assert_eq!(project_kubeconfig(&root), None, "{user}");
            std::fs::remove_dir_all(root).unwrap();
        }
    }

    #[test]
    fn finds_charts_in_subfolders_but_not_their_dependencies() {
        let root = project(
            "charts",
            &[
                ("charts/shop/Chart.yaml", "name: shop"),
                ("charts/shop/charts/redis/Chart.yaml", "name: redis"),
                ("deploy/helm/api/Chart.yaml", "name: api"),
                (".cache/old/Chart.yaml", "name: old"),
            ],
        );
        assert_eq!(
            chart_dirs(&root, 3),
            [
                PathBuf::from("charts/shop"),
                PathBuf::from("deploy/helm/api")
            ]
        );
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn reads_the_images_of_charts_in_subfolders() {
        let root = project(
            "chart-images",
            &[
                ("chart/Chart.yaml", "name: shop"),
                ("chart/values.yaml", "image:\n  repository: acme/shop\n"),
                ("deploy/api/Chart.yaml", "name: api"),
                ("deploy/api/values.yaml", "image:\n  repository: \"\"\n"),
            ],
        );
        assert_eq!(chart_images(&root), ["acme/shop"]);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn says_when_no_context_is_selected() {
        let unreachable = "Error: kubernetes cluster unreachable: Get \"http://localhost:8080/version\": dial tcp [::1]:8080: connect: connection refused";
        assert!(helm_error(unreachable).starts_with("No Kubernetes context"));
        let other =
            "Error: Kubernetes cluster unreachable: Get \"https://127.0.0.1:44259/version\"";
        assert_eq!(helm_error(other), other);
    }

    #[test]
    fn quotes_for_the_shell() {
        assert_eq!(shell_quote("web-1"), "web-1");
        assert_eq!(shell_quote("it's"), r"'it'\''s'");
    }
}
