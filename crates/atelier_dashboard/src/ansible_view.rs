//! The Ansible tab: inventory by group, playbooks, the per-host recap of the last run,
//! ad-hoc commands and SSH from a host, and clickable `ansible-lint` findings.

use std::time::Duration;

use editor::Editor;
use gpui::{Anchor, AnyElement, Context, PromptLevel, SharedString, Task, Window};
use multi_buffer::MultiBuffer;
use ui::{ContextMenu, PopoverMenu, Tooltip, prelude::*};
use util::ResultExt as _;

use crate::{
    DashboardPanel,
    actions::{menu_button, panel_entry},
    ansible::{self, HostRecap, Inventory, LintFinding},
    ansible_project::{self, Command},
    form::Field,
    group_heading, message, namespace_heading,
    probes::{self, Ansible},
    production, row,
};

/// A playbook run with the recap waits for the whole play, which can be long.
const RUN_TIMEOUT: Duration = Duration::from_secs(30 * 60);

#[derive(Default)]
pub(crate) struct AnsibleView {
    busy: Option<SharedString>,
    run: Option<RunRecap>,
    lint: Option<Result<Vec<LintFinding>, SharedString>>,
    task: Option<Task<()>>,
}

struct RunRecap {
    title: String,
    hosts: Vec<HostRecap>,
    output: String,
    failed: bool,
}

/// What a playbook or ad-hoc action targets, and the inventory to pass.
#[derive(Clone)]
struct Target {
    inventory_arg: Option<String>,
    /// The name to type before acting, when the target holds production hosts.
    production: Option<String>,
    program: String,
    /// Ansible asks for the vault password, which takes a terminal.
    ask_vault: bool,
}

impl DashboardPanel {
    pub(crate) fn render_ansible(
        &self,
        probe: &probes::Probe<Ansible>,
        cx: &mut Context<Self>,
    ) -> (Vec<AnyElement>, Vec<AnyElement>) {
        let ansible = match probe {
            None => return (Vec::new(), Vec::new()),
            Some(Err(error)) => return (Vec::new(), vec![message(error.clone())]),
            Some(Ok(ansible)) => ansible,
        };
        let header = vec![
            self.button(
                "ansible-lint",
                IconName::Check,
                "Lint with ansible-lint",
                |panel, _, cx| panel.ansible_lint(cx),
                cx,
            ),
            self.button(
                "ansible-refresh",
                IconName::RotateCw,
                "Reload the inventory",
                |panel, _, cx| panel.refresh(cx),
                cx,
            ),
        ];
        let inventory = ansible.inventory.as_ref().ok();
        let mut rows = Vec::new();
        if let Some(busy) = &self.ansible.busy {
            rows.push(message(busy.clone()));
        }
        rows.extend(self.render_ansible_run(cx));
        rows.extend(self.render_missing(ansible, cx));
        rows.extend(self.render_commands(ansible, cx));
        rows.extend(self.render_playbooks(ansible, inventory, cx));
        match &ansible.inventory {
            Err(error) => {
                rows.push(namespace_heading("Servers".into()));
                rows.push(message(error.clone()));
            }
            Ok(inventory) if inventory.groups.is_empty() => {
                rows.push(namespace_heading("Servers".into()));
                rows.push(message("No hosts in the inventory".into()));
            }
            Ok(inventory) => rows.extend(self.render_inventory(ansible, inventory, cx)),
        }
        rows.extend(self.render_ansible_lint(cx));
        (header, rows)
    }

    fn render_ansible_run(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let Some(run) = &self.ansible.run else {
            return Vec::new();
        };
        let mut rows = vec![namespace_heading(
            format!("Last run · {}", run.title).into(),
        )];
        if run.hosts.is_empty() {
            let detail = if run.failed {
                "failed: open the output"
            } else {
                "no recap"
            };
            rows.push(
                row(
                    "ansible-run-output",
                    Some(if run.failed {
                        Color::Error
                    } else {
                        Color::Muted
                    }),
                    "Output",
                    detail,
                )
                .on_click(cx.listener(|panel, _, window, cx| panel.open_ansible_output(window, cx)))
                .into_any_element(),
            );
            return rows;
        }
        for (index, host) in run.hosts.iter().enumerate() {
            let color = if host.failed > 0 || host.unreachable > 0 {
                Color::Error
            } else if host.changed > 0 {
                Color::Warning
            } else {
                Color::Success
            };
            rows.push(
                row(
                    format!("ansible-recap-{index}"),
                    Some(color),
                    host.host.clone(),
                    host.summary(),
                )
                .tooltip(Tooltip::text("Open the output of the run"))
                .on_click(cx.listener(|panel, _, window, cx| panel.open_ansible_output(window, cx)))
                .into_any_element(),
            );
        }
        rows
    }

