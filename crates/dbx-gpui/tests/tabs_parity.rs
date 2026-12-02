//! Replays the Vue tab rules recorded by `scripts/gpui/tabs-parity.mjs`
//! (`tests/fixtures/tabs-parity.json`) against `dbx_gpui::tabs`.
//!
//! Task 1 of P2.7 covers presentation (titles, tooltips, mode labels, icons, colour wash, dirty style)
//! and the close-action state. Later tasks extend this file with their own sections (menus,
//! navigation history, persistence, result cache, history, library).

use std::sync::OnceLock;

use dbx_core::models::connection::ConnectionConfig;
use dbx_gpui::i18n::{I18n, Locale};
use dbx_gpui::sidebar::layout::SidebarLayout;
use dbx_gpui::tabs::model::{close_all_state, close_others_state, ExternalLink, TabMode, TabRecord};
use dbx_gpui::tabs::presentation::{
    colour_wash, connection_group_path, database_icon_type, dirty_title_style, display_title, icon_tone, mode_label,
    tooltip_lines, TabCtx,
};
use serde_json::{json, Map, Value};

const FIXTURE: &str = include_str!("fixtures/tabs-parity.json");

fn fixture() -> &'static Value {
    static CELL: OnceLock<Value> = OnceLock::new();
    CELL.get_or_init(|| serde_json::from_str(FIXTURE).expect("fixture is JSON"))
}

fn cases(name: &str) -> &'static Vec<Value> {
    fixture()[name].as_array().unwrap_or_else(|| panic!("fixture lacks {name}"))
}

fn text(value: &Value) -> &str {
    value.as_str().unwrap_or("")
}

fn english(key: &str, args: &[(&str, &str)]) -> String {
    static TABLE: OnceLock<I18n> = OnceLock::new();
    TABLE.get_or_init(|| I18n::new(Locale::En)).translate(key, args)
}

/// Collects mismatches so one run shows many, then fails once.
struct Failures(Vec<String>);

impl Failures {
    fn new() -> Self {
        Self(Vec::new())
    }

    fn check<T: PartialEq + std::fmt::Debug>(&mut self, label: impl FnOnce() -> String, got: T, want: T) {
        if got != want {
            self.0.push(format!("{}\n   got  {got:?}\n   want {want:?}", label()));
        }
    }

    fn finish(self, what: &str) {
        let total = self.0.len();
        assert!(
            total == 0,
            "{what}: {total} mismatches, first {}:\n{}",
            total.min(12),
            self.0.iter().take(12).cloned().collect::<Vec<_>>().join("\n")
        );
    }
}

fn config(fields: &Value) -> ConnectionConfig {
    let mut base =
        json!({ "id": "c1", "name": "C", "db_type": "mysql", "host": "h", "port": 1, "username": "u", "password": "" });
    if let (Some(base), Some(fields)) = (base.as_object_mut(), fields.as_object()) {
        for (key, value) in fields {
            base.insert(key.clone(), value.clone());
        }
    }
    serde_json::from_value(base).expect("config deserializes")
}

fn connection_of(id: &str) -> Option<ConnectionConfig> {
    fixture()["connections"].get(id).map(config)
}

/// A Vue `QueryTab` stand-in as a `TabRecord`: modelled fields on the struct, the rest in `extra`
/// under their Vue names, as a restored Tauri tab arrives.
fn record(tab: &Value) -> TabRecord {
    let opt = |key: &str| tab.get(key).and_then(Value::as_str).map(str::to_string);
    let mut record = TabRecord::blank(
        text(&tab["id"]).to_string(),
        0,
        text(&tab["connectionId"]),
        text(&tab["database"]),
        TabMode::from_vue(text(&tab["mode"])),
    );
    record.title = text(&tab["title"]).to_string();
    record.custom_title = tab["customTitle"].as_bool() == Some(true);
    record.sql = text(&tab["sql"]).to_string();
    record.catalog = opt("catalog");
    record.schema = opt("schema");
    record.saved_sql_id = opt("savedSqlId");
    record.table_name = tab["tableMeta"]["tableName"].as_str().map(str::to_string);
    record.table_comment = opt("tableComment");
    let path = opt("externalSqlPath");
    let missing = tab["externalSqlFileMissing"].as_bool() == Some(true);
    if path.is_some() || missing {
        record.external =
            Some(ExternalLink { path: path.unwrap_or_default(), version: None, ignored_version: None, missing });
    }
    let mut extra = Map::new();
    for key in ["tableMeta", "objectBrowser", "objectSource", "mongoBucket", "workspaceBranch"] {
        if let Some(value) = tab.get(key) {
            extra.insert(key.to_string(), value.clone());
        }
    }
    record.extra = extra;
    record
}

fn layout() -> SidebarLayout {
    SidebarLayout::from_value(Some(&fixture()["sidebarLayout"]))
}

fn tab_json(id: &str) -> &'static Value {
    fixture()["tabs"]
        .as_array()
        .unwrap()
        .iter()
        .find(|tab| text(&tab["id"]) == id)
        .unwrap_or_else(|| panic!("no tab {id}"))
}

/// The group path as the tooltip takes it: `findConnectionGroupPath` joined with `" / "`.
fn group_path(connection_id: &str) -> Option<String> {
    connection_group_path(&layout(), connection_id).map(|path| path.join(" / "))
}

#[test]
fn display_title_matches_vue() {
    let mut failures = Failures::new();
    let cases = cases("displayTitle");
    assert_eq!(cases.len(), 152);
    for case in cases {
        let json = tab_json(text(&case["tabId"]));
        let tab = record(json);
        let connection = connection_of(&tab.connection_id);
        let compact = case["compact"].as_bool() == Some(true);
        let ctx = TabCtx { tab: &tab, connection: connection.as_ref(), group_path: None };
        failures.check(
            || format!("displayTitle {} compact={compact}", tab.id),
            display_title(&ctx, compact, &english),
            text(&case["title"]).to_string(),
        );
    }
    failures.finish("display_title_matches_vue");
}

#[test]
fn tooltip_lines_match_vue() {
    let mut failures = Failures::new();
    let cases = cases("presentation");
    assert_eq!(cases.len(), 76);
    for case in cases {
        let tab = record(tab_json(text(&case["tabId"])));
        let connection = connection_of(&tab.connection_id);
        let path = group_path(&tab.connection_id);
        let ctx = TabCtx { tab: &tab, connection: connection.as_ref(), group_path: path.as_deref() };
        let got: Vec<(String, String)> = tooltip_lines(&ctx, &english);
        let want: Vec<(String, String)> = case["tooltipLines"]
            .as_array()
            .unwrap()
            .iter()
            .map(|line| (text(&line["label"]).to_string(), text(&line["value"]).to_string()))
            .collect();
        failures.check(|| format!("tooltip {}", tab.id), got, want);

        // The group row: a path joins with " / ", a top-level connection shows the "ungrouped" label.
        let want_group = case["connectionGroup"].as_str().map(str::to_string);
        let got_group = path.map(|p| if p.is_empty() { english("connectionGroup.ungroupedLabel", &[]) } else { p });
        failures.check(|| format!("connectionGroup {}", tab.id), got_group, want_group);
    }
    failures.finish("tooltip_lines_match_vue");
}

#[test]
fn mode_label_matches_vue() {
    let mut failures = Failures::new();
    for case in cases("presentation") {
        let tab = record(tab_json(text(&case["tabId"])));
        let connection = connection_of(&tab.connection_id);
        let ctx = TabCtx { tab: &tab, connection: connection.as_ref(), group_path: None };
        failures.check(
            || format!("modeLabel {}", tab.id),
            mode_label(&ctx, &english),
            text(&case["modeLabel"]).to_string(),
        );
    }
    failures.finish("mode_label_matches_vue");
}

