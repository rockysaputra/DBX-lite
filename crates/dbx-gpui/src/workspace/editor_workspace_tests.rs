//! `workspace::editor_workspace` tests: split panes, the group dividers, focus, the shared result
//! pane and the tab drag (`SqlEditorWorkspace.vue`, `EditorGroup.vue`, `EditorGroupTabBar.vue`).

use gpui_kit::{
    point, px, BorrowAppContext as _, Bounds, Entity, Modifiers, MouseButton, Pixels, TestAppContext, VisualTestContext,
};

use super::{ease_out, resize_pair, GROUP_MIN_SIZE};
use crate::query::executor::QueryTarget;
use crate::query::results::{Outcome, ResultSet};
use crate::query::QuerySurface;
use crate::settings::keys::SHARED_RESULTS_PANE_SIZE;
use crate::settings::SettingsStore;
use crate::tabs::menu::TabMenuAction;
use crate::tabs::model::Orientation;
use crate::workspace::tab_bar::drag;
use crate::workspace::tests::setup;
use crate::workspace::Workspace;

fn sel(text: String) -> &'static str {
    Box::leak(text.into_boxed_str())
}

fn target() -> QueryTarget {
    QueryTarget { connection_id: "c1".into(), database: "main".into(), schema: None, catalog: None }
}

fn open(workspace: &Entity<Workspace>, cx: &mut VisualTestContext) -> (Entity<QuerySurface>, String) {
    let surface = cx.update(|window, cx| {
        workspace.update(cx, |workspace, cx| workspace.open_query_tab(target(), None, None, window, cx))
    });
    cx.run_until_parked();
    let id = cx.update(|_, cx| surface.read(cx).tab_id().to_string());
    (surface, id)
}

/// `(group id, tab ids)` in the store's order.
fn groups(workspace: &Entity<Workspace>, cx: &mut VisualTestContext) -> Vec<(String, Vec<String>)> {
    cx.update(|_, cx| {
        workspace.read(cx).tab_store().read(cx).groups().iter().map(|g| (g.id.clone(), g.tab_ids.clone())).collect()
    })
}

fn focused(workspace: &Entity<Workspace>, cx: &mut VisualTestContext) -> String {
    cx.update(|_, cx| workspace.read(cx).tab_store().read(cx).focused_group_id().to_string())
}

fn pane(cx: &mut VisualTestContext, group: &str) -> Bounds<Pixels> {
    cx.debug_bounds(sel(format!("group-pane-{group}"))).unwrap_or_else(|| panic!("pane {group}"))
}

/// Right click on a pill, then the row of `action` from that tab's group menu.
fn pick(workspace: &Entity<Workspace>, cx: &mut VisualTestContext, id: &str, action: TabMenuAction) {
    let pill = cx.debug_bounds(sel(format!("tab-pill-{id}"))).expect("pill");
    cx.simulate_mouse_down(pill.center(), MouseButton::Right, Modifiers::none());
    cx.simulate_mouse_up(pill.center(), MouseButton::Right, Modifiers::none());
    cx.run_until_parked();
    let index = cx.update(|_, cx| {
        let workspace = workspace.read(cx);
        let owner = workspace.tab_store().read(cx).group_of(id).expect("owner").id.clone();
        let group = workspace.editor_workspace().read(cx).group(&owner).expect("group view").read(cx);
        group.tab_menu_entries(id, cx).iter().position(|entry| entry.action == Some(action)).expect("entry")
    });
    let row = cx.debug_bounds(sel(format!("context-menu-item-{index}"))).expect("menu row");
    cx.simulate_click(row.center(), Modifiers::none());
    cx.run_until_parked();
}

fn give_result(surface: &Entity<QuerySurface>, cx: &mut VisualTestContext) {
    cx.update(|_, cx| {
        let model = surface.read(cx).result_model().clone();
        // A run opens the pane when the model sees it executing (`settle`): begin and finish apart.
        let ticket =
            model.update(cx, |model, cx| model.update_results(cx, |results| results.begin("select 1", true, None)));
        model.update(cx, |model, cx| {
            model.update_results(cx, |results| {
                results.finish(&ticket, Outcome::Error(ResultSet::error_result("x", None)), &|key, _| key.to_string());
            })
        })
    });
    cx.run_until_parked();
}

