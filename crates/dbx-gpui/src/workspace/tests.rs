//! `workspace::tests`: the shell against the Vue sources and the inventory.

use std::{cell::RefCell, collections::HashSet, rc::Rc};

use dbx_core::models::connection::ConnectionConfig;
use gpui_kit::{
    point, px, size, AppContext as _, BorrowAppContext as _, Entity, Modifiers, MouseButton, TestAppContext,
    VisualTestContext,
};
use serde_json::{json, Value};

use super::metrics::*;
use super::resize::{clamp_panel_width, MAIN_PANE_RESERVED};
use super::title_bar::{ToolbarItem, MORE_MENU, TOOLBAR_ORDER};
use super::welcome::{stats, ConnectionStats};
use super::{Workspace, TOOLTIP_SELECTOR, UNBUILT_ACTIONS};
use crate::app_paths::AppPaths;
use crate::i18n::{I18n, Locale};
use crate::services::{self, Services};
use crate::settings::editor::{EditorSettingsView, ToolbarItems};
use crate::settings::keys::{SIDEBAR_OPEN, SIDEBAR_WIDTH};
use crate::settings::SettingsStore;
use crate::theme::{self, DbxTheme};

const CRATE: &str = env!("CARGO_MANIFEST_DIR");

fn put_row(services: &Services, key: &str, value: Value) {
    let rt = services::runtime().unwrap();
    rt.block_on(services.storage.save_state(&format!("ui:{key}"), value.to_string().as_bytes(), "application/json"))
        .unwrap();
}

pub(super) fn put_editor_settings(services: &Services, value: Value) {
    services::runtime().unwrap().block_on(services.storage.save_editor_settings(&value)).unwrap();
}

fn sqlite_config(id: &str, name: &str, file: &str) -> ConnectionConfig {
    serde_json::from_value(json!({
        "id": id,
        "name": name,
        "db_type": "sqlite",
        "host": file,
        "port": 0,
        "username": "",
        "password": "",
    }))
    .expect("sqlite config")
}

/// A workspace over fresh tempdir services, rooted in gpui-component's `Root`
/// as in `main`, at 1280 x 800. `seed` runs before the stores are opened.
pub(crate) fn setup(
    cx: &mut TestAppContext,
    dir: &tempfile::TempDir,
    seed: impl FnOnce(&Services),
) -> (Entity<Workspace>, VisualTestContext) {
    cx.executor().allow_parking(); // dbx-core runs on its own tokio threads
    let services = services::open(AppPaths::at(dir.path().join("data"))).expect("services");
    seed(&services);
    let rt = services::runtime().unwrap();
    let settings = SettingsStore::open(services.storage.clone(), rt).expect("settings");
    let editor_settings = EditorSettingsView::load(&services.storage, rt);
    cx.update(|cx| {
        gpui_kit::component::init(cx);
        crate::editor::init(cx);
        cx.set_global(services);
        cx.set_global(settings);
        cx.set_global(editor_settings);
        cx.set_global(I18n::new(Locale::En));
    });
    let slot = Rc::new(RefCell::new(None));
    let out = slot.clone();
    let window = cx.add_window(move |window, cx| {
        let workspace = cx.new(|cx| Workspace::new(window, cx));
        *out.borrow_mut() = Some(workspace.clone());
        gpui_kit::component::Root::new(workspace, window, cx)
    });
    let workspace = slot.borrow_mut().take().expect("workspace view");
    let mut cx = VisualTestContext::from_window(window.into(), cx);
    cx.simulate_resize(size(px(1280.), px(800.)));
    // The saved connections load on the dbx-core runtime.
    crate::query::query_surface::tests::wait_until(&mut cx, |cx| {
        cx.update(|_, cx| workspace.read(cx).connections_loaded())
    });
    // So does the SQL Library: a file saved before that load lands would be replaced by the
    // stale snapshot it read.
    crate::query::query_surface::tests::wait_until(&mut cx, |cx| {
        cx.update(|_, cx| workspace.read(cx).saved_sql().read(cx).is_loaded())
    });
    (workspace, cx)
}

/// English text of a toolbar item.
fn english(item: ToolbarItem, en: &I18n) -> String {
    match item.label_key() {
        Some(key) => en.lookup(key).unwrap_or_else(|| panic!("{key} missing from en.json")).to_string(),
        None => item.literal_label().expect("literal label").to_string(),
    }
}

/// `### components/layout/AppToolbar.vue` "User actions" in `shell.md`, up to
/// "open Settings", reduced to the visible label of each action.
fn inventory_toolbar_actions() -> Vec<String> {
    let text = std::fs::read_to_string(format!("{CRATE}/../../docs/gpui/inventory/shell.md")).unwrap();
    let entry = text.split("### components/layout/AppToolbar.vue").nth(1).expect("AppToolbar entry");
    let line = entry.lines().find(|line| line.starts_with("- User actions:")).expect("User actions line");
    let line = line.trim_start_matches("- User actions:").trim();
    let mut actions = Vec::new();
    for segment in line.split("; ") {
        let mut label = segment.split(" (").next().unwrap().split(" / ").next().unwrap().trim().to_string();
        if label.starts_with("overflow \"More\" menu") {
            label = "More".into();
        }
        for prefix in ["toggle ", "cycle ", "open "] {
            if let Some(rest) = label.strip_prefix(prefix) {
                label = rest.to_string();
            }
        }
        label = label.trim_end_matches(" popover").to_string();
        let done = label == "Settings";
        actions.push(label);
        if done {
            break;
        }
    }
    actions
}

#[test]
fn toolbar_order_matches_inventory() {
    let en = I18n::new(Locale::En);
    let defaults: ToolbarItems = EditorSettingsView::defaults().toolbar_items();
    let visible: Vec<String> = TOOLBAR_ORDER
        .iter()
        .filter(|item| item.visible(&defaults))
        .map(|item| english(*item, &en).to_lowercase())
        .collect();
    let inventory: Vec<String> = inventory_toolbar_actions().iter().map(|label| label.to_lowercase()).collect();
    assert_eq!(visible, inventory);
    let more: Vec<String> = MORE_MENU.iter().map(|item| english(*item, &en)).collect();
    assert_eq!(more, ["Execute SQL File", "Compare Schemas", "Compare Data"]);
    assert_eq!(MORE_MENU.map(|item| item.label_key().unwrap()), ["sqlFile.title", "diff.title", "dataCompare.title"]);
}

/// `AppToolbar.vue:610-623`: the background-task button sits between the update indicator and SQL
/// Library, and only exists while the tracker has tasks.
#[gpui_kit::test]
fn background_tasks_button_sits_between_the_update_indicator_and_sql_library(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let (_workspace, mut cx) = setup(cx, &dir, |_| {});
    assert!(cx.debug_bounds("toolbar-background-tasks").is_none(), "no tasks, no button");
    // Review B M1: the empty popover takes no flex slot, so only the row's `gap-1` separates them.
    let update = cx.debug_bounds("toolbar-check-updates").expect("update indicator");
    let library = cx.debug_bounds("toolbar-sql-library").expect("sql library");
    assert_eq!(library.left() - update.right(), px(4.));
    let tracker = cx.update(|_, cx| crate::tasks::tracker(cx).expect("the workspace installs the tracker"));
    tracker.update(&mut cx, |view, cx| {
        view.update_model(cx, |model| {
            model.add_table_export("users", "csv", "/tmp/users.csv", Some("e1".into()));
        });
    });
    cx.run_until_parked();
    let update = cx.debug_bounds("toolbar-check-updates").expect("update indicator");
    let tasks = cx.debug_bounds("toolbar-background-tasks").expect("background tasks");
    let library = cx.debug_bounds("toolbar-sql-library").expect("sql library");
    assert!(update.right() <= tasks.left() && tasks.right() <= library.left());
    assert_eq!((tasks.size.width, tasks.size.height), (update.size.width, update.size.height), "h-8 w-8");
    assert!(ToolbarItem::BackgroundTasks.built());
}

#[gpui_kit::test]
fn toolbar_respects_toolbar_items(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let (_workspace, mut cx) = setup(cx, &dir, |services| {
        put_editor_settings(services, json!({ "toolbarItems": { "history": false } }));
    });
    assert!(cx.debug_bounds("toolbar-history").is_none());
    assert!(cx.debug_bounds("toolbar-ai").is_some());
    assert!(cx.debug_bounds("toolbar-sql-library").is_some());
}

#[gpui_kit::test]
fn toolbar_is_40px_with_traffic_light_inset(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let (_workspace, mut cx) = setup(cx, &dir, |_| {});
    let toolbar = cx.debug_bounds("app-toolbar").expect("toolbar");
    assert_eq!(toolbar.size.height, px(TOOLBAR_HEIGHT));
    let first = cx.debug_bounds("toolbar-new-connection").expect("first toolbar button");
    // No measurement in tests (no AppKit window): Vue's fallback inset.
    assert_eq!(first.origin.x, px(TRAFFIC_LIGHT_INSET_FALLBACK));
    assert_eq!(first.size.height, px(TOOLBAR_BUTTON));
    let settings = cx.debug_bounds("toolbar-settings").expect("settings");
    assert_eq!(settings.size, size(px(TOOLBAR_BUTTON), px(TOOLBAR_BUTTON)));
}

/// R1: gpui-component's `Root` sets the window rem from `Theme::font_size`
/// every frame. Tauri's root font size is the browser default, 16 px
/// (`apps/desktop/index.html` sets none), so `text-xs`/`p-4`/`h-8` resolve to
/// 12/16/32 px as in Vue. The editor and grid keep 13 px (`mono_font_size`).
#[gpui_kit::test]
fn window_rem_is_browser_default_16px(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let (_workspace, mut cx) = setup(cx, &dir, |_| {});
    let (rem, mono) =
        cx.update(|window, cx| (window.rem_size(), gpui_kit::component::Theme::global(cx).mono_font_size));
    assert_eq!(rem, px(16.));
    assert_eq!(mono, px(13.));
}

/// FB2: `text-xs` (12 px at rem 16) `leading-none` labels nudged 1 px down
/// (`translate-y-px`), and the left padding is the inset the workspace measured.
#[gpui_kit::test]
fn toolbar_labels_and_measured_traffic_light_inset(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let (workspace, mut cx) = setup(cx, &dir, |_| {});
    workspace.update(&mut cx, |workspace, cx| workspace.set_traffic_light_inset(78., cx));
    cx.run_until_parked();

    let button = cx.debug_bounds("toolbar-new-connection").expect("New Connection");
    assert_eq!(button.origin.x, px(78.));
    let more = cx.debug_bounds("toolbar-more").expect("More");
    for (label, trigger) in [("toolbar-new-connection-label", button), ("toolbar-more-label", more)] {
        let bounds = cx.debug_bounds(label).unwrap_or_else(|| panic!("{label} not rendered"));
        // `leading-none`: the line box is exactly the font size, Tauri's
        // `text-xs` 12 px (`AppToolbar.vue` `toolbarTextLabelClass`).
        assert_eq!(bounds.size.height, px(12.), "{label}");
        let centred = trigger.origin.y + (trigger.size.height - px(12.)) / 2.;
        assert_eq!(bounds.origin.y, centred + px(1.), "{label}");
    }
    // The traffic lights are centred on the label the toolbar measured
    // (`AppToolbar.vue` `syncTrafficLightsToToolbar`).
    let label = cx.debug_bounds("toolbar-new-connection-label").unwrap();
    let measured = workspace.read_with(&cx, |workspace, _| workspace.traffic_light_target_y());
    assert_eq!(measured, Some(f32::from(label.center().y)));
}

#[gpui_kit::test]
fn sidebar_uses_persisted_width(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let (_workspace, mut cx) = setup(cx, &dir, |services| put_row(services, SIDEBAR_WIDTH.name, json!(300)));
    let sidebar = cx.debug_bounds("app-sidebar").expect("sidebar");
    assert_eq!(sidebar.size.width, px(300.));
    let header = cx.debug_bounds("app-sidebar-header").expect("sidebar header");
    assert_eq!(header.size.height, px(SIDEBAR_HEADER_HEIGHT));
}

/// Review Focus 4: a saved width that does not fit the window.
#[gpui_kit::test]
fn oversized_sidebar_width_is_clamped_to_window(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let (_workspace, mut cx) = setup(cx, &dir, |services| put_row(services, SIDEBAR_WIDTH.name, json!(2000)));
    cx.simulate_resize(size(px(900.), px(600.)));
    cx.run_until_parked();
    let width = cx.debug_bounds("app-sidebar").expect("sidebar").size.width;
    assert_eq!(width, px(clamp_panel_width(2000., 900., MAIN_PANE_RESERVED)));
    assert!(width < px(900.));
    cx.update(|_, cx| assert_eq!(cx.global::<SettingsStore>().raw(SIDEBAR_WIDTH.name), Some(&json!(2000))));
}