    fn render_ansible_lint(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let findings = match &self.ansible.lint {
            None => return Vec::new(),
            Some(Err(error)) => {
                return vec![namespace_heading("Lint".into()), message(error.clone())];
            }
            Some(Ok(findings)) if findings.is_empty() => {
                return vec![
                    namespace_heading("Lint".into()),
                    message("No findings".into()),
                ];
            }
            Some(Ok(findings)) => findings,
        };
        let mut rows = vec![namespace_heading(
            format!("Lint ({})", findings.len()).into(),
        )];
        for (index, finding) in findings.iter().enumerate() {
            let file = finding.file.clone();
            let line = finding.line;
            rows.push(
                row(
                    format!("ansible-lint-{index}"),
                    Some(Color::Warning),
                    finding.message.clone(),
                    format!("{}:{} · {}", finding.file, finding.line, finding.rule),
                )
                .on_click(cx.listener(move |panel, _, window, cx| {
                    panel.open_finding(file.clone().into(), Some(line), window, cx)
                }))
                .into_any_element(),
            );
        }
        rows
    }

    fn render_missing(&self, ansible: &Ansible, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let project = &ansible.project;
        if project.missing.is_empty() {
            return Vec::new();
        }
        let mut rows = vec![namespace_heading("Install first".into())];
        for (index, missing) in project.missing.iter().enumerate() {
            rows.push(
                row(
                    format!("ansible-missing-{index}"),
                    Some(Color::Warning),
                    missing.clone(),
                    "missing",
                )
                .into_any_element(),
            );
        }
        if let Some(setup) = project.setup.clone() {
            rows.push(
                row("ansible-setup", None, setup.clone(), "installs it")
                    .on_click(cx.listener(move |panel, _, window, cx| {
                        panel.run_in_terminal(setup.clone(), window, cx)
                    }))
                    .into_any_element(),
            );
        }
        rows
    }

    fn render_commands(&self, ansible: &Ansible, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let commands = &ansible.project.commands;
        if commands.is_empty() {
            return Vec::new();
        }
        let mut rows = vec![namespace_heading("Commands of the project".into())];
        for (index, command) in commands.iter().enumerate() {
            let mut detail = Vec::new();
            if command.dry_run {
                detail.push("dry run".to_string());
            }
            if !command.after.is_empty() {
                detail.push(format!("after {}", command.after.join(", ")));
            }
            if !command.detail.is_empty() {
                detail.push(command.detail.clone());
            }
            let command = command.clone();
            rows.push(
                row(
                    format!("ansible-command-{index}"),
                    None,
                    command.line.clone(),
                    detail.join(" · "),
                )
                .on_click(cx.listener(move |panel, _, window, cx| {
                    panel.ansible_project_command(command.clone(), window, cx)
                }))
                .into_any_element(),
            );
        }
        rows
    }

    /// Asks for the values the command needs, then for a confirmation when it changes hosts.
    fn ansible_project_command(
        &mut self,
        command: Command,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if command.variables.is_empty() {
            let line = command.line.clone();
            if command.dry_run {
                return self.run_in_terminal(line, window, cx);
            }
            let production = command.production.unwrap_or_default();
            return self.confirm_then(
                &production,
                "Run this command of the project?",
                line.clone(),
                move |panel, window, cx| panel.run_in_terminal(line, window, cx),
                window,
                cx,
            );
        }
        let fields = command
            .variables
            .iter()
            .map(|name| Field {
                label: name.clone().into(),
                value: String::new(),
            })
            .collect();
        let preview = command.clone();
        self.open_form(
            "Values this command needs",
            fields,
            move |values| match ansible_project::command_line(&preview, values) {
                Ok(line) => line,
                Err(error) => format!("{error:#}"),
            },
            command.production.clone(),
            "Run",
            move |panel, values, window, cx| match ansible_project::command_line(&command, &values)
            {
                Ok(line) => panel.run_in_terminal(line, window, cx),
                Err(error) => panel.ansible_error(error, cx),
            },
            window,
            cx,
        );
    }