fn activate(workspace: &Entity<Workspace>, cx: &mut VisualTestContext, id: &str) {
    let id = id.to_string();
    cx.update(|window, cx| workspace.update(cx, |workspace, cx| workspace.activate_tab(&id, window, cx)));
    cx.run_until_parked();
}

/// A new pane slides in over `PANE_ENTER` (the test clock): run it out
/// out and paint again so the bounds are the settled ones.
fn settle_pane_enter(cx: &mut VisualTestContext) {
    cx.executor().advance_clock(super::PANE_ENTER + std::time::Duration::from_millis(60));
    cx.update(|window, _| window.refresh());
    cx.run_until_parked();
}

/// Two tabs, the first split to the right.
fn split_two(workspace: &Entity<Workspace>, cx: &mut VisualTestContext) -> (String, String, String) {
    let (_a, a) = open(workspace, cx);
    let (_b, b) = open(workspace, cx);
    pick(workspace, cx, &a, TabMenuAction::SplitRight);
    let layout = groups(workspace, cx);
    assert_eq!(layout.len(), 2, "{layout:?}");
    settle_pane_enter(cx);
    (a, b, layout[1].0.clone())
}

#[test]
fn resize_pair_keeps_10_percent_each() {
    assert_eq!(resize_pair(&[50., 50.], 0, 70.), [70., 30.]);
    assert_eq!(resize_pair(&[50., 50.], 0, 99.), [90., 10.]);
    assert_eq!(resize_pair(&[50., 50.], 0, -3.), [GROUP_MIN_SIZE, 90.]);
    // Only the neighbours of the divider change.
    assert_eq!(resize_pair(&[33., 33., 34.], 1, 50.), [33., 17., 50.]);
    assert_eq!(resize_pair(&[50., 50.], 1, 70.), [50., 50.], "no divider after the last pane");
}

#[test]
fn pane_enter_easing_ends_at_one() {
    assert!(ease_out(0.).abs() < 1e-3);
    assert!((ease_out(1.) - 1.).abs() < 1e-3);
    assert!(ease_out(0.3) > 0.6, "an ease-out curve is ahead early");
}

#[gpui_kit::test]
fn menu_split_items_enabled_now(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let (workspace, mut cx) = setup(cx, &dir, |_| {});
    let (_a, a) = open(&workspace, &mut cx);
    let (_b, _) = open(&workspace, &mut cx);
    let entries = cx.update(|_, cx| workspace.read(cx).editor_group().read(cx).tab_menu_entries(&a, cx));
    for action in [TabMenuAction::SplitRight, TabMenuAction::SplitDown] {
        let entry = entries.iter().find(|entry| entry.action == Some(action)).expect("split entry");
        assert!(entry.is_enabled(), "{action:?}");
    }
    pick(&workspace, &mut cx, &a, TabMenuAction::SplitDown);
    assert_eq!(groups(&workspace, &mut cx).len(), 2);
    assert_eq!(cx.update(|_, cx| workspace.read(cx).tab_store().read(cx).orientation()), Orientation::Horizontal);
    // Unsplit sends it back to the first group, whose focus it takes.
    pick(&workspace, &mut cx, &a, TabMenuAction::Unsplit);
    let layout = groups(&workspace, &mut cx);
    assert_eq!(layout.len(), 1, "the emptied group is pruned and its pane goes");
    assert_eq!(layout[0].1.last(), Some(&a));
}

#[gpui_kit::test]
fn split_right_renders_two_panes_side_by_side(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let (workspace, mut cx) = setup(cx, &dir, |_| {});
    let (a, b, second) = split_two(&workspace, &mut cx);
    assert_eq!(groups(&workspace, &mut cx), [("main".to_string(), vec![b.clone()]), (second.clone(), vec![a.clone()])]);
    assert_eq!(focused(&workspace, &mut cx), second, "the new group has the focus");
    let (left, right) = (pane(&mut cx, "main"), pane(&mut cx, &second));
    assert_eq!(left.origin.y, right.origin.y);
    assert!(right.origin.x >= left.origin.x + left.size.width, "side by side");
    let (wl, wr) = (f32::from(left.size.width), f32::from(right.size.width));
    assert!((wl - wr).abs() < 4., "50 / 50: {wl} vs {wr}");
    assert!(cx.debug_bounds("group-divider-0").is_some());
    // Each group shows its own active tab.
    assert!(cx.debug_bounds(sel(format!("tab-pill-{a}"))).is_some());
    assert!(cx.debug_bounds(sel(format!("tab-pill-{b}"))).is_some());
}

