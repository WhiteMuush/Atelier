//! The Terraform tab: state grouped by module and type, the stored plan with its summary,
//! Apply behind the production guard, workspaces, and clickable validate and fmt results.

use std::time::Duration;

use gpui::{Anchor, AnyElement, Context, PromptLevel, SharedString, Task, Window};
use ui::{ContextMenu, PopoverMenu, Tooltip, prelude::*};
use util::ResultExt as _;

use crate::{
    DashboardPanel,
    actions::{menu_button, panel_entry, terminal_entry},
    group_heading, message, namespace_heading,
    probes::{self, Terraform},
    production, row,
    terraform::{self, Change, Diagnostic, Plan},
};

/// `plan` refreshes every resource: it can take minutes on a real project.
const PLAN_TIMEOUT: Duration = Duration::from_secs(600);

#[derive(Default)]
pub(crate) struct TerraformView {
    busy: Option<&'static str>,
    plan: Option<Result<Plan, SharedString>>,
    diagnostics: Vec<Diagnostic>,
    unformatted: Vec<String>,
    task: Option<Task<()>>,
}

enum PlanOutcome {
    Planned(Plan),
    Failed(Vec<Diagnostic>, String),
}

impl DashboardPanel {
    pub(crate) fn render_terraform(
        &self,
        probe: &probes::Probe<Terraform>,
        cx: &mut Context<Self>,
    ) -> (Vec<AnyElement>, Vec<AnyElement>) {
        let terraform = match probe {
            None => return (Vec::new(), Vec::new()),
            Some(Err(error)) => return (Vec::new(), vec![message(error.clone())]),
            Some(Ok(terraform)) => terraform,
        };
        let binary = terraform.binary;
        if !terraform.initialized {
            let init = self.terminal_button(
                "terraform-init",
                IconName::Download,
                "Init",
                format!("{binary} init"),
                cx,
            );
            let rows = vec![
                row(
                    "terraform-workspace",
                    Some(Color::Warning),
                    terraform.workspace.clone(),
                    "not initialized",
                )
                .into_any_element(),
                message("No state yet: run Init".into()),
            ];
            return (vec![init], rows);
        }

        let view = &self.terraform;
        let workspace = terraform.workspace.to_string();
        let has_plan = matches!(view.plan, Some(Ok(_)));
        let mut header = vec![
            self.button(
                "terraform-validate",
                IconName::Check,
                "Validate and check formatting",
                move |panel, _, cx| panel.terraform_validate(binary, cx),
                cx,
            ),
            self.button(
                "terraform-plan",
                IconName::FileDiff,
                "Plan (saved to tfplan)",
                move |panel, _, cx| panel.terraform_plan(binary, cx),
                cx,
            ),
        ];
        if has_plan {
            let apply_workspace = workspace.clone();
            header.push(self.button(
                "terraform-apply",
                IconName::PlayOutlined,
                "Apply the saved plan",
                move |panel, window, cx| {
                    panel.terraform_apply(binary, apply_workspace.clone(), window, cx)
                },
                cx,
            ));
        }
        header.push(self.terraform_menu(terraform, cx));

        let mut rows = vec![
            row(
                "terraform-workspace",
                Some(if production::is_production(&workspace) {
                    Color::Error
                } else {
                    Color::Success
                }),
                terraform.workspace.clone(),
                if terraform::is_dev_workspace(&workspace) {
                    "workspace"
                } else {
                    "workspace · guarded"
                },
            )
            .into_any_element(),
        ];
        if let Some(busy) = view.busy {
            rows.push(message(busy.into()));
        }
        rows.extend(self.render_diagnostics(cx));
        rows.extend(self.render_plan(cx));
        rows.extend(self.render_state(binary, &terraform.resources, cx));
        (header, rows)
    }

