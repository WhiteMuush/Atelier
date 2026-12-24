//! Shell commands and agent prompts built from the panel's state. Pure, so they are unit tested.

use std::{fmt::Write as _, path::Path};

use crate::probes::{Workload, kubectl_args, shell_quote};
use crate::security::{Finding, Kind, Severity};

fn join(program: &str, args: &[String]) -> String {
    std::iter::once(program.to_string())
        .chain(args.iter().map(|arg| shell_quote(arg)))
        .collect::<Vec<_>>()
        .join(" ")
}

pub fn kubectl(context: &str, workload: &Workload, command: &[&str]) -> String {
    join("kubectl", &kubectl_args(context, workload, command))
}

fn kubectl_scope(context: &str, namespace: &str) -> Vec<String> {
    vec![
        "--context".into(),
        context.into(),
        "--namespace".into(),
        namespace.into(),
    ]
}

pub fn events(context: &str, workload: &Workload) -> String {
    let mut args = kubectl_scope(context, &workload.namespace);
    args.extend(["events".into(), "--for".into(), workload.target()]);
    join("kubectl", &args)
}

pub fn exec_shell(context: &str, workload: &Workload) -> String {
    let mut args = kubectl_scope(context, &workload.namespace);
    args.extend(["exec".into(), "-it".into(), workload.target()]);
    format!(
        "{} -- sh -c 'command -v bash >/dev/null && exec bash || exec sh'",
        join("kubectl", &args)
    )
}

pub fn apply_diff(context: &str, file: &str) -> String {
    join(
        "kubectl",
        &[
            "--context".into(),
            context.into(),
            "diff".into(),
            "-f".into(),
            file.into(),
        ],
    )
}

pub fn apply_args(context: &str, file: &str) -> Vec<String> {
    vec![
        "--context".into(),
        context.into(),
        "apply".into(),
        "-f".into(),
        file.into(),
    ]
}

/// The chart's `name`, `version` and whether it declares dependencies, from `Chart.yaml`.
#[derive(Debug, PartialEq)]
pub struct ChartInfo {
    pub name: String,
    pub version: String,
    pub has_dependencies: bool,
}

pub fn chart_info(chart_yaml: &str) -> Option<ChartInfo> {
    let mut name = None;
    let mut version = None;
    let mut has_dependencies = false;
    for line in chart_yaml.lines() {
        // Only top-level keys: nested ones (dependencies[].version) are indented.
        let value = |key: &str| {
            line.strip_prefix(key)
                .map(|value| value.trim().trim_matches(['"', '\'']).to_string())
        };
        if let Some(value) = value("name:") {
            name = Some(value);
        } else if let Some(value) = value("version:") {
            version = Some(value);
        } else if line.starts_with("dependencies:") {
            has_dependencies = true;
        }
    }
    Some(ChartInfo {
        name: name.filter(|name| !name.is_empty())?,
        version: version.unwrap_or_default(),
        has_dependencies,
    })
}

fn helm_release(context: Option<&str>, namespace: &str, mut args: Vec<String>) -> Vec<String> {
    if !namespace.is_empty() {
        args.extend(["--namespace".into(), namespace.into()]);
    }
    helm(context, args)
}

fn helm(context: Option<&str>, args: Vec<String>) -> Vec<String> {
    let mut all = args;
    if let Some(context) = context {
        all.extend(["--kube-context".into(), context.into()]);
    }
    all
}

/// A chart folder of the project as helm takes it: `./` keeps it from being read as `repository/chart`.
pub fn chart_path(dir: &Path) -> String {
    if dir.as_os_str().is_empty() {
        ".".to_string()
    } else {
        shell_quote(&format!("./{}", dir.display()))
    }
}

pub fn helm_deploy(
    context: Option<&str>,
    release: &str,
    chart: &str,
    namespace: &str,
    values: &str,
) -> Vec<String> {
    let mut args: Vec<String> = vec![
        "upgrade".into(),
        "--install".into(),
        release.into(),
        chart.into(),
        "--namespace".into(),
        namespace.into(),
        "--create-namespace".into(),
    ];
    if !values.is_empty() {
        args.extend(["--values".into(), values.into()]);
    }
    helm(context, args)
}

pub fn helm_upgrade_version(
    context: Option<&str>,
    namespace: &str,
    release: &str,
    chart: &str,
    version: &str,
) -> Vec<String> {
    let mut args: Vec<String> = vec![
        "upgrade".into(),
        release.into(),
        chart.into(),
        "--reuse-values".into(),
    ];
    if !version.is_empty() {
        args.extend(["--version".into(), version.into()]);
    }
    helm_release(context, namespace, args)
}

pub fn helm_uninstall(context: Option<&str>, namespace: &str, release: &str) -> Vec<String> {
    helm_release(context, namespace, vec!["uninstall".into(), release.into()])
}

pub fn helm_rollback(context: Option<&str>, namespace: &str, release: &str) -> Vec<String> {
    helm_release(context, namespace, vec!["rollback".into(), release.into()])
}