#[gpui_kit::test]
fn change_direction_stacks_them(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let (workspace, mut cx) = setup(cx, &dir, |_| {});
    let (a, _b, second) = split_two(&workspace, &mut cx);
    pick(&workspace, &mut cx, &a, TabMenuAction::ChangeSplitDirection);
    settle_pane_enter(&mut cx);
    assert_eq!(cx.update(|_, cx| workspace.read(cx).tab_store().read(cx).orientation()), Orientation::Horizontal);
    let (top, bottom) = (pane(&mut cx, "main"), pane(&mut cx, &second));
    assert_eq!(top.origin.x, bottom.origin.x);
    assert!(bottom.origin.y >= top.origin.y + top.size.height, "stacked");
}

#[gpui_kit::test]
fn divider_resize_persists_sizes(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let (workspace, mut cx) = setup(cx, &dir, |_| {});
    let (_a, _b, _second) = split_two(&workspace, &mut cx);
    let drag_by = |cx: &mut VisualTestContext, dx: f32| {
        let from = cx.debug_bounds("group-divider-0").expect("divider").center();
        cx.simulate_mouse_down(from, MouseButton::Left, Modifiers::none());
        cx.run_until_parked();
        let to = point(from.x + px(dx), from.y);
        cx.simulate_mouse_move(to, MouseButton::Left, Modifiers::none());
        cx.run_until_parked();
        cx.simulate_mouse_up(to, MouseButton::Left, Modifiers::none());
        cx.run_until_parked();
    };
    drag_by(&mut cx, 120.);
    let sizes = cx.update(|_, cx| workspace.read(cx).tab_store().read(cx).sizes().to_vec());
    assert!(sizes[0] > 55., "{sizes:?}");
    assert!((sizes.iter().sum::<f64>() - 100.).abs() < 0.01);
    let left = f32::from(pane(&mut cx, "main").size.width);
    let total = f32::from(cx.debug_bounds("editor-groups").unwrap().size.width);
    assert!((left / total * 100. - sizes[0] as f32).abs() < 1.5, "the pane follows the stored size");
    // Each group keeps at least 10 %.
    drag_by(&mut cx, -5000.);
    let sizes = cx.update(|_, cx| workspace.read(cx).tab_store().read(cx).sizes().to_vec());
    assert_eq!(sizes[0], GROUP_MIN_SIZE);
}

#[gpui_kit::test]
fn click_focuses_group_and_new_tab_lands_there(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let (workspace, mut cx) = setup(cx, &dir, |_| {});
    let (a, b, second) = split_two(&workspace, &mut cx);
    assert_eq!(focused(&workspace, &mut cx), second);
    // A press in the first group's content focuses it; its tab comes to the front.
    let main = pane(&mut cx, "main");
    cx.simulate_click(point(main.center().x, main.origin.y + main.size.height - px(40.)), Modifiers::none());
    cx.run_until_parked();
    assert_eq!(focused(&workspace, &mut cx), "main");
    assert_eq!(cx.update(|_, cx| workspace.read(cx).active_tab_id(cx)), Some(b.clone()));
    assert_eq!(
        cx.update(|_, cx| workspace.read(cx).editor_group().read(cx).group_id().to_string()),
        "main",
        "the workspace's group in front follows the focus"
    );
    // A new tab opens in the focused group.
    let (_c, c) = open(&workspace, &mut cx);
    assert_eq!(groups(&workspace, &mut cx), [("main".to_string(), vec![b, c]), (second, vec![a])]);
}

#[gpui_kit::test]
fn shared_result_pane_shows_active_query_tab_results(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let (workspace, mut cx) = setup(cx, &dir, |_| {});
    let (surface_a, a) = open(&workspace, &mut cx);
    let (_surface_b, b) = open(&workspace, &mut cx);
    assert!(cx.debug_bounds("shared-result-pane").is_none(), "no output yet");
    activate(&workspace, &mut cx, &a);
    give_result(&surface_a, &mut cx);
    let shared = cx.debug_bounds("shared-result-pane").expect("the active tab's results");
    assert!(cx.debug_bounds("results-pane").is_none(), "the surface no longer draws its own pane");
    // Below the whole group area, full width.
    let groups_area = cx.debug_bounds("editor-groups").unwrap();
    assert!(shared.origin.y >= groups_area.origin.y + groups_area.size.height);
    assert_eq!(shared.size.width, groups_area.size.width);
    // Another tab without output: the pane collapses.
    activate(&workspace, &mut cx, &b);
    assert!(cx.debug_bounds("shared-result-pane").is_none());
    assert!(cx.debug_bounds("shared-result-divider").is_none());
}

