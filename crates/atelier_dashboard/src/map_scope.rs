//! What belongs to the project among everything the tools see, and the projects linked to it.
//! The links live in Atelier's own configuration, so no repository shows them.

use std::path::{Path, PathBuf};

use anyhow::{Context as _, Result};
use serde::{Deserialize, Serialize};

use crate::{
    commands,
    map::{Input, is_release_of},
    pipeline,
    probes::{self, Workload},
};

/// How deep manifests are searched, as deep as the charts.
const MANIFEST_DEPTH: usize = 4;

#[derive(Default)]
struct Project {
    /// The folder.
    name: String,
    /// `owner/repository` of the git remote.
    slug: Option<String>,
    /// The image repository of its chart.
    chart_image: Option<String>,
    charts: Vec<String>,
    manifests: Vec<Manifest>,
    pipeline: String,
}

#[derive(Debug, PartialEq)]
struct Manifest {
    name: String,
    namespace: Option<String>,
    image: String,
}

impl Project {
    fn read(root: &Path) -> Self {
        let read = |path: PathBuf| std::fs::read_to_string(path).ok();
        let mut manifests = Vec::new();
        read_manifests(root, MANIFEST_DEPTH, &mut manifests);
        Self {
            name: root
                .file_name()
                .map(|name| name.to_string_lossy().to_lowercase())
                .unwrap_or_default(),
            slug: git_config(root).and_then(|config| remote_slug(&config)),
            chart_image: root
                .join("Chart.yaml")
                .is_file()
                .then(|| read(root.join("values.yaml")))
                .flatten()
                .and_then(|values| serde_yaml::from_str::<serde_yaml::Value>(&values).ok())
                .and_then(|values| {
                    let repository = values.get("image")?.get("repository")?.as_str()?;
                    Some(image_repository(repository))
                }),
            charts: probes::chart_dirs(root, MANIFEST_DEPTH)
                .into_iter()
                .filter_map(|dir| {
                    let text = read(root.join(dir).join("Chart.yaml"))?;
                    Some(commands::chart_info(&text)?.name)
                })
                .collect(),
            manifests,
            pipeline: match pipeline::load(root) {
                Some(Ok(pipeline)) => pipeline.source.to_lowercase(),
                _ => String::new(),
            },
        }
    }

    fn owns_image(&self, image: &str) -> bool {
        let repository = image_repository(image);
        if self.chart_image.as_ref() == Some(&repository) {
            return true;
        }
        let path = without_registry(&repository);
        if let Some(slug) = &self.slug
            && format!("/{path}/").contains(&format!("/{slug}/"))
        {
            return true;
        }
        let (owner, name) = match path.rsplit_once('/') {
            Some((owner, name)) => (Some(owner), name),
            None => (None, path),
        };
        let repository_name = self.slug.as_ref().and_then(|slug| slug.rsplit('/').next());
        if name.is_empty() || (name != self.name && Some(name) != repository_name) {
            return false;
        }
        // Someone else's image can have the same name: with an owner, something must confirm it.
        owner.is_none() || self.slug.is_none() || self.pipeline.contains(&repository)
    }

    fn owns_workload(&self, workload: &Workload) -> bool {
        let Some(image) = &workload.image else {
            return false;
        };
        self.owns_image(image)
            || self.manifests.iter().any(|manifest| {
                manifest.name == workload.name.as_ref() as &str
                    && manifest.image == image_repository(image)
                    && manifest
                        .namespace
                        .as_ref()
                        .is_none_or(|namespace| namespace == workload.namespace.as_ref() as &str)
            })
    }

    fn owns_release(&self, name: &str, chart: &str) -> bool {
        self.charts.iter().any(|own| is_release_of(chart, own))
            || deployed_releases(&self.pipeline).any(|deployed| deployed == name)
    }
}

/// The project of the map and the ones linked to it.
pub struct Scope(Vec<Project>);

impl Scope {
    pub fn read(root: &Path, linked: &[PathBuf]) -> Self {
        Self(
            std::iter::once(root)
                .chain(linked.iter().map(PathBuf::as_path))
                .map(Project::read)
                .collect(),
        )
    }

