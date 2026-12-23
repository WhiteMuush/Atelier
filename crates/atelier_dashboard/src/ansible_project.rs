//! How the project itself starts Ansible: its Makefile targets and scripts, the inventory and
//! vault password they use, and what must be installed first. A bare `ansible-playbook` skips
//! all of it, and then fails or proves nothing.

use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
};

use serde::Deserialize;

use crate::{ansible, production};

const MAKEFILES: [&str; 3] = ["Makefile", "makefile", "GNUmakefile"];
const SETUP_TARGETS: [&str; 6] = ["setup", "install", "deps", "bootstrap", "init", "venv"];
const REQUIREMENTS: [&str; 4] = [
    "requirements.yml",
    "requirements.yaml",
    "collections/requirements.yml",
    "roles/requirements.yml",
];
const VENVS: [&str; 2] = [".venv", "venv"];
/// Scripts are read to know whether they run Ansible: longer files are not launchers.
const MAX_SCRIPT_SIZE: u64 = 64 * 1024;
const VAULT_DEPTH: usize = 4;

/// A command of the project that runs Ansible.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Command {
    /// What to type, such as `make plan`.
    pub line: String,
    pub detail: String,
    /// Values the command cannot run without, such as `BACKUP`.
    pub variables: Vec<String>,
    /// Targets make runs before this one.
    pub after: Vec<String>,
    pub playbooks: Vec<String>,
    /// Changes nothing: it only shows what would change.
    pub dry_run: bool,
    /// The production inventory it works on, to confirm before it runs.
    pub production: Option<String>,
}

#[derive(Clone, Debug, Default)]
pub struct Project {
    pub commands: Vec<Command>,
    /// What is not installed yet, in words.
    pub missing: Vec<String>,
    /// The command that installs what is missing.
    pub setup: Option<String>,
    /// Variables are encrypted and nothing gives the password: Ansible must ask for it.
    pub ask_vault: bool,
    /// `ansible-playbook`, or the one of the project's virtual environment.
    pub playbook_program: String,
}

#[derive(Debug, Default)]
struct Makefile {
    variables: BTreeMap<String, String>,
    targets: Vec<Target>,
}

#[derive(Debug, Default)]
struct Target {
    name: String,
    detail: String,
    after: Vec<String>,
    recipe: String,
}

fn is_name(text: &str) -> bool {
    !text.is_empty()
        && !text.starts_with('.')
        && text
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "-_.".contains(c))
}

/// `NAME = value`, with any of make's assignment signs.
fn assignment(line: &str) -> Option<(&str, &str)> {
    let (name, value) = line.split_once('=')?;
    let name = name.trim_end_matches([':', '?', '+', '!']).trim();
    let name = name.strip_prefix("export ").unwrap_or(name).trim();
    is_name(name).then_some((name, value.trim()))
}

fn parse_makefile(text: &str) -> Makefile {
    let mut makefile = Makefile::default();
    let mut in_recipe = false;
    for line in text.replace("\\\n", " ").lines() {
        if let Some(command) = line.strip_prefix('\t') {
            if in_recipe && let Some(target) = makefile.targets.last_mut() {
                target.recipe.push_str(command);
                target.recipe.push('\n');
            }
            continue;
        }
        if line.trim().is_empty() || line.starts_with('#') {
            continue;
        }
        in_recipe = false;
        if let Some((name, value)) = assignment(line) {
            makefile.variables.insert(name.into(), value.into());
            continue;
        }
        let Some((name, rest)) = line.split_once(':') else {
            continue;
        };
        if !is_name(name.trim()) {
            continue;
        }
        let (after, detail) = rest.split_once('#').unwrap_or((rest, ""));
        makefile.targets.push(Target {
            name: name.trim().into(),
            detail: detail.trim_start_matches('#').trim().into(),
            after: after
                .split_whitespace()
                .filter(|name| is_name(name))
                .map(str::to_string)
                .collect(),
            recipe: String::new(),
        });
        in_recipe = true;
    }
    makefile
}

