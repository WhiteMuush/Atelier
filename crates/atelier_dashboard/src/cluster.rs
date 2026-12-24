//! What a cluster has and what its applications take of it: nodes, pods, requests, limits, and
//! the use that metrics-server measures. Nothing here changes the cluster.

use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    path::Path,
    time::Duration,
};

use anyhow::Result;
use chrono::{DateTime, Utc};
use gpui::BackgroundExecutor;
use serde_json::Value;

use crate::{
    kube_network::{list, string_map, text},
    probes,
};

/// Every pod of a large cluster takes longer to list than the workloads alone.
const TIMEOUT: Duration = Duration::from_secs(30);

const OBJECTS: &str = "deployments.apps,statefulsets.apps,daemonsets.apps,jobs.batch,cronjobs.batch,services,persistentvolumeclaims";
const POLICIES: &str = "networkpolicies.networking.k8s.io,poddisruptionbudgets.policy,horizontalpodautoscalers.autoscaling";
const METRICS: &str = "/apis/metrics.k8s.io/v1beta1";

/// CPU in thousandths of a core, memory in bytes.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Amounts {
    pub cpu: u64,
    pub memory: u64,
}

impl std::ops::AddAssign for Amounts {
    fn add_assign(&mut self, other: Self) {
        self.cpu += other.cpu;
        self.memory += other.memory;
    }
}

impl Amounts {
    fn largest(self, other: Self) -> Self {
        Self {
            cpu: self.cpu.max(other.cpu),
            memory: self.memory.max(other.memory),
        }
    }
}

/// What a container asks for, or is limited to. None: not said.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Bounds {
    pub cpu: Option<u64>,
    pub memory: Option<u64>,
}

impl Bounds {
    fn amounts(self) -> Amounts {
        Amounts {
            cpu: self.cpu.unwrap_or_default(),
            memory: self.memory.unwrap_or_default(),
        }
    }
}

#[derive(Clone, Debug, Default)]
pub struct Cluster {
    pub context: String,
    /// The only namespace that could be read, when the cluster refuses the others.
    pub only_namespace: Option<String>,
    pub nodes: Vec<Node>,
    pub apps: Vec<App>,
    pub volumes: Vec<Volume>,
    /// Namespaces with at least one NetworkPolicy. None when they cannot be read.
    pub isolated: Option<BTreeSet<String>>,
    /// metrics-server answered.
    pub measured: bool,
    /// What the cluster did not let read, for the reader to know what is missing here.
    pub unread: Vec<&'static str>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Node {
    pub name: String,
    pub roles: Vec<String>,
    pub version: String,
    pub ready: bool,
    /// Closed to new pods (`kubectl cordon`).
    pub cordoned: bool,
    /// Only takes the pods that tolerate it, as most control planes.
    pub tainted: bool,
    /// The conditions that should be false and are not, such as `DiskPressure`.
    pub pressures: Vec<String>,
    pub allocatable: Amounts,
    pub requested: Amounts,
    pub used: Option<Amounts>,
    pub pods: usize,
    pub pod_capacity: usize,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum AppKind {
    #[default]
    Deployment,
    StatefulSet,
    DaemonSet,
    CronJob,
    Job,
    /// A pod on its own, or one that a controller Atelier does not know made.
    Pod,
}

impl AppKind {
    fn from_kind(kind: &str) -> Option<Self> {
        Some(match kind {
            "Deployment" => Self::Deployment,
            "StatefulSet" => Self::StatefulSet,
            "DaemonSet" => Self::DaemonSet,
            "CronJob" => Self::CronJob,
            "Job" => Self::Job,
            _ => return None,
        })
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Deployment => "Deployment",
            Self::StatefulSet => "StatefulSet",
            Self::DaemonSet => "DaemonSet",
            Self::CronJob => "CronJob",
            Self::Job => "Job",
            Self::Pod => "Pod",
        }
    }

    pub fn resource(self) -> &'static str {
        match self {
            Self::Deployment => "deployment",
            Self::StatefulSet => "statefulset",
            Self::DaemonSet => "daemonset",
            Self::CronJob => "cronjob",
            Self::Job => "job",
            Self::Pod => "pod",
        }
    }

    /// It is meant to run all the time.
    pub fn is_service(self) -> bool {
        !matches!(self, Self::CronJob | Self::Job)
    }
}