#[gpui_kit::test]
fn drag_resize_persists_width(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let (_workspace, mut cx) = setup(cx, &dir, |_| {});
    let handle = cx.debug_bounds("app-sidebar-resize-handle").expect("resize handle");
    let start = handle.center();
    cx.simulate_mouse_down(start, MouseButton::Left, Modifiers::none());
    cx.simulate_mouse_move(point(start.x + px(40.), start.y), MouseButton::Left, Modifiers::none());
    cx.simulate_mouse_up(point(start.x + px(40.), start.y), MouseButton::Left, Modifiers::none());
    cx.run_until_parked();
    assert_eq!(cx.debug_bounds("app-sidebar").unwrap().size.width, px(300.));
    let stored = cx.update(|_, cx| {
        let store = cx.global::<SettingsStore>();
        store.flush().unwrap();
        store.get(SIDEBAR_WIDTH)
    });
    assert_eq!(stored, 300.);
    let rt = services::runtime().unwrap();
    let row = cx.update(|_, cx| {
        let storage = cx.global::<Services>().storage.clone();
        rt.block_on(storage.load_state("ui:dbx-sidebar-width")).unwrap()
    });
    let (bytes, _) = row.expect("width row written");
    assert_eq!(serde_json::from_slice::<Value>(&bytes).unwrap(), json!(300.0));
}

#[gpui_kit::test]
fn collapse_and_expand_sidebar_persist(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let (workspace, mut cx) = setup(cx, &dir, |_| {});
    assert!(cx.debug_bounds("toolbar-expand-sidebar").is_none());
    let collapse = cx.debug_bounds("sidebar-collapse").expect("collapse button");
    cx.simulate_click(collapse.center(), Modifiers::none());
    cx.run_until_parked();
    assert!(cx.debug_bounds("app-sidebar").is_none());
    assert!(!cx.update(|_, cx| workspace.read(cx).sidebar_open(cx)));
    assert!(!cx.update(|_, cx| cx.global::<SettingsStore>().get(SIDEBAR_OPEN)));
    let expand = cx.debug_bounds("toolbar-expand-sidebar").expect("expand button");
    cx.simulate_click(expand.center(), Modifiers::none());
    cx.run_until_parked();
    assert!(cx.debug_bounds("app-sidebar").is_some());
}

#[gpui_kit::test]
fn empty_group_shows_welcome(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let (workspace, mut cx) = setup(cx, &dir, |_| {});
    assert!(cx.debug_bounds("welcome-screen").is_some());
    // No tabs: Vue shows no group tab bar (`showTabNavigation` is false).
    assert!(cx.debug_bounds("group-tab-bar").is_none());
    assert!(cx.update(|_, cx| workspace.read(cx).query_surface().is_none()));
}

#[gpui_kit::test]
fn settings_tab_opens_once_and_shows_tab_bar(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let (workspace, mut cx) = setup(cx, &dir, |_| {});
    let settings = cx.debug_bounds("toolbar-settings").expect("settings button");
    cx.simulate_click(settings.center(), Modifiers::none());
    cx.simulate_click(settings.center(), Modifiers::none());
    cx.run_until_parked();
    cx.update(|_, cx| {
        let workspace = workspace.read(cx);
        assert!(workspace.settings_open() && workspace.settings_tab_active(cx));
        assert!(workspace.tab_store().read(cx).tabs().is_empty());
    });
    let bar = cx.debug_bounds("group-tab-bar").expect("tab bar");
    assert_eq!(bar.size.height, px(TAB_BAR_HEIGHT));
    assert!(cx.debug_bounds("welcome-screen").is_none());
    let close = cx.debug_bounds("tab-close-settings").expect("close button");
    cx.simulate_click(close.center(), Modifiers::none());
    cx.run_until_parked();
    assert!(!cx.update(|_, cx| workspace.read(cx).settings_open()));
    assert!(cx.debug_bounds("welcome-screen").is_some());
}

#[gpui_kit::test]
fn sidebar_lists_saved_connections_in_layout_order(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let (workspace, mut cx) = setup(cx, &dir, |services| {
        let configs = [
            sqlite_config("c1", "One", "/tmp/one.sqlite"),
            sqlite_config("c2", "Two", "/tmp/two.sqlite"),
            sqlite_config("c3", "Three", "/tmp/three.sqlite"),
        ];
        let rt = services::runtime().unwrap();
        rt.block_on(services.connections().save_all(&configs)).unwrap();
        let layout = json!({ "groups": [{ "id": "g", "name": "G", "collapsed": true }],
            "order": [{ "type": "group", "id": "g", "children": [{ "type": "connection", "id": "c3" }] },
                { "type": "connection", "id": "c1" }] });
        rt.block_on(services.connections().save_layout(&layout)).unwrap();
    });
    cx.update(|_, cx| {
        let workspace = workspace.read(cx);
        let sidebar: Vec<&str> = workspace.sidebar_connections().iter().map(|c| c.id.as_str()).collect();
        assert_eq!(sidebar, ["c3", "c1", "c2"]);
        // Vue ranks `connectionStore.connections` (saved order), not the layout.
        let recent: Vec<String> =
            workspace.welcome().read(cx).recent_connections().iter().map(|c| c.id.clone()).collect();
        assert_eq!(recent, ["c1", "c2", "c3"]);
    });
    assert!(cx.debug_bounds("welcome-recent-c3").is_some());
}

#[gpui_kit::test]
fn welcome_stats_from_saved_connections(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let files = [dir.path().join("a.sqlite"), dir.path().join("b.sqlite")];
    for file in &files {
        std::fs::File::create(file).unwrap();
    }
    let (workspace, mut cx) = setup(cx, &dir, |services| {
        let configs = [
            sqlite_config("c1", "A", &files[0].to_string_lossy()),
            sqlite_config("c2", "B", &files[1].to_string_lossy()),
        ];
        services::runtime().unwrap().block_on(services.connections().save_all(&configs)).unwrap();
        put_row(services, "dbx-recent-connection-ids-v1", json!(["c2"]));
    });
    cx.update(|_, cx| {
        let welcome = workspace.read(cx).welcome().read(cx);
        assert_eq!(welcome.stats(), ConnectionStats { connections: 2, connected: 0, database_types: 1 });
        let recent: Vec<&str> = welcome.recent_connections().iter().map(|c| c.id.as_str()).collect();
        assert_eq!(recent, ["c2", "c1"]);
    });
    assert!(cx.debug_bounds("welcome-recent-c2").is_some());
}

#[test]
fn stats_count_driver_profiles_like_vue() {
    let mut a = sqlite_config("a", "A", "/a.sqlite");
    let b = sqlite_config("b", "B", "/b.sqlite");
    // `c.driver_profile || c.db_type`: an empty profile falls back to the type.
    a.driver_profile = Some(String::new());
    let mut c = sqlite_config("c", "C", "/c.sqlite");
    c.driver_profile = Some("libsql".into());
    let connected: HashSet<String> = ["b".to_string()].into();
    assert_eq!(stats(&[a, b, c], &connected), ConnectionStats { connections: 3, connected: 1, database_types: 2 });
}

/// Every `t(cx, "…")` key and every toolbar label key in `src/workspace` exists in `en.json`.
#[test]
fn shell_strings_are_translated() {
    let en = I18n::new(Locale::En);
    let mut keys: Vec<String> = Vec::new();
    let dir = format!("{CRATE}/src/workspace");
    for entry in std::fs::read_dir(&dir).unwrap() {
        let path = entry.unwrap().path();
        if path.extension().is_none_or(|ext| ext != "rs") || path.ends_with("tests.rs") {
            continue;
        }
        let source = std::fs::read_to_string(&path).unwrap();
        for marker in ["t(cx, \"", "tn(cx, \"", "t_args(cx, \""] {
            for (index, _) in source.match_indices(marker) {
                let rest = &source[index + marker.len()..];
                keys.push(rest[..rest.find('"').unwrap()].to_string());
            }
        }
    }
    assert!(keys.len() > 20, "found only {} keys", keys.len());
    let all_items = TOOLBAR_ORDER.iter().chain(MORE_MENU.iter());
    keys.extend(all_items.filter_map(|item| item.label_key()).map(str::to_string));
    let missing: Vec<&String> = keys.iter().filter(|key| en.lookup(key).is_none()).collect();
    assert!(missing.is_empty(), "keys missing from en.json: {missing:?}");
}

#[gpui_kit::test]
fn dark_theme_paints_dark_tokens(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let (_workspace, mut cx) = setup(cx, &dir, |services| put_row(services, "dbx-theme", json!("dark")));
    cx.update(|_, cx| {
        let current = DbxTheme::get(cx);
        // Corner style "large" is the stored default (`normalizeAppCornerStyle`).
        assert_eq!(current, DbxTheme::resolve(true, "pearl", None, "large"));
        assert_eq!(theme::toolbar_background(&current), DbxTheme::dark().chrome);
    });
}

#[test]
fn unbuilt_actions_are_listed_in_parity_gaps() {
    let gaps = std::fs::read_to_string(format!("{CRATE}/../../docs/gpui/parity-gaps.md")).unwrap();
    let section = gaps.split("## Workspace shell").nth(1).expect("Workspace shell section");
    let missing: Vec<&&str> = UNBUILT_ACTIONS.iter().filter(|id| !section.contains(&format!("`{id}`"))).collect();
    assert!(missing.is_empty(), "UNBUILT_ACTIONS missing from parity-gaps.md: {missing:?}");
    let ids: HashSet<&&str> = UNBUILT_ACTIONS.iter().collect();
    assert_eq!(ids.len(), UNBUILT_ACTIONS.len(), "duplicate ids");
}

/// P4.5 end review I2: the built diagram and lineage entries are no longer listed as disabled, and the ER
/// diagram section names every P4.6 leftover (R4) and the kept Vue quirks.
#[test]
fn parity_gaps_cover_the_er_diagram() {
    let gaps = std::fs::read_to_string(format!("{CRATE}/../../docs/gpui/parity-gaps.md")).unwrap();
    assert!(!gaps.contains("`p4:er-diagram`") && !gaps.contains("`p4:lineage`"), "the built entries have no row");
    for stale in ["ER Diagram, Docs,", "ER Diagram, Data Compare", "Edit Column / Index, Field Lineage"] {
        assert!(!gaps.contains(stale), "stale row: {stale}");
    }
    let section = gaps
        .split("## ER diagram and Field Lineage")
        .nth(1)
        .and_then(|rest| rest.split("\n## ").next())
        .expect("ER diagram section");
    for item in [
        "Inferred (auto-match) edges",
        "Draft tables and live patches",
        "New table, Sync to database, Model Relationships",
        "Auto Layout",
        "Engineering ER",
        "Inspector, Delete",
        "Layer `auto` mode",
        "Wheel zoom speed",
        "`localeCompare` order",
        "Open table from Table View",
        "Tables outside the Related set",
        "Layers of the previous scope",
        "Failed tables",
        "Edge fallback route",
        "Export save panel",
        "SVG and PNG quirks",
    ] {
        assert!(section.contains(item), "the ER diagram section lacks `{item}`");
    }
}

#[test]
fn clamp_panel_width_follows_use_panel_resize_bounds() {
    assert_eq!(clamp_panel_width(260., 1280., MAIN_PANE_RESERVED), 260.);
    assert_eq!(clamp_panel_width(100., 1280., MAIN_PANE_RESERVED), PANEL_MIN_WIDTH);
    assert_eq!(clamp_panel_width(2000., 1920., MAIN_PANE_RESERVED), PANEL_DEFAULT_MAX_WIDTH);
    assert_eq!(clamp_panel_width(2000., 900., MAIN_PANE_RESERVED), 900. - MAIN_PANE_RESERVED);
    // Never below the minimum, even in a window narrower than the reserve.
    assert_eq!(clamp_panel_width(500., 200., MAIN_PANE_RESERVED), PANEL_MIN_WIDTH);
    assert_eq!(clamp_panel_width(f32::NAN, 1280., MAIN_PANE_RESERVED), PANEL_MIN_WIDTH);
    assert_eq!(WINDOW_MIN, (900., 600.));
}

/// Hovers `selector`'s center long enough for a tooltip, then reports whether
/// a shell tooltip is on screen.
fn tooltip_after_hover(cx: &mut VisualTestContext, selector: &'static str) -> bool {
    // Park the pointer elsewhere first so the hover starts fresh.
    cx.simulate_mouse_move(point(px(640.), px(500.)), None, Modifiers::none());
    cx.run_until_parked();
    let target = cx.debug_bounds(selector).unwrap_or_else(|| panic!("{selector} not rendered"));
    cx.simulate_mouse_move(target.center(), None, Modifiers::none());
    cx.executor().advance_clock(std::time::Duration::from_secs(2));
    cx.run_until_parked();
    cx.debug_bounds(TOOLTIP_SELECTOR).is_some()
}

