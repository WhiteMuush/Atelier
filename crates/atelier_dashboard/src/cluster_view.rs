//! The Cluster window: what the nodes have, what each application reserves and uses, and what
//! could be better, each suggestion with its reason and one click away from the agent.

use std::{path::PathBuf, rc::Rc, sync::Arc, time::Duration};

use gpui::{
    Anchor, AnyElement, ClickEvent, DismissEvent, Entity, EventEmitter, FocusHandle, Focusable,
    Hsla, ScrollStrategy, Subscription, Task, UniformListScrollHandle, WeakEntity, px, relative,
    uniform_list,
};
use ui::{ContextMenu, Indicator, PopoverMenu, Tooltip, prelude::*};
use util::ResultExt as _;
use workspace::{ModalView, Workspace};

use crate::{
    DevOpsState, agent,
    cluster::{Amounts, App as Application, Cluster, Node, Pod, cpu_text, memory_text, sum},
    cluster_advice::{self, Advice, Level, Subject, Topic, percent},
    kube, open_in_editor,
    probes::shell_quote,
    production,
    state::ClusterReport,
    terminal_task,
};

/// How old the numbers may get while they are on screen.
pub const READ_EVERY: Duration = Duration::from_secs(60);
const ROW: f32 = 44.;
const PODS_SHOWN: usize = 12;

#[derive(Clone, Copy, Debug, PartialEq)]
enum Section {
    Advice,
    Apps,
    Nodes,
}

impl Section {
    const ALL: [Section; 3] = [Section::Advice, Section::Apps, Section::Nodes];