    /// Removes what belongs to none of the projects, and says how much that was.
    /// `compose`: the containers are already those of the project.
    pub fn apply(&self, input: &mut Input, compose: bool) -> usize {
        let count =
            |input: &Input| input.workloads.len() + input.releases.len() + input.containers.len();
        let before = count(input);
        let owns_workload =
            |workload: &Workload| self.0.iter().any(|project| project.owns_workload(workload));
        // A release that runs one of the project's workloads is its own, with all it installed.
        let mut releases: Vec<(String, String)> = input
            .workloads
            .iter()
            .filter(|workload| owns_workload(workload))
            .filter_map(|workload| {
                Some((workload.namespace.to_string(), workload.release.clone()?))
            })
            .collect();
        input.releases.retain(|release| {
            let key = (release.namespace.clone(), release.name.clone());
            if releases.contains(&key) {
                return true;
            }
            let own = self
                .0
                .iter()
                .any(|project| project.owns_release(&release.name, &release.chart));
            if own {
                releases.push(key);
            }
            own
        });
        input.workloads.retain(|workload| {
            owns_workload(workload)
                || workload.release.as_ref().is_some_and(|name| {
                    releases.contains(&(workload.namespace.to_string(), name.clone()))
                })
        });
        if !compose {
            input
                .containers
                .retain(|(_, _, _, image)| self.0.iter().any(|project| project.owns_image(image)));
        }
        before - count(input)
    }
}

/// `ghcr.io/acme/shop:1.2@sha256:…` is `ghcr.io/acme/shop`.
fn image_repository(image: &str) -> String {
    let image = image.split('@').next().unwrap_or(image);
    let name_start = image.rfind('/').map_or(0, |slash| slash + 1);
    let end = image[name_start..]
        .find(':')
        .map_or(image.len(), |colon| name_start + colon);
    image[..end].to_lowercase()
}

fn without_registry(repository: &str) -> &str {
    match repository.split_once('/') {
        Some((host, path)) if host.contains(['.', ':']) || host == "localhost" => path,
        _ => repository,
    }
}

/// The releases a pipeline installs: `helm upgrade --install NAME CHART`.
fn deployed_releases(pipeline: &str) -> impl Iterator<Item = &str> {
    ["helm upgrade", "helm install"]
        .into_iter()
        .flat_map(move |command| pipeline.split(command).skip(1))
        .filter_map(|arguments| {
            arguments
                .split_whitespace()
                .find(|word| !word.starts_with('-') && *word != "\\")
                .map(|word| word.trim_matches(['"', '\'']))
        })
}

fn git_config(root: &Path) -> Option<String> {
    let git = root.join(".git");
    if git.is_dir() {
        return std::fs::read_to_string(git.join("config")).ok();
    }
    // In a worktree `.git` is a file that names `<repository>/.git/worktrees/<name>`.
    let text = std::fs::read_to_string(git).ok()?;
    let dir = root.join(text.strip_prefix("gitdir:")?.trim());
    std::fs::read_to_string(dir.join("config"))
        .or_else(|_| std::fs::read_to_string(dir.join("../../config")))
        .ok()
}

fn remote_slug(config: &str) -> Option<String> {
    let url = config
        .split_once("[remote \"origin\"]")?
        .1
        .lines()
        .skip(1)
        .take_while(|line| !line.trim_start().starts_with('['))
        .find_map(|line| {
            line.trim()
                .strip_prefix("url")?
                .trim_start()
                .strip_prefix('=')
        })?
        .trim()
        .trim_end_matches('/');
    let url = url.strip_suffix(".git").unwrap_or(url);
    let mut parts = url.rsplit(['/', ':']);
    let name = parts.next().filter(|name| !name.is_empty())?;
    let owner = parts.next().filter(|owner| !owner.is_empty())?;
    Some(format!("{owner}/{name}").to_lowercase())
}

