//! The Map window: the project's whole DevOps chain drawn as cards and links, with what is
//! wrong, what is missing and what could go, and the actions of each card one click away.

use std::{path::PathBuf, sync::Arc, time::Instant};

use editor::Editor;
use gpui::{
    Bounds, ClickEvent, DismissEvent, Entity, EventEmitter, FocusHandle, Focusable, Hsla,
    PathBuilder, Pixels, Point, PromptLevel, ScrollHandle, Subscription, Task, WeakEntity, canvas,
    point, px, quad, size,
};
use task::{HideStrategy, RevealStrategy, RevealTarget, Shell, SpawnInTerminal, TaskId};
use ui::{Tooltip, prelude::*};
use util::ResultExt as _;
use workspace::{ModalView, OpenOptions, Workspace};

use crate::{
    DevOpsState, agent, ansible,
    map::{self, Input, Layer, Map, Node, Status, Target},
    motion,
    pan::Pan,
    pipeline,
    pipeline_view::bezier,
    probes::{self, Snapshot},
    terraform,
};

const CARD_WIDTH: f32 = 220.;
const CARD_HEIGHT: f32 = 74.;
const COLUMN_GAP: f32 = 110.;
const ROW_GAP: f32 = 16.;
const PADDING: f32 = 32.;
const TITLE_HEIGHT: f32 = 30.;
/// Seconds one card takes to spring into place.
const ENTER: f32 = 0.64;

#[derive(Clone, Copy, PartialEq)]
enum Filter {
    All,
    Problems,
    Suggestions,
}

impl Filter {
    fn shows(self, status: Status) -> bool {
        match self {
            Filter::All => true,
            Filter::Problems => matches!(status, Status::Warning | Status::Error),
            Filter::Suggestions => matches!(status, Status::Ghost | Status::Remove),
        }
    }
}

pub struct MapModal {
    workspace: WeakEntity<Workspace>,
    state: Entity<DevOpsState>,
    root: PathBuf,
    map: Option<Map>,
    engine: &'static str,
    inventory: Option<ansible::Inventory>,
    inventory_arg: Option<String>,
    opened: Instant,
    selected: Vec<usize>,
    hovered: Option<usize>,
    filter: Filter,
    status: Option<(SharedString, Color)>,
    scroll: ScrollHandle,
    pan: Pan,
    focus_handle: FocusHandle,
    build_task: Task<()>,
    action_task: Task<()>,
    _observe: Subscription,
}

impl EventEmitter<DismissEvent> for MapModal {}
impl ModalView for MapModal {
    fn fade_out_background(&self) -> bool {
        true
    }
}

