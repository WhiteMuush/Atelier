//! Labelled action menus of the DevOps panel, the production guard, and what goes to the agent.

use std::path::{Path, PathBuf};

use db::kvp::KeyValueStore;
use gpui::{Anchor, AnyElement, App, Context, PromptLevel, SharedString, WeakEntity, Window};
use ui::{ContextMenu, PopoverMenu, Tooltip, prelude::*};
use util::ResultExt as _;

use crate::{
    DashboardPanel, agent,
    commands::{self, ChartInfo, Incident},
    form::{Field, FormModal},
    probes::{self, HelmRelease, Workload, kubectl_args, shell_quote},
    production,
    security::Finding,
};

pub(crate) fn terminal_entry(
    menu: ContextMenu,
    panel: &WeakEntity<DashboardPanel>,
    label: impl Into<SharedString>,
    command: String,
) -> ContextMenu {
    let panel = panel.clone();
    menu.entry(label, None, move |window, cx| {
        let command = command.clone();
        panel
            .update(cx, |panel, cx| panel.run_in_terminal(command, window, cx))
            .log_err();
    })
}

pub(crate) fn panel_entry(
    menu: ContextMenu,
    panel: &WeakEntity<DashboardPanel>,
    label: impl Into<SharedString>,
    handler: impl Fn(&mut DashboardPanel, &mut Window, &mut Context<DashboardPanel>) + 'static,
) -> ContextMenu {
    let panel = panel.clone();
    menu.entry(label, None, move |window, cx| {
        panel
            .update(cx, |panel, cx| handler(panel, window, cx))
            .log_err();
    })
}

pub(crate) fn menu_button(id: String) -> IconButton {
    IconButton::new(SharedString::from(id), IconName::Ellipsis)
        .icon_size(IconSize::Small)
        .icon_color(Color::Muted)
}

fn values_files(root: &Path) -> Vec<String> {
    let mut files: Vec<String> = std::fs::read_dir(root)
        .map(|entries| {
            entries
                .filter_map(|entry| entry.ok()?.file_name().into_string().ok())
                .filter(|name| {
                    name.starts_with("values")
                        && (name.ends_with(".yaml") || name.ends_with(".yml"))
                })
                .collect()
        })
        .unwrap_or_default();
    files.sort_by_key(|name| (name != "values.yaml", name.clone()));
    files
}

impl DashboardPanel {
    pub(crate) fn kube_context(&self, cx: &App) -> Option<SharedString> {
        let snapshot = self.state.read(cx).snapshot.clone()?;
        let kubernetes = snapshot.kubernetes.as_ref()?.as_ref().ok()?;
        Some(kubernetes.context.clone())
    }

    fn root(&self, cx: &App) -> Option<PathBuf> {
        self.state.read(cx).root(cx)
    }

    fn remembered(&self, kind: &str, cx: &App) -> String {
        let Some(root) = self.root(cx) else {
            return String::new();
        };
        KeyValueStore::global(cx)
            .read_kvp(&format!("atelier:{kind}:{}", root.display()))
            .ok()
            .flatten()
            .unwrap_or_default()
    }

    fn remember(&self, kind: &str, value: String, cx: &App) {
        let Some(root) = self.root(cx) else {
            return;
        };
        let key = format!("atelier:{kind}:{}", root.display());
        let kvp = KeyValueStore::global(cx);
        db::write_and_log(cx, move || async move { kvp.write_kvp(key, value).await });
    }