    fn label(self) -> &'static str {
        match self {
            Section::Advice => "Suggestions",
            Section::Apps => "Applications",
            Section::Nodes => "Nodes",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Sort {
    Name,
    Cpu,
    Memory,
}

/// What the side panel shows. Kept by name: a new reading replaces every object.
#[derive(Clone, Debug, PartialEq)]
enum Selection {
    Advice { subject: Subject, title: String },
    App(Subject),
    Node(String),
}

pub struct ClusterModal {
    workspace: WeakEntity<Workspace>,
    state: Entity<DevOpsState>,
    root: PathBuf,
    report: Option<Arc<ClusterReport>>,
    section: Section,
    /// None shows every topic.
    topic: Option<Topic>,
    /// None shows every namespace.
    namespace: Option<String>,
    sort: Sort,
    /// Also show the applications of Kubernetes itself.
    system: bool,
    selected: Option<Selection>,
    status: Option<(SharedString, Color)>,
    list: UniformListScrollHandle,
    focus_handle: FocusHandle,
    search_task: Task<()>,
    _poll_task: Task<()>,
    _observe: Subscription,
}

impl EventEmitter<DismissEvent> for ClusterModal {}
impl ModalView for ClusterModal {
    fn fade_out_background(&self) -> bool {
        true
    }
}

impl Focusable for ClusterModal {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

fn level_color(level: Level) -> Color {
    match level {
        Level::Error => Color::Error,
        Level::Warning => Color::Warning,
        Level::Tip => Color::Accent,
    }
}

fn topic_icon(topic: Topic) -> IconName {
    match topic {
        Topic::Stability => IconName::Warning,
        Topic::Security => IconName::FileLock,
        Topic::Waste => IconName::Trash,
    }
}

fn subject_of(app: &Application) -> Subject {
    Subject::App {
        kind: app.kind,
        namespace: app.namespace.clone(),
        name: app.name.clone(),
    }
}

/// The advice of the most serious level comes first, so it colors the application.
fn worst<'a>(advice: &'a [Advice], app: &Application) -> Option<&'a Advice> {
    advice.iter().find(|advice| advice.subject.is(app))
}

fn small(text: impl Into<SharedString>) -> Label {
    Label::new(text).size(LabelSize::Small)
}

fn muted(text: impl Into<SharedString>) -> Label {
    Label::new(text).size(LabelSize::XSmall).color(Color::Muted)
}

/// A bar where the reserved part is pale and the used part is plain, out of `total`.
fn bar(used: Option<u64>, reserved: u64, total: u64, color: Hsla, cx: &App) -> gpui::Div {
    let share = |amount: u64| {
        if total == 0 {
            0.
        } else {
            (amount as f32 / total as f32).clamp(0., 1.)
        }
    };
    let part = |amount: u64, color: Hsla| {
        div()
            .absolute()
            .top_0()
            .left_0()
            .h_full()
            .rounded_sm()
            .w(relative(share(amount)))
            .bg(color)
    };
    div()
        .relative()
        .h(px(6.))
        .rounded_sm()
        .overflow_hidden()
        .bg(cx.theme().colors().border)
        .child(part(reserved, color.opacity(0.35)))
        .children(used.map(|used| part(used, color)))
        // More is used than reserved: the mark keeps the reserved part readable.
        .when(
            reserved > 0 && used.is_some_and(|used| used > reserved),
            |bar| {
                bar.child(
                    div()
                        .absolute()
                        .top_0()
                        .h_full()
                        .w(px(2.))
                        .left(relative(share(reserved)))
                        .bg(cx.theme().colors().editor_background),
                )
            },
        )
}

fn load_color(share: Option<u64>, cx: &App) -> Hsla {
    let status = cx.theme().status();
    match share {
        Some(90..) => status.error,
        Some(75..) => status.warning,
        _ => status.info,
    }
}

fn amounts_text(used: Option<u64>, reserved: u64, text: fn(u64) -> String) -> String {
    match (used, reserved) {
        (Some(used), 0) => format!("{} used", text(used)),
        (Some(used), reserved) => format!("{} of {}", text(used), text(reserved)),
        (None, 0) => "–".into(),
        (None, reserved) => format!("{} reserved", text(reserved)),
    }
}

impl ClusterModal {
    pub fn new(
        workspace: WeakEntity<Workspace>,
        state: Entity<DevOpsState>,
        root: PathBuf,
        cx: &mut Context<Self>,
    ) -> Self {
        let observe = cx.observe(&state, |this, state, cx| {
            // Opened before the first snapshot, the window learns the context here.
            state.update(cx, |state, cx| state.read_cluster(READ_EVERY, cx));
            this.report = state.read(cx).cluster.clone();
            cx.notify();
        });
        state.update(cx, |state, cx| state.read_cluster(READ_EVERY, cx));
        let poll_task = cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(READ_EVERY).await;
                let polled = this.update(cx, |this, cx| {
                    this.state
                        .update(cx, |state, cx| state.read_cluster(READ_EVERY, cx))
                });
                if polled.is_err() {
                    break;
                }
            }
        });
        Self {
            workspace,
            root,
            report: state.read(cx).cluster.clone(),
            namespace: state
                .read(cx)
                .kubernetes_namespace
                .as_ref()
                .map(ToString::to_string),
            state,
            section: Section::Advice,
            topic: None,
            sort: Sort::Name,
            system: false,
            selected: None,
            status: None,
            list: UniformListScrollHandle::new(),
            focus_handle: cx.focus_handle(),
            search_task: Task::ready(()),
            _poll_task: poll_task,
            _observe: observe,
        }
    }

    fn cancel(&mut self, _: &menu::Cancel, _: &mut Window, cx: &mut Context<Self>) {
        cx.emit(DismissEvent);
    }

    fn select_next(&mut self, _: &menu::SelectNext, _: &mut Window, cx: &mut Context<Self>) {
        self.select_by(1, cx);
    }

    fn select_previous(
        &mut self,
        _: &menu::SelectPrevious,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.select_by(-1, cx);
    }

    fn select_by(&mut self, step: isize, cx: &mut Context<Self>) {
        let Some(report) = self.report.clone() else {
            return;
        };
        let rows: Vec<Selection> = match self.section {
            Section::Advice => self
                .shown_advice(&report)
                .map(|advice| Selection::Advice {
                    subject: advice.subject.clone(),
                    title: advice.title.clone(),
                })
                .collect(),
            Section::Apps => self
                .shown_apps(&report.cluster)
                .into_iter()
                .map(|app| Selection::App(subject_of(app)))
                .collect(),
            Section::Nodes => report
                .cluster
                .nodes
                .iter()
                .map(|node| Selection::Node(node.name.clone()))
                .collect(),
        };
        if rows.is_empty() {
            return;
        }
        let current = rows
            .iter()
            .position(|row| Some(row) == self.selected.as_ref());
        let next = match current {
            Some(current) => current.saturating_add_signed(step).min(rows.len() - 1),
            None => 0,
        };
        self.selected = Some(rows[next].clone());
        self.list.scroll_to_item(next, ScrollStrategy::Nearest);
        cx.notify();
    }

    fn show(&mut self, section: Section, cx: &mut Context<Self>) {
        self.section = section;
        self.selected = None;
        self.list.scroll_to_item(0, ScrollStrategy::Top);
        cx.notify();
    }

    fn select(&mut self, selection: Selection, cx: &mut Context<Self>) {
        self.selected = if self.selected.as_ref() == Some(&selection) {
            None
        } else {
            Some(selection)
        };
        self.status = None;
        cx.notify();
    }

    fn in_namespace(&self, namespace: Option<&str>) -> bool {
        self.namespace
            .as_deref()
            .is_none_or(|shown| namespace == Some(shown))
    }

    fn shown_advice<'a>(
        &'a self,
        report: &'a ClusterReport,
    ) -> impl Iterator<Item = &'a Advice> + 'a {
        report.advice.iter().filter(|advice| {
            self.topic.is_none_or(|topic| advice.topic == topic)
                && self.in_namespace(advice.subject.namespace())
        })
    }

    fn shown_apps<'a>(&self, cluster: &'a Cluster) -> Vec<&'a Application> {
        let mut apps: Vec<&Application> = cluster
            .apps
            .iter()
            .filter(|app| self.system || !app.is_system() || self.namespace.is_some())
            .filter(|app| self.in_namespace(Some(&app.namespace)))
            .collect();
        // What is used tells more, but an unmeasured cluster only has what is reserved.
        let amounts = |app: &&Application| app.used().unwrap_or_else(|| app.requested());
        match self.sort {
            Sort::Name => {}
            Sort::Cpu => apps.sort_by_key(|app| std::cmp::Reverse(amounts(app).cpu)),
            Sort::Memory => apps.sort_by_key(|app| std::cmp::Reverse(amounts(app).memory)),
        }
        apps
    }

    fn terminal(&mut self, command: String, window: &mut Window, cx: &mut Context<Self>) {
        let spawn = terminal_task(command, Some(self.root.clone()));
        cx.emit(DismissEvent);
        if let Ok(task) = self.workspace.update(cx, |workspace, cx| {
            workspace.spawn_in_terminal(spawn, window, cx)
        }) {
            task.detach();
        }
    }

    fn ask_agent(&mut self, advice: &[&Advice], window: &mut Window, cx: &mut Context<Self>) {
        let Some(report) = &self.report else {
            return;
        };
        let context = &report.cluster.context;
        let production = production::is_production(context)
            || advice.iter().any(|advice| {
                advice
                    .subject
                    .namespace()
                    .is_some_and(production::is_production)
            });
        let prompt = cluster_advice::prompt(context, advice, production);
        cx.emit(DismissEvent);
        self.workspace
            .update(cx, |workspace, cx| {
                agent::open_thread(workspace, &prompt, window, cx)
            })
            .log_err();
    }

    fn open_declaration(&mut self, subject: Subject, window: &mut Window, cx: &mut Context<Self>) {
        let (kind, namespace, name) = match subject {
            Subject::App {
                kind,
                namespace,
                name,
            } => (kind.label(), namespace, name),
            Subject::Volume { namespace, name } => ("PersistentVolumeClaim", namespace, name),
            Subject::Namespace(name) => ("Namespace", String::new(), name),
            Subject::Node(_) => return,
        };
        let root = self.root.clone();
        self.search_task = cx.spawn_in(window, async move |this, cx| {
            let label = format!("{kind} {name}");
            let found = cx
                .background_spawn(
                    async move { kube::find_declaration(&root, kind, &namespace, &name) },
                )
                .await;
            this.update_in(cx, |this, window, cx| match found {
                Some((path, line)) => {
                    cx.emit(DismissEvent);
                    open_in_editor(&this.workspace, path, Some(line), window, cx);
                }
                None => {
                    this.status = Some((
                        format!("No plain manifest of this project declares {label}").into(),
                        Color::Warning,
                    ));
                    cx.notify();
                }
            })
            .log_err();
        });
    }

    fn render_gauge(
        &self,
        label: &'static str,
        used: Option<u64>,
        reserved: u64,
        total: u64,
        text: fn(u64) -> String,
        cx: &App,
    ) -> impl IntoElement + use<> {
        let share = percent(used.unwrap_or(reserved), total);
        let detail = match (used, share) {
            (_, None) => "The nodes cannot be read".to_string(),
            (Some(used), Some(share)) => format!(
                "{share}% · {} used, {} reserved, {} in all",
                text(used),
                text(reserved),
                text(total)
            ),
            (None, Some(share)) => {
                format!("{share}% reserved · {} of {}", text(reserved), text(total))
            }
        };
        v_flex()
            .flex_1()
            .min_w_0()
            .gap_1()
            .child(
                h_flex()
                    .gap_2()
                    .justify_between()
                    .child(small(label))
                    .child(muted(detail).truncate()),
            )
            .child(bar(used, reserved, total, load_color(share, cx), cx).w_full())
    }

    fn render_summary(&self, report: &ClusterReport, cx: &App) -> impl IntoElement + use<> {
        let cluster = &report.cluster;
        let (total, reserved, used) = (cluster.allocatable(), cluster.requested(), cluster.used());
        h_flex()
            .flex_none()
            .px_3()
            .py_2()
            .gap_6()
            .border_b_1()
            .border_color(cx.theme().colors().border)
            .child(self.render_gauge(
                "CPU",
                used.map(|used| used.cpu),
                reserved.cpu,
                total.cpu,
                cpu_text,
                cx,
            ))
            .child(self.render_gauge(
                "Memory",
                used.map(|used| used.memory),
                reserved.memory,
                total.memory,
                memory_text,
                cx,
            ))
    }

    /// What is missing in the numbers, so that nobody reads an absence as a zero.
    fn missing(cluster: &Cluster) -> Option<String> {
        let mut parts = Vec::new();
        if let Some(namespace) = &cluster.only_namespace {
            parts.push(format!("your account only reads the namespace {namespace}"));
        }
        if !cluster.unread.is_empty() {
            parts.push(format!("not readable: {}", cluster.unread.join(", ")));
        }
        if !cluster.measured {
            parts.push("metrics-server gives no answer, so the real use is unknown".into());
        }
        (!parts.is_empty()).then(|| parts.join(" · "))
    }

    fn render_header(&self, cx: &mut Context<Self>) -> AnyElement {
        let state = self.state.read(cx);
        let (reading, error) = (state.reading_cluster, state.cluster_error.clone());
        let context = self
            .report
            .as_ref()
            .map(|report| report.cluster.context.clone());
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
                    .child(Headline::new("Cluster").size(HeadlineSize::Small))
                    .when_some(context, |row, context| {
                        let production = production::is_production(&context);
                        row.child(
                            small(if production {
                                format!("{context} · production")
                            } else {
                                context
                            })
                            .color(if production {
                                Color::Error
                            } else {
                                Color::Muted
                            })
                            .truncate(),
                        )
                    })
                    .children(Section::ALL.map(|section| {
                        Button::new(section.label(), section.label())
                            .label_size(LabelSize::Small)
                            .toggle_state(self.section == section)
                            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                                this.show(section, cx)
                            }))
                    }))
                    .when(reading, |row| row.child(muted("Reading the cluster…")))
                    .when_some(error, |row, error| {
                        row.child(muted(error).color(Color::Error).truncate())
                    }),
            )
            .child(self.render_toolbar(cx))
            .into_any_element()
    }

    fn render_toolbar(&self, cx: &mut Context<Self>) -> AnyElement {
        h_flex()
            .gap_1()
            .flex_none()
            .when(self.section == Section::Advice, |row| {
                row.children(Topic::ALL.map(|topic| {
                    let count = self.report.as_ref().map_or(0, |report| {
                        report
                            .advice
                            .iter()
                            .filter(|advice| advice.topic == topic)
                            .filter(|advice| self.in_namespace(advice.subject.namespace()))
                            .count()
                    });
                    Button::new(topic.label(), format!("{} · {count}", topic.label()))
                        .label_size(LabelSize::Small)
                        .toggle_state(self.topic == Some(topic))
                        .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                            this.topic = (this.topic != Some(topic)).then_some(topic);
                            this.selected = None;
                            cx.notify();
                        }))
                }))
            })
            .when(self.section == Section::Apps, |row| {
                row.child(
                    Button::new("cluster-system", "System")
                        .label_size(LabelSize::Small)
                        .toggle_state(self.system)
                        .tooltip(Tooltip::text("Also show what belongs to Kubernetes itself"))
                        .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                            this.system = !this.system;
                            cx.notify();
                        })),
                )
            })
            .when(self.section != Section::Nodes, |row| {
                row.child(self.render_namespace_menu(cx))
            })
            .child(
                IconButton::new("cluster-refresh", IconName::RotateCw)
                    .icon_size(IconSize::Small)
                    .tooltip(Tooltip::text("Read the cluster again"))
                    .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                        this.state
                            .update(cx, |state, cx| state.read_cluster(Duration::ZERO, cx))
                    })),
            )
            .child(
                IconButton::new("cluster-close", IconName::Close)
                    .icon_size(IconSize::Small)
                    .on_click(cx.listener(|_, _: &ClickEvent, _, cx| cx.emit(DismissEvent))),
            )
            .into_any_element()
    }

    fn render_namespace_menu(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let mut namespaces: Vec<String> = self
            .report
            .iter()
            .flat_map(|report| &report.cluster.apps)
            .map(|app| app.namespace.clone())
            .collect();
        namespaces.sort();
        namespaces.dedup();
        let current = self.namespace.clone();
        let modal = cx.weak_entity();
        PopoverMenu::new("cluster-namespace")
            .trigger(
                Button::new(
                    "cluster-namespace-trigger",
                    current.clone().unwrap_or_else(|| "All namespaces".into()),
                )
                .label_size(LabelSize::Small)
                .start_icon(Icon::new(IconName::Filter).size(IconSize::XSmall)),
            )
            .anchor(Anchor::TopRight)
            .menu(move |window, cx| {
                let (modal, current) = (modal.clone(), current.clone());
                let choices: Vec<Option<String>> = std::iter::once(None)
                    .chain(namespaces.iter().cloned().map(Some))
                    .collect();
                Some(ContextMenu::build(window, cx, move |menu, _, _| {
                    choices.into_iter().fold(menu, |menu, choice| {
                        let modal = modal.clone();
                        let label = choice.clone().unwrap_or_else(|| "All namespaces".into());
                        menu.toggleable_entry(
                            label,
                            choice == current,
                            IconPosition::Start,
                            None,
                            move |_, cx| {
                                modal
                                    .update(cx, |modal, cx| {
                                        modal.namespace = choice.clone();
                                        modal.selected = None;
                                        cx.notify();
                                    })
                                    .log_err();
                            },
                        )
                    })
                }))
            })
    }

    /// A list where only the rows on screen are drawn: a cluster can have thousands.
    fn render_rows(
        &self,
        count: usize,
        row: impl Fn(&mut Self, usize, &mut Context<Self>) -> AnyElement + 'static,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let row = Rc::new(row);
        uniform_list(
            "cluster-rows",
            count,
            cx.processor(move |this, range: std::ops::Range<usize>, _, cx| {
                range.map(|index| row(this, index, cx)).collect::<Vec<_>>()
            }),
        )
        .track_scroll(&self.list)
        .flex_1()
        .min_h_0()
        .into_any_element()
    }

    fn row(
        &self,
        id: (&'static str, usize),
        selection: Selection,
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<gpui::Div> {
        let selected = self.selected.as_ref() == Some(&selection);
        let colors = cx.theme().colors();
        let hover = colors.element_hover;
        h_flex()
            .id(id)
            .h(px(ROW))
            .w_full()
            .px_3()
            .gap_2()
            .cursor_pointer()
            .border_b_1()
            .border_color(colors.border_variant)
            .when(selected, |row| row.bg(colors.element_selected))
            .when(!selected, |row| row.hover(move |row| row.bg(hover)))
            .on_click(
                cx.listener(move |this, _: &ClickEvent, _, cx| this.select(selection.clone(), cx)),
            )
    }

    fn render_advice_list(&self, report: &ClusterReport, cx: &mut Context<Self>) -> AnyElement {
        let shown: Vec<Advice> = self.shown_advice(report).cloned().collect();
        if shown.is_empty() {
            return Self::render_message("Nothing to suggest here", Color::Success);
        }
        self.render_rows(
            shown.len(),
            move |this, index, cx| {
                let advice = &shown[index];
                let selection = Selection::Advice {
                    subject: advice.subject.clone(),
                    title: advice.title.clone(),
                };
                this.row(("cluster-advice", index), selection, cx)
                    .child(
                        Icon::new(topic_icon(advice.topic))
                            .size(IconSize::Small)
                            .color(level_color(advice.level)),
                    )
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .child(
                                h_flex()
                                    .gap_2()
                                    .min_w_0()
                                    .child(small(advice.subject.title().to_string()).truncate())
                                    .child(
                                        small(advice.title.clone())
                                            .color(level_color(advice.level))
                                            .truncate(),
                                    ),
                            )
                            .child(muted(advice.why.clone()).truncate()),
                    )
                    .child(muted(advice.subject.detail()).flex_none())
                    .into_any_element()
            },
            cx,
        )
    }

    fn render_apps_list(&self, report: &ClusterReport, cx: &mut Context<Self>) -> AnyElement {
        let shown: Vec<Subject> = self
            .shown_apps(&report.cluster)
            .into_iter()
            .map(subject_of)
            .collect();
        if shown.is_empty() {
            return Self::render_message("No application here", Color::Muted);
        }
        let heading = |id: &'static str, label: &'static str, sort: Sort| {
            Button::new(id, label)
                .label_size(LabelSize::XSmall)
                .color(Color::Muted)
                .toggle_state(self.sort == sort)
                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                    this.sort = sort;
                    cx.notify();
                }))
        };
        let headings = h_flex()
            .flex_none()
            .px_3()
            .py_1()
            .gap_2()
            .child(
                div()
                    .flex_1()
                    .child(heading("cluster-sort-name", "Application", Sort::Name)),
            )
            .child(div().w(px(180.)).child(heading(
                "cluster-sort-cpu",
                "CPU, used of reserved",
                Sort::Cpu,
            )))
            .child(div().w(px(180.)).child(heading(
                "cluster-sort-memory",
                "Memory, used of reserved",
                Sort::Memory,
            )));
        let report = self.report.clone();
        let rows = self.render_rows(
            shown.len(),
            move |this, index, cx| {
                let app = report
                    .iter()
                    .flat_map(|report| &report.cluster.apps)
                    .find(|app| shown[index].is(app));
                match (app, &report) {
                    (Some(app), Some(report)) => this.render_app(index, app, &report.advice, cx),
                    _ => div().h(px(ROW)).into_any_element(),
                }
            },
            cx,
        );
        v_flex()
            .flex_1()
            .min_h_0()
            .child(headings)
            .child(rows)
            .into_any_element()
    }

    fn render_app(
        &self,
        index: usize,
        app: &Application,
        advice: &[Advice],
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let worst = worst(advice, app).map(|advice| advice.level);
        let count = advice
            .iter()
            .filter(|advice| advice.subject.is(app))
            .count();
        let color = match worst {
            Some(Level::Error) => Color::Error,
            _ if !app.is_healthy() => Color::Warning,
            _ if app.kind.is_service() && app.desired == 0 => Color::Muted,
            _ => Color::Success,
        };
        let used = app.used();
        let requested = app.requested();
        self.row(("cluster-app", index), Selection::App(subject_of(app)), cx)
            .child(Indicator::dot().color(color))
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .child(
                        h_flex()
                            .gap_2()
                            .min_w_0()
                            .child(small(app.name.clone()).truncate())
                            .when(count > 0, |row| {
                                row.child(
                                    muted(match count {
                                        1 => "1 suggestion".to_string(),
                                        count => format!("{count} suggestions"),
                                    })
                                    .color(worst.map_or(Color::Muted, level_color)),
                                )
                            }),
                    )
                    .child(muted(format!("{} · {}", app.namespace, app_detail(app))).truncate()),
            )
            .child(amount_cell(
                used.map(|used| used.cpu),
                requested.cpu,
                cpu_text,
                cx,
            ))
            .child(amount_cell(
                used.map(|used| used.memory),
                requested.memory,
                memory_text,
                cx,
            ))
            .into_any_element()
    }

    fn render_nodes_list(&self, report: &ClusterReport, cx: &mut Context<Self>) -> AnyElement {
        let nodes = report.cluster.nodes.clone();
        if nodes.is_empty() {
            return Self::render_message("Your account cannot read the nodes", Color::Muted);
        }
        self.render_rows(
            nodes.len(),
            move |this, index, cx| {
                let node = &nodes[index];
                let used = node.used;
                this.row(
                    ("cluster-node", index),
                    Selection::Node(node.name.clone()),
                    cx,
                )
                .child(Indicator::dot().color(node_color(node)))
                .child(
                    v_flex()
                        .flex_1()
                        .min_w_0()
                        .child(small(node.name.clone()).truncate())
                        .child(muted(node_detail(node)).truncate()),
                )
                .child(node_cell(
                    used.map(|used| used.cpu),
                    node.requested.cpu,
                    node.allocatable.cpu,
                    cpu_text,
                    cx,
                ))
                .child(node_cell(
                    used.map(|used| used.memory),
                    node.requested.memory,
                    node.allocatable.memory,
                    memory_text,
                    cx,
                ))
                .into_any_element()
            },
            cx,
        )
    }

    fn render_message(text: impl Into<SharedString>, color: Color) -> AnyElement {
        v_flex()
            .flex_1()
            .items_center()
            .justify_center()
            .p_4()
            .child(small(text).color(color))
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

    fn agent_button(label: String, advice: Vec<Advice>, cx: &mut Context<Self>) -> AnyElement {
        Self::action_button(
            "cluster-agent",
            label,
            IconName::ZedAssistant,
            move |this, window, cx| {
                let advice: Vec<&Advice> = advice.iter().collect();
                this.ask_agent(&advice, window, cx)
            },
            cx,
        )
    }

    fn declaration_button(subject: &Subject, cx: &mut Context<Self>) -> Option<AnyElement> {
        if matches!(subject, Subject::Node(_)) {
            return None;
        }
        let subject = subject.clone();
        Some(Self::action_button(
            "cluster-declaration",
            "Open its manifest",
            IconName::FileCode,
            move |this, window, cx| this.open_declaration(subject.clone(), window, cx),
            cx,
        ))
    }

    fn terminal_button(
        id: &'static str,
        label: &'static str,
        command: String,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        Self::action_button(
            id,
            label,
            IconName::Terminal,
            move |this, window, cx| this.terminal(command.clone(), window, cx),
            cx,
        )
    }

    fn render_side(&self, report: &ClusterReport, cx: &mut Context<Self>) -> AnyElement {
        let content = match &self.selected {
            Some(Selection::Advice { subject, title }) => report
                .advice
                .iter()
                .find(|advice| advice.subject == *subject && advice.title == *title)
                .map(|advice| self.render_advice(report, advice, cx)),
            Some(Selection::App(subject)) => report
                .cluster
                .apps
                .iter()
                .find(|app| subject.is(app))
                .map(|app| self.render_app_details(report, app, cx)),
            Some(Selection::Node(name)) => report
                .cluster
                .nodes
                .iter()
                .find(|node| node.name == *name)
                .map(|node| self.render_node_details(report, node, cx)),
            None => None,
        };
        v_flex()
            .id("cluster-side")
            .w(px(340.))
            .flex_none()
            .h_full()
            .min_h_0()
            .overflow_y_scroll()
            .p_3()
            .gap_2()
            .border_l_1()
            .border_color(cx.theme().colors().border)
            .children(content.unwrap_or_else(|| self.render_overview(report, cx)))
            .when_some(self.status.clone(), |side, (status, color)| {
                side.child(muted(status).color(color))
            })
            .into_any_element()
    }

    fn render_overview(&self, report: &ClusterReport, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let cluster = &report.cluster;
        let count = |level: Level| {
            self.shown_advice(report)
                .filter(|advice| advice.level == level)
                .count()
        };
        let (errors, warnings, tips) = (
            count(Level::Error),
            count(Level::Warning),
            count(Level::Tip),
        );
        let nodes = if cluster.nodes.is_empty() {
            String::new()
        } else {
            let ready = cluster.nodes.iter().filter(|node| node.ready).count();
            format!("{ready} of {} nodes ready · ", cluster.nodes.len())
        };
        let healthy = cluster.apps.iter().filter(|app| app.is_healthy()).count();
        let pods: usize = cluster.apps.iter().map(|app| app.running().count()).sum();
        let urgent: Vec<Advice> = self
            .shown_advice(report)
            .filter(|advice| advice.level == Level::Error)
            .cloned()
            .collect();
        let tint = |count: usize, color: Color| if count > 0 { color } else { Color::Muted };
        let mut parts = vec![
            small("Overview").into_any_element(),
            small(format!("{errors} broken"))
                .color(tint(errors, Color::Error))
                .into_any_element(),
            small(format!("{warnings} to fix"))
                .color(tint(warnings, Color::Warning))
                .into_any_element(),
            small(format!("{tips} worth a look"))
                .color(tint(tips, Color::Accent))
                .into_any_element(),
            muted(format!(
                "{nodes}{healthy} of {} applications healthy · {pods} pods",
                cluster.apps.len()
            ))
            .into_any_element(),
        ];
        if let Some(missing) = Self::missing(cluster) {
            parts.push(
                muted(format!("Incomplete: {missing}."))
                    .color(Color::Warning)
                    .into_any_element(),
            );
        }
        parts.push(
            muted("Click a line for its reason and its actions. Nothing here changes the cluster.")
                .into_any_element(),
        );
        if urgent.len() > 1 {
            let label = format!("Send the {} broken ones to the agent", urgent.len());
            parts.push(Self::agent_button(label, urgent, cx));
        }
        parts
    }

    fn render_advice(
        &self,
        report: &ClusterReport,
        advice: &Advice,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let mut parts = vec![
            h_flex()
                .gap_1()
                .child(
                    Icon::new(topic_icon(advice.topic))
                        .size(IconSize::Small)
                        .color(level_color(advice.level)),
                )
                .child(Label::new(advice.title.clone()))
                .into_any_element(),
            muted(format!(
                "{} · {}",
                advice.subject.title(),
                advice.subject.detail()
            ))
            .into_any_element(),
            small(advice.why.clone()).into_any_element(),
            muted("What to do").into_any_element(),
            small(advice.fix.replace('`', "")).into_any_element(),
        ];
        let mut actions = vec![Self::agent_button(
            "Fix with the agent".into(),
            vec![advice.clone()],
            cx,
        )];
        actions.extend(Self::declaration_button(&advice.subject, cx));
        let app = report
            .cluster
            .apps
            .iter()
            .find(|app| advice.subject.is(app));
        if let Some(app) = app {
            actions.extend(self.app_commands(&report.cluster.context, app, cx));
            let subject = advice.subject.clone();
            actions.push(Self::action_button(
                "cluster-open-app",
                "See its resources",
                IconName::Server,
                move |this, _, cx| {
                    this.section = Section::Apps;
                    this.selected = Some(Selection::App(subject.clone()));
                    cx.notify();
                },
                cx,
            ));
        }
        parts.push(v_flex().pt_2().gap_1().children(actions).into_any_element());
        parts
    }

    fn app_commands(
        &self,
        context: &str,
        app: &Application,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let kubectl = format!(
            "kubectl --context {} --namespace {}",
            shell_quote(context),
            shell_quote(&app.namespace)
        );
        let target = shell_quote(&app.target());
        let mut commands = Vec::new();
        // A scheduled job has no pod of its own to read.
        if !app.pods.is_empty() && app.kind.is_service() {
            let logs = format!("{kubectl} logs --follow --tail 200 {target}");
            commands.push(Self::terminal_button("cluster-logs", "Logs", logs, cx));
            if app.restarts() > 0 {
                let logs = format!("{kubectl} logs --previous --tail 200 {target}");
                commands.push(Self::terminal_button(
                    "cluster-previous-logs",
                    "Logs before the last restart",
                    logs,
                    cx,
                ));
            }
        }
        let describe = format!("{kubectl} describe {target}");
        commands.push(Self::terminal_button(
            "cluster-describe",
            "Describe",
            describe,
            cx,
        ));
        commands
    }

    fn render_app_details(
        &self,
        report: &ClusterReport,
        app: &Application,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let limits = app
            .running()
            .flat_map(|pod| &pod.containers)
            .try_fold(0, |total, container| Some(total + container.limits.memory?));
        let mut facts = vec![
            amount_line(
                "CPU",
                app.used().map(|used| used.cpu),
                app.requested().cpu,
                cpu_text,
            ),
            amount_line(
                "Memory",
                app.used().map(|used| used.memory),
                app.requested().memory,
                memory_text,
            ),
        ];
        if let Some(limit) = limits.filter(|limit| *limit > 0) {
            facts.push(format!(
                "Memory limit: {} for all its pods",
                memory_text(limit)
            ));
        }
        if let Some(scaler) = app.scaler {
            facts.push(format!(
                "Autoscaler: {} replicas now, {} at most",
                scaler.current, scaler.max
            ));
        }
        if let Some(release) = &app.release {
            facts.push(format!("Installed by the Helm release {release}"));
        }
        let mut parts = vec![
            Label::new(app.name.clone()).into_any_element(),
            muted(format!("{} · {}", app.namespace, app_detail(app))).into_any_element(),
        ];
        parts.extend(facts.into_iter().map(|fact| small(fact).into_any_element()));
        let own: Vec<Advice> = report
            .advice
            .iter()
            .filter(|advice| advice.subject.is(app))
            .cloned()
            .collect();
        if !own.is_empty() {
            parts.push(muted("Suggestions").into_any_element());
        }
        for (index, advice) in own.iter().enumerate() {
            let selection = Selection::Advice {
                subject: advice.subject.clone(),
                title: advice.title.clone(),
            };
            parts.push(
                Button::new(("cluster-own-advice", index), advice.title.clone())
                    .label_size(LabelSize::Small)
                    .color(level_color(advice.level))
                    .start_icon(Icon::new(topic_icon(advice.topic)).size(IconSize::XSmall))
                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        this.selected = Some(selection.clone());
                        cx.notify();
                    }))
                    .into_any_element(),
            );
        }
        if !app.pods.is_empty() {
            parts.push(muted("Pods").into_any_element());
            parts.extend(render_pods(app.pods.iter(), false));
        }
        let mut actions = Vec::new();
        if !own.is_empty() {
            actions.push(Self::agent_button("Improve with the agent".into(), own, cx));
        }
        actions.extend(Self::declaration_button(&subject_of(app), cx));
        actions.extend(self.app_commands(&report.cluster.context, app, cx));
        parts.push(v_flex().pt_2().gap_1().children(actions).into_any_element());
        parts
    }

    fn render_node_details(
        &self,
        report: &ClusterReport,
        node: &Node,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let mut parts = vec![
            Label::new(node.name.clone()).into_any_element(),
            muted(node_detail(node)).into_any_element(),
        ];
        for (label, used, reserved, total, text) in [
            (
                "CPU",
                node.used.map(|used| used.cpu),
                node.requested.cpu,
                node.allocatable.cpu,
                cpu_text as fn(u64) -> String,
            ),
            (
                "Memory",
                node.used.map(|used| used.memory),
                node.requested.memory,
                node.allocatable.memory,
                memory_text,
            ),
        ] {
            let used = used.map_or("use unknown".to_string(), |used| {
                format!("{} used", text(used))
            });
            parts.push(
                small(format!(
                    "{label}: {used}, {} reserved, {} in all",
                    text(reserved),
                    text(total)
                ))
                .into_any_element(),
            );
        }
        let own: Vec<Advice> = report
            .advice
            .iter()
            .filter(|advice| advice.subject == Subject::Node(node.name.clone()))
            .cloned()
            .collect();
        for advice in &own {
            parts.push(
                small(format!("{}. {}", advice.title, advice.why))
                    .color(level_color(advice.level))
                    .into_any_element(),
            );
        }
        let mut pods: Vec<&Pod> = report
            .cluster
            .apps
            .iter()
            .flat_map(Application::running)
            .filter(|pod| pod.node == node.name)
            .collect();
        pods.sort_by_key(|pod| std::cmp::Reverse(pod.used.unwrap_or(pod.requested).memory));
        parts.push(muted("Its pods, by memory").into_any_element());
        parts.extend(render_pods(pods.into_iter(), true));
        let describe = format!(
            "kubectl --context {} describe node {}",
            shell_quote(&report.cluster.context),
            shell_quote(&node.name)
        );
        let mut actions = Vec::new();
        if !own.is_empty() {
            actions.push(Self::agent_button("Ask the agent".into(), own, cx));
        }
        actions.push(Self::terminal_button(
            "cluster-describe-node",
            "Describe",
            describe,
            cx,
        ));
        parts.push(v_flex().pt_2().gap_1().children(actions).into_any_element());
        parts
    }
}