pub fn helm_terminal(context: Option<&str>, namespace: &str, args: &[&str]) -> String {
    let args = args.iter().map(|arg| arg.to_string()).collect();
    join("helm", &helm_release(context, namespace, args))
}

pub fn helm_push(chart: &ChartInfo, path: &str, registry: &str) -> String {
    let registry = registry.trim_end_matches('/');
    let registry = if registry.starts_with("oci://") {
        registry.to_string()
    } else {
        format!("oci://{registry}")
    };
    let package = format!("{}-{}.tgz", chart.name, chart.version);
    format!(
        "helm package {path} && helm push {} {}",
        shell_quote(&package),
        shell_quote(&registry)
    )
}

pub fn helm_pull(reference: &str, folder: &str) -> String {
    join(
        "helm",
        &[
            "pull".into(),
            reference.into(),
            "--untar".into(),
            "--untardir".into(),
            folder.into(),
        ],
    )
}

pub fn image_build(engine: &str, image: &str, tag: &str) -> String {
    format!(
        "{engine} build -t {} .",
        shell_quote(&format!("{image}:{tag}"))
    )
}

pub fn image_push(engine: &str, image: &str, tag: &str) -> String {
    format!("{engine} push {}", shell_quote(&format!("{image}:{tag}")))
}

fn severity(severity: Severity) -> &'static str {
    match severity {
        Severity::Critical => "critical",
        Severity::High => "high",
        Severity::Medium => "medium",
        Severity::Low => "low",
        Severity::Unknown => "unknown",
    }
}

pub fn finding_prompt(finding: &Finding) -> String {
    let kind = match finding.kind {
        Kind::Vulnerability => "vulnerable dependency",
        Kind::Secret => "secret committed in the code",
        Kind::Misconfiguration => "misconfiguration",
    };
    let location = match finding.line {
        Some(line) => format!("{}:{line}", finding.target),
        None => finding.target.to_string(),
    };
    let mut prompt = format!(
        "Atelier's security scan (trivy) reported a {} {kind}.\n\n\
         - Where: `{location}`\n\
         - Rule: {}\n\
         - Details: {}\n",
        severity(finding.severity),
        finding.id,
        finding.title,
    );
    prompt.push_str(match finding.kind {
        Kind::Vulnerability => {
            "\nRead the manifest, find the version that fixes it, and propose the smallest upgrade. \
             Say if it is a major version change and what may break.\n"
        }
        Kind::Secret => {
            "\nPropose how to remove the secret from the code (environment variable, secret \
             manager or Kubernetes Secret), and remind me to rotate it: it stays in git history.\n"
        }
        Kind::Misconfiguration => {
            "\nExplain the risk in one sentence, then propose the fix in the file.\n"
        }
    });
    prompt
}

pub struct Incident<'a> {
    pub context: &'a str,
    pub workload: &'a Workload,
    pub helm_release: Option<&'a str>,
    pub commit: Option<&'a str>,
    pub describe: &'a str,
    pub events: &'a str,
    pub logs: &'a str,
    pub previous_logs: &'a str,
}

const SECTION_LIMIT: usize = 6000;

// Keeps the end of long outputs: the latest lines are the ones that explain a failure.
fn tail(text: &str) -> &str {
    let text = text.trim();
    if text.len() <= SECTION_LIMIT {
        return text;
    }
    let mut start = text.len() - SECTION_LIMIT;
    while !text.is_char_boundary(start) {
        start += 1;
    }
    &text[start..]
}