#[test]
fn icon_type_and_tone_match_vue() {
    let mut failures = Failures::new();
    for case in cases("presentation") {
        let tab = record(tab_json(text(&case["tabId"])));
        let connection = connection_of(&tab.connection_id);
        let ctx = TabCtx { tab: &tab, connection: connection.as_ref(), group_path: None };
        failures.check(
            || format!("databaseIconType {}", tab.id),
            database_icon_type(&ctx),
            text(&case["databaseIconType"]).to_string(),
        );
        failures.check(|| format!("iconClass {}", tab.id), icon_tone(&ctx).class(), text(&case["iconClass"]));
        // `isPreviewTab`, and `databaseDisplayNameForTab`.
        failures.check(
            || format!("isPreview {}", tab.id),
            connection.as_ref().is_some_and(|c| c.name.starts_with("[Preview]")),
            case["isPreview"].as_bool() == Some(true),
        );
        failures.check(
            || format!("databaseDisplayName {}", tab.id),
            dbx_gpui::query::target::database_display_name(connection.as_ref(), &tab.database, &english),
            text(&case["databaseDisplayName"]).to_string(),
        );
    }
    failures.finish("icon_type_and_tone_match_vue");
}

/// The CSS property map `tabColorStyle` returns, rebuilt from a `Wash`.
fn wash_as_css(wash: &dbx_gpui::tabs::presentation::Wash) -> Option<Value> {
    if wash.is_empty() {
        return None;
    }
    let rgba = |(colour, alpha): &(String, f32)| {
        if colour == "foreground" {
            return "color-mix(in srgb, var(--foreground) 18%, var(--background))".to_string();
        }
        let channel = |at: usize| u8::from_str_radix(&colour[at..at + 2], 16).unwrap();
        format!("rgba({}, {}, {}, {alpha})", channel(1), channel(3), channel(5))
    };
    let mut css = Map::new();
    if let Some(fill) = &wash.background {
        css.insert("--app-tab-background".into(), json!(rgba(fill)));
    }
    if let Some(fill) = &wash.hover {
        css.insert("--app-tab-hover-background".into(), json!(rgba(fill)));
    }
    if wash.inset_indicator {
        css.insert("boxShadow".into(), json!("inset 0 -2px 0 color-mix(in srgb, var(--foreground) 72%, transparent)"));
    }
    if let Some(fill) = &wash.border {
        css.insert("borderColor".into(), json!(rgba(fill)));
    }
    if wash.ring_border {
        css.insert("borderColor".into(), json!("var(--ring)"));
    }
    Some(Value::Object(css))
}

#[test]
fn colour_wash_matches_vue() {
    let mut failures = Failures::new();
    let cases = cases("colorStyle");
    assert_eq!(cases.len(), 16);
    for case in cases {
        let active = case["active"].as_bool() == Some(true);
        let classic = case["classic"].as_bool() == Some(true);
        let wash = colour_wash(case["color"].as_str(), active, classic);
        let want = (!case["style"].is_null()).then(|| case["style"].clone());
        failures.check(
            || format!("colorStyle {} active={active} classic={classic}", case["connectionId"]),
            wash_as_css(&wash),
            want,
        );
    }
    failures.finish("colour_wash_matches_vue");
}

#[test]
fn dirty_style_matches_vue() {
    let mut failures = Failures::new();
    let cases = cases("dirtyTitleStyle");
    assert_eq!(cases.len(), 2);
    for case in cases {
        let dirty = case["dirty"].as_bool() == Some(true);
        let got = dirty_title_style(dirty).map(|style| {
            json!({
                "fontStyle": if style.italic { "italic" } else { "normal" },
                "fontWeight": style.font_weight,
                "transform": format!("skewX({}deg)", style.skew_x_deg),
                "transformOrigin": "left center",
            })
        });
        let want = (!case["style"].is_null()).then(|| case["style"].clone());
        failures.check(|| format!("dirtyTitleStyle {dirty}"), got, want);
    }
    failures.finish("dirty_style_matches_vue");
}

#[test]
fn close_actions_match_vue() {
    let mut failures = Failures::new();
    let cases = cases("closeActions");
    assert_eq!(cases.len(), 12);
    for case in cases {
        let ids: Vec<String> = case["tabIds"].as_array().unwrap().iter().map(|id| text(id).to_string()).collect();
        let active = case["activeTabId"].as_str();
        let target = text(&case["targetTabId"]);
        let (tabs, next_active) = close_others_state(&ids, active, target);
        let want_ids: Vec<String> =
            case["others"]["tabIds"].as_array().unwrap().iter().map(|id| text(id).to_string()).collect();
        let label = || format!("closeActions {ids:?} active={active:?} target={target}");
        failures.check(label, tabs, want_ids);
        failures.check(label, next_active, case["others"]["activeTabId"].as_str().map(str::to_string));
        let (all, all_active) = close_all_state();
        failures.check(label, all.len(), case["all"]["tabs"].as_array().unwrap().len());
        failures.check(label, all_active, case["all"]["activeTabId"].as_str().map(str::to_string));
    }
    failures.finish("close_actions_match_vue");
}

// ------------------------------------------------------------------ Task 3: menu, history, switcher

mod task3 {
    use std::collections::BTreeSet;

    use dbx_gpui::sidebar::actions::KeyInput;
    use dbx_gpui::tabs::menu::{tab_menu, TabMenuAction, TabMenuCtx, TabMenuEntry};
    use dbx_gpui::tabs::model::{RegisterOptions, TabId, TabStore};
    use dbx_gpui::tabs::navigation::{
        initial_selection, keydown_action, move_selection, release_keys, switcher_order, SwitcherCommand, SwitcherKey,
        SwitcherKeyboard, TabNavigationHistory,
    };

    use super::*;

    fn icon_name(entry: &TabMenuEntry) -> Option<String> {
        entry.icon.map(|icon| icon.path().rsplit('/').next().unwrap().trim_end_matches(".svg").to_string())
    }

    fn store(modes: &[(&str, TabMode)]) -> TabStore {
        let mut store = TabStore::new();
        for (id, mode) in modes {
            let mut tab = TabRecord::blank((*id).into(), 1, "c1", "app", mode.clone());
            tab.title = (*id).into();
            store.register(tab, RegisterOptions::default());
        }
        store
    }

    /// The entries `getTabMenuItems` builds for `tab` (the middle of three tabs unless said).
    fn entries(store: &TabStore, id: &str, can_locate: bool) -> Vec<TabMenuEntry> {
        let order = store.groups()[0].tab_ids.clone();
        tab_menu(&TabMenuCtx {
            store,
            tab: store.tab(id).unwrap(),
            display_order: &order,
            compact: false,
            can_locate,
            group_mode_on: false,
            group_index: 0,
        })
    }

    fn find(entries: &[TabMenuEntry], action: TabMenuAction) -> Option<&TabMenuEntry> {
        entries.iter().find(|entry| entry.action == Some(action))
    }

    fn check_item(failures: &mut Failures, what: &str, entry: Option<&TabMenuEntry>, item: &Value) {
        let Some(entry) = entry else {
            failures.check(|| format!("{what}: entry present"), false, true);
            return;
        };
        failures.check(|| format!("{what} label"), english(entry.label_key, &[]), text(&item["label"]).to_string());
        failures.check(|| format!("{what} icon"), icon_name(entry), item["icon"].as_str().map(str::to_string));
        failures.check(
            || format!("{what} action"),
            entry.action.map(TabMenuAction::vue_name).map(str::to_string),
            item["action"].as_str().map(str::to_string),
        );
    }