/// Vue's disabled buttons have `pointer-events: none`: no tooltip. Enabled ones show theirs.
#[gpui_kit::test]
fn disabled_buttons_have_no_tooltip(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let (_workspace, mut cx) = setup(cx, &dir, |_| {});
    assert!(tooltip_after_hover(&mut cx, "toolbar-settings"), "enabled Settings shows its tooltip");
    for disabled in ["toolbar-ai"] {
        assert!(!tooltip_after_hover(&mut cx, disabled), "{disabled} is disabled and must not show a tooltip");
    }
    // The SQL Library is built (P2.7 Task 9): its toggle is enabled.
    assert!(tooltip_after_hover(&mut cx, "toolbar-sql-library"), "enabled SQL Library shows its tooltip");
    // SQL Files is built (P2.7 Task 10): its toggle is enabled.
    assert!(tooltip_after_hover(&mut cx, "toolbar-sql-files"), "enabled SQL Files shows its tooltip");
    // History is built (P2.7 Task 8): its toggle is enabled.
    assert!(tooltip_after_hover(&mut cx, "toolbar-history"), "enabled History shows its tooltip");
    assert!(tooltip_after_hover(&mut cx, "sidebar-collapse"), "enabled collapse shows its tooltip");
    // The Import / Export dropdown is enabled (its `title` is the label).
    for enabled in ["sidebar-refresh", "sidebar-collapse-all", "sidebar-import-export"] {
        assert!(tooltip_after_hover(&mut cx, enabled), "{enabled} is enabled and shows its tooltip");
    }
}

/// `LightDropdown.vue:191` "More" items: `py-1 text-sm` = 4 + 20 + 4 px, `px-1.5`.
#[gpui_kit::test]
fn more_menu_items_are_text_sm(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let (_workspace, mut cx) = setup(cx, &dir, |_| {});
    let more = cx.debug_bounds("toolbar-more").expect("More");
    cx.simulate_click(more.center(), Modifiers::none());
    cx.run_until_parked();
    let item = cx.debug_bounds("toolbar-more-sql-file").expect("More menu open");
    assert_eq!(item.size.height, px(28.));
}

/// `TooltipContent.vue` `text-xs`: a 16 px line (gpui-component's default is `text-sm`).
#[gpui_kit::test]
fn tooltip_text_is_text_xs(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let (_workspace, mut cx) = setup(cx, &dir, |_| {});
    assert!(tooltip_after_hover(&mut cx, "toolbar-settings"));
    assert_eq!(cx.debug_bounds(TOOLTIP_SELECTOR).unwrap().size.height, px(16.));
}

fn separated(services: &Services) {
    put_editor_settings(services, json!({ "appLayout": "separated" }));
}

fn open_settings_tab(cx: &mut VisualTestContext) {
    let settings = cx.debug_bounds("toolbar-settings").expect("settings button");
    cx.simulate_click(settings.center(), Modifiers::none());
    cx.run_until_parked();
}

/// `App.vue:3555/3570`, `AppSidebar.vue:202`, `EditorGroupTabBar.vue:1447/1553`, classic.
#[gpui_kit::test]
fn classic_layout_metrics(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let (_workspace, mut cx) = setup(cx, &dir, |_| {});
    let toolbar = cx.debug_bounds("app-toolbar").unwrap();
    let sidebar = cx.debug_bounds("app-sidebar").unwrap();
    let main = cx.debug_bounds("main-pane").unwrap();
    assert_eq!(sidebar.origin, point(px(0.), toolbar.bottom()));
    assert_eq!(main.origin.x, sidebar.right(), "no gutter");
    assert_eq!(cx.debug_bounds("app-sidebar-header").unwrap().size.height, px(SIDEBAR_HEADER_HEIGHT));
    let handle = cx.debug_bounds("app-sidebar-resize-handle").unwrap();
    assert_eq!((handle.size.width, handle.right()), (px(RESIZE_HANDLE_WIDTH), sidebar.right()));
    open_settings_tab(&mut cx);
    assert_eq!(cx.debug_bounds("group-tab-bar").unwrap().size.height, px(TAB_BAR_HEIGHT));
    assert_eq!(cx.debug_bounds("tab-pill-settings").unwrap().size.height, px(TAB_BAR_HEIGHT));
}

#[gpui_kit::test]
fn separated_layout_metrics(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let (_workspace, mut cx) = setup(cx, &dir, separated);
    let toolbar = cx.debug_bounds("app-toolbar").unwrap();
    let sidebar = cx.debug_bounds("app-sidebar").unwrap();
    let main = cx.debug_bounds("main-pane").unwrap();
    // `gap-1 p-1` gutter around and between the panes.
    assert_eq!(sidebar.origin, point(px(PANEL_GUTTER), toolbar.bottom() + px(PANEL_GUTTER)));
    assert_eq!(sidebar.size.width, px(260.));
    assert_eq!(main.origin.x, sidebar.right() + px(PANEL_GUTTER));
    assert_eq!(main.right(), px(1280. - PANEL_GUTTER));
    assert_eq!(main.bottom(), px(800. - PANEL_GUTTER));
    assert_eq!(cx.debug_bounds("app-sidebar-header").unwrap().size.height, px(SEPARATED_SIDEBAR_HEADER_HEIGHT));
    // 7 px handle at `right: -4px`, straddling the gutter. As in CSS, the
    // offset is from the padding edge, inside the panel's 1 px border.
    let handle = cx.debug_bounds("app-sidebar-resize-handle").unwrap();
    let expected_right = sidebar.right() - px(1.) + px(4.);
    assert_eq!((handle.size.width, handle.right()), (px(SEPARATED_RESIZE_HANDLE_WIDTH), expected_right));
    open_settings_tab(&mut cx);
    assert_eq!(cx.debug_bounds("group-tab-row").unwrap().size.height, px(SEPARATED_TAB_BAR_HEIGHT));
    // The row plus the bar's 1 px `border-b`.
    assert_eq!(cx.debug_bounds("group-tab-bar").unwrap().size.height, px(SEPARATED_TAB_BAR_HEIGHT + 1.));
    assert_eq!(cx.debug_bounds("tab-pill-settings").unwrap().size.height, px(SEPARATED_TAB_PILL_HEIGHT));
}

/// Changing `appLayout` re-renders the shell in the other mode.
#[gpui_kit::test]
fn app_layout_change_rerenders(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let (_workspace, mut cx) = setup(cx, &dir, |_| {});
    assert_eq!(cx.debug_bounds("app-sidebar").unwrap().origin.x, px(0.));
    cx.update(|_, cx| {
        cx.update_global::<EditorSettingsView, _>(|view, _| view.set_raw("appLayout", json!("separated")))
    });
    cx.run_until_parked();
    assert_eq!(cx.debug_bounds("app-sidebar").unwrap().origin.x, px(PANEL_GUTTER));
    assert_eq!(cx.debug_bounds("app-sidebar-header").unwrap().size.height, px(SEPARATED_SIDEBAR_HEADER_HEIGHT));
}

/// P2.2 Task 11: the dialog's entry points and the Edit / Duplicate / Delete actions
/// (`App.vue:3537, 3767, 3863-3874`, `AppDialogs.vue:135-160`,
/// `useSidebarConnectionMutationRuntime.ts:85-157`, `SidebarTreeItemDialogs.vue:218-237`).
mod connection_actions {
    use super::*;
    use crate::connection_dialog::{ConnectionDialog, DialogMode, DialogStep};
    use crate::connections::form_rows::ConfigTab;
    use crate::connections::timeout_inheritance::{inherit_ids, CONNECT_IDS_KEY, QUERY_IDS_KEY};
    use crate::query::query_surface::tests::wait_until;
    use crate::secrets::connection_account;
    use crate::workspace::connection_actions::DELETE_CONFIRM_WIDTH;
    use crate::workspace::title_bar::Toast;

    /// `setup` plus the dialog's key bindings (as `connection_dialog::tests` installs them).
    fn setup_dialogs(
        cx: &mut TestAppContext,
        dir: &tempfile::TempDir,
        seed: impl FnOnce(&Services),
    ) -> (Entity<Workspace>, VisualTestContext) {
        let (workspace, mut cx) = setup(cx, dir, seed);
        cx.update(|_, cx| {
            crate::connection_dialog::dialog::init(cx);
            crate::connection_dialog::config::init(cx);
            // Closed Root dialogs leave the tree at once (the test clock does not advance).
            cx.set_reduce_motion(true);
        });
        (workspace, cx)
    }

    fn click(cx: &mut VisualTestContext, selector: &'static str) {
        let bounds = cx.debug_bounds(selector).unwrap_or_else(|| panic!("{selector} is not rendered"));
        cx.simulate_click(bounds.center(), Modifiers::none());
        cx.run_until_parked();
    }

    fn open_dialog(workspace: &Entity<Workspace>, cx: &mut VisualTestContext) -> Option<Entity<ConnectionDialog>> {
        cx.update(|_, cx| workspace.read(cx).connection_dialog(cx))
    }

    fn sidebar_names(workspace: &Entity<Workspace>, cx: &mut VisualTestContext) -> Vec<String> {
        cx.update(|_, cx| workspace.read(cx).sidebar_connections().iter().map(|c| c.name.to_string()).collect())
    }

    /// Every toast message shown from now on, in order.
    fn record_toasts(cx: &mut VisualTestContext) -> Rc<RefCell<Vec<String>>> {
        let seen = Rc::new(RefCell::new(Vec::new()));
        let sink = seen.clone();
        cx.update(|_, cx| {
            cx.observe_global::<Toast>(move |cx| {
                if let Some(message) = Toast::message(cx) {
                    let message = message.to_string();
                    if sink.borrow().last() != Some(&message) {
                        sink.borrow_mut().push(message);
                    }
                }
            })
            .detach()
        });
        seen
    }

    fn save_connections(services: &Services, configs: &[ConnectionConfig], layout: Option<Value>) {
        let rt = services::runtime().unwrap();
        rt.block_on(services.connections().save_all(configs)).unwrap();
        if let Some(layout) = layout {
            rt.block_on(services.connections().save_layout(&layout)).unwrap();
        }
    }

    fn mysql_config(id: &str, name: &str, secret: &str) -> ConnectionConfig {
        let mut config: ConnectionConfig = serde_json::from_value(json!({
            "id": id,
            "name": name,
            "db_type": "mysql",
            "host": "127.0.0.1",
            "port": 3306,
            "username": "root",
            "password": "",
        }))
        .expect("mysql config");
        config.password = secret.to_string();
        config
    }

    fn stored_secret(cx: &mut VisualTestContext, account: &str) -> Option<String> {
        cx.update(|_, cx| cx.global::<Services>().secrets().lock().unwrap().load(account).unwrap())
    }

    fn inherit(cx: &mut VisualTestContext, key: &str) -> Vec<String> {
        cx.update(|_, cx| inherit_ids(cx.global::<EditorSettingsView>(), key))
    }

    fn new_dialog_on_picker(workspace: &Entity<Workspace>, cx: &mut VisualTestContext) {
        let dialog = open_dialog(workspace, cx).expect("the connection dialog is open");
        assert!(cx.debug_bounds("connection-dialog").is_some());
        cx.update(|_, cx| {
            let dialog = dialog.read(cx);
            assert_eq!(dialog.step(), DialogStep::Select);
            assert_eq!(dialog.mode(), &DialogMode::New { target_group: None });
            assert_eq!(dialog.title(cx).as_ref(), "New Connection");
        });
    }

    #[test]
    fn unbuilt_actions_no_longer_list_new_connection() {
        for id in ["toolbar-new-connection", "welcome-new-connection"] {
            assert!(!UNBUILT_ACTIONS.contains(&id), "{id} is built");
        }
        assert!(ToolbarItem::NewConnection.built());
        let gaps = std::fs::read_to_string(format!("{CRATE}/../../docs/gpui/parity-gaps.md")).unwrap();
        let section = gaps.split("## Workspace shell").nth(1).unwrap().split("\n## ").next().unwrap();
        assert!(!section.contains("`toolbar-new-connection`") && !section.contains("`welcome-new-connection`"));
    }

    #[test]
    fn unbuilt_actions_no_longer_list_new_query() {
        let ids = ["toolbar-new-query", "welcome-new-query", "welcome-open-connection", "shortcut-new-query"];
        for id in ids {
            assert!(!UNBUILT_ACTIONS.contains(&id), "{id} is built");
        }
        assert!(ToolbarItem::NewQuery.built());
        let gaps = std::fs::read_to_string(format!("{CRATE}/../../docs/gpui/parity-gaps.md")).unwrap();
        for id in ids {
            assert!(!gaps.contains(&format!("`{id}`")), "{id} is still listed in parity-gaps.md");
        }
    }

    /// `App.vue:3537`: the toolbar button opens the dialog on the picker.
    #[gpui_kit::test]
    fn toolbar_new_connection_opens_picker(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let (workspace, mut cx) = setup_dialogs(cx, &dir, |_| {});
        assert!(cx.debug_bounds("connection-dialog").is_none());
        click(&mut cx, "toolbar-new-connection");
        new_dialog_on_picker(&workspace, &mut cx);
        // The X closes it; the workspace forgets it.
        click(&mut cx, "connection-dialog-close");
        assert!(cx.debug_bounds("connection-dialog").is_none());
        assert!(open_dialog(&workspace, &mut cx).is_none());
    }