impl Focusable for MapModal {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

/// Everything the map is built from, read off the snapshot and the project's files.
fn collect(root: &std::path::Path, snapshot: Option<&Snapshot>) -> Input {
    let read = |name: &str| std::fs::read_to_string(root.join(name)).ok();
    let mut input = Input {
        root_name: root
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_default(),
        dockerfile: read("Dockerfile"),
        dockerignore: root.join(".dockerignore").is_file(),
        ..Input::default()
    };
    if let Some(Ok(pipeline)) = pipeline::load(root) {
        let checks = pipeline::audit(&pipeline);
        input.pipeline = Some((pipeline, checks));
    }
    if root.join("Chart.yaml").is_file() {
        input.chart_image = read("values.yaml")
            .and_then(|values| serde_yaml::from_str::<serde_yaml::Value>(&values).ok())
            .and_then(|values| {
                values
                    .get("image")?
                    .get("repository")?
                    .as_str()
                    .map(String::from)
            });
    }
    let Some(snapshot) = snapshot else {
        return input;
    };
    if let Some(Ok(docker)) = &snapshot.docker {
        input.containers = docker
            .containers
            .iter()
            .map(|container| {
                (
                    container.name.clone(),
                    container.state.clone(),
                    container.status.clone(),
                    container.image.clone(),
                )
            })
            .collect();
        if let Ok(images) = &docker.images {
            input.dangling_images = images
                .iter()
                .filter(|image| image.reference.contains("<none>"))
                .count();
        }
    }
    if let Some(Ok(tf)) = &snapshot.terraform {
        let texts: Vec<String> = terraform::tf_files(root, 3)
            .into_iter()
            .filter_map(|file| std::fs::read_to_string(file).ok())
            .collect();
        let resources = tf.resources.clone().unwrap_or_default();
        input.terraform = Some((resources, terraform::config_facts(&texts)));
    }
    if let Some(Ok(ansible)) = &snapshot.ansible
        && let Ok(inventory) = &ansible.inventory
    {
        let playbooks = ansible
            .playbooks
            .iter()
            .map(|path| {
                let hosts = read(path)
                    .map(|text| ansible::playbook_hosts(&text))
                    .unwrap_or_default();
                (path.clone(), hosts)
            })
            .collect();
        input.ansible = Some((inventory.clone(), playbooks));
    }
    if let Some(Ok(kubernetes)) = &snapshot.kubernetes
        && let Ok(workloads) = &kubernetes.workloads
    {
        input.workloads = workloads.clone();
    }
    if let Some(Ok(helm)) = &snapshot.helm
        && let Ok(releases) = &helm.releases
    {
        input.releases = releases
            .iter()
            .map(|release| {
                (
                    release.name.clone(),
                    release.status.clone(),
                    release.chart.clone(),
                )
            })
            .collect();
    }
    input
}

fn node_icon(node: &Node) -> IconName {
    match (&node.target, node.layer) {
        (_, _) if node.status == Status::Ghost => IconName::Plus,
        (Target::Machine { .. }, _) => IconName::Server,
        (Target::Container { .. }, _) | (Target::DanglingImages, _) => IconName::Box,
        (Target::Workload { .. }, _) => IconName::Server,
        (Target::Release { .. }, _) => IconName::Blocks,
        (Target::Playbook { .. }, _) => IconName::ListTree,
        (Target::Resource { .. }, _) => IconName::FileCode,
        (_, Layer::Ci) => IconName::Rerun,
        (_, Layer::Build) => IconName::ToolHammer,
        _ => IconName::Settings,
    }
}

fn status_color(status: Status) -> Color {
    match status {
        Status::Ok => Color::Success,
        Status::Warning => Color::Warning,
        Status::Error => Color::Error,
        Status::Ghost => Color::Accent,
        Status::Remove => Color::Muted,
    }
}

fn status_label(status: Status) -> &'static str {
    match status {
        Status::Ok => "In place",
        Status::Warning => "To fix",
        Status::Error => "Broken",
        Status::Ghost => "Missing: worth adding",
        Status::Remove => "Could be removed",
    }
}

impl MapModal {
    pub fn new(
        workspace: WeakEntity<Workspace>,
        state: Entity<DevOpsState>,
        root: PathBuf,
        cx: &mut Context<Self>,
    ) -> Self {
        let observe = cx.observe(&state, |this, _, cx| this.rebuild(cx));
        let mut this = Self {
            workspace,
            state,
            root,
            map: None,
            engine: "docker",
            inventory: None,
            inventory_arg: None,
            opened: Instant::now(),
            selected: Vec::new(),
            hovered: None,
            filter: Filter::All,
            status: None,
            scroll: ScrollHandle::new(),
            pan: Pan::default(),
            focus_handle: cx.focus_handle(),
            build_task: Task::ready(()),
            action_task: Task::ready(()),
            _observe: observe,
        };
        this.rebuild(cx);
        this
    }

    fn rebuild(&mut self, cx: &mut Context<Self>) {
        let snapshot: Option<Arc<Snapshot>> = self.state.read(cx).snapshot.clone();
        if let Some(snapshot) = &snapshot {
            if let Some(Ok(docker)) = &snapshot.docker {
                self.engine = docker.engine;
            }
            if let Some(Ok(ansible)) = &snapshot.ansible {
                self.inventory = ansible.inventory.as_ref().ok().cloned();
                self.inventory_arg = ansible.inventory_arg.clone();
            }
        }
        let root = self.root.clone();
        self.build_task = cx.spawn(async move |this, cx| {
            let map = cx
                .background_spawn(async move { map::build(collect(&root, snapshot.as_deref())) })
                .await;
            this.update(cx, |this, cx| {
                // A refresh can shorten the map: drop selections that no longer exist.
                this.selected.retain(|&index| index < map.nodes.len());
                this.map = Some(map);
                cx.notify();
            })
            .log_err();
        });
    }

    fn cancel(&mut self, _: &menu::Cancel, _: &mut Window, cx: &mut Context<Self>) {
        cx.emit(DismissEvent);
    }

    fn select(&mut self, index: usize, event: &ClickEvent, cx: &mut Context<Self>) {
        if self.pan.take_drag() {
            return;
        }
        let modifiers = event.modifiers();
        if modifiers.shift || modifiers.control || modifiers.platform {
            if let Some(position) = self.selected.iter().position(|&i| i == index) {
                self.selected.remove(position);
            } else {
                self.selected.push(index);
            }
        } else if self.selected == [index] {
            self.selected.clear();
        } else {
            self.selected = vec![index];
        }
        cx.notify();
    }