    fn render_playbooks(
        &self,
        ansible: &Ansible,
        inventory: Option<&Inventory>,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        if ansible.playbooks.is_empty() {
            return Vec::new();
        }
        let target = Target {
            inventory_arg: ansible.inventory_arg.clone(),
            production: inventory
                .and_then(|inventory| inventory.production_target("all"))
                .or_else(|| {
                    let inventory = ansible.inventory_arg.clone()?;
                    production::is_production(&inventory).then_some(inventory)
                }),
            program: ansible.project.playbook_program.clone(),
            ask_vault: ansible.project.ask_vault,
        };
        let mut rows = vec![namespace_heading(
            format!("Playbooks ({})", ansible.playbooks.len()).into(),
        )];
        for (index, playbook) in ansible.playbooks.iter().enumerate() {
            let panel = cx.weak_entity();
            let menu_playbook = playbook.clone();
            let menu_target = target.clone();
            let menu = PopoverMenu::new(SharedString::from(format!("playbook-menu-{index}")))
                .trigger_with_tooltip(
                    menu_button(format!("playbook-menu-trigger-{index}")),
                    Tooltip::text("Actions"),
                )
                .anchor(Anchor::TopRight)
                .menu(move |window, cx| {
                    let panel = panel.clone();
                    let playbook = menu_playbook.clone();
                    let target = menu_target.clone();
                    Some(ContextMenu::build(window, cx, move |menu, _, _| {
                        let (p1, t1) = (playbook.clone(), target.clone());
                        let menu = panel_entry(
                            menu,
                            &panel,
                            "Run with recap",
                            move |panel, window, cx| {
                                panel.ansible_run_playbook(p1.clone(), None, t1.clone(), window, cx)
                            },
                        );
                        let (p2, t2) = (playbook.clone(), target.clone());
                        let menu = panel_entry(
                            menu,
                            &panel,
                            "Run in terminal",
                            move |panel, window, cx| {
                                panel.ansible_playbook_in_terminal(
                                    p2.clone(),
                                    &[],
                                    t2.clone(),
                                    window,
                                    cx,
                                )
                            },
                        );
                        let (p3, t3) = (playbook.clone(), target.clone());
                        panel_entry(
                            menu,
                            &panel,
                            "Check (dry run) in terminal",
                            move |panel, window, cx| {
                                panel.ansible_playbook_in_terminal(
                                    p3.clone(),
                                    &["--check", "--diff"],
                                    t3.clone(),
                                    window,
                                    cx,
                                )
                            },
                        )
                    }))
                });
            let launchers: Vec<&str> = ansible
                .project
                .commands
                .iter()
                .filter(|command| command.playbooks.contains(playbook))
                .map(|command| command.line.as_str())
                .collect();
            let detail = if !launchers.is_empty() {
                format!("run by {}", launchers.join(", "))
            } else if ansible.project.missing.is_empty() {
                "playbook".to_string()
            } else {
                "needs the installation above".to_string()
            };
            // On its own, a playbook the project prepares would fail or prove nothing.
            let direct = launchers.is_empty() && ansible.project.missing.is_empty();
            rows.push(
                row(format!("playbook-{index}"), None, playbook.clone(), detail)
                    .when(direct, |row| row.end_slot_on_hover(menu))
                    .into_any_element(),
            );
        }
        rows
    }

    fn render_inventory(
        &self,
        ansible: &Ansible,
        inventory: &Inventory,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let mut rows = vec![namespace_heading(
            format!("Servers ({})", inventory.hostvars.len()).into(),
        )];
        for (group, hosts) in &inventory.groups {
            let count = if hosts.len() == 1 {
                "1 host".to_string()
            } else {
                format!("{} hosts", hosts.len())
            };
            rows.push(group_heading(format!("{group} · {count}").into()));
            for host in hosts {
                let target = Target {
                    inventory_arg: ansible.inventory_arg.clone(),
                    production: inventory.production_target(host).or_else(|| {
                        let inventory = ansible.inventory_arg.clone()?;
                        production::is_production(&inventory).then_some(inventory)
                    }),
                    program: ansible.project.playbook_program.clone(),
                    ask_vault: ansible.project.ask_vault,
                };
                let card = inventory.card(host);
                let ssh = inventory.ssh_command(host);
                let menu = self.host_menu(group, host, ssh, ansible.playbooks.clone(), target, cx);
                let title = host.clone();
                rows.push(
                    row(
                        SharedString::from(format!("ansible-host-{group}-{host}")),
                        None,
                        host.clone(),
                        inventory.address(host),
                    )
                    .end_slot_on_hover(menu)
                    .on_click(cx.listener(move |_, _, window, cx| {
                        let detail = card
                            .iter()
                            .map(|(key, value)| format!("{key}: {value}"))
                            .collect::<Vec<_>>()
                            .join("\n");
                        let detail = if detail.is_empty() {
                            "No variables".to_string()
                        } else {
                            detail
                        };
                        let answer =
                            window.prompt(PromptLevel::Info, &title, Some(&detail), &["Close"], cx);
                        cx.background_spawn(async move { answer.await.ok() })
                            .detach();
                    }))
                    .into_any_element(),
                );
            }
        }
        rows
    }