    /// `App.vue:3767`: the welcome shortcut opens the same dialog.
    #[gpui_kit::test]
    fn welcome_new_connection_opens_picker(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let (workspace, mut cx) = setup_dialogs(cx, &dir, |_| {});
        assert!(cx.debug_bounds("welcome-screen").is_some());
        click(&mut cx, "welcome-new-connection");
        new_dialog_on_picker(&workspace, &mut cx);
    }

    /// `connectionEditDraftSyncAction`: the same request keeps the open dialog, another closes
    /// it and opens the requested one.
    #[gpui_kit::test]
    fn open_dialog_follows_edit_draft_sync_rule(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let (workspace, mut cx) = setup_dialogs(cx, &dir, |services| {
            let configs = [sqlite_config("c1", "One", "/tmp/one.db"), sqlite_config("c2", "Two", "/tmp/two.db")];
            save_connections(services, &configs, None);
        });
        let act =
            |cx: &mut VisualTestContext,
             f: &dyn Fn(&mut Workspace, &mut gpui_kit::Window, &mut gpui_kit::Context<Workspace>)| {
                cx.update(|window, cx| workspace.update(cx, |workspace, cx| f(workspace, window, cx)));
                cx.run_until_parked();
            };
        act(&mut cx, &|w, window, cx| w.new_connection(None, window, cx));
        let first = open_dialog(&workspace, &mut cx).unwrap();
        act(&mut cx, &|w, window, cx| w.new_connection(None, window, cx));
        assert_eq!(open_dialog(&workspace, &mut cx).unwrap().entity_id(), first.entity_id(), "new while new: kept");

        act(&mut cx, &|w, window, cx| w.edit_connection("c1", None, window, cx));
        let edit = open_dialog(&workspace, &mut cx).unwrap();
        assert_ne!(edit.entity_id(), first.entity_id());
        assert!(cx.update(|_, cx| first.read(cx).is_closed()), "the new dialog was closed");
        act(&mut cx, &|w, window, cx| w.edit_connection("c1", None, window, cx));
        assert_eq!(open_dialog(&workspace, &mut cx).unwrap().entity_id(), edit.entity_id(), "same edit id: kept");

        act(&mut cx, &|w, window, cx| w.edit_connection("c2", None, window, cx));
        let other = open_dialog(&workspace, &mut cx).unwrap();
        assert_ne!(other.entity_id(), edit.entity_id());
        assert_eq!(cx.update(|_, cx| other.read(cx).mode().clone()), DialogMode::Edit { id: "c2".into() });
        act(&mut cx, &|w, window, cx| w.new_connection(None, window, cx));
        assert!(cx.update(|_, cx| other.read(cx).is_closed()), "edit → new resets");
        assert!(cx.debug_bounds("connection-dialog").is_some());
    }

    /// Save & Connect from the toolbar's dialog: the sidebar lists the new connection, and the
    /// toasts `connection.connecting` then `connection.connectSuccess` show (`App.vue:3864-3865`).
    #[gpui_kit::test]
    fn save_and_connect_shows_connection_in_sidebar(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("lite.db");
        rusqlite::Connection::open(&file).unwrap().execute_batch("CREATE TABLE t (id INTEGER);").unwrap();
        let (workspace, mut cx) = setup_dialogs(cx, &dir, |_| {});
        let toasts = record_toasts(&mut cx);
        click(&mut cx, "toolbar-new-connection");
        let dialog = open_dialog(&workspace, &mut cx).unwrap();
        let path = file.to_string_lossy().into_owned();
        cx.update(|window, cx| {
            dialog.update(cx, |dialog, cx| {
                dialog.go_to_config("sqlite", window, cx);
                dialog.form.config.host = path;
                dialog.form.config.name = "Lite One".into();
                cx.notify();
            })
        });
        cx.run_until_parked();
        click(&mut cx, "connection-footer-save");
        wait_until(&mut cx, |cx| {
            sidebar_names(&workspace, cx).contains(&"Lite One".to_string()) && toasts.borrow().len() >= 2
        });
        assert!(cx.debug_bounds("connection-dialog").is_none());
        assert_eq!(*toasts.borrow(), ["Connecting to Lite One...", "Connected to Lite One"]);
        cx.update(|_, cx| {
            let workspace = workspace.read(cx);
            assert!(workspace.connection_dialog(cx).is_none());
            assert_eq!(workspace.saved_connections().len(), 1);
            assert_eq!(workspace.welcome().read(cx).stats().connections, 1);
        });
    }

    /// Save & Connect with "Save password" off, answered with "Remember password": the
    /// workspace reloads, so Edit hydrates `save_password = true` with the password, and saving
    /// a rename keeps the Keychain account (`persistRememberedConnectionPassword` updates the
    /// list Edit reads).
    #[gpui_kit::test]
    fn edit_after_remembered_password_keeps_it(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("remember.db");
        {
            // The prompt below answers an encrypted-SQLite key, so the file is keyed with it.
            let db = rusqlite::Connection::open(&file).unwrap();
            db.pragma_update(None, "cipher", "sqlcipher").unwrap();
            db.pragma_update(None, "legacy", 4).unwrap();
            db.pragma_update(None, "key", "remember-pw").unwrap();
            db.execute_batch("CREATE TABLE t (id INTEGER);").unwrap();
        }
        let (workspace, mut cx) = setup_dialogs(cx, &dir, |_| {});
        cx.update(|_, cx| crate::connection_dialog::password_prompt::init(cx));
        let toasts = record_toasts(&mut cx);
        click(&mut cx, "toolbar-new-connection");
        let dialog = open_dialog(&workspace, &mut cx).unwrap();
        let path = file.to_string_lossy().into_owned();
        cx.update(|window, cx| {
            dialog.update(cx, |dialog, cx| {
                dialog.go_to_config("sqlite", window, cx);
                dialog.form.config.host = path;
                dialog.form.config.name = "Lite Two".into();
                dialog.form.config.save_password = false;
                dialog.form.config.password.clear();
                cx.notify();
            })
        });
        cx.run_until_parked();
        click(&mut cx, "connection-footer-save");
        wait_until(&mut cx, |cx| cx.debug_bounds("password-prompt").is_some());
        cx.simulate_input("remember-pw");
        cx.run_until_parked();
        click(&mut cx, "password-prompt-remember");
        click(&mut cx, "password-prompt-submit");
        wait_until(&mut cx, |cx| {
            toasts.borrow().iter().any(|toast| toast == "Connected to Lite Two")
                && cx.update(|_, cx| workspace.read(cx).saved_connections().iter().any(|c| c.save_password))
        });
        let id = cx.update(|_, cx| workspace.read(cx).saved_connections()[0].id.clone());
        let account = connection_account(&id, "password");
        assert_eq!(stored_secret(&mut cx, &account).as_deref(), Some("remember-pw"));

        cx.update(|window, cx| workspace.update(cx, |workspace, cx| workspace.edit_connection(&id, None, window, cx)));
        cx.run_until_parked();
        let edit = open_dialog(&workspace, &mut cx).expect("edit dialog");
        cx.update(|_, cx| {
            let form = &edit.read(cx).form;
            assert!(form.config.save_password, "Edit shows Save password ticked");
            assert_eq!(form.config.password, "remember-pw");
        });
        cx.update(|_, cx| {
            edit.update(cx, |dialog, cx| {
                dialog.form.config.name = "Renamed".into();
                cx.notify();
            })
        });
        cx.run_until_parked();
        click(&mut cx, "connection-footer-save");
        wait_until(&mut cx, |cx| sidebar_names(&workspace, cx) == ["Renamed"]);
        assert_eq!(stored_secret(&mut cx, &account).as_deref(), Some("remember-pw"), "the rename keeps the password");
    }

    /// `openConnectionSettings`: the config step with the saved values, on the requested tab;
    /// unknown ids and non-Lite saved types do nothing.
    #[gpui_kit::test]
    fn edit_connection_opens_config_step_with_values(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let (workspace, mut cx) = setup_dialogs(cx, &dir, |services| {
            let mut duck = sqlite_config("d1", "Duck", "/tmp/duck.duckdb");
            duck.db_type = serde_json::from_value(json!("duckdb")).unwrap();
            save_connections(services, &[sqlite_config("c1", "One", "/tmp/one.db"), duck], None);
        });
        let edit = |cx: &mut VisualTestContext, id: &'static str, tab: Option<ConfigTab>| {
            cx.update(|window, cx| {
                workspace.update(cx, |workspace, cx| workspace.edit_connection(id, tab, window, cx))
            });
            cx.run_until_parked();
        };
        edit(&mut cx, "missing", None);
        assert!(open_dialog(&workspace, &mut cx).is_none(), "unknown id");
        edit(&mut cx, "d1", None);
        assert!(open_dialog(&workspace, &mut cx).is_none(), "non-Lite saved type: Edit is disabled");

        edit(&mut cx, "c1", Some(ConfigTab::Advanced));
        let dialog = open_dialog(&workspace, &mut cx).expect("edit dialog");
        cx.update(|_, cx| {
            let dialog = dialog.read(cx);
            assert_eq!(dialog.step(), DialogStep::Config);
            assert_eq!(dialog.mode(), &DialogMode::Edit { id: "c1".into() });
            assert_eq!(dialog.title(cx).as_ref(), "Edit Connection");
            assert_eq!(dialog.config_tab, ConfigTab::Advanced);
            assert_eq!(dialog.form.config.name, "One");
            assert_eq!(dialog.form.config.host, "/tmp/one.db");
            assert_eq!(dialog.form.config.db_type.as_str(), "sqlite");
        });
        assert!(cx.debug_bounds("connection-dialog").is_some());
    }

    /// `duplicateConnection`: `"{name} (Copy)"` at the end of the source's group, with the
    /// source's timeout inheritance, and the `connection.duplicated` toast.
    #[gpui_kit::test]
    fn duplicate_appends_copy_and_toasts(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let (workspace, mut cx) = setup_dialogs(cx, &dir, |services| {
            let configs = [
                sqlite_config("c1", "One", "/tmp/one.db"),
                sqlite_config("c2", "Two", "/tmp/two.db"),
                sqlite_config("c3", "Three", "/tmp/three.db"),
            ];
            let layout = json!({ "groups": [{ "id": "g", "name": "G", "collapsed": false }],
                "order": [{ "type": "group", "id": "g", "children": [
                    { "type": "connection", "id": "c1" }, { "type": "connection", "id": "c2" }] },
                    { "type": "connection", "id": "c3" }] });
            save_connections(services, &configs, Some(layout));
            put_editor_settings(services, json!({ "connectTimeoutInheritConnectionIds": ["c1"] }));
        });
        let toasts = record_toasts(&mut cx);
        workspace.update(&mut cx, |workspace, cx| workspace.duplicate_connections(&["c1".to_string()], cx));
        wait_until(&mut cx, |cx| sidebar_names(&workspace, cx).len() == 4 && !toasts.borrow().is_empty());
        assert_eq!(sidebar_names(&workspace, &mut cx), ["One", "Two", "One (Copy)", "Three"]);
        assert_eq!(*toasts.borrow(), ["Connection duplicated"]);
        let copy_id = cx.update(|_, cx| {
            let workspace = workspace.read(cx);
            let copy = workspace.saved_connections().iter().find(|c| c.name == "One (Copy)").unwrap();
            assert_ne!(copy.id, "c1");
            assert_eq!(copy.host, "/tmp/one.db");
            copy.id.clone()
        });
        assert_eq!(inherit(&mut cx, CONNECT_IDS_KEY), ["c1".to_string(), copy_id]);

        // Two targets: `connection.duplicatedSelected {count}`.
        let ids = ["c2".to_string(), "c3".to_string()];
        workspace.update(&mut cx, |workspace, cx| workspace.duplicate_connections(&ids, cx));
        wait_until(&mut cx, |cx| sidebar_names(&workspace, cx).len() == 6 && toasts.borrow().len() == 2);
        assert_eq!(toasts.borrow()[1], "2 connections duplicated");
    }

    /// `deleteConnection` → the 400 px confirm (`SidebarTreeItemDialogs.vue:218-237`), then
    /// `confirmDelete`: removed from the sidebar, its Keychain accounts deleted, its timeout
    /// ids pruned, and the `connection.deleted` toast.
    #[gpui_kit::test]
    fn delete_confirm_matches_vue_and_removes(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let first_secret = "s".repeat(8);
        let second_secret = "t".repeat(8);
        let (workspace, mut cx) = setup_dialogs(cx, &dir, |services| {
            save_connections(
                services,
                &[mysql_config("c1", "One", &first_secret), mysql_config("c2", "Two", &second_secret)],
                None,
            );
            put_editor_settings(
                services,
                json!({ "connectTimeoutInheritConnectionIds": ["c1", "c2"], "queryTimeoutInheritConnectionIds": ["c1"] }),
            );
        });
        let account = connection_account("c1", "password");
        let kept_account = connection_account("c2", "password");
        assert_eq!(stored_secret(&mut cx, &account).as_deref(), Some(first_secret.as_str()));
        let toasts = record_toasts(&mut cx);

        cx.update(|window, cx| {
            workspace.update(cx, |workspace, cx| workspace.request_delete_connections(&["c1".to_string()], window, cx))
        });
        cx.run_until_parked();
        let dialog = cx.debug_bounds("connection-delete-dialog").expect("delete confirm");
        assert!((dialog.size.width - px(DELETE_CONFIRM_WIDTH)).abs() <= px(2.), "400 px: {:?}", dialog.size.width);
        let confirm = cx.update(|_, cx| workspace.read(cx).delete_confirm()).expect("confirm entity");
        cx.update(|_, cx| {
            let confirm = confirm.read(cx);
            assert_eq!(confirm.title().as_ref(), "Delete Connection");
            assert_eq!(confirm.message().as_ref(), "Are you sure you want to delete \"One\"? This cannot be undone.");
            assert_eq!(confirm.confirm_label().as_ref(), "Delete Connection");
            assert_eq!(confirm.ids(), ["c1".to_string()]);
        });
        // Title, message, then the footer with Cancel left of the destructive button.
        let title = cx.debug_bounds("connection-delete-title").unwrap();
        let message = cx.debug_bounds("connection-delete-message").unwrap();
        let cancel = cx.debug_bounds("connection-delete-cancel").unwrap();
        let delete = cx.debug_bounds("connection-delete-confirm").unwrap();
        assert!(title.bottom() <= message.top() && message.bottom() <= cancel.top());
        assert!(cancel.right() <= delete.left());
        assert_eq!(delete.size.height, px(32.));
        // `DialogFooter sm:justify-end gap-2`: compact buttons at the right, not stretched.
        let footer = cx.debug_bounds("connection-delete-footer").unwrap();
        assert!(cancel.size.width < footer.size.width / 3., "compact Cancel: {:?}", cancel.size.width);
        assert!(delete.size.width < footer.size.width / 2., "compact Delete: {:?}", delete.size.width);
        assert!((footer.right() - px(16.) - delete.right()).abs() <= px(1.), "right-aligned");
        assert!((delete.left() - cancel.right() - px(8.)).abs() <= px(1.), "gap-2");

        click(&mut cx, "connection-delete-confirm");
        wait_until(&mut cx, |cx| sidebar_names(&workspace, cx) == ["Two"] && !toasts.borrow().is_empty());
        assert!(cx.debug_bounds("connection-delete-dialog").is_none());
        assert_eq!(*toasts.borrow(), ["Connection deleted"]);
        assert_eq!(stored_secret(&mut cx, &account), None, "the Keychain account is deleted");
        assert_eq!(stored_secret(&mut cx, &kept_account).as_deref(), Some(second_secret.as_str()));
        assert_eq!(inherit(&mut cx, CONNECT_IDS_KEY), ["c2".to_string()]);
        assert!(inherit(&mut cx, QUERY_IDS_KEY).is_empty());
        let saved = cx.update(|_, cx| cx.global::<Services>().clone());
        let ids = services::runtime().unwrap().block_on(saved.connections().saved_ids()).unwrap();
        assert_eq!(ids, ["c2".to_string()]);
    }

    #[gpui_kit::test]
    fn delete_cancel_keeps_connection(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let (workspace, mut cx) = setup_dialogs(cx, &dir, |services| {
            save_connections(services, &[sqlite_config("c1", "One", "/tmp/one.db")], None);
        });
        let toasts = record_toasts(&mut cx);
        for close in ["connection-delete-cancel", "connection-delete-x"] {
            cx.update(|window, cx| {
                workspace
                    .update(cx, |workspace, cx| workspace.request_delete_connections(&["c1".to_string()], window, cx))
            });
            cx.run_until_parked();
            assert!(cx.debug_bounds("connection-delete-dialog").is_some());
            click(&mut cx, close);
            assert!(cx.debug_bounds("connection-delete-dialog").is_none(), "{close} closes the confirm");
        }
        // Nothing is removed (give a stray delete time to land).
        std::thread::sleep(std::time::Duration::from_millis(100));
        cx.run_until_parked();
        assert_eq!(sidebar_names(&workspace, &mut cx), ["One"]);
        assert!(toasts.borrow().is_empty());
        let saved = cx.update(|_, cx| cx.global::<Services>().clone());
        let ids = services::runtime().unwrap().block_on(saved.connections().saved_ids()).unwrap();
        assert_eq!(ids, ["c1".to_string()]);
    }
}