fn read_manifests(dir: &Path, depth: usize, manifests: &mut Vec<Manifest>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.filter_map(Result::ok) {
        let name = entry.file_name().to_string_lossy().into_owned();
        let Ok(kind) = entry.file_type() else {
            continue;
        };
        if kind.is_dir() {
            if depth > 1 && !name.starts_with('.') && name != "node_modules" && name != "target" {
                read_manifests(&entry.path(), depth - 1, manifests);
            }
        } else if kind.is_file()
            && (name.ends_with(".yaml") || name.ends_with(".yml"))
            && let Ok(text) = std::fs::read_to_string(entry.path())
        {
            parse_manifests(&text, manifests);
        }
    }
}

fn parse_manifests(text: &str, manifests: &mut Vec<Manifest>) {
    if !text.contains("kind: Deployment") && !text.contains("kind: StatefulSet") {
        return;
    }
    for document in serde_yaml::Deserializer::from_str(text) {
        // A Helm template is not YAML; its chart identifies it instead.
        let Ok(value) = serde_yaml::Value::deserialize(document) else {
            return;
        };
        manifests.extend(manifest(&value));
    }
}

fn manifest(value: &serde_yaml::Value) -> Option<Manifest> {
    if !matches!(value.get("kind")?.as_str()?, "Deployment" | "StatefulSet") {
        return None;
    }
    let metadata = value.get("metadata")?;
    let containers = value
        .get("spec")?
        .get("template")?
        .get("spec")?
        .get("containers")?;
    Some(Manifest {
        name: metadata.get("name")?.as_str()?.to_string(),
        namespace: metadata
            .get("namespace")
            .and_then(|namespace| namespace.as_str())
            .map(String::from),
        image: image_repository(containers.get(0)?.get("image")?.as_str()?),
    })
}

/// The pairs of folders linked by hand. A link works from both sides.
#[derive(Default, Serialize, Deserialize)]
struct Links {
    links: Vec<(PathBuf, PathBuf)>,
}

impl Links {
    fn load(file: &Path) -> Result<Self> {
        match std::fs::read_to_string(file) {
            Ok(text) => serde_json::from_str(&text)
                .with_context(|| format!("{} is not valid", file.display())),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(Self::default()),
            Err(error) => Err(error.into()),
        }
    }

    fn of(&self, root: &Path) -> Vec<PathBuf> {
        self.links
            .iter()
            .filter_map(|(left, right)| {
                if left == root {
                    Some(right.clone())
                } else if right == root {
                    Some(left.clone())
                } else {
                    None
                }
            })
            .collect()
    }

    fn set(&mut self, root: &Path, other: &Path, linked: bool) {
        self.links.retain(|(left, right)| {
            !((left == root && right == other) || (left == other && right == root))
        });
        if linked && root != other {
            self.links.push((root.to_path_buf(), other.to_path_buf()));
        }
    }
}

fn links_file() -> PathBuf {
    paths::config_dir().join("map-links.json")
}

pub fn linked_projects(root: &Path) -> Result<Vec<PathBuf>> {
    Ok(Links::load(&links_file())?.of(root))
}