    fn host_menu(
        &self,
        group: &str,
        host: &str,
        ssh: String,
        playbooks: Vec<String>,
        target: Target,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let panel = cx.weak_entity();
        let host = host.to_string();
        PopoverMenu::new(SharedString::from(format!("host-menu-{group}-{host}")))
            .trigger_with_tooltip(
                menu_button(format!("host-menu-trigger-{group}-{host}")),
                Tooltip::text("Actions"),
            )
            .anchor(Anchor::TopRight)
            .menu(move |window, cx| {
                let panel = panel.clone();
                let host = host.clone();
                let ssh = ssh.clone();
                let playbooks = playbooks.clone();
                let target = target.clone();
                Some(ContextMenu::build(window, cx, move |menu, _, _| {
                    let ssh = ssh.clone();
                    let mut menu =
                        panel_entry(menu, &panel, "Shell (SSH)", move |panel, window, cx| {
                            panel.run_in_terminal(ssh.clone(), window, cx)
                        });
                    let (h, t) = (host.clone(), target.clone());
                    menu = panel_entry(menu, &panel, "Ping", move |panel, window, cx| {
                        match ansible::ping_args(&h, t.inventory_arg.as_deref()) {
                            Ok(args) => panel.run_in_terminal(
                                ansible::shell_line("ansible", &args),
                                window,
                                cx,
                            ),
                            Err(error) => panel.ansible_error(error, cx),
                        }
                    });
                    let (h, t) = (host.clone(), target.clone());
                    menu = panel_entry(menu, &panel, "Run command…", move |panel, window, cx| {
                        panel.ansible_command_form(h.clone(), t.clone(), window, cx)
                    });
                    if !playbooks.is_empty() {
                        menu = menu.separator().header("Run playbook on this host");
                    }
                    for playbook in &playbooks {
                        let (p, h, t) = (playbook.clone(), host.clone(), target.clone());
                        menu = panel_entry(
                            menu,
                            &panel,
                            playbook.clone(),
                            move |panel, window, cx| {
                                panel.ansible_run_playbook(
                                    p.clone(),
                                    Some(h.clone()),
                                    t.clone(),
                                    window,
                                    cx,
                                )
                            },
                        );
                    }
                    menu
                }))
            })
            .into_any_element()
    }

    fn ansible_error(&mut self, error: anyhow::Error, cx: &mut Context<Self>) {
        self.action_error = Some(format!("{error:#}").into());
        cx.notify();
    }

    fn ansible_command_form(
        &mut self,
        host: String,
        target: Target,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let preview_host = host.clone();
        let preview_inventory = target.inventory_arg.clone();
        self.open_form(
            "Run a shell command with Ansible",
            vec![Field {
                label: "Command".into(),
                value: String::new(),
            }],
            move |values| match ansible::shell_args(
                &preview_host,
                &values[0],
                preview_inventory.as_deref(),
            ) {
                Ok(args) => ansible::shell_line("ansible", &args),
                Err(error) => format!("{error:#}"),
            },
            target.production.clone(),
            "Run",
            move |panel, values, window, cx| match ansible::shell_args(
                &host,
                &values[0],
                target.inventory_arg.as_deref(),
            ) {
                Ok(args) => {
                    panel.run_in_terminal(ansible::shell_line("ansible", &args), window, cx)
                }
                Err(error) => panel.ansible_error(error, cx),
            },
            window,
            cx,
        );
    }

    fn ansible_playbook_in_terminal(
        &mut self,
        playbook: String,
        extra: &[&str],
        target: Target,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let mut args =
            match ansible::playbook_args(&playbook, None, target.inventory_arg.as_deref()) {
                Ok(args) => args,
                Err(error) => return self.ansible_error(error, cx),
            };
        args.extend(extra.iter().map(|arg| arg.to_string()));
        if target.ask_vault {
            args.push("--ask-vault-pass".into());
        }
        let command = ansible::shell_line(&target.program, &args);
        let dry_run = extra.contains(&"--check");
        match target.production {
            Some(name) if !dry_run => self.confirm_then(
                &name,
                "Run this playbook on production hosts?",
                command.clone(),
                move |panel, window, cx| panel.run_in_terminal(command, window, cx),
                window,
                cx,
            ),
            _ => self.run_in_terminal(command, window, cx),
        }
    }

