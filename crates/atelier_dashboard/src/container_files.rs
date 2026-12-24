//! The containers a project describes, wherever they are in it: its Compose files with their
//! services, and its Dockerfiles with the folder each one builds from.

use std::path::{Path, PathBuf};

use serde_yaml::Value;

const DEPTH: usize = 4;
/// In the order Compose itself looks for them.
const COMPOSE_FILES: [&str; 4] = [
    "compose.yaml",
    "compose.yml",
    "docker-compose.yaml",
    "docker-compose.yml",
];

#[derive(Clone, Debug, Default, PartialEq)]
pub struct ComposeFile {
    /// Relative to the project.
    pub path: PathBuf,
    /// The name Compose gives to what it starts from this file.
    pub project: String,
    pub services: Vec<ComposeService>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct ComposeService {
    pub name: String,
    /// None when the service is built from the project.
    pub image: Option<String>,
    pub ports: Vec<String>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct ImageFile {
    /// Relative to the project.
    pub path: PathBuf,
    /// The folder to build from, relative to the project.
    pub context: PathBuf,
    pub name: String,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct ContainerFiles {
    pub composes: Vec<ComposeFile>,
    pub images: Vec<ImageFile>,
}

/// A name as Compose and the engines accept it: lowercase, without special characters.
fn plain_name(name: &str) -> String {
    name.to_lowercase()
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_')
        .collect()
}

fn folder_name(dir: &Path) -> String {
    dir.file_name()
        .map(|name| plain_name(&name.to_string_lossy()))
        .unwrap_or_default()
}

fn is_image_file(name: &str) -> bool {
    if name.ends_with(".dockerignore") {
        return false;
    }
    ["Dockerfile", "Containerfile"].iter().any(|base| {
        name == *base
            || name.ends_with(&format!(".{base}"))
            || name
                .strip_prefix(base)
                .is_some_and(|variant| variant.starts_with(['.', '-']))
    })
}

pub fn find(root: &Path) -> ContainerFiles {
    let mut files = ContainerFiles::default();
    walk(root, &PathBuf::new(), DEPTH, &mut files);
    files
}

fn walk(root: &Path, dir: &Path, depth: usize, files: &mut ContainerFiles) {
    let Ok(entries) = std::fs::read_dir(root.join(dir)) else {
        return;
    };
    let mut names = Vec::new();
    let mut folders = Vec::new();
    for entry in entries.filter_map(Result::ok) {
        let name = entry.file_name().to_string_lossy().into_owned();
        match entry.file_type() {
            Ok(kind) if kind.is_dir() => folders.push(name),
            Ok(_) => names.push(name),
            Err(_) => {}
        }
    }
    names.sort();
    folders.sort();

    let compose = COMPOSE_FILES
        .iter()
        .find(|file| names.iter().any(|name| name == *file));
    if let Some(file) = compose
        && let Ok(text) = std::fs::read_to_string(root.join(dir).join(file))
        && let Some(mut compose) = parse_compose(&text, &folder_name(&root.join(dir)))
    {
        compose.path = dir.join(file);
        files.composes.push(compose);
    }
    for name in names.iter().filter(|name| is_image_file(name)) {
        let path = dir.join(name);
        let text = std::fs::read_to_string(root.join(&path)).unwrap_or_default();
        files.images.push(ImageFile {
            context: build_context(&text, dir, |path| root.join(path).exists()),
            name: image_name(root, dir, name),
            path,
        });
    }

    let Some(depth) = depth.checked_sub(1) else {
        return;
    };
    for folder in folders {
        if !folder.starts_with('.') && folder != "node_modules" && folder != "target" {
            walk(root, &dir.join(folder), depth, files);
        }
    }
}

/// `shop` for the Dockerfile of the root, `shop-api` for the one of `apps/api`.
fn image_name(root: &Path, dir: &Path, file: &str) -> String {
    let variant = file
        .replace("Dockerfile", "")
        .replace("Containerfile", "")
        .to_lowercase();
    let variant = variant.trim_matches(['.', '-']);
    [folder_name(root), folder_name(dir), plain_name(variant)]
        .into_iter()
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join("-")
}

/// Where what the Dockerfile copies is found: beside it, or at the root, as in a monorepo.
fn build_context(text: &str, dir: &Path, exists: impl Fn(&Path) -> bool) -> PathBuf {
    let text = text.replace("\\\n", " ");
    let mut sources = Vec::new();
    for line in text.lines() {
        let words: Vec<&str> = line.split_whitespace().collect();
        let [instruction, rest @ .., _destination] = words.as_slice() else {
            continue;
        };
        if !["COPY", "ADD"].contains(&instruction.to_uppercase().as_str())
            || rest.iter().any(|word| word.starts_with("--from"))
        {
            continue;
        }
        sources.extend(
            rest.iter()
                .filter(|word| !word.starts_with("--") && !word.contains(['*', '$', '[', ':']))
                .map(|word| word.trim_start_matches("./").trim_start_matches('/'))
                .filter(|word| !word.is_empty() && *word != "."),
        );
    }
    let found = |context: &Path| {
        sources
            .iter()
            .filter(|source| exists(&context.join(source)))
            .count()
    };
    // `COPY . .` says nothing by itself; naming its own folder means it starts from the root.
    let own_folder = dir.display().to_string();
    let names_own_folder = !own_folder.is_empty()
        && text
            .lines()
            .filter(|line| !line.trim_start().starts_with('#'))
            .any(|line| line.contains(&own_folder));
    let prunes_monorepo = text.contains("turbo prune") && exists(Path::new("turbo.json"));
    let at_root = found(Path::new(""));
    let beside = found(dir);
    if at_root > beside || at_root == beside && (names_own_folder || prunes_monorepo) {
        PathBuf::new()
    } else {
        dir.to_path_buf()
    }
}

fn parse_compose(text: &str, folder: &str) -> Option<ComposeFile> {
    let root: Value = serde_yaml::from_str(text).ok()?;
    let services = root.get("services")?.as_mapping()?;
    let project = root
        .get("name")
        .and_then(Value::as_str)
        // A name with a variable is only known to Compose.
        .filter(|name| !name.contains('$'))
        .unwrap_or(folder);
    let port = |port: &Value| match port {
        Value::String(port) => Some(port.clone()),
        Value::Number(port) => Some(port.to_string()),
        port => {
            let target = port.get("target")?.as_u64()?;
            Some(match port.get("published") {
                Some(Value::String(published)) => format!("{published}:{target}"),
                Some(Value::Number(published)) => format!("{published}:{target}"),
                _ => target.to_string(),
            })
        }
    };
    Some(ComposeFile {
        path: PathBuf::new(),
        project: project.to_string(),
        services: services
            .iter()
            .filter_map(|(name, service)| {
                Some(ComposeService {
                    name: name.as_str()?.to_string(),
                    image: service
                        .get("image")
                        .and_then(Value::as_str)
                        .filter(|_| service.get("build").is_none())
                        .map(str::to_string),
                    ports: service
                        .get("ports")
                        .and_then(Value::as_sequence)
                        .into_iter()
                        .flatten()
                        .filter_map(port)
                        .collect(),
                })
            })
            .collect(),
    })
}

impl ComposeFile {
    /// `compose --file packages/db/compose.yml up`: found from the root, run from its folder.
    pub fn args(&self, command: &[&str]) -> Vec<String> {
        ["compose", "--file"]
            .into_iter()
            .map(str::to_string)
            .chain([self.path.display().to_string()])
            .chain(command.iter().map(|arg| arg.to_string()))
            .collect()
    }
}

impl ImageFile {
    pub fn build_args(&self) -> Vec<String> {
        let context = if self.context.as_os_str().is_empty() {
            ".".to_string()
        } else {
            self.context.display().to_string()
        };
        vec![
            "build".into(),
            "--file".into(),
            self.path.display().to_string(),
            "--tag".into(),
            format!("{}:dev", self.name),
            context,
        ]
    }

    /// Whether `reference` (`localhost/shop-api:dev`) is this image.
    pub fn is_built_as(&self, reference: &str) -> bool {
        let last = reference.rsplit('/').next().unwrap_or(reference);
        last.split(':').next() == Some(self.name.as_str())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const COMPOSE: &str = "\
name: shop-live
services:
  db:
    image: postgres:17
    ports:
      - \"5432:5432\"
      - target: 80
        published: 8080
  api:
    image: shop/api
    build: ../..
";

    #[test]
    fn reads_the_services_of_a_compose_file() {
        let compose = parse_compose(COMPOSE, "db").unwrap();
        assert_eq!(compose.project, "shop-live");
        assert_eq!(compose.services[0].image.as_deref(), Some("postgres:17"));
        assert_eq!(compose.services[0].ports, ["5432:5432", "8080:80"]);
        // Built here, whatever the name it gets.
        assert_eq!(compose.services[1].image, None);
        let unnamed = parse_compose("name: ${X}\nservices: {}\n", "db").unwrap();
        assert_eq!(unnamed.project, "db");
        assert_eq!(parse_compose("a: 1\n", "db"), None);
    }

    #[test]
    fn names_a_project_after_its_folder() {
        assert_eq!(folder_name(Path::new("/tmp/Atelier Demo!")), "atelierdemo");
    }

    #[test]
    fn builds_a_monorepo_image_from_the_root() {
        let text = "FROM node\nCOPY --from=build /out /out\nCOPY package.json apps/api ./\n";
        let at_root = |path: &Path| {
            ["package.json", "apps/api"]
                .iter()
                .any(|p| path == Path::new(p))
        };
        assert_eq!(
            build_context(text, Path::new("apps/api"), at_root),
            PathBuf::new()
        );
        let beside = |path: &Path| path == Path::new("apps/api/package.json");
        assert_eq!(
            build_context(text, Path::new("apps/api"), beside),
            PathBuf::from("apps/api")
        );
        let all = "FROM node\nCOPY . .\nCMD node apps/api/server.js\n";
        assert_eq!(
            build_context(all, Path::new("apps/api"), |_| false),
            PathBuf::new()
        );
        assert_eq!(
            build_context("FROM node\nCOPY . .\n", Path::new("apps/api"), |_| false),
            PathBuf::from("apps/api")
        );
    }

    #[test]
    fn names_images_after_their_folder_and_variant() {
        let name = |dir: &str, file: &str| image_name(Path::new("/w/Shop"), Path::new(dir), file);
        assert_eq!(name("", "Dockerfile"), "shop");
        assert_eq!(name("apps/api", "Dockerfile"), "shop-api");
        assert_eq!(name("", "Dockerfile-worker"), "shop-worker");
        assert!(is_image_file("api.Dockerfile"));
        assert!(!is_image_file("Dockerfile.dockerignore"));
        assert!(!is_image_file("Dockerfiles"));
        let image = ImageFile {
            name: "shop-api".into(),
            ..ImageFile::default()
        };
        assert!(image.is_built_as("localhost/shop-api:dev"));
        assert!(!image.is_built_as("ghcr.io/acme/shop-api-old:1"));
    }

    #[test]
    fn finds_what_is_in_the_folders() {
        let root = std::env::temp_dir().join(format!("atelier-containers-{}", std::process::id()));
        std::fs::create_dir_all(root.join("packages/db")).unwrap();
        std::fs::create_dir_all(root.join("node_modules/lib")).unwrap();
        std::fs::write(root.join("packages/db/docker-compose.yml"), COMPOSE).unwrap();
        std::fs::write(root.join("node_modules/lib/Dockerfile"), "FROM a\n").unwrap();
        std::fs::write(root.join("Dockerfile"), "FROM a\n").unwrap();
        let files = find(&root);
        std::fs::remove_dir_all(&root).unwrap();
        assert_eq!(files.images.len(), 1);
        assert_eq!(
            files.composes[0].args(&["up", "--detach"]).join(" "),
            "compose --file packages/db/docker-compose.yml up --detach"
        );
    }
}