/// The plain `$(NAME)` and `${NAME}` of `text`. Functions such as `$(if …)` are left alone.
fn references(text: &str) -> Vec<String> {
    let mut names: Vec<String> = Vec::new();
    for (open, close) in [("$(", ')'), ("${", '}')] {
        for part in text.split(open).skip(1) {
            if let Some((name, _)) = part.split_once(close)
                && is_name(name)
                && !names.iter().any(|known| known == name)
            {
                names.push(name.into());
            }
        }
    }
    names
}

impl Makefile {
    fn expand(&self, text: &str) -> String {
        let mut text = text.to_string();
        // A variable may use another one, and a wrong one itself: a few rounds are enough.
        for _ in 0..5 {
            let mut changed = false;
            for name in references(&text) {
                if let Some(value) = self.variables.get(&name) {
                    text = text
                        .replace(&format!("$({name})"), value)
                        .replace(&format!("${{{name}}}"), value);
                    changed = true;
                }
            }
            if !changed {
                break;
            }
        }
        text
    }

    /// `script` gives the text of a file of the project named in a recipe.
    fn commands(
        &self,
        playbooks: &[String],
        script: impl Fn(&str) -> Option<String>,
    ) -> Vec<Command> {
        self.targets
            .iter()
            .filter_map(|target| {
                let recipe = self.expand(&target.recipe);
                let mut text = recipe.clone();
                for word in recipe.split_whitespace() {
                    if let Some(script) = script(word.trim_start_matches(['@', '-'])) {
                        text.push('\n');
                        text.push_str(&script);
                    }
                }
                if !text.contains("ansible-playbook") {
                    return None;
                }
                let variables = references(&target.recipe)
                    .into_iter()
                    .filter(|name| {
                        !self.variables.contains_key(name)
                            && name.chars().any(|c| c.is_ascii_uppercase())
                            && !["MAKE", "CURDIR", "HOME", "PWD", "USER", "MAKEFILE_LIST"]
                                .contains(&name.as_str())
                            && std::env::var_os(name).is_none()
                    })
                    .collect();
                Some(Command {
                    line: format!("make {}", target.name),
                    detail: target.detail.clone(),
                    variables,
                    after: target.after.clone(),
                    playbooks: used_playbooks(&text, playbooks),
                    dry_run: is_dry_run(&recipe),
                    production: production_word(&recipe),
                })
            })
            .collect()
    }

    fn setup(&self) -> Option<String> {
        SETUP_TARGETS
            .iter()
            .find(|name| self.targets.iter().any(|target| target.name == **name))
            .map(|name| format!("make {name}"))
    }
}

fn used_playbooks(text: &str, playbooks: &[String]) -> Vec<String> {
    playbooks
        .iter()
        .filter(|playbook| text.contains(playbook.as_str()))
        .cloned()
        .collect()
}

/// Every playbook run of `recipe` must be a check for it to change nothing.
fn is_dry_run(recipe: &str) -> bool {
    let mut runs = recipe
        .lines()
        .filter(|line| line.contains("ansible-playbook"))
        .peekable();
    runs.peek().is_some()
        && runs.all(|line| {
            line.split_whitespace()
                .any(|word| ["--check", "-C", "--syntax-check"].contains(&word))
        })
}

fn production_word(recipe: &str) -> Option<String> {
    recipe
        .split_whitespace()
        .find(|word| word.contains("inventor") && production::is_production(word))
        .map(str::to_string)
}

/// `make restore BACKUP=…`, with the values quoted for the shell.
pub fn command_line(command: &Command, values: &[String]) -> anyhow::Result<String> {
    let mut args = Vec::new();
    for (name, value) in command.variables.iter().zip(values) {
        let value = value.trim();
        anyhow::ensure!(!value.is_empty(), "{name} is empty");
        args.push(format!("{name}={value}"));
    }
    Ok(ansible::shell_line(&command.line, &args))
}

