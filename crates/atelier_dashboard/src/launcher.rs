//! The floating round button at the bottom of the window, and the capsule of tools it opens.

use std::time::Duration;

use gpui::{
    Action, Anchor, Animation, AnimationExt as _, AnyElement, App, ClickEvent, Context, Entity,
    IntoElement, Render, Task, Window, anchored, deferred, point, px,
};
use project::DisableAiSettings;
use settings::Settings as _;
use ui::{ButtonLike, Indicator, prelude::*};
use util::ResultExt as _;
use workspace::{ItemHandle, StatusItemView};

use crate::{
    OpenTool,
    motion::{self, Part},
    state::{DevOpsState, Health},
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Phase {
    Closed,
    Open,
    Closing,
}

pub struct Launcher {
    state: Entity<DevOpsState>,
    phase: Phase,
    /// Changes on every open and close so the animations restart.
    generation: usize,
    close_task: Option<Task<()>>,
    can_update: bool,
}

struct Item {
    id: SharedString,
    icon: Icon,
    label: SharedString,
    /// `None` for entries without a state, such as the AI agents.
    health: Option<Health>,
    count: Option<SharedString>,
    active: bool,
    action: Box<dyn Action>,
}

impl Launcher {
    pub fn new(state: Entity<DevOpsState>, cx: &mut Context<Self>) -> Self {
        cx.observe(&state, |_, _, cx| cx.notify()).detach();
        Self {
            state,
            phase: Phase::Closed,
            generation: 0,
            close_task: None,
            can_update: crate::update_command().is_some(),
        }
    }

    pub fn toggle(&mut self, cx: &mut Context<Self>) {
        if self.phase == Phase::Open {
            self.close(cx);
            return;
        }
        self.phase = Phase::Open;
        self.generation += 1;
        self.close_task = None;
        cx.notify();
    }

    fn close(&mut self, cx: &mut Context<Self>) {
        if self.phase != Phase::Open {
            return;
        }
        self.phase = Phase::Closing;
        self.generation += 1;
        let wait = if cx.reduce_motion() {
            Duration::ZERO
        } else {
            Duration::from_secs_f32(motion::total_ms(self.items(cx).len(), true) / 1000.0)
        };
        self.close_task = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(wait).await;
            this.update(cx, |this, cx| {
                if this.phase == Phase::Closing {
                    this.phase = Phase::Closed;
                    cx.notify();
                }
            })
            .log_err();
        }));
        cx.notify();
    }

    fn items(&self, cx: &App) -> Vec<Item> {
        let state = self.state.read(cx);
        let visible = state.visible_tool();
        let provider = state.ci_provider();
        let mut items: Vec<Item> = crate::Tool::ALL
            .into_iter()
            .filter_map(|tool| {
                let summary = state.summary(tool)?;
                Some(Item {
                    id: tool.label().into(),
                    icon: tool.icon(provider),
                    label: tool.label().into(),
                    health: Some(summary.health),
                    count: summary.count,
                    active: visible == Some(tool),
                    action: Box::new(OpenTool { tool }),
                })
            })
            .collect();
        items.insert(
            0,
            Item {
                id: "map".into(),
                icon: Icon::new(IconName::Blocks),
                label: "Map".into(),
                health: None,
                count: None,
                active: false,
                action: Box::new(crate::ShowMap),
            },
        );
        if !DisableAiSettings::get_global(cx).disable_ai {
            items.push(Item {
                id: "agents".into(),
                icon: Icon::new(IconName::Sparkle),
                label: "Agents".into(),
                health: None,
                count: None,
                active: false,
                action: Box::new(zed_actions::assistant::ToggleFocus),
            });
            items.push(Item {
                id: "agent-sessions".into(),
                icon: Icon::new(IconName::Thread),
                label: "Sessions".into(),
                health: None,
                count: None,
                active: false,
                action: Box::new(crate::ShowAgentSessions),
            });
        }
        if self.can_update {
            items.push(Item {
                id: "update".into(),
                icon: Icon::new(IconName::Download),
                label: "Update".into(),
                health: None,
                count: None,
                active: false,
                action: Box::new(crate::UpdateAtelier),
            });
        }
        items
    }

    fn render_button(&self, alerts: usize, cx: &mut Context<Self>) -> AnyElement {
        let colors = cx.theme().colors();
        let open = self.phase == Phase::Open;
        div()
            .id("atelier-launcher-button")
            .size(px(48.))
            .rounded_full()
            .flex()
            .items_center()
            .justify_center()
            .border_1()
            .border_color(colors.border)
            .shadow_lg()
            .bg(if open {
                colors.text_accent
            } else {
                colors.elevated_surface_background
            })
            .cursor_pointer()
            .tooltip(ui::Tooltip::text("Tools (Ctrl+Alt+O)"))
            .child(
                Icon::new(IconName::Blocks)
                    .size(IconSize::Medium)
                    .color(if open { Color::Default } else { Color::Muted }),
            )
            .when(alerts > 0, |this| {
                this.child(
                    div()
                        .absolute()
                        .top(px(-2.))
                        .right(px(-2.))
                        .min_w(px(18.))
                        .h(px(18.))
                        .px_1()
                        .rounded_full()
                        .bg(colors.status_bar_background)
                        .border_1()
                        .border_color(cx.theme().status().error)
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(
                            Label::new(alerts.to_string())
                                .size(LabelSize::XSmall)
                                .color(Color::Error),
                        ),
                )
            })
            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.toggle(cx)))
            .into_any_element()
    }

    fn render_capsule(&self, items: Vec<Item>, cx: &mut Context<Self>) -> AnyElement {
        let colors = cx.theme().colors();
        let closing = self.phase == Phase::Closing;
        let count = items.len();
        let total = motion::total_ms(count, closing);
        let duration = Duration::from_secs_f32(total / 1000.0);
        let still = cx.reduce_motion();
        let generation = self.generation;

        let chips = items.into_iter().enumerate().map(|(index, item)| {
            let action = item.action;
            let color = if item.active {
                Color::Default
            } else {
                Color::Muted
            };
            let chip = ButtonLike::new(SharedString::from(format!("atelier-launcher-{}", item.id)))
                .child(
                    h_flex()
                        .h(px(40.))
                        .px_3()
                        .gap_2()
                        .when_some(item.health, |this, health| {
                            this.child(Indicator::dot().color(health.color()))
                        })
                        .child(item.icon.size(IconSize::Small).color(color))
                        .child(Label::new(item.label).color(color))
                        .when_some(item.count, |this, count| {
                            this.child(Label::new(count).color(Color::Muted))
                        }),
                )
                .toggle_state(item.active)
                .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                    window.dispatch_action(action.boxed_clone(), cx);
                    this.close(cx);
                }));
            let chip = div().relative().rounded_lg().child(chip);
            if still {
                return chip.into_any_element();
            }
            chip.with_animation(
                SharedString::from(format!("atelier-chip-{generation}-{index}")),
                Animation::new(duration),
                move |this, delta| {
                    let frame = motion::frame(delta, Part::Item { index, count }, count, closing);
                    this.opacity(frame.opacity)
                        .top(px(14. * (1. - frame.position)))
                },
            )
            .into_any_element()
        });

        let capsule = h_flex()
            .relative()
            .gap_1p5()
            .p_3()
            .rounded_xl()
            .border_1()
            .border_color(colors.border)
            .bg(colors.elevated_surface_background)
            .shadow_lg()
            .children(chips);
        if still {
            return capsule.into_any_element();
        }
        // The capsule enters first and leaves last, once its items are half gone.
        capsule
            .with_animation(
                SharedString::from(format!("atelier-capsule-{generation}")),
                Animation::new(duration),
                move |this, delta| {
                    let frame = motion::frame(delta, Part::Capsule, count, closing);
                    this.opacity(frame.opacity)
                        .top(px(20. * (1. - frame.position)))
                },
            )
            .into_any_element()
    }
}

impl Render for Launcher {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let items = self.items(cx);
        let alerts = items
            .iter()
            .filter(|item| item.health.is_some_and(|health| health != Health::Success))
            .count();
        let viewport = window.viewport_size();
        let center = viewport.width / 2.;

        let mut root = div().child(deferred(
            anchored()
                .anchor(Anchor::BottomCenter)
                .position(point(center, viewport.height - px(8.)))
                .child(self.render_button(alerts, cx)),
        ));
        if self.phase != Phase::Closed && !items.is_empty() {
            root = root.child(deferred(
                anchored()
                    .anchor(Anchor::BottomCenter)
                    .position(point(center, viewport.height - px(68.)))
                    .child(self.render_capsule(items, cx)),
            ));
        }
        root
    }
}

impl StatusItemView for Launcher {
    fn set_active_pane_item(
        &mut self,
        _: Option<&dyn ItemHandle>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) {
    }

    fn hide_setting(&self, _: &App) -> Option<workspace::HideStatusItem> {
        None
    }
}
