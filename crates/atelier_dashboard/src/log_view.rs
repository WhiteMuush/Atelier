//! A CI job log in a read-only editor tab, opened at the first error, with the actions that
//! close the debugging loop: send it to the agent, rerun the job.

use std::path::PathBuf;

use editor::Editor;
use gpui::{Entity, EventEmitter, FocusHandle, Focusable, Task, WeakEntity};
use multi_buffer::MultiBuffer;
use ui::{Tooltip, prelude::*};
use util::ResultExt as _;
use workspace::{Item, Workspace};

use crate::{
    agent, ci,
    live::{LiveJob, LiveRun},
    pipeline::Provider,
    probes,
};

pub struct LogView {
    editor: Entity<Editor>,
    workspace: WeakEntity<Workspace>,
    root: PathBuf,
    provider: Provider,
    run: LiveRun,
    job: LiveJob,
    log: String,
    status: Option<(SharedString, Color)>,
    rerun_task: Task<()>,
}

impl EventEmitter<()> for LogView {}

impl Focusable for LogView {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        self.editor.focus_handle(cx)
    }
}

impl Item for LogView {
    type Event = ();

    fn tab_content_text(&self, _: usize, _: &App) -> SharedString {
        format!("job {} · run {}", self.job.name, self.run.id).into()
    }

    fn tab_icon(&self, _: &Window, _: &App) -> Option<Icon> {
        Some(Icon::new(IconName::Terminal))
    }

    fn tab_tooltip_text(&self, _: &App) -> Option<SharedString> {
        Some(format!("{} log of {}", self.provider.label(), self.job.name).into())
    }
}

/// Reads the job's log, then opens it in a new tab of `workspace`.
pub fn open(
    workspace: WeakEntity<Workspace>,
    root: PathBuf,
    provider: Provider,
    run: LiveRun,
    job: LiveJob,
    window: &mut Window,
    cx: &mut App,
) {
    let executor = cx.background_executor().clone();
    window
        .spawn(cx, async move |cx| {
            let log = ci::fetch_log(&executor, &root, provider, &job).await;
            workspace.update_in(cx, |workspace, window, cx| {
                let log = match log {
                    Ok(log) => log,
                    Err(error) => format!("Could not read the log.\n\n{error:#}"),
                };
                let project = workspace.project().clone();
                let handle = cx.weak_entity();
                let view = cx.new(|cx| {
                    LogView::new(handle, project, root, provider, run, job, log, window, cx)
                });
                workspace.add_item_to_active_pane(Box::new(view), None, true, window, cx);
            })
        })
        .detach_and_log_err(cx);
}

impl LogView {
    #[allow(clippy::too_many_arguments)]
    fn new(
        workspace: WeakEntity<Workspace>,
        project: Entity<project::Project>,
        root: PathBuf,
        provider: Provider,
        run: LiveRun,
        job: LiveJob,
        log: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let buffer = project.update(cx, |project, cx| {
            project.create_local_buffer(&log, None, false, cx)
        });
        let title = format!("job {} · run {}", job.name, run.id);
        let multibuffer = cx.new(|cx| MultiBuffer::singleton(buffer, cx).with_title(title));
        let first_error = ci::first_error_line(&log);
        let editor = cx.new(|cx| {
            let mut editor = Editor::for_multibuffer(multibuffer, Some(project), window, cx);
            editor.set_read_only(true);
            if let Some(line) = first_error {
                editor.go_to_singleton_buffer_point(text::Point::new(line as u32, 0), window, cx);
            }
            editor
        });
        Self {
            editor,
            workspace,
            root,
            provider,
            run,
            job,
            log,
            status: None,
            rerun_task: Task::ready(()),
        }
    }

    fn send_to_agent(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let prompt = ci::failure_prompt(&ci::JobFailure {
            provider: self.provider,
            run: &self.run,
            job: &self.job,
            log: &self.log,
        });
        self.workspace
            .update(cx, |workspace, cx| {
                agent::open_thread(workspace, &prompt, window, cx)
            })
            .log_err();
    }

    fn rerun(&mut self, cx: &mut Context<Self>) {
        let (program, args) = ci::rerun_command(self.provider, &self.run, Some(&self.job));
        let executor = cx.background_executor().clone();
        let root = self.root.clone();
        self.status = Some(("Rerunning…".into(), Color::Muted));
        cx.notify();
        self.rerun_task = cx.spawn(async move |this, cx| {
            let result = probes::run(&executor, &root, program, &args).await;
            this.update(cx, |this, cx| {
                this.status = Some(match result {
                    Ok(_) => (
                        "Rerun started: the pipeline diagram shows it live".into(),
                        Color::Success,
                    ),
                    Err(error) => (format!("{program}: {error:#}").into(), Color::Error),
                });
                cx.notify();
            })
            .log_err();
        });
    }
}

impl Render for LogView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let url = self.job.url.clone();
        v_flex()
            .size_full()
            .child(
                h_flex()
                    .flex_none()
                    .px_2()
                    .py_1()
                    .gap_2()
                    .justify_between()
                    .border_b_1()
                    .border_color(cx.theme().colors().border)
                    .child(
                        h_flex()
                            .gap_2()
                            .min_w_0()
                            .child(
                                Label::new(format!(
                                    "{} · {}",
                                    self.provider.label(),
                                    self.job.name
                                ))
                                .size(LabelSize::Small),
                            )
                            .child(
                                Label::new(format!("run {} · {}", self.run.id, self.run.sha))
                                    .size(LabelSize::Small)
                                    .color(Color::Muted),
                            )
                            .when_some(self.status.clone(), |row, (status, color)| {
                                row.child(
                                    Label::new(status)
                                        .size(LabelSize::Small)
                                        .color(color)
                                        .truncate(),
                                )
                            }),
                    )
                    .child(
                        h_flex()
                            .gap_1()
                            .child(
                                Button::new("log-send-to-agent", "Send to agent")
                                    .label_size(LabelSize::Small)
                                    .start_icon(Icon::new(IconName::Sparkle).size(IconSize::XSmall))
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.send_to_agent(window, cx)
                                    })),
                            )
                            .child(
                                Button::new("log-rerun", "Rerun")
                                    .label_size(LabelSize::Small)
                                    .start_icon(
                                        Icon::new(IconName::RotateCw).size(IconSize::XSmall),
                                    )
                                    .on_click(cx.listener(|this, _, _, cx| this.rerun(cx))),
                            )
                            .when(!url.is_empty(), |row| {
                                row.child(
                                    IconButton::new("log-open-web", IconName::ArrowUpRight)
                                        .icon_size(IconSize::Small)
                                        .tooltip(Tooltip::text("Open the job page"))
                                        .on_click(move |_, _, cx| cx.open_url(&url)),
                                )
                            }),
                    ),
            )
            .child(div().flex_1().min_h_0().child(self.editor.clone()))
    }
}