/// FB2 bug 1: a query tab restored at launch drew its result pane twice, once in its own split
/// (squashed under the editor) and once in the workspace's shared slot.
#[gpui_kit::test]
fn restored_query_tab_draws_one_result_pane(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let (workspace, mut cx) = setup(cx, &dir, |_| {});
    let payload = serde_json::json!({
        "tabs": [{ "id": "r1", "title": "T", "mode": "query", "connectionId": "c1", "database": "main", "sql": "select 1" }],
        "activeTabId": "r1",
    });
    let restored = crate::tabs::persist::restore_with(&payload, &Default::default()).expect("tabs");
    cx.update(|window, cx| workspace.update(cx, |workspace, cx| workspace.apply_restored_tabs(restored, window, cx)));
    cx.run_until_parked();
    let surface = cx.update(|_, cx| match workspace.read(cx).active_content(cx) {
        Some(crate::workspace::editor_group::TabContent::Query(surface)) => surface,
        _ => panic!("the restored query tab is in front"),
    });
    give_result(&surface, &mut cx);
    assert!(cx.debug_bounds("shared-result-pane").is_some(), "the shared slot shows the results");
    assert!(cx.debug_bounds("results-pane").is_none(), "the surface does not draw a second pane");
    assert!(cx.update(|_, cx| surface.read(cx).shared_results()));
}

#[gpui_kit::test]
fn shared_pane_size_bounds_12_80_default_32(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let (workspace, mut cx) = setup(cx, &dir, |_| {});
    let (surface, _a) = open(&workspace, &mut cx);
    give_result(&surface, &mut cx);
    let percent = |cx: &mut VisualTestContext| {
        let groups = cx.debug_bounds("editor-groups").unwrap().size.height;
        let results = cx.debug_bounds("shared-result-pane").unwrap().size.height;
        f32::from(results) / f32::from(groups + results) * 100.
    };
    assert!((percent(&mut cx) - 32.).abs() < 1., "default 32 %");
    let drag_by = |cx: &mut VisualTestContext, dy: f32| {
        let from = cx.debug_bounds("shared-result-divider").expect("divider").center();
        cx.simulate_mouse_down(from, MouseButton::Left, Modifiers::none());
        cx.run_until_parked();
        let to = point(from.x, from.y + px(dy));
        cx.simulate_mouse_move(to, MouseButton::Left, Modifiers::none());
        cx.run_until_parked();
        cx.simulate_mouse_up(to, MouseButton::Left, Modifiers::none());
        cx.run_until_parked();
    };
    let saved =
        |cx: &mut VisualTestContext| cx.update(|_, cx| cx.global::<SettingsStore>().get(SHARED_RESULTS_PANE_SIZE));
    drag_by(&mut cx, -5000.);
    assert_eq!(saved(&mut cx), 80.);
    drag_by(&mut cx, 5000.);
    assert_eq!(saved(&mut cx), 12.);
    assert!((percent(&mut cx) - 12.).abs() < 1.);
}

#[gpui_kit::test]
fn hide_results_per_tab_and_run_reopens(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let (workspace, mut cx) = setup(cx, &dir, |_| {});
    let (surface_a, a) = open(&workspace, &mut cx);
    let (surface_b, b) = open(&workspace, &mut cx);
    give_result(&surface_a, &mut cx);
    give_result(&surface_b, &mut cx);
    // Hide b's pane: the button to show it again appears.
    cx.update(|_, cx| {
        let model = surface_b.read(cx).result_model().clone();
        model.update(cx, |model, cx| model.set_pane_open(false, cx));
    });
    cx.run_until_parked();
    assert!(cx.debug_bounds("shared-result-pane").is_none());
    assert!(cx.debug_bounds("result-show-pane").is_some());
    // a keeps its own pane open.
    activate(&workspace, &mut cx, &a);
    assert!(cx.debug_bounds("shared-result-pane").is_some());
    assert!(cx.debug_bounds("result-show-pane").is_none());
    // A run on b opens it again.
    activate(&workspace, &mut cx, &b);
    cx.update(|_, cx| {
        let model = surface_b.read(cx).result_model().clone();
        model.update(cx, |model, cx| {
            model.update_results(cx, |results| {
                results.begin("select 2", true, None);
            })
        });
    });
    cx.run_until_parked();
    assert!(cx.update(|_, cx| surface_b.read(cx).result_model().read(cx).pane_open()));
    assert!(cx.debug_bounds("shared-result-pane").is_some());
}

