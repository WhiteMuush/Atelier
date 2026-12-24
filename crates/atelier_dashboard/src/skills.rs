//! The DevOps skills bundled with Atelier: Markdown files the agent reads when a task needs one.

use std::path::{Path, PathBuf};

#[derive(Clone, Debug, PartialEq)]
pub struct Skill {
    pub name: String,
    pub description: String,
    pub path: PathBuf,
}

/// Project entries that make a skill relevant. `*.ext` matches a file extension.
const MARKERS: &[(&str, &[&str])] = &[
    (
        "terraform-guide",
        &["*.tf", "*.tfvars", ".terraform.lock.hcl"],
    ),
    ("helm-chart-builder", &["Chart.yaml", "charts"]),
    ("gitlab-ci-guide", &[".gitlab-ci.yml"]),
    ("github-actions-expert", &[".github"]),
    (
        "docker-guide",
        &[
            "Dockerfile",
            "Containerfile",
            "compose.yaml",
            "compose.yml",
            "docker-compose.yaml",
            "docker-compose.yml",
        ],
    ),
    ("docker-swarm-guide", &["docker-stack.yml", "stack.yml"]),
    (
        "kubernetes-guide",
        &[
            "k8s",
            "kubernetes",
            "manifests",
            "kustomization.yaml",
            "kustomization.yml",
            "skaffold.yaml",
        ],
    ),
    ("kubernetes-hardening", &["kyverno", "falco"]),
    (
        "devsecops-pipeline",
        &[
            ".gitleaks.toml",
            ".gitleaksignore",
            ".semgrepignore",
            ".trivyignore",
            ".trivyignore.yaml",
            "trivy.yaml",
        ],
    ),
    ("secrets-management", &[".sops.yaml"]),
    ("supply-chain-security", &["cosign.pub"]),
    (
        "ansible-playbook-builder",
        &[
            "ansible.cfg",
            "playbook.yml",
            "site.yml",
            "roles",
            "inventory",
        ],
    ),
    (
        "argocd-guide",
        &["argocd", "argo-cd", "applicationset.yaml"],
    ),
    ("makefile-builder", &["Makefile", "justfile"]),
    ("bash-script-builder", &["*.sh"]),
    (
        "prometheus-grafana-setup",
        &["prometheus.yml", "grafana", "alertmanager.yml"],
    ),
    ("azure-cloud-advisor", &["azure-pipelines.yml", "*.bicep"]),
];

/// Where the editor installed its skills: `<app>/share/atelier/skills`, next to `libexec/`.
pub fn bundled_dir() -> Option<PathBuf> {
    if let Some(dir) = std::env::var_os("ATELIER_SKILLS_DIR") {
        return Some(PathBuf::from(dir));
    }
    let exe = std::env::current_exe().ok()?;
    let dir = exe.parent()?.parent()?.join("share/atelier/skills");
    dir.is_dir().then_some(dir)
}

pub fn load(dir: &Path) -> Vec<Skill> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut skills: Vec<Skill> = entries
        .filter_map(|entry| {
            let path = entry.ok()?.path().join("SKILL.md");
            let text = std::fs::read_to_string(&path).ok()?;
            let (name, description) = parse_front_matter(&text)?;
            Some(Skill {
                name,
                description,
                path,
            })
        })
        .collect();
    skills.sort_by(|left, right| left.name.cmp(&right.name));
    skills
}

pub fn parse_front_matter(text: &str) -> Option<(String, String)> {
    let rest = text.strip_prefix("---")?.trim_start_matches(['\r', '\n']);
    let end = rest.find("\n---")?;
    let mut name = None;
    let mut description = None;
    for line in rest[..end].lines() {
        if let Some(value) = line.strip_prefix("name:") {
            name = Some(unquote(value));
        } else if let Some(value) = line.strip_prefix("description:") {
            description = Some(unquote(value));
        }
    }
    let name = name.filter(|name| !name.is_empty())?;
    Some((name, description.unwrap_or_default()))
}

fn unquote(value: &str) -> String {
    let value = value.trim();
    value
        .strip_prefix('"')
        .and_then(|inner| inner.strip_suffix('"'))
        .unwrap_or(value)
        .to_string()
}

/// Splits skills into those the project's top-level entries point to, and the others.
pub fn rank(skills: &[Skill], entries: &[String]) -> (Vec<Skill>, Vec<Skill>) {
    skills
        .iter()
        .cloned()
        .partition(|skill| is_relevant(&skill.name, entries))
}

fn is_relevant(skill: &str, entries: &[String]) -> bool {
    let Some((_, markers)) = MARKERS.iter().find(|(name, _)| *name == skill) else {
        return false;
    };
    markers.iter().any(|marker| {
        entries.iter().any(|entry| match marker.strip_prefix('*') {
            Some(extension) => entry.ends_with(extension),
            None => entry == marker,
        })
    })
}

/// Top-level names of the project root, used to rank skills.
pub fn project_entries(root: &Path) -> Vec<String> {
    std::fs::read_dir(root)
        .map(|entries| {
            entries
                .filter_map(|entry| entry.ok()?.file_name().into_string().ok())
                .collect()
        })
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn skill(name: &str) -> Skill {
        Skill {
            name: name.into(),
            description: String::new(),
            path: PathBuf::from(format!("/skills/{name}/SKILL.md")),
        }
    }

    #[test]
    fn reads_name_and_description() {
        let text =
            "---\nname: helm-chart-builder\ndescription: \"Use for Helm charts.\"\n---\n\n# Helm";
        assert_eq!(
            parse_front_matter(text),
            Some(("helm-chart-builder".into(), "Use for Helm charts.".into()))
        );
    }

    #[test]
    fn rejects_files_without_front_matter_or_name() {
        assert_eq!(parse_front_matter("# Title"), None);
        assert_eq!(parse_front_matter("---\ndescription: x\n---\n"), None);
    }

    #[test]
    fn ranks_skills_by_project_files() {
        let skills = [
            skill("docker-guide"),
            skill("helm-chart-builder"),
            skill("terraform-guide"),
        ];
        let entries = ["main.tf".to_string(), "Chart.yaml".to_string()];
        let (relevant, others) = rank(&skills, &entries);
        let names = |list: &[Skill]| list.iter().map(|s| s.name.clone()).collect::<Vec<_>>();
        assert_eq!(names(&relevant), ["helm-chart-builder", "terraform-guide"]);
        assert_eq!(names(&others), ["docker-guide"]);
    }

    /// Characters, about 550 tokens. A longer guide belongs in a file read on demand.
    const SKILL_BUDGET: usize = 2000;

    #[test]
    fn bundled_skills_are_complete_and_short() {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../atelier/skills");
        let folders = std::fs::read_dir(&dir)
            .expect("the skills are in the repository")
            .filter_map(Result::ok)
            .filter(|entry| entry.path().is_dir())
            .count();
        let skills = load(&dir);
        assert_eq!(skills.len(), folders, "a SKILL.md is missing or unreadable");
        for skill in &skills {
            let text = std::fs::read_to_string(&skill.path).expect("the skill is readable");
            let folder = skill.path.parent().and_then(Path::file_name);
            assert_eq!(folder, Some(skill.name.as_ref()));
            assert!(!skill.description.is_empty(), "{}", skill.name);
            assert!(
                text.chars().count() <= SKILL_BUDGET,
                "{} is too long: move details to another file of its folder",
                skill.name
            );
        }
        for (name, _) in MARKERS {
            assert!(
                skills.iter().any(|skill| skill.name == *name),
                "no skill is named {name}"
            );
        }
    }
}
