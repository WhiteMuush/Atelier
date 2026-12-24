//! Kubernetes actions of the DevOps panel: scale, set image, delete, tracked port-forwards, and
//! the live state of the manifest open in the editor.

use std::process::Stdio;

use editor::Editor;
use gpui::{AnyElement, App, Context, SharedString, Task, Window};
use ui::{Tooltip, prelude::*};
use util::ResultExt as _;

use crate::{
    DashboardPanel,
    form::Field,
    kube::{self, LiveState, ManifestResource, PortForward},
    message, namespace_heading,
    probes::{self, Workload},
    production, row,
};

/// Manifests larger than this are not parsed on every render.
const MANIFEST_LIMIT: usize = 256 * 1024;

pub(crate) struct RunningForward {
    id: usize,
    forward: PortForward,
    _task: Task<()>,
}

/// The name the production guard checks: a production namespace counts even on a test context.
pub(crate) fn guarded_target(context: &str, workload: &Workload) -> String {
    if !production::is_production(context) && production::is_production(&workload.namespace) {
        workload.namespace.to_string()
    } else {
        context.to_string()
    }
}

fn preview(result: anyhow::Result<Vec<String>>) -> String {
    match result {
        Ok(args) => format!("kubectl {}", args.join(" ")),
        Err(error) => format!("{error:#}"),
    }
}

impl DashboardPanel {
    pub(crate) fn open_scale_form(
        &mut self,
        context: String,
        workload: Workload,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let target = guarded_target(&context, &workload);
        let confirm = production::is_production(&target).then_some(target);
        let preview_context = context.clone();
        let preview_workload = workload.clone();
        self.open_form(
            "Scale the workload",
            vec![Field {
                label: "Replicas".into(),
                value: workload.desired.to_string(),
            }],
            move |values| {
                preview(kube::scale_args(
                    &preview_context,
                    &preview_workload,
                    &values[0],
                ))
            },
            confirm,
            "Scale",
            move |panel, values, _, cx| match kube::scale_args(&context, &workload, &values[0]) {
                Ok(args) => panel.run_command("kubectl scale", "kubectl", args, cx),
                Err(error) => panel.show_error(format!("{error:#}"), cx),
            },
            window,
            cx,
        );
    }

    pub(crate) fn open_set_image_form(
        &mut self,
        context: String,
        workload: Workload,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let target = guarded_target(&context, &workload);
        let confirm = production::is_production(&target).then_some(target);
        let preview_context = context.clone();
        let preview_workload = workload.clone();
        self.open_form(
            "Set the image of a container",
            vec![
                Field {
                    label: "Container".into(),
                    value: workload.container.clone().unwrap_or_default(),
                },
                Field {
                    label: "Image".into(),
                    value: workload.image.clone().unwrap_or_default(),
                },
            ],
            move |values| {
                preview(kube::set_image_args(
                    &preview_context,
                    &preview_workload,
                    &values[0],
                    &values[1],
                ))
            },
            confirm,
            "Set image",
            move |panel, values, _, cx| match kube::set_image_args(
                &context, &workload, &values[0], &values[1],
            ) {
                Ok(args) => panel.run_command("kubectl set image", "kubectl", args, cx),
                Err(error) => panel.show_error(format!("{error:#}"), cx),
            },
            window,
            cx,
        );
    }

    pub(crate) fn delete_workload(
        &mut self,
        context: String,
        workload: Workload,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let args = kube::delete_args(&context, &workload);
        let command = format!("kubectl {}", args.join(" "));
        self.confirm_then(
            &guarded_target(&context, &workload),
            "Delete this workload? Its pods stop and it leaves the cluster.",
            command,
            move |panel, _, cx| panel.run_command("kubectl delete", "kubectl", args, cx),
            window,
            cx,
        );
    }

    pub(crate) fn open_port_forward_form(
        &mut self,
        context: String,
        workload: Workload,
        port: u16,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let preview_context = context.clone();
        let preview_workload = workload.clone();
        self.open_form(
            "Forward a port to this workload",
            vec![
                Field {
                    label: "Local port".into(),
                    value: port.to_string(),
                },
                Field {
                    label: "Workload port".into(),
                    value: port.to_string(),
                },
            ],
            move |values| {
                preview(
                    PortForward::new(&preview_context, &preview_workload, &values[0], &values[1])
                        .map(|forward| forward.args()),
                )
            },
            None,
            "Forward",
            move |panel, values, _, cx| match PortForward::new(
                &context, &workload, &values[0], &values[1],
            ) {
                Ok(forward) => panel.start_port_forward(forward, cx),
                Err(error) => panel.show_error(format!("{error:#}"), cx),
            },
            window,
            cx,
        );
    }

    fn show_error(&mut self, error: String, cx: &mut Context<Self>) {
        self.action_error = Some(error.into());
        cx.notify();
    }