#[gpui_kit::test]
fn data_tab_has_no_shared_pane(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let (workspace, mut cx) = setup(cx, &dir, |_| {});
    let (surface, _a) = open(&workspace, &mut cx);
    give_result(&surface, &mut cx);
    assert!(cx.debug_bounds("shared-result-pane").is_some());
    let mut node =
        crate::sidebar::node::TreeNode::new("c1:main:__tables:users", "users", crate::sidebar::node::NodeType::Table);
    node.connection_id = Some("c1".into());
    node.database = Some("main".into());
    cx.update(|window, cx| {
        workspace.update(cx, |workspace, cx| {
            workspace.open_table_data(node, crate::table_data::open_policy::OpenMode::NewTab, window, cx)
        })
    });
    cx.run_until_parked();
    let active = cx.update(|_, cx| workspace.read(cx).active_content(cx));
    assert!(matches!(active, Some(crate::workspace::editor_group::TabContent::Data(_))));
    assert!(cx.debug_bounds("shared-result-pane").is_none(), "a data tab keeps its own content area");
    assert!(cx.debug_bounds("shared-result-divider").is_none());
}

/// Presses on `id`'s pill and moves the pointer with the button held.
fn drag_pill(cx: &mut VisualTestContext, id: &str, steps: &[gpui_kit::Point<Pixels>]) {
    let from = cx.debug_bounds(sel(format!("tab-pill-{id}"))).expect("pill").center();
    cx.simulate_mouse_down(from, MouseButton::Left, Modifiers::none());
    cx.run_until_parked();
    for step in steps {
        cx.simulate_mouse_move(*step, MouseButton::Left, Modifiers::none());
        cx.run_until_parked();
    }
}

#[gpui_kit::test]
fn drag_starts_after_24px_and_drops_across_groups(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let (workspace, mut cx) = setup(cx, &dir, |_| {});
    let (_c0, c) = open(&workspace, &mut cx);
    let (a, b, second) = split_two(&workspace, &mut cx);
    // main: [c, b], second: [a].
    let from = cx.debug_bounds(sel(format!("tab-pill-{b}"))).unwrap().center();
    drag_pill(&mut cx, &b, &[point(from.x + px(20.), from.y)]);
    assert!(!drag::is_active(), "20 px is still a click");
    assert!(cx.debug_bounds("tab-drag-ghost").is_none());
    // Onto the right half of `a`'s pill in the other group.
    let target = cx.debug_bounds(sel(format!("tab-pill-{a}"))).unwrap();
    let over = point(target.origin.x + target.size.width - px(4.), target.center().y);
    cx.simulate_mouse_move(over, MouseButton::Left, Modifiers::none());
    cx.run_until_parked();
    assert!(drag::is_active());
    assert!(cx.debug_bounds("tab-drag-ghost").is_some());
    assert!(cx.debug_bounds("tab-drop-indicator").is_some());
    cx.simulate_mouse_up(over, MouseButton::Left, Modifiers::none());
    cx.run_until_parked();
    assert!(!drag::is_armed());
    assert_eq!(
        groups(&workspace, &mut cx),
        [("main".to_string(), vec![c.clone()]), (second.clone(), vec![a.clone(), b.clone()])]
    );
    assert_eq!(focused(&workspace, &mut cx), second);
    assert_eq!(cx.update(|_, cx| workspace.read(cx).active_tab_id(cx)), Some(b.clone()));
    // A drop on a group's content (no pill) goes to the end of that group.
    let content = pane(&mut cx, "main");
    let from = cx.debug_bounds(sel(format!("tab-pill-{a}"))).unwrap().center();
    drag_pill(&mut cx, &a, &[point(from.x - px(30.), from.y), point(content.center().x, content.center().y)]);
    cx.simulate_mouse_up(content.center(), MouseButton::Left, Modifiers::none());
    cx.run_until_parked();
    assert_eq!(groups(&workspace, &mut cx)[0], ("main".to_string(), vec![c, a]));
}

