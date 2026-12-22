//! Reads a GitLab CI or GitHub Actions configuration into one model: jobs in columns, the
//! links between them, and a DevSecOps audit. Pure, so it is unit tested.

use std::path::{Path, PathBuf};

use crate::Tool;
use serde_yaml::{Mapping, Value};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Provider {
    GitLab,
    GitHub,
}

impl Provider {
    pub fn label(self) -> &'static str {
        match self {
            Provider::GitLab => "GitLab CI",
            Provider::GitHub => "GitHub Actions",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Role {
    Lint,
    Test,
    Security,
    Build,
    SupplyChain,
    Deploy,
    Other,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Job {
    pub name: String,
    pub stage: String,
    pub needs: Vec<String>,
    pub image: Option<String>,
    pub environment: Option<String>,
    pub manual: bool,
    pub role: Role,
    pub file: PathBuf,
    pub line: Option<u32>,
}

impl Job {
    /// The tool the job runs, when its name or image says so.
    pub fn tool(&self) -> Option<Tool> {
        let text = format!(
            "{} {}",
            self.name,
            self.image.as_deref().unwrap_or_default()
        );
        let text = text.to_lowercase();
        let has = |tools: &[&str]| {
            text.split(|c: char| !c.is_ascii_alphanumeric())
                .any(|word| tools.contains(&word))
        };
        [
            (Tool::Security, &["trivy"][..]),
            (Tool::Terraform, &["terraform", "tofu", "opentofu"]),
            (Tool::Ansible, &["ansible"]),
            (Tool::Helm, &["helm"]),
            (Tool::Kubernetes, &["kubectl", "kubernetes", "k8s"]),
            (Tool::Docker, &["docker", "buildx", "dockerfile"]),
        ]
        .into_iter()
        .find_map(|(tool, words)| has(words).then_some(tool))
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Pipeline {
    pub provider: Provider,
    /// Column titles, in execution order.
    pub columns: Vec<String>,
    /// Indices into `jobs`, one list per column.
    pub layout: Vec<Vec<usize>>,
    pub jobs: Vec<Job>,
    /// (from, to) indices into `jobs`.
    pub edges: Vec<(usize, usize)>,
    /// The configuration, all files joined, for the audit and the agent.
    pub source: String,
}

/// Finds the CI configuration of a project.
pub fn config_files(root: &Path) -> Option<(Provider, Vec<PathBuf>)> {
    let gitlab = root.join(".gitlab-ci.yml");
    if gitlab.is_file() {
        return Some((Provider::GitLab, vec![gitlab]));
    }
    let mut workflows: Vec<PathBuf> = std::fs::read_dir(root.join(".github/workflows"))
        .ok()?
        .filter_map(|entry| entry.ok().map(|entry| entry.path()))
        .filter(|path| {
            matches!(
                path.extension().and_then(|extension| extension.to_str()),
                Some("yml" | "yaml")
            )
        })
        .collect();
    workflows.sort();
    (!workflows.is_empty()).then_some((Provider::GitHub, workflows))
}

pub fn load(root: &Path) -> Option<anyhow::Result<Pipeline>> {
    let (provider, files) = config_files(root)?;
    let sources: Vec<(PathBuf, String)> = files
        .into_iter()
        .filter_map(|file| Some((file.clone(), std::fs::read_to_string(&file).ok()?)))
        .collect();
    Some(match provider {
        Provider::GitLab => {
            let (file, text) = &sources[0];
            parse_gitlab(file, text)
        }
        Provider::GitHub => parse_github(&sources),
    })
}

const GITLAB_KEYWORDS: [&str; 12] = [
    "stages",
    "variables",
    "default",
    "include",
    "workflow",
    "image",
    "services",
    "cache",
    "before_script",
    "after_script",
    "pages",
    "spec",
];

fn str_of(value: &Value) -> Option<String> {
    match value {
        Value::String(text) => Some(text.clone()),
        Value::Mapping(map) => map
            .get("name")
            .or_else(|| map.get("image"))
            .and_then(Value::as_str)
            .map(str::to_string),
        _ => None,
    }
}

fn get<'a>(map: &'a Mapping, key: &str) -> Option<&'a Value> {
    map.get(Value::String(key.to_string()))
}

fn strings(value: Option<&Value>) -> Vec<String> {
    match value {
        Some(Value::String(text)) => vec![text.clone()],
        Some(Value::Sequence(items)) => items
            .iter()
            .filter_map(|item| match item {
                Value::String(text) => Some(text.clone()),
                Value::Mapping(map) => get(map, "job").and_then(Value::as_str).map(str::to_string),
                _ => None,
            })
            .collect(),
        _ => Vec::new(),
    }
}

fn line_of(text: &str, key: &str, indent: usize) -> Option<u32> {
    let prefix = format!("{}{key}:", " ".repeat(indent));
    text.lines()
        .position(|line| line.starts_with(&prefix))
        .map(|index| index as u32 + 1)
}

fn is_manual(job: &Mapping) -> bool {
    let when_manual = |map: &Mapping| get(map, "when").and_then(Value::as_str) == Some("manual");
    when_manual(job)
        || matches!(get(job, "rules"), Some(Value::Sequence(rules)) if rules.iter().any(|rule| rule.as_mapping().is_some_and(when_manual)))
}

pub fn role_of(name: &str, body: &str) -> Role {
    let text = format!("{name} {body}").to_lowercase();
    let has = |words: &[&str]| words.iter().any(|word| text.contains(word));
    let name = name.to_lowercase();
    let named = |words: &[&str]| words.iter().any(|word| name.contains(word));
    if named(&["deploy", "release", "rollout", "promote"])
        || has(&["helm upgrade", "kubectl apply", "argocd app"])
    {
        Role::Deploy
    } else if has(&[
        "sbom",
        "syft",
        "cyclonedx",
        "cosign",
        "notation sign",
        "provenance",
    ]) {
        Role::SupplyChain
    } else if has(&[
        "sast",
        "secret",
        "gitleaks",
        "trufflehog",
        "semgrep",
        "codeql",
        "trivy",
        "grype",
        "dependency",
        "audit",
        "snyk",
        "sonar",
        "scan",
        "dast",
        "zap",
    ]) {
        Role::Security
    } else if named(&[
        "lint",
        "fmt",
        "format",
        "check-style",
        "hadolint",
        "shellcheck",
    ]) {
        Role::Lint
    } else if named(&["test", "spec", "unit", "e2e", "coverage"]) {
        Role::Test
    } else if named(&["build", "compile", "package", "image", "docker", "kaniko"]) {
        Role::Build
    } else {
        Role::Other
    }
}

pub fn parse_gitlab(file: &Path, text: &str) -> anyhow::Result<Pipeline> {
    let root: Value = serde_yaml::from_str(text)?;
    let root = root
        .as_mapping()
        .ok_or_else(|| anyhow::anyhow!("the file is not a YAML mapping"))?;
    let mut stages = strings(get(root, "stages"));
    if stages.is_empty() {
        stages = vec!["build".into(), "test".into(), "deploy".into()];
    }
    stages.insert(0, ".pre".into());
    stages.push(".post".into());
    let default_image = get(root, "image")
        .or_else(|| {
            get(root, "default")
                .and_then(Value::as_mapping)
                .and_then(|d| get(d, "image"))
        })
        .and_then(str_of);

    // Hidden jobs (`.name`) are templates; `extends` copies their keys.
    let templates = |name: &str| get(root, name).and_then(Value::as_mapping);
    let mut jobs = Vec::new();
    for (key, value) in root {
        let (Some(name), Some(body)) = (key.as_str(), value.as_mapping()) else {
            continue;
        };
        if name.starts_with('.') || GITLAB_KEYWORDS.contains(&name) {
            continue;
        }
        let mut merged = Mapping::new();
        for parent in strings(get(body, "extends")) {
            if let Some(template) = templates(&parent) {
                merged.extend(template.clone());
            }
        }
        merged.extend(body.clone());
        if get(&merged, "script").is_none() && get(&merged, "trigger").is_none() {
            continue;
        }
        let body_text = serde_yaml::to_string(&merged).unwrap_or_default();
        jobs.push(Job {
            name: name.to_string(),
            stage: get(&merged, "stage")
                .and_then(Value::as_str)
                .unwrap_or("test")
                .to_string(),
            needs: strings(get(&merged, "needs")),
            image: get(&merged, "image")
                .and_then(str_of)
                .or_else(|| default_image.clone()),
            environment: get(&merged, "environment").and_then(str_of),
            manual: is_manual(&merged),
            role: role_of(name, &body_text),
            file: file.to_path_buf(),
            line: line_of(text, name, 0),
        });
    }

    let layout: Vec<Vec<usize>> = stages
        .iter()
        .map(|stage| {
            jobs.iter()
                .enumerate()
                .filter(|(_, job)| &job.stage == stage)
                .map(|(index, _)| index)
                .collect()
        })
        .collect();
    let (columns, layout): (Vec<String>, Vec<Vec<usize>>) = stages
        .into_iter()
        .zip(layout)
        .filter(|(_, jobs)| !jobs.is_empty())
        .unzip();

    // A job with `needs` waits for those jobs only; otherwise for the whole previous stage.
    let mut edges = Vec::new();
    for (column, indices) in layout.iter().enumerate() {
        for &to in indices {
            if jobs[to].needs.is_empty() {
                if column > 0 {
                    edges.extend(layout[column - 1].iter().map(|&from| (from, to)));
                }
            } else {
                edges.extend(
                    jobs[to]
                        .needs
                        .iter()
                        .filter_map(|need| jobs.iter().position(|job| &job.name == need))
                        .map(|from| (from, to)),
                );
            }
        }
    }
    Ok(Pipeline {
        provider: Provider::GitLab,
        columns,
        layout,
        jobs,
        edges,
        source: text.to_string(),
    })
}

pub fn parse_github(files: &[(PathBuf, String)]) -> anyhow::Result<Pipeline> {
    let mut jobs: Vec<Job> = Vec::new();
    let mut source = String::new();
    for (file, text) in files {
        source.push_str(text);
        source.push('\n');
        let root: Value = serde_yaml::from_str(text)?;
        let Some(job_map) = root
            .as_mapping()
            .and_then(|root| get(root, "jobs"))
            .and_then(Value::as_mapping)
        else {
            continue;
        };
        let workflow = file
            .file_stem()
            .and_then(|stem| stem.to_str())
            .unwrap_or("workflow")
            .to_string();
        for (key, value) in job_map {
            let (Some(name), Some(body)) = (key.as_str(), value.as_mapping()) else {
                continue;
            };
            let body_text = serde_yaml::to_string(body).unwrap_or_default();
            let environment = get(body, "environment").and_then(str_of);
            jobs.push(Job {
                name: name.to_string(),
                stage: workflow.clone(),
                needs: strings(get(body, "needs")),
                image: get(body, "container").and_then(str_of).or_else(|| {
                    get(body, "runs-on")
                        .and_then(Value::as_str)
                        .map(str::to_string)
                }),
                // Environments with required reviewers are the manual gate on GitHub.
                manual: environment.is_some(),
                environment,
                role: role_of(name, &body_text),
                file: file.clone(),
                line: line_of(text, name, 2),
            });
        }
    }

    // Columns are dependency depths: a job sits one column after the deepest job it needs.
    let mut depth = vec![0usize; jobs.len()];
    for _ in 0..jobs.len() {
        for index in 0..jobs.len() {
            let deepest = jobs[index]
                .needs
                .iter()
                .filter_map(|need| {
                    jobs.iter()
                        .position(|job| &job.name == need && job.file == jobs[index].file)
                })
                .map(|from| depth[from] + 1)
                .max()
                .unwrap_or(0);
            depth[index] = deepest;
        }
    }
    let columns_count = depth.iter().max().map_or(0, |max| max + 1);
    let layout: Vec<Vec<usize>> = (0..columns_count)
        .map(|column| {
            (0..jobs.len())
                .filter(|&index| depth[index] == column)
                .collect()
        })
        .collect();
    let columns = (0..columns_count)
        .map(|column| format!("Step {}", column + 1))
        .collect();
    let edges = jobs
        .iter()
        .enumerate()
        .flat_map(|(to, job)| {
            job.needs
                .iter()
                .filter_map(|need| {
                    jobs.iter()
                        .position(|other| &other.name == need && other.file == job.file)
                })
                .map(move |from| (from, to))
                .collect::<Vec<_>>()
        })
        .collect();
    Ok(Pipeline {
        provider: Provider::GitHub,
        columns,
        layout,
        jobs,
        edges,
        source,
    })
}

#[derive(Clone, Debug, PartialEq)]
pub struct Check {
    pub label: &'static str,
    pub passed: bool,
    /// Where a missing job belongs: shown as a ghost card in that role's column.
    pub missing_role: Option<Role>,
}

pub fn audit(pipeline: &Pipeline) -> Vec<Check> {
    let text = pipeline.source.to_lowercase();
    let has = |words: &[&str]| words.iter().any(|word| text.contains(word));
    let role = |role: Role| pipeline.jobs.iter().any(|job| job.role == role);
    let job = |label: &'static str, passed: bool, role: Role| Check {
        label,
        passed,
        missing_role: (!passed).then_some(role),
    };
    let rule = |label: &'static str, passed: bool| Check {
        label,
        passed,
        missing_role: None,
    };
    let production_jobs: Vec<&Job> = pipeline
        .jobs
        .iter()
        .filter(|job| {
            job.environment
                .as_deref()
                .is_some_and(crate::production::is_production)
        })
        .collect();
    let unpinned = pipeline.jobs.iter().any(|job| {
        job.image.as_deref().is_some_and(|image| {
            let name = image.rsplit('/').next().unwrap_or(image);
            !image.contains('@')
                && (!name.contains(':') || name.ends_with(":latest"))
                && !image.starts_with("ubuntu-")
                && !image.starts_with("windows-")
                && !image.starts_with("macos-")
        })
    });
    let plaintext_secret = pipeline.source.lines().any(|line| {
        let line = line.trim();
        let Some((key, value)) = line.split_once(':') else {
            return false;
        };
        let key = key.trim().to_uppercase();
        let value = value.trim().trim_matches(['"', '\'']);
        ["PASSWORD", "TOKEN", "SECRET", "API_KEY", "PRIVATE_KEY"]
            .iter()
            .any(|word| key.ends_with(word))
            && value.len() >= 8
            && !value.contains('$')
    });
    vec![
        job("Lint", role(Role::Lint) || has(&["lint"]), Role::Lint),
        job("Tests", role(Role::Test), Role::Test),
        job(
            "SAST (semgrep, CodeQL, GitLab SAST)",
            has(&["sast", "semgrep", "codeql", "sonar"]),
            Role::Security,
        ),
        job(
            "Secret detection (gitleaks)",
            has(&[
                "secret_detection",
                "secret-detection",
                "gitleaks",
                "trufflehog",
            ]),
            Role::Security,
        ),
        job(
            "Dependency scan",
            has(&[
                "dependency_scanning",
                "dependency-scanning",
                "trivy fs",
                "osv-scanner",
                "npm audit",
                "cargo audit",
                "pip-audit",
                "snyk",
            ]),
            Role::Security,
        ),
        job(
            "Container image scan",
            has(&[
                "container_scanning",
                "container-scanning",
                "trivy image",
                "grype",
            ]),
            Role::Security,
        ),
        job(
            "SBOM (syft, CycloneDX)",
            has(&["sbom", "syft", "cyclonedx"]),
            Role::SupplyChain,
        ),
        job(
            "Image signing (cosign)",
            has(&["cosign", "notation sign"]),
            Role::SupplyChain,
        ),
        rule(
            "Production deploy behind a manual gate",
            production_jobs.iter().all(|job| job.manual),
        ),
        rule("Images pinned to a version or digest", !unpinned),
        rule(
            "No plaintext secret in the configuration",
            !plaintext_secret,
        ),
        rule(
            "Artifacts expire",
            !has(&["artifacts:"]) || has(&["expire_in", "retention-days"]),
        ),
        rule(
            "Outdated runs are cancelled",
            match pipeline.provider {
                Provider::GitLab => has(&["interruptible"]),
                Provider::GitHub => has(&["concurrency"]),
            },
        ),
    ]
}

/// What the agent gets to fix the pipeline, or to write one.
pub fn fix_prompt(pipeline: &Pipeline, checks: &[Check]) -> String {
    let skill = match pipeline.provider {
        Provider::GitLab => "gitlab-ci-guide",
        Provider::GitHub => "github-actions-expert",
    };
    let missing: Vec<&str> = checks
        .iter()
        .filter(|check| !check.passed)
        .map(|check| check.label)
        .collect();
    let mut prompt = format!(
        "Make this {} pipeline professional and DevSecOps grade.\n\n\
         First read the Atelier skill `{skill}` (and `docker-guide` or `helm-chart-builder` when \
         the pipeline builds images or deploys charts), then follow it.\n\n",
        pipeline.provider.label()
    );
    if missing.is_empty() {
        prompt.push_str(
            "Atelier's audit found nothing missing; review it against the skill anyway.\n",
        );
    } else {
        prompt.push_str("Atelier's audit found these gaps:\n\n");
        for label in missing {
            prompt.push_str(&format!("- {label}\n"));
        }
    }
    prompt.push_str(
        "\nKeep the existing jobs working. Explain each change in one line, then edit the file. \
         Use pinned image versions, keep secrets in CI variables, and put production deploys \
         behind a manual, protected step.\n",
    );
    prompt
}

pub fn create_prompt(entries: &[String]) -> String {
    let provider =
        "GitLab CI (.gitlab-ci.yml) unless the repository is on GitHub, then GitHub Actions";
    format!(
        "This project has no CI/CD pipeline. Write a professional, DevSecOps grade one with \
         {provider}.\n\n\
         First read the matching Atelier skill (`gitlab-ci-guide` or `github-actions-expert`), \
         plus `docker-guide`, `helm-chart-builder` or `terraform-guide` if the project has a \
         Dockerfile, a chart or Terraform files. Project root entries: {}.\n\n\
         The chain must cover: lint, tests, SAST, secret detection, dependency scan, build, \
         image scan, SBOM, image signing, then deploy to staging and to production behind a \
         manual, protected step. Pin image versions, cache dependencies, make artifacts expire, \
         cancel outdated runs, and keep secrets in CI variables. Explain the stages in a short \
         list, then create the file.\n",
        entries.join(", ")
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_the_tool_of_a_job_only_when_it_is_written() {
        let tool = |name: &str, image: Option<&str>| {
            Job {
                name: name.into(),
                stage: "deploy".into(),
                needs: Vec::new(),
                image: image.map(String::from),
                environment: None,
                manual: false,
                role: Role::Deploy,
                file: PathBuf::new(),
                line: None,
            }
            .tool()
        };
        assert_eq!(tool("deploy", Some("alpine/helm:3.16")), Some(Tool::Helm));
        assert_eq!(tool("terraform-plan", None), Some(Tool::Terraform));
        assert_eq!(
            tool("scan", Some("aquasec/trivy:0.58")),
            Some(Tool::Security)
        );
        assert_eq!(tool("build", Some("docker:27")), Some(Tool::Docker));
        assert_eq!(tool("helmet-tests", None), None);
        assert_eq!(tool("unit-tests", Some("node:22")), None);
    }

    const GITLAB: &str = r#"
stages: [lint, test, build, deploy]
image: node:22
.deploy_template:
  stage: deploy
  image: alpine/helm:3.16
lint:
  stage: lint
  script: npm run lint
unit-tests:
  stage: test
  script: npm test
semgrep:
  stage: test
  script: semgrep ci
build-image:
  stage: build
  image: docker:latest
  script: docker build -t app .
  artifacts:
    paths: [dist]
deploy-prod:
  extends: .deploy_template
  needs: [build-image]
  environment: { name: production }
  when: manual
  script: helm upgrade --install app ./chart
variables:
  DB_PASSWORD: "hunter2hunter2"
"#;

    #[test]
    fn reads_gitlab_stages_jobs_and_links() {
        let pipeline = parse_gitlab(Path::new(".gitlab-ci.yml"), GITLAB).expect("parsed");
        assert_eq!(pipeline.columns, ["lint", "test", "build", "deploy"]);
        let names = |column: usize| {
            pipeline.layout[column]
                .iter()
                .map(|&index| pipeline.jobs[index].name.as_str())
                .collect::<Vec<_>>()
        };
        assert_eq!(names(1), ["unit-tests", "semgrep"]);
        let deploy = pipeline
            .jobs
            .iter()
            .find(|job| job.name == "deploy-prod")
            .unwrap();
        assert_eq!(deploy.image.as_deref(), Some("alpine/helm:3.16"));
        assert_eq!(deploy.environment.as_deref(), Some("production"));
        assert!(deploy.manual);
        assert_eq!(deploy.role, Role::Deploy);
        assert_eq!(deploy.line, Some(22));
        let index = |name: &str| {
            pipeline
                .jobs
                .iter()
                .position(|job| job.name == name)
                .unwrap()
        };
        assert!(
            pipeline
                .edges
                .contains(&(index("lint"), index("unit-tests")))
        );
        assert!(
            pipeline
                .edges
                .contains(&(index("build-image"), index("deploy-prod")))
        );
        assert_eq!(
            pipeline
                .jobs
                .iter()
                .find(|job| job.name == "semgrep")
                .unwrap()
                .role,
            Role::Security
        );
    }

    #[test]
    fn audits_gitlab_pipeline() {
        let pipeline = parse_gitlab(Path::new(".gitlab-ci.yml"), GITLAB).expect("parsed");
        let checks = audit(&pipeline);
        let passed = |label: &str| {
            checks
                .iter()
                .find(|check| check.label.starts_with(label))
                .unwrap()
                .passed
        };
        assert!(passed("Lint"));
        assert!(passed("SAST"));
        assert!(!passed("Secret detection"));
        assert!(!passed("SBOM"));
        assert!(passed("Production deploy behind a manual gate"));
        assert!(!passed("Images pinned"));
        assert!(!passed("No plaintext secret"));
        assert!(!passed("Artifacts expire"));
        let ghost = checks
            .iter()
            .find(|check| check.label.starts_with("SBOM"))
            .unwrap();
        assert_eq!(ghost.missing_role, Some(Role::SupplyChain));
        let prompt = fix_prompt(&pipeline, &checks);
        assert!(prompt.contains("gitlab-ci-guide"));
        assert!(prompt.contains("- Secret detection (gitleaks)"));
    }

    #[test]
    fn reads_github_jobs_by_dependency_depth() {
        let workflow = r#"
on: push
concurrency: ci
jobs:
  lint:
    runs-on: ubuntu-24.04
    steps: [{ run: npm run lint }]
  test:
    runs-on: ubuntu-24.04
    needs: lint
    steps: [{ run: npm test }]
  deploy:
    runs-on: ubuntu-24.04
    needs: [test]
    environment: production
    steps: [{ run: ./deploy.sh }]
"#;
        let pipeline =
            parse_github(&[(PathBuf::from("ci.yml"), workflow.to_string())]).expect("parsed");
        assert_eq!(pipeline.columns.len(), 3);
        assert_eq!(pipeline.jobs[pipeline.layout[2][0]].name, "deploy");
        assert_eq!(pipeline.edges.len(), 2);
        let checks = audit(&pipeline);
        assert!(
            checks
                .iter()
                .find(|check| check.label.starts_with("Outdated"))
                .unwrap()
                .passed
        );
        assert!(
            checks
                .iter()
                .find(|check| check.label.starts_with("Images pinned"))
                .unwrap()
                .passed
        );
    }
}
