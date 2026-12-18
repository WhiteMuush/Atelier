//! Docker and Podman: images parsing and command arguments, for the engine detected.

use anyhow::{Result, bail};
use chrono::{DateTime, Utc};
use serde_json::Value;

use crate::probes::Container;

#[derive(Clone, Debug, PartialEq)]
pub struct Image {
    pub id: String,
    /// `repository:tag`, or `<none>` for a dangling image.
    pub reference: String,
    pub size: String,
    pub created: String,
}

impl Image {
    pub fn is_dangling(&self) -> bool {
        self.reference == "<none>"
    }

    /// What `rmi` gets: the reference when there is one, so other tags of the image stay.
    pub fn handle(&self) -> &str {
        if self.is_dangling() {
            &self.id
        } else {
            &self.reference
        }
    }
}

fn text<'a>(value: &'a Value, key: &str) -> Option<&'a str> {
    value
        .get(key)
        .and_then(Value::as_str)
        .filter(|text| !text.is_empty())
}

/// `1.2 GB`, like the engines print it.
pub fn format_bytes(bytes: u64) -> String {
    const UNITS: [&str; 4] = ["kB", "MB", "GB", "TB"];
    let mut size = bytes as f64;
    let mut unit = "B";
    for next in UNITS {
        if size < 1000.0 {
            break;
        }
        size /= 1000.0;
        unit = next;
    }
    if unit == "B" {
        format!("{bytes} B")
    } else {
        format!("{size:.1} {unit}")
    }
}

fn ago(seconds: i64) -> String {
    let (count, unit) = match seconds.max(0) {
        s if s >= 86_400 * 30 => (s / (86_400 * 30), "month"),
        s if s >= 86_400 => (s / 86_400, "day"),
        s if s >= 3_600 => (s / 3_600, "hour"),
        s => (s / 60, "minute"),
    };
    let plural = if count == 1 { "" } else { "s" };
    format!("{count} {unit}{plural} ago")
}

fn parse_image(value: &Value, now: DateTime<Utc>) -> Option<Image> {
    // Docker: one object per image and tag, with strings ready to print.
    if let Some(id) = text(value, "ID") {
        let repository = text(value, "Repository").unwrap_or("<none>");
        let tag = text(value, "Tag").unwrap_or("<none>");
        let reference = if repository == "<none>" {
            "<none>".to_string()
        } else {
            format!("{repository}:{tag}")
        };
        return Some(Image {
            id: id.to_string(),
            reference,
            size: text(value, "Size").unwrap_or("").to_string(),
            created: text(value, "CreatedSince").unwrap_or("").to_string(),
        });
    }
    // Podman: numbers, and every tag of the image in RepoTags.
    let id = text(value, "Id")?;
    let reference = value
        .get("RepoTags")
        .and_then(Value::as_array)
        .and_then(|tags| tags.first())
        .and_then(Value::as_str)
        .unwrap_or("<none>")
        .to_string();
    let created = value
        .get("Created")
        .and_then(Value::as_i64)
        .map(|created| ago(now.timestamp() - created))
        .unwrap_or_default();
    Some(Image {
        id: id.trim_start_matches("sha256:").chars().take(12).collect(),
        reference,
        size: value
            .get("Size")
            .and_then(Value::as_u64)
            .map(format_bytes)
            .unwrap_or_default(),
        created,
    })
}

/// Reads `docker images --format json` (one object per line) or `podman images --format json`
/// (an array).
pub fn parse_images(output: &str, now: DateTime<Utc>) -> Result<Vec<Image>> {
    let output = output.trim();
    let values: Vec<Value> = if output.starts_with('[') {
        serde_json::from_str(output)?
    } else {
        output
            .lines()
            .filter(|line| !line.trim().is_empty())
            .map(serde_json::from_str)
            .collect::<Result<_, _>>()?
    };
    Ok(values
        .iter()
        .filter_map(|value| parse_image(value, now))
        .collect())
}

pub fn container_args(verb: &str, container: &Container) -> Vec<String> {
    vec![verb.to_string(), container.name.clone()]
}

/// A running container is stopped by `rm --force`; the confirmation says so.
pub fn remove_args(container: &Container) -> Vec<String> {
    let mut args = vec!["rm".to_string()];
    if container.is_running() {
        args.push("--force".into());
    }
    args.push(container.name.clone());
    args
}

pub fn rmi_args(image: &Image) -> Vec<String> {
    vec!["rmi".into(), image.handle().to_string()]
}

pub fn pull_args(reference: &str) -> Result<Vec<String>> {
    let reference = reference.trim();
    if reference.is_empty() || reference.contains(char::is_whitespace) {
        bail!("\"{reference}\" is not an image reference");
    }
    Ok(vec!["pull".into(), reference.to_string()])
}