    fn terraform_menu(&self, terraform: &Terraform, cx: &mut Context<Self>) -> AnyElement {
        let panel = cx.weak_entity();
        let binary = terraform.binary;
        let others: Vec<String> = terraform
            .workspaces
            .iter()
            .filter(|(_, current)| !current)
            .map(|(name, _)| name.clone())
            .collect();
        PopoverMenu::new("terraform-menu")
            .trigger_with_tooltip(
                menu_button("terraform-menu-trigger".into()),
                Tooltip::text("Terraform actions"),
            )
            .anchor(Anchor::TopRight)
            .menu(move |window, cx| {
                let panel = panel.clone();
                let others = others.clone();
                Some(ContextMenu::build(window, cx, move |menu, _, _| {
                    let mut menu = terminal_entry(
                        menu,
                        &panel,
                        "Init -upgrade",
                        format!("{binary} init -upgrade"),
                    );
                    menu = terminal_entry(
                        menu,
                        &panel,
                        "Format files",
                        format!("{binary} fmt -recursive"),
                    );
                    if !others.is_empty() {
                        menu = menu.separator().header("Switch workspace");
                    }
                    for name in others {
                        let label = name.clone();
                        menu = panel_entry(menu, &panel, label, move |panel, window, cx| {
                            panel.terraform_select_workspace(binary, name.clone(), window, cx)
                        });
                    }
                    menu
                }))
            })
            .into_any_element()
    }

    fn render_diagnostics(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let view = &self.terraform;
        if view.diagnostics.is_empty() && view.unformatted.is_empty() {
            return Vec::new();
        }
        let mut rows = vec![namespace_heading("Problems".into())];
        for (index, diagnostic) in view.diagnostics.iter().enumerate() {
            let location = match (&diagnostic.file, diagnostic.line) {
                (Some(file), Some(line)) => format!("{file}:{line}"),
                (Some(file), None) => file.clone(),
                _ => String::new(),
            };
            let target = diagnostic.file.clone();
            let line = diagnostic.line;
            rows.push(
                row(
                    format!("terraform-diagnostic-{index}"),
                    Some(if diagnostic.error {
                        Color::Error
                    } else {
                        Color::Warning
                    }),
                    diagnostic.summary.clone(),
                    location,
                )
                .tooltip(Tooltip::text(diagnostic.detail.clone()))
                .on_click(cx.listener(move |panel, _, window, cx| {
                    if let Some(target) = target.clone() {
                        panel.open_finding(target.into(), line, window, cx);
                    }
                }))
                .into_any_element(),
            );
        }
        for (index, file) in view.unformatted.iter().enumerate() {
            let target = file.clone();
            rows.push(
                row(
                    format!("terraform-fmt-{index}"),
                    Some(Color::Warning),
                    file.clone(),
                    "not formatted",
                )
                .on_click(cx.listener(move |panel, _, window, cx| {
                    panel.open_finding(target.clone().into(), None, window, cx);
                }))
                .into_any_element(),
            );
        }
        rows
    }

    fn render_plan(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let plan = match &self.terraform.plan {
            None => return Vec::new(),
            Some(Err(error)) => {
                return vec![namespace_heading("Plan".into()), message(error.clone())];
            }
            Some(Ok(plan)) => plan,
        };
        let (add, change, destroy) = plan.summary();
        let mut rows = vec![
            namespace_heading("Plan".into()),
            h_flex()
                .px_2()
                .gap_3()
                .child(
                    Label::new(format!("+{add} to create"))
                        .size(LabelSize::Small)
                        .color(Color::Created),
                )
                .child(
                    Label::new(format!("~{change} to change"))
                        .size(LabelSize::Small)
                        .color(Color::Modified),
                )
                .child(
                    Label::new(format!("-{destroy} to destroy"))
                        .size(LabelSize::Small)
                        .color(Color::Deleted),
                )
                .into_any_element(),
        ];
        if plan.changes.is_empty() {
            rows.push(message(
                "No changes: the infrastructure matches the configuration".into(),
            ));
        }
        for (index, planned) in plan.changes.iter().enumerate() {
            let color = match planned.change {
                Change::Create => Color::Created,
                Change::Update => Color::Modified,
                Change::Delete | Change::Replace => Color::Deleted,
            };
            let address = planned.address.clone();
            rows.push(
                row(
                    format!("terraform-change-{index}"),
                    Some(color),
                    format!("{} {}", planned.change.symbol(), planned.address),
                    planned.change.label(),
                )
                .on_click(cx.listener(move |panel, _, window, cx| {
                    panel.terraform_open_declaration(&address, window, cx)
                }))
                .into_any_element(),
            );
        }
        rows
    }