fn read_script(root: &Path, word: &str) -> Option<String> {
    let relative = Path::new(word.trim_start_matches("./"));
    if relative.is_absolute() || !word.ends_with(".sh") {
        return None;
    }
    let path = root.join(relative);
    let metadata = path.metadata().ok()?;
    if !metadata.is_file() || metadata.len() > MAX_SCRIPT_SIZE {
        return None;
    }
    std::fs::read_to_string(path).ok()
}

fn read_makefile(root: &Path) -> Option<Makefile> {
    MAKEFILES
        .iter()
        .find_map(|name| std::fs::read_to_string(root.join(name)).ok())
        .map(|text| parse_makefile(&text))
}

/// Scripts of the root and `scripts/` that run a playbook, when no make target does.
fn script_commands(root: &Path, playbooks: &[String]) -> Vec<Command> {
    let mut commands = Vec::new();
    for dir in ["", "scripts/"] {
        let Ok(entries) = std::fs::read_dir(root.join(dir)) else {
            continue;
        };
        for entry in entries.filter_map(Result::ok) {
            let name = format!("{dir}{}", entry.file_name().to_string_lossy());
            let Some(text) = read_script(root, &name) else {
                continue;
            };
            if text.contains("ansible-playbook") {
                commands.push(Command {
                    line: ansible::shell_line("bash", &[name]),
                    playbooks: used_playbooks(&text, playbooks),
                    dry_run: is_dry_run(&text),
                    production: production_word(&text),
                    ..Command::default()
                });
            }
        }
    }
    commands.sort_by(|left, right| left.line.cmp(&right.line));
    commands
}

/// A value of `ansible.cfg`, comments left out.
fn config_value(config: &str, key: &str) -> Option<String> {
    config.lines().find_map(|line| {
        let (name, value) = line.split_once('=')?;
        (name.trim() == key && !value.trim().is_empty()).then(|| value.trim().to_string())
    })
}

fn read_config(root: &Path) -> String {
    std::fs::read_to_string(root.join("ansible.cfg")).unwrap_or_default()
}

/// The inventory to pass with `-i`: none when `ansible.cfg` names one. The Makefile's choice
/// comes first, then the usual files, then `inventories/`, production last.
pub fn inventory_arg(root: &Path, usual: &[&str]) -> Option<String> {
    if config_value(&read_config(root), "inventory").is_some() {
        return None;
    }
    let declared = read_makefile(root).and_then(|makefile| {
        makefile
            .variables
            .iter()
            .filter(|(name, _)| name.to_lowercase().contains("inventory"))
            .map(|(_, value)| makefile.expand(value))
            .find(|value| !value.is_empty() && root.join(value).exists())
    });
    if declared.is_some() {
        return declared;
    }
    if let Some(name) = usual.iter().find(|name| root.join(name).exists()) {
        return Some(name.to_string());
    }
    let mut inventories: Vec<String> = std::fs::read_dir(root.join("inventories"))
        .ok()?
        .filter_map(Result::ok)
        .map(|entry| {
            let name = format!("inventories/{}", entry.file_name().to_string_lossy());
            let file = usual
                .iter()
                .map(|file| format!("{name}/{file}"))
                .find(|file| root.join(file).is_file());
            file.unwrap_or(name)
        })
        .collect();
    inventories.sort_by_key(|name| (production::is_production(name), name.clone()));
    inventories.into_iter().next()
}

/// The project's own Ansible program when it has one, which its versions are pinned for.
pub fn program(root: &Path, name: &str) -> String {
    VENVS
        .iter()
        .map(|venv| format!("{venv}/bin/{name}"))
        .find(|program| root.join(program).is_file())
        .unwrap_or_else(|| name.to_string())
}

/// Only the first bytes are read: enough to know that a file is encrypted.
fn is_vault(path: &Path) -> bool {
    use std::io::Read as _;
    const HEADER: &[u8] = b"$ANSIBLE_VAULT";
    let mut start = [0; HEADER.len()];
    std::fs::File::open(path)
        .and_then(|mut file| file.read_exact(&mut start))
        .is_ok_and(|()| start == HEADER)
}

