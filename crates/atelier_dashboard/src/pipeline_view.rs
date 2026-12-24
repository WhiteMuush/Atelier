//! The floating, animated diagram of the project's whole CI/CD chain.

use std::{
    path::PathBuf,
    time::{Duration, Instant},
};

use editor::Editor;
use gpui::{
    Bounds, DismissEvent, EventEmitter, FocusHandle, Focusable, Hsla, PathBuilder, Pixels, Point,
    ScrollEvent, ScrollHandle, Task, WeakEntity, canvas, point, px, quad, size,
};
use ui::{Tooltip, prelude::*, utils::WithRemSize};
use util::ResultExt as _;
use workspace::{ModalView, OpenOptions, Workspace};

use crate::{
    ResetZoom, agent,
    ci::{self, LintFinding},
    live::{self, LiveRun, LiveStatus},
    log_view,
    pan::{self, Pan},
    pipeline::{self, Check, Job, Pipeline, Role},
    probes, skills,
};

const CARD_WIDTH: f32 = 228.;
const CARD_HEIGHT: f32 = 100.;
const COLUMN_GAP: f32 = 120.;
const ROW_GAP: f32 = 24.;
const PADDING: f32 = 48.;
const TITLE_HEIGHT: f32 = 30.;
const STEP: f32 = 1.4;
const PAUSE: f32 = 1.8;
const RELOAD_EVERY: Duration = Duration::from_secs(2);
const LIVE_RELOAD_EVERY: Duration = Duration::from_secs(15);

#[derive(Clone, Copy, PartialEq)]
enum Mode {
    Simulation,
    Live,
}

#[derive(Clone, Copy, PartialEq)]
enum CardState {
    Waiting,
    Running,
    Done,
    Failed,
}

struct Ghost {
    column: usize,
    label: &'static str,
}

/// Where the diagram is in its animation, for one frame.
struct Clock {
    /// The states come from the last real run, not from the simulation.
    live: bool,
    /// Seconds since the simulation last started over.
    time: f32,
    /// The column of each job.
    column_of: Vec<usize>,
}

impl Clock {
    fn simulated(&self, column: usize) -> CardState {
        let start = column as f32 * STEP;
        if self.time < start {
            CardState::Waiting
        } else if self.time < start + STEP {
            CardState::Running
        } else {
            CardState::Done
        }
    }
}

struct Edge {
    start: Point<Pixels>,
    end: Point<Pixels>,
    /// It leads to or from the job under the mouse.
    highlighted: bool,
    /// How far its particle is, from 0 to 1.
    progress: Option<f32>,
    color: Hsla,
}

pub struct PipelineModal {
    workspace: WeakEntity<Workspace>,
    root: PathBuf,
    pipeline: Option<Result<Pipeline, SharedString>>,
    checks: Vec<Check>,
    ghosts: Vec<Ghost>,
    started: Instant,
    paused_at: Option<f32>,
    hovered: Option<usize>,
    loaded_at: Instant,
    scroll: ScrollHandle,
    pan: Pan,
    zoom: f32,
    focus_handle: FocusHandle,
    mode: Mode,
    live_run: Option<LiveRun>,
    live_error: Option<SharedString>,
    live_fetched_at: Instant,
    lint: Option<Result<Vec<LintFinding>, SharedString>>,
    linting: bool,
    action_status: Option<(SharedString, Color)>,
    action_task: Task<()>,
}

impl EventEmitter<DismissEvent> for PipelineModal {}
impl ModalView for PipelineModal {
    fn fade_out_background(&self) -> bool {
        true
    }
}

impl Focusable for PipelineModal {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

fn role_icon(role: Role) -> IconName {
    match role {
        Role::Lint => IconName::Check,
        Role::Test => IconName::Debug,
        Role::Security => IconName::FileLock,
        Role::Build => IconName::ToolHammer,
        Role::SupplyChain => IconName::BoxOpen,
        Role::Deploy => IconName::ArrowUpRight,
        Role::Other => IconName::Settings,
    }
}

fn ghost_column(pipeline: &Pipeline, role: Role) -> usize {
    let column_of = |wanted: Role| {
        pipeline.layout.iter().position(|jobs| {
            jobs.iter()
                .any(|&index| pipeline.jobs[index].role == wanted)
        })
    };
    let fallback = match role {
        Role::Security | Role::Lint => [Role::Test, Role::Build],
        Role::SupplyChain => [Role::Build, Role::Security],
        _ => [Role::Build, Role::Test],
    };
    column_of(role)
        .or_else(|| fallback.iter().find_map(|&role| column_of(role)))
        .unwrap_or(pipeline.layout.len().saturating_sub(1) / 2)
}

impl PipelineModal {
    pub fn new(workspace: WeakEntity<Workspace>, root: PathBuf, cx: &mut Context<Self>) -> Self {
        let mut this = Self {
            workspace,
            root,
            pipeline: None,
            checks: Vec::new(),
            ghosts: Vec::new(),
            started: Instant::now(),
            paused_at: None,
            hovered: None,
            loaded_at: Instant::now(),
            scroll: ScrollHandle::new(),
            pan: Pan::default(),
            zoom: 1.,
            focus_handle: cx.focus_handle(),
            mode: Mode::Simulation,
            live_run: None,
            live_error: None,
            // A fetch is due right away; the first render starts it.
            live_fetched_at: Instant::now() - LIVE_RELOAD_EVERY,
            lint: None,
            linting: false,
            action_status: None,
            action_task: Task::ready(()),
        };
        this.reload();
        this
    }