    fn render_state(
        &self,
        binary: &'static str,
        resources: &Result<Vec<terraform::StateResource>, SharedString>,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let resources = match resources {
            Err(error) => return vec![message(error.clone())],
            Ok(resources) if resources.is_empty() => {
                return vec![message("No state yet: nothing has been applied".into())];
            }
            Ok(resources) => resources,
        };
        let mut rows = vec![namespace_heading(
            format!("State ({})", resources.len()).into(),
        )];
        for (module, kinds) in terraform::group_state(resources) {
            let count: usize = kinds.values().map(Vec::len).sum();
            let heading = module.unwrap_or_else(|| "root module".into());
            rows.push(group_heading(format!("{heading} · {count}").into()));
            for (kind, resources) in kinds {
                for resource in resources {
                    let address = resource.address;
                    rows.push(
                        row(
                            SharedString::from(format!("terraform-state-{address}")),
                            None,
                            resource.name,
                            kind.clone(),
                        )
                        .on_click(cx.listener(move |panel, _, window, cx| {
                            panel.terraform_show_resource(binary, address.clone(), window, cx)
                        }))
                        .into_any_element(),
                    );
                }
            }
        }
        rows
    }

    fn terraform_validate(&mut self, binary: &'static str, cx: &mut Context<Self>) {
        let Some(root) = self.state.read(cx).root(cx) else {
            return;
        };
        let executor = cx.background_executor().clone();
        self.terraform.busy = Some("Validating…");
        cx.notify();
        self.terraform.task = Some(cx.spawn(async move |this, cx| {
            let view_root = root.clone();
            let result = cx
                .background_spawn(async move {
                    let validate = probes::run_output(
                        &executor,
                        &root,
                        binary,
                        &["validate", "-json"],
                        PLAN_TIMEOUT,
                    )
                    .await?;
                    let diagnostics =
                        terraform::parse_validate(&String::from_utf8_lossy(&validate.stdout))?;
                    let fmt = probes::run_output(
                        &executor,
                        &root,
                        binary,
                        &["fmt", "-check", "-list=true", "-recursive"],
                        PLAN_TIMEOUT,
                    )
                    .await?;
                    let unformatted =
                        terraform::parse_fmt_check(&String::from_utf8_lossy(&fmt.stdout));
                    anyhow::Ok((diagnostics, unformatted))
                })
                .await;
            this.update(cx, |panel, cx| {
                let view = panel.views_of(&view_root).0;
                view.busy = None;
                match result {
                    Ok((diagnostics, unformatted)) => {
                        view.diagnostics = diagnostics;
                        view.unformatted = unformatted;
                    }
                    Err(error) => {
                        panel.action_error = Some(format!("{binary} validate: {error:#}").into())
                    }
                }
                cx.notify();
            })
            .log_err();
        }));
    }

    fn terraform_plan(&mut self, binary: &'static str, cx: &mut Context<Self>) {
        let Some(root) = self.state.read(cx).root(cx) else {
            return;
        };
        let executor = cx.background_executor().clone();
        self.terraform.busy = Some("Planning…");
        self.terraform.plan = None;
        cx.notify();
        self.terraform.task = Some(cx.spawn(async move |this, cx| {
            let view_root = root.clone();
            let result = cx
                .background_spawn(async move {
                    let output = probes::run_output(
                        &executor,
                        &root,
                        binary,
                        &terraform::plan_args(),
                        PLAN_TIMEOUT,
                    )
                    .await?;
                    if !output.status.success() {
                        let diagnostics =
                            terraform::stream_diagnostics(&String::from_utf8_lossy(&output.stdout));
                        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
                        return anyhow::Ok(PlanOutcome::Failed(diagnostics, stderr));
                    }
                    let show =
                        probes::run(&executor, &root, binary, &terraform::show_plan_args()).await?;
                    Ok(PlanOutcome::Planned(terraform::parse_plan(&show)?))
                })
                .await;
            this.update(cx, |panel, cx| {
                let view = panel.views_of(&view_root).0;
                view.busy = None;
                match result {
                    Ok(PlanOutcome::Planned(plan)) => {
                        view.diagnostics.clear();
                        view.plan = Some(Ok(plan));
                    }
                    Ok(PlanOutcome::Failed(diagnostics, stderr)) => {
                        let error = if diagnostics.is_empty() && !stderr.is_empty() {
                            stderr
                        } else {
                            "The plan failed: see the problems above".into()
                        };
                        view.diagnostics = diagnostics;
                        view.plan = Some(Err(error.into()));
                    }
                    Err(error) => view.plan = Some(Err(format!("{error:#}").into())),
                }
                cx.notify();
            })
            .log_err();
        }));
    }

