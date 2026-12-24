//! Glue between the DevOps panel and the AI agent: session instructions, bundled skills, prompts.

use std::collections::HashMap;
use std::sync::Arc;

use agent_servers::SessionInstructions;
use agent_ui::AgentPanel;
use db::kvp::KeyValueStore;
use gpui::{App, Entity, EntityId, Global, PromptLevel, WeakEntity, Window};
use project::Project;
use workspace::Workspace;

use crate::{
    agent_context::{self, ContextInput},
    probes::{self, Snapshot},
    skills,
    state::DevOpsState,
};

const SKILLS_KEY: &str = "atelier_agent_skills";

const TOOLS: [&str; 12] = [
    "kubectl",
    "helm",
    "terraform",
    "tofu",
    "trivy",
    "docker",
    "podman",
    "ansible",
    "argocd",
    "gh",
    "glab",
    "az",
];

/// The DevOps state of each open project, so session instructions describe the right one.
#[derive(Default)]
struct Registry(HashMap<EntityId, WeakEntity<DevOpsState>>);

impl Global for Registry {}

pub fn init(cx: &mut App) {
    cx.set_global(Registry::default());
    cx.set_global(SessionInstructions(Arc::new(session_instructions)));
}

pub fn register(project: &Entity<Project>, state: &Entity<DevOpsState>, cx: &mut App) {
    let registry = cx.default_global::<Registry>();
    registry.0.retain(|_, state| state.upgrade().is_some());
    registry.0.insert(project.entity_id(), state.downgrade());
}

pub fn skills_enabled(cx: &App) -> Option<bool> {
    KeyValueStore::global(cx)
        .read_kvp(SKILLS_KEY)
        .ok()
        .flatten()
        .map(|value| value == "1")
}

pub fn set_skills_enabled(enabled: bool, cx: &App) {
    let kvp = KeyValueStore::global(cx);
    db::write_and_log(cx, move || async move {
        kvp.write_kvp(SKILLS_KEY.into(), if enabled { "1" } else { "0" }.into())
            .await
    });
}

/// Asks once, at the first start, whether the agent gets Atelier's DevOps skills.
pub fn ask_about_skills(window: &mut Window, cx: &mut App) {
    if skills_enabled(cx).is_some() || skills::bundled_dir().is_none() {
        return;
    }
    // Remember the question at once: a second window opening meanwhile must not ask again.
    set_skills_enabled(false, cx);
    let answer = window.prompt(
        PromptLevel::Info,
        "Give the AI agent Atelier's DevOps skills?",
        Some(
            "Atelier ships guides for Kubernetes, Helm, Terraform, CI, Docker, Ansible and more. \
             The agent reads one when a task needs it, only inside Atelier. You can change this \
             later with the command \"atelier dashboard: toggle agent skills\".",
        ),
        &["Yes", "No"],
        cx,
    );
    cx.spawn(async move |cx| {
        if answer.await == Ok(0) {
            cx.update(|cx| set_skills_enabled(true, cx));
        }
    })
    .detach();
}

fn session_instructions(project: &Entity<Project>, cx: &App) -> Option<String> {
    let state = cx
        .try_global::<Registry>()?
        .0
        .get(&project.entity_id())?
        .upgrade()?;
    let state = state.read(cx);
    let root = state.root(cx)?;
    let entries = skills::project_entries(&root);
    let tools: Vec<&str> = TOOLS
        .into_iter()
        .filter(|tool| which::which(tool).is_ok())
        .collect();
    let snapshot = state.snapshot.clone();
    let kubernetes = snapshot
        .as_deref()
        .and_then(|snapshot: &Snapshot| snapshot.kubernetes.as_ref()?.as_ref().ok());
    let helm_chart = snapshot
        .as_deref()
        .and_then(|snapshot| snapshot.helm.as_ref()?.as_ref().ok())
        .is_some_and(|helm| !helm.charts.is_empty());
    let ci = if entries.iter().any(|entry| entry == ".gitlab-ci.yml") {
        Some("GitLab CI (.gitlab-ci.yml)")
    } else if root.join(".github/workflows").is_dir() {
        Some("GitHub Actions (.github/workflows)")
    } else {
        None
    };
    let ranked = (skills_enabled(cx) == Some(true))
        .then(skills::bundled_dir)
        .flatten()
        .map(|dir| skills::rank(&skills::load(&dir), &entries));
    let project_path = root.display().to_string();
    let namespace = state.kubernetes_namespace.clone();
    let kubeconfig = probes::project_kubeconfig(&root)
        .filter(|_| kubernetes.is_some())
        .map(|path| path.display().to_string());
    Some(agent_context::instructions(&ContextInput {
        project: Some(&project_path),
        tools,
        kube_context: kubernetes.map(|kubernetes| kubernetes.context.as_ref()),
        namespace: namespace.as_deref(),
        kubeconfig: kubeconfig.as_deref(),
        helm_chart,
        ci,
        skills: ranked
            .as_ref()
            .map(|(relevant, others)| (relevant.as_slice(), others.as_slice())),
    }))
}

/// Opens a new agent thread with `prompt` in its message box, for the user to read and send.
pub fn open_thread(
    workspace: &mut Workspace,
    prompt: &str,
    window: &mut Window,
    cx: &mut gpui::Context<Workspace>,
) {
    let prompt = prompt.to_string();
    if let Some(panel) = workspace.focus_panel::<AgentPanel>(window, cx) {
        panel.update(cx, |panel, cx| {
            panel.new_agent_thread_with_prompt(prompt, window, cx);
        });
    }
}