fn app_detail(app: &Application) -> String {
    let state = match (app.kind.is_service(), app.job_failure.is_some()) {
        (false, true) => "last run failed".to_string(),
        (false, false) => "runs on its own schedule".to_string(),
        (true, _) => format!("{}/{} ready", app.ready, app.desired),
    };
    let restarts = match app.restarts() {
        0 => String::new(),
        1 => " · 1 restart".to_string(),
        count => format!(" · {count} restarts"),
    };
    format!("{} · {state}{restarts}", app.kind.label())
}

fn node_color(node: &Node) -> Color {
    if !node.ready || !node.pressures.is_empty() {
        Color::Error
    } else if node.cordoned {
        Color::Warning
    } else {
        Color::Success
    }
}

fn node_detail(node: &Node) -> String {
    let mut parts = Vec::new();
    if !node.roles.is_empty() {
        parts.push(node.roles.join(", "));
    }
    if !node.ready {
        parts.push("not ready".into());
    }
    if node.cordoned {
        parts.push("closed to new pods".into());
    }
    parts.push(format!("{} of {} pods", node.pods, node.pod_capacity));
    parts.push(node.version.clone());
    parts.join(" · ")
}

fn amount_line(label: &str, used: Option<u64>, reserved: u64, text: fn(u64) -> String) -> String {
    let used = used.map_or("use unknown".to_string(), |used| {
        format!("{} used", text(used))
    });
    let reserved = match reserved {
        0 => "nothing reserved".to_string(),
        reserved => format!("{} reserved", text(reserved)),
    };
    format!("{label}: {used}, {reserved}")
}

