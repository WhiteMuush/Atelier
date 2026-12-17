use gpui::{
    Action, App, ClickEvent, Context, Entity, FocusHandle, IntoElement, Render, SharedString,
    WeakEntity, Window,
};
use ui::{ButtonLike, Divider, DividerColor, Indicator, prelude::*};
use workspace::{
    ItemHandle, StatusItemView, Workspace,
    dock::{Dock, Panel},
};

use crate::{
    DashboardPanel, OpenTool,
    state::{DevOpsState, Tool},
};

/// Replaces Zed's icon-only dock buttons with one labeled entry per panel and DevOps tool.
pub struct NavBar {
    workspace: WeakEntity<Workspace>,
    docks: [Entity<Dock>; 3],
    pub(crate) state: Entity<DevOpsState>,
}

struct Entry {
    id: SharedString,
    icon: IconName,
    label: SharedString,
    active: bool,
    action: Box<dyn Action>,
    focus_handle: FocusHandle,
    status: Option<(Color, Option<SharedString>)>,
}

impl NavBar {
    pub fn new(
        workspace: &Workspace,
        workspace_handle: WeakEntity<Workspace>,
        state: Entity<DevOpsState>,
        cx: &mut Context<Self>,
    ) -> Self {
        let docks = [
            workspace.left_dock().clone(),
            workspace.bottom_dock().clone(),
            workspace.right_dock().clone(),
        ];
        for dock in &docks {
            cx.observe(dock, |_, _, cx| cx.notify()).detach();
        }
        cx.observe(&state, |_, _, cx| cx.notify()).detach();
        Self {
            workspace: workspace_handle,
            docks,
            state,
        }
    }

    fn dashboard_is_visible(&self, cx: &App) -> bool {
        let Some(workspace) = self.workspace.upgrade() else {
            return false;
        };
        let Some(panel) = workspace.read(cx).panel::<DashboardPanel>(cx) else {
            return false;
        };
        self.docks.iter().any(|dock| {
            let dock = dock.read(cx);
            dock.is_open()
                && dock
                    .visible_panel()
                    .is_some_and(|visible| visible.panel_id() == panel.entity_id())
        })
    }

    fn panel_entries(&self, window: &Window, cx: &App) -> Vec<Entry> {
        let mut entries = Vec::new();
        for dock in &self.docks {
            let dock = dock.read(cx);
            let visible_id = dock
                .is_open()
                .then(|| dock.visible_panel().map(|panel| panel.panel_id()))
                .flatten();
            for panel in dock.panels() {
                if panel.persistent_name() == DashboardPanel::persistent_name() {
                    continue;
                }
                let (Some(icon), Some(tooltip)) =
                    (panel.icon(window, cx), panel.icon_tooltip(window, cx))
                else {
                    continue;
                };
                let active = visible_id == Some(panel.panel_id());
                entries.push(Entry {
                    id: panel.persistent_name().into(),
                    icon,
                    label: tooltip.trim_end_matches(" Panel").to_string().into(),
                    active,
                    action: if active {
                        dock.toggle_action()
                    } else {
                        panel.toggle_action(window, cx)
                    },
                    focus_handle: dock.panel_button_focus_handle(window, cx),
                    status: None,
                });
            }
        }
        entries
    }

    fn tool_entries(&self, window: &Window, cx: &App) -> Vec<Entry> {
        let state = self.state.read(cx);
        let visible_tool = self
            .dashboard_is_visible(cx)
            .then(|| state.visible_tool())
            .flatten();
        let focus_handle = self.docks[2].read(cx).panel_button_focus_handle(window, cx);
        Tool::ALL
            .into_iter()
            .filter_map(|tool| {
                let summary = state.summary(tool)?;
                Some(Entry {
                    id: format!("atelier-tool-{}", tool.label()).into(),
                    icon: tool.icon(),
                    label: tool.label().into(),
                    active: visible_tool == Some(tool),
                    action: Box::new(OpenTool { tool }),
                    focus_handle: focus_handle.clone(),
                    status: Some((summary.health.color(), summary.count)),
                })
            })
            .collect()
    }
}

fn render_entry(entry: Entry, cx: &App) -> impl IntoElement {
    let Entry {
        id,
        icon,
        label,
        active,
        action,
        focus_handle,
        status,
    } = entry;
    let color = if active { Color::Default } else { Color::Muted };
    let underline = if active {
        cx.theme().colors().text_accent
    } else {
        gpui::transparent_black()
    };
    // The underline marks the visible panel; it stays transparent to keep entries aligned.
    div().border_b_2().border_color(underline).child(
        ButtonLike::new(ElementId::Name(id))
            .child(
                h_flex()
                    .gap_1()
                    .child(Icon::new(icon).size(IconSize::Small).color(color))
                    .child(Label::new(label).size(LabelSize::Small).color(color))
                    .when_some(status, |this, (health, count)| {
                        this.child(Indicator::dot().color(health)).when_some(
                            count,
                            |this, count| {
                                this.child(
                                    Label::new(count).size(LabelSize::Small).color(Color::Muted),
                                )
                            },
                        )
                    }),
            )
            .on_click(move |_: &ClickEvent, window, cx| {
                window.focus(&focus_handle, cx);
                window.dispatch_action(action.boxed_clone(), cx);
            }),
    )
}

impl Render for NavBar {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let panels = self.panel_entries(window, cx);
        let tools = self.tool_entries(window, cx);
        let has_tools = !tools.is_empty();
        h_flex()
            .gap_0p5()
            .children(panels.into_iter().map(|entry| render_entry(entry, cx)))
            .when(has_tools, |this| {
                this.child(Divider::vertical().color(DividerColor::Border))
            })
            .children(tools.into_iter().map(|entry| render_entry(entry, cx)))
            .child(Divider::vertical().color(DividerColor::Border))
    }
}

impl StatusItemView for NavBar {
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
