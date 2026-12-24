//! The projects of the window as tabs, once there are two. A tab dropped on another takes its
//! place; dropped on the editor, its project moves to a window of its own.

use std::collections::HashMap;

use gpui::{ClickEvent, Entity, TaskExt as _, Window};
use project::ProjectGroupKey;
use ui::{ContextMenu, Tab, TabBar, TabPosition, Tooltip, prelude::*, right_click_menu};

use crate::{MultiWorkspace, OpenMode};

#[derive(Clone)]
pub(crate) struct DraggedProject {
    pub key: ProjectGroupKey,
    name: SharedString,
}

impl Render for DraggedProject {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        h_flex()
            .elevation_2(cx)
            .px_2()
            .py_1()
            .gap_2()
            .child(Label::new(self.name.clone()).size(LabelSize::Small))
            .child(
                Label::new("Drop on the editor for a new window")
                    .size(LabelSize::XSmall)
                    .color(Color::Muted),
            )
    }
}

fn open(
    multi_workspace: &mut MultiWorkspace,
    key: &ProjectGroupKey,
    window: &mut Window,
    cx: &mut Context<MultiWorkspace>,
) {
    if let Some(workspace) = multi_workspace.last_active_workspace_for_group(key, cx) {
        multi_workspace.activate(workspace, None, window, cx);
    } else if key.host().is_none() {
        multi_workspace
            .find_or_create_local_workspace(
                key.path_list().clone(),
                Some(key.clone()),
                None,
                OpenMode::Activate,
                None,
                window,
                cx,
            )
            .detach_and_log_err(cx);
    } else {
        // Connecting to a remote project again goes through the sidebar.
        multi_workspace.open_sidebar(cx);
    }
}

/// `active` comes from the caller: the workspace that draws the tabs is being updated, so reading
/// it again from here would panic.
pub(crate) fn render(
    multi_workspace: &Entity<MultiWorkspace>,
    active: &ProjectGroupKey,
    cx: &App,
) -> Option<AnyElement> {
    let this = multi_workspace.read(cx);
    let keys = this.project_group_keys();
    if keys.len() < 2 || !this.multi_workspace_enabled(cx) {
        return None;
    }
    let active_index = keys.iter().position(|key| key == active);
    let last = keys.len() - 1;
    let tabs = keys.into_iter().enumerate().map(|(index, key)| {
        let name = key.display_name(&HashMap::default());
        let position = if index == 0 {
            TabPosition::First
        } else if index == last {
            TabPosition::Last
        } else {
            TabPosition::Middle(index.cmp(&active_index.unwrap_or(index)))
        };
        let dragged = DraggedProject {
            key: key.clone(),
            name: name.clone(),
        };
        let paths = key
            .path_list()
            .ordered_paths()
            .map(|path| path.display().to_string())
            .collect::<Vec<_>>()
            .join("\n");
        let on_click = {
            let multi_workspace = multi_workspace.downgrade();
            let key = key.clone();
            move |_: &ClickEvent, window: &mut Window, cx: &mut App| {
                multi_workspace
                    .update(cx, |this, cx| open(this, &key, window, cx))
                    .ok();
            }
        };
        let on_close = {
            let multi_workspace = multi_workspace.downgrade();
            let key = key.clone();
            move |_: &ClickEvent, window: &mut Window, cx: &mut App| {
                cx.stop_propagation();
                multi_workspace
                    .update(cx, |this, cx| {
                        this.remove_project_group(&key, window, cx)
                            .detach_and_log_err(cx)
                    })
                    .ok();
            }
        };
        let on_drop = {
            let multi_workspace = multi_workspace.downgrade();
            let key = key.clone();
            move |project: &DraggedProject, _: &mut Window, cx: &mut App| {
                multi_workspace
                    .update(cx, |this, cx| {
                        this.move_project_group_to(&project.key, &key, cx)
                    })
                    .ok();
            }
        };
        let tab = Tab::new(("project-tab", index))
            .position(position)
            .toggle_state(active_index == Some(index))
            .end_slot(
                IconButton::new(("close-project-tab", index), IconName::Close)
                    .shape(ui::IconButtonShape::Square)
                    .icon_size(IconSize::Small)
                    .icon_color(Color::Muted)
                    .tooltip(Tooltip::text("Close Project"))
                    .on_click(on_close),
            )
            .tooltip(Tooltip::text(paths))
            .on_click(on_click)
            .on_drag(dragged, |dragged, _, _, cx| cx.new(|_| dragged.clone()))
            .drag_over::<DraggedProject>(|tab, _, _, cx| {
                tab.bg(cx.theme().colors().drop_target_background)
            })
            .on_drop(on_drop)
            .child(Label::new(name).size(LabelSize::Small));
        let multi_workspace = multi_workspace.downgrade();
        right_click_menu(("project-tab-menu", index))
            .trigger(move |_, _, _| tab)
            .menu(move |window, cx| {
                let multi_workspace = multi_workspace.clone();
                let key = key.clone();
                ContextMenu::build(window, cx, move |menu, _, _| {
                    menu.entry("Move to New Window", None, move |window, cx| {
                        multi_workspace
                            .update(cx, |this, cx| {
                                this.open_project_group_in_new_window(&key, window, cx)
                                    .detach_and_log_err(cx)
                            })
                            .ok();
                    })
                })
            })
    });
    Some(
        div()
            .w_full()
            .flex_none()
            // Dropped beside the tabs, a project stays where it was.
            .on_drop(|_: &DraggedProject, _, _| {})
            .child(TabBar::new("project-tabs").children(tabs))
            .into_any_element(),
    )
}