/// P2.7 Task 2: the workspace on the tab store.
mod tab_store {
    use super::*;
    use crate::query::executor::QueryTarget;
    use crate::query::QuerySurface;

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

    fn order(workspace: &Entity<Workspace>, cx: &mut VisualTestContext) -> Vec<String> {
        cx.update(|_, cx| workspace.read(cx).tab_store().read(cx).tabs().iter().map(|tab| tab.id.clone()).collect())
    }

    fn active(workspace: &Entity<Workspace>, cx: &mut VisualTestContext) -> Option<String> {
        cx.update(|_, cx| workspace.read(cx).active_tab_id(cx))
    }

    /// `createTab` appends unless `insertAfterActive` is passed (`QS:2559`), which only the data
    /// open path does with `openDataTabsNextToActive` (`queryStore.switchTab.spec.ts:73-84`). The
    /// insert itself is `TabStore::register` (`register_inserts_after_anchor_behind_pins`).
    #[gpui_kit::test]
    fn new_query_inserts_after_active(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let (workspace, mut cx) = setup(cx, &dir, |_| {});
        let (_a, a) = open(&workspace, &mut cx);
        let (_b, b) = open(&workspace, &mut cx);
        cx.update(|window, cx| workspace.update(cx, |workspace, cx| workspace.activate_tab(&a, window, cx)));
        let (_c, c) = open(&workspace, &mut cx);
        assert_eq!(order(&workspace, &mut cx), [a.clone(), b.clone(), c.clone()], "query tabs append (Vue)");
        assert_eq!(active(&workspace, &mut cx), Some(c.clone()));
        // `query_<n>` is `tabs.length + 1`.
        let titles: Vec<String> = cx.update(|_, cx| {
            workspace.read(cx).tab_store().read(cx).tabs().iter().map(|tab| tab.title.clone()).collect()
        });
        assert_eq!(titles, ["query_1", "query_2", "query_3"]);
        // The pills follow the store order.
        let x = |cx: &mut VisualTestContext, id: &str| {
            let selector: &'static str = Box::leak(format!("tab-pill-{id}").into_boxed_str());
            cx.debug_bounds(selector).expect("pill").origin.x
        };
        assert!(x(&mut cx, &a) < x(&mut cx, &b) && x(&mut cx, &b) < x(&mut cx, &c));
    }

    #[gpui_kit::test]
    fn settings_close_returns_to_previous_surface(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let (workspace, mut cx) = setup(cx, &dir, |_| {});
        let (_a, a) = open(&workspace, &mut cx);
        let (_b, _) = open(&workspace, &mut cx);
        cx.update(|window, cx| workspace.update(cx, |workspace, cx| workspace.activate_tab(&a, window, cx)));
        cx.update(|_, cx| workspace.update(cx, |workspace, cx| workspace.open_settings(cx)));
        cx.run_until_parked();
        assert_eq!(
            cx.update(|_, cx| workspace.read(cx).settings_return_surface()),
            super::super::tab_host::ReturnSurface::Query
        );
        assert_eq!(active(&workspace, &mut cx), None, "the settings page is in front");
        assert!(cx.debug_bounds("tab-pill-settings").is_some());
        let close = cx.debug_bounds("tab-close-settings").unwrap();
        cx.simulate_click(close.center(), Modifiers::none());
        cx.run_until_parked();
        // The remembered tab comes back, not the last one in the strip.
        assert_eq!(active(&workspace, &mut cx), Some(a));
        assert!(!cx.update(|_, cx| workspace.read(cx).settings_open()));
    }

    #[gpui_kit::test]
    fn pressing_a_pill_activates_and_steps_back_from_settings(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let (workspace, mut cx) = setup(cx, &dir, |_| {});
        let (_a, a) = open(&workspace, &mut cx);
        let (_b, b) = open(&workspace, &mut cx);
        cx.update(|_, cx| workspace.update(cx, |workspace, cx| workspace.open_settings(cx)));
        cx.run_until_parked();
        let selector: &'static str = Box::leak(format!("tab-title-{a}").into_boxed_str());
        let pill = cx.debug_bounds(selector).unwrap();
        cx.simulate_click(pill.center(), Modifiers::none());
        cx.run_until_parked();
        assert_eq!(active(&workspace, &mut cx), Some(a.clone()));
        assert!(cx.update(|_, cx| workspace.read(cx).settings_open()), "the page stays open behind");
        // Previous / next walk the store's list.
        cx.update(|_, cx| crate::workspace::init(cx));
        cx.simulate_keystrokes("cmd-}");
        cx.run_until_parked();
        assert_eq!(active(&workspace, &mut cx), Some(b));
    }

    #[test]
    fn result_width_cache_key_follows_vue() {
        assert_eq!(crate::query::result_pane::result_width_cache_key("t1", 2), "result-column-width-t1-2");
    }
}

/// P2.7 Task 3: the tab context menu, the overflow popover, history and the switcher.
mod tab_menu {
    use super::*;
    use crate::query::executor::QueryTarget;
    use crate::query::results::{Outcome, ResultSet};
    use crate::query::QuerySurface;
    use crate::tabs::menu::TabMenuAction;
    use crate::workspace::shortcuts::{TabHistoryBack, TabHistoryForward};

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

    fn open_n(workspace: &Entity<Workspace>, cx: &mut VisualTestContext, n: usize) -> Vec<String> {
        (0..n).map(|_| open(workspace, cx).1).collect()
    }

    /// The tabs of the main group, in strip order.
    fn group_order(workspace: &Entity<Workspace>, cx: &mut VisualTestContext) -> Vec<String> {
        cx.update(|_, cx| workspace.read(cx).tab_store().read(cx).groups()[0].tab_ids.clone())
    }

    fn active(workspace: &Entity<Workspace>, cx: &mut VisualTestContext) -> Option<String> {
        cx.update(|_, cx| workspace.read(cx).active_tab_id(cx))
    }

    fn activate(workspace: &Entity<Workspace>, cx: &mut VisualTestContext, id: &str) {
        let id = id.to_string();
        cx.update(|window, cx| workspace.update(cx, |workspace, cx| workspace.activate_tab(&id, window, cx)));
        cx.run_until_parked();
    }

    /// Right click on a pill, then the row of `action` (`getTabMenuItems`).
    fn pick(workspace: &Entity<Workspace>, cx: &mut VisualTestContext, id: &str, action: TabMenuAction) {
        let pill = cx.debug_bounds(sel(format!("tab-pill-{id}"))).expect("pill");
        cx.simulate_mouse_down(pill.center(), MouseButton::Right, Modifiers::none());
        cx.simulate_mouse_up(pill.center(), MouseButton::Right, Modifiers::none());
        cx.run_until_parked();
        assert!(cx.debug_bounds("context-menu").is_some(), "the menu opens at the pointer");
        let index = cx.update(|_, cx| {
            let group = workspace.read(cx).editor_group().read(cx);
            group.tab_menu_entries(id, cx).iter().position(|entry| entry.action == Some(action)).expect("entry")
        });
        let row = cx.debug_bounds(sel(format!("context-menu-item-{index}"))).expect("menu row");
        cx.simulate_click(row.center(), Modifiers::none());
        cx.run_until_parked();
    }

    /// `closeOtherTabsInGroup`, Left, Right and `closeAllTabsInGroup` stay in the target's pinned or
    /// regular section (`EditorGroupTabBar.vue:1043-1053`).
    #[gpui_kit::test]
    fn close_others_left_right_all_within_section(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let (workspace, mut cx) = setup(cx, &dir, |_| {});
        let ids = open_n(&workspace, &mut cx, 5);
        let (a, b, c, d, e) = (ids[0].clone(), ids[1].clone(), ids[2].clone(), ids[3].clone(), ids[4].clone());
        // `a` is pinned: the pinned section is [a], the regular one [b c d e].
        cx.update(|_, cx| {
            workspace.read(cx).tab_store().clone().update(cx, |store, cx| {
                store.toggle_pinned(&a);
                cx.notify();
            })
        });
        cx.run_until_parked();

        pick(&workspace, &mut cx, &c, TabMenuAction::CloseLeft);
        assert_eq!(group_order(&workspace, &mut cx), [a.clone(), c.clone(), d.clone(), e.clone()], "b only");
        assert_eq!(active(&workspace, &mut cx), Some(e.clone()), "the active tab stays");

        pick(&workspace, &mut cx, &c, TabMenuAction::CloseRight);
        assert_eq!(group_order(&workspace, &mut cx), [a.clone(), c.clone()]);
        assert_eq!(active(&workspace, &mut cx), Some(c.clone()), "the active tab was closing: the target");

        let more = open_n(&workspace, &mut cx, 2);
        assert_eq!(group_order(&workspace, &mut cx).len(), 4);
        pick(&workspace, &mut cx, &c, TabMenuAction::CloseOthers);
        assert_eq!(group_order(&workspace, &mut cx), [a.clone(), c.clone()], "the pinned tab is kept");
        assert_eq!(active(&workspace, &mut cx), Some(c.clone()));
        assert!(more.iter().all(|id| !group_order(&workspace, &mut cx).contains(id)));

        pick(&workspace, &mut cx, &c, TabMenuAction::CloseAll);
        assert_eq!(group_order(&workspace, &mut cx), [a]);
        let _ = (b, d);
    }

