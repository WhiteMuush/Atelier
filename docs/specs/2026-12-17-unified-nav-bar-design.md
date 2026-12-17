# Unified navigation bar and tabbed DevOps panel

Date: 2026-12-17
Status: approved direction, awaiting spec review

## Goal

Replace Zed's icon-only panel buttons in the status bar with one navigation bar that lists every tool by name, with live state for the DevOps tools. The current stacked dashboard becomes one DevOps panel whose visible tab is chosen from that bar.

## Scope

In scope:

- A unified navigation bar in the status bar.
- The dashboard panel turned into a tabbed DevOps panel (CI, Docker, Kubernetes, Helm, Terraform).
- Removal of the Git section (Zed's git panel already covers it).
- Background refresh so the bar states stay current while the panel is closed.

Out of scope (later steps):

- Real-time collectors (Kubernetes watch, Docker events).
- Linked infrastructure model (commit, CI run, image, deployment, pods).
- Richer tab content: cockpit, embedded logs, metrics, infrastructure state inline in files.
- Renaming the binary and the app to Atelier.

## 1. Navigation bar

Rendering:

- One row of entries, each with an icon and a label, built from stock `ui` components (`ButtonLike`, `Label`, `Icon`, `Indicator`), theme colors only.
- The entry whose panel or tab is visible is underlined; the others are muted.
- DevOps entries end with their state: a colored dot (success, warning, error) and a short count when it carries meaning (`Docker 3/4`, `K8s 1`).
- A DevOps tool that is irrelevant for the project (the probe returns `None`) has no entry.

Entries, in order:

1. Zed panels, read from the three docks at render time, in dock order (left, bottom, right). Label = `Panel::icon_tooltip`, icon = `Panel::icon`. Panels whose `icon` is `None` (hidden by the user's settings) are skipped, as today. Any panel Zed adds later shows up without code changes.
2. DevOps tools: CI, Docker, Kubernetes, Helm, Terraform.

The DevOps panel itself is not listed as a Zed panel: its tools stand in for it.

Behavior:

- Zed panel entry: dispatches the panel's `toggle_action`, same as the current buttons (click on the active entry closes it).
- DevOps entry: opens the DevOps panel on that tab; click on the entry of the visible tab closes the panel.
- No right-click menu in this step. Moving a panel to another dock stays available from the panel's own settings and from the command palette.

Placement:

- First item on the left of the status bar. Centering would need a new slot in `StatusBar`, a larger patch to carry on every Zed update; the left edge is where the current left dock buttons already sit.

## 2. Tabbed DevOps panel

- `DashboardPanel` keeps its name and its `Panel` implementation; it gains an `active_tool: Tool` field (`Ci`, `Docker`, `Kubernetes`, `Helm`, `Terraform`).
- New action `atelier_dashboard::OpenTool { tool }`: opens and focuses the panel, then sets `active_tool`.
- The body renders only the active tool's section. No tab strip inside the panel: the navigation bar is the tab strip.
- Header: tool name, the tool's actions (moved from the section header), refresh button.
- If the active tool becomes irrelevant (its probe returns `None`), the panel shows the first relevant tool.
- Default dock: right. The bottom dock holds the terminal, where log, plan and rollback actions open; sharing it would hide the panel on each action.
- The Git section and the git probe are deleted.

## 3. Data

- The snapshot moves out of the panel into a shared entity, `DevOpsState`, created once per workspace in `init` and read by both the panel and the bar.
- `DevOpsState` refreshes every 15 seconds for as long as the workspace lives, not only while the panel is visible. Cost: about six light CLI calls per cycle, each with the existing 10 second timeout and `kill_on_drop`.
- The first refresh is deferred with `cx.spawn` (dock and workspace callbacks run while the workspace is leased; reading it synchronously panics).
- Each tool exposes a summary for the bar: `Option<ToolSummary { state: Health, count: Option<SharedString> }>`, where `None` hides the entry.

Health per tool:

| Tool | Error | Warning | Success | Count |
|---|---|---|---|---|
| CI | latest run failed | latest run in progress | latest run succeeded | none |
| Docker | none | some containers stopped | all running | running/total |
| Kubernetes | deployments unreachable | some deployments not ready | all ready | not ready count, if any |
| Helm | a release failed | a release pending | all deployed | none |
| Terraform | binary missing | not initialized | initialized | none |

## 4. Changes to Zed (zed.patch)

- `crates/workspace/src/workspace.rs`: remove the creation of the three `PanelButtons` and their `add_left_item`/`add_right_item` calls. `PanelButtons` itself stays in `dock.rs`, unused, to keep the patch small.
- `crates/workspace/src/dock.rs`: add `Dock::panels()` and make `panel_button_focus_handle` public, so the bar can list panels and focus the dock like the old buttons did.
- The bar itself is added from `atelier_dashboard::init` (a `Workspace` observer registered before Zed's own), so `crates/zed/src/zed.rs` needs no change for it.
- Expose the docks to the bar through the existing `Workspace::left_dock`, `bottom_dock` and `right_dock` accessors; no new API in Zed if they suffice.

Risk: these lines move between Zed releases; `zed.patch` must be refreshed when `ZED_REV` changes.

## 5. Code layout

- `editor/atelier_dashboard/src/atelier_dashboard.rs`: panel, `OpenTool`, tab rendering.
- `editor/atelier_dashboard/src/state.rs`: `DevOpsState`, refresh loop, summaries.
- `editor/atelier_dashboard/src/nav_bar.rs`: the status bar item.
- `editor/atelier_dashboard/src/probes.rs`: unchanged apart from removing the git probe.

## 6. Verification

- Unit tests: summary and health computation per tool, from fixture snapshots.
- `just check`, `just test`, `just clippy`.
- Launch check before handing over: start the built binary for 25 seconds and grep its output for `panicked`.
- Manual check by the user: bar entries match the docks, DevOps states update, clicks open the right tab, active entry closes on click.