    fn terraform_apply(
        &mut self,
        binary: &'static str,
        workspace: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let command = format!("{binary} apply {}", terraform::PLAN_FILE);
        let run = move |panel: &mut Self, window: &mut Window, cx: &mut Context<Self>| {
            // The saved plan is used once: after an apply it is stale.
            panel.terraform.plan = None;
            panel.run_in_terminal(command.clone(), window, cx);
        };
        if terraform::is_dev_workspace(&workspace) {
            self.confirm_then(
                "",
                "Apply the saved plan?",
                format!("{binary} apply {}", terraform::PLAN_FILE),
                run,
                window,
                cx,
            );
        } else {
            let preview = format!("{binary} apply {}", terraform::PLAN_FILE);
            self.open_form(
                "Apply the saved plan",
                Vec::new(),
                move |_| preview.clone(),
                Some(workspace),
                "Apply",
                move |panel, _, window, cx| run(panel, window, cx),
                window,
                cx,
            );
        }
    }

    fn terraform_select_workspace(
        &mut self,
        binary: &'static str,
        name: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let args = match terraform::workspace_select_args(&name) {
            Ok(args) => args,
            Err(error) => {
                self.action_error = Some(format!("{error:#}").into());
                cx.notify();
                return;
            }
        };
        let label = format!("{binary} workspace select {name}");
        // A plan belongs to the workspace it was made in.
        self.terraform = TerraformView::default();
        if production::is_production(&name) {
            self.confirm_then(
                &name,
                "Switch to a production workspace?",
                label.clone(),
                move |panel, _, cx| panel.run_command(label, binary, args, cx),
                window,
                cx,
            );
        } else {
            self.run_command(label, binary, args, cx);
        }
    }

    fn terraform_open_declaration(
        &mut self,
        address: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(root) = self.state.read(cx).root(cx) else {
            return;
        };
        match terraform::find_declaration(&root, address) {
            Some((file, line)) => {
                let file = file.to_string_lossy().into_owned();
                self.open_finding(file.into(), Some(line), window, cx);
            }
            None => {
                self.action_error = Some(format!("No .tf file declares {address}").into());
                cx.notify();
            }
        }
    }

    fn terraform_show_resource(
        &mut self,
        binary: &'static str,
        address: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(root) = self.state.read(cx).root(cx) else {
            return;
        };
        let executor = cx.background_executor().clone();
        cx.spawn_in(window, async move |this, cx| {
            let lookup = address.clone();
            let card = cx
                .background_spawn(async move {
                    let show = probes::run(&executor, &root, binary, &["show", "-json"]).await?;
                    terraform::resource_card(&show, &lookup)
                })
                .await;
            let detail = match card {
                Ok(card) if card.is_empty() => "No readable attributes".to_string(),
                Ok(card) => card
                    .iter()
                    .map(|(key, value)| format!("{key}: {value}"))
                    .collect::<Vec<_>>()
                    .join("\n"),
                Err(error) => format!("{error:#}"),
            };
            let answer = this.update_in(cx, |_, window, cx| {
                window.prompt(PromptLevel::Info, &address, Some(&detail), &["Close"], cx)
            })?;
            answer.await.ok();
            anyhow::Ok(())
        })
        .detach_and_log_err(cx);
    }
}