    /// Close Left / Right and their disabled states walk the display order, not the stored one
    /// (`tabsToLeftInDisplayOrder`, `TB:1043-1061`, over `sortedRegularTabs`, `TB:457-458`).
    #[gpui_kit::test]
    fn close_left_right_follow_the_sorted_display_order(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let (workspace, mut cx) = setup(cx, &dir, |_| {});
        let ids = open_n(&workspace, &mut cx, 4);
        let (a, b, c, d) = (ids[0].clone(), ids[1].clone(), ids[2].clone(), ids[3].clone());
        cx.update(|_, cx| {
            workspace.read(cx).tab_store().clone().update(cx, |store, cx| {
                for (id, title) in [(&a, "delta"), (&b, "alpha"), (&c, "charlie"), (&d, "bravo")] {
                    store.rename(id, title);
                }
                cx.notify();
            });
            cx.update_global::<EditorSettingsView, _>(|view, _| {
                view.set_raw("tabSortMode", serde_json::Value::String("title-asc".into()))
            });
        });
        cx.run_until_parked();
        let shown = cx.update(|_, cx| workspace.read(cx).editor_group().read(cx).display_order(cx));
        assert_eq!(shown, [b.clone(), d.clone(), c.clone(), a.clone()], "alpha, bravo, charlie, delta");
        let enabled = |cx: &mut VisualTestContext, id: &str, action: TabMenuAction| {
            cx.update(|_, cx| {
                let group = workspace.read(cx).editor_group().read(cx);
                group
                    .tab_menu_entries(id, cx)
                    .iter()
                    .find(|entry| entry.action == Some(action))
                    .expect("entry")
                    .is_enabled()
            })
        };
        // `alpha` is first on screen although it is second in the stored order.
        assert!(!enabled(&mut cx, &b, TabMenuAction::CloseLeft));
        assert!(enabled(&mut cx, &b, TabMenuAction::CloseRight));
        // `delta` is last on screen although it is first in the stored order.
        assert!(enabled(&mut cx, &a, TabMenuAction::CloseLeft));
        assert!(!enabled(&mut cx, &a, TabMenuAction::CloseRight));

        // Left of `charlie` on screen: alpha and bravo; `delta` (stored first) stays.
        pick(&workspace, &mut cx, &c, TabMenuAction::CloseLeft);
        assert_eq!(group_order(&workspace, &mut cx), [a.clone(), c.clone()]);
        // Right of `charlie` on screen: delta.
        pick(&workspace, &mut cx, &c, TabMenuAction::CloseRight);
        assert_eq!(group_order(&workspace, &mut cx), [c]);
    }

    #[gpui_kit::test]
    fn copy_name_copies_display_title_and_toasts(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let (workspace, mut cx) = setup(cx, &dir, |_| {});
        let (_surface, id) = open(&workspace, &mut cx);
        pick(&workspace, &mut cx, &id, TabMenuAction::CopyName);
        let want = cx.update(|_, cx| {
            let store = workspace.read(cx).tab_store().read(cx);
            let en = cx.global::<I18n>();
            let translate = |key: &str, args: &[(&str, &str)]| en.translate(key, args);
            let ctx =
                crate::tabs::presentation::TabCtx { tab: store.tab(&id).unwrap(), connection: None, group_path: None };
            crate::tabs::presentation::display_title(&ctx, false, &translate)
        });
        let copied = cx.read_from_clipboard().and_then(|item| item.text());
        assert_eq!(copied.as_deref(), Some(want.as_str()));
        assert_eq!(cx.update(|_, cx| super::super::title_bar::Toast::message(cx)).as_deref(), Some("Copied"));
    }

    /// `locateTabInSidebar` opens the sidebar first (`App.vue:2701-2705`); the scroll itself is the
    /// sidebar's `locate` (P2.3).
    #[gpui_kit::test]
    fn locate_calls_sidebar_with_tab_target(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let (workspace, mut cx) = setup(cx, &dir, |_| {});
        let (_surface, id) = open(&workspace, &mut cx);
        cx.update(|_, cx| workspace.update(cx, |workspace, cx| workspace.set_sidebar_open(false, cx)));
        cx.run_until_parked();
        assert!(!cx.update(|_, cx| workspace.read(cx).sidebar_open(cx)));
        pick(&workspace, &mut cx, &id, TabMenuAction::Locate);
        assert!(cx.update(|_, cx| workspace.read(cx).sidebar_open(cx)));
        assert!(cx.debug_bounds("app-sidebar").is_some());
    }

    #[gpui_kit::test]
    fn overflow_button_only_when_overflowing_scroll_layout(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let (workspace, mut cx) = setup(cx, &dir, |_| {});
        open_n(&workspace, &mut cx, 3);
        cx.run_until_parked();
        assert!(cx.debug_bounds("tab-overflow-button").is_none(), "three tabs fit");
        open_n(&workspace, &mut cx, 40);
        cx.run_until_parked();
        cx.run_until_parked();
        assert!(cx.debug_bounds("tab-overflow-button").is_some(), "the strip scrolls");
        // The trailing drag region shrinks to make room (`tab-tail-overflow-spacer`).
        let button = cx.debug_bounds("tab-overflow-button").unwrap();
        assert_eq!(f32::from(button.size.width), 32.);
        assert_eq!(f32::from(button.size.height), 32.);
    }

    #[gpui_kit::test]
    fn overflow_search_filters_and_empty_text(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let (workspace, mut cx) = setup(cx, &dir, |_| {});
        let ids = open_n(&workspace, &mut cx, 44);
        cx.run_until_parked();
        cx.run_until_parked();
        let button = cx.debug_bounds("tab-overflow-button").expect("the strip overflows");
        cx.simulate_click(button.center(), Modifiers::none());
        cx.run_until_parked();
        assert!(cx.debug_bounds("tab-overflow-popover").is_some());
        assert!(cx.debug_bounds("tab-overflow-empty").is_none());

        let set_query = |cx: &mut VisualTestContext, query: &'static str| {
            cx.update(|window, cx| {
                let group = workspace.read(cx).editor_group().clone();
                let input = group.read(cx).overflow().search_input().cloned().expect("search input");
                input.update(cx, |input, cx| input.set_value(query, window, cx));
                group.update(cx, |_, cx| cx.notify());
            });
            cx.run_until_parked();
        };
        // The titles are `query_<n>`: `query_4` matches query_4 and query_40..44.
        set_query(&mut cx, "query_4");
        let shown =
            |cx: &mut VisualTestContext, id: &str| cx.debug_bounds(sel(format!("tab-overflow-row-{id}"))).is_some();
        let titles: Vec<String> = cx.update(|_, cx| {
            workspace.read(cx).tab_store().read(cx).tabs().iter().map(|tab| tab.title.clone()).collect()
        });
        for (id, title) in ids.iter().zip(&titles) {
            let expect = title.contains("query_4");
            assert_eq!(shown(&mut cx, id), expect, "{title}");
        }
        set_query(&mut cx, "zzz-no-match");
        assert!(cx.debug_bounds("tab-overflow-empty").is_some(), "No matching tabs");
        assert!(!shown(&mut cx, &ids[0]));
    }

    /// Puts a displayed result on the tab (the surface half of `Mod+W` is P2.4's
    /// `clear_results_clears_once`).
    fn give_result(surface: &Entity<QuerySurface>, cx: &mut VisualTestContext) {
        cx.update(|_, cx| {
            let model = surface.read(cx).result_model().clone();
            // A run opens the pane when the model sees it executing (`settle`): begin and finish apart.
            let ticket =
                model.update(cx, |model, cx| model.update_results(cx, |results| results.begin("select 1", true, None)));
            model.update(cx, |model, cx| {
                model.update_results(cx, |results| {
                    results
                        .finish(&ticket, Outcome::Error(ResultSet::error_result("x", None)), &|key, _| key.to_string());
                })
            })
        });
        cx.run_until_parked();
    }

    #[gpui_kit::test]
    fn mod_w_clears_then_closes(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let (workspace, mut cx) = setup(cx, &dir, |_| {});
        cx.update(|_, cx| crate::workspace::init(cx));
        let (surface, id) = open(&workspace, &mut cx);
        give_result(&surface, &mut cx);
        assert!(cx.update(|_, cx| surface.read(cx).results(cx).displayed().is_some()));
        cx.simulate_keystrokes("cmd-w");
        cx.run_until_parked();
        assert_eq!(group_order(&workspace, &mut cx), [id.clone()], "the first press only clears");
        assert!(cx.update(|_, cx| surface.read(cx).results(cx).displayed().is_none()));
        cx.simulate_keystrokes("cmd-w");
        cx.run_until_parked();
        assert!(group_order(&workspace, &mut cx).is_empty(), "the second press closes the tab");
    }

    #[gpui_kit::test]
    fn mod_w_on_settings_closes_settings(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let (workspace, mut cx) = setup(cx, &dir, |_| {});
        cx.update(|_, cx| crate::workspace::init(cx));
        let (_surface, id) = open(&workspace, &mut cx);
        cx.update(|_, cx| workspace.update(cx, |workspace, cx| workspace.open_settings(cx)));
        cx.run_until_parked();
        cx.simulate_keystrokes("cmd-w");
        cx.run_until_parked();
        assert!(!cx.update(|_, cx| workspace.read(cx).settings_open()));
        assert_eq!(group_order(&workspace, &mut cx), [id.clone()], "the tab stays");
        assert_eq!(active(&workspace, &mut cx), Some(id));
    }

    #[gpui_kit::test]
    fn next_prev_cycle_global_order_from_settings_page(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let (workspace, mut cx) = setup(cx, &dir, |_| {});
        cx.update(|_, cx| crate::workspace::init(cx));
        let ids = open_n(&workspace, &mut cx, 3);
        activate(&workspace, &mut cx, &ids[1]);
        cx.update(|_, cx| workspace.update(cx, |workspace, cx| workspace.open_settings(cx)));
        cx.run_until_parked();
        // From the settings page the step starts at the remembered tab.
        cx.simulate_keystrokes("cmd-}");
        cx.run_until_parked();
        assert_eq!(active(&workspace, &mut cx), Some(ids[2].clone()));
        cx.simulate_keystrokes("cmd-}");
        cx.run_until_parked();
        assert_eq!(active(&workspace, &mut cx), Some(ids[0].clone()), "wraps");
        cx.simulate_keystrokes("cmd-{");
        cx.run_until_parked();
        assert_eq!(active(&workspace, &mut cx), Some(ids[2].clone()), "wraps back");
    }

    #[gpui_kit::test]
    fn switch_to_tab_n(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let (workspace, mut cx) = setup(cx, &dir, |_| {});
        cx.update(|_, cx| crate::workspace::init(cx));
        let ids = open_n(&workspace, &mut cx, 3);
        cx.simulate_keystrokes("cmd-2");
        cx.run_until_parked();
        assert_eq!(active(&workspace, &mut cx), Some(ids[1].clone()));
        cx.simulate_keystrokes("cmd-9");
        cx.run_until_parked();
        assert_eq!(active(&workspace, &mut cx), Some(ids[1].clone()), "no ninth tab: nothing happens");
        cx.simulate_keystrokes("cmd-1");
        cx.run_until_parked();
        assert_eq!(active(&workspace, &mut cx), Some(ids[0].clone()));
    }

    #[gpui_kit::test]
    fn tab_history_back_forward_skips_closed_tabs(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let (workspace, mut cx) = setup(cx, &dir, |_| {});
        cx.update(|_, cx| crate::workspace::init(cx));
        let ids = open_n(&workspace, &mut cx, 3);
        let (a, b, c) = (ids[0].clone(), ids[1].clone(), ids[2].clone());
        // Visits: a, b, c, then a again.
        activate(&workspace, &mut cx, &a);
        cx.update(|_, cx| {
            workspace.update(cx, |workspace, cx| {
                let id = b.clone();
                workspace.tab_store().update(cx, |store, cx| {
                    store.remove(&id);
                    cx.notify();
                });
            })
        });
        cx.run_until_parked();
        cx.dispatch_action(TabHistoryBack);
        cx.run_until_parked();
        assert_eq!(active(&workspace, &mut cx), Some(c.clone()), "back from a lands on c");
        cx.dispatch_action(TabHistoryBack);
        cx.run_until_parked();
        assert_eq!(active(&workspace, &mut cx), Some(a.clone()), "b is closed and skipped");
        cx.dispatch_action(TabHistoryForward);
        cx.run_until_parked();
        assert_eq!(active(&workspace, &mut cx), Some(c), "forward skips b too");
    }

    /// The release path is the real one: the window-root listeners (registered before the window
    /// opens, as `main` does) update the switcher, which hands the commit to the workspace as an
    /// event — no re-entrant workspace update (review B1).
    #[gpui_kit::test]
    fn ctrl_tab_switcher_mru_and_release_activates(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        cx.update(crate::workspace::tab_switcher::register_release_listeners);
        let (workspace, mut cx) = setup(cx, &dir, |_| {});
        cx.update(|_, cx| crate::workspace::init(cx));
        let ids = open_n(&workspace, &mut cx, 3);
        let (a, b, c) = (ids[0].clone(), ids[1].clone(), ids[2].clone());
        cx.simulate_keystrokes("ctrl-tab");
        cx.run_until_parked();
        let switcher = cx.update(|_, cx| workspace.read(cx).tab_switcher().clone());
        let rows = |cx: &mut VisualTestContext| {
            cx.update(|_, cx| switcher.read(cx).rows().iter().map(|row| row.id.clone()).collect::<Vec<_>>())
        };
        assert!(cx.update(|_, cx| switcher.read(cx).is_open()));
        assert!(cx.debug_bounds("tab-switcher").is_some());
        assert_eq!(rows(&mut cx), [c.clone(), b.clone(), a.clone()], "most recently used first");
        assert_eq!(cx.update(|_, cx| switcher.read(cx).selected()), 1, "the previous tab is highlighted");
        // The shortcut again moves on; Shift reverses.
        cx.simulate_keystrokes("ctrl-tab");
        cx.run_until_parked();
        assert_eq!(cx.update(|_, cx| switcher.read(cx).selected()), 2);
        cx.simulate_keystrokes("ctrl-shift-tab");
        cx.run_until_parked();
        assert_eq!(cx.update(|_, cx| switcher.read(cx).selected()), 1);
        cx.simulate_keystrokes("down");
        cx.run_until_parked();
        assert_eq!(cx.update(|_, cx| switcher.read(cx).selected()), 2);
        // Releasing Control commits: `a` comes to the front.
        cx.simulate_event(gpui_kit::ModifiersChangedEvent {
            modifiers: Modifiers::none(),
            capslock: gpui_kit::Capslock::default(),
        });
        cx.run_until_parked();
        assert!(!cx.update(|_, cx| switcher.read(cx).is_open()));
        assert_eq!(active(&workspace, &mut cx), Some(a));

        // Escape cancels and keeps the tab.
        cx.simulate_keystrokes("ctrl-tab");
        cx.run_until_parked();
        assert!(cx.update(|_, cx| switcher.read(cx).is_open()));
        cx.simulate_keystrokes("escape");
        cx.run_until_parked();
        assert!(!cx.update(|_, cx| switcher.read(cx).is_open()));
        assert_eq!(active(&workspace, &mut cx), Some(ids[0].clone()));

        // A row click commits through the same event path.
        cx.simulate_keystrokes("ctrl-tab");
        cx.run_until_parked();
        let row = format!("tab-switcher-row-{c}");
        let bounds = cx.debug_bounds(Box::leak(row.into_boxed_str())).expect("row c");
        cx.simulate_click(bounds.center(), Modifiers::control());
        cx.run_until_parked();
        assert!(!cx.update(|_, cx| switcher.read(cx).is_open()));
        assert_eq!(active(&workspace, &mut cx), Some(c));
    }

    /// Vue's `keyup` listener is on `window` (`App.vue:3411`), so releasing Control commits even
    /// when the focus is inside a modal dialog; GPUI's `Root` dialog layer is not under the
    /// workspace node, so the listeners sit on the root surface (review B6).
    #[gpui_kit::test]
    fn ctrl_tab_switcher_release_commits_with_focus_in_a_dialog(cx: &mut TestAppContext) {
        use gpui_kit::component::WindowExt as _;
        use gpui_kit::prelude::*;
        let dir = tempfile::tempdir().unwrap();
        cx.update(crate::workspace::tab_switcher::register_release_listeners);
        let (workspace, mut cx) = setup(cx, &dir, |_| {});
        cx.update(|_, cx| crate::workspace::init(cx));
        let ids = open_n(&workspace, &mut cx, 2);
        let field = cx.update(|_, cx| cx.focus_handle());
        let inside = field.clone();
        cx.update(|window, cx| {
            window.open_dialog(cx, move |dialog, _, _| {
                dialog.child(
                    gpui_kit::div()
                        .debug_selector(|| "switcher-test-dialog-field".into())
                        .track_focus(&inside)
                        .child("field"),
                )
            })
        });
        cx.run_until_parked();
        cx.update(|window, cx| window.focus(&field, cx));
        cx.run_until_parked();
        assert!(cx.update(|window, _| field.is_focused(window)), "the focus is inside the dialog");
        cx.simulate_keystrokes("ctrl-tab");
        cx.run_until_parked();
        let switcher = cx.update(|_, cx| workspace.read(cx).tab_switcher().clone());
        assert!(cx.update(|_, cx| switcher.read(cx).is_open()), "the shortcut opens over a dialog");
        cx.simulate_event(gpui_kit::ModifiersChangedEvent {
            modifiers: Modifiers::none(),
            capslock: gpui_kit::Capslock::default(),
        });
        cx.run_until_parked();
        assert!(!cx.update(|_, cx| switcher.read(cx).is_open()), "release commits");
        assert_eq!(active(&workspace, &mut cx), Some(ids[0].clone()), "the previous tab is active");
    }
}