    fn reload(&mut self) {
        self.loaded_at = Instant::now();
        let loaded = pipeline::load(&self.root).map(|result| {
            result.map_err(|error| {
                SharedString::from(format!("Could not read the pipeline: {error:#}"))
            })
        });
        let changed = match (&loaded, &self.pipeline) {
            (Some(Ok(new)), Some(Ok(old))) => new != old,
            _ => true,
        };
        if !changed {
            return;
        }
        // The configuration changed; the live jobs may not match it anymore.
        self.live_run = None;
        self.live_error = None;
        self.live_fetched_at = Instant::now() - LIVE_RELOAD_EVERY;
        self.checks = match &loaded {
            Some(Ok(pipeline)) => pipeline::audit(pipeline),
            _ => Vec::new(),
        };
        self.ghosts = match &loaded {
            Some(Ok(pipeline)) => self
                .checks
                .iter()
                .filter_map(|check| {
                    Some(Ghost {
                        column: ghost_column(pipeline, check.missing_role?),
                        label: check.label,
                    })
                })
                .collect(),
            _ => Vec::new(),
        };
        self.pipeline = loaded;
    }

    fn fetch_live(&mut self, cx: &mut Context<Self>) {
        self.live_fetched_at = Instant::now();
        let Some(Ok(pipeline)) = &self.pipeline else {
            return;
        };
        let provider = pipeline.provider;
        let root = self.root.clone();
        cx.spawn(async move |this, cx| {
            let run = live::fetch(&cx.background_executor(), &root, provider).await;
            this.update(cx, |this, cx| {
                match run {
                    Ok(run) => {
                        this.live_run = run;
                        this.live_error = None;
                    }
                    Err(error) => {
                        this.live_error = Some(SharedString::from(format!("{error:#}")));
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn live_status(&self, name: &str) -> Option<LiveStatus> {
        if self.mode != Mode::Live {
            return None;
        }
        self.live_run
            .as_ref()
            .and_then(|run| run.job(name))
            .map(|job| job.status)
    }

    fn live_url(&self, name: &str) -> Option<String> {
        if self.mode != Mode::Live {
            return None;
        }
        self.live_run
            .as_ref()
            .and_then(|run| run.job(name))
            .map(|job| job.url.clone())
            .filter(|url| !url.is_empty())
    }

    fn card_state(&self, pipeline: &Pipeline, index: usize) -> CardState {
        if let Some(status) = self.live_status(&pipeline.jobs[index].name) {
            return match status {
                LiveStatus::Success => CardState::Done,
                LiveStatus::Running => CardState::Running,
                LiveStatus::Failed => CardState::Failed,
                LiveStatus::Pending
                | LiveStatus::Canceled
                | LiveStatus::Skipped
                | LiveStatus::Manual => CardState::Waiting,
            };
        }
        CardState::Waiting
    }

    /// A column is as good or as bad as its worst job; unknown jobs keep it waiting.
    fn column_state(&self, pipeline: &Pipeline, column: usize) -> CardState {
        let mut all_done = true;
        for &index in &pipeline.layout[column] {
            let state = self.card_state(pipeline, index);
            match state {
                CardState::Failed => return CardState::Failed,
                CardState::Running => return CardState::Running,
                CardState::Waiting => all_done = false,
                CardState::Done => {}
            }
        }
        all_done
            .then_some(CardState::Done)
            .unwrap_or(CardState::Waiting)
    }

    fn elapsed(&self) -> f32 {
        self.paused_at
            .unwrap_or_else(|| self.started.elapsed().as_secs_f32())
    }

    fn toggle_play(&mut self, cx: &mut Context<Self>) {
        match self.paused_at.take() {
            Some(at) => self.started = Instant::now() - Duration::from_secs_f32(at),
            None => self.paused_at = Some(self.started.elapsed().as_secs_f32()),
        }
        cx.notify();
    }

    fn zoom_with_wheel(&mut self, event: &ScrollEvent, cx: &mut Context<Self>) {
        if !event.modifiers.secondary(cx) {
            return;
        }
        // Past the bounds too: the wheel must not start scrolling while Ctrl is held.
        cx.stop_propagation();
        let zoom = pan::zoom_after(self.zoom, &event.delta);
        self.set_zoom(zoom, event.position - self.scroll.bounds().origin, cx);
    }

    fn reset_zoom(&mut self, _: &ResetZoom, _: &mut Window, cx: &mut Context<Self>) {
        let view = self.scroll.bounds().size;
        self.set_zoom(1., point(view.width / 2., view.height / 2.), cx);
    }

    fn set_zoom(&mut self, zoom: f32, around: Point<Pixels>, cx: &mut Context<Self>) {
        if zoom == self.zoom {
            return;
        }
        let ratio = zoom / self.zoom;
        self.scroll
            .set_offset(pan::offset_after_zoom(self.scroll.offset(), around, ratio));
        self.zoom = zoom;
        cx.notify();
    }

    fn cancel(&mut self, _: &menu::Cancel, _: &mut Window, cx: &mut Context<Self>) {
        cx.emit(DismissEvent);
    }

    fn open_job(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        // The click that ends a drag across the diagram opens nothing.
        if self.pan.take_drag() {
            return;
        }
        let Some(Ok(pipeline)) = &self.pipeline else {
            return;
        };
        let job = &pipeline.jobs[index];
        let live_job = (self.mode == Mode::Live)
            .then(|| self.live_run.as_ref())
            .flatten()
            .and_then(|run| Some((run.clone(), run.job(&job.name)?.clone())));
        if let Some((run, live_job)) = live_job {
            let provider = pipeline.provider;
            cx.emit(DismissEvent);
            log_view::open(
                self.workspace.clone(),
                self.root.clone(),
                provider,
                run,
                live_job,
                window,
                cx,
            );
            return;
        }
        let (file, line) = (job.file.clone(), job.line);
        self.open_file_line(file, line, window, cx);
    }

    fn open_file_line(
        &mut self,
        file: PathBuf,
        line: Option<u32>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        cx.emit(DismissEvent);
        let Ok(open) = self.workspace.update(cx, |workspace, cx| {
            workspace.open_abs_path(file, OpenOptions::default(), window, cx)
        }) else {
            return;
        };
        cx.spawn_in(window, async move |_, cx| {
            let item = open.await?;
            if let (Some(line), Some(editor)) = (line, item.downcast::<Editor>()) {
                editor.update_in(cx, |editor, window, cx| {
                    let point = text::Point::new(line.saturating_sub(1), 0);
                    editor.go_to_singleton_buffer_point(point, window, cx);
                })?;
            }
            anyhow::Ok(())
        })
        .detach_and_log_err(cx);
    }

    fn send_to_agent(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let prompt = match &self.pipeline {
            Some(Ok(pipeline)) => pipeline::fix_prompt(pipeline, &self.checks),
            None => pipeline::create_prompt(&skills::project_entries(&self.root)),
            Some(Err(_)) => return,
        };
        cx.emit(DismissEvent);
        self.workspace
            .update(cx, |workspace, cx| {
                agent::open_thread(workspace, &prompt, window, cx)
            })
            .log_err();
    }

    /// Top-left corner of every card at the current zoom, ghosts after the jobs of their column.
    fn positions(
        &self,
        pipeline: &Pipeline,
    ) -> (Vec<Point<Pixels>>, Vec<Point<Pixels>>, Pixels, Pixels) {
        let column_sizes: Vec<usize> = (0..pipeline.layout.len())
            .map(|column| {
                pipeline.layout[column].len()
                    + self
                        .ghosts
                        .iter()
                        .filter(|ghost| ghost.column == column)
                        .count()
            })
            .collect();
        let at = |x: f32, y: f32| point(px(x * self.zoom), px(y * self.zoom));
        let tallest = column_sizes.iter().copied().max().unwrap_or(1) as f32;
        let content_height = tallest * CARD_HEIGHT + (tallest - 1.).max(0.) * ROW_GAP;
        let mut jobs = vec![point(px(0.), px(0.)); pipeline.jobs.len()];
        let mut ghosts = Vec::new();
        for (column, indices) in pipeline.layout.iter().enumerate() {
            let count = column_sizes[column] as f32;
            let height = count * CARD_HEIGHT + (count - 1.).max(0.) * ROW_GAP;
            let x = PADDING + column as f32 * (CARD_WIDTH + COLUMN_GAP);
            let top = PADDING + TITLE_HEIGHT + (content_height - height) / 2.;
            let y = |row: usize| top + row as f32 * (CARD_HEIGHT + ROW_GAP);
            for (row, &index) in indices.iter().enumerate() {
                jobs[index] = at(x, y(row));
            }
            for (offset, _) in self
                .ghosts
                .iter()
                .filter(|ghost| ghost.column == column)
                .enumerate()
            {
                ghosts.push(at(x, y(indices.len() + offset)));
            }
        }
        let width =
            PADDING * 2. + pipeline.layout.len() as f32 * (CARD_WIDTH + COLUMN_GAP) - COLUMN_GAP;
        let height = PADDING * 2. + TITLE_HEIGHT + content_height;
        (jobs, ghosts, px(width * self.zoom), px(height * self.zoom))
    }

    fn render_diagram(
        &self,
        pipeline: &Pipeline,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let (positions, ghost_positions, width, height) = self.positions(pipeline);
        let zoom = self.zoom;
        let clock = self.clock(pipeline);
        if self.paused_at.is_none() {
            window.request_animation_frame();
        }

        let edges = self.edges(pipeline, &positions, &clock, cx);
        let titles = pipeline.columns.iter().enumerate().map(|(column, title)| {
            div()
                .absolute()
                .left(px(
                    (PADDING + column as f32 * (CARD_WIDTH + COLUMN_GAP)) * zoom
                ))
                .top(px(PADDING * zoom))
                .w(px(CARD_WIDTH * zoom))
                .child(
                    Label::new(title.to_uppercase())
                        .size(LabelSize::XSmall)
                        .color(match self.column_state_at(pipeline, &clock, column) {
                            CardState::Waiting => Color::Muted,
                            CardState::Running => Color::Accent,
                            CardState::Done => Color::Success,
                            CardState::Failed => Color::Error,
                        }),
                )
        });

        let cards = pipeline.jobs.iter().enumerate().map(|(index, job)| {
            let card_state = if clock.live {
                self.card_state(pipeline, index)
            } else {
                clock.simulated(clock.column_of[index])
            };
            self.render_job(index, job, card_state, positions[index], cx)
        });
        let ghosts = self
            .ghosts
            .iter()
            .zip(ghost_positions)
            .map(|(ghost, position)| self.render_ghost(ghost, position, cx));

        div()
            .id("pipeline-diagram")
            .flex_1()
            .min_w_0()
            .h_full()
            .min_h_0()
            .overflow_scroll()
            .cursor(if self.pan.dragging() {
                gpui::CursorStyle::ClosedHand
            } else {
                gpui::CursorStyle::OpenHand
            })
            .on_mouse_down(
                gpui::MouseButton::Left,
                cx.listener(|this, event: &gpui::MouseDownEvent, _, _| {
                    this.pan.press(event.position, &this.scroll)
                }),
            )
            .on_mouse_move(cx.listener(|this, event: &gpui::MouseMoveEvent, _, cx| {
                let pressed = event.pressed_button == Some(gpui::MouseButton::Left);
                if this.pan.drag(event.position, pressed, &this.scroll) {
                    cx.notify();
                }
            }))
            .on_mouse_up(
                gpui::MouseButton::Left,
                cx.listener(|this, _: &gpui::MouseUpEvent, _, cx| {
                    this.pan.release();
                    cx.notify();
                }),
            )
            .on_mouse_up_out(
                gpui::MouseButton::Left,
                cx.listener(|this, _: &gpui::MouseUpEvent, _, cx| {
                    this.pan.release();
                    cx.notify();
                }),
            )
            .track_scroll(&self.scroll)
            .child(
                div()
                    .relative()
                    .w(width)
                    .h(height)
                    .min_w_full()
                    .min_h_full()
                    .on_scroll(cx.listener(|this, event: &ScrollEvent, _, cx| {
                        this.zoom_with_wheel(event, cx)
                    }))
                    .child(self.render_edges(edges, cx))
                    .child(
                        // Text, icons and paddings are in rems: scaling them follows the cards.
                        WithRemSize::new(window.rem_size() * zoom)
                            .absolute()
                            .top_0()
                            .left_0()
                            .size_full()
                            .children(titles)
                            .children(cards)
                            .children(ghosts),
                    ),
            )
            .into_any_element()
    }

    fn clock(&self, pipeline: &Pipeline) -> Clock {
        let mut column_of = vec![0; pipeline.jobs.len()];
        for (column, indices) in pipeline.layout.iter().enumerate() {
            for &index in indices {
                column_of[index] = column;
            }
        }
        let cycle = pipeline.layout.len() as f32 * STEP + PAUSE;
        Clock {
            live: self.mode == Mode::Live && self.live_run.is_some(),
            time: self.elapsed() % cycle,
            column_of,
        }
    }

    fn column_state_at(&self, pipeline: &Pipeline, clock: &Clock, column: usize) -> CardState {
        if clock.live {
            self.column_state(pipeline, column)
        } else {
            clock.simulated(column)
        }
    }

    fn edges(
        &self,
        pipeline: &Pipeline,
        positions: &[Point<Pixels>],
        clock: &Clock,
        cx: &App,
    ) -> Vec<Edge> {
        let zoom = self.zoom;
        let status = cx.theme().status();
        let edge_color = cx.theme().colors().border;
        pipeline
            .edges
            .iter()
            .enumerate()
            .map(|(edge_index, &(from, to))| {
                let start =
                    positions[from] + point(px(CARD_WIDTH * zoom), px(CARD_HEIGHT * zoom / 2.));
                let end = positions[to] + point(px(0.), px(CARD_HEIGHT * zoom / 2.));
                let highlighted = self
                    .hovered
                    .is_some_and(|hovered| hovered == from || hovered == to);
                let failed = clock.live
                    && [from, to].iter().any(|&index| {
                        self.live_status(&pipeline.jobs[index].name) == Some(LiveStatus::Failed)
                    });
                let color = if failed { status.error } else { edge_color };
                // In the simulation, particles travel from the end of the source's run
                // to the start of the target's. Live, they stream toward running jobs.
                let progress = if clock.live {
                    (self.live_status(&pipeline.jobs[to].name) == Some(LiveStatus::Running)).then(
                        || {
                            let period = 2.2;
                            let offset = (edge_index % 3) as f32 * (period / 3.);
                            // Particles speed up out of a job and slow down into the next.
                            crate::motion::ease_in_out_sine(
                                ((self.elapsed() + offset) % period) / period,
                            )
                        },
                    )
                } else {
                    let leave = (clock.column_of[from] as f32 + 0.7) * STEP;
                    let arrive = (clock.column_of[to] as f32 + 0.05) * STEP;
                    (clock.time >= leave && clock.time <= arrive && arrive > leave).then(|| {
                        crate::motion::ease_in_out_sine((clock.time - leave) / (arrive - leave))
                    })
                };
                Edge {
                    start,
                    end,
                    highlighted,
                    progress,
                    color,
                }
            })
            .collect()
    }

    fn render_edges(&self, edges: Vec<Edge>, cx: &App) -> AnyElement {
        let zoom = self.zoom;
        let highlight = cx.theme().status().info;
        canvas(
            move |_, _, _| (),
            move |bounds: Bounds<Pixels>, _, window, _| {
                let origin = bounds.origin;
                for edge in &edges {
                    let (start, end) = (edge.start + origin, edge.end + origin);
                    let bend = px(COLUMN_GAP * zoom * 0.55);
                    let (control_a, control_b) =
                        (start + point(bend, px(0.)), end - point(bend, px(0.)));
                    let mut builder =
                        PathBuilder::stroke(px(if edge.highlighted { 2.5 } else { 1.5 } * zoom));
                    builder.move_to(start);
                    builder.cubic_bezier_to(end, control_a, control_b);
                    if let Ok(path) = builder.build() {
                        window.paint_path(
                            path,
                            if edge.highlighted {
                                highlight
                            } else {
                                edge.color
                            },
                        );
                    }
                    if let Some(progress) = edge.progress {
                        for (trail, alpha) in [(0., 1.), (0.06, 0.6), (0.12, 0.3)] {
                            let t = (progress - trail).clamp(0., 1.);
                            let at = bezier(start, control_a, control_b, end, t);
                            let radius = px((4.5 - trail * 15.) * zoom);
                            let dot = Bounds::new(
                                at - point(radius, radius),
                                size(radius * 2., radius * 2.),
                            );
                            let color: Hsla = highlight.opacity(alpha);
                            window.paint_quad(quad(
                                dot,
                                radius,
                                color,
                                px(0.),
                                color,
                                Default::default(),
                            ));
                        }
                    }
                }
            },
        )
        .absolute()
        .top_0()
        .left_0()
        .size_full()
        .into_any_element()
    }

    fn render_job(
        &self,
        index: usize,
        job: &Job,
        card_state: CardState,
        position: Point<Pixels>,
        cx: &Context<Self>,
    ) -> AnyElement {
        let colors = cx.theme().colors();
        let status = cx.theme().status();
        let production = job
            .environment
            .as_deref()
            .is_some_and(crate::production::is_production);
        let pulse = (self.elapsed() * 4.).sin() * 0.5 + 0.5;
        let border = match card_state {
            CardState::Waiting => colors.border,
            CardState::Running => status.info.opacity(0.5 + pulse * 0.5),
            CardState::Done => status.success.opacity(0.6),
            CardState::Failed => status.error,
        };
        let hovered = self.hovered == Some(index);
        div()
            .id(("pipeline-job", index))
            .absolute()
            .left(position.x)
            .top(position.y)
            .w(px(CARD_WIDTH * self.zoom))
            .h(px(CARD_HEIGHT * self.zoom))
            .p_3()
            .overflow_hidden()
            .rounded_lg()
            .border_1()
            .border_color(border)
            .bg(if hovered {
                colors.element_hover
            } else {
                colors.elevated_surface_background
            })
            .when(card_state == CardState::Waiting, |card| card.opacity(0.65))
            .cursor_pointer()
            .on_hover(cx.listener(move |this, hovered: &bool, _, cx| {
                this.hovered = if *hovered {
                    Some(index)
                } else {
                    this.hovered.filter(|&h| h != index)
                };
                cx.notify();
            }))
            .on_click(cx.listener(move |this, _, window, cx| this.open_job(index, window, cx)))
            .tooltip(Tooltip::text(if self.live_url(&job.name).is_some() {
                "Open this job's log in Atelier"
            } else {
                "Open this job in the file"
            }))
            .child(
                v_flex()
                    .gap_0p5()
                    .child(
                        h_flex()
                            .gap_1()
                            .child(Icon::new(role_icon(job.role)).size(IconSize::Small).color(
                                match card_state {
                                    CardState::Done => Color::Success,
                                    CardState::Running => Color::Accent,
                                    CardState::Waiting => Color::Muted,
                                    CardState::Failed => Color::Error,
                                },
                            ))
                            .when_some(job.tool().and_then(|tool| tool.logo(None)), |row, logo| {
                                row.child(
                                    Icon::from_path(logo)
                                        .size(IconSize::Small)
                                        .color(Color::Muted),
                                )
                            })
                            .child(
                                Label::new(job.name.clone())
                                    .size(LabelSize::Small)
                                    .truncate(),
                            )
                            .when(job.manual, |row| {
                                row.child(
                                    Icon::new(IconName::Lock)
                                        .size(IconSize::XSmall)
                                        .color(Color::Warning),
                                )
                            }),
                    )
                    .when_some(self.live_status(&job.name), |card, status| {
                        card.child(Label::new(status.label()).size(LabelSize::XSmall).color(
                            match status {
                                LiveStatus::Running => Color::Accent,
                                LiveStatus::Failed => Color::Error,
                                _ => Color::Muted,
                            },
                        ))
                    })
                    .children(job.image.clone().map(|image| {
                        Label::new(image)
                            .size(LabelSize::XSmall)
                            .color(Color::Muted)
                            .truncate()
                    }))
                    .children(job.environment.clone().map(|environment| {
                        Label::new(format!("→ {environment}"))
                            .size(LabelSize::XSmall)
                            .color(if production {
                                Color::Error
                            } else {
                                Color::Muted
                            })
                            .truncate()
                    })),
            )
            .into_any_element()
    }

    fn render_ghost(&self, ghost: &Ghost, position: Point<Pixels>, cx: &App) -> AnyElement {
        div()
            .absolute()
            .left(position.x)
            .top(position.y)
            .w(px(CARD_WIDTH * self.zoom))
            .h(px(CARD_HEIGHT * self.zoom))
            .p_3()
            .overflow_hidden()
            .rounded_lg()
            .border_1()
            .border_dashed()
            .border_color(cx.theme().status().warning.opacity(0.7))
            .child(
                v_flex()
                    .gap_0p5()
                    .child(
                        Label::new("Missing")
                            .size(LabelSize::XSmall)
                            .color(Color::Warning),
                    )
                    .child(
                        Label::new(ghost.label)
                            .size(LabelSize::Small)
                            .color(Color::Muted),
                    ),
            )
            .into_any_element()
    }

    fn rerun_failed(&mut self, cx: &mut Context<Self>) {
        let (Some(Ok(pipeline)), Some(run)) = (&self.pipeline, &self.live_run) else {
            return;
        };
        let (program, args) = ci::rerun_command(pipeline.provider, run, None);
        let executor = cx.background_executor().clone();
        let root = self.root.clone();
        self.action_status = Some(("Rerunning the failed jobs…".into(), Color::Muted));
        cx.notify();
        self.action_task = cx.spawn(async move |this, cx| {
            let result = probes::run(&executor, &root, program, &args).await;
            this.update(cx, |this, cx| {
                match result {
                    Ok(_) => {
                        this.action_status = Some(("Rerun started".into(), Color::Success));
                        // Show the new run at once instead of at the next poll.
                        this.fetch_live(cx);
                    }
                    Err(error) => {
                        this.action_status =
                            Some((format!("{program}: {error:#}").into(), Color::Error));
                    }
                }
                cx.notify();
            })
            .log_err();
        });
    }

    fn run_lint(&mut self, cx: &mut Context<Self>) {
        let Some(Ok(pipeline)) = &self.pipeline else {
            return;
        };
        let provider = pipeline.provider;
        let executor = cx.background_executor().clone();
        let root = self.root.clone();
        self.linting = true;
        cx.notify();
        self.action_task = cx.spawn(async move |this, cx| {
            let result = ci::lint(&executor, &root, provider).await;
            this.update(cx, |this, cx| {
                this.linting = false;
                this.lint = Some(match result {
                    Some(result) => {
                        result.map_err(|error| SharedString::from(format!("{error:#}")))
                    }
                    None => Err(match provider {
                        pipeline::Provider::GitLab => {
                            "Install glab to lint the configuration".into()
                        }
                        pipeline::Provider::GitHub => {
                            "Install actionlint to lint the workflows".into()
                        }
                    }),
                });
                cx.notify();
            })
            .log_err();
        });
    }

    fn render_lint(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let lint = self.lint.as_ref()?;
        let rows: Vec<AnyElement> = match lint {
            Err(error) => vec![
                Label::new(error.clone())
                    .size(LabelSize::XSmall)
                    .color(Color::Error)
                    .into_any_element(),
            ],
            Ok(findings) if findings.is_empty() => vec![
                Label::new("No lint error")
                    .size(LabelSize::XSmall)
                    .color(Color::Success)
                    .into_any_element(),
            ],
            Ok(findings) => findings
                .iter()
                .enumerate()
                .map(|(index, finding)| {
                    let file = self.root.join(&finding.file);
                    let line = finding.line;
                    let location = match finding.line {
                        Some(line) => format!("{}:{line}", finding.file),
                        None => finding.file.clone(),
                    };
                    v_flex()
                        .id(("pipeline-lint", index))
                        .cursor_pointer()
                        .on_click(cx.listener(move |this, _, window, cx| {
                            cx.emit(DismissEvent);
                            this.open_file_line(file.clone(), line, window, cx);
                        }))
                        .child(
                            Label::new(location)
                                .size(LabelSize::XSmall)
                                .color(Color::Muted),
                        )
                        .child(
                            Label::new(finding.message.clone())
                                .size(LabelSize::XSmall)
                                .color(Color::Error),
                        )
                        .into_any_element()
                })
                .collect(),
        };
        Some(
            v_flex()
                .pt_2()
                .gap_1()
                .child(Label::new("Lint").size(LabelSize::Small))
                .children(rows)
                .into_any_element(),
        )
    }

    fn render_checks(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let missing = self.checks.iter().filter(|check| !check.passed).count();
        v_flex()
            .id("pipeline-checks")
            .w(px(290.))
            .flex_none()
            .h_full()
            .min_h_0()
            .overflow_y_scroll()
            .p_3()
            .gap_1()
            .border_l_1()
            .border_color(cx.theme().colors().border)
            .child(Label::new("DevSecOps audit").size(LabelSize::Small))
            .child(
                Label::new(if missing == 0 {
                    "Nothing missing".to_string()
                } else {
                    format!("{missing} of {} to fix", self.checks.len())
                })
                .size(LabelSize::XSmall)
                .color(if missing == 0 {
                    Color::Success
                } else {
                    Color::Warning
                }),
            )
            .children(self.checks.iter().map(|check| {
                h_flex()
                    .gap_1()
                    .child(
                        Icon::new(if check.passed {
                            IconName::Check
                        } else {
                            IconName::XCircle
                        })
                        .size(IconSize::XSmall)
                        .color(if check.passed {
                            Color::Success
                        } else {
                            Color::Error
                        }),
                    )
                    .child(
                        Label::new(check.label)
                            .size(LabelSize::XSmall)
                            .color(if check.passed {
                                Color::Muted
                            } else {
                                Color::Default
                            }),
                    )
            }))
            .children(self.render_lint(cx))
    }
}

pub(crate) fn bezier(
    a: Point<Pixels>,
    b: Point<Pixels>,
    c: Point<Pixels>,
    d: Point<Pixels>,
    t: f32,
) -> Point<Pixels> {
    let u = 1. - t;
    let mix = |a: Pixels, b: Pixels, c: Pixels, d: Pixels| {
        a * (u * u * u) + b * (3. * u * u * t) + c * (3. * u * t * t) + d * (t * t * t)
    };
    point(mix(a.x, b.x, c.x, d.x), mix(a.y, b.y, c.y, d.y))
}

impl PipelineModal {
    /// The run on screen, when the diagram shows real runs.
    fn shown_run(&self) -> Option<&LiveRun> {
        self.live_run.as_ref().filter(|_| self.mode == Mode::Live)
    }

    fn subtitle(&self) -> String {
        match &self.pipeline {
            Some(Ok(pipeline)) => match self.shown_run() {
                Some(run) => format!(
                    "{} · run {} · commit {}",
                    pipeline.provider.label(),
                    run.id,
                    run.sha
                ),
                None => format!(
                    "{} · {} jobs · {} steps",
                    pipeline.provider.label(),
                    pipeline.jobs.len(),
                    pipeline.columns.len()
                ),
            },
            Some(Err(_)) => "The configuration has an error".into(),
            None => "No .gitlab-ci.yml or .github/workflows in this project".into(),
        }
    }

    fn render_body(&self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        match &self.pipeline {
            Some(Ok(pipeline)) if !pipeline.jobs.is_empty() => {
                h_flex()
                    .flex_1()
                    .min_h_0()
                    .items_start()
                    .child(self.render_diagram(pipeline, window, cx))
                    .child(self.render_checks(cx))
                    .into_any_element()
            }
            Some(Ok(_)) => v_flex()
                .flex_1()
                .items_center()
                .justify_center()
                .child(Label::new("The configuration has no job").color(Color::Muted))
                .into_any_element(),
            Some(Err(error)) => v_flex()
                .flex_1()
                .p_4()
                .child(Label::new(error.clone()).color(Color::Error))
                .into_any_element(),
            None => v_flex()
                .flex_1()
                .items_center()
                .justify_center()
                .gap_2()
                .child(Label::new("This project has no CI/CD pipeline yet."))
                .child(
                    Label::new(
                        "The agent can write one with lint, tests, security scans and a manual production deploy.",
                    )
                    .color(Color::Muted),
                )
                .into_any_element(),
        }
    }

    fn render_header(&self, cx: &mut Context<Self>) -> AnyElement {
        h_flex()
            .flex_none()
            .px_3()
            .py_2()
            .gap_2()
            .justify_between()
            .border_b_1()
            .border_color(cx.theme().colors().border)
            .child(
                h_flex()
                    .gap_2()
                    .min_w_0()
                    .child(Headline::new("CI/CD pipeline").size(HeadlineSize::Small))
                    .child(
                        Label::new(self.subtitle())
                            .size(LabelSize::Small)
                            .color(Color::Muted),
                    )
                    .when_some(self.action_status.clone(), |row, (status, color)| {
                        row.child(
                            div().max_w(px(280.)).child(
                                Label::new(status)
                                    .size(LabelSize::XSmall)
                                    .color(color)
                                    .truncate(),
                            ),
                        )
                    })
                    .when_some(
                        self.live_error.clone().filter(|_| self.mode == Mode::Live),
                        |row, error| {
                            row.child(
                                div().max_w(px(280.)).child(
                                    Label::new(error)
                                        .size(LabelSize::XSmall)
                                        .color(Color::Warning)
                                        .truncate(),
                                ),
                            )
                        },
                    ),
            )
            .child(self.render_toolbar(cx))
            .into_any_element()
    }

    fn render_toolbar(&self, cx: &mut Context<Self>) -> AnyElement {
        let agent_label = match &self.pipeline {
            None => "Create a pipeline with the agent",
            _ => "Improve with the agent",
        };
        h_flex()
            .gap_1()
            .when(matches!(&self.pipeline, Some(Ok(_))), |row| {
                row.children(self.mode_buttons(cx))
                    .children(self.run_buttons(cx))
                    .children(self.playback_buttons(cx))
            })
            .when(!matches!(&self.pipeline, Some(Err(_))), |row| {
                row.child(
                    Button::new("pipeline-agent", agent_label)
                        .style(ButtonStyle::Filled)
                        .label_size(LabelSize::Small)
                        .start_icon(Icon::new(IconName::Sparkle).size(IconSize::Small))
                        .on_click(
                            cx.listener(|this, _, window, cx| this.send_to_agent(window, cx)),
                        ),
                )
            })
            .child(
                IconButton::new("pipeline-close", IconName::Close)
                    .icon_size(IconSize::Small)
                    .tooltip(Tooltip::text("Close"))
                    .on_click(cx.listener(|_, _, _, cx| cx.emit(DismissEvent))),
            )
            .into_any_element()
    }

    fn mode_buttons(&self, cx: &mut Context<Self>) -> [AnyElement; 2] {
        [
            ("pipeline-mode-simulation", "Simulation", Mode::Simulation),
            ("pipeline-mode-live", "Live", Mode::Live),
        ]
        .map(|(id, label, mode)| {
            Button::new(id, label)
                .style(if self.mode == mode {
                    ButtonStyle::Filled
                } else {
                    ButtonStyle::Subtle
                })
                .label_size(LabelSize::XSmall)
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.mode = mode;
                    if mode == Mode::Live {
                        this.fetch_live(cx);
                    }
                    cx.notify();
                }))
                .into_any_element()
        })
    }

    fn run_buttons(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let mut buttons = Vec::new();
        let run = self.shown_run();
        if run.is_some_and(|run| run.status == LiveStatus::Failed) {
            buttons.push(
                Button::new("pipeline-rerun-failed", "Rerun failed")
                    .label_size(LabelSize::XSmall)
                    .start_icon(Icon::new(IconName::RotateCw).size(IconSize::XSmall))
                    .on_click(cx.listener(|this, _, _, cx| this.rerun_failed(cx)))
                    .into_any_element(),
            );
        }
        buttons.push(
            Button::new(
                "pipeline-lint",
                if self.linting { "Linting…" } else { "Lint" },
            )
            .label_size(LabelSize::XSmall)
            .disabled(self.linting)
            .tooltip(Tooltip::text("Check the configuration without pushing"))
            .on_click(cx.listener(|this, _, _, cx| this.run_lint(cx)))
            .into_any_element(),
        );
        if let Some(run) = run.filter(|run| !run.url.is_empty()) {
            let url = run.url.clone();
            buttons.push(
                IconButton::new("pipeline-open-run", IconName::ArrowUpRight)
                    .icon_size(IconSize::Small)
                    .tooltip(Tooltip::text("Open the run in the browser"))
                    .on_click(move |_, _, cx| cx.open_url(&url))
                    .into_any_element(),
            );
        }
        buttons
    }

    fn playback_buttons(&self, cx: &mut Context<Self>) -> [AnyElement; 2] {
        let (icon, tooltip) = if self.paused_at.is_none() {
            (IconName::DebugPause, "Pause")
        } else {
            (IconName::PlayFilled, "Play")
        };
        [
            IconButton::new("pipeline-play", icon)
                .icon_size(IconSize::Small)
                .tooltip(Tooltip::text(tooltip))
                .on_click(cx.listener(|this, _, _, cx| this.toggle_play(cx)))
                .into_any_element(),
            IconButton::new("pipeline-restart", IconName::RotateCw)
                .icon_size(IconSize::Small)
                .tooltip(Tooltip::text("Replay from the start"))
                .on_click(cx.listener(|this, _, _, cx| {
                    this.started = Instant::now();
                    this.paused_at = None;
                    cx.notify();
                }))
                .into_any_element(),
        ]
    }
}

impl Render for PipelineModal {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.loaded_at.elapsed() >= RELOAD_EVERY {
            self.reload();
        }
        if self.live_fetched_at.elapsed() >= LIVE_RELOAD_EVERY
            && matches!(self.pipeline, Some(Ok(_)))
        {
            self.fetch_live(cx);
        }
        let viewport = window.viewport_size();
        let body = self.render_body(window, cx);
        v_flex()
            .key_context("AtelierPipeline")
            .track_focus(&self.focus_handle)
            .on_action(cx.listener(Self::cancel))
            .on_action(cx.listener(Self::reset_zoom))
            .elevation_3(cx)
            .w(viewport.width * 0.9)
            .h(viewport.height * 0.82)
            .overflow_hidden()
            .child(self.render_header(cx))
            .child(body)
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::*;
    use crate::live::LiveJob;
    use gpui::TestAppContext;
    use settings::SettingsStore;

    const CONFIGURATION: &str = "\
stages: [test, deploy]
unit:
  stage: test
  image: rust:1
  script: cargo test
ship:
  stage: deploy
  environment: production
  when: manual
  script: ./deploy.sh
";

    #[gpui::test]
    fn draws_the_simulation_then_the_last_run(cx: &mut TestAppContext) {
        cx.update(|cx| {
            let settings = SettingsStore::test(cx);
            cx.set_global(settings);
            theme_settings::init(theme::LoadThemes::JustBase, cx);
        });
        let pipeline = pipeline::parse_gitlab(Path::new(".gitlab-ci.yml"), CONFIGURATION)
            .expect("the configuration is valid");
        let job = |name: &str, status| LiveJob {
            id: "1".into(),
            run_id: "7".into(),
            name: name.into(),
            status,
            url: String::new(),
        };
        let run = LiveRun {
            id: "7".into(),
            status: LiveStatus::Failed,
            url: "https://example.com/7".into(),
            sha: "abc1234".into(),
            jobs: vec![
                job("unit", LiveStatus::Failed),
                job("ship", LiveStatus::Running),
            ],
        };

        let (modal, cx) = cx.add_window_view(|_, cx| {
            let mut modal = PipelineModal::new(
                WeakEntity::new_invalid(),
                PathBuf::from("/pipeline-test/none"),
                cx,
            );
            assert_eq!(
                modal.subtitle(),
                "No .gitlab-ci.yml or .github/workflows in this project"
            );
            modal.checks = pipeline::audit(&pipeline);
            modal.ghosts = vec![Ghost {
                column: 0,
                label: "Secret scanning",
            }];
            modal.pipeline = Some(Ok(pipeline));
            // Drawing must not start glab here.
            modal.live_fetched_at = Instant::now();
            modal
        });
        cx.run_until_parked();
        modal.update(cx, |modal, cx| {
            assert!(modal.subtitle().contains("2 jobs · 2 steps"));
            assert!(modal.shown_run().is_none());
            modal.live_run = Some(run);
            modal.mode = Mode::Live;
            modal.hovered = Some(0);
            cx.notify();
        });
        cx.run_until_parked();
        modal.read_with(cx, |modal, _| {
            assert!(modal.subtitle().contains("run 7 · commit abc1234"));
            let Some(Ok(pipeline)) = &modal.pipeline else {
                panic!("the pipeline is gone");
            };
            let clock = modal.clock(pipeline);
            assert!(clock.live);
            assert!(modal.column_state_at(pipeline, &clock, 0) == CardState::Failed);
        });
    }

    #[test]
    fn simulates_one_column_after_the_other() {
        let at = |time: f32| {
            let clock = Clock {
                live: false,
                time,
                column_of: vec![0, 1],
            };
            [clock.simulated(0), clock.simulated(1)]
        };
        assert!(at(0.) == [CardState::Running, CardState::Waiting]);
        assert!(at(STEP) == [CardState::Done, CardState::Running]);
        assert!(at(STEP * 2.) == [CardState::Done, CardState::Done]);
    }
}