/// Out of what the application reserves, so that a full bar means a request that fits its use.
fn amount_cell(
    used: Option<u64>,
    reserved: u64,
    text: fn(u64) -> String,
    cx: &App,
) -> impl IntoElement + use<> {
    let color = match percent(used.unwrap_or_default(), reserved) {
        Some(101..) => cx.theme().status().warning,
        _ => cx.theme().status().info,
    };
    let total = reserved.max(used.unwrap_or_default());
    v_flex()
        .w(px(180.))
        .flex_none()
        .gap_1()
        .child(muted(amounts_text(used, reserved, text)).truncate())
        .child(bar(used, reserved, total, color, cx).w_full())
}

fn node_cell(
    used: Option<u64>,
    reserved: u64,
    total: u64,
    text: fn(u64) -> String,
    cx: &App,
) -> impl IntoElement + use<> {
    let share = |amount: u64| percent(amount, total).unwrap_or_default();
    let label = match used {
        Some(used) => format!(
            "{}% used, {}% reserved of {}",
            share(used),
            share(reserved),
            text(total)
        ),
        None => format!("{}% reserved of {}", share(reserved), text(total)),
    };
    let color = load_color(percent(used.unwrap_or(reserved), total), cx);
    v_flex()
        .w(px(220.))
        .flex_none()
        .gap_1()
        .child(muted(label).truncate())
        .child(bar(used, reserved, total, color, cx).w_full())
}