    /// Runs kubectl port-forward as a background process owned by the panel: stopping the row,
    /// or quitting Atelier, drops the task and kills the process.
    pub(crate) fn start_port_forward(&mut self, forward: PortForward, cx: &mut Context<Self>) {
        if let Some(running) = self
            .port_forwards
            .iter()
            .find(|running| running.forward.conflicts_with(&forward))
        {
            let error = format!(
                "localhost:{} already forwards to {}",
                forward.local, running.forward.target
            );
            self.show_error(error, cx);
            return;
        }
        let Some(root) = self.state.read(cx).root(cx) else {
            return;
        };
        let id = self.next_forward_id;
        self.next_forward_id += 1;
        let args = forward.args();
        let task = cx.spawn(async move |this, cx| {
            let output = smol::process::Command::new("kubectl")
                .args(&args)
                .envs(probes::kubeconfig_env(&root))
                .current_dir(&root)
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::piped())
                .kill_on_drop(true)
                .output()
                .await;
            let reason = match output {
                Ok(output) => String::from_utf8_lossy(&output.stderr)
                    .lines()
                    .rev()
                    .find(|line| !line.trim().is_empty())
                    .map(|line| line.trim().to_string())
                    .unwrap_or_else(|| format!("kubectl exited ({})", output.status)),
                Err(error) => format!("kubectl could not start: {error}"),
            };
            this.update(cx, |this, cx| {
                this.port_forwards.retain(|running| running.id != id);
                this.show_error(format!("Port-forward stopped: {reason}"), cx);
            })
            .log_err();
        });
        self.action_error = None;
        self.port_forwards.push(RunningForward {
            id,
            forward,
            _task: task,
        });
        cx.notify();
    }

    fn stop_port_forward(&mut self, id: usize, cx: &mut Context<Self>) {
        self.port_forwards.retain(|running| running.id != id);
        cx.notify();
    }

    pub(crate) fn render_port_forwards(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        if self.port_forwards.is_empty() {
            return Vec::new();
        }
        let mut rows = vec![namespace_heading("Port-forwards".into())];
        for running in &self.port_forwards {
            let id = running.id;
            let url = format!("http://localhost:{}", running.forward.local);
            rows.push(
                row(
                    format!("port-forward-{id}"),
                    Some(Color::Success),
                    format!("localhost:{}", running.forward.local),
                    format!("{}:{}", running.forward.target, running.forward.remote),
                )
                .tooltip(Tooltip::text(running.forward.label()))
                .end_slot(
                    h_flex()
                        .child(
                            IconButton::new(("port-forward-open", id), IconName::ArrowUpRight)
                                .icon_size(IconSize::Small)
                                .tooltip(Tooltip::text("Open in the browser"))
                                .on_click(move |_, _, cx| cx.open_url(&url)),
                        )
                        .child(
                            IconButton::new(("port-forward-stop", id), IconName::Stop)
                                .icon_size(IconSize::Small)
                                .tooltip(Tooltip::text("Stop forwarding"))
                                .on_click(cx.listener(move |panel, _, _, cx| {
                                    panel.stop_port_forward(id, cx)
                                })),
                        ),
                )
                .into_any_element(),
            );
        }
        rows
    }

    /// The resources of the YAML manifest open in the editor, parsed from the buffer.
    pub(crate) fn open_manifest(&self, cx: &App) -> Option<Result<Vec<ManifestResource>, String>> {
        self.active_manifest(cx)?;
        let workspace = self.workspace.upgrade()?;
        let editor = workspace.read(cx).active_item_as::<Editor>(cx)?;
        let text = editor
            .read(cx)
            .buffer()
            .read(cx)
            .as_singleton()?
            .read(cx)
            .text();
        if text.len() > MANIFEST_LIMIT {
            return None;
        }
        match kube::parse_manifest(&text) {
            Ok(resources) => resources.map(Ok),
            Err(error) => Some(Err(format!("The YAML does not parse: {error}"))),
        }
    }

    /// What the open manifest declares, next to what runs in the cluster.
    pub(crate) fn render_manifest_state(
        &self,
        manifest: &Result<Vec<ManifestResource>, String>,
        workloads: &[Workload],
        default_namespace: &str,
    ) -> Vec<AnyElement> {
        let resources = match manifest {
            Err(error) => return vec![message(error.clone().into())],
            Ok(resources) if resources.is_empty() => return Vec::new(),
            Ok(resources) => resources,
        };
        let now = chrono::Utc::now();
        let mut rows = vec![namespace_heading("Open manifest".into())];
        for (index, resource) in resources.iter().enumerate() {
            let label = format!("{}/{}", resource.kind, resource.name);
            let (color, detail): (Option<Color>, SharedString) =
                match kube::live_state(resource, workloads, default_namespace) {
                    LiveState::Running(workload) => {
                        let color = if workload.is_ready() {
                            Color::Success
                        } else {
                            Color::Warning
                        };
                        let detail = [
                            Some(format!("{}/{} ready", workload.ready, workload.desired)),
                            workload.image.clone(),
                            workload
                                .created
                                .as_deref()
                                .and_then(|created| kube::age(created, now)),
                        ]
                        .into_iter()
                        .flatten()
                        .collect::<Vec<_>>()
                        .join(" · ");
                        (Some(color), detail.into())
                    }
                    LiveState::Missing => (
                        Some(Color::Muted),
                        "not in the cluster, use Apply this file".into(),
                    ),
                    LiveState::NotTracked => (None, "not read by the panel".into()),
                };
            rows.push(
                row(format!("manifest-resource-{index}"), color, label, detail).into_any_element(),
            );
        }
        rows
    }
}
