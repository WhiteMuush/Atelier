//! The agent sessions window: one zone per open project, one card per session, with what each
//! agent is doing now. A session that left the agent panel keeps its card and opens again.

use std::time::Duration;

use acp_thread::{
    AcpThread, AgentThreadEntry, AssistantMessageChunk, ThreadStatus, ToolCallStatus,
};
use agent_ui::{
    Agent, AgentPanel, AgentThreadSource, ConversationView, ThreadId,
    thread_metadata_store::{ThreadMetadata, ThreadMetadataStore},
};
use chrono::Utc;
use gpui::{
    ClickEvent, DismissEvent, Entity, EventEmitter, FocusHandle, Focusable, ScrollHandle,
    Subscription, Task, WeakEntity,
};
use project::AgentServerStore;
use ui::{LoadingLabel, Tooltip, prelude::*};
use util::ResultExt as _;
use workspace::{ModalView, Workspace};

use crate::agent_map::{self, Card, State};

/// Streaming sends an event per word: the window follows at a readable pace.
const REFRESH_DELAY: Duration = Duration::from_millis(150);
/// The ages on the cards move on even when nothing happens.
const AGE_INTERVAL: Duration = Duration::from_secs(30);
/// Closed sessions shown in a project before "Show all".
const CLOSED_SHOWN: usize = 6;
/// Entries of the conversation shown beside the cards.
const DETAIL_ENTRIES: usize = 12;

struct Zone {
    workspace: WeakEntity<Workspace>,
    name: SharedString,
    cards: Vec<Card>,
}

struct Line {
    speaker: &'static str,
    text: SharedString,
}

pub struct AgentMapModal {
    workspace: WeakEntity<Workspace>,
    zones: Vec<Zone>,
    selected: Option<ThreadId>,
    /// The end of the selected conversation, empty when it is not loaded.
    detail: Vec<Line>,
    show_all: bool,
    loaded: bool,
    scroll: ScrollHandle,
    focus_handle: FocusHandle,
    refresh_task: Option<Task<()>>,
    _age_task: Task<()>,
    subscriptions: Vec<Subscription>,
}

impl EventEmitter<DismissEvent> for AgentMapModal {}
impl ModalView for AgentMapModal {
    fn fade_out_background(&self) -> bool {
        true
    }
}