    /// `lib/tabs/tabMenu.ts` builders: the label, icon and callback of every entry `getTabMenuItems`
    /// builds through them, and the `visible` / `disabled` conditions it passes.
    #[test]
    fn tab_menu_builders_match_vue() {
        let mut failures = Failures::new();
        let menu = &fixture()["tabMenu"];
        let three = store(&[("a", TabMode::Query), ("b", TabMode::Query), ("c", TabMode::Query)]);
        let with_data = store(&[("a", TabMode::Query), ("d", TabMode::Data)]);

        for case in menu["renameDuplicate"].as_array().unwrap() {
            let can_rename = case["canRename"].as_bool().unwrap();
            let entries = if can_rename { entries(&three, "b", false) } else { entries(&with_data, "d", false) };
            // `visible: false` items are not drawn.
            let want: Vec<&Value> =
                case["items"].as_array().unwrap().iter().filter(|item| item["visible"] != json!(false)).collect();
            let got: Vec<&TabMenuEntry> = entries
                .iter()
                .filter(|entry| matches!(entry.action, Some(TabMenuAction::Rename | TabMenuAction::Duplicate)))
                .collect();
            failures.check(|| format!("renameDuplicate canRename={can_rename} count"), got.len(), want.len());
            for (entry, item) in got.iter().zip(want) {
                check_item(&mut failures, "renameDuplicate", Some(entry), item);
            }
        }
        for case in menu["locate"].as_array().unwrap() {
            let visible = case["visible"].as_bool().unwrap();
            let entries = entries(&three, "b", visible);
            let got = find(&entries, TabMenuAction::Locate);
            failures.check(|| format!("locate visible={visible}"), got.is_some(), visible);
            if visible {
                check_item(&mut failures, "locate", got, &case["item"]);
            }
        }
        for case in menu["pin"].as_array().unwrap() {
            let pinned = text(&case["label"]) == english("contextMenu.unpinTab", &[]);
            let mut store = three.clone();
            if pinned {
                store.toggle_pinned("b");
            }
            let entries = entries(&store, "b", false);
            check_item(&mut failures, "pin", find(&entries, TabMenuAction::TogglePin), &case["item"]);
        }
        let entries = entries(&three, "b", false);
        check_item(&mut failures, "close", find(&entries, TabMenuAction::Close), &menu["close"]);
        // Vue passes no `shortcut` and no `disabled` to Close Other Tabs.
        let other = find(&entries, TabMenuAction::CloseOthers).unwrap();
        failures.check(|| "closeOther enabled".into(), other.enabled, true);
        failures.check(|| "closeOther shortcut".into(), true, menu["closeOther"][0]["item"]["shortcut"].is_null());
        check_item(&mut failures, "closeOther", Some(other), &menu["closeOther"][0]["item"]);
        // Close Left / Right: `disabled` is `!hasTabsToLeft` / `!hasTabsToRight`.
        for (action, key, middle, edge) in
            [(TabMenuAction::CloseLeft, "closeLeft", "b", "a"), (TabMenuAction::CloseRight, "closeRight", "b", "c")]
        {
            let item = &menu[key][0]["item"];
            check_item(&mut failures, key, find(&entries, action), item);
            failures.check(|| format!("{key} enabled in the middle"), find(&entries, action).unwrap().enabled, true);
            let at_edge = super::task3::entries(&three, edge, false);
            let edge_action = if edge == "a" { TabMenuAction::CloseLeft } else { TabMenuAction::CloseRight };
            failures.check(
                || format!("{key} disabled at the edge ({middle})"),
                find(&at_edge, edge_action).unwrap().enabled,
                false,
            );
        }
        // Close All Tabs: Vue's `getTabMenuItems` passes no `variant`.
        let all = find(&entries, TabMenuAction::CloseAll).unwrap();
        failures.check(|| "closeAll destructive".into(), all.destructive, false);
        check_item(&mut failures, "closeAll", Some(all), &menu["closeAll"][0]["item"]);
        failures.finish("tab_menu_builders_match_vue");
    }

    fn ids(value: &Value) -> Vec<String> {
        value.as_array().unwrap().iter().map(|id| text(id).to_string()).collect()
    }

    #[test]
    fn tab_navigation_history_matches_vue() {
        let mut failures = Failures::new();
        let scenarios = cases("tabNavigationHistory");
        assert_eq!(scenarios.len(), 7);
        for scenario in scenarios {
            let mut history = TabNavigationHistory::new();
            for (n, step) in scenario["steps"].as_array().unwrap().iter().enumerate() {
                let label = || format!("{} step {n}", text(&scenario["name"]));
                if step["op"] == "visit" {
                    history.record(text(&step["tabId"]));
                } else {
                    let open: BTreeSet<String> = ids(&step["openTabIds"]).into_iter().collect();
                    let current = step["currentTabId"].as_str();
                    let live = |id: &str| open.contains(id);
                    let got = match step["direction"].as_i64().unwrap() {
                        -1 => history.back(&live, current),
                        _ => history.forward(&live, current),
                    };
                    failures.check(label, got, step["result"].as_str().map(str::to_string));
                }
                failures.check(label, history.entries().to_vec(), ids(&step["history"]["entries"]));
                failures.check(label, history.index(), step["history"]["index"].as_i64().unwrap() as isize);
            }
        }
        failures.finish("tab_navigation_history_matches_vue");
    }

    #[test]
    fn tab_switcher_matches_vue() {
        let mut failures = Failures::new();
        let switcher = &fixture()["tabSwitcher"];
        for case in switcher["order"].as_array().unwrap() {
            let tabs: Vec<TabRecord> =
                ids(&case["tabIds"]).into_iter().map(|id| TabRecord::blank(id, 0, "c", "d", TabMode::Query)).collect();
            let got: Vec<TabId> = switcher_order(&ids(&case["mruIds"]), &tabs);
            failures.check(|| format!("order {case}"), got, ids(&case["order"]));
        }
        for case in switcher["initialSelection"].as_array().unwrap() {
            let count = case["count"].as_u64().unwrap() as usize;
            failures.check(
                || format!("initial {count}"),
                initial_selection(count),
                case["selection"].as_u64().unwrap() as usize,
            );
        }
        for case in switcher["move"].as_array().unwrap() {
            let (current, delta, count) =
                (case["current"].as_i64().unwrap(), case["delta"].as_i64().unwrap(), case["count"].as_u64().unwrap());
            failures.check(
                || format!("move {current} {delta} {count}"),
                move_selection(current as isize, delta as isize, count as usize) as i64,
                case["next"].as_i64().unwrap(),
            );
        }
        failures.finish("tab_switcher_matches_vue");
    }

    fn key_input(event: &Value) -> KeyInput {
        KeyInput {
            key: text(&event["key"]).to_string(),
            ctrl: event["ctrlKey"].as_bool().unwrap_or(false),
            meta: event["metaKey"].as_bool().unwrap_or(false),
            alt: event["altKey"].as_bool().unwrap_or(false),
            shift: event["shiftKey"].as_bool().unwrap_or(false),
            composing: false,
        }
    }

    fn is_mac(platform: &Value) -> bool {
        text(platform) == "MacIntel"
    }