/// What runs under one name: a workload and its pods.
#[derive(Clone, Debug, Default)]
pub struct App {
    pub kind: AppKind,
    pub namespace: String,
    pub name: String,
    pub ready: usize,
    pub desired: usize,
    /// The Helm release that installed it.
    pub release: Option<String>,
    pub spec: PodSpec,
    pub pods: Vec<Pod>,
    /// A service sends it traffic.
    pub exposed: bool,
    pub budget: Option<Budget>,
    pub scaler: Option<Scaler>,
    /// Why its last job failed.
    pub job_failure: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Budget {
    /// Every pod is healthy, and yet none may be moved: a node cannot be drained.
    pub blocks_drains: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Scaler {
    pub max: usize,
    pub current: usize,
    /// It follows the share of the requested CPU or memory in use.
    pub follows_cpu: bool,
    pub follows_memory: bool,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct PodSpec {
    pub containers: Vec<Container>,
    /// `hostNetwork`, `hostPID` and `hostIPC`, when on.
    pub host_access: Vec<&'static str>,
    pub host_paths: Vec<String>,
    pub claims: Vec<String>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Container {
    pub name: String,
    pub image: String,
    pub requests: Bounds,
    pub limits: Bounds,
    pub readiness_probe: bool,
    pub privileged: bool,
    /// Nothing stops it from running as root. The image can still choose another user.
    pub may_be_root: bool,
    pub added_capabilities: Vec<String>,
    /// What it lacks of the "restricted" Pod Security Standard, apart from the user.
    pub not_restricted: Vec<&'static str>,
    /// Names of the variables that look like a secret and hold their value in clear.
    /// The values are never kept.
    pub clear_secrets: Vec<String>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Pod {
    pub name: String,
    pub node: String,
    /// What `kubectl get pods` shows: `Running`, `CrashLoopBackOff`, `Pending`…
    pub state: String,
    pub ready: bool,
    pub finished: bool,
    pub restarts: u64,
    /// Why no node takes it.
    pub unschedulable: Option<String>,
    pub requested: Amounts,
    pub used: Option<Amounts>,
    pub containers: Vec<PodContainer>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct PodContainer {
    pub name: String,
    pub requests: Bounds,
    pub limits: Bounds,
    pub used: Option<Amounts>,
    /// Why it waits, such as `ImagePullBackOff`, and what the cluster says of it.
    pub waiting: Option<(String, String)>,
    /// The reason and the time of its last stop.
    pub last_stop: Option<(String, DateTime<Utc>)>,
    pub restarts: u64,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Volume {
    pub namespace: String,
    pub name: String,
    pub size: String,
    /// A pod or a workload mounts it.
    pub mounted: bool,
}

impl App {
    /// `deployment/api`, for kubectl. A pod made by an unknown controller is reached by its own name.
    pub fn target(&self) -> String {
        let name = match (self.kind, self.pods.first()) {
            (AppKind::Pod, Some(pod)) => &pod.name,
            _ => &self.name,
        };
        format!("{}/{name}", self.kind.resource())
    }

    pub fn requested(&self) -> Amounts {
        sum(self.running().map(|pod| pod.requested))
    }

    /// None when a pod that runs has no measure: a partial sum would look like a low use.
    pub fn used(&self) -> Option<Amounts> {
        let mut total = Amounts::default();
        let mut measured = false;
        for pod in self.running() {
            total += pod.used?;
            measured = true;
        }
        measured.then_some(total)
    }

    pub fn running(&self) -> impl Iterator<Item = &Pod> {
        self.pods.iter().filter(|pod| !pod.finished)
    }

    pub fn restarts(&self) -> u64 {
        self.running().map(|pod| pod.restarts).sum()
    }

    pub fn is_healthy(&self) -> bool {
        self.ready >= self.desired && self.job_failure.is_none()
    }

    /// Part of Kubernetes or of the platform, not of what the project deploys.
    pub fn is_system(&self) -> bool {
        is_system_namespace(&self.namespace)
    }
}

pub fn is_system_namespace(namespace: &str) -> bool {
    const PREFIXES: [&str; 6] = ["kube-", "openshift-", "cattle-", "gke-", "gmp-", "calico-"];
    const NAMES: [&str; 3] = ["tigera-operator", "local-path-storage", "openshift"];
    NAMES.contains(&namespace) || PREFIXES.iter().any(|prefix| namespace.starts_with(prefix))
}

pub fn sum(amounts: impl Iterator<Item = Amounts>) -> Amounts {
    amounts.fold(Amounts::default(), |mut total, amounts| {
        total += amounts;
        total
    })
}

impl Cluster {
    pub fn knows_policies(&self) -> bool {
        self.isolated.is_some()
    }

    pub fn allocatable(&self) -> Amounts {
        sum(self.nodes.iter().map(|node| node.allocatable))
    }

    pub fn requested(&self) -> Amounts {
        sum(self.nodes.iter().map(|node| node.requested))
    }

    pub fn used(&self) -> Option<Amounts> {
        let measured: Option<Vec<Amounts>> = self.nodes.iter().map(|node| node.used).collect();
        measured
            .filter(|measured| !measured.is_empty())
            .map(|measured| sum(measured.into_iter()))
    }

    pub fn app(&self, kind: &str, namespace: &str, name: &str) -> Option<&App> {
        self.apps.iter().find(|app| {
            app.kind.resource() == kind && app.namespace == namespace && app.name == name
        })
    }
}

/// `250m`, `1.5 CPU`.
pub fn cpu_text(millicores: u64) -> String {
    if millicores < 1000 {
        format!("{millicores}m")
    } else {
        format!("{} CPU", one_decimal(millicores as f64 / 1000.))
    }
}

/// `210 Mi`, `1.5 Gi`, as Kubernetes manifests count.
pub fn memory_text(bytes: u64) -> String {
    const UNITS: [&str; 5] = ["B", "Ki", "Mi", "Gi", "Ti"];
    let mut value = bytes as f64;
    let mut unit = 0;
    while value >= 1024. && unit + 1 < UNITS.len() {
        value /= 1024.;
        unit += 1;
    }
    format!("{} {}", one_decimal(value), UNITS[unit])
}

fn one_decimal(value: f64) -> String {
    let text = if value < 10. {
        format!("{value:.1}")
    } else {
        format!("{value:.0}")
    };
    text.strip_suffix(".0").map_or(text.clone(), String::from)
}

/// A Kubernetes quantity: `100m`, `1.5`, `128Mi`, `1e3`, `250000000n`.
fn quantity(text: &str) -> Option<f64> {
    let text = text.trim();
    let mut end = text
        .find(|c: char| !(c.is_ascii_digit() || matches!(c, '.' | '-' | '+')))
        .unwrap_or(text.len());
    // `1e3` is an exponent, `1E` is a unit.
    let exponent = text[end..].strip_prefix(['e', 'E']).unwrap_or_default();
    if !exponent.is_empty() && exponent.parse::<i32>().is_ok() {
        end = text.len();
    }
    let number: f64 = text[..end].parse().ok()?;
    let factor = match &text[end..] {
        "n" => 1e-9,
        "u" => 1e-6,
        "m" => 1e-3,
        "" => 1.,
        "k" => 1e3,
        "M" => 1e6,
        "G" => 1e9,
        "T" => 1e12,
        "P" => 1e15,
        "E" => 1e18,
        "Ki" => 1024.,
        "Mi" => 1024f64.powi(2),
        "Gi" => 1024f64.powi(3),
        "Ti" => 1024f64.powi(4),
        "Pi" => 1024f64.powi(5),
        "Ei" => 1024f64.powi(6),
        _ => return None,
    };
    Some(number * factor).filter(|value| *value >= 0.)
}

fn cpu(value: Option<&Value>) -> Option<u64> {
    // Rounded up as Kubernetes does, but not for what binary fractions add to a whole number.
    Some((quantity_of(value?)? * 1000. - 1e-6).ceil() as u64)
}

fn memory(value: Option<&Value>) -> Option<u64> {
    Some(quantity_of(value?)?.round() as u64)
}

fn quantity_of(value: &Value) -> Option<f64> {
    value
        .as_str()
        .map_or_else(|| value.as_f64(), |text| quantity(text))
}

fn bounds(value: Option<&Value>) -> Bounds {
    Bounds {
        cpu: cpu(value.and_then(|value| value.get("cpu"))),
        memory: memory(value.and_then(|value| value.get("memory"))),
    }
}

fn amounts(value: Option<&Value>) -> Amounts {
    bounds(value).amounts()
}

fn flag(value: &Value, pointer: &str) -> bool {
    value
        .pointer(pointer)
        .and_then(Value::as_bool)
        .unwrap_or_default()
}

fn number(value: &Value, pointer: &str) -> Option<u64> {
    value.pointer(pointer)?.as_u64()
}

fn time(value: &Value, pointer: &str) -> Option<DateTime<Utc>> {
    let time = value.pointer(pointer)?.as_str()?;
    Some(DateTime::parse_from_rfc3339(time).ok()?.with_timezone(&Utc))
}

fn condition<'a>(item: &'a Value, kind: &str) -> Option<&'a Value> {
    list(item, "/status/conditions")
        .iter()
        .find(|condition| text(condition, "/type") == kind)
}

/// Requests, with what Kubernetes takes from the limits when they are not said.
fn requests_and_limits(container: &Value) -> (Bounds, Bounds) {
    let limits = bounds(container.pointer("/resources/limits"));
    let requests = bounds(container.pointer("/resources/requests"));
    let requests = Bounds {
        cpu: requests.cpu.or(limits.cpu),
        memory: requests.memory.or(limits.memory),
    };
    (requests, limits)
}

/// What the scheduler counts for a pod: its containers and sidecars together, or the largest of
/// the containers that run before them.
fn pod_requests(spec: &Value) -> Amounts {
    let requested = |container: &Value| requests_and_limits(container).0.amounts();
    let mut sidecars = Amounts::default();
    let mut before = Amounts::default();
    for container in list(spec, "/initContainers") {
        if text(container, "/restartPolicy") == "Always" {
            sidecars += requested(container);
            before = before.largest(sidecars);
        } else {
            let mut alone = requested(container);
            alone += sidecars;
            before = before.largest(alone);
        }
    }
    let mut total = sum(list(spec, "/containers").iter().map(requested));
    total += sidecars;
    let mut total = total.largest(before);
    total += amounts(spec.get("overhead"));
    total
}

/// Whether a variable holds a secret in clear, from its name or from a password in a URL.
fn holds_secret(name: &str, value: &str) -> bool {
    const ENDINGS: [&str; 8] = [
        "PASSWORD",
        "PASSWD",
        "_PASS",
        "SECRET",
        "TOKEN",
        "APIKEY",
        "API_KEY",
        "SECRET_KEY",
    ];
    const KEYS: [&str; 2] = ["ACCESS_KEY", "PRIVATE_KEY"];
    // `$(NAME)` takes the value of another variable.
    if value.is_empty() || value.starts_with("$(") {
        return false;
    }
    let name = name.to_uppercase();
    let password_in_url = value
        .split_once("://")
        .and_then(|(_, rest)| rest.split('/').next()?.rsplit_once('@'))
        .and_then(|(credentials, _)| credentials.split_once(':'))
        .is_some_and(|(_, password)| !password.is_empty() && !password.starts_with("$("));
    password_in_url
        || ENDINGS
            .iter()
            .chain(&KEYS)
            .any(|ending| name.ends_with(ending))
}

fn container(container: &Value, pod_spec: &Value) -> Container {
    let own = container.get("securityContext").unwrap_or(&Value::Null);
    let pod = pod_spec.get("securityContext").unwrap_or(&Value::Null);
    let setting = |name: &str| own.get(name).or_else(|| pod.get(name));
    let user = setting("runAsUser").and_then(Value::as_u64);
    let non_root = setting("runAsNonRoot").and_then(Value::as_bool);
    let names = |pointer: &str| -> Vec<String> {
        list(own, pointer)
            .iter()
            .filter_map(|name| Some(name.as_str()?.to_uppercase()))
            .collect()
    };
    let profile = setting("seccompProfile").map(|profile| text(profile, "/type"));
    let mut not_restricted = Vec::new();
    if own
        .get("allowPrivilegeEscalation")
        .and_then(Value::as_bool)
        .unwrap_or(true)
    {
        not_restricted.push("allowPrivilegeEscalation: false");
    }
    if !names("/capabilities/drop").iter().any(|name| name == "ALL") {
        not_restricted.push("capabilities.drop: [ALL]");
    }
    if !matches!(
        profile.as_deref(),
        Some("RuntimeDefault") | Some("Localhost")
    ) {
        not_restricted.push("seccompProfile: RuntimeDefault");
    }
    let (requests, limits) = requests_and_limits(container);
    Container {
        name: text(container, "/name"),
        image: text(container, "/image"),
        requests,
        limits,
        readiness_probe: container.get("readinessProbe").is_some(),
        privileged: flag(own, "/privileged"),
        may_be_root: match (user, non_root) {
            (Some(user), _) => user == 0,
            (None, non_root) => non_root != Some(true),
        },
        added_capabilities: names("/capabilities/add"),
        not_restricted,
        clear_secrets: list(container, "/env")
            .iter()
            .map(|variable| (text(variable, "/name"), text(variable, "/value")))
            .filter(|(name, value)| holds_secret(name, value))
            .map(|(name, _)| name)
            .collect(),
    }
}

fn pod_spec(spec: &Value) -> PodSpec {
    let named = |pointer: &str| -> Vec<String> {
        list(spec, "/volumes")
            .iter()
            .map(|volume| text(volume, pointer))
            .filter(|name| !name.is_empty())
            .collect()
    };
    PodSpec {
        containers: list(spec, "/containers")
            .iter()
            .map(|value| container(value, spec))
            .collect(),
        host_access: ["hostNetwork", "hostPID", "hostIPC"]
            .into_iter()
            .filter(|name| spec.get(*name).and_then(Value::as_bool) == Some(true))
            .collect(),
        host_paths: named("/hostPath/path"),
        claims: named("/persistentVolumeClaim/claimName"),
    }
}

/// What `kubectl get pods` puts in its STATUS column.
fn pod_state(item: &Value, waiting: Option<&str>) -> String {
    if item.pointer("/metadata/deletionTimestamp").is_some() {
        return "Terminating".into();
    }
    let reason = text(item, "/status/reason");
    match waiting {
        Some(waiting) => waiting.to_string(),
        None if !reason.is_empty() => reason,
        None => text(item, "/status/phase"),
    }
}

fn pod(item: &Value, metrics: &Metrics) -> Pod {
    let measured = metrics.get(&place(item));
    let spec = item.get("spec").unwrap_or(&Value::Null);
    let statuses = list(item, "/status/containerStatuses");
    let containers: Vec<PodContainer> = list(spec, "/containers")
        .iter()
        .map(|container| {
            let name = text(container, "/name");
            let (requests, limits) = requests_and_limits(container);
            let status = statuses
                .iter()
                .find(|status| text(status, "/name") == name)
                .unwrap_or(&Value::Null);
            let waiting = text(status, "/state/waiting/reason");
            let stop = ["/state/terminated", "/lastState/terminated"]
                .into_iter()
                .find_map(|pointer| status.pointer(pointer));
            PodContainer {
                requests,
                limits,
                used: measured.and_then(|measured| measured.get(&name).copied()),
                waiting: (!waiting.is_empty())
                    .then(|| (waiting, text(status, "/state/waiting/message"))),
                last_stop: stop
                    .and_then(|stop| Some((text(stop, "/reason"), time(stop, "/finishedAt")?))),
                restarts: number(status, "/restartCount").unwrap_or_default(),
                name,
            }
        })
        .collect();
    // A container that is only starting says nothing worth reading.
    let waiting = containers
        .iter()
        .filter_map(|container| Some(container.waiting.as_ref()?.0.as_str()))
        .find(|reason| !matches!(*reason, "ContainerCreating" | "PodInitializing"));
    let phase = text(item, "/status/phase");
    let used = containers
        .iter()
        .map(|container| container.used)
        .collect::<Option<Vec<_>>>()
        .map(|used| sum(used.into_iter()));
    Pod {
        node: text(item, "/spec/nodeName"),
        state: pod_state(item, waiting),
        ready: condition(item, "Ready").is_some_and(|ready| text(ready, "/status") == "True"),
        finished: matches!(phase.as_str(), "Succeeded" | "Failed"),
        restarts: containers.iter().map(|container| container.restarts).sum(),
        unschedulable: condition(item, "PodScheduled")
            .filter(|scheduled| text(scheduled, "/reason") == "Unschedulable")
            .map(|scheduled| text(scheduled, "/message")),
        requested: pod_requests(spec),
        used: used.filter(|_| measured.is_some()),
        containers,
        name: text(item, "/metadata/name"),
    }
}

fn node(item: &Value) -> Node {
    const ROLE: &str = "node-role.kubernetes.io/";
    let is = |condition: &Value, status: &str| text(condition, "/status") == status;
    Node {
        name: text(item, "/metadata/name"),
        roles: string_map(item.pointer("/metadata/labels"))
            .into_keys()
            .filter_map(|label| Some(label.strip_prefix(ROLE)?.to_string()))
            .filter(|role| !role.is_empty())
            .collect(),
        version: text(item, "/status/nodeInfo/kubeletVersion"),
        ready: condition(item, "Ready").is_some_and(|ready| is(ready, "True")),
        cordoned: flag(item, "/spec/unschedulable"),
        tainted: list(item, "/spec/taints")
            .iter()
            .any(|taint| matches!(text(taint, "/effect").as_str(), "NoSchedule" | "NoExecute")),
        pressures: list(item, "/status/conditions")
            .iter()
            .filter(|condition| text(condition, "/type").ends_with("Pressure"))
            .filter(|condition| is(condition, "True"))
            .map(|condition| text(condition, "/type"))
            .collect(),
        allocatable: amounts(item.pointer("/status/allocatable")),
        pod_capacity: item
            .pointer("/status/allocatable/pods")
            .and_then(quantity_of)
            .unwrap_or_default() as usize,
        ..Node::default()
    }
}

/// The answers of the cluster, each one with its own fate: a user can be refused the nodes and
/// still read the pods.
#[derive(Default)]
struct Answers {
    only_namespace: Option<String>,
    pods: Option<Value>,
    nodes: Option<Value>,
    objects: Option<Value>,
    policies: Option<Value>,
    pod_metrics: Option<Value>,
    node_metrics: Option<Value>,
}

/// A kubectl list has `items`, a Rancher collection has `data`.
fn items(value: &Option<Value>) -> &[Value] {
    let Some(value) = value else {
        return &[];
    };
    let items = list(value, "/items");
    if items.is_empty() {
        list(value, "/data")
    } else {
        items
    }
}

type AppKey = (AppKind, String, String);

/// The workload a pod or a job belongs to, and its kind as the cluster names it.
fn owner(item: &Value) -> Option<(String, String)> {
    let owner = list(item, "/metadata/ownerReferences")
        .iter()
        .find(|owner| flag(owner, "/controller"))?;
    let (kind, name) = (text(owner, "/kind"), text(owner, "/name"));
    if kind != "ReplicaSet" {
        return Some((kind, name));
    }
    // A deployment names its replica sets after itself and the hash of the pod template.
    let hash = text(item, "/metadata/labels/pod-template-hash");
    match name.strip_suffix(&format!("-{hash}")) {
        Some(deployment) if !hash.is_empty() => Some(("Deployment".into(), deployment.into())),
        _ => Some((kind, name)),
    }
}

type Metrics = HashMap<(String, String), HashMap<String, Amounts>>;

fn pod_metrics(answer: &Option<Value>) -> Metrics {
    items(answer)
        .iter()
        .map(|item| {
            let containers = list(item, "/containers")
                .iter()
                .map(|container| (text(container, "/name"), amounts(container.get("usage"))))
                .collect();
            (place(item), containers)
        })
        .collect()
}

/// `(namespace, name)`.
fn place(item: &Value) -> (String, String) {
    (
        text(item, "/metadata/namespace"),
        text(item, "/metadata/name"),
    )
}

/// The applications while they are put together, from the workloads, then their pods, then what
/// surrounds them.
#[derive(Default)]
struct Apps {
    apps: BTreeMap<AppKey, App>,
    /// The labels of the pods of each one, which services and policies select.
    labels: HashMap<AppKey, BTreeMap<String, String>>,
    /// The scheduled job each job was made by.
    cron_job_of: HashMap<(String, String), String>,
}

impl Apps {
    fn add_workloads(&mut self, objects: &[Value]) {
        let mut last_jobs: BTreeMap<(String, String), (Option<DateTime<Utc>>, Option<String>)> =
            BTreeMap::new();
        for item in objects {
            let Some(kind) = AppKind::from_kind(&text(item, "/kind")) else {
                continue;
            };
            let (namespace, name) = place(item);
            let failure = condition(item, "Failed")
                .filter(|failed| kind == AppKind::Job && text(failed, "/status") == "True")
                .map(|failed| text(failed, "/reason"));
            if kind == AppKind::Job
                && let Some((_, cron_job)) = owner(item).filter(|(kind, _)| kind == "CronJob")
            {
                // Its jobs come and go: only the last one tells how it does.
                let started = time(item, "/status/startTime");
                let last = last_jobs
                    .entry((namespace.clone(), cron_job.clone()))
                    .or_default();
                if started >= last.0 {
                    *last = (started, failure);
                }
                self.cron_job_of.insert((namespace, name), cron_job);
                continue;
            }
            self.apps.insert(
                (kind, namespace, name),
                App {
                    job_failure: failure,
                    ..workload(kind, item)
                },
            );
        }
        for ((namespace, name), (_, failure)) in last_jobs {
            if let Some(app) = self.apps.get_mut(&(AppKind::CronJob, namespace, name)) {
                app.job_failure = failure;
            }
        }
    }

    /// The application a pod belongs to.
    fn key_of(&self, item: &Value) -> AppKey {
        let (namespace, name) = place(item);
        let Some((owner_kind, owner_name)) = owner(item) else {
            return (AppKind::Pod, namespace, name);
        };
        match AppKind::from_kind(&owner_kind) {
            Some(AppKind::Job) => {
                let job = (namespace, owner_name);
                match self.cron_job_of.get(&job) {
                    Some(cron_job) => (AppKind::CronJob, job.0, cron_job.clone()),
                    None => (AppKind::Job, job.0, job.1),
                }
            }
            Some(kind) => (kind, namespace, owner_name),
            // A static pod belongs to its node, which is not a name to look it up by.
            None if owner_kind == "Node" => (AppKind::Pod, namespace, name),
            None => (AppKind::Pod, namespace, owner_name),
        }
    }

    fn add_pod(&mut self, item: &Value, pod: Pod) {
        let key = self.key_of(item);
        self.labels
            .entry(key.clone())
            .or_insert_with(|| string_map(item.pointer("/metadata/labels")));
        let known = self.apps.contains_key(&key);
        let app = self.apps.entry(key.clone()).or_insert_with(|| App {
            kind: key.0,
            namespace: key.1,
            name: key.2,
            spec: pod_spec(item.get("spec").unwrap_or(&Value::Null)),
            ..App::default()
        });
        // Without its workload, only the pods say how it does.
        if (!known || app.kind == AppKind::Pod) && !pod.finished {
            app.desired += 1;
            app.ready += usize::from(pod.ready);
        }
        app.pods.push(pod);
    }

    /// A LimitRange fills in what the workload does not say: the pods tell what really applies.
    fn complete_bounds(&mut self) {
        for app in self.apps.values_mut() {
            app.pods.sort_by(|left, right| left.name.cmp(&right.name));
            for container in &mut app.spec.containers {
                let real = app
                    .pods
                    .iter()
                    .filter(|pod| !pod.finished)
                    .flat_map(|pod| &pod.containers)
                    .find(|real| real.name == container.name);
                if let Some(real) = real {
                    container.requests = real.requests;
                    container.limits = real.limits;
                }
            }
        }
    }

    /// The applications of a namespace whose pods have the labels of `selector`.
    fn selected(
        &mut self,
        namespace: &str,
        selector: BTreeMap<String, String>,
    ) -> impl Iterator<Item = &mut App> {
        let labels = &self.labels;
        self.apps.iter_mut().filter_map(move |(key, app)| {
            // An empty selector means something else for each kind of object.
            let selected = !selector.is_empty()
                && app.namespace == namespace
                && labels.get(key).is_some_and(|labels| {
                    selector
                        .iter()
                        .all(|(name, value)| labels.get(name) == Some(value))
                });
            selected.then_some(app)
        })
    }

    fn add_budget(&mut self, item: &Value) {
        let count = |pointer: &str| number(item, pointer).unwrap_or_default();
        let expected = count("/status/expectedPods");
        let budget = Budget {
            blocks_drains: expected > 0
                && count("/status/disruptionsAllowed") == 0
                && count("/status/currentHealthy") >= expected,
        };
        let (namespace, _) = place(item);
        let selector = string_map(item.pointer("/spec/selector/matchLabels"));
        for app in self.selected(&namespace, selector) {
            app.budget = Some(budget);
        }
    }

    fn add_scaler(&mut self, item: &Value) {
        let Some(kind) = AppKind::from_kind(&text(item, "/spec/scaleTargetRef/kind")) else {
            return;
        };
        let follows = |resource: &str| {
            list(item, "/spec/metrics").iter().any(|metric| {
                text(metric, "/resource/name") == resource
                    && text(metric, "/resource/target/type") == "Utilization"
            })
        };
        let count = |pointer: &str| number(item, pointer).unwrap_or_default() as usize;
        let (namespace, _) = place(item);
        let name = text(item, "/spec/scaleTargetRef/name");
        if let Some(app) = self.apps.get_mut(&(kind, namespace, name)) {
            app.scaler = Some(Scaler {
                max: count("/spec/maxReplicas"),
                current: count("/status/currentReplicas"),
                follows_cpu: follows("cpu"),
                follows_memory: follows("memory"),
            });
        }
    }
}

fn workload(kind: AppKind, item: &Value) -> App {
    let (namespace, name) = place(item);
    let count = |pointer: &str| number(item, pointer).unwrap_or_default() as usize;
    let (ready, desired) = match kind {
        AppKind::DaemonSet => (
            count("/status/numberReady"),
            count("/status/desiredNumberScheduled"),
        ),
        AppKind::Deployment | AppKind::StatefulSet => (
            count("/status/readyReplicas"),
            number(item, "/spec/replicas").unwrap_or(1) as usize,
        ),
        AppKind::CronJob | AppKind::Job | AppKind::Pod => (0, 0),
    };
    let template = match kind {
        AppKind::CronJob => "/spec/jobTemplate/spec/template/spec",
        _ => "/spec/template/spec",
    };
    let mut spec = pod_spec(item.pointer(template).unwrap_or(&Value::Null));
    spec.claims.extend(
        list(item, "/spec/volumeClaimTemplates")
            .iter()
            .map(|template| format!("{}-{name}-*", text(template, "/metadata/name"))),
    );
    let release = text(item, "/metadata/annotations/meta.helm.sh~1release-name");
    App {
        kind,
        namespace,
        name,
        ready,
        desired,
        release: (!release.is_empty()).then_some(release),
        spec,
        ..App::default()
    }
}

fn assemble(context: &str, answers: &Answers) -> Cluster {
    let metrics = pod_metrics(&answers.pod_metrics);
    let mut nodes: BTreeMap<String, Node> = items(&answers.nodes)
        .iter()
        .map(|item| (text(item, "/metadata/name"), node(item)))
        .collect();
    for item in items(&answers.node_metrics) {
        if let Some(node) = nodes.get_mut(&text(item, "/metadata/name")) {
            node.used = Some(amounts(item.get("usage")));
        }
    }

    let mut apps = Apps::default();
    apps.add_workloads(items(&answers.objects));
    for item in items(&answers.pods) {
        let pod = pod(item, &metrics);
        if !pod.finished
            && let Some(node) = nodes.get_mut(&pod.node)
        {
            node.requested += pod.requested;
            node.pods += 1;
        }
        apps.add_pod(item, pod);
    }
    apps.complete_bounds();

    let mut volumes = Vec::new();
    for item in items(&answers.objects) {
        match text(item, "/kind").as_str() {
            "Service" => {
                let (namespace, _) = place(item);
                let selector = string_map(item.pointer("/spec/selector"));
                for app in apps.selected(&namespace, selector) {
                    app.exposed = true;
                }
            }
            "PersistentVolumeClaim" => volumes.push(volume(item, &apps, answers)),
            _ => {}
        }
    }
    let mut isolated = BTreeSet::new();
    for item in items(&answers.policies) {
        match text(item, "/kind").as_str() {
            "NetworkPolicy" => {
                isolated.insert(text(item, "/metadata/namespace"));
            }
            "PodDisruptionBudget" => apps.add_budget(item),
            "HorizontalPodAutoscaler" => apps.add_scaler(item),
            _ => {}
        }
    }

    let unread = [
        ("pods", answers.pods.is_none()),
        ("nodes", answers.nodes.is_none()),
        ("workloads", answers.objects.is_none()),
        ("policies", answers.policies.is_none()),
    ];
    let mut apps: Vec<App> = apps.apps.into_values().collect();
    apps.sort_by(|left, right| {
        (&left.namespace, &left.name, left.kind).cmp(&(&right.namespace, &right.name, right.kind))
    });
    Cluster {
        context: context.to_string(),
        only_namespace: answers.only_namespace.clone(),
        nodes: nodes.into_values().collect(),
        apps,
        volumes,
        isolated: answers.policies.is_some().then_some(isolated),
        measured: answers.pod_metrics.is_some(),
        unread: unread
            .into_iter()
            .filter_map(|(name, missing)| missing.then_some(name))
            .collect(),
    }
}

fn volume(item: &Value, apps: &Apps, answers: &Answers) -> Volume {
    let (namespace, name) = place(item);
    let by_workload = apps
        .apps
        .values()
        .any(|app| app.namespace == namespace && mounts(&app.spec, &name));
    let by_pod = || {
        items(&answers.pods).iter().any(|pod| {
            text(pod, "/metadata/namespace") == namespace
                && list(pod, "/spec/volumes")
                    .iter()
                    .any(|volume| text(volume, "/persistentVolumeClaim/claimName") == name)
        })
    };
    Volume {
        mounted: by_workload || by_pod(),
        size: text(item, "/status/capacity/storage"),
        namespace,
        name,
    }
}

/// A stateful set names its claims `<template>-<name>-<number>`, kept as `<template>-<name>-*`.
fn mounts(spec: &PodSpec, claim: &str) -> bool {
    spec.claims
        .iter()
        .any(|mounted| match mounted.strip_suffix('*') {
            Some(prefix) => claim.strip_prefix(prefix).is_some_and(|number| {
                !number.is_empty() && number.chars().all(|c| c.is_ascii_digit())
            }),
            None => mounted == claim,
        })
}

/// Reads the whole cluster, or the namespace of the context when it refuses the rest.
pub async fn read(
    executor: &BackgroundExecutor,
    root: &Path,
    context: &str,
    namespace: &str,
) -> Result<Cluster> {
    let kubectl = async |args: Vec<&str>| -> Result<Value> {
        let mut all = vec!["--context", context, "--request-timeout=25s", "get"];
        all.extend(args);
        let output = probes::run_with_timeout(executor, root, "kubectl", &all, TIMEOUT).await?;
        Ok(serde_json::from_str(&output)?)
    };
    let everywhere = kubectl(vec!["pods", "--all-namespaces", "--output", "json"]).await;
    let (pods, only_namespace) = match everywhere {
        Ok(pods) => (pods, None),
        Err(error) if probes::is_forbidden(&format!("{error:#}")) => {
            let pods = kubectl(vec!["pods", "--namespace", namespace, "--output", "json"]).await?;
            (pods, Some(namespace.to_string()))
        }
        Err(error) => return Err(error),
    };
    let scope = match &only_namespace {
        Some(namespace) => vec!["--namespace", namespace.as_str()],
        None => vec!["--all-namespaces"],
    };
    let listed = async |kinds: &'static str| {
        let mut args = vec![kinds, "--output", "json"];
        args.extend(&scope);
        kubectl(args).await
    };
    let pod_metrics = match &only_namespace {
        Some(namespace) => format!("{METRICS}/namespaces/{namespace}/pods"),
        None => format!("{METRICS}/pods"),
    };
    let node_metrics = format!("{METRICS}/nodes");
    let (nodes, objects, policies, pod_metrics, node_metrics) = futures::join!(
        kubectl(vec!["nodes", "--output", "json"]),
        listed(OBJECTS),
        listed(POLICIES),
        kubectl(vec!["--raw", &pod_metrics]),
        kubectl(vec!["--raw", &node_metrics]),
    );
    // Each missing answer is named in `unread` or `measured`, which the window shows.
    let answers = Answers {
        only_namespace: only_namespace.clone(),
        pods: Some(pods),
        nodes: nodes.ok(),
        objects: objects.ok(),
        policies: policies.ok(),
        pod_metrics: pod_metrics.ok(),
        node_metrics: node_metrics.ok(),
    };
    Ok(assemble(context, &answers))
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// A small shop, as `kubectl get --output json` prints it, without the fields nobody reads.
    const OBJECTS: &str = r#"{"items":[
{"kind":"Deployment","metadata":{"name":"web","namespace":"shop","annotations":{"meta.helm.sh/release-name":"shop"}},"spec":{"replicas":2,"template":{"spec":{"containers":[{"name":"web","image":"acme/web:latest"}]}}},"status":{"readyReplicas":2}},
{"kind":"Deployment","metadata":{"name":"payments","namespace":"shop"},"spec":{"replicas":1,"template":{"spec":{"containers":[{"name":"payments","image":"acme/payments:1.4.0","env":[{"name":"STRIPE_SECRET_KEY","value":"abc"},{"name":"MAX_TOKENS","value":"4096"},{"name":"TOKEN","valueFrom":{"secretKeyRef":{"name":"s","key":"t"}}},{"name":"DATABASE_URL","value":"postgres://shop:hunter2@db/shop"},{"name":"CACHE_URL","value":"redis://cache:6379"}]}]}}},"status":{}},
{"kind":"StatefulSet","metadata":{"name":"db","namespace":"shop"},"spec":{"replicas":1,"volumeClaimTemplates":[{"metadata":{"name":"data"}}],"template":{"spec":{"containers":[{"name":"db","image":"postgres:18.1","resources":{"requests":{"cpu":"1","memory":"4Gi"},"limits":{"memory":"4Gi"}},"readinessProbe":{}}]}}},"status":{"readyReplicas":1}},
{"kind":"CronJob","metadata":{"name":"report","namespace":"shop"},"spec":{"jobTemplate":{"spec":{"template":{"spec":{"containers":[{"name":"report","image":"acme/report:1"}]}}}}}},
{"kind":"Job","metadata":{"name":"report-2","namespace":"shop","ownerReferences":[{"controller":true,"kind":"CronJob","name":"report"}]},"status":{"startTime":"2026-12-24T03:00:00Z","conditions":[{"type":"Failed","status":"True","reason":"BackoffLimitExceeded"}]}},
{"kind":"Job","metadata":{"name":"report-1","namespace":"shop","ownerReferences":[{"controller":true,"kind":"CronJob","name":"report"}]},"status":{"startTime":"2026-12-23T03:00:00Z","conditions":[{"type":"Complete","status":"True"}]}},
{"kind":"Service","metadata":{"name":"web","namespace":"shop"},"spec":{"selector":{"app":"web"}}},
{"kind":"Service","metadata":{"name":"elsewhere","namespace":"other"},"spec":{"selector":{"app":"payments"}}},
{"kind":"PersistentVolumeClaim","metadata":{"name":"data-db-0","namespace":"shop"},"status":{"capacity":{"storage":"50Gi"}}},
{"kind":"PersistentVolumeClaim","metadata":{"name":"data-db-old","namespace":"shop"},"status":{"capacity":{"storage":"20Gi"}}}
]}"#;

    const PODS: &str = r#"{"items":[
{"metadata":{"name":"web-5f7-a","namespace":"shop","labels":{"app":"web","pod-template-hash":"5f7"},"ownerReferences":[{"controller":true,"kind":"ReplicaSet","name":"web-5f7"}]},"spec":{"nodeName":"worker-1","containers":[{"name":"web","resources":{"requests":{"cpu":"100m","memory":"128Mi"}}}]},"status":{"phase":"Running","conditions":[{"type":"Ready","status":"True"}]}},
{"metadata":{"name":"web-5f7-b","namespace":"shop","labels":{"app":"web","pod-template-hash":"5f7"},"ownerReferences":[{"controller":true,"kind":"ReplicaSet","name":"web-5f7"}]},"spec":{"nodeName":"worker-1","containers":[{"name":"web","resources":{"requests":{"cpu":"100m","memory":"128Mi"}}}]},"status":{"phase":"Running","conditions":[{"type":"Ready","status":"True"}]}},
{"metadata":{"name":"payments-9c-a","namespace":"shop","labels":{"app":"payments","pod-template-hash":"9c"},"ownerReferences":[{"controller":true,"kind":"ReplicaSet","name":"payments-9c"}]},"spec":{"nodeName":"worker-2","containers":[{"name":"payments"}]},"status":{"phase":"Running","conditions":[{"type":"Ready","status":"False"}],"containerStatuses":[{"name":"payments","restartCount":41,"state":{"waiting":{"reason":"CrashLoopBackOff","message":"back-off"}},"lastState":{"terminated":{"reason":"Error","finishedAt":"2026-12-24T11:55:00Z"}}}]}},
{"metadata":{"name":"db-0","namespace":"shop","labels":{"app":"db"},"ownerReferences":[{"controller":true,"kind":"StatefulSet","name":"db"}]},"spec":{"nodeName":"worker-2","volumes":[{"name":"data","persistentVolumeClaim":{"claimName":"data-db-0"}}],"containers":[{"name":"db","resources":{"requests":{"cpu":"1","memory":"4Gi"},"limits":{"memory":"4Gi"}}}]},"status":{"phase":"Running","conditions":[{"type":"Ready","status":"True"}],"containerStatuses":[{"name":"db","restartCount":1,"state":{"running":{}},"lastState":{"terminated":{"reason":"OOMKilled","finishedAt":"2026-12-24T09:00:00Z"}}}]}},
{"metadata":{"name":"report-1-x","namespace":"shop","ownerReferences":[{"controller":true,"kind":"Job","name":"report-1"}]},"spec":{"nodeName":"worker-2","containers":[{"name":"report","resources":{"requests":{"cpu":"3"}}}]},"status":{"phase":"Succeeded"}},
{"metadata":{"name":"etcd-cp","namespace":"kube-system","ownerReferences":[{"controller":true,"kind":"Node","name":"cp"}]},"spec":{"nodeName":"cp","hostNetwork":true,"containers":[{"name":"etcd","image":"etcd:3"}]},"status":{"phase":"Running","conditions":[{"type":"Ready","status":"True"}]}},
{"metadata":{"name":"search-a","namespace":"shop"},"spec":{"containers":[{"name":"search","image":"search:9","resources":{"limits":{"cpu":"500m","memory":"16Gi"}}}]},"status":{"phase":"Pending","conditions":[{"type":"PodScheduled","status":"False","reason":"Unschedulable","message":"0/3 nodes are available"}]}}
]}"#;