impl Focusable for AgentMapModal {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

/// What the session is at: its last tool call, or the start of its last answer.
fn activity(thread: &AcpThread, cx: &App) -> Option<SharedString> {
    thread.entries().iter().rev().find_map(|entry| match entry {
        AgentThreadEntry::ToolCall(call) => agent_map::first_line(call.label.read(cx).source()),
        AgentThreadEntry::AssistantMessage(message) => {
            message.chunks.iter().rev().find_map(|chunk| match chunk {
                AssistantMessageChunk::Message { block, .. } => {
                    agent_map::first_line(&block.to_markdown(cx))
                }
                AssistantMessageChunk::Thought { .. } => None,
            })
        }
        _ => None,
    })
}

fn lines(thread: &AcpThread, cx: &App) -> Vec<Line> {
    let mut lines: Vec<Line> = thread
        .entries()
        .iter()
        .rev()
        .filter_map(|entry| {
            let (speaker, text) = match entry {
                AgentThreadEntry::UserMessage(message) => (
                    "You",
                    agent_map::first_line(&message.content.to_markdown(cx)),
                ),
                AgentThreadEntry::ToolCall(call) => (
                    match call.status() {
                        ToolCallStatus::Failed => "Failed",
                        ToolCallStatus::WaitingForConfirmation => "Asks to run",
                        ToolCallStatus::Pending | ToolCallStatus::InProgress => "Running",
                        _ => "Ran",
                    },
                    agent_map::first_line(call.label.read(cx).source()),
                ),
                AgentThreadEntry::AssistantMessage(message) => (
                    "Agent",
                    message.chunks.iter().find_map(|chunk| match chunk {
                        AssistantMessageChunk::Message { block, .. } => {
                            let text = block.to_markdown(cx).trim().to_string();
                            (!text.is_empty()).then(|| SharedString::from(text))
                        }
                        AssistantMessageChunk::Thought { .. } => None,
                    }),
                ),
                _ => return None,
            };
            Some(Line {
                speaker,
                text: text?,
            })
        })
        .take(DETAIL_ENTRIES)
        .collect();
    lines.reverse();
    lines
}

fn agent_name(agent: &Agent, agents: &Entity<AgentServerStore>, cx: &App) -> SharedString {
    agents
        .read(cx)
        .agent_display_name(&agent.id())
        .unwrap_or_else(|| agent.label())
}

fn live_card(
    view: &Entity<ConversationView>,
    agents: &Entity<AgentServerStore>,
    cx: &App,
) -> Option<(Card, Entity<AcpThread>)> {
    let conversation = view.read(cx);
    let thread_view = conversation.root_thread_view()?;
    let thread_view = thread_view.read(cx);
    let entity = thread_view.thread.clone();
    let thread = entity.read(cx);
    if thread.entries().is_empty() {
        return None;
    }
    // The same rules as the sidebar, so both always agree.
    let state = if conversation.root_thread_is_waiting_for_input(cx) {
        State::Waiting
    } else if thread.had_error() {
        State::Failed
    } else if thread.status() == ThreadStatus::Generating {
        State::Working
    } else {
        State::Done
    };
    let diff = thread.action_log().read(cx).diff_stats(cx);
    let card = Card {
        thread_id: conversation.parent_id(),
        agent: agent_name(conversation.agent_key(), agents, cx),
        icon: thread_view.agent_icon,
        logo: thread_view.agent_icon_from_external_svg.clone(),
        title: thread.title().unwrap_or_else(|| "Untitled session".into()),
        state,
        activity: activity(thread, cx),
        at: None,
        added: diff.lines_added,
        removed: diff.lines_removed,
    };
    Some((card, entity))
}

impl AgentMapModal {
    pub fn new(workspace: WeakEntity<Workspace>, cx: &mut Context<Self>) -> Self {
        let age_task = cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(AGE_INTERVAL).await;
                if this.update(cx, |_, cx| cx.notify()).is_err() {
                    break;
                }
            }
        });
        let mut this = Self {
            workspace,
            zones: Vec::new(),
            selected: None,
            detail: Vec::new(),
            show_all: false,
            loaded: false,
            scroll: ScrollHandle::new(),
            focus_handle: cx.focus_handle(),
            refresh_task: None,
            _age_task: age_task,
            subscriptions: Vec::new(),
        };
        // The workspace is being updated while it opens this window: read it just after.
        this.refresh_after(Duration::ZERO, cx);
        this
    }

    fn refresh_after(&mut self, delay: Duration, cx: &mut Context<Self>) {
        if self.refresh_task.is_some() {
            return;
        }
        self.refresh_task = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(delay).await;
            this.update(cx, |this, cx| {
                this.refresh_task = None;
                this.refresh(cx);
            })
            .log_err();
        }));
    }

    fn refresh(&mut self, cx: &mut Context<Self>) {
        let Some(current) = self.workspace.upgrade() else {
            return;
        };
        let multi_workspace = current
            .read(cx)
            .multi_workspace()
            .and_then(|multi_workspace| multi_workspace.upgrade());
        let workspaces: Vec<Entity<Workspace>> = match &multi_workspace {
            Some(multi_workspace) => multi_workspace.read(cx).workspaces().cloned().collect(),
            None => vec![current],
        };
        let mut subscriptions = Vec::new();
        if let Some(multi_workspace) = &multi_workspace {
            subscriptions.push(cx.observe(multi_workspace, |this, _, cx| {
                this.refresh_after(REFRESH_DELAY, cx)
            }));
        }
        let store = ThreadMetadataStore::try_global(cx);
        if let Some(store) = &store {
            subscriptions
                .push(cx.observe(store, |this, _, cx| this.refresh_after(REFRESH_DELAY, cx)));
        }

        let mut detail = Vec::new();
        let mut zones = Vec::new();
        for workspace in workspaces {
            let project = workspace.read(cx).project().clone();
            let agents = project.read(cx).agent_server_store().clone();
            let mut cards = Vec::new();
            let mut threads = Vec::new();
            let panel = workspace.read(cx).panel::<AgentPanel>(cx);
            if let Some(panel) = &panel {
                for view in panel.read(cx).conversation_views() {
                    if let Some((card, thread)) = live_card(&view, &agents, cx) {
                        if self.selected == Some(card.thread_id) {
                            detail = lines(thread.read(cx), cx);
                        }
                        cards.push(card);
                        threads.push(thread);
                    }
                }
                subscriptions
                    .push(cx.observe(panel, |this, _, cx| this.refresh_after(REFRESH_DELAY, cx)));
            }
            for thread in &threads {
                subscriptions.push(cx.subscribe(
                    thread,
                    |this, _, _: &acp_thread::AcpThreadEvent, cx| {
                        this.refresh_after(REFRESH_DELAY, cx)
                    },
                ));
            }

            let roots = workspace.read(cx).root_paths(cx);
            let of_project = |metadata: &ThreadMetadata| {
                let paths = metadata.folder_paths().paths();
                paths.len() == roots.len()
                    && paths
                        .iter()
                        .all(|path| roots.iter().any(|root| root.as_ref() == path.as_path()))
            };
            if let Some(store) = &store {
                for metadata in store.read(cx).entries() {
                    let at = metadata.interacted_at.unwrap_or(metadata.updated_at);
                    if let Some(card) = cards
                        .iter_mut()
                        .find(|card| card.thread_id == metadata.thread_id)
                    {
                        // A name the user gave wins over the one the agent chose.
                        card.title = metadata.display_title();
                        card.at = Some(at);
                    } else if !metadata.archived
                        && !metadata.is_draft()
                        && metadata.remote_connection.is_none()
                        && !roots.is_empty()
                        && of_project(metadata)
                    {
                        let agent = Agent::from(metadata.agent_id.clone());
                        cards.push(Card {
                            thread_id: metadata.thread_id,
                            icon: match agent {
                                Agent::Custom { .. } => IconName::Terminal,
                                _ => IconName::ZedAgent,
                            },
                            agent: agent_name(&agent, &agents, cx),
                            logo: agents.read(cx).agent_icon(&metadata.agent_id),
                            title: metadata.display_title(),
                            state: State::Closed,
                            activity: None,
                            at: Some(at),
                            added: 0,
                            removed: 0,
                        });
                    }
                }
            }
            agent_map::sort(&mut cards);
            let name = roots
                .iter()
                .filter_map(|root| Some(root.file_name()?.to_string_lossy().into_owned()))
                .collect::<Vec<_>>()
                .join(", ");
            zones.push(Zone {
                workspace: workspace.downgrade(),
                name: if name.is_empty() {
                    "No project".into()
                } else {
                    name.into()
                },
                cards,
            });
        }
        self.zones = zones;
        self.detail = detail;
        self.subscriptions = subscriptions;
        self.loaded = true;
        cx.notify();
    }

    fn shown_cards<'a>(&self, zone: &'a Zone) -> Vec<&'a Card> {
        let mut closed = 0;
        zone.cards
            .iter()
            .filter(|card| {
                if card.state == State::Closed {
                    closed += 1;
                }
                self.show_all || card.state != State::Closed || closed <= CLOSED_SHOWN
            })
            .collect()
    }

    fn card(&self, thread_id: ThreadId) -> Option<(&Zone, &Card)> {
        self.zones.iter().find_map(|zone| {
            let card = zone.cards.iter().find(|card| card.thread_id == thread_id)?;
            Some((zone, card))
        })
    }

    fn select(&mut self, thread_id: ThreadId, cx: &mut Context<Self>) {
        self.selected = Some(thread_id);
        self.refresh(cx);
    }

    fn select_by(&mut self, step: isize, cx: &mut Context<Self>) {
        let ids: Vec<ThreadId> = self
            .zones
            .iter()
            .flat_map(|zone| self.shown_cards(zone))
            .map(|card| card.thread_id)
            .collect();
        if ids.is_empty() {
            return;
        }
        let current = ids.iter().position(|id| Some(*id) == self.selected);
        let next = match current {
            Some(index) => (index as isize + step).rem_euclid(ids.len() as isize) as usize,
            None => 0,
        };
        if let Some(id) = ids.get(next) {
            self.select(*id, cx);
        }
    }

    fn cancel(&mut self, _: &menu::Cancel, _: &mut Window, cx: &mut Context<Self>) {
        cx.emit(DismissEvent);
    }

    fn confirm(&mut self, _: &menu::Confirm, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(thread_id) = self.selected {
            self.open(thread_id, window, cx);
        }
    }

    /// Shows the session in the agent panel of its project, loading it again if needed.
    fn open(&mut self, thread_id: ThreadId, window: &mut Window, cx: &mut Context<Self>) {
        let Some((zone, _)) = self.card(thread_id) else {
            return;
        };
        let metadata = ThreadMetadataStore::try_global(cx)
            .and_then(|store| store.read(cx).entry(thread_id).cloned());
        let Some(metadata) = metadata else {
            return;
        };
        self.in_panel(
            zone.workspace.clone(),
            move |panel, window, cx| {
                panel.load_agent_thread(
                    Agent::from(metadata.agent_id.clone()),
                    metadata.thread_id,
                    Some(metadata.folder_paths().clone()),
                    metadata.title.clone(),
                    true,
                    AgentThreadSource::Sidebar,
                    window,
                    cx,
                )
            },
            window,
            cx,
        );
    }

    /// Closes the window, then acts on the agent panel of `workspace` once it is in front.
    fn in_panel(
        &self,
        workspace: WeakEntity<Workspace>,
        act: impl FnOnce(&mut AgentPanel, &mut Window, &mut Context<AgentPanel>) + 'static,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        cx.emit(DismissEvent);
        window.defer(cx, move |window, cx| {
            let Some(workspace) = workspace.upgrade() else {
                return;
            };
            let multi_workspace = workspace
                .read(cx)
                .multi_workspace()
                .and_then(|multi_workspace| multi_workspace.upgrade());
            if let Some(multi_workspace) = multi_workspace {
                multi_workspace.update(cx, |multi_workspace, cx| {
                    multi_workspace.activate(workspace.clone(), None, window, cx)
                });
            }
            let panel = workspace.update(cx, |workspace, cx| {
                workspace.focus_panel::<AgentPanel>(window, cx)
            });
            if let Some(panel) = panel {
                panel.update(cx, |panel, cx| act(panel, window, cx));
            }
        });
    }

    fn render_logo(card: &Card) -> Icon {
        match &card.logo {
            Some(logo) => Icon::from_external_svg(logo.clone()),
            None => Icon::new(card.icon),
        }
        .size(IconSize::Small)
        .color(if card.state == State::Closed {
            Color::Muted
        } else {
            Color::Default
        })
    }

    fn render_card(&self, card: &Card, cx: &mut Context<Self>) -> AnyElement {
        let colors = cx.theme().colors();
        let status = cx.theme().status();
        let thread_id = card.thread_id;
        let selected = self.selected == Some(thread_id);
        let id = thread_id.to_key_string();
        let border = match card.state {
            _ if selected => status.info,
            State::Waiting => status.warning,
            State::Failed => status.error,
            _ => colors.border,
        };
        let color = match card.state {
            State::Waiting => Color::Warning,
            State::Failed => Color::Error,
            State::Working => Color::Accent,
            State::Done | State::Closed => Color::Muted,
        };
        let state = if card.state == State::Working {
            LoadingLabel::new(card.state.label())
                .size(LabelSize::XSmall)
                .color(color)
                .into_any_element()
        } else {
            Label::new(card.state.label())
                .size(LabelSize::XSmall)
                .color(color)
                .into_any_element()
        };
        let age = card.at.map(|at| agent_map::age(at, Utc::now()));
        v_flex()
            .id(SharedString::from(format!("agent-card-{id}")))
            .w(px(280.))
            .h(px(92.))
            .p_2()
            .gap_0p5()
            .rounded_md()
            .border_2()
            .when(card.state == State::Closed, |card| card.border_dashed())
            .border_color(border)
            .bg(if selected {
                colors.element_selected
            } else {
                colors.elevated_surface_background
            })
            .hover(|style| style.bg(colors.element_hover))
            .cursor_pointer()
            .tooltip(Tooltip::text(card.title.clone()))
            .on_click(cx.listener(move |this, event: &ClickEvent, window, cx| {
                if event.click_count() > 1 {
                    this.open(thread_id, window, cx);
                } else {
                    this.select(thread_id, cx);
                }
            }))
            .child(
                h_flex().gap_1p5().child(Self::render_logo(card)).child(
                    Label::new(card.title.clone())
                        .size(LabelSize::Small)
                        .color(if card.state == State::Closed {
                            Color::Muted
                        } else {
                            Color::Default
                        })
                        .truncate(),
                ),
            )
            .child(
                h_flex()
                    .gap_1()
                    .child(
                        Label::new(card.agent.clone())
                            .size(LabelSize::XSmall)
                            .color(Color::Muted)
                            .truncate(),
                    )
                    .child(state)
                    .when_some(age, |row, age| {
                        row.child(Label::new(age).size(LabelSize::XSmall).color(Color::Muted))
                    })
                    .when(card.added + card.removed > 0, |row| {
                        row.child(
                            Label::new(format!("+{}", card.added))
                                .size(LabelSize::XSmall)
                                .color(Color::Created),
                        )
                        .child(
                            Label::new(format!("-{}", card.removed))
                                .size(LabelSize::XSmall)
                                .color(Color::Deleted),
                        )
                    }),
            )
            .when_some(card.activity.clone(), |element, activity| {
                element.child(
                    Label::new(activity)
                        .size(LabelSize::XSmall)
                        .color(Color::Muted)
                        .truncate(),
                )
            })
            .into_any_element()
    }

    fn render_zone(&self, index: usize, zone: &Zone, cx: &mut Context<Self>) -> AnyElement {
        let colors = cx.theme().colors();
        let workspace = zone.workspace.clone();
        let cards: Vec<AnyElement> = self
            .shown_cards(zone)
            .into_iter()
            .map(|card| self.render_card(card, cx))
            .collect();
        v_flex()
            .w_full()
            .flex_none()
            .rounded_lg()
            .border_1()
            .border_color(colors.border)
            .bg(colors.panel_background)
            .child(
                h_flex()
                    .h(px(34.))
                    .px_2()
                    .gap_1p5()
                    .child(
                        Icon::new(IconName::Folder)
                            .size(IconSize::Small)
                            .color(Color::Muted),
                    )
                    .child(Label::new(zone.name.clone()).size(LabelSize::Small))
                    .child(
                        Label::new(agent_map::summary(zone.cards.iter()))
                            .size(LabelSize::XSmall)
                            .color(Color::Muted),
                    )
                    .child(div().flex_1())
                    .child(
                        IconButton::new(("agent-map-new", index), IconName::Plus)
                            .icon_size(IconSize::Small)
                            .tooltip(Tooltip::text("New session in this project"))
                            .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                                this.in_panel(
                                    workspace.clone(),
                                    |panel, window, cx| {
                                        panel.activate_new_thread(
                                            true,
                                            AgentThreadSource::AgentPanel,
                                            window,
                                            cx,
                                        )
                                    },
                                    window,
                                    cx,
                                )
                            })),
                    ),
            )
            .child(
                h_flex()
                    .flex_wrap()
                    .items_start()
                    .gap_3()
                    .p_3()
                    .pt_1()
                    .when(cards.is_empty(), |body| {
                        body.child(
                            Label::new("No session yet. Start one with +")
                                .size(LabelSize::Small)
                                .color(Color::Muted),
                        )
                    })
                    .children(cards),
            )
            .into_any_element()
    }

    fn render_side(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let thread_id = self.selected?;
        let (_, card) = self.card(thread_id)?;
        Some(
            v_flex()
                .id("agent-map-side")
                .w(px(340.))
                .flex_none()
                .h_full()
                .p_3()
                .gap_2()
                .overflow_y_scroll()
                .border_l_1()
                .border_color(cx.theme().colors().border)
                .child(
                    h_flex()
                        .gap_1p5()
                        .child(Self::render_logo(card))
                        .child(Label::new(card.title.clone())),
                )
                .child(
                    Button::new("agent-map-open", "Open")
                        .label_size(LabelSize::Small)
                        .style(ButtonStyle::Filled)
                        .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                            this.open(thread_id, window, cx)
                        })),
                )
                .when(self.detail.is_empty(), |side| {
                    side.child(
                        Label::new("This session is saved. Open it to read and continue it.")
                            .size(LabelSize::Small)
                            .color(Color::Muted),
                    )
                })
                .children(self.detail.iter().map(|line| {
                    v_flex()
                        .child(
                            Label::new(line.speaker)
                                .size(LabelSize::XSmall)
                                .color(Color::Muted),
                        )
                        .child(Label::new(line.text.clone()).size(LabelSize::Small))
                }))
                .into_any_element(),
        )
    }
}