    #[test]
    fn tab_switcher_keyboard_matches_vue() {
        let mut failures = Failures::new();
        let keyboard = &fixture()["tabSwitcherKeyboard"];
        assert_eq!(keyboard["releaseKeys"].as_array().unwrap().len(), 72);
        for case in keyboard["releaseKeys"].as_array().unwrap() {
            let got: Vec<String> =
                release_keys(text(&case["shortcut"]), &key_input(&case["event"]), is_mac(&case["platform"]))
                    .into_iter()
                    .collect();
            failures.check(|| format!("releaseKeys {case}"), got, ids(&case["keys"]));
        }
        assert_eq!(keyboard["keydown"].as_array().unwrap().len(), 234);
        for case in keyboard["keydown"].as_array().unwrap() {
            let got = keydown_action(&key_input(&case["event"]), text(&case["shortcut"]), is_mac(&case["platform"]));
            let want = match case["action"]["type"].as_str() {
                Some("move") => Some(SwitcherKey::Move(case["action"]["direction"].as_i64().unwrap() as isize)),
                Some("commit") => Some(SwitcherKey::Commit),
                Some("cancel") => Some(SwitcherKey::Cancel),
                _ => None,
            };
            failures.check(|| format!("keydown {case}"), got, want);
        }
        for case in keyboard["controller"].as_array().unwrap() {
            let shortcut = text(&case["shortcut"]);
            let mac = is_mac(&case["platform"]);
            let mut controller = SwitcherKeyboard::default();
            controller.remember_opening(shortcut, &key_input(&case["opening"]), mac);
            let mut open = true;
            for (n, step) in case["steps"].as_array().unwrap().iter().enumerate() {
                let label = || format!("controller {shortcut} {} step {n}", text(&case["platform"]));
                let command = match text(&step["kind"]) {
                    "down" if open => controller.keydown(&key_input(&step["event"]), shortcut, mac),
                    "up" if open => controller.keyup(&key_input(&step["event"]).key),
                    "blur" => controller.deactivate(open),
                    "visibility" if text(&step["visibility"]) != "visible" => controller.deactivate(open),
                    _ => None,
                };
                let mut actions = Vec::new();
                match command {
                    Some(SwitcherCommand::Move(direction)) => actions.push(format!("move:{direction}")),
                    Some(SwitcherCommand::Commit) => {
                        open = false;
                        actions.push("commit".to_string());
                    }
                    Some(SwitcherCommand::Cancel) => {
                        open = false;
                        actions.push("cancel".to_string());
                    }
                    None => {}
                }
                failures.check(label, command.is_some(), step["handled"].as_bool().unwrap());
                failures.check(label, actions, ids(&step["actions"]));
                failures.check(label, open, step["open"].as_bool().unwrap());
            }
        }
        failures.finish("tab_switcher_keyboard_matches_vue");
    }
}

// ---------------------------------------------------------------------------------------------
// P2.7 Task 8: History and the right panels (`lib/history/*.ts`, `stores/settingsStore.ts:932-949`)
// ---------------------------------------------------------------------------------------------

mod history_rules {
    use dbx_core::history::{HistoryConnectionFilter, HistoryDatabaseFilter, HistoryEntry};
    use dbx_gpui::panels::history::model::{
        activity_kind, can_rollback, classify_sql_activity_kind, connection_has_selected_database, restore_target,
    };
    use dbx_gpui::panels::history::time::{entry_matches, has_range, is_valid, DateRange};
    use dbx_gpui::panels::host::{enforce_exclusivity, transition, RightPanel, RightPanelState, RIGHT_PANELS};
    use dbx_gpui::query::executor::QueryTarget;

    use super::*;

    fn entry(value: &Value) -> HistoryEntry {
        let field = |name: &str| text(&value[name]).to_string();
        HistoryEntry {
            id: field("id"),
            connection_id: field("connection_id"),
            connection_name: field("connection_name"),
            database: field("database"),
            sql: field("sql"),
            executed_at: field("executed_at"),
            execution_time_ms: 1,
            success: true,
            error: None,
            activity_kind: value["activity_kind"].as_str().unwrap_or("query").to_string(),
            operation: field("operation"),
            target: String::new(),
            affected_rows: None,
            rollback_sql: value["rollback_sql"].as_str().map(str::to_string),
            details_json: None,
        }
    }

    #[test]
    fn activity_kind_matches_vue() {
        let fixture = fixture();
        let mut failures = Failures::new();
        for case in fixture["historyActivityKind"]["classify"].as_array().unwrap() {
            let sql = text(&case["sql"]);
            failures.check(|| format!("classify {sql:?}"), classify_sql_activity_kind(sql), text(&case["kind"]));
        }
        for case in fixture["historyActivityKind"]["resolve"].as_array().unwrap() {
            failures.check(
                || format!("resolve {}", case["entry"]),
                activity_kind(&entry(&case["entry"])),
                text(&case["kind"]).to_string(),
            );
        }
        failures.finish("history activity kind");
    }

    #[test]
    fn can_rollback_matches_vue() {
        let mut failures = Failures::new();
        for case in cases("canRollbackHistoryEntry") {
            failures.check(
                || format!("{}", case["entry"]),
                can_rollback(&entry(&case["entry"])),
                case["canRollback"].as_bool().unwrap(),
            );
        }
        failures.finish("canRollbackHistoryEntry");
    }

    #[test]
    fn scope_selection_matches_vue() {
        let mut failures = Failures::new();
        for case in cases("historySearch") {
            let connection = &case["connection"];
            let connection = HistoryConnectionFilter {
                connection_id: text(&connection["connection_id"]).to_string(),
                connection_name: text(&connection["connection_name"]).to_string(),
            };
            let databases: Vec<HistoryDatabaseFilter> = case["databases"]
                .as_array()
                .unwrap()
                .iter()
                .map(|database| HistoryDatabaseFilter {
                    connection_id: text(&database["connection_id"]).to_string(),
                    connection_name: text(&database["connection_name"]).to_string(),
                    database: text(&database["database"]).to_string(),
                })
                .collect();
            failures.check(
                || format!("{case}"),
                connection_has_selected_database(&connection, &databases),
                case["selected"].as_bool().unwrap(),
            );
        }
        failures.finish("historyConnectionHasSelectedDatabase");
    }

    #[test]
    fn time_range_matches_vue() {
        let fixture = fixture();
        let range = |value: &Value| DateRange {
            start_date: text(&value["startDate"]).to_string(),
            end_date: text(&value["endDate"]).to_string(),
        };
        let utc: &dyn Fn(i64) -> i32 = &|_| 0;
        let times = &fixture["historyTimeRange"];
        assert_eq!(times["timezone"], "UTC");
        let mut failures = Failures::new();
        for case in times["hasRange"].as_array().unwrap() {
            failures.check(|| format!("has {case}"), has_range(&range(&case["range"])), case["has"].as_bool().unwrap());
        }
        for case in times["valid"].as_array().unwrap() {
            failures.check(
                || format!("valid {case}"),
                is_valid(&range(&case["range"]), utc),
                case["valid"].as_bool().unwrap(),
            );
        }
        for case in times["matches"].as_array().unwrap() {
            failures.check(
                || format!("matches {case}"),
                entry_matches(text(&case["executedAt"]), &range(&case["range"]), utc),
                case["matches"].as_bool().unwrap(),
            );
        }
        failures.finish("historyTimeRange");
    }

    #[test]
    fn restore_target_matches_vue() {
        let fixture = fixture();
        let mut failures = Failures::new();
        let section = &fixture["historyRestoreTarget"];
        let config_of = |id: &str| section["connections"].get(id).map(config);
        for case in section["cases"].as_array().unwrap() {
            let active = case["activeTab"].as_object().map(|tab| QueryTarget {
                connection_id: text(&tab["connectionId"]).to_string(),
                database: text(&tab["database"]).to_string(),
                schema: tab["schema"].as_str().map(str::to_string),
                catalog: None,
            });
            let got =
                restore_target(&entry(&case["entry"]), active.as_ref(), case["firstConnectionId"].as_str(), &config_of)
                    .map(|target| (target.connection_id, target.database, target.schema));
            let want = case["target"].as_object().map(|target| {
                (
                    text(&target["connectionId"]).to_string(),
                    text(&target["database"]).to_string(),
                    target.get("schema").and_then(Value::as_str).map(str::to_string),
                )
            });
            failures.check(|| text(&case["name"]).to_string(), got, want);
        }
        failures.finish("historyRestoreTarget");
    }