fn render_pods<'a>(pods: impl Iterator<Item = &'a Pod>, on_a_node: bool) -> Vec<AnyElement> {
    let pods: Vec<&Pod> = pods.collect();
    let mut rows: Vec<AnyElement> = pods
        .iter()
        .take(PODS_SHOWN)
        .map(|pod| {
            let color = match cluster_advice::pod_level(pod) {
                Some(level) => level_color(level),
                None if pod.finished => Color::Muted,
                None => Color::Success,
            };
            let mut detail = vec![pod.state.clone()];
            if !on_a_node && !pod.node.is_empty() {
                detail.push(pod.node.clone());
            }
            if let Some(used) = pod.used {
                detail.push(format!(
                    "{}, {}",
                    cpu_text(used.cpu),
                    memory_text(used.memory)
                ));
            }
            if pod.restarts > 0 {
                detail.push(format!("{} restarts", pod.restarts));
            }
            h_flex()
                .gap_2()
                .child(Indicator::dot().color(color))
                .child(
                    v_flex()
                        .min_w_0()
                        .child(small(pod.name.clone()).truncate())
                        .child(muted(detail.join(" · ")).truncate()),
                )
                .into_any_element()
        })
        .collect();
    if pods.len() > PODS_SHOWN {
        let hidden = &pods[PODS_SHOWN..];
        let used = hidden
            .iter()
            .map(|pod| pod.used)
            .collect::<Option<Vec<Amounts>>>()
            .map(|used| sum(used.into_iter()));
        let used = used.map_or(String::new(), |used| {
            format!(", {} in all", memory_text(used.memory))
        });
        rows.push(muted(format!("and {} more{used}", hidden.len())).into_any_element());
    }
    rows
}

