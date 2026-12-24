//! Kubernetes actions and manifests: pure argument builders and YAML parsing, tested.

use std::path::{Path, PathBuf};

use anyhow::{Context as _, Result, bail};
use chrono::{DateTime, Utc};
use serde::Deserialize;

use crate::{
    map_scope::{MANIFEST_DEPTH, each_yaml},
    probes::{Workload, WorkloadKind},
};

fn scope(context: &str, namespace: &str) -> Vec<String> {
    vec![
        "--context".into(),
        context.into(),
        "--namespace".into(),
        namespace.into(),
    ]
}

pub fn scale_args(context: &str, workload: &Workload, replicas: &str) -> Result<Vec<String>> {
    let replicas: u32 = replicas
        .trim()
        .parse()
        .with_context(|| format!("\"{}\" is not a number of replicas", replicas.trim()))?;
    if replicas > 1000 {
        bail!("{replicas} replicas is more than Atelier scales in one step (1000)");
    }
    let mut args = scope(context, &workload.namespace);
    args.extend([
        "scale".into(),
        workload.target(),
        format!("--replicas={replicas}"),
    ]);
    Ok(args)
}

pub fn delete_args(context: &str, workload: &Workload) -> Vec<String> {
    let mut args = scope(context, &workload.namespace);
    args.extend(["delete".into(), workload.target(), "--wait=false".into()]);
    args
}

pub fn set_image_args(
    context: &str,
    workload: &Workload,
    container: &str,
    image: &str,
) -> Result<Vec<String>> {
    let (container, image) = (container.trim(), image.trim());
    if container.is_empty() {
        bail!("the container name is empty");
    }
    if image.is_empty() || image.contains(char::is_whitespace) {
        bail!("\"{image}\" is not an image reference");
    }
    let mut args = scope(context, &workload.namespace);
    args.extend([
        "set".into(),
        "image".into(),
        workload.target(),
        format!("{container}={image}"),
    ]);
    Ok(args)
}

pub fn parse_port(value: &str) -> Result<u16> {
    match value.trim().parse::<u16>() {
        Ok(port) if port > 0 => Ok(port),
        _ => bail!("\"{}\" is not a port (1-65535)", value.trim()),
    }
}

/// A port-forward started from Atelier, kept running until stopped or Atelier quits.
#[derive(Clone, Debug, PartialEq)]
pub struct PortForward {
    pub context: String,
    pub namespace: String,
    pub target: String,
    pub local: u16,
    pub remote: u16,
}

impl PortForward {
    pub fn new(context: &str, workload: &Workload, local: &str, remote: &str) -> Result<Self> {
        Ok(Self {
            context: context.into(),
            namespace: workload.namespace.to_string(),
            target: workload.target(),
            local: parse_port(local)?,
            remote: parse_port(remote)?,
        })
    }

    pub fn args(&self) -> Vec<String> {
        let mut args = scope(&self.context, &self.namespace);
        args.extend([
            "port-forward".into(),
            self.target.clone(),
            format!("{}:{}", self.local, self.remote),
        ]);
        args
    }

    pub fn label(&self) -> String {
        format!("localhost:{} → {}:{}", self.local, self.target, self.remote)
    }

    /// Two forwards cannot listen on the same local port.
    pub fn conflicts_with(&self, other: &PortForward) -> bool {
        self.local == other.local
    }
}

/// A resource declared by a manifest.
#[derive(Clone, Debug, PartialEq)]
pub struct ManifestResource {
    pub kind: String,
    pub name: String,
    pub namespace: Option<String>,
}

impl ManifestResource {
    pub fn workload_kind(&self) -> Option<WorkloadKind> {
        match self.kind.as_str() {
            "Deployment" => Some(WorkloadKind::Deployment),
            "StatefulSet" => Some(WorkloadKind::StatefulSet),
            _ => None,
        }
    }
}

#[derive(Deserialize)]
struct Document {
    kind: Option<String>,
    metadata: Option<Metadata>,
    #[serde(default)]
    items: Vec<serde_yaml::Value>,
}

#[derive(Deserialize)]
struct Metadata {
    name: Option<String>,
    namespace: Option<String>,
}

/// The resources a YAML file declares, `List` items included. `None` when the file is not a
/// Kubernetes manifest (no document with `apiVersion` and `kind`).
pub fn parse_manifest(text: &str) -> Result<Option<Vec<ManifestResource>>> {
    let mut resources = Vec::new();
    let mut is_manifest = false;
    for document in serde_yaml::Deserializer::from_str(text) {
        let value = serde_yaml::Value::deserialize(document)?;
        if value.is_null() {
            continue;
        }
        let is_kubernetes = value.get("apiVersion").is_some() && value.get("kind").is_some();
        if !is_kubernetes {
            continue;
        }
        is_manifest = true;
        collect(value, &mut resources)?;
    }
    Ok(is_manifest.then_some(resources))
}