    #[test]
    fn right_panel_transitions_match_vue() {
        let fixture = fixture();
        assert_eq!(fixture["rightSidebarPanelIds"], serde_json::json!(["ai", "history", "sqlLibrary", "sqlFile"]));
        let panel = |id: &str| RIGHT_PANELS.into_iter().find(|panel| panel.id() == id).expect("panel id");
        let state = |value: &Value| RightPanelState {
            ai: value["ai"].as_bool().unwrap(),
            history: value["history"].as_bool().unwrap(),
            sql_library: value["sqlLibrary"].as_bool().unwrap(),
            sql_file: value["sqlFile"].as_bool().unwrap(),
        };
        let mut failures = Failures::new();
        for case in cases("transitionRightSidebarPanels") {
            let got = transition(
                state(&case["current"]),
                panel(text(&case["panel"])),
                case["open"].as_bool().unwrap(),
                case["exclusive"].as_bool().unwrap(),
            );
            failures.check(|| format!("{case}"), got, state(&case["next"]));
        }
        for case in cases("enforceRightSidebarPanelExclusivity") {
            let preferred: Option<RightPanel> = case["preferred"].as_str().map(panel);
            failures.check(
                || format!("{case}"),
                enforce_exclusivity(state(&case["current"]), preferred),
                state(&case["next"]),
            );
        }
        failures.finish("right sidebar panels");
    }
}

/// The SQL Library rules (P2.7 Task 9): `lib/savedSql/*.ts` replayed through `saved_sql::rules`.
mod saved_sql_rules {
    use std::collections::HashSet;

    use dbx_core::saved_sql::SavedSqlFile;
    use dbx_gpui::saved_sql::rules::{
        clipboard_file_ids, database_scope_key, ensure_sql_extension, file_node_id, files_for_database,
        folder_branch_file_count, history_score, index_files_by_database, matches_history_scope, next_copy_name,
        paste_target_for_node, rank_saved_sql_history, resolve_execution_target, strip_sql_extension, target_from_file,
        target_from_tab, DatabaseScope, HistoryScope, OpenTargetMode, SavedSqlTarget,
    };
    use dbx_gpui::sidebar::children::queries_root;
    use dbx_gpui::sidebar::node::TreeNode;

    use super::*;

    fn files() -> Vec<SavedSqlFile> {
        fixture()["savedSqlHistory"]["files"]
            .as_array()
            .expect("fixture files")
            .iter()
            .map(|file| serde_json::from_value(file.clone()).expect("a saved SQL file"))
            .collect()
    }

    fn scope(value: &Value) -> HistoryScope {
        HistoryScope {
            connection_id: value["connectionId"].as_str().map(str::to_string),
            catalog: value.get("catalog").map(|catalog| catalog.as_str().map(str::to_string)),
            database: value["database"].as_str().map(str::to_string),
            schema: value["schema"].as_str().map(str::to_string),
            table_name: value["tableName"].as_str().map(str::to_string),
        }
    }

    fn limit(value: &Value) -> usize {
        value["limit"].as_i64().map_or(usize::MAX, |limit| limit.max(0) as usize)
    }

    fn target_json(target: &Option<SavedSqlTarget>) -> Value {
        match target {
            None => Value::Null,
            Some(target) => {
                let mut out = Map::new();
                out.insert("connectionId".into(), json!(target.connection_id));
                out.insert("database".into(), json!(target.database));
                if let Some(schema) = &target.schema {
                    out.insert("schema".into(), json!(schema));
                }
                if let Some(catalog) = &target.catalog {
                    out.insert("catalog".into(), json!(catalog));
                }
                Value::Object(out)
            }
        }
    }

    fn target_of(value: &Value) -> Option<SavedSqlTarget> {
        (!value.is_null()).then(|| SavedSqlTarget {
            connection_id: text(&value["connectionId"]).to_string(),
            database: text(&value["database"]).to_string(),
            schema: value["schema"].as_str().map(str::to_string),
            catalog: value["catalog"].as_str().map(str::to_string),
        })
    }

    #[test]
    fn file_name_rules_match_vue() {
        let mut failures = Failures::new();
        for case in fixture()["savedSqlFileName"].as_array().unwrap() {
            let name = text(&case["name"]);
            failures.check(
                || format!("ensure {name:?}"),
                ensure_sql_extension(name),
                text(&case["ensured"]).to_string(),
            );
            failures.check(
                || format!("strip {name:?}"),
                strip_sql_extension(name),
                text(&case["stripped"]).to_string(),
            );
        }
        failures.finish("savedSqlFileName");
    }

    #[test]
    fn rank_saved_sql_history_matches_vue() {
        let history = &fixture()["savedSqlHistory"];
        let now = history["now"].as_i64().expect("now");
        let files = files();
        let mut failures = Failures::new();
        for case in history["rank"].as_array().unwrap() {
            let ranked: Vec<String> =
                rank_saved_sql_history(&files, &scope(&case["scope"]), now, limit(&case["scope"]))
                    .into_iter()
                    .map(|file| file.id.clone())
                    .collect();
            let want: Vec<String> = case["ranked"].as_array().unwrap().iter().map(|id| text(id).to_string()).collect();
            failures.check(|| format!("rank {}", case["scope"]), ranked, want);
        }
        for case in history["score"].as_array().unwrap() {
            let file = files.iter().find(|file| file.id == text(&case["id"])).expect("file");
            let (got, want) = (history_score(file, now), case["score"].as_f64().unwrap());
            failures.check(|| format!("score {}", case["id"]), (got - want).abs() < 1e-6, true);
        }
        for case in history["matches"].as_array().unwrap() {
            let file = files.iter().find(|file| file.id == text(&case["id"])).expect("file");
            failures.check(
                || format!("matches {} {}", case["id"], case["scope"]),
                matches_history_scope(file, &scope(&case["scope"])),
                case["matches"].as_bool().unwrap(),
            );
        }
        failures.finish("savedSqlHistory");
    }

    fn database_scope(value: &Value) -> DatabaseScope {
        DatabaseScope {
            connection_id: text(&value["connectionId"]).to_string(),
            catalog: value["catalog"].as_str().map(str::to_string),
            database: text(&value["database"]).to_string(),
        }
    }

    #[test]
    fn database_tree_matches_vue() {
        let tree = &fixture()["savedSqlDatabaseTree"];
        let files = files();
        let index = index_files_by_database(&files);
        let mut failures = Failures::new();
        for case in tree["scopeKeys"].as_array().unwrap() {
            failures.check(
                || format!("{}", case["scope"]),
                database_scope_key(&database_scope(&case["scope"])),
                text(&case["key"]).to_string(),
            );
        }
        for case in tree["index"].as_array().unwrap() {
            let ids: Vec<String> = case["fileIds"].as_array().unwrap().iter().map(|id| text(id).to_string()).collect();
            failures.check(
                || format!("index {}", case["key"]),
                index.get(text(&case["key"])).cloned().unwrap_or_default(),
                ids,
            );
        }
        assert_eq!(index.len(), tree["index"].as_array().unwrap().len(), "the same scopes");
        for case in tree["filesForDatabase"].as_array().unwrap() {
            let want: Vec<String> =
                case["fromIndex"].as_array().unwrap().iter().map(|id| text(id).to_string()).collect();
            failures.check(
                || format!("{}", case["scope"]),
                files_for_database(&index, &database_scope(&case["scope"])).to_vec(),
                want,
            );
        }
        // The Queries row: built only for a database with a connection; its files in the node's order.
        for case in tree["rootNode"].as_array().unwrap() {
            // The fixture's nodes carry the fields `queriesRootNode` reads, not the display `label`.
            let mut raw = case["node"].clone();
            raw.as_object_mut().expect("node object").entry("label").or_insert(serde_json::json!(""));
            let node: TreeNode = serde_json::from_value(raw).expect("a node");
            let root = queries_root(&node, Vec::new(), false);
            failures.check(|| format!("root {}", case["node"]), root.is_some(), !case["root"].is_null());
            let (Some(root), false) = (root, case["root"].is_null()) else { continue };
            failures.check(|| format!("id {}", case["node"]), root.id.clone(), text(&case["root"]["id"]).to_string());
            let (connection_id, database) = (node.connection_id.clone().unwrap(), node.database.clone().unwrap());
            let scope = DatabaseScope { connection_id, catalog: node.catalog.clone(), database };
            let want: Vec<String> = case["root"]["children"]
                .as_array()
                .unwrap()
                .iter()
                .map(|child| text(&child["id"]).to_string())
                .collect();
            let got: Vec<String> =
                files_for_database(&index, &scope).iter().map(|id| file_node_id(&root.id, id)).collect();
            failures.check(|| format!("children {}", case["node"]), got, want);
        }
        failures.finish("savedSqlDatabaseTree");
    }