    const NODES: &str = r#"{"items":[
{"metadata":{"name":"cp","labels":{"node-role.kubernetes.io/control-plane":""}},"spec":{"taints":[{"key":"k","effect":"NoSchedule"}]},"status":{"allocatable":{"cpu":"2","memory":"4Gi","pods":"110"},"nodeInfo":{"kubeletVersion":"v1.38.0"},"conditions":[{"type":"Ready","status":"True"}]}},
{"metadata":{"name":"worker-1"},"spec":{},"status":{"allocatable":{"cpu":"4","memory":"8Gi","pods":"110"},"conditions":[{"type":"DiskPressure","status":"True"},{"type":"MemoryPressure","status":"False"},{"type":"Ready","status":"True"}]}},
{"metadata":{"name":"worker-2"},"spec":{"unschedulable":true},"status":{"allocatable":{"cpu":"3920m","memory":"8Gi","pods":"110"},"conditions":[{"type":"Ready","status":"Unknown"}]}}
]}"#;

    const POLICIES: &str = r#"{"items":[
{"kind":"NetworkPolicy","metadata":{"name":"deny","namespace":"shop"},"spec":{"podSelector":{}}},
{"kind":"PodDisruptionBudget","metadata":{"name":"db","namespace":"shop"},"spec":{"selector":{"matchLabels":{"app":"db"}}},"status":{"disruptionsAllowed":0,"currentHealthy":1,"expectedPods":1}},
{"kind":"HorizontalPodAutoscaler","metadata":{"name":"web","namespace":"shop"},"spec":{"maxReplicas":2,"scaleTargetRef":{"kind":"Deployment","name":"web"},"metrics":[{"resource":{"name":"cpu","target":{"type":"Utilization"}}}]},"status":{"currentReplicas":2}}
]}"#;

    const POD_METRICS: &str = r#"{"items":[
{"metadata":{"name":"web-5f7-a","namespace":"shop"},"containers":[{"name":"web","usage":{"cpu":"35000000n","memory":"98304Ki"}}]},
{"metadata":{"name":"db-0","namespace":"shop"},"containers":[{"name":"db","usage":{"cpu":"60m","memory":"342Mi"}}]}
]}"#;

    const NODE_METRICS: &str =
        r#"{"items":[{"metadata":{"name":"worker-1"},"usage":{"cpu":"720m","memory":"3Gi"}}]}"#;

    const MEBI: u64 = 1024 * 1024;

    fn json(text: &str) -> Value {
        serde_json::from_str(text).expect("the sample is JSON")
    }

    /// The whole shop, or what a user without rights on the cluster sees of it.
    pub(crate) fn shop(limited: bool) -> Cluster {
        let refused = |text: &str| (!limited).then(|| json(text));
        assemble(
            "shop-staging",
            &Answers {
                only_namespace: limited.then(|| "shop".to_string()),
                pods: Some(json(PODS)),
                nodes: refused(NODES),
                objects: Some(json(OBJECTS)),
                policies: refused(POLICIES),
                pod_metrics: refused(POD_METRICS),
                node_metrics: refused(NODE_METRICS),
            },
        )
    }

    fn app<'a>(cluster: &'a Cluster, name: &str) -> &'a App {
        cluster
            .apps
            .iter()
            .find(|app| app.name == name)
            .unwrap_or_else(|| panic!("no {name}"))
    }

    #[test]
    fn reads_every_form_of_quantity() {
        assert_eq!(quantity("100m"), Some(0.1));
        assert_eq!(quantity("1.5"), Some(1.5));
        assert_eq!(quantity("128Mi"), Some(134_217_728.));
        assert_eq!(quantity("1G"), Some(1e9));
        assert_eq!(quantity("1e3"), Some(1000.));
        assert_eq!(quantity("1E"), Some(1e18));
        assert_eq!(quantity("12 apples"), None);
        assert_eq!(quantity(""), None);
        let cpu = |text: &str| super::cpu(Some(&Value::from(text)));
        assert_eq!(cpu("60000000n"), Some(60));
        assert_eq!(cpu("60000001n"), Some(61));
        assert_eq!(cpu("2"), Some(2000));
    }

    #[test]
    fn writes_amounts_for_people() {
        assert_eq!(cpu_text(250), "250m");
        assert_eq!(cpu_text(1500), "1.5 CPU");
        assert_eq!(cpu_text(4000), "4 CPU");
        assert_eq!(memory_text(342 * MEBI), "342 Mi");
        assert_eq!(memory_text(1536 * MEBI), "1.5 Gi");
        assert_eq!(memory_text(0), "0 B");
    }

    #[test]
    fn gathers_the_pods_of_each_application() {
        let cluster = shop(false);
        let web = app(&cluster, "web");
        assert_eq!((web.pods.len(), web.ready, web.desired), (2, 2, 2));
        assert_eq!(web.release.as_deref(), Some("shop"));
        assert!(web.exposed);
        // The same labels in another namespace are another application.
        assert!(!app(&cluster, "payments").exposed);
        let requested = web.requested();
        assert_eq!((requested.cpu, requested.memory), (200, 256 * MEBI));
        // One of its two pods has no measure: half a number would mislead.
        assert_eq!(web.used(), None);
        let db = app(&cluster, "db");
        assert_eq!(db.used().map(|used| used.memory), Some(342 * MEBI));
        assert_eq!(db.restarts(), 1);
        assert_eq!(app(&cluster, "payments").pods[0].state, "CrashLoopBackOff");
        assert_eq!(app(&cluster, "etcd-cp").kind, AppKind::Pod);
        assert!(app(&cluster, "etcd-cp").is_system());
        assert_eq!(app(&cluster, "search-a").target(), "pod/search-a");
    }

    #[test]
    fn a_scheduled_job_is_judged_on_its_last_run() {
        let cluster = shop(false);
        let report = app(&cluster, "report");
        assert_eq!(report.job_failure.as_deref(), Some("BackoffLimitExceeded"));
        assert_eq!(report.pods.len(), 1);
        assert!(!cluster.apps.iter().any(|app| app.kind == AppKind::Job));
    }

    #[test]
    fn counts_what_the_nodes_have_and_what_is_taken() {
        let cluster = shop(false);
        let node = |name: &str| {
            cluster
                .nodes
                .iter()
                .find(|node| node.name == name)
                .unwrap_or_else(|| panic!("no {name}"))
        };
        assert_eq!(node("cp").roles, ["control-plane"]);
        assert!(node("cp").tainted && node("cp").ready);
        assert_eq!(node("worker-1").pressures, ["DiskPressure"]);
        assert_eq!(node("worker-1").pods, 2);
        assert!(node("worker-1").used.is_some());
        assert!(node("worker-2").cordoned && !node("worker-2").ready);
        // The pod of the finished job no longer takes anything.
        assert_eq!(node("worker-2").requested.cpu, 1000);
        // Only one node is measured: no total can be given.
        assert_eq!(cluster.used(), None);
        assert_eq!(cluster.allocatable().cpu, 2000 + 4000 + 3920);
    }

    #[test]
    fn counts_the_containers_that_start_before_the_others() {
        let requests = |spec: &str| pod_requests(&json(spec)).cpu;
        let one_large = r#"{"initContainers":[{"resources":{"requests":{"cpu":"2"}}}],
            "containers":[{"resources":{"requests":{"cpu":"500m"}}},{"resources":{"limits":{"cpu":"250m"}}}]}"#;
        assert_eq!(requests(one_large), 2000);
        // A sidecar starts first and stays: it adds to the others.
        let sidecar = r#"{"initContainers":[{"restartPolicy":"Always","resources":{"requests":{"cpu":"100m"}}}],
            "containers":[{"resources":{"requests":{"cpu":"500m"}}}]}"#;
        assert_eq!(requests(sidecar), 600);
    }

    #[test]
    fn finds_the_volumes_that_nothing_mounts() {
        let cluster = shop(false);
        let unused: Vec<&str> = cluster
            .volumes
            .iter()
            .filter(|volume| !volume.mounted)
            .map(|volume| volume.name.as_str())
            .collect();
        assert_eq!(unused, ["data-db-old"]);
    }

    #[test]
    fn names_the_secrets_in_clear_without_their_value() {
        let cluster = shop(false);
        let payments = &app(&cluster, "payments").spec.containers[0];
        assert_eq!(
            payments.clear_secrets,
            ["STRIPE_SECRET_KEY", "DATABASE_URL"]
        );
        assert!(!format!("{cluster:?}").contains("hunter2"));
        assert!(!holds_secret("PASSWORD_FILE", "/run/secrets/password"));
        assert!(!holds_secret(
            "DATABASE_URL",
            "postgres://shop:$(PASSWORD)@db/shop"
        ));
        assert!(!holds_secret("API_TOKEN", "$(OTHER)"));
        assert!(!holds_secret("API_TOKEN", ""));
    }

    #[test]
    fn says_what_a_limited_account_cannot_read() {
        let cluster = shop(true);
        assert_eq!(cluster.only_namespace.as_deref(), Some("shop"));
        assert_eq!(cluster.unread, ["nodes", "policies"]);
        assert!(!cluster.measured && !cluster.knows_policies());
        assert_eq!(app(&cluster, "web").pods.len(), 2);
        assert_eq!(cluster.used(), None);
    }

    #[test]
    fn reads_the_security_of_a_container() {
        let read = |own: &str, pod: &str| {
            super::container(
                &json(&format!(r#"{{"name":"c","securityContext":{own}}}"#)),
                &json(&format!(r#"{{"securityContext":{pod}}}"#)),
            )
        };
        let hardened = read(
            r#"{"allowPrivilegeEscalation":false,"capabilities":{"drop":["ALL"]}}"#,
            r#"{"runAsNonRoot":true,"seccompProfile":{"type":"RuntimeDefault"}}"#,
        );
        assert!(!hardened.may_be_root && hardened.not_restricted.is_empty());
        assert!(read("{}", "{}").may_be_root);
        assert_eq!(read("{}", "{}").not_restricted.len(), 3);
        // The container has the last word on its pod.
        assert!(read(r#"{"runAsUser":0}"#, r#"{"runAsUser":1000}"#).may_be_root);
        assert!(!read(r#"{"runAsUser":1000}"#, "{}").may_be_root);
    }
}