    fn ansible_run_playbook(
        &mut self,
        playbook: String,
        limit: Option<String>,
        target: Target,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let mut args = match ansible::playbook_args(
            &playbook,
            limit.as_deref(),
            target.inventory_arg.as_deref(),
        ) {
            Ok(args) => args,
            Err(error) => return self.ansible_error(error, cx),
        };
        if target.ask_vault {
            args.push("--ask-vault-pass".into());
        }
        let command = ansible::shell_line(&target.program, &args);
        let title = match &limit {
            Some(limit) => format!("{playbook} on {limit}"),
            None => playbook,
        };
        let production = target.production.clone().unwrap_or_default();
        let command_in_terminal = command.clone();
        let run = move |panel: &mut Self, window: &mut Window, cx: &mut Context<Self>| {
            if target.ask_vault {
                panel.run_in_terminal(command_in_terminal, window, cx)
            } else {
                panel.ansible_run_in_background(title, target.program, args, cx)
            }
        };
        self.confirm_then(&production, "Run this playbook?", command, run, window, cx);
    }

    fn ansible_run_in_background(
        &mut self,
        title: String,
        program: String,
        args: Vec<String>,
        cx: &mut Context<Self>,
    ) {
        let Some(root) = self.state.read(cx).root(cx) else {
            return;
        };
        let executor = cx.background_executor().clone();
        self.ansible.busy = Some(format!("Running {title}…").into());
        cx.notify();
        self.ansible.task = Some(cx.spawn(async move |this, cx| {
            let view_root = root.clone();
            let output = cx
                .background_spawn(async move {
                    probes::run_output(&executor, &root, &program, &args, RUN_TIMEOUT).await
                })
                .await;
            this.update(cx, |panel, cx| {
                let view = panel.views_of(&view_root).1;
                view.busy = None;
                view.run = Some(match output {
                    Ok(output) => {
                        let stdout = String::from_utf8_lossy(&output.stdout).into_owned();
                        let stderr = String::from_utf8_lossy(&output.stderr);
                        let text = if stderr.trim().is_empty() {
                            stdout
                        } else {
                            format!("{stdout}\n{stderr}")
                        };
                        RunRecap {
                            title,
                            hosts: ansible::parse_recap(&text),
                            failed: !output.status.success(),
                            output: text,
                        }
                    }
                    Err(error) => RunRecap {
                        title,
                        hosts: Vec::new(),
                        output: format!("{error:#}"),
                        failed: true,
                    },
                });
                cx.notify();
            })
            .log_err();
        }));
    }

    fn open_ansible_output(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(run) = &self.ansible.run else {
            return;
        };
        let title = format!("ansible-playbook {}", run.title);
        let output = run.output.clone();
        self.workspace
            .update(cx, |workspace, cx| {
                let project = workspace.project().clone();
                let buffer = project.update(cx, |project, cx| {
                    project.create_local_buffer(&output, None, false, cx)
                });
                let multibuffer = cx.new(|cx| MultiBuffer::singleton(buffer, cx).with_title(title));
                let editor = cx.new(|cx| {
                    let mut editor =
                        Editor::for_multibuffer(multibuffer, Some(project), window, cx);
                    editor.set_read_only(true);
                    editor
                });
                workspace.add_item_to_active_pane(Box::new(editor), None, true, window, cx);
            })
            .log_err();
    }

    fn ansible_lint(&mut self, cx: &mut Context<Self>) {
        if !probes::installed("ansible-lint") {
            self.ansible.lint = Some(Err("ansible-lint is not installed".into()));
            cx.notify();
            return;
        }
        let Some(root) = self.state.read(cx).root(cx) else {
            return;
        };
        let executor = cx.background_executor().clone();
        self.ansible.busy = Some("Linting…".into());
        cx.notify();
        self.ansible.task = Some(cx.spawn(async move |this, cx| {
            let view_root = root.clone();
            let output = cx
                .background_spawn(async move {
                    probes::run_output(
                        &executor,
                        &root,
                        "ansible-lint",
                        &["--parseable", "--nocolor"],
                        RUN_TIMEOUT,
                    )
                    .await
                })
                .await;
            this.update(cx, |panel, cx| {
                let view = panel.views_of(&view_root).1;
                view.busy = None;
                view.lint = Some(match output {
                    Ok(output) => Ok(ansible::parse_lint(&String::from_utf8_lossy(
                        &output.stdout,
                    ))),
                    Err(error) => Err(format!("{error:#}").into()),
                });
                cx.notify();
            })
            .log_err();
        }));
    }
}