    #[test]
    fn clipboard_targets_match_vue() {
        let clipboard = &fixture()["savedSqlClipboard"];
        let mut failures = Failures::new();
        for case in clipboard["fileIds"].as_array().unwrap() {
            let nodes: Vec<TreeNode> =
                case["nodes"].as_array().unwrap().iter().map(|n| serde_json::from_value(n.clone()).unwrap()).collect();
            let want: Vec<String> = case["ids"].as_array().unwrap().iter().map(|id| text(id).to_string()).collect();
            failures.check(|| "file ids".to_string(), clipboard_file_ids(&nodes), want);
        }
        for case in clipboard["pasteTarget"].as_array().unwrap() {
            let node: TreeNode = serde_json::from_value(case["node"].clone()).unwrap();
            failures.check(
                || format!("paste {}", case["node"]),
                target_json(&paste_target_for_node(&node)),
                case["target"].clone(),
            );
        }
        for case in clipboard["nextCopyName"].as_array().unwrap() {
            let taken: HashSet<String> =
                case["taken"].as_array().unwrap().iter().map(|n| text(n).to_string()).collect();
            failures.check(
                || format!("copy {} {taken:?}", case["source"]),
                next_copy_name(text(&case["source"]), &taken),
                text(&case["name"]).to_string(),
            );
        }
        failures.finish("savedSqlClipboard");
    }

    #[test]
    fn folder_counts_match_vue() {
        let counts = &fixture()["savedSqlFolderCounts"];
        let folders: Vec<(String, Option<String>)> = counts["folders"]
            .as_array()
            .unwrap()
            .iter()
            .map(|folder| (text(&folder["id"]).to_string(), folder["parentFolderId"].as_str().map(str::to_string)))
            .collect();
        let in_folder = |id: &str| counts["filesInFolder"][id].as_u64().unwrap_or(0) as usize;
        let mut failures = Failures::new();
        for case in counts["counts"].as_array().unwrap() {
            failures.check(
                || format!("count {}", case["folderId"]),
                folder_branch_file_count(text(&case["folderId"]), &folders, &in_folder),
                case["count"].as_u64().unwrap() as usize,
            );
        }
        failures.finish("savedSqlFolderCounts");
    }

    #[test]
    fn execution_target_matches_vue() {
        let target = &fixture()["savedSqlExecutionTarget"];
        let files = files();
        let file = |id: &str| files.iter().find(|file| file.id == id).expect("file").clone();
        let mut failures = Failures::new();
        for case in target["fromFile"].as_array().unwrap() {
            failures.check(
                || format!("file {}", case["fileId"]),
                target_json(&Some(target_from_file(&file(text(&case["fileId"]))))),
                case["target"].clone(),
            );
        }
        for case in target["fromTab"].as_array().unwrap() {
            let tab = &case["tab"];
            let got = if tab.is_null() {
                None
            } else {
                target_from_tab(
                    text(&tab["connectionId"]),
                    text(&tab["database"]),
                    tab["schema"].as_str(),
                    tab["catalog"].as_str(),
                )
            };
            failures.check(|| format!("tab {tab}"), target_json(&got), case["target"].clone());
        }
        for case in target["resolve"].as_array().unwrap() {
            let mode = if text(&case["mode"]) == "current" { OpenTargetMode::Current } else { OpenTargetMode::Saved };
            let current = target_of(&case["currentTarget"]);
            let got = resolve_execution_target(&file(text(&case["fileId"])), mode, current.as_ref());
            failures.check(|| format!("resolve {case}"), target_json(&Some(got)), case["target"].clone());
        }
        for case in target["defaultForWrite"].as_array().unwrap() {
            let current = target_of(&case["currentTarget"]).expect("a current target");
            let got = dbx_gpui::saved_sql::rules::default_target_for_write(&current);
            let mut want = case["target"].clone();
            // The write target keeps the same four fields.
            if let Some(object) = want.as_object_mut() {
                object.retain(|_, value| !value.is_null());
            }
            failures.check(|| format!("write {case}"), target_json(&Some(got)), want);
        }
        failures.finish("savedSqlExecutionTarget");
    }
}

/// P2.7 Task 10: the stored SQL file folders and filter (`lib/sqlFile/sqlFileFolders.ts`).
mod sql_file_rules {
    use dbx_gpui::panels::sql_files::model::{
        filter_from_stored, filter_to_store, folders_from_stored, folders_to_store, DEFAULT_SQL_FILE_FILTER,
    };
    use serde_json::Value;

    use super::*;

    #[test]
    fn sql_file_folders_match_vue() {
        let fixture = &fixture()["sqlFileFolders"];
        assert_eq!(text(&fixture["defaultFilter"]), DEFAULT_SQL_FILE_FILTER);
        // The two stored strings, as localStorage keeps them.
        let mut stored_folders: Option<String> = None;
        let mut stored_filter: Option<String> = None;
        let mut failures = Failures::new();
        for step in fixture["ops"].as_array().expect("ops") {
            let (op, value) = (text(&step["op"]), &step["value"]);
            match op {
                "read" => {}
                "set" => stored_folders = Some(text(value).to_string()),
                "setFilter" => stored_filter = value.as_str().map(str::to_string),
                "saveFolders" => {
                    let paths: Vec<String> =
                        value.as_array().expect("paths").iter().map(|path| text(path).to_string()).collect();
                    stored_folders = Some(folders_to_store(&paths));
                }
                "saveFilter" => stored_filter = Some(filter_to_store(text(value))),
                other => panic!("unknown op {other}"),
            }
            let folders: Vec<Value> =
                folders_from_stored(stored_folders.as_deref()).into_iter().map(Value::from).collect();
            failures.check(|| format!("{op} {value}: folders"), Value::Array(folders), step["folders"].clone());
            failures.check(
                || format!("{op} {value}: filter"),
                Value::from(filter_from_stored(stored_filter.as_deref())),
                step["filter"].clone(),
            );
            failures.check(
                || format!("{op} {value}: stored folders"),
                stored_folders.clone().map_or(Value::Null, Value::from),
                step["storedFolders"].clone(),
            );
            failures.check(
                || format!("{op} {value}: stored filter"),
                stored_filter.clone().map_or(Value::Null, Value::from),
                step["storedFilter"].clone(),
            );
        }
        failures.finish("sqlFileFolders");
    }
}

/// Task 6: the open-tabs payload and the UI-state limits (`lib/app/openTabsPersistence.ts`,
/// `lib/tabs/tabUiState.ts`), replayed from the generator's fixture.
mod persistence {
    use std::collections::HashSet;

    use dbx_gpui::saved_sql::positions::{Selection, Viewport};
    use dbx_gpui::tabs::model::FileVersion;
    use dbx_gpui::tabs::model::TabStore;
    use dbx_gpui::tabs::persist::{
        restore_legacy, restore_with, sanitize_tab_page_ui_state, sanitize_tab_ui_state, serialize_open_tabs,
        LiveTabState, OpenTabsRestoreMode, RestoreOptions, MAX_TAB_PAGE_UI_STATE_BYTES,
    };

    use super::*;

    /// The `QueryTab` keys the record and the live state model; every other key is `extra`.
    const MODELED: [&str; 23] = [
        "id",
        "createdAt",
        "title",
        "customTitle",
        "connectionId",
        "database",
        "catalog",
        "schema",
        "mode",
        "pinned",
        "sql",
        "originalSql",
        "savedSqlId",
        "externalSqlPath",
        "externalSqlFileVersion",
        "externalSqlIgnoredFileVersion",
        "externalSqlFileMissing",
        "tableComment",
        "editorViewport",
        "editorSelection",
        "autoCommit",
        "lastExecutedSql",
        "uiState",
    ];