    fn terminal(&mut self, command: String, window: &mut Window, cx: &mut Context<Self>) {
        let spawn = SpawnInTerminal {
            id: TaskId(format!("atelier-map: {command}")),
            full_label: command.clone(),
            label: command.clone(),
            command: Some(command.clone()),
            command_label: command,
            cwd: Some(self.root.clone()),
            use_new_terminal: true,
            allow_concurrent_runs: true,
            reveal: RevealStrategy::Always,
            reveal_target: RevealTarget::Dock,
            hide: HideStrategy::Never,
            shell: Shell::System,
            show_summary: true,
            show_command: true,
            show_rerun: true,
            ..Default::default()
        };
        cx.emit(DismissEvent);
        if let Ok(task) = self.workspace.update(cx, |workspace, cx| {
            workspace.spawn_in_terminal(spawn, window, cx)
        }) {
            task.detach();
        }
    }

    /// Runs `command` in a terminal, after a warning when it touches production hosts.
    fn guarded_terminal(
        &mut self,
        production: Option<String>,
        command: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(name) = production else {
            self.terminal(command, window, cx);
            return;
        };
        let answer = window.prompt(
            PromptLevel::Critical,
            &format!("This targets the production host {name}"),
            Some(&command),
            &["Run on production", "Cancel"],
            cx,
        );
        cx.spawn_in(window, async move |this, cx| {
            if answer.await == Ok(0) {
                this.update_in(cx, |this, window, cx| this.terminal(command, window, cx))
                    .log_err();
            }
        })
        .detach();
    }