fn holds_vault(dir: &Path, depth: usize) -> bool {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return false;
    };
    entries.filter_map(Result::ok).any(|entry| {
        let path = entry.path();
        match entry.file_type() {
            Ok(kind) if kind.is_dir() => depth > 0 && holds_vault(&path, depth - 1),
            Ok(kind) if kind.is_file() => is_vault(&path),
            _ => false,
        }
    })
}

fn asks_vault(root: &Path) -> bool {
    let config = read_config(root);
    let password_known = ["vault_password_file", "vault_identity_list"]
        .iter()
        .any(|key| config_value(&config, key).is_some())
        || std::env::var_os("ANSIBLE_VAULT_PASSWORD_FILE").is_some();
    !password_known
        && [
            "inventories",
            "inventory",
            "group_vars",
            "host_vars",
            "vars",
        ]
        .iter()
        .any(|dir| holds_vault(&root.join(dir), VAULT_DEPTH))
}

fn requirements_file(root: &Path) -> Option<PathBuf> {
    REQUIREMENTS
        .iter()
        .map(PathBuf::from)
        .find(|path| root.join(path).is_file())
}

pub fn has_requirements(root: &Path) -> bool {
    requirements_file(root).is_some()
}

/// The collections a requirements file asks for, by name.
fn required_collections(text: &str) -> Vec<String> {
    #[derive(Deserialize)]
    struct Requirements {
        #[serde(default)]
        collections: Vec<Collection>,
    }
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum Collection {
        Name(String),
        Detailed { name: String },
    }
    let Ok(requirements) = serde_yaml::from_str::<Requirements>(text) else {
        return Vec::new();
    };
    requirements
        .collections
        .into_iter()
        .map(|collection| match collection {
            Collection::Name(name) | Collection::Detailed { name } => name,
        })
        // A collection may also be a URL or a path, whose name is not known here.
        .filter(|name| !name.contains('/'))
        .map(|name| name.split(':').next().unwrap_or_default().to_string())
        .collect()
}

/// The names in `ansible-galaxy collection list --format json`: collections by folder.
fn installed_collections(json: &str) -> Option<Vec<String>> {
    let folders: BTreeMap<String, BTreeMap<String, serde_json::Value>> =
        serde_json::from_str(json).ok()?;
    Some(
        folders
            .into_values()
            .flat_map(|names| names.into_keys())
            .collect(),
    )
}