fn collect(value: serde_yaml::Value, resources: &mut Vec<ManifestResource>) -> Result<()> {
    let document: Document = serde_yaml::from_value(value)?;
    if document.kind.as_deref() == Some("List") {
        for item in document.items {
            collect(item, resources)?;
        }
        return Ok(());
    }
    if let (
        Some(kind),
        Some(Metadata {
            name: Some(name),
            namespace,
        }),
    ) = (document.kind, document.metadata)
    {
        resources.push(ManifestResource {
            kind,
            name,
            namespace,
        });
    }
    Ok(())
}

#[derive(Debug, PartialEq)]
pub enum LiveState<'a> {
    Running(&'a Workload),
    Missing,
    /// The panel only reads Deployments and StatefulSets.
    NotTracked,
}

/// The file and the line where the project declares a resource. A Helm template is not found: its
/// names are only known once rendered.
pub fn find_declaration(
    root: &Path,
    kind: &str,
    namespace: &str,
    name: &str,
) -> Option<(PathBuf, u32)> {
    let mut found = None;
    each_yaml(root, MANIFEST_DEPTH, &mut |path, text| {
        if found.is_none() && text.contains(name) {
            found = declaration_line(text, kind, namespace, name)
                .map(|line| (path.to_path_buf(), line));
        }
    });
    found
}

fn declaration_line(text: &str, kind: &str, namespace: &str, name: &str) -> Option<u32> {
    let lines: Vec<&str> = text.lines().collect();
    let mut start = 0;
    for document in lines.split(|line| line.starts_with("---")) {
        let first = start;
        start += document.len() + 1;
        let Ok(value) = serde_yaml::from_str::<serde_yaml::Value>(&document.join("\n")) else {
            continue;
        };
        let field = |name: &str| value.get("metadata")?.get(name)?.as_str();
        let same = value.get("kind").and_then(|value| value.as_str()) == Some(kind)
            && field("name") == Some(name)
            && field("namespace").is_none_or(|declared| declared == namespace);
        if same {
            let named = document.iter().position(|line| {
                line.trim()
                    .strip_prefix("name:")
                    .is_some_and(|value| value.trim().trim_matches(['"', '\'']) == name)
            });
            return Some((first + named.unwrap_or_default() + 1) as u32);
        }
    }
    None
}

/// Finds the manifest's resource in the cluster snapshot. Without a namespace in the manifest,
/// kubectl applies it to the context's namespace.
pub fn live_state<'a>(
    resource: &ManifestResource,
    workloads: &'a [Workload],
    default_namespace: &str,
) -> LiveState<'a> {
    let Some(kind) = resource.workload_kind() else {
        return LiveState::NotTracked;
    };
    let namespace = resource.namespace.as_deref().unwrap_or(default_namespace);
    workloads
        .iter()
        .find(|workload| {
            workload.kind == kind
                && workload.name == resource.name
                && workload.namespace == namespace
        })
        .map_or(LiveState::Missing, LiveState::Running)
}