    fn open_file(
        &mut self,
        path: PathBuf,
        line: Option<u32>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        cx.emit(DismissEvent);
        let path = self.root.join(path);
        let Ok(open) = self.workspace.update(cx, |workspace, cx| {
            workspace.open_abs_path(path, OpenOptions::default(), window, cx)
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

    fn ask_agent(&mut self, prompt: String, window: &mut Window, cx: &mut Context<Self>) {
        cx.emit(DismissEvent);
        self.workspace
            .update(cx, |workspace, cx| {
                agent::open_thread(workspace, &prompt, window, cx)
            })
            .log_err();
    }

    /// Runs a command in the background, then reloads every tool so the map redraws.
    fn run(
        &mut self,
        label: String,
        program: &'static str,
        args: Vec<String>,
        cx: &mut Context<Self>,
    ) {
        let executor = cx.background_executor().clone();
        let root = self.root.clone();
        self.status = Some((format!("{label}…").into(), Color::Muted));
        cx.notify();
        self.action_task = cx.spawn(async move |this, cx| {
            let result = cx
                .background_spawn(
                    async move { probes::run(&executor, &root, program, &args).await },
                )
                .await;
            this.update(cx, |this, cx| {
                this.status = Some(match result {
                    Ok(_) => (format!("{label}: done").into(), Color::Success),
                    Err(error) => (format!("{label}: {error:#}").into(), Color::Error),
                });
                this.selected.clear();
                this.state.update(cx, |state, cx| state.refresh(cx));
            })
            .log_err();
        });
    }

    fn confirm_run(
        &mut self,
        title: &'static str,
        label: String,
        program: &'static str,
        args: Vec<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let command = format!("{program} {}", args.join(" "));
        let answer = window.prompt(
            PromptLevel::Warning,
            title,
            Some(&command),
            &["Run", "Cancel"],
            cx,
        );
        cx.spawn_in(window, async move |this, cx| {
            if answer.await == Ok(0) {
                this.update(cx, |this, cx| this.run(label, program, args, cx))
                    .log_err();
            }
        })
        .detach();
    }

    fn prompt_for(node: &Node) -> String {
        if let Some(prompt) = &node.prompt {
            return prompt.clone();
        }
        let what = match node.status {
            Status::Remove => "could be removed",
            _ => "has problems",
        };
        format!(
            "In this project, \"{}\" ({}) {what}: {}. Look at the code and the configuration \
             behind it, fix what should be fixed (or remove it if it is dead), and explain \
             what you changed.",
            node.title,
            node.detail,
            node.reasons.join("; ")
        )
    }

    /// Top-left corner of every card, and the size of the drawing.
    fn layout(map: &Map) -> (Vec<Point<Pixels>>, Vec<Layer>, Pixels, Pixels) {
        let layers: Vec<Layer> = Layer::ALL
            .into_iter()
            .filter(|layer| map.nodes.iter().any(|node| node.layer == *layer))
            .collect();
        let counts: Vec<usize> = layers
            .iter()
            .map(|layer| map.nodes.iter().filter(|node| node.layer == *layer).count())
            .collect();
        let tallest = counts.iter().copied().max().unwrap_or(1) as f32;
        let content = tallest * CARD_HEIGHT + (tallest - 1.).max(0.) * ROW_GAP;
        let mut rows = vec![0usize; layers.len()];
        let positions = map
            .nodes
            .iter()
            .map(|node| {
                let column = layers
                    .iter()
                    .position(|layer| *layer == node.layer)
                    .unwrap_or(0);
                let count = counts[column] as f32;
                let height = count * CARD_HEIGHT + (count - 1.).max(0.) * ROW_GAP;
                let top = PADDING + TITLE_HEIGHT + (content - height) / 2.;
                let row = rows[column];
                rows[column] += 1;
                point(
                    px(PADDING + column as f32 * (CARD_WIDTH + COLUMN_GAP)),
                    px(top + row as f32 * (CARD_HEIGHT + ROW_GAP)),
                )
            })
            .collect();
        let width = PADDING * 2. + layers.len() as f32 * (CARD_WIDTH + COLUMN_GAP) - COLUMN_GAP;
        let height = PADDING * 2. + TITLE_HEIGHT + content;
        (positions, layers, px(width), px(height))
    }

    fn render_map(&self, map: &Map, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let (positions, layers, width, height) = Self::layout(map);
        let elapsed = self.opened.elapsed().as_secs_f32();
        window.request_animation_frame();
        let colors = cx.theme().colors();
        let status_colors = cx.theme().status();
        let focus = self.hovered.or(match self.selected.as_slice() {
            [one] => Some(*one),
            _ => None,
        });
        let connected = |index: usize| {
            focus.is_some_and(|focus| {
                focus == index
                    || map.edges.iter().any(|&(from, to)| {
                        (from == focus && to == index) || (to == focus && from == index)
                    })
            })
        };

        let column_of = |index: usize| {
            layers
                .iter()
                .position(|layer| *layer == map.nodes[index].layer)
                .unwrap_or(0)
        };
        let edges: Vec<(Point<Pixels>, Point<Pixels>, bool, f32, Hsla)> = map
            .edges
            .iter()
            .enumerate()
            .filter(|(_, (from, to))| column_of(*from) != column_of(*to))
            .map(|(edge_index, &(from, to))| {
                let start = positions[from] + point(px(CARD_WIDTH), px(CARD_HEIGHT / 2.));
                let end = positions[to] + point(px(0.), px(CARD_HEIGHT / 2.));
                let highlighted = focus.is_some_and(|focus| focus == from || focus == to);
                let period = 2.6;
                let offset = (edge_index % 4) as f32 * (period / 4.);
                let progress = motion::ease_in_out_sine(((elapsed + offset) % period) / period);
                let color = match map.nodes[to].status {
                    Status::Error => status_colors.error,
                    _ => colors.border,
                };
                (start, end, highlighted, progress, color)
            })
            .collect();
        let highlight = status_colors.info;
        // Links draw themselves once both of their cards are in.
        let reveal = ((elapsed - 0.35) / 0.6).clamp(0., 1.);
        let edges_layer = canvas(
            move |_, _, _| (),
            move |bounds: Bounds<Pixels>, _, window, _| {
                let origin = bounds.origin;
                for (start, end, highlighted, progress, color) in &edges {
                    let (start, end) = (*start + origin, *end + origin);
                    let bend = px(COLUMN_GAP * 0.55);
                    let (control_a, control_b) =
                        (start + point(bend, px(0.)), end - point(bend, px(0.)));
                    let mut builder = PathBuilder::stroke(px(if *highlighted { 2.5 } else { 1.5 }));
                    builder.move_to(start);
                    let steps = 24;
                    let drawn = (steps as f32 * motion::ease_out_cubic(reveal)).ceil() as usize;
                    for step in 1..=drawn {
                        builder.line_to(bezier(
                            start,
                            control_a,
                            control_b,
                            end,
                            step as f32 / steps as f32,
                        ));
                    }
                    if drawn > 0
                        && let Ok(path) = builder.build()
                    {
                        let color = if *highlighted { highlight } else { *color };
                        window.paint_path(path, color.opacity(0.3 + 0.7 * reveal));
                    }
                    if reveal >= 1. {
                        let at = bezier(start, control_a, control_b, end, *progress);
                        let radius = px(if *highlighted { 4. } else { 3. });
                        let dot =
                            Bounds::new(at - point(radius, radius), size(radius * 2., radius * 2.));
                        let color: Hsla = if *highlighted {
                            highlight
                        } else {
                            color.opacity(0.9)
                        };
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
            },
        )
        .absolute()
        .top_0()
        .left_0()
        .size_full();

        let titles = layers.iter().enumerate().map(|(column, layer)| {
            div()
                .absolute()
                .left(px(PADDING + column as f32 * (CARD_WIDTH + COLUMN_GAP)))
                .top(px(PADDING))
                .w(px(CARD_WIDTH))
                .child(
                    Label::new(layer.title().to_uppercase())
                        .size(LabelSize::XSmall)
                        .color(Color::Muted),
                )
        });

        let pulse = 0.55 + 0.45 * (elapsed * 3.).sin().abs();
        let breathe = 0.6 + 0.4 * (0.5 + 0.5 * (elapsed * 1.6).sin());
        let mut rows_seen = vec![0usize; layers.len()];
        let cards = map.nodes.iter().enumerate().map(|(index, node)| {
            let column = column_of(index);
            let row = rows_seen[column];
            rows_seen[column] += 1;
            let delay = column as f32 * 0.08 + row as f32 * 0.035;
            let local = ((elapsed - delay) / ENTER).clamp(0., 1.);
            let position = motion::spring(local);
            let appear = motion::ease_out_cubic(local / 0.4);
            let selected = self.selected.contains(&index);
            let hovered = self.hovered == Some(index);
            let dimmed = !self.filter.shows(node.status) || (focus.is_some() && !connected(index));
            let border = match node.status {
                _ if selected => status_colors.info,
                Status::Ok => colors.border,
                Status::Warning => status_colors.warning,
                Status::Error => status_colors.error.opacity(pulse),
                Status::Ghost => status_colors.info.opacity(breathe),
                Status::Remove => colors.border_variant,
            };
            let first_reason = node.reasons.first().cloned();
            div()
                .id(("map-card", index))
                .absolute()
                .left(positions[index].x)
                .top(positions[index].y + px(16. * (1. - position)))
                .w(px(CARD_WIDTH))
                .h(px(CARD_HEIGHT))
                .p_2()
                .rounded_md()
                .border_2()
                .when(
                    matches!(node.status, Status::Ghost | Status::Remove),
                    |card| card.border_dashed(),
                )
                .border_color(border)
                .bg(if selected {
                    colors.element_selected
                } else if hovered {
                    colors.element_hover
                } else if node.status == Status::Ghost {
                    colors.panel_background
                } else {
                    colors.elevated_surface_background
                })
                .opacity(
                    appear
                        * if dimmed {
                            0.3
                        } else if node.status == Status::Remove {
                            0.75
                        } else {
                            1.
                        },
                )
                .cursor_pointer()
                .on_hover(cx.listener(move |this, hovered: &bool, _, cx| {
                    this.hovered = if *hovered {
                        Some(index)
                    } else {
                        this.hovered.filter(|&h| h != index)
                    };
                    cx.notify();
                }))
                .on_click(
                    cx.listener(move |this, event: &ClickEvent, _, cx| {
                        this.select(index, event, cx)
                    }),
                )
                .child(
                    v_flex()
                        .gap_0p5()
                        .child(
                            h_flex()
                                .gap_1()
                                .child(
                                    Icon::new(node_icon(node))
                                        .size(IconSize::Small)
                                        .color(status_color(node.status)),
                                )
                                .child(
                                    Label::new(node.title.clone())
                                        .size(LabelSize::Small)
                                        .when(node.status == Status::Remove, |label| {
                                            label.strikethrough()
                                        })
                                        .color(if node.status == Status::Ghost {
                                            Color::Accent
                                        } else {
                                            Color::Default
                                        })
                                        .truncate(),
                                ),
                        )
                        .child(
                            Label::new(node.detail.clone())
                                .size(LabelSize::XSmall)
                                .color(Color::Muted)
                                .truncate(),
                        )
                        .when_some(first_reason, |card, reason| {
                            card.child(
                                Label::new(reason)
                                    .size(LabelSize::XSmall)
                                    .color(status_color(node.status))
                                    .truncate(),
                            )
                        }),
                )
        });

        div()
            .id("map-diagram")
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
                    .child(edges_layer)
                    .children(titles)
                    .children(cards),
            )
            .into_any_element()
    }

    fn action_button(
        id: impl Into<SharedString>,
        label: impl Into<SharedString>,
        icon: IconName,
        handler: impl Fn(&mut Self, &mut Window, &mut Context<Self>) + 'static,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        Button::new(id.into(), label.into())
            .label_size(LabelSize::Small)
            .start_icon(Icon::new(icon).size(IconSize::XSmall))
            .full_width()
            .on_click(
                cx.listener(move |this, _: &ClickEvent, window, cx| handler(this, window, cx)),
            )
            .into_any_element()
    }

    fn node_actions(&self, node: &Node, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let mut actions = Vec::new();
        let engine = self.engine;
        let inventory_arg = self.inventory_arg.clone();
        match node.target.clone() {
            Target::None => {}
            Target::File { path, line } => actions.push(Self::action_button(
                "map-open",
                "Open in the editor",
                IconName::FileCode,
                move |this, window, cx| this.open_file(path.clone(), line, window, cx),
                cx,
            )),
            Target::Container { name } => {
                let logs = format!("{engine} logs -f --tail 200 {name}");
                actions.push(Self::action_button(
                    "map-logs",
                    "Logs",
                    IconName::Terminal,
                    move |this, window, cx| this.terminal(logs.clone(), window, cx),
                    cx,
                ));
                let shell = format!("{engine} exec -it {name} sh");
                actions.push(Self::action_button(
                    "map-shell",
                    "Shell",
                    IconName::Terminal,
                    move |this, window, cx| this.terminal(shell.clone(), window, cx),
                    cx,
                ));
                if node.status == Status::Remove {
                    actions.push(Self::action_button(
                        "map-rm",
                        "Remove the container",
                        IconName::Trash,
                        move |this, window, cx| {
                            this.confirm_run(
                                "Remove this stopped container?",
                                format!("Removing {name}"),
                                engine,
                                vec!["rm".into(), name.clone()],
                                window,
                                cx,
                            )
                        },
                        cx,
                    ));
                }
            }
            Target::DanglingImages => actions.push(Self::action_button(
                "map-prune",
                "Prune dangling images",
                IconName::Trash,
                move |this, window, cx| {
                    this.confirm_run(
                        "Remove every dangling image?",
                        "Pruning images".into(),
                        engine,
                        vec!["image".into(), "prune".into(), "-f".into()],
                        window,
                        cx,
                    )
                },
                cx,
            )),
            Target::Resource { address } => actions.push(Self::action_button(
                "map-declaration",
                "Open the declaration",
                IconName::FileCode,
                move |this, window, cx| match terraform::find_declaration(&this.root, &address) {
                    Some((file, line)) => this.open_file(file, Some(line), window, cx),
                    None => {
                        this.status = Some((
                            format!("No .tf file declares {address}").into(),
                            Color::Warning,
                        ));
                        cx.notify();
                    }
                },
                cx,
            )),
            Target::Machine {
                address,
                host,
                ssh,
                playbooks,
            } => {
                actions.push(Self::action_button(
                    "map-ssh",
                    "SSH",
                    IconName::Terminal,
                    move |this, window, cx| this.terminal(ssh.clone(), window, cx),
                    cx,
                ));
                let production = host
                    .as_ref()
                    .and_then(|host| self.inventory.as_ref()?.production_target(host));
                if let Some(host) = host.clone() {
                    let inventory_arg = inventory_arg.clone();
                    actions.push(Self::action_button(
                        "map-ping",
                        "Ping",
                        IconName::Rerun,
                        move |this, window, cx| {
                            if let Ok(args) = ansible::ping_args(&host, inventory_arg.as_deref()) {
                                this.terminal(ansible::shell_line("ansible", &args), window, cx)
                            }
                        },
                        cx,
                    ));
                }
                for (index, playbook) in playbooks.into_iter().enumerate() {
                    let (host, production, inventory_arg) =
                        (host.clone(), production.clone(), inventory_arg.clone());
                    actions.push(Self::action_button(
                        format!("map-play-{index}"),
                        format!("Run {playbook}"),
                        IconName::PlayFilled,
                        move |this, window, cx| {
                            if let Ok(args) = ansible::playbook_args(
                                &playbook,
                                host.as_deref(),
                                inventory_arg.as_deref(),
                            ) {
                                this.guarded_terminal(
                                    production.clone(),
                                    ansible::shell_line("ansible-playbook", &args),
                                    window,
                                    cx,
                                )
                            }
                        },
                        cx,
                    ));
                }
                if let Some(address) = address {
                    actions.push(Self::action_button(
                        "map-declaration",
                        "Open the declaration",
                        IconName::FileCode,
                        move |this, window, cx| {
                            if let Some((file, line)) =
                                terraform::find_declaration(&this.root, &address)
                            {
                                this.open_file(file, Some(line), window, cx)
                            }
                        },
                        cx,
                    ));
                }
            }
            Target::Playbook { path } => {
                let production = self
                    .inventory
                    .as_ref()
                    .and_then(|inventory| inventory.production_target("all"));
                for (id, label, extra) in [
                    ("map-run", "Run", ""),
                    ("map-check", "Check (dry run)", " --check --diff"),
                ] {
                    let (path, production, inventory_arg) =
                        (path.clone(), production.clone(), inventory_arg.clone());
                    actions.push(Self::action_button(
                        id,
                        label,
                        IconName::PlayFilled,
                        move |this, window, cx| {
                            if let Ok(args) =
                                ansible::playbook_args(&path, None, inventory_arg.as_deref())
                            {
                                let command = format!(
                                    "{}{extra}",
                                    ansible::shell_line("ansible-playbook", &args)
                                );
                                let guard = if extra.is_empty() {
                                    production.clone()
                                } else {
                                    None
                                };
                                this.guarded_terminal(guard, command, window, cx)
                            }
                        },
                        cx,
                    ));
                }
                actions.push(Self::action_button(
                    "map-open",
                    "Open in the editor",
                    IconName::FileCode,
                    move |this, window, cx| this.open_file(PathBuf::from(&path), None, window, cx),
                    cx,
                ));
            }
            Target::Workload {
                namespace,
                resource,
            } => {
                let logs = format!("kubectl logs -f --tail 200 -n {namespace} {resource}");
                actions.push(Self::action_button(
                    "map-logs",
                    "Logs",
                    IconName::Terminal,
                    move |this, window, cx| this.terminal(logs.clone(), window, cx),
                    cx,
                ));
                let describe = format!("kubectl describe -n {namespace} {resource}");
                actions.push(Self::action_button(
                    "map-describe",
                    "Describe",
                    IconName::Terminal,
                    move |this, window, cx| this.terminal(describe.clone(), window, cx),
                    cx,
                ));
            }
            Target::Release { name } => {
                let history = format!("helm history {name}");
                actions.push(Self::action_button(
                    "map-history",
                    "History",
                    IconName::Terminal,
                    move |this, window, cx| this.terminal(history.clone(), window, cx),
                    cx,
                ));
            }
        }
        let agent_label = match node.status {
            Status::Ok if node.prompt.is_none() => None,
            Status::Ok => Some("Improve with the agent"),
            Status::Ghost => Some("Add with the agent"),
            Status::Remove => Some("Remove with the agent"),
            Status::Warning | Status::Error => Some("Fix with the agent"),
        };
        if let Some(label) = agent_label {
            let prompt = Self::prompt_for(node);
            actions.push(Self::action_button(
                "map-agent",
                label,
                IconName::ZedAssistant,
                move |this, window, cx| this.ask_agent(prompt.clone(), window, cx),
                cx,
            ));
        }
        actions
    }

    fn render_side(&self, cx: &mut Context<Self>) -> AnyElement {
        let side = v_flex()
            .id("map-side")
            .w(px(300.))
            .flex_none()
            .h_full()
            .min_h_0()
            .overflow_y_scroll()
            .p_3()
            .gap_2()
            .border_l_1()
            .border_color(cx.theme().colors().border);
        let Some(map) = &self.map else {
            return side
                .child(Label::new("Reading the project…").color(Color::Muted))
                .into_any_element();
        };
        match self.selected.as_slice() {
            [] => {
                let (fine, fix, add, remove) = map.counts();
                side.child(Label::new("Overview").size(LabelSize::Small))
                    .child(Label::new(format!("{fine} in place")).color(Color::Success))
                    .child(Label::new(format!("{fix} to fix")).color(if fix > 0 { Color::Warning } else { Color::Muted }))
                    .child(Label::new(format!("{add} worth adding")).color(Color::Accent))
                    .child(Label::new(format!("{remove} could be removed")).color(Color::Muted))
                    .child(
                        Label::new("Click a card to see why and act on it. Shift-click selects several, to hand them to the agent at once.")
                            .size(LabelSize::XSmall)
                            .color(Color::Muted),
                    )
                    .into_any_element()
            }
            [index] => {
                let node = map.nodes[*index].clone();
                let actions = self.node_actions(&node, cx);
                side.child(
                    h_flex()
                        .gap_1()
                        .child(
                            Icon::new(node_icon(&node))
                                .size(IconSize::Small)
                                .color(status_color(node.status)),
                        )
                        .child(Label::new(node.title.clone())),
                )
                .child(
                    Label::new(format!(
                        "{} · {}",
                        node.layer.title(),
                        status_label(node.status)
                    ))
                    .size(LabelSize::XSmall)
                    .color(status_color(node.status)),
                )
                .child(
                    Label::new(node.detail.clone())
                        .size(LabelSize::Small)
                        .color(Color::Muted),
                )
                .children(node.reasons.iter().map(|reason| {
                    h_flex()
                        .gap_1()
                        .items_start()
                        .child(
                            Label::new("•")
                                .size(LabelSize::Small)
                                .color(status_color(node.status)),
                        )
                        .child(Label::new(reason.clone()).size(LabelSize::Small))
                }))
                .child(v_flex().pt_2().gap_1().children(actions))
                .into_any_element()
            }
            many => {
                let nodes: Vec<Node> = many.iter().map(|&index| map.nodes[index].clone()).collect();
                let prompt = format!(
                    "Handle these items of the project's DevOps setup, one by one, and explain \
                     what you changed:\n{}",
                    nodes
                        .iter()
                        .map(|node| format!("- {}", Self::prompt_for(node)))
                        .collect::<Vec<_>>()
                        .join("\n")
                );
                side.child(Label::new(format!("{} cards selected", nodes.len())))
                    .children(nodes.iter().map(|node| {
                        h_flex()
                            .gap_1()
                            .child(
                                Icon::new(node_icon(node))
                                    .size(IconSize::XSmall)
                                    .color(status_color(node.status)),
                            )
                            .child(
                                Label::new(node.title.clone())
                                    .size(LabelSize::Small)
                                    .truncate(),
                            )
                    }))
                    .child(Self::action_button(
                        "map-agent-many",
                        "Hand them to the agent",
                        IconName::ZedAssistant,
                        move |this, window, cx| this.ask_agent(prompt.clone(), window, cx),
                        cx,
                    ))
                    .child(Self::action_button(
                        "map-clear",
                        "Clear the selection",
                        IconName::Close,
                        |this, _, cx| {
                            this.selected.clear();
                            cx.notify();
                        },
                        cx,
                    ))
                    .into_any_element()
            }
        }
    }
}

impl Render for MapModal {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let viewport = window.viewport_size();
        let counts = self.map.as_ref().map(Map::counts);
        let filter_button =
            |id: &'static str, label: &'static str, filter: Filter, cx: &mut Context<Self>| {
                Button::new(id, label)
                    .label_size(LabelSize::Small)
                    .toggle_state(self.filter == filter)
                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        this.filter = filter;
                        cx.notify();
                    }))
            };
        let body = match &self.map {
            Some(map) => self.render_map(map, window, cx),
            None => div().flex_1().into_any_element(),
        };
        v_flex()
            .key_context("AtelierMap")
            .track_focus(&self.focus_handle)
            .on_action(cx.listener(Self::cancel))
            .elevation_3(cx)
            .w(viewport.width * 0.92)
            .h(viewport.height * 0.85)
            .overflow_hidden()
            .child(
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
                            .child(Headline::new("Map").size(HeadlineSize::Small))
                            .when_some(counts, |row, (fine, fix, add, remove)| {
                                row.child(
                                    Label::new(format!("{fine} in place"))
                                        .size(LabelSize::Small)
                                        .color(Color::Success),
                                )
                                .child(
                                    Label::new(format!("{fix} to fix"))
                                        .size(LabelSize::Small)
                                        .color(Color::Warning),
                                )
                                .child(
                                    Label::new(format!("{add} to add"))
                                        .size(LabelSize::Small)
                                        .color(Color::Accent),
                                )
                                .child(
                                    Label::new(format!("{remove} to remove"))
                                        .size(LabelSize::Small)
                                        .color(Color::Muted),
                                )
                            })
                            .when_some(self.status.clone(), |row, (status, color)| {
                                row.child(
                                    div().max_w(px(280.)).child(
                                        Label::new(status)
                                            .size(LabelSize::XSmall)
                                            .color(color)
                                            .truncate(),
                                    ),
                                )
                            }),
                    )
                    .child(
                        h_flex()
                            .gap_1()
                            .child(filter_button("map-filter-all", "All", Filter::All, cx))
                            .child(filter_button(
                                "map-filter-problems",
                                "Problems",
                                Filter::Problems,
                                cx,
                            ))
                            .child(filter_button(
                                "map-filter-suggestions",
                                "Suggestions",
                                Filter::Suggestions,
                                cx,
                            ))
                            .child(
                                IconButton::new("map-refresh", IconName::RotateCw)
                                    .icon_size(IconSize::Small)
                                    .tooltip(Tooltip::text("Reload every tool"))
                                    .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                                        this.state.update(cx, |state, cx| state.refresh(cx));
                                    })),
                            )
                            .child(
                                IconButton::new("map-close", IconName::Close)
                                    .icon_size(IconSize::Small)
                                    .on_click(cx.listener(|_, _: &ClickEvent, _, cx| {
                                        cx.emit(DismissEvent)
                                    })),
                            ),
                    ),
            )
            .child(
                h_flex()
                    .flex_1()
                    .min_h_0()
                    .items_start()
                    .child(body)
                    .child(self.render_side(cx)),
            )
    }
}