pub fn prune_args() -> Vec<String> {
    vec!["image".into(), "prune".into(), "--force".into()]
}

pub fn compose_args(command: &[&str]) -> Vec<String> {
    std::iter::once("compose")
        .chain(command.iter().copied())
        .map(String::from)
        .collect()
}

/// `2/3 running`, or `not started` when compose has no container yet.
pub fn compose_summary(containers: &[Container]) -> (String, bool) {
    if containers.is_empty() {
        return ("not started".into(), false);
    }
    let running = containers.iter().filter(|c| c.is_running()).count();
    (
        format!("{running}/{} running", containers.len()),
        running == containers.len(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn now() -> DateTime<Utc> {
        DateTime::parse_from_rfc3339("2026-12-18T12:00:00Z")
            .expect("valid date")
            .with_timezone(&Utc)
    }

    #[test]
    fn reads_docker_images() {
        let output = r#"{"Containers":"N/A","CreatedAt":"2026-12-10 14:02:11 +0100 CET","CreatedSince":"8 days ago","Digest":"\u003cnone\u003e","ID":"a1b2c3d4e5f6","Repository":"nginx","SharedSize":"N/A","Size":"192MB","Tag":"1.27","UniqueSize":"N/A","VirtualSize":"192.3MB"}
{"Containers":"N/A","CreatedAt":"2026-12-17 09:00:00 +0100 CET","CreatedSince":"27 hours ago","Digest":"\u003cnone\u003e","ID":"0f9e8d7c6b5a","Repository":"\u003cnone\u003e","SharedSize":"N/A","Size":"88.1MB","Tag":"\u003cnone\u003e","UniqueSize":"N/A","VirtualSize":"88.1MB"}
"#;
        let images = parse_images(output, now()).expect("parsed");
        assert_eq!(
            images[0],
            Image {
                id: "a1b2c3d4e5f6".into(),
                reference: "nginx:1.27".into(),
                size: "192MB".into(),
                created: "8 days ago".into(),
            }
        );
        assert!(images[1].is_dangling());
        assert_eq!(rmi_args(&images[0]), ["rmi", "nginx:1.27"]);
        assert_eq!(rmi_args(&images[1]), ["rmi", "0f9e8d7c6b5a"]);
    }

    #[test]
    fn reads_podman_images() {
        let output = r#"[
  {"Id":"sha256:4d1f0a9c2b3e5f67890abcdef","ParentId":"","RepoTags":["docker.io/library/nginx:1.27"],"RepoDigests":["docker.io/library/nginx@sha256:00"],"Size":192340000,"SharedSize":0,"VirtualSize":192340000,"Labels":null,"Containers":1,"Names":["docker.io/library/nginx:1.27"],"Digest":"sha256:00","History":["docker.io/library/nginx:1.27"],"Created":1765368000,"CreatedAt":"2025-12-10T12:00:00Z"},
  {"Id":"sha256:9e8d7c6b5a4f3e2d1c0b","ParentId":"","RepoTags":null,"Size":512,"Containers":0,"Created":1797505200}
]"#;
        let images = parse_images(output, now()).expect("parsed");
        assert_eq!(images[0].id, "4d1f0a9c2b3e");
        assert_eq!(images[0].reference, "docker.io/library/nginx:1.27");
        assert_eq!(images[0].size, "192.3 MB");
        assert_eq!(images[0].created, "12 months ago");
        assert!(images[1].is_dangling());
        assert_eq!(images[1].size, "512 B");
        assert_eq!(images[1].created, "1 day ago");
        assert!(parse_images("", now()).expect("empty").is_empty());
        assert!(parse_images("{oops", now()).is_err());
    }

    fn container(name: &str, state: &str) -> Container {
        serde_json::from_str(&format!(
            r#"{{"Name":"{name}","State":"{state}","Status":"","Image":"nginx"}}"#
        ))
        .expect("valid container")
    }

    #[test]
    fn builds_container_and_compose_commands() {
        let web = container("shop-web-1", "running");
        let db = container("shop-db-1", "exited");
        assert_eq!(container_args("restart", &web), ["restart", "shop-web-1"]);
        assert_eq!(remove_args(&web), ["rm", "--force", "shop-web-1"]);
        assert_eq!(remove_args(&db), ["rm", "shop-db-1"]);
        assert_eq!(pull_args(" redis:7 ").expect("valid"), ["pull", "redis:7"]);
        assert!(pull_args("redis 7").is_err());
        assert_eq!(
            compose_args(&["up", "--detach"]),
            ["compose", "up", "--detach"]
        );
        assert_eq!(
            compose_summary(&[web.clone(), db]),
            ("1/2 running".into(), false)
        );
        assert_eq!(compose_summary(&[web]), ("1/1 running".into(), true));
        assert_eq!(compose_summary(&[]), ("not started".into(), false));
    }
}