/// `3d`, `5h`, `12m` or `40s`, like kubectl's AGE column.
pub fn age(created: &str, now: DateTime<Utc>) -> Option<String> {
    let created = DateTime::parse_from_rfc3339(created).ok()?;
    let seconds = (now - created.with_timezone(&Utc)).num_seconds().max(0);
    Some(match seconds {
        s if s >= 86_400 => format!("{}d", s / 86_400),
        s if s >= 3_600 => format!("{}h", s / 3_600),
        s if s >= 60 => format!("{}m", s / 60),
        s => format!("{s}s"),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn workload(name: &str, namespace: &str) -> Workload {
        Workload {
            labels: Default::default(),
            claims: Vec::new(),
            kind: WorkloadKind::Deployment,
            namespace: namespace.to_string().into(),
            name: name.to_string().into(),
            ready: 2,
            desired: 2,
            image: Some("ghcr.io/acme/api:1.4.0".into()),
            container: Some("api".into()),
            port: Some(8080),
            created: Some("2026-12-15T10:00:00Z".into()),
            release: None,
        }
    }

    const MANIFEST: &str = r#"
# The API and its service
apiVersion: apps/v1
kind: Deployment
metadata:
  name: api
  namespace: shop
  labels: {app: api}
spec:
  replicas: 2
  template:
    spec:
      containers:
        - name: api
          image: ghcr.io/acme/api:1.4.0
---
apiVersion: v1
kind: Service
metadata:
  name: api
  namespace: shop
spec:
  ports: [{port: 80, targetPort: 8080}]
---
---
apiVersion: v1
kind: List
items:
  - apiVersion: apps/v1
    kind: StatefulSet
    metadata:
      name: db
"#;

    #[test]
    fn reads_every_resource_of_a_manifest() {
        let resources = parse_manifest(MANIFEST)
            .expect("valid YAML")
            .expect("a manifest");
        assert_eq!(
            resources,
            [
                ManifestResource {
                    kind: "Deployment".into(),
                    name: "api".into(),
                    namespace: Some("shop".into()),
                },
                ManifestResource {
                    kind: "Service".into(),
                    name: "api".into(),
                    namespace: Some("shop".into()),
                },
                ManifestResource {
                    kind: "StatefulSet".into(),
                    name: "db".into(),
                    namespace: None,
                },
            ]
        );
        assert_eq!(
            parse_manifest("name: my-app\nreplicaCount: 2\n").expect("valid YAML"),
            None,
            "a Helm values file is not a manifest"
        );
        assert!(parse_manifest("kind: [unclosed").is_err());
    }

    #[test]
    fn matches_manifest_resources_with_the_cluster() {
        let resources = parse_manifest(MANIFEST).expect("valid").expect("manifest");
        let workloads = [workload("api", "shop"), workload("api", "staging")];
        assert_eq!(
            live_state(&resources[0], &workloads, "default"),
            LiveState::Running(&workloads[0])
        );
        assert_eq!(
            live_state(&resources[1], &workloads, "default"),
            LiveState::NotTracked
        );
        assert_eq!(
            live_state(&resources[2], &workloads, "default"),
            LiveState::Missing
        );
    }

    #[test]
    fn builds_guarded_action_arguments() {
        let api = workload("api", "shop");
        assert_eq!(
            scale_args("prod-eu", &api, " 3 ").expect("valid"),
            [
                "--context",
                "prod-eu",
                "--namespace",
                "shop",
                "scale",
                "deployment/api",
                "--replicas=3"
            ]
        );
        assert!(scale_args("prod-eu", &api, "-1").is_err());
        assert!(scale_args("prod-eu", &api, "three").is_err());
        assert!(scale_args("prod-eu", &api, "5000").is_err());
        assert_eq!(
            delete_args("kind", &api),
            [
                "--context",
                "kind",
                "--namespace",
                "shop",
                "delete",
                "deployment/api",
                "--wait=false"
            ]
        );
        assert_eq!(
            set_image_args("kind", &api, "api", "ghcr.io/acme/api:1.4.1").expect("valid"),
            [
                "--context",
                "kind",
                "--namespace",
                "shop",
                "set",
                "image",
                "deployment/api",
                "api=ghcr.io/acme/api:1.4.1"
            ]
        );
        assert!(set_image_args("kind", &api, "", "x").is_err());
        assert!(set_image_args("kind", &api, "api", "bad image").is_err());
    }

    #[test]
    fn maps_port_forwards() {
        let api = workload("api", "shop");
        let forward = PortForward::new("kind", &api, "18080", "8080").expect("valid ports");
        assert_eq!(
            forward.args(),
            [
                "--context",
                "kind",
                "--namespace",
                "shop",
                "port-forward",
                "deployment/api",
                "18080:8080"
            ]
        );
        assert_eq!(forward.label(), "localhost:18080 → deployment/api:8080");
        let other =
            PortForward::new("kind", &workload("web", "shop"), "18080", "80").expect("valid");
        assert!(forward.conflicts_with(&other));
        assert!(PortForward::new("kind", &api, "0", "8080").is_err());
        assert!(PortForward::new("kind", &api, "8080", "70000").is_err());
    }

    #[test]
    fn formats_ages_like_kubectl() {
        let now = DateTime::parse_from_rfc3339("2026-12-18T10:00:00Z")
            .expect("valid date")
            .with_timezone(&Utc);
        assert_eq!(age("2026-12-15T10:00:00Z", now).as_deref(), Some("3d"));
        assert_eq!(age("2026-12-18T05:00:00Z", now).as_deref(), Some("5h"));
        assert_eq!(age("2026-12-18T09:48:00Z", now).as_deref(), Some("12m"));
        assert_eq!(age("not a date", now), None);
    }

    #[test]
    fn finds_the_line_that_declares_a_resource() {
        let text = "\
apiVersion: v1
kind: Service
metadata:
  name: api
---
# The application itself.
apiVersion: apps/v1
kind: Deployment
metadata:
  namespace: shop
  name: \"api\"
---
kind: {{ .Values.kind }}
";
        assert_eq!(
            declaration_line(text, "Deployment", "shop", "api"),
            Some(11)
        );
        assert_eq!(
            declaration_line(text, "Service", "anywhere", "api"),
            Some(4)
        );
        assert_eq!(declaration_line(text, "Deployment", "other", "api"), None);
        assert_eq!(declaration_line(text, "Deployment", "shop", "ap"), None);
    }
}