#[gpui_kit::test]
fn drop_indicator_before_after(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let (workspace, mut cx) = setup(cx, &dir, |_| {});
    let (_a, a) = open(&workspace, &mut cx);
    let (_b, b) = open(&workspace, &mut cx);
    let (_c, c) = open(&workspace, &mut cx);
    let target = cx.debug_bounds(sel(format!("tab-pill-{b}"))).unwrap();
    let left_half = point(target.origin.x + px(4.), target.center().y);
    let from = cx.debug_bounds(sel(format!("tab-pill-{c}"))).unwrap().center();
    drag_pill(&mut cx, &c, &[point(from.x - px(30.), from.y), left_half]);
    assert_eq!(drag::pill_drag(&b).indicator, Some(drag::DropPosition::Before));
    let indicator = cx.debug_bounds("tab-drop-indicator").expect("insertion line");
    assert!(f32::from(indicator.origin.x - target.origin.x).abs() <= 1., "on the left edge (inside the border)");
    assert!(drag::pill_drag(&c).dimmed);
    let right_half = point(target.origin.x + target.size.width - px(4.), target.center().y);
    cx.simulate_mouse_move(right_half, MouseButton::Left, Modifiers::none());
    cx.run_until_parked();
    assert_eq!(drag::pill_drag(&b).indicator, Some(drag::DropPosition::After));
    // Dropped before b: [a, c, b]; the click that ends the drag does not activate anything else.
    cx.simulate_mouse_move(left_half, MouseButton::Left, Modifiers::none());
    cx.run_until_parked();
    cx.simulate_mouse_up(left_half, MouseButton::Left, Modifiers::none());
    cx.run_until_parked();
    assert_eq!(groups(&workspace, &mut cx)[0].1, [a, c.clone(), b]);
    assert_eq!(cx.update(|_, cx| workspace.read(cx).active_tab_id(cx)), Some(c), "a reorder keeps the active tab");
}

#[gpui_kit::test]
fn drag_cannot_cross_pinned_boundary(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let (workspace, mut cx) = setup(cx, &dir, |_| {});
    let (_a, a) = open(&workspace, &mut cx);
    let (_b, b) = open(&workspace, &mut cx);
    let (_c, c) = open(&workspace, &mut cx);
    cx.update(|_, cx| {
        workspace.read(cx).tab_store().clone().update(cx, |store, cx| {
            store.toggle_pinned(&a);
            cx.notify();
        })
    });
    cx.run_until_parked();
    // c dropped on the left half of the pinned a lands after the pinned block.
    let target = cx.debug_bounds(sel(format!("tab-pill-{a}"))).unwrap();
    let over = point(target.origin.x + px(4.), target.center().y);
    let from = cx.debug_bounds(sel(format!("tab-pill-{c}"))).unwrap().center();
    drag_pill(&mut cx, &c, &[point(from.x - px(30.), from.y), over]);
    cx.simulate_mouse_up(over, MouseButton::Left, Modifiers::none());
    cx.run_until_parked();
    assert_eq!(groups(&workspace, &mut cx)[0].1, [a, c, b]);
}

/// `closeTab`: the last tab of a secondary group closes and the group goes with its pane.
#[gpui_kit::test]
fn closing_the_last_tab_of_a_group_collapses_it(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let (workspace, mut cx) = setup(cx, &dir, |_| {});
    let (a, b, second) = split_two(&workspace, &mut cx);
    let weak = cx.update(|_, cx| workspace.read(cx).editor_workspace().read(cx).group(&second).unwrap().downgrade());
    cx.update(|window, cx| {
        workspace.update(cx, |workspace, cx| workspace.request_close_tabs(vec![a.clone()], window, cx))
    });
    cx.run_until_parked();
    assert_eq!(groups(&workspace, &mut cx), [("main".to_string(), vec![b.clone()])]);
    assert_eq!(focused(&workspace, &mut cx), "main");
    assert!(cx.debug_bounds(sel(format!("group-pane-{second}"))).is_none());
    assert!(cx.debug_bounds("group-divider-0").is_none());
    assert!(weak.upgrade().is_none(), "the group view is released");
    assert_eq!(cx.update(|_, cx| workspace.read(cx).tab_store().read(cx).sizes().to_vec()), [100.]);
}