impl Render for AgentMapModal {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let viewport = window.viewport_size();
        let hidden: usize = self
            .zones
            .iter()
            .map(|zone| {
                let closed = zone
                    .cards
                    .iter()
                    .filter(|card| card.state == State::Closed)
                    .count();
                closed.saturating_sub(CLOSED_SHOWN)
            })
            .sum();
        let summary = agent_map::summary(self.zones.iter().flat_map(|zone| &zone.cards));
        let zones: Vec<AnyElement> = self
            .zones
            .iter()
            .enumerate()
            .map(|(index, zone)| self.render_zone(index, zone, cx))
            .collect();
        v_flex()
            .key_context("AtelierAgentMap")
            .track_focus(&self.focus_handle)
            .on_action(cx.listener(Self::cancel))
            .on_action(cx.listener(Self::confirm))
            .on_action(cx.listener(|this, _: &menu::SelectNext, _, cx| this.select_by(1, cx)))
            .on_action(cx.listener(|this, _: &menu::SelectPrevious, _, cx| this.select_by(-1, cx)))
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
                    .border_b_1()
                    .border_color(cx.theme().colors().border)
                    .child(Headline::new("Agent sessions").size(HeadlineSize::Small))
                    .child(
                        Label::new(summary)
                            .size(LabelSize::Small)
                            .color(Color::Muted),
                    )
                    .child(div().flex_1())
                    .when(hidden > 0, |row| {
                        row.child(
                            Button::new("agent-map-all", format!("All closed sessions · {hidden}"))
                                .label_size(LabelSize::Small)
                                .toggle_state(self.show_all)
                                .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                                    this.show_all = !this.show_all;
                                    cx.notify();
                                })),
                        )
                    })
                    .child(
                        IconButton::new("agent-map-close", IconName::Close)
                            .icon_size(IconSize::Small)
                            .on_click(
                                cx.listener(|_, _: &ClickEvent, _, cx| cx.emit(DismissEvent)),
                            ),
                    ),
            )
            .child(
                h_flex()
                    .flex_1()
                    .min_h_0()
                    .items_start()
                    .child(
                        v_flex()
                            .id("agent-map-zones")
                            .flex_1()
                            .min_w_0()
                            .h_full()
                            .p_3()
                            .gap_3()
                            .overflow_y_scroll()
                            .track_scroll(&self.scroll)
                            .when(!self.loaded, |body| {
                                body.child(Label::new("Reading the sessions…").color(Color::Muted))
                            })
                            .children(zones),
                    )
                    .children(self.render_side(cx)),
            )
    }
}