/// P3.8 Task 2: Execute SQL File's entry points over the scripted backend (`SqlFileTestBackend`).
mod sql_file {
    use std::rc::Rc;

    use dbx_core::models::connection::ConnectionConfig;
    use gpui_kit::{Entity, Modifiers, TestAppContext, VisualTestContext};
    use serde_json::json;

    use super::super::Workspace;
    use super::setup;
    use crate::services::{self, Services};
    use crate::sidebar::view::SidebarEvent;
    use crate::sql_file_dialog::backend::{SqlFileBackend, SqlFileTestBackend};
    use crate::sql_file_dialog::model::SqlFilePrefill;
    use crate::sql_file_dialog::view::tests::FakeSqlFileBackend;
    use crate::sql_file_dialog::view::SqlFileDialog;

    fn config(id: &str, db_type: &str) -> ConnectionConfig {
        serde_json::from_value(json!({
            "id": id, "name": id, "db_type": db_type, "host": "127.0.0.1", "port": 3306,
            "username": "root", "password": "",
        }))
        .expect("config")
    }

    fn save(services: &Services, configs: &[ConnectionConfig]) {
        services::runtime().unwrap().block_on(services.connections().save_all(configs)).unwrap();
    }

    fn with_fake(cx: &mut VisualTestContext) -> Rc<FakeSqlFileBackend> {
        let fake = Rc::new(FakeSqlFileBackend::default());
        let backend: Rc<dyn SqlFileBackend> = fake.clone();
        cx.update(|_, cx| cx.set_global(SqlFileTestBackend(backend)));
        fake
    }

    fn click(cx: &mut VisualTestContext, selector: &'static str) {
        let bounds = cx.debug_bounds(selector).unwrap_or_else(|| panic!("{selector} is not rendered"));
        cx.simulate_click(bounds.center(), Modifiers::none());
        cx.run_until_parked();
    }

    /// The toolbar's More → Execute SQL File.
    fn toolbar_open(cx: &mut VisualTestContext) {
        click(cx, "toolbar-more");
        click(cx, "toolbar-more-sql-file");
    }

    fn dialog(workspace: &Entity<Workspace>, cx: &mut VisualTestContext) -> Option<Entity<SqlFileDialog>> {
        cx.update(|_, cx| workspace.read(cx).sql_file_dialog().cloned())
    }

    fn target(dialog: &Entity<SqlFileDialog>, cx: &mut VisualTestContext) -> (String, String, Vec<String>) {
        cx.update(|_, cx| {
            let dialog = dialog.read(cx);
            (
                dialog.connection_id().to_string(),
                dialog.database().to_string(),
                dialog.previews().iter().map(|preview| preview.file_path.clone()).collect(),
            )
        })
    }

    /// `TB:449`: `disabled: !hasSqlFileConnections` (`raw.sqlFile`).
    #[gpui_kit::test]
    fn more_menu_sql_file_disabled_without_sql_connections(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let (workspace, mut cx) = setup(cx, &dir, |services| save(services, &[config("r1", "redis")]));
        with_fake(&mut cx);
        toolbar_open(&mut cx);
        assert!(dialog(&workspace, &mut cx).is_none(), "the row is disabled");
    }

    #[gpui_kit::test]
    fn more_menu_sql_file_opens_dialog(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let (workspace, mut cx) = setup(cx, &dir, |services| save(services, &[config("c1", "mysql")]));
        with_fake(&mut cx);
        toolbar_open(&mut cx);
        let dialog = dialog(&workspace, &mut cx).expect("the dialog opens");
        assert!(cx.update(|_, cx| dialog.read(cx).is_open()));
        assert!(cx.debug_bounds("sql-file-dialog").is_some());
        assert!(cx.debug_bounds("toolbar-more-menu").is_none(), "the menu closed");
        // `resolveInitialConnectionId`: the first SQL connection without a prefill.
        assert_eq!(target(&dialog, &mut cx).0, "c1");
    }

    /// R3 (`DS:205-207`): closing forgets the prefilled file only, so a toolbar open keeps the target.
    #[gpui_kit::test]
    fn toolbar_open_reuses_last_prefill_without_file(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let (workspace, mut cx) =
            setup(cx, &dir, |services| save(services, &[config("c1", "mysql"), config("c2", "mysql")]));
        let fake = with_fake(&mut cx);
        let prefill = SqlFilePrefill {
            connection_id: Some("c2".into()),
            database: Some("crm".into()),
            file_path: Some("/tmp/a.sql".into()),
        };
        cx.update(|window, cx| workspace.update(cx, |w, cx| w.open_sql_file_dialog(Some(prefill), window, cx)));
        cx.run_until_parked();
        let dialog = dialog(&workspace, &mut cx).expect("open");
        assert_eq!(target(&dialog, &mut cx), ("c2".into(), "crm".into(), vec!["/tmp/a.sql".to_string()]));
        cx.update(|_, cx| dialog.update(cx, |dialog, cx| dialog.request_close(cx)));
        cx.run_until_parked();
        assert!(!cx.update(|_, cx| dialog.read(cx).is_open()));
        assert!(cx.debug_bounds("sql-file-dialog").is_none());
        let last = cx.update(|_, cx| workspace.read(cx).last_sql_file_prefill().clone());
        assert_eq!(
            last,
            SqlFilePrefill { connection_id: Some("c2".into()), database: Some("crm".into()), file_path: None }
        );
        toolbar_open(&mut cx);
        assert_eq!(target(&dialog, &mut cx), ("c2".into(), "crm".into(), Vec::new()));
        assert_eq!(fake.count("preview:"), 1, "the forgotten file is not read again");
    }

    /// `STR:60-66`: the sidebar entry opens the dialog on the row's connection and database.
    #[gpui_kit::test]
    fn sidebar_run_sql_file_prefills_connection_and_database(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let (workspace, mut cx) =
            setup(cx, &dir, |services| save(services, &[config("c1", "mysql"), config("c2", "mysql")]));
        let fake = with_fake(&mut cx);
        let tree = cx.update(|_, cx| workspace.read(cx).sidebar_tree().clone());
        cx.update(|_, cx| {
            tree.update(cx, |_, cx| {
                cx.emit(SidebarEvent::RunSqlFile { connection_id: "c2".into(), database: "crm".into() })
            })
        });
        cx.run_until_parked();
        let dialog = dialog(&workspace, &mut cx).expect("open");
        assert_eq!(target(&dialog, &mut cx), ("c2".into(), "crm".into(), Vec::new()));
        assert_eq!(fake.count("connect:c2"), 1, "the databases load for the prefilled connection");
        assert!(cx.debug_bounds("sql-file-dialog").is_some());
    }
}

/// P3.9 Task 8: Data Transfer's toolbar button and overflow row (`AppToolbar.vue:421-427`, `:562-566`).
mod transfer {
    use std::rc::Rc;

    use dbx_core::models::connection::ConnectionConfig;
    use gpui_kit::{Entity, Modifiers, TestAppContext, VisualTestContext};
    use serde_json::json;

    use super::super::title_bar::{more_items, ToolbarItem};
    use super::super::transfer_flow::LastTransferDialog;
    use super::super::UNBUILT_ACTIONS;
    use super::{put_editor_settings, setup};
    use crate::data_transfer::backend::{TransferBackend, TransferTestBackend};
    use crate::data_transfer::dialog::DataTransferDialog;
    use crate::data_transfer::test_support::ScriptedBackend;
    use crate::services::{self, Services};
    use crate::settings::editor::EditorSettingsView;

    fn config(id: &str, db_type: &str) -> ConnectionConfig {
        serde_json::from_value(json!({
            "id": id, "name": id, "db_type": db_type, "host": "127.0.0.1", "port": 3306,
            "username": "root", "password": "",
        }))
        .expect("config")
    }

    fn save(services: &Services, configs: &[ConnectionConfig]) {
        services::runtime().unwrap().block_on(services.connections().save_all(configs)).unwrap();
    }