    fn version(value: &Value) -> Option<FileVersion> {
        serde_json::from_value(value.clone()).ok()
    }

    /// A Vue `QueryTab` as the record and the live state this build keeps of it.
    fn record_of(tab: &Value) -> (TabRecord, LiveTabState) {
        let text = |key: &str| tab.get(key).and_then(Value::as_str).map(str::to_string);
        let mode = TabMode::from_vue(tab["mode"].as_str().unwrap_or("query"));
        let mut record = TabRecord::blank(
            text("id").unwrap(),
            tab.get("createdAt").and_then(Value::as_i64).unwrap_or(0),
            &text("connectionId").unwrap_or_default(),
            &text("database").unwrap_or_default(),
            mode,
        );
        record.title = text("title").unwrap_or_default();
        record.custom_title = tab["customTitle"] == json!(true);
        record.catalog = text("catalog");
        record.schema = text("schema");
        record.pinned = tab["pinned"] == json!(true);
        record.sql = text("sql").unwrap_or_default();
        record.original_sql = text("originalSql");
        record.saved_sql_id = text("savedSqlId");
        record.table_comment = text("tableComment");
        if let Some(path) = text("externalSqlPath") {
            record.external = Some(ExternalLink {
                path,
                version: tab.get("externalSqlFileVersion").and_then(version),
                ignored_version: tab.get("externalSqlIgnoredFileVersion").and_then(version),
                missing: tab["externalSqlFileMissing"] == json!(true),
            });
        }
        for (key, value) in tab.as_object().unwrap() {
            if !MODELED.contains(&key.as_str()) {
                record.extra.insert(key.clone(), value.clone());
            }
        }
        let number = |value: &Value, key: &str| value.get(key).and_then(Value::as_f64);
        let live = LiveTabState {
            editor_viewport: tab.get("editorViewport").map(|viewport| Viewport {
                scroll_top: number(viewport, "scrollTop").unwrap(),
                scroll_left: number(viewport, "scrollLeft").unwrap(),
            }),
            editor_selection: tab.get("editorSelection").map(|selection| Selection {
                anchor: number(selection, "anchor").unwrap() as usize,
                head: number(selection, "head").unwrap() as usize,
            }),
            ui_state: tab.get("uiState").cloned(),
            auto_commit: tab.get("autoCommit").and_then(Value::as_bool),
            last_executed_sql: text("lastExecutedSql"),
            extra: Map::new(),
            results: None,
        };
        (record, live)
    }

    /// `serializeOpenTabs`: every tab of the fixture, one by one (the store only orders them).
    #[test]
    fn serialize_matches_vue() {
        let fixture = &fixture()["serializeOpenTabs"];
        let inputs = fixture["tabs"].as_array().unwrap();
        let mut store = TabStore::new();
        let mut live: std::collections::HashMap<String, LiveTabState> = Default::default();
        for input in inputs {
            let (record, state) = record_of(input);
            live.insert(record.id.clone(), state);
            store.register(record, dbx_gpui::tabs::model::RegisterOptions { activate: false, insert_after: None });
        }
        let payload = serialize_open_tabs(&store, &|id| live.get(id).cloned()).to_value();
        let got = payload["tabs"].as_array().unwrap();
        let want = fixture["serialized"].as_array().unwrap();
        let mut failures = Failures::new();
        failures.check(|| "tab count".into(), got.len(), want.len());
        for (got, want) in got.iter().zip(want) {
            failures.check(|| format!("tab {}", want["id"]), got, want);
        }
        failures.finish("serializeOpenTabs");
        assert_eq!(fixture["storageKeys"]["openTabs"], json!("dbx-open-tabs"));
        assert_eq!(fixture["storageKeys"]["activeTab"], json!("dbx-active-tab"));
    }

    fn options_of(value: &Value) -> RestoreOptions {
        RestoreOptions {
            mode: if value["filter"] == json!("pinned") {
                OpenTabsRestoreMode::Pinned
            } else {
                OpenTabsRestoreMode::All
            },
            valid_connection_ids: value
                .get("validConnectionIds")
                .and_then(Value::as_array)
                .map(|ids| ids.iter().filter_map(Value::as_str).map(str::to_string).collect::<HashSet<_>>()),
            query_only: value["queryOnly"] == json!(true),
        }
    }

    /// What of a restored tab Vue's fixture records, from a record and its live state.
    fn restored_view(record: &TabRecord, live: &LiveTabState) -> Value {
        let mut out = Map::new();
        out.insert("id".into(), json!(record.id));
        out.insert("title".into(), json!(record.title));
        out.insert("mode".into(), json!(record.mode.as_str()));
        out.insert("sql".into(), json!(record.sql));
        if let Some(original) = &record.original_sql {
            out.insert("originalSql".into(), json!(original));
        }
        if let Some(selection) = live.editor_selection {
            out.insert("editorSelection".into(), json!({ "anchor": selection.anchor, "head": selection.head }));
        }
        if let Some(viewport) = live.editor_viewport {
            out.insert(
                "editorViewport".into(),
                json!({
                    "scrollTop": dbx_gpui::tabs::persist::json_number(viewport.scroll_top),
                    "scrollLeft": dbx_gpui::tabs::persist::json_number(viewport.scroll_left),
                }),
            );
        }
        for key in ["resultEvicted", "resultCacheKey", "resultRuns", "activeResultRunId", "resultAutoSave"] {
            if let Some(value) = record.extra.get(key) {
                out.insert(key.into(), value.clone());
            }
        }
        if let Some(ui) = &live.ui_state {
            out.insert("uiState".into(), ui.clone());
        }
        Value::Object(out)
    }

    /// The same view of a tab Vue restored (runtime-only keys dropped).
    fn vue_view(tab: &Value) -> Value {
        let mut out = Map::new();
        for key in [
            "id",
            "title",
            "mode",
            "sql",
            "originalSql",
            "editorSelection",
            "editorViewport",
            "resultEvicted",
            "resultCacheKey",
            "activeResultRunId",
            "resultAutoSave",
            "uiState",
        ] {
            if let Some(value) = tab.get(key).filter(|value| !value.is_null()) {
                out.insert(key.into(), value.clone());
            }
        }
        if let Some(runs) = tab.get("resultRuns").and_then(Value::as_array) {
            let runs: Vec<Value> = runs
                .iter()
                .map(|run| {
                    let mut run = run.clone();
                    if let Some(object) = run.as_object_mut() {
                        object.remove("resultCacheState");
                    }
                    run
                })
                .collect();
            out.insert("resultRuns".into(), Value::Array(runs));
        }
        Value::Object(out)
    }

    /// `restoreOpenTabsPayload` on the 16 payloads (the pinned and query-only filters, the connection
    /// check, invalid entries, the clamps, the `originalSql` rules, the result keys and the UI state).
    #[test]
    fn restore_payload_matches_vue() {
        let mut failures = Failures::new();
        for case in cases("restoreOpenTabsPayload") {
            let name = text(&case["name"]);
            let restored = restore_with(&case["payload"], &options_of(&case["options"]));
            let want_tabs = case["restored"]["tabs"].as_array().unwrap();
            let want_active = case["restored"]["activeTabId"].as_str();
            let Some(restored) = restored else {
                failures.check(|| format!("{name}: no tabs"), want_tabs.len(), 0);
                continue;
            };
            let got: Vec<Value> =
                restored.store.tabs().iter().map(|tab| restored_view(tab, &restored.per_tab[&tab.id])).collect();
            let want: Vec<Value> = want_tabs.iter().map(vue_view).collect();
            failures.check(|| format!("{name}: ids"), got.len(), want.len());
            for (got, want) in got.iter().zip(&want) {
                failures.check(|| format!("{name}: tab {}", want["id"]), got, want);
            }
            failures.check(|| format!("{name}: active"), restored.store.active_tab_id(), want_active);
            for tab in restored.store.tabs() {
                failures.check(
                    || format!("{name}: {} has no runtime flags", tab.id),
                    tab.activity == Default::default(),
                    true,
                );
            }
        }
        failures.finish("restoreOpenTabsPayload");
    }