pub fn set_link(root: &Path, other: &Path, linked: bool) -> Result<()> {
    let file = links_file();
    let mut links = Links::load(&file)?;
    links.set(root, other, linked);
    std::fs::create_dir_all(paths::config_dir())?;
    std::fs::write(&file, serde_json::to_string_pretty(&links)?)
        .with_context(|| format!("cannot write {}", file.display()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{map::Release, probes::WorkloadKind};

    fn shop() -> Project {
        Project {
            name: "shop".into(),
            slug: Some("acme/shop".into()),
            ..Project::default()
        }
    }

    fn workload(name: &str, image: &str, release: Option<&str>) -> Workload {
        Workload {
            kind: WorkloadKind::Deployment,
            namespace: "web".into(),
            name: name.to_string().into(),
            ready: 1,
            desired: 1,
            image: Some(image.into()),
            container: None,
            port: None,
            created: None,
            release: release.map(String::from),
        }
    }

    fn release(name: &str, chart: &str) -> Release {
        Release {
            name: name.into(),
            namespace: "web".into(),
            status: "deployed".into(),
            chart: chart.into(),
        }
    }

    fn container(name: &str, image: &str) -> (String, String, String, String) {
        (name.into(), "running".into(), "Up".into(), image.into())
    }

    fn names(input: &Input) -> Vec<String> {
        input
            .workloads
            .iter()
            .map(|workload| workload.name.to_string())
            .chain(input.releases.iter().map(|release| release.name.clone()))
            .collect()
    }

    #[test]
    fn a_project_that_is_not_deployed_shows_nothing_of_the_cluster() {
        let mut input = Input {
            workloads: vec![workload("billing", "ghcr.io/other/billing:3", None)],
            releases: vec![release("traefik", "traefik-1.0.0")],
            containers: vec![container("db", "postgres:15")],
            ..Input::default()
        };
        assert_eq!(Scope(vec![shop()]).apply(&mut input, false), 3);
        assert!(names(&input).is_empty());
        assert!(input.containers.is_empty());
    }

    #[test]
    fn keeps_the_project_and_all_its_release_installed() {
        let mut input = Input {
            workloads: vec![
                workload("api", "ghcr.io/acme/shop:1.2", Some("shop")),
                workload("cache", "redis:7", Some("shop")),
                workload("cache-of-others", "redis:7", Some("billing")),
            ],
            releases: vec![
                release("shop", "web-app-2.0.0"),
                release("billing", "web-app-2.0.0"),
            ],
            ..Input::default()
        };
        assert_eq!(Scope(vec![shop()]).apply(&mut input, false), 2);
        assert_eq!(names(&input), ["api", "cache", "shop"]);
    }

    #[test]
    fn the_same_name_is_not_enough() {
        let shop = shop();
        assert!(shop.owns_image("registry.example.com:5000/acme/shop/api@sha256:abc"));
        assert!(shop.owns_image("localhost/shop:local"));
        assert!(!shop.owns_image("ghcr.io/other/shop:1"));
        assert!(!shop.owns_image("ghcr.io/acme/shop-demo:1"));
        assert!(!shop.owns_workload(&workload("shop", "nginx", None)));
        assert!(!shop.owns_release("shop", "nginx-1.0.0"));
        let confirmed = Project {
            pipeline: "docker push docker.io/someone/shop".into(),
            ..self::shop()
        };
        assert!(confirmed.owns_image("docker.io/someone/shop:1"));
    }

    #[test]
    fn a_pipeline_names_the_release_it_deploys() {
        let pipeline =
            "helm upgrade --install \"shop\" ./chart -n web\nhelm install \\\n  front ./x";
        let releases: Vec<&str> = deployed_releases(pipeline).collect();
        assert_eq!(releases, ["shop", "front"]);
    }

    #[test]
    fn a_manifest_of_the_project_identifies_its_workload() {
        let mut manifests = Vec::new();
        parse_manifests(
            "kind: Service\nmetadata:\n  name: db\n---\nkind: StatefulSet\nmetadata:\n  name: db\n  namespace: web\nspec:\n  template:\n    spec:\n      containers:\n      - image: postgres:15\n",
            &mut manifests,
        );
        let project = Project {
            manifests,
            ..shop()
        };
        assert!(project.owns_workload(&workload("db", "postgres:16", None)));
        assert!(!project.owns_workload(&workload("other-db", "postgres:16", None)));
    }

    #[test]
    fn reads_the_remote_of_both_url_forms() {
        for url in [
            "git@github.com:Acme/Shop.git",
            "https://github.com/Acme/Shop",
        ] {
            let config = format!("[core]\n\tbare = false\n[remote \"origin\"]\n\turl = {url}\n");
            assert_eq!(remote_slug(&config).as_deref(), Some("acme/shop"));
        }
    }

    #[test]
    fn a_link_works_from_both_sides_and_can_be_removed() {
        let (shop, front, other) = (Path::new("/shop"), Path::new("/front"), Path::new("/other"));
        let mut links = Links::default();
        links.set(shop, front, true);
        links.set(front, shop, true);
        assert_eq!(links.of(shop), [front]);
        assert_eq!(links.of(front), [shop]);
        assert!(links.of(other).is_empty());
        links.set(front, shop, false);
        assert!(links.of(shop).is_empty());
    }
}