impl Render for ClusterModal {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let viewport = window.viewport_size();
        let body = match self.report.clone() {
            None => {
                let state = self.state.read(cx);
                match (&state.cluster_error, state.reading_cluster) {
                    (Some(error), _) => Self::render_message(error.clone(), Color::Error),
                    (None, true) => Self::render_message("Reading the cluster…", Color::Muted),
                    (None, false) => Self::render_message(
                        "No cluster to read: check the current kubectl context.",
                        Color::Muted,
                    ),
                }
            }
            Some(report) => {
                let list = match self.section {
                    Section::Advice => self.render_advice_list(&report, cx),
                    Section::Apps => self.render_apps_list(&report, cx),
                    Section::Nodes => self.render_nodes_list(&report, cx),
                };
                v_flex()
                    .flex_1()
                    .min_h_0()
                    .child(self.render_summary(&report, cx))
                    .child(
                        h_flex()
                            .flex_1()
                            .min_h_0()
                            .items_start()
                            .child(v_flex().flex_1().min_w_0().h_full().child(list))
                            .child(self.render_side(&report, cx)),
                    )
                    .into_any_element()
            }
        };
        v_flex()
            .key_context("AtelierCluster")
            .track_focus(&self.focus_handle)
            .on_action(cx.listener(Self::cancel))
            .on_action(cx.listener(Self::select_next))
            .on_action(cx.listener(Self::select_previous))
            .elevation_3(cx)
            .w(viewport.width * 0.94)
            .h(viewport.height * 0.9)
            .overflow_hidden()
            .child(self.render_header(cx))
            .child(body)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cluster::tests::shop;
    use fs::FakeFs;
    use gpui::{TestAppContext, VisualTestContext};
    use project::Project;
    use settings::SettingsStore;

