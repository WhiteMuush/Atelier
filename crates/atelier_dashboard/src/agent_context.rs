//! The instructions Atelier adds to the AI agent's own at every new session.

use std::fmt::Write as _;

use crate::skills::Skill;

#[derive(Default)]
pub struct ContextInput<'a> {
    pub project: Option<&'a str>,
    pub tools: Vec<&'a str>,
    pub kube_context: Option<&'a str>,
    pub namespace: Option<&'a str>,
    /// The project's own kubeconfig, which the agent's shell does not use by itself.
    pub kubeconfig: Option<&'a str>,
    pub helm_chart: bool,
    pub ci: Option<&'a str>,
    /// Skills matching the project first, then the others. `None` when skills are turned off.
    pub skills: Option<(&'a [Skill], &'a [Skill])>,
}

pub fn instructions(input: &ContextInput) -> String {
    let mut text = String::from(
        "# You are running inside Atelier\n\n\
         Atelier is a DevOps code editor. Next to the editor, its DevOps panel has tabs for CI, \
         containers (Docker or Podman), Kubernetes, Helm, Terraform, Ansible and Security (trivy). The user \
         can send you security findings and failing workloads from that panel. Commands you run \
         execute on the user's machine, with the user's credentials.\n",
    );

    text.push_str("\n## Project\n\n");
    if let Some(project) = input.project {
        let _ = writeln!(text, "- Folder: `{project}`");
    }
    if input.tools.is_empty() {
        text.push_str("- No DevOps command line tool found on this machine.\n");
    } else {
        let _ = writeln!(text, "- Tools installed: {}", input.tools.join(", "));
    }
    if let Some(context) = input.kube_context {
        let namespace = input.namespace.unwrap_or("every namespace");
        let _ = writeln!(
            text,
            "- Kubernetes context: `{context}`, namespace shown in the panel: {namespace}"
        );
    }
    if let Some(kubeconfig) = input.kubeconfig {
        let _ = writeln!(
            text,
            "- This context lives in the project's kubeconfig: run kubectl and helm with \
             KUBECONFIG={kubeconfig}"
        );
    }
    if input.helm_chart {
        text.push_str("- The project contains a Helm chart.\n");
    }
    if let Some(ci) = input.ci {
        let _ = writeln!(text, "- CI: {ci}");
    }

    text.push_str(
        "\n## Production\n\n\
         A Kubernetes context, namespace or registry whose name contains `prod`, `prd` or `live` \
         is production. On production, only run commands that read (get, describe, logs, events, \
         diff, plan, helm get or history). Any change (apply, delete, restart, scale, helm \
         upgrade, install, rollback or uninstall, terraform apply, image push) needs the user's \
         explicit approval in this conversation, after you have shown the exact command.\n",
    );
    if input
        .kube_context
        .is_some_and(crate::production::is_production)
    {
        text.push_str("\nThe current Kubernetes context is production.\n");
    }

    if let Some((relevant, others)) = input.skills
        && !(relevant.is_empty() && others.is_empty())
    {
        text.push_str(
            "\n## Atelier DevOps skills\n\n\
             Atelier ships DevOps skills: Markdown guides with conventions and checklists. When a \
             task matches a skill, read its SKILL.md before you answer or write code, and follow \
             it. Read only the skills the task needs.\n",
        );
        if !relevant.is_empty() {
            text.push_str("\nMatching this project:\n\n");
            list_skills(&mut text, relevant);
        }
        if !others.is_empty() {
            text.push_str("\nOthers:\n\n");
            list_skills(&mut text, others);
        }
    }
    text
}

fn list_skills(text: &mut String, skills: &[Skill]) {
    for skill in skills {
        let description = first_sentence(&skill.description);
        let _ = writeln!(
            text,
            "- {} ({}): {description}",
            skill.name,
            skill.path.display()
        );
    }
}

// Descriptions end with long trigger lists; the first sentence is enough to choose.
fn first_sentence(description: &str) -> &str {
    match description.find(". ") {
        Some(end) => &description[..=end],
        None => description,
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::*;

    fn skill(name: &str, description: &str) -> Skill {
        Skill {
            name: name.into(),
            description: description.into(),
            path: PathBuf::from(format!("/app/skills/{name}/SKILL.md")),
        }
    }

    #[test]
    fn describes_the_project_and_production_rule() {
        let text = instructions(&ContextInput {
            project: Some("/src/shop"),
            tools: vec!["kubectl", "helm"],
            kube_context: Some("eks-prod"),
            namespace: Some("shop"),
            kubeconfig: Some("/src/shop/.kube/vm.yaml"),
            helm_chart: true,
            ci: Some("GitLab CI"),
            skills: None,
        });
        assert!(text.contains("running inside Atelier"));
        assert!(text.contains("Tools installed: kubectl, helm"));
        assert!(
            text.contains("Kubernetes context: `eks-prod`, namespace shown in the panel: shop")
        );
        assert!(text.contains("KUBECONFIG=/src/shop/.kube/vm.yaml"));
        assert!(text.contains("The current Kubernetes context is production."));
        assert!(!text.contains("DevOps skills"));
    }

    #[test]
    fn lists_matching_skills_first_with_their_path() {
        let relevant = [skill(
            "helm-chart-builder",
            "Use for Helm charts. Also triggers on helm.",
        )];
        let others = [skill("docker-guide", "Docker best practices")];
        let text = instructions(&ContextInput {
            skills: Some((&relevant, &others)),
            ..Default::default()
        });
        let helm = text
            .find("- helm-chart-builder (/app/skills/helm-chart-builder/SKILL.md): Use for Helm charts.\n")
            .expect("helm skill listed");
        let docker = text.find("- docker-guide").expect("docker skill listed");
        assert!(helm < docker);
        assert!(!text.contains("Also triggers"));
        assert!(!text.contains("current Kubernetes context is production"));
    }
}