/// `collections` is what `ansible-galaxy` lists, when it could be asked.
pub fn read(root: &Path, playbooks: &[String], collections: Option<&str>) -> Project {
    let makefile = read_makefile(root);
    let mut commands = makefile
        .as_ref()
        .map(|makefile| makefile.commands(playbooks, |word| read_script(root, word)))
        .unwrap_or_default();
    if commands.is_empty() {
        commands = script_commands(root, playbooks);
    }

    let mut missing = Vec::new();
    if let Some(makefile) = &makefile {
        let venv = VENVS.iter().find(|venv| {
            let program = format!("{venv}/bin/");
            !root.join(venv).is_dir()
                && makefile
                    .targets
                    .iter()
                    .map(|target| makefile.expand(&target.recipe))
                    .any(|recipe| recipe.contains(&program))
        });
        missing.extend(venv.map(|venv| format!("the tools in {venv}")));
    }
    let requirements = requirements_file(root);
    if let Some(installed) = collections.and_then(installed_collections)
        && let Some(text) = requirements
            .as_ref()
            .and_then(|path| std::fs::read_to_string(root.join(path)).ok())
    {
        missing.extend(
            required_collections(&text)
                .into_iter()
                .filter(|name| !installed.contains(name))
                .map(|name| format!("the collection {name}")),
        );
    }

    let setup = makefile.as_ref().and_then(Makefile::setup).or_else(|| {
        let path = requirements?;
        Some(ansible::shell_line(
            &program(root, "ansible-galaxy"),
            &["install".into(), "-r".into(), path.display().to_string()],
        ))
    });
    Project {
        commands,
        missing,
        setup,
        ask_vault: asks_vault(root),
        playbook_program: program(root, "ansible-playbook"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MAKEFILE: &str = "\
SHELL := /usr/bin/env bash
INVENTORY ?= inventories/prod/hosts.yml
LIMIT ?=
VAULT := $(if $(ANSIBLE_VAULT_PASSWORD_FILE),,--ask-vault-pass)
PLAYBOOK := .venv/bin/ansible-playbook -i $(INVENTORY) $(VAULT)

.PHONY: help setup plan apply restore lab

help: ## List these commands
\t@awk '{ print }' Makefile

setup: ## Install the toolchain
\tpython3 -m venv .venv

plan: ## Show what apply would change
\t$(PLAYBOOK) playbooks/site.yml --check --diff

apply: setup ## Bring the VMs to the state described
\t$(PLAYBOOK) playbooks/site.yml

restore: ## make restore BACKUP=<id>
\t$(PLAYBOOK) playbooks/restore.yml -e id=$(BACKUP)

lab: ## Test on local VMs
\t@scripts/lab.sh
";

    fn commands() -> Vec<Command> {
        let playbooks = ["playbooks/restore.yml".into(), "playbooks/site.yml".into()];
        parse_makefile(MAKEFILE).commands(&playbooks, |word| {
            (word == "scripts/lab.sh")
                .then(|| "ansible-playbook -i lab playbooks/site.yml".to_string())
        })
    }

    #[test]
    fn finds_the_targets_that_run_ansible() {
        let commands = commands();
        let lines: Vec<&str> = commands.iter().map(|c| c.line.as_str()).collect();
        assert_eq!(
            lines,
            ["make plan", "make apply", "make restore", "make lab"]
        );
        assert_eq!(commands[0].detail, "Show what apply would change");
        assert_eq!(commands[1].after, ["setup"]);
        assert_eq!(commands[2].playbooks, ["playbooks/restore.yml"]);
        assert_eq!(commands[3].playbooks, ["playbooks/site.yml"]);
    }

    #[test]
    fn only_a_check_is_a_dry_run() {
        let dry: Vec<bool> = commands().iter().map(|c| c.dry_run).collect();
        assert_eq!(dry, [true, false, false, false]);
        assert!(!is_dry_run(
            "ansible-playbook a.yml --check\nansible-playbook a.yml"
        ));
    }

    #[test]
    fn knows_the_production_inventory_and_the_missing_values() {
        let commands = commands();
        assert_eq!(
            commands[1].production.as_deref(),
            Some("inventories/prod/hosts.yml")
        );
        assert!(commands[1].variables.is_empty());
        assert_eq!(commands[2].variables, ["BACKUP"]);
        assert_eq!(
            command_line(&commands[2], &["a b".into()]).unwrap(),
            "make restore 'BACKUP=a b'"
        );
        assert!(command_line(&commands[2], &[" ".into()]).is_err());
    }

    #[test]
    fn offers_the_setup_target() {
        assert_eq!(
            parse_makefile(MAKEFILE).setup().as_deref(),
            Some("make setup")
        );
        assert_eq!(parse_makefile("all:\n\ttrue\n").setup(), None);
    }

    #[test]
    fn reads_the_configuration_without_its_comments() {
        let config = "[defaults]\n#inventory = old\nroles_path = roles\n";
        assert_eq!(config_value(config, "inventory"), None);
        assert_eq!(config_value(config, "roles_path").as_deref(), Some("roles"));
    }

    #[test]
    fn compares_the_collections_asked_for_and_installed() {
        let required = required_collections(
            "collections:\n  - name: community.docker\n    version: \"5.4.0\"\n  - ansible.posix\n",
        );
        assert_eq!(required, ["community.docker", "ansible.posix"]);
        assert_eq!(
            installed_collections(r#"{"/a": {"ansible.posix": {"version": "2.2.2"}}}"#),
            Some(vec!["ansible.posix".to_string()])
        );
        assert_eq!(installed_collections("not json"), None);
    }
}