    /// Runs `run` once the user confirms. On production, the user types the target's name.
    pub(crate) fn confirm_then(
        &mut self,
        target: &str,
        title: &'static str,
        command: String,
        run: impl FnOnce(&mut Self, &mut Window, &mut Context<Self>) + 'static,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if production::is_production(target) {
            self.open_form(
                title,
                Vec::new(),
                move |_| command.clone(),
                Some(target.to_string()),
                "Run",
                move |panel, _, window, cx| run(panel, window, cx),
                window,
                cx,
            );
            return;
        }
        let answer = window.prompt(
            PromptLevel::Warning,
            title,
            Some(&command),
            &["Run", "Cancel"],
            cx,
        );
        cx.spawn_in(window, async move |this, cx| {
            if answer.await == Ok(0) {
                this.update_in(cx, |panel, window, cx| run(panel, window, cx))
                    .log_err();
            }
        })
        .detach();
    }

    pub(crate) fn open_form(
        &mut self,
        title: &'static str,
        fields: Vec<Field>,
        preview: impl Fn(&[String]) -> String + 'static,
        confirm_word: Option<String>,
        submit_label: &'static str,
        on_submit: impl FnOnce(&mut Self, Vec<String>, &mut Window, &mut Context<Self>) + 'static,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let panel = cx.weak_entity();
        self.workspace
            .update(cx, |workspace, cx| {
                workspace.toggle_modal(window, cx, move |window, cx| {
                    FormModal::new(
                        title,
                        fields,
                        preview,
                        confirm_word,
                        submit_label,
                        move |values, window, cx| {
                            panel
                                .update(cx, |panel, cx| on_submit(panel, values, window, cx))
                                .log_err();
                        },
                        window,
                        cx,
                    )
                })
            })
            .log_err();
    }

    fn send_to_agent(&mut self, prompt: String, window: &mut Window, cx: &mut Context<Self>) {
        self.workspace
            .update(cx, |workspace, cx| {
                agent::open_thread(workspace, &prompt, window, cx)
            })
            .log_err();
    }

    pub(crate) fn send_finding(
        &mut self,
        finding: &Finding,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.send_to_agent(commands::finding_prompt(finding), window, cx);
    }

    pub(crate) fn render_workload_menu(
        &self,
        context: &SharedString,
        workload: &Workload,
        id: &str,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let panel = cx.weak_entity();
        let context = context.to_string();
        let workload = workload.clone();
        PopoverMenu::new(SharedString::from(format!("workload-menu-{id}")))
            .trigger_with_tooltip(
                menu_button(format!("workload-menu-trigger-{id}")),
                Tooltip::text("Actions"),
            )
            .anchor(Anchor::TopRight)
            .menu(move |window, cx| {
                let panel = panel.clone();
                let context = context.clone();
                let workload = workload.clone();
                Some(ContextMenu::build(window, cx, move |menu, _, _| {
                    let kubectl =
                        |command: &[&str]| commands::kubectl(&context, &workload, command);
                    let mut menu = terminal_entry(
                        menu,
                        &panel,
                        "Follow logs",
                        kubectl(&["logs", "--follow", "--tail", "200"]),
                    );
                    menu = terminal_entry(menu, &panel, "Describe", kubectl(&["describe"]));
                    menu = terminal_entry(
                        menu,
                        &panel,
                        "Events",
                        commands::events(&context, &workload),
                    );
                    menu = terminal_entry(
                        menu,
                        &panel,
                        "Shell in a pod",
                        commands::exec_shell(&context, &workload),
                    );
                    if let Some(port) = workload.port {
                        let (context, workload) = (context.clone(), workload.clone());
                        menu = panel_entry(
                            menu,
                            &panel,
                            "Port-forward…",
                            move |panel, window, cx| {
                                panel.open_port_forward_form(
                                    context.clone(),
                                    workload.clone(),
                                    port,
                                    window,
                                    cx,
                                )
                            },
                        );
                    }
                    menu = menu.separator();
                    let restart_args = kubectl_args(&context, &workload, &["rollout", "restart"]);
                    let restart_command = kubectl(&["rollout", "restart"]);
                    let restart_context = crate::kube_actions::guarded_target(&context, &workload);
                    menu =
                        panel_entry(menu, &panel, "Rollout restart", move |panel, window, cx| {
                            let args = restart_args.clone();
                            panel.confirm_then(
                                &restart_context,
                                "Restart this workload?",
                                restart_command.clone(),
                                move |panel, _, cx| {
                                    panel.run_command(
                                        "kubectl rollout restart",
                                        "kubectl",
                                        args,
                                        cx,
                                    )
                                },
                                window,
                                cx,
                            );
                        });
                    {
                        let (context, workload) = (context.clone(), workload.clone());
                        menu = panel_entry(menu, &panel, "Scale…", move |panel, window, cx| {
                            panel.open_scale_form(context.clone(), workload.clone(), window, cx)
                        });
                    }
                    {
                        let (context, workload) = (context.clone(), workload.clone());
                        menu =
                            panel_entry(menu, &panel, "Set image…", move |panel, window, cx| {
                                panel.open_set_image_form(
                                    context.clone(),
                                    workload.clone(),
                                    window,
                                    cx,
                                )
                            });
                    }
                    {
                        let (context, workload) = (context.clone(), workload.clone());
                        menu = panel_entry(menu, &panel, "Delete…", move |panel, window, cx| {
                            panel.delete_workload(context.clone(), workload.clone(), window, cx)
                        });
                    }
                    if workload.desired > 0 && !workload.is_ready() {
                        let context = context.clone();
                        let workload = workload.clone();
                        menu = menu.separator();
                        menu = panel_entry(
                            menu,
                            &panel,
                            "Ask the agent why",
                            move |panel, window, cx| {
                                panel.ask_agent_about(context.clone(), workload.clone(), window, cx)
                            },
                        );
                    }
                    menu
                }))
            })
            .into_any_element()
    }

    /// Gathers describe, events, logs and the project's commit, then opens an agent thread.
    fn ask_agent_about(
        &mut self,
        context: String,
        workload: Workload,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(root) = self.root(cx) else {
            return;
        };
        let helm_release = self.helm_release_for(&workload, cx);
        let executor = cx.background_executor().clone();
        self.pending_action =
            Some(format!("Gathering what the agent needs about {}…", workload.name).into());
        cx.notify();
        self.action_task = cx.spawn_in(window, async move |this, cx| {
            let kubectl = |args: Vec<String>| {
                let executor = executor.clone();
                let root = root.clone();
                async move { probes::run(&executor, &root, "kubectl", &args).await }
            };
            let scope = |command: &[&str]| kubectl_args(&context, &workload, command);
            let mut events_args = vec![
                "--context".to_string(),
                context.clone(),
                "--namespace".to_string(),
                workload.namespace.to_string(),
                "events".to_string(),
                "--for".to_string(),
            ];
            events_args.push(workload.target());
            let git_root = root.clone();
            let git_executor = executor.clone();
            let (describe, events, logs, previous, commit) = futures::join!(
                kubectl(scope(&["describe"])),
                kubectl(events_args),
                kubectl(scope(&["logs", "--all-containers", "--tail", "100"])),
                kubectl(scope(&[
                    "logs",
                    "--all-containers",
                    "--previous",
                    "--tail",
                    "100"
                ])),
                async move {
                    probes::run(
                        &git_executor,
                        &git_root,
                        "git",
                        &["log", "-1", "--format=%h %s"],
                    )
                    .await
                },
            );
            let failed = |result: anyhow::Result<String>| {
                result.unwrap_or_else(|error| format!("(could not read it: {error:#})"))
            };
            let prompt = commands::incident_prompt(&Incident {
                context: &context,
                workload: &workload,
                helm_release: helm_release.as_deref(),
                commit: commit.ok().as_deref().map(str::trim),
                describe: &failed(describe),
                events: &failed(events),
                logs: &failed(logs),
                // No previous container is the normal case, not an error worth sending.
                previous_logs: &previous.unwrap_or_default(),
            });
            this.update_in(cx, |panel, window, cx| {
                panel.pending_action = None;
                panel.send_to_agent(prompt, window, cx);
                cx.notify();
            })
            .log_err();
        });
    }

    fn helm_release_for(&self, workload: &Workload, cx: &App) -> Option<String> {
        let snapshot = self.state.read(cx).snapshot.clone()?;
        let helm = snapshot.helm.as_ref()?.as_ref().ok()?;
        let releases = helm.releases.as_ref().ok()?;
        releases
            .iter()
            .filter(|release| workload.name.starts_with(&release.name))
            .max_by_key(|release| release.name.len())
            .map(|release| {
                format!(
                    "{} ({}, revision {})",
                    release.name, release.chart, release.revision
                )
            })
    }

    /// The open file when it is YAML, to apply it to the cluster.
    pub(crate) fn active_manifest(&self, cx: &App) -> Option<PathBuf> {
        let workspace = self.workspace.upgrade()?;
        let workspace = workspace.read(cx);
        let project_path = workspace.active_item(cx)?.project_path(cx)?;
        let path = workspace
            .project()
            .read(cx)
            .absolute_path(&project_path, cx)?;
        matches!(
            path.extension().and_then(|extension| extension.to_str()),
            Some("yaml" | "yml")
        )
        .then_some(path)
    }

    pub(crate) fn render_apply_button(
        &self,
        context: &SharedString,
        highlighted: bool,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let path = self.active_manifest(cx)?;
        let context = context.to_string();
        Some(
            Button::new("kubernetes-apply-file", "Apply this file")
                .label_size(LabelSize::Small)
                .when(highlighted, |button| button.style(ButtonStyle::Filled))
                .disabled(self.pending_action.is_some())
                .tooltip(Tooltip::text(
                    "Shows kubectl diff, then applies after you confirm",
                ))
                .on_click(cx.listener(move |panel, _, window, cx| {
                    let file = path.display().to_string();
                    panel.run_in_terminal(commands::apply_diff(&context, &file), window, cx);
                    let args = commands::apply_args(&context, &file);
                    let command = format!("kubectl {}", args.join(" "));
                    panel.confirm_then(
                        &context,
                        "Apply this file to the cluster? The diff is in the terminal.",
                        command,
                        move |panel, _, cx| panel.run_command("kubectl apply", "kubectl", args, cx),
                        window,
                        cx,
                    );
                }))
                .into_any_element(),
        )
    }

    pub(crate) fn render_chart_menu(
        &self,
        charts: Vec<PathBuf>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let panel = cx.weak_entity();
        let context = self.kube_context(cx).map(|context| context.to_string());
        PopoverMenu::new("helm-chart-menu")
            .trigger_with_tooltip(
                Button::new("helm-chart-menu-trigger", "Chart")
                    .label_size(LabelSize::Small)
                    .end_icon(Icon::new(IconName::ChevronDown).size(IconSize::XSmall)),
                Tooltip::text("Chart actions"),
            )
            .anchor(Anchor::TopRight)
            .menu(move |window, cx| {
                let panel = panel.clone();
                let context = context.clone();
                let charts = charts.clone();
                Some(ContextMenu::build(window, cx, move |mut menu, _, _| {
                    let several = charts.len() > 1;
                    for dir in charts {
                        let path = commands::chart_path(&dir);
                        if several {
                            menu = menu.header(path.clone());
                        }
                        menu = terminal_entry(menu, &panel, "Lint", format!("helm lint {path}"));
                        menu = terminal_entry(
                            menu,
                            &panel,
                            "Update dependencies",
                            format!("helm dependency update {path}"),
                        );
                        menu =
                            terminal_entry(menu, &panel, "Package", format!("helm package {path}"));
                        let push_dir = dir.clone();
                        menu = panel_entry(
                            menu,
                            &panel,
                            "Push to a registry…",
                            move |panel, window, cx| panel.open_push_form(&push_dir, window, cx),
                        );
                        let context = context.clone();
                        menu = panel_entry(menu, &panel, "Deploy…", move |panel, window, cx| {
                            panel.open_deploy_form(&dir, context.clone(), window, cx)
                        });
                        menu = menu.separator();
                    }
                    panel_entry(menu, &panel, "Pull a chart…", |panel, window, cx| {
                        panel.open_pull_form(window, cx)
                    })
                }))
            })
            .into_any_element()
    }

    fn chart(&mut self, dir: &Path, cx: &mut Context<Self>) -> Option<ChartInfo> {
        let root = self.root(cx)?;
        let chart = std::fs::read_to_string(root.join(dir).join("Chart.yaml"))
            .ok()
            .and_then(|text| commands::chart_info(&text));
        if chart.is_none() {
            self.action_error = Some("Chart.yaml has no name".into());
            cx.notify();
        }
        chart
    }

    fn open_push_form(&mut self, dir: &Path, window: &mut Window, cx: &mut Context<Self>) {
        let Some(chart) = self.chart(dir, cx) else {
            return;
        };
        let path = commands::chart_path(dir);
        let preview_path = path.clone();
        let registry = self.remembered("helm-registry", cx);
        let confirm = production::is_production(&registry).then(|| registry.clone());
        let preview_chart = ChartInfo {
            name: chart.name.clone(),
            version: chart.version.clone(),
            has_dependencies: chart.has_dependencies,
        };
        self.open_form(
            "Push the chart to an OCI registry",
            vec![Field {
                label: "Registry (for example harbor.example.com/charts)".into(),
                value: registry,
            }],
            move |values| commands::helm_push(&preview_chart, &preview_path, &values[0]),
            confirm,
            "Push",
            move |panel, values, window, cx| {
                let command = commands::helm_push(&chart, &path, &values[0]);
                panel.remember("helm-registry", values[0].clone(), cx);
                // On an authentication error, the next command logs in and the user runs it again.
                let registry = values[0].trim_start_matches("oci://").split('/').next().unwrap_or_default().to_string();
                panel.run_in_terminal(
                    format!(
                        "{command} || {{ echo; echo 'Not logged in? Run: helm registry login {registry}'; }}"
                    ),
                    window,
                    cx,
                );
            },
            window,
            cx,
        );
    }

    fn open_deploy_form(
        &mut self,
        dir: &Path,
        context: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(chart) = self.chart(dir, cx) else {
            return;
        };
        let Some(root) = self.root(cx) else {
            return;
        };
        let namespace = self
            .state
            .read(cx)
            .kubernetes_namespace
            .as_ref()
            .map_or_else(|| "default".to_string(), |namespace| namespace.to_string());
        let values = values_files(&root.join(dir))
            .into_iter()
            .next()
            .map(|file| shell_quote(&dir.join(file).to_string_lossy()))
            .unwrap_or_default();
        let path = commands::chart_path(dir);
        let confirm = context
            .clone()
            .filter(|context| production::is_production(context))
            .or_else(|| production::is_production(&namespace).then(|| namespace.clone()));
        let preview_context = context.clone();
        let command = move |context: &Option<String>, values: &[String]| {
            format!(
                "helm {}",
                commands::helm_deploy(
                    context.as_deref(),
                    &values[0],
                    &path,
                    &values[1],
                    &values[2]
                )
                .join(" ")
            )
        };
        self.open_form(
            "Deploy the chart",
            vec![
                Field {
                    label: "Release name".into(),
                    value: chart.name,
                },
                Field {
                    label: "Namespace".into(),
                    value: namespace,
                },
                Field {
                    label: "Values file".into(),
                    value: values,
                },
            ],
            {
                let command = command.clone();
                move |values| command(&preview_context, values)
            },
            confirm,
            "Deploy",
            move |panel, values, window, cx| {
                panel.run_in_terminal(command(&context, &values), window, cx);
            },
            window,
            cx,
        );
    }

    fn open_pull_form(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.open_form(
            "Pull a chart",
            vec![
                Field {
                    label: "Chart (oci://… or repository/chart)".into(),
                    value: String::new(),
                },
                Field {
                    label: "Folder".into(),
                    value: "charts".into(),
                },
            ],
            |values| commands::helm_pull(&values[0], &values[1]),
            None,
            "Pull",
            |panel, values, window, cx| {
                panel.run_in_terminal(commands::helm_pull(&values[0], &values[1]), window, cx)
            },
            window,
            cx,
        );
    }

    pub(crate) fn render_release_menu(
        &self,
        release: &HelmRelease,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let panel = cx.weak_entity();
        let context = self.kube_context(cx).map(|context| context.to_string());
        let name = release.name.clone();
        let namespace = release.namespace.clone();
        PopoverMenu::new(SharedString::from(format!(
            "helm-release-menu-{namespace}-{name}"
        )))
        .trigger_with_tooltip(
            menu_button(format!("helm-release-trigger-{namespace}-{name}")),
            Tooltip::text("Actions"),
        )
        .anchor(Anchor::TopRight)
        .menu(move |window, cx| {
            let panel = panel.clone();
            let context = context.clone();
            let name = name.clone();
            let namespace = namespace.clone();
            Some(ContextMenu::build(window, cx, move |menu, _, _| {
                let ctx = context.as_deref();
                let mut menu = terminal_entry(
                    menu,
                    &panel,
                    "History",
                    commands::helm_terminal(ctx, &namespace, &["history", &name]),
                );
                menu = terminal_entry(
                    menu,
                    &panel,
                    "Show applied values",
                    commands::helm_terminal(ctx, &namespace, &["get", "values", &name]),
                );
                menu = menu.separator();
                let (upgrade_name, upgrade_context) = (name.clone(), context.clone());
                let upgrade_namespace = namespace.clone();
                menu = panel_entry(
                    menu,
                    &panel,
                    "Upgrade to another version…",
                    move |panel, window, cx| {
                        panel.open_upgrade_form(
                            upgrade_name.clone(),
                            upgrade_namespace.clone(),
                            upgrade_context.clone(),
                            window,
                            cx,
                        )
                    },
                );
                let (rollback_name, rollback_context) = (name.clone(), context.clone());
                let rollback_namespace = namespace.clone();
                menu = panel_entry(
                    menu,
                    &panel,
                    "Roll back to the previous revision",
                    move |panel, window, cx| {
                        let args = commands::helm_rollback(
                            rollback_context.as_deref(),
                            &rollback_namespace,
                            &rollback_name,
                        );
                        let target = rollback_context.clone().unwrap_or_default();
                        panel.confirm_then(
                            &target,
                            "Roll back this release?",
                            format!("helm {}", args.join(" ")),
                            move |panel, _, cx| {
                                panel.run_command("helm rollback", "helm", args, cx)
                            },
                            window,
                            cx,
                        );
                    },
                );
                let (uninstall_name, uninstall_context) = (name.clone(), context.clone());
                let uninstall_namespace = namespace.clone();
                panel_entry(menu, &panel, "Uninstall…", move |panel, window, cx| {
                    let args = commands::helm_uninstall(
                        uninstall_context.as_deref(),
                        &uninstall_namespace,
                        &uninstall_name,
                    );
                    let command = format!("helm {}", args.join(" "));
                    panel.open_form(
                        "Uninstall this release",
                        Vec::new(),
                        move |_| command.clone(),
                        Some(uninstall_name.clone()),
                        "Uninstall",
                        move |panel, _, _, cx| {
                            panel.run_command("helm uninstall", "helm", args, cx)
                        },
                        window,
                        cx,
                    );
                })
            }))
        })
        .into_any_element()
    }

    fn open_upgrade_form(
        &mut self,
        release: String,
        namespace: String,
        context: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let confirm = context
            .clone()
            .filter(|context| production::is_production(context));
        let preview = {
            move |values: &[String]| {
                format!(
                    "helm {}",
                    commands::helm_upgrade_version(
                        context.as_deref(),
                        &namespace,
                        &release,
                        &values[0],
                        &values[1]
                    )
                    .join(" ")
                )
            }
        };
        self.open_form(
            "Upgrade the release to another chart version",
            vec![
                Field {
                    label: "Chart (oci://…, repository/chart or folder)".into(),
                    value: String::new(),
                },
                Field {
                    label: "Version".into(),
                    value: String::new(),
                },
            ],
            preview.clone(),
            confirm,
            "Upgrade",
            move |panel, values, window, cx| panel.run_in_terminal(preview(&values), window, cx),
            window,
            cx,
        );
    }

    pub(crate) fn render_image_menu(
        &self,
        engine: &'static str,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let root = self.root(cx)?;
        if !["Dockerfile", "Containerfile"]
            .iter()
            .any(|file| root.join(file).is_file())
        {
            return None;
        }
        let panel = cx.weak_entity();
        Some(
            PopoverMenu::new("image-menu")
                .trigger_with_tooltip(
                    Button::new("image-menu-trigger", "Image")
                        .label_size(LabelSize::Small)
                        .end_icon(Icon::new(IconName::ChevronDown).size(IconSize::XSmall)),
                    Tooltip::text("Build and push the project's image"),
                )
                .anchor(Anchor::TopRight)
                .menu(move |window, cx| {
                    let panel = panel.clone();
                    Some(ContextMenu::build(window, cx, move |menu, _, _| {
                        let menu =
                            panel_entry(menu, &panel, "Build…", move |panel, window, cx| {
                                panel.open_image_form(engine, false, window, cx)
                            });
                        panel_entry(menu, &panel, "Push…", move |panel, window, cx| {
                            panel.open_image_form(engine, true, window, cx)
                        })
                    }))
                })
                .into_any_element(),
        )
    }

    fn open_image_form(
        &mut self,
        engine: &'static str,
        push: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(root) = self.root(cx) else {
            return;
        };
        let executor = cx.background_executor().clone();
        cx.spawn_in(window, async move |this, cx| {
            let tag = probes::run(&executor, &root, "git", &["rev-parse", "--short", "HEAD"])
                .await
                .map(|commit| commit.trim().to_string())
                .ok()
                .filter(|commit| !commit.is_empty())
                .unwrap_or_else(|| "latest".into());
            this.update_in(cx, |panel, window, cx| {
                panel.open_image_form_with_tag(engine, push, tag, window, cx)
            })
            .log_err();
        })
        .detach();
    }

    fn open_image_form_with_tag(
        &mut self,
        engine: &'static str,
        push: bool,
        tag: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let image = self.remembered("image", cx);
        let confirm = (push && production::is_production(&image)).then(|| image.clone());
        let build = move |values: &[String]| {
            if push {
                commands::image_push(engine, &values[0], &values[1])
            } else {
                commands::image_build(engine, &values[0], &values[1])
            }
        };
        self.open_form(
            if push {
                "Push the image"
            } else {
                "Build the image"
            },
            vec![
                Field {
                    label: "Image (for example harbor.example.com/shop/api)".into(),
                    value: image,
                },
                Field {
                    label: "Tag (current commit)".into(),
                    value: tag,
                },
            ],
            build,
            confirm,
            if push { "Push" } else { "Build" },
            move |panel, values, window, cx| {
                panel.remember("image", values[0].clone(), cx);
                panel.run_in_terminal(build(&values), window, cx);
            },
            window,
            cx,
        );
    }
}