    fn with_scripted(cx: &mut VisualTestContext) -> Rc<ScriptedBackend> {
        let backend = Rc::new(ScriptedBackend::default());
        let shared: Rc<dyn TransferBackend> = backend.clone();
        cx.update(|_, cx| {
            cx.set_global(TransferTestBackend(shared));
            // Closed Root dialogs leave the tree at once (the test clock does not advance).
            cx.set_reduce_motion(true);
        });
        backend
    }

    fn click(cx: &mut VisualTestContext, selector: &'static str) {
        let bounds = cx.debug_bounds(selector).unwrap_or_else(|| panic!("{selector} is not rendered"));
        cx.simulate_click(bounds.center(), Modifiers::none());
        cx.run_until_parked();
    }

    fn opened(cx: &mut VisualTestContext) -> Option<Entity<DataTransferDialog>> {
        cx.update(|_, cx| cx.try_global::<LastTransferDialog>().and_then(|last| last.0.upgrade()))
    }

    /// R8 (`TB:563`): no connection, no transfer.
    #[gpui_kit::test]
    fn toolbar_data_transfer_disabled_without_connections(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let (workspace, mut cx) = setup(cx, &dir, |_| {});
        with_scripted(&mut cx);
        assert!(!cx.update(|_, cx| workspace.read(cx).can_open_data_transfer()));
        click(&mut cx, "toolbar-data-transfer");
        assert!(opened(&mut cx).is_none(), "no connection, no dialog");
        assert!(cx.debug_bounds("transfer-dialog").is_none());
    }

    /// R8: the button follows `hasConnections`, whatever the connections' types are (a Redis connection
    /// has no transfer support, and still enables it).
    #[gpui_kit::test]
    fn toolbar_data_transfer_enabled_with_any_connection(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let (workspace, mut cx) = setup(cx, &dir, |services| save(services, &[config("r1", "redis")]));
        with_scripted(&mut cx);
        assert!(cx.update(|_, cx| workspace.read(cx).can_open_data_transfer()));
        click(&mut cx, "toolbar-data-transfer");
        assert!(opened(&mut cx).is_some());
    }

    #[gpui_kit::test]
    fn toolbar_opens_blank_dialog(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let (_workspace, mut cx) = setup(cx, &dir, |services| save(services, &[config("c1", "mysql")]));
        with_scripted(&mut cx);
        click(&mut cx, "toolbar-data-transfer");
        let dialog = opened(&mut cx).expect("the dialog opens");
        assert!(cx.debug_bounds("transfer-dialog").is_some(), "drawn on the dialog layer");
        cx.update(|_, cx| {
            let form = dialog.read(cx).form();
            assert!(form.source.connection_id.is_empty() && form.target.connection_id.is_empty());
            assert!(form.selected_tables().is_empty());
        });
    }

    /// `DS:143-145` (`watch(showTransferDialog)`): closing clears the prefill, so the next open is blank.
    #[gpui_kit::test]
    fn closing_transfer_dialog_clears_prefill(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let (workspace, mut cx) = setup(cx, &dir, |services| save(services, &[config("c1", "mysql")]));
        let backend = with_scripted(&mut cx);
        backend.set_databases("c1", &["shop"]);
        let prefill = crate::data_transfer::dialog::TransferPrefill {
            connection_id: Some("c1".into()),
            database: Some("shop".into()),
            ..Default::default()
        };
        cx.update(|window, cx| workspace.update(cx, |w, cx| w.open_data_transfer(prefill, window, cx)));
        cx.run_until_parked();
        let dialog = opened(&mut cx).expect("open");
        assert_eq!(cx.update(|_, cx| dialog.read(cx).form().source.connection_id.clone()), "c1");
        click(&mut cx, "transfer-cancel");
        assert!(cx.debug_bounds("transfer-dialog").is_none(), "Cancel closes the layer");

        click(&mut cx, "toolbar-data-transfer");
        let reopened = opened(&mut cx).expect("reopened");
        assert_ne!(reopened.entity_id(), dialog.entity_id(), "a fresh dialog");
        assert!(cx.update(|_, cx| reopened.read(cx).form().source.connection_id.is_empty()), "the prefill is gone");
    }

    /// The overflow row (`AppToolbar.vue:421-427`): with the button hidden by `toolbarItems`, "Data
    /// Transfer" leads the More menu and opens the dialog.
    #[gpui_kit::test]
    fn toolbar_overflow_row_built(cx: &mut TestAppContext) {
        assert!(ToolbarItem::DataTransfer.built());
        let hidden = EditorSettingsView::from_stored(
            Some(&json!({ "toolbarItems": { "dataTransfer": false } })),
            crate::settings::editor::Platform::current(),
        )
        .toolbar_items();
        assert_eq!(more_items(&hidden).first(), Some(&ToolbarItem::DataTransfer));

        let dir = tempfile::tempdir().unwrap();
        let (_workspace, mut cx) = setup(cx, &dir, |services| {
            put_editor_settings(services, json!({ "toolbarItems": { "dataTransfer": false } }));
            save(services, &[config("c1", "mysql")]);
        });
        with_scripted(&mut cx);
        assert!(cx.debug_bounds("toolbar-data-transfer").is_none(), "hidden from the bar");
        click(&mut cx, "toolbar-more");
        click(&mut cx, "toolbar-more-data-transfer");
        assert!(opened(&mut cx).is_some(), "the overflow row opens the dialog");
        assert!(cx.debug_bounds("toolbar-more-menu").is_none(), "the menu closed");
    }

    /// `watch(open)` (`DTD:895-901`) cancels the submission on every close, Esc included. The layer's own
    /// close never calls `cancel_pending_transfer`, so the release of the dialog (`Drop`) must do it.
    #[gpui_kit::test]
    fn escape_during_preview_starts_nothing(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let (workspace, mut cx) =
            setup(cx, &dir, |services| save(services, &[config("c1", "mysql"), config("c2", "mysql")]));
        let backend = with_scripted(&mut cx);
        backend.set_databases("c1", &["shop"]);
        backend.set_databases("c2", &["wh"]);
        backend.set_tables("c1", "shop", "shop", &["orders"]);
        let prefill = crate::data_transfer::dialog::TransferPrefill {
            connection_id: Some("c1".into()),
            database: Some("shop".into()),
            tables: vec!["orders".into()],
            target_connection_id: Some("c2".into()),
            target_database: Some("wh".into()),
            ..Default::default()
        };
        cx.update(|window, cx| workspace.update(cx, |w, cx| w.open_data_transfer(prefill, window, cx)));
        cx.run_until_parked();
        let dialog = opened(&mut cx).expect("open");
        assert!(cx.update(|_, cx| dialog.read(cx).form().can_start()), "the prefill is startable");
        let gate = backend.hold_preview();
        cx.update(|window, cx| dialog.update(cx, |dialog, cx| dialog.request_start(window, cx)));
        cx.run_until_parked();
        assert_eq!(backend.preview_count(), 1);

        // Only the layer holds the dialog from here: Esc closes it and the entity is released.
        let weak = dialog.downgrade();
        drop(dialog);
        cx.simulate_keystrokes("escape");
        cx.run_until_parked();
        assert!(cx.debug_bounds("transfer-dialog").is_none(), "Esc closed the layer");
        assert!(weak.upgrade().is_none(), "nothing keeps the dialog alive");

        let _ = gate.send(Ok(crate::data_transfer::test_support::no_owners()));
        cx.run_until_parked();
        assert!(!cx.update(|_, cx| crate::connection_dialog::modal_queue::has_active(cx)), "no prompt appears");
        assert_eq!(backend.start_count(), 0);
    }

    #[test]
    fn unbuilt_actions_no_longer_lists_data_transfer() {
        assert!(!UNBUILT_ACTIONS.contains(&"toolbar-data-transfer"));
        let gaps = std::fs::read_to_string(format!("{}/../../docs/gpui/parity-gaps.md", super::CRATE)).unwrap();
        let section = gaps.split("## Workspace shell").nth(1).unwrap().split("\n## ").next().unwrap();
        assert!(!section.contains("`toolbar-data-transfer`"), "the row is removed");
    }
}

/// P4.5 Task 5: the ER diagram and Field Lineage hand a table to a new data tab and the diagram closes (R8,
/// `useNavigationTargets.ts:354-366`).
mod diagram {
    use gpui_kit::TestAppContext;

    use super::{setup, sqlite_config};
    use crate::diagram::dialog::{DiagramPrefill, OpenTableTarget};
    use crate::diagram::lineage_dialog::LineageOpenTarget;
    use crate::services;

    fn target(table: &str, table_type: &str) -> OpenTableTarget {
        OpenTableTarget {
            connection_id: "c1".into(),
            database: "main".into(),
            schema: None,
            catalog: None,
            table_name: table.into(),
            table_type: table_type.into(),
            column_name: None,
        }
    }

    #[gpui_kit::test]
    fn workspace_opens_data_tab_for_open_table_target(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("shop.db");
        {
            let db = rusqlite::Connection::open(&file).unwrap();
            db.execute("create table users (id integer primary key)", []).unwrap();
            db.execute("create view active_users as select id from users", []).unwrap();
        }
        let host = file.to_string_lossy().to_string();
        let (workspace, mut cx) = setup(cx, &dir, |services| {
            let configs = [sqlite_config("c1", "Shop", &host)];
            services::runtime().unwrap().block_on(services.connections().save_all(&configs)).unwrap();
        });

        // The dialog is open on the connection (the real backend: nothing here waits for it).
        cx.update(|window, cx| {
            workspace.update(cx, |workspace, cx| {
                let prefill =
                    DiagramPrefill { connection_id: "c1".into(), database: "main".into(), ..Default::default() };
                workspace.open_diagram_dialog(prefill, window, cx)
            })
        });
        cx.run_until_parked();
        let dialog = cx.update(|_, cx| workspace.read(cx).diagram_dialog().cloned()).expect("the dialog is kept");
        assert!(cx.update(|_, cx| dialog.read(cx).is_open()));

        // The hand-off closes it and opens the table as a new data tab.
        cx.update(|window, cx| {
            workspace.update(cx, |workspace, cx| workspace.open_table_target(target("users", "TABLE"), window, cx))
        });
        cx.run_until_parked();
        assert!(!cx.update(|_, cx| dialog.read(cx).is_open()), "the diagram closed");
        let tables = |cx: &mut gpui_kit::VisualTestContext| -> Vec<String> {
            cx.update(|_, cx| {
                workspace
                    .read(cx)
                    .data_surfaces(cx)
                    .into_iter()
                    .map(|(_, surface)| surface.read(cx).target().table_name.clone())
                    .collect()
            })
        };
        assert_eq!(tables(&mut cx), ["users"]);

        // A view hands over as a view, in another new tab (`forceNew`): the same table again is a second tab.
        cx.update(|window, cx| {
            workspace
                .update(cx, |workspace, cx| workspace.open_table_target(target("active_users", "VIEW"), window, cx))
        });
        cx.run_until_parked();
        cx.update(|window, cx| {
            workspace.update(cx, |workspace, cx| workspace.open_table_target(target("users", "TABLE"), window, cx))
        });
        cx.run_until_parked();
        assert_eq!(tables(&mut cx), ["users", "active_users", "users"]);
    }

    /// Vue sets no `interact-outside` guard, so a press on the backdrop closes the dialog (end-fix (d)).
    #[gpui_kit::test]
    fn outside_press_closes_the_dialog(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let (workspace, mut cx) = setup(cx, &dir, |_| {});
        cx.update(|window, cx| {
            workspace.update(cx, |workspace, cx| {
                let prefill = DiagramPrefill::default();
                workspace.open_diagram_dialog(prefill, window, cx)
            })
        });
        cx.run_until_parked();
        let dialog = cx.update(|_, cx| workspace.read(cx).diagram_dialog().cloned()).expect("the dialog is kept");
        assert!(cx.update(|_, cx| dialog.read(cx).is_open()));
        // The dialog covers 94 % of the window and is centred: the left margin is backdrop (the strip under
        // the title bar height is not dismissable, so not the corner).
        cx.simulate_click(gpui_kit::point(gpui_kit::px(2.), gpui_kit::px(400.)), gpui_kit::Modifiers::none());
        cx.run_until_parked();
        assert!(!cx.update(|_, cx| dialog.read(cx).is_open()), "the outside press closed the diagram");
    }

    /// Field Lineage's target is the same request (`openLineageTarget`).
    #[test]
    fn lineage_target_converts_field_for_field() {
        let converted: OpenTableTarget = LineageOpenTarget {
            connection_id: "c1".into(),
            database: "main".into(),
            schema: Some("public".into()),
            catalog: Some("cat".into()),
            table_name: "orders".into(),
            table_type: "VIEW".into(),
            column_name: Some("id".into()),
        }
        .into();
        assert_eq!(
            converted,
            OpenTableTarget {
                connection_id: "c1".into(),
                database: "main".into(),
                schema: Some("public".into()),
                catalog: Some("cat".into()),
                table_name: "orders".into(),
                table_type: "VIEW".into(),
                column_name: Some("id".into()),
            }
        );
    }
}