#[gpui_kit::test]
fn group_panes_report_their_bounds_for_the_drag(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let (workspace, mut cx) = setup(cx, &dir, |_| {});
    let (_a, _b, second) = split_two(&workspace, &mut cx);
    let mut recorded = drag::recorded_groups();
    recorded.sort();
    let mut want = vec!["main".to_string(), second];
    want.sort();
    assert_eq!(recorded, want);
}

fn place(cx: &mut VisualTestContext, placement: &str) {
    let placement = placement.to_string();
    cx.update(|_, cx| {
        cx.update_global::<crate::settings::editor::EditorSettingsView, _>(|view, _| {
            view.set_raw("tabPlacement", placement.into())
        })
    });
    cx.run_until_parked();
}

fn slot(cx: &mut VisualTestContext, group: &str) -> Bounds<Pixels> {
    cx.debug_bounds(sel(format!("group-tab-slot-{group}"))).unwrap_or_else(|| panic!("bar slot {group}"))
}

fn contains(outer: Bounds<Pixels>, inner: Bounds<Pixels>) -> bool {
    outer.contains(&inner.origin) && outer.contains(&point(inner.center().x, inner.center().y))
}

/// `App.vue:3638` (`v-show="!settingsStore.settingsPageActive"` on the whole `SqlEditorWorkspace`)
/// and `AppTabBar.vue`'s special-page workspace: with splits, the page replaces every group and the
/// shared result pane; every group's bar moves into the navigation above it (top placement), the
/// settings pill in the focused group's bar only (`TB:138`). Closing returns to the tab in front.
#[gpui_kit::test]
fn settings_page_with_splits_hides_the_whole_editor_area(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let (workspace, mut cx) = setup(cx, &dir, |_| {});
    let (a, b, second) = split_two(&workspace, &mut cx);
    let surface = cx.update(|_, cx| workspace.read(cx).content(&a).and_then(|content| content.query().cloned()));
    give_result(&surface.expect("a query tab"), &mut cx);
    assert!(cx.debug_bounds("shared-result-pane").is_some());

    cx.update(|_, cx| workspace.update(cx, |workspace, cx| workspace.open_settings(cx)));
    cx.run_until_parked();
    let page = cx.debug_bounds("settings-page").expect("the settings page");
    assert!(cx.debug_bounds("special-page-workspace").is_some());
    assert!(cx.debug_bounds("editor-groups").is_none(), "no group pane is drawn");
    assert!(cx.debug_bounds(sel(format!("group-pane-{second}"))).is_none());
    assert!(cx.debug_bounds("group-pane-main").is_none());
    assert!(cx.debug_bounds("shared-result-pane").is_none(), "the result pane hides too");
    // Both bars, stacked above the page, full width.
    let (main_bar, second_bar) = (slot(&mut cx, "main"), slot(&mut cx, &second));
    assert!(main_bar.origin.y + main_bar.size.height <= second_bar.origin.y + px(1.));
    assert!(second_bar.origin.y + second_bar.size.height <= page.origin.y + px(1.));
    assert_eq!(main_bar.size.width, page.size.width);
    assert!(cx.debug_bounds(sel(format!("tab-pill-{a}"))).is_some());
    assert!(cx.debug_bounds(sel(format!("tab-pill-{b}"))).is_some());
    let pill = cx.debug_bounds("tab-pill-settings").expect("the settings pill");
    assert!(contains(second_bar, pill), "in the focused group's bar");
    assert!(!contains(main_bar, pill));

    // Closing brings the editor area back with the tab that was in front.
    cx.update(|_, cx| workspace.update(cx, |workspace, cx| workspace.close_settings(cx)));
    cx.run_until_parked();
    assert!(cx.debug_bounds("settings-page").is_none());
    assert!(cx.debug_bounds("editor-groups").is_some());
    assert_eq!(cx.update(|_, cx| workspace.read(cx).active_tab_id(cx)), Some(a));
    assert!(cx.debug_bounds("shared-result-pane").is_some());
}