    async fn open(
        limited: bool,
        cx: &mut TestAppContext,
    ) -> (Entity<ClusterModal>, &mut VisualTestContext) {
        cx.update(|cx| {
            let settings = SettingsStore::test(cx);
            cx.set_global(settings);
            theme_settings::init(theme::LoadThemes::JustBase, cx);
        });
        let project = Project::test(FakeFs::new(cx.executor()), [], cx).await;
        let state = cx.new(|cx| {
            let mut state = DevOpsState::new(project, cx);
            let cluster = shop(limited);
            let now = chrono::DateTime::parse_from_rfc3339("2026-12-24T12:00:00Z")
                .expect("a valid date")
                .to_utc();
            let advice = cluster_advice::advise(&cluster, now);
            state.cluster = Some(Arc::new(ClusterReport { cluster, advice }));
            state
        });
        cx.add_window_view(|_, cx| {
            ClusterModal::new(WeakEntity::new_invalid(), state, "/shop".into(), cx)
        })
    }

    #[gpui::test]
    async fn draws_every_line_and_its_details(cx: &mut TestAppContext) {
        let (modal, cx) = open(false, cx).await;
        for section in Section::ALL {
            modal.update(cx, |modal, cx| {
                modal.system = true;
                modal.show(section, cx)
            });
            cx.run_until_parked();
            let mut seen = Vec::new();
            loop {
                modal.update(cx, |modal, cx| modal.select_by(1, cx));
                cx.run_until_parked();
                let selected = modal.read_with(cx, |modal, _| modal.selected.clone());
                if selected.is_none() || seen.last() == selected.as_ref() {
                    break;
                }
                seen.extend(selected);
            }
            let expected = modal.read_with(cx, |modal, _| {
                let report = modal.report.as_ref().expect("the cluster is read");
                match section {
                    Section::Advice => report.advice.len(),
                    Section::Apps => report.cluster.apps.len(),
                    Section::Nodes => report.cluster.nodes.len(),
                }
            });
            assert_eq!(seen.len(), expected, "{}", section.label());
        }
    }