    /// `restoreOpenTabsState`: the legacy localStorage text.
    #[test]
    fn restore_legacy_state_matches_vue() {
        let mut failures = Failures::new();
        for case in cases("restoreOpenTabsState") {
            let name = text(&case["name"]);
            let restored =
                restore_legacy(case["rawTabs"].as_str(), case["rawActiveTabId"].as_str(), &RestoreOptions::default());
            let ids: Vec<&str> = restored.store.tabs().iter().map(|tab| tab.id.as_str()).collect();
            let want: Vec<&str> =
                case["restored"]["tabs"].as_array().unwrap().iter().map(|tab| text(&tab["id"])).collect();
            failures.check(|| format!("{name}: ids"), ids, want);
            failures.check(
                || format!("{name}: active"),
                restored.store.active_tab_id(),
                case["restored"]["activeTabId"].as_str(),
            );
        }
        failures.finish("restoreOpenTabsState");
    }

    /// `sanitizeTabUiState` / `sanitizeTabPageUiState`: the depth, array, key and 64 KiB limits.
    #[test]
    fn ui_state_clamp_matches_vue() {
        let fixture = &fixture()["tabUiState"];
        assert_eq!(fixture["maxBytes"], json!(MAX_TAB_PAGE_UI_STATE_BYTES));
        let mut failures = Failures::new();
        for case in fixture["sanitizeTabUiState"].as_array().unwrap() {
            let got = sanitize_tab_ui_state(&case["value"]).unwrap_or(Value::Null);
            failures.check(|| format!("sanitizeTabUiState {}", case["name"]), got, case["result"].clone());
        }
        for case in fixture["sanitizeTabPageUiState"].as_array().unwrap() {
            let got = sanitize_tab_page_ui_state(&case["value"]).unwrap_or(Value::Null);
            failures.check(|| format!("sanitizeTabPageUiState {}", case["name"]), got, case["result"].clone());
        }
        failures.finish("tabUiState");
    }
}

// ---------------------------------------------------------------------------------------------
// Task 7: result cache sizing, eviction, prune and keys (`queryResultSize.ts`, `tabResultCache.ts`)
// ---------------------------------------------------------------------------------------------

mod result_cache {
    use dbx_gpui::tabs::result_cache::{
        cache_key, estimate_query_result_bytes, estimate_query_results_bytes, estimate_value_bytes,
        select_inactive_result_evictions, select_result_cache_prune_keys, CacheMetadata, PruneOptions, PruneResult,
        Residency,
    };

    use super::*;

    fn number(value: &Value) -> i64 {
        value.as_f64().unwrap_or_else(|| panic!("a number: {value}")) as i64
    }

    /// `estimateQueryResultBytes` / `estimateQueryResultsBytes`: UTF-16 units × 2 per string, 16 per number,
    /// 8 per null or boolean, 24 per array and 32 per object plus its keys.
    #[test]
    fn estimate_bytes_matches_vue() {
        for case in cases("queryResultSize") {
            let result = (!case["result"].is_null()).then(|| &case["result"]);
            let mut got = estimate_query_result_bytes(result);
            if case["sharedRowReference"] == json!(true) {
                // A JSON tree cannot share an array: Vue counts the second reference to the same row array
                // as one 8-byte slot.
                let rows = case["result"]["rows"].as_array().unwrap();
                got = got - estimate_value_bytes(&rows[1]) + 8;
            }
            assert_eq!(got, case["bytes"].as_u64().unwrap(), "{}", case["name"]);
        }
        let named = |name: &str| {
            cases("queryResultSize").iter().find(|case| case["name"] == json!(name)).unwrap()["result"].clone()
        };
        let (simple, utf16) = (named("simple"), named("utf16 units"));
        let list = [simple.clone(), utf16];
        let expected = |name: &str| {
            cases("queryResultsSize").iter().find(|case| case["name"] == json!(name)).unwrap()["bytes"]
                .as_u64()
                .unwrap()
        };
        assert_eq!(estimate_query_results_bytes(Some(&simple), Some(&list)), expected("results list"));
        assert_eq!(estimate_query_results_bytes(Some(&simple), Some(&[])), expected("empty list falls back to result"));
        assert_eq!(estimate_query_results_bytes(None, None), expected("nothing"));
    }

    /// `selectInactiveResultEvictions`.
    #[test]
    fn inactive_evictions_match_vue() {
        for case in cases("selectInactiveResultEvictions") {
            let entries: Vec<Residency> = case["entries"]
                .as_array()
                .unwrap()
                .iter()
                .map(|entry| Residency {
                    id: text(&entry["id"]).to_string(),
                    estimated_bytes: number(&entry["estimatedBytes"]) as u64,
                    accessed_at: number(&entry["accessedAt"]),
                })
                .collect();
            let got = select_inactive_result_evictions(
                &entries,
                number(&case["maxBytes"]) as u64,
                number(&case["maxCount"]) as usize,
            );
            assert_eq!(json!(got), case["evicted"], "{case}");
        }
    }

    /// `selectResultCachePruneKeys`: the keys and the counts.
    #[test]
    fn prune_selection_matches_vue() {
        for case in cases("selectResultCachePruneKeys") {
            let metadata: Vec<CacheMetadata> = case["metadata"]
                .as_array()
                .unwrap()
                .iter()
                .map(|entry| CacheMetadata {
                    key: text(&entry["key"]).to_string(),
                    byte_size: number(&entry["byteSize"]),
                    created_at: number(&entry["createdAt"]),
                    last_accessed_at: number(&entry["lastAccessedAt"]),
                })
                .collect();
            let options = &case["options"];
            let options = PruneOptions {
                live_keys: options["liveKeys"].as_array().unwrap().iter().map(|key| text(key).to_string()).collect(),
                max_bytes: number(&options["maxBytes"]),
                orphan_grace_ms: number(&options["orphanGraceMs"]),
                max_age_ms: options.get("maxAgeMs").filter(|value| !value.is_null()).map(number),
            };
            let (keys, result) = select_result_cache_prune_keys(&metadata, &options, number(&case["now"]));
            assert_eq!(json!(keys), case["keys"], "{}", case["options"]);
            let want = &case["result"];
            assert_eq!(
                result,
                PruneResult {
                    deleted_entries: number(&want["deletedEntries"]) as usize,
                    deleted_bytes: number(&want["deletedBytes"]),
                    orphan_deletions: number(&want["orphanDeletions"]) as usize,
                    remaining_entries: number(&want["remainingEntries"]) as usize,
                    remaining_bytes: number(&want["remainingBytes"]),
                },
                "{}",
                case["options"]
            );
        }
    }

    /// `tabResultCacheKey`.
    #[test]
    fn cache_key_matches_vue() {
        for case in cases("tabResultCacheKey") {
            assert_eq!(cache_key(text(&case["tabId"])), text(&case["key"]));
        }
    }

    /// The limits are Vue's (`QS:1259-1260`, `tabResultCache.ts:11-13`).
    #[test]
    fn limits_match_vue() {
        use dbx_gpui::tabs::result_cache::*;
        assert_eq!(MAX_CACHED_RESULTS, 5);
        assert_eq!(MAX_CACHED_RESULT_BYTES, 128 * 1024 * 1024);
        assert_eq!(PERSISTENT_CACHE_BYTES, 512 * 1024 * 1024);
        assert_eq!(ORPHAN_GRACE_MS, 24 * 60 * 60 * 1000);
        assert_eq!(MAX_AGE_MS, 30 * 24 * 60 * 60 * 1000);
    }
}