/// Left placement with the settings page: the navigation is a column beside the page
/// (`layoutClass` `flex-row`, each target `flex-1`).
#[gpui_kit::test]
fn settings_page_with_left_bars_puts_the_column_beside_it(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let (workspace, mut cx) = setup(cx, &dir, |_| {});
    let (_a, _b, second) = split_two(&workspace, &mut cx);
    place(&mut cx, "left");
    cx.update(|_, cx| workspace.update(cx, |workspace, cx| workspace.open_settings(cx)));
    cx.run_until_parked();
    let page = cx.debug_bounds("settings-page").expect("the settings page");
    let (main_bar, second_bar) = (slot(&mut cx, "main"), slot(&mut cx, &second));
    assert_eq!(main_bar.origin.x, second_bar.origin.x, "one column");
    assert!(main_bar.origin.x + main_bar.size.width <= page.origin.x + px(1.), "left of the page");
    let (h1, h2) = (f32::from(main_bar.size.height), f32::from(second_bar.size.height));
    assert!((h1 - h2).abs() < 2., "flex-1 slots: {h1} vs {h2}");
}

/// `SqlEditorWorkspace.vue:117-124`, `:253`: with left / right tabs every group's bar sits in one
/// full-height column (`data-workspace-tab-navigation`, a `flex-1` slot per group) beside the
/// editor/result split, not inside its pane; the result pane is only as wide as the split.
#[gpui_kit::test]
fn left_right_bars_form_one_full_height_column_beside_the_result_split(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let (workspace, mut cx) = setup(cx, &dir, |_| {});
    let (a, b, second) = split_two(&workspace, &mut cx);
    let surface = cx.update(|_, cx| workspace.read(cx).content(&a).and_then(|content| content.query().cloned()));
    give_result(&surface.expect("a query tab"), &mut cx);
    place(&mut cx, "left");

    let column = cx.debug_bounds("tab-navigation").expect("the bar column");
    let whole = cx.debug_bounds("editor-workspace").unwrap();
    assert_eq!(column.origin, whole.origin, "at the left edge");
    assert!((f32::from(column.size.height) - f32::from(whole.size.height)).abs() < 1., "full height");
    let (main_bar, second_bar) = (slot(&mut cx, "main"), slot(&mut cx, &second));
    assert_eq!(main_bar.origin.x, second_bar.origin.x, "one column");
    assert!(main_bar.origin.y < second_bar.origin.y, "one slot per group, in the store's order");
    let (h1, h2) = (f32::from(main_bar.size.height), f32::from(second_bar.size.height));
    assert!((h1 - h2).abs() < 2., "flex-1 slots: {h1} vs {h2}");
    assert!(contains(main_bar, cx.debug_bounds(sel(format!("tab-pill-{b}"))).unwrap()));
    assert!(contains(second_bar, cx.debug_bounds(sel(format!("tab-pill-{a}"))).unwrap()));
    // The groups and the shared result pane are to the right of the column.
    let right_edge = column.origin.x + column.size.width;
    let shared = cx.debug_bounds("shared-result-pane").expect("the result pane");
    assert!(shared.origin.x >= right_edge - px(1.), "the result pane does not run under the bars");
    assert!(pane(&mut cx, "main").origin.x >= right_edge - px(1.));
    // A press on a slot focuses its group.
    assert_eq!(focused(&workspace, &mut cx), second);
    let empty = point(main_bar.center().x, main_bar.origin.y + main_bar.size.height - px(4.));
    cx.simulate_click(empty, Modifiers::none());
    cx.run_until_parked();
    assert_eq!(focused(&workspace, &mut cx), "main");
    // A pill dragged onto the other group's bar lands in that group.
    let target = cx.debug_bounds(sel(format!("tab-pill-{a}"))).unwrap();
    let from = cx.debug_bounds(sel(format!("tab-pill-{b}"))).unwrap().center();
    let over = point(target.center().x, target.origin.y + target.size.height - px(2.));
    drag_pill(&mut cx, &b, &[point(from.x + px(30.), from.y), over]);
    cx.simulate_mouse_up(over, MouseButton::Left, Modifiers::none());
    cx.run_until_parked();
    let layout = groups(&workspace, &mut cx);
    assert!(layout.iter().any(|(id, tabs)| *id == second && tabs.contains(&b)), "{layout:?}");

    // Right: the column follows the content.
    place(&mut cx, "right");
    let column = cx.debug_bounds("tab-navigation").expect("the bar column");
    let whole = cx.debug_bounds("editor-workspace").unwrap();
    assert!((f32::from(column.origin.x + column.size.width) - f32::from(whole.origin.x + whole.size.width)).abs() < 1.);
}