    #[gpui::test]
    async fn filters_and_sorts(cx: &mut TestAppContext) {
        let (modal, cx) = open(false, cx).await;
        modal.update(cx, |modal, _| {
            let report = modal.report.clone().expect("the cluster is read");
            let names = |modal: &ClusterModal| -> Vec<String> {
                modal
                    .shown_apps(&report.cluster)
                    .iter()
                    .map(|app| app.name.clone())
                    .collect()
            };
            assert_eq!(
                names(modal),
                ["db", "payments", "report", "search-a", "web"]
            );
            // Without a measure, what is reserved takes its place.
            modal.sort = Sort::Memory;
            assert_eq!(names(modal)[..2], ["search-a", "db"]);
            modal.sort = Sort::Name;
            modal.namespace = Some("kube-system".into());
            assert_eq!(names(modal), ["etcd-cp"]);

            modal.namespace = Some("shop".into());
            modal.topic = Some(Topic::Waste);
            assert!(modal.shown_advice(&report).count() > 0);
            assert!(modal.shown_advice(&report).all(|advice| {
                advice.topic == Topic::Waste && advice.subject.namespace() == Some("shop")
            }));
        });
    }

    #[gpui::test]
    async fn says_what_is_missing(cx: &mut TestAppContext) {
        let (modal, cx) = open(true, cx).await;
        cx.run_until_parked();
        let missing = modal.read_with(cx, |modal, _| {
            ClusterModal::missing(&modal.report.as_ref().expect("the cluster is read").cluster)
        });
        assert_eq!(
            missing.as_deref(),
            Some(
                "your account only reads the namespace shop · not readable: nodes, policies · \
                 metrics-server gives no answer, so the real use is unknown"
            )
        );
    }

    #[test]
    fn writes_the_amounts_of_a_cell() {
        assert_eq!(amounts_text(Some(60), 1000, cpu_text), "60m of 1 CPU");
        assert_eq!(amounts_text(Some(60), 0, cpu_text), "60m used");
        assert_eq!(amounts_text(None, 1000, cpu_text), "1 CPU reserved");
    }
}