pub fn incident_prompt(incident: &Incident) -> String {
    let workload = incident.workload;
    let mut prompt = format!(
        "The {} `{}` in namespace `{}` (Kubernetes context `{}`) is not ready: {}/{} replicas.\n\n",
        workload.kind.resource(),
        workload.name,
        workload.namespace,
        incident.context,
        workload.ready,
        workload.desired,
    );
    if let Some(image) = &workload.image {
        let _ = writeln!(prompt, "- Image: `{image}`");
    }
    if let Some(release) = incident.helm_release {
        let _ = writeln!(prompt, "- Helm release: {release}");
    }
    if let Some(commit) = incident.commit {
        let _ = writeln!(prompt, "- Project commit: {commit}");
    }
    prompt.push_str(
        "\nFind why it is not ready and propose a fix. Use kubectl to read more if needed; \
         ask me before any command that changes the cluster.\n",
    );
    for (title, body) in [
        ("kubectl describe", incident.describe),
        ("Recent events", incident.events),
        ("Logs (last lines)", incident.logs),
        ("Logs of the previous container", incident.previous_logs),
    ] {
        let body = tail(body);
        if !body.is_empty() {
            let _ = write!(prompt, "\n## {title}\n\n```\n{body}\n```\n");
        }
    }
    prompt
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::probes::WorkloadKind;

    fn api() -> Workload {
        Workload {
            labels: Default::default(),
            claims: Vec::new(),
            kind: WorkloadKind::Deployment,
            namespace: "shop".into(),
            name: "api".into(),
            ready: 0,
            desired: 2,
            image: Some("shop/api:1.2".into()),
            container: Some("api".into()),
            port: Some(8080),
            created: None,
            release: None,
        }
    }

    #[test]
    fn builds_workload_commands() {
        let workload = api();
        assert_eq!(
            events("kind-dev", &workload),
            "kubectl --context kind-dev --namespace shop events --for deployment/api"
        );
        assert!(exec_shell("kind-dev", &workload).starts_with(
            "kubectl --context kind-dev --namespace shop exec -it deployment/api -- sh -c"
        ));
        assert_eq!(
            kubectl("kind-dev", &workload, &["describe"]),
            "kubectl --context kind-dev --namespace shop describe deployment/api"
        );
    }

    #[test]
    fn reads_chart_metadata() {
        let chart = "apiVersion: v2\nname: shop\nversion: 0.3.1\ndependencies:\n  - name: redis\n    version: 18.0.0\n";
        assert_eq!(
            chart_info(chart),
            Some(ChartInfo {
                name: "shop".into(),
                version: "0.3.1".into(),
                has_dependencies: true,
            })
        );
        assert_eq!(chart_info("version: 1"), None);
    }

    #[test]
    fn names_the_folder_of_a_chart() {
        assert_eq!(chart_path(Path::new("")), ".");
        assert_eq!(chart_path(Path::new("deploy/shop")), "./deploy/shop");
        assert_eq!(chart_path(Path::new("my chart")), "'./my chart'");
    }

    #[test]
    fn builds_helm_commands() {
        assert_eq!(
            helm_deploy(Some("prod"), "shop", "./chart", "web", "values-prod.yaml"),
            [
                "upgrade",
                "--install",
                "shop",
                "./chart",
                "--namespace",
                "web",
                "--create-namespace",
                "--values",
                "values-prod.yaml",
                "--kube-context",
                "prod"
            ]
        );
        let chart = ChartInfo {
            name: "shop".into(),
            version: "0.3.1".into(),
            has_dependencies: false,
        };
        assert_eq!(
            helm_push(&chart, "./chart", "harbor.example.com/charts/"),
            "helm package ./chart && helm push shop-0.3.1.tgz oci://harbor.example.com/charts"
        );
        assert_eq!(
            helm_pull("oci://harbor.example.com/charts/shop", "vendor"),
            "helm pull oci://harbor.example.com/charts/shop --untar --untardir vendor"
        );
        assert_eq!(
            helm_upgrade_version(None, "web", "shop", "oci://r/shop", "0.4.0"),
            [
                "upgrade",
                "shop",
                "oci://r/shop",
                "--reuse-values",
                "--version",
                "0.4.0",
                "--namespace",
                "web"
            ]
        );
        assert_eq!(
            helm_uninstall(Some("vm"), "web", "shop"),
            [
                "uninstall",
                "shop",
                "--namespace",
                "web",
                "--kube-context",
                "vm"
            ]
        );
    }

    #[test]
    fn builds_image_commands() {
        assert_eq!(
            image_build("podman", "harbor.example.com/shop/api", "a1b2c3d"),
            "podman build -t harbor.example.com/shop/api:a1b2c3d ."
        );
        assert_eq!(
            image_push("docker", "shop/api", "a1b2c3d"),
            "docker push shop/api:a1b2c3d"
        );
    }

    #[test]
    fn finding_prompt_gives_location_and_task() {
        let finding = Finding {
            severity: Severity::High,
            kind: Kind::Vulnerability,
            id: "CVE-2024-1234".into(),
            title: "openssl: buffer overflow".into(),
            target: "package-lock.json".into(),
            line: Some(42),
        };
        let prompt = finding_prompt(&finding);
        assert!(prompt.contains("a high vulnerable dependency"));
        assert!(prompt.contains("`package-lock.json:42`"));
        assert!(prompt.contains("CVE-2024-1234"));
        assert!(prompt.contains("smallest upgrade"));
    }

    #[test]
    fn incident_prompt_bundles_every_part() {
        let workload = api();
        let long_logs = format!("{}\nlast line", "x".repeat(SECTION_LIMIT * 2));
        let prompt = incident_prompt(&Incident {
            context: "kind-dev",
            workload: &workload,
            helm_release: Some("shop (revision 4)"),
            commit: Some("a1b2c3d Fix cache"),
            describe: "Name: api",
            events: "Back-off restarting failed container",
            logs: &long_logs,
            previous_logs: "",
        });
        assert!(prompt.contains("is not ready: 0/2 replicas"));
        assert!(prompt.contains("- Image: `shop/api:1.2`"));
        assert!(prompt.contains("- Helm release: shop (revision 4)"));
        assert!(prompt.contains("## Recent events"));
        assert!(prompt.contains("last line"));
        assert!(!prompt.contains("previous container"));
        assert!(prompt.len() < SECTION_LIMIT * 2);
    }
}
