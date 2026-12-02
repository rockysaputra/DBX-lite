//! `components/connection/ConnectionTreeSelect.vue` and `lib/connection/connectionPickerTree.ts`
//! (P2.4 Task 5): the toolbar's connection picker. A ghost trigger opens a `w-96` card that lists the
//! sidebar layout (groups and connections), with a search box on top.
//!
//! - Trigger: `h-6 w-auto max-w-56 min-w-0 gap-1 px-1 text-xs`, here `font-medium text-foreground`, with
//!   the connection's 14 px `DatabaseIcon`, the label (truncated), the compact production badge for a
//!   production connection and a 12 px `ChevronDown` at 60 % opacity. No connection shows the placeholder.
//! - Rows: group `h-7 gap-1.5 pr-2 text-xs font-medium text-muted-foreground`, indented `8 + 14 * depth`
//!   px, with a 12 px chevron and a 14 px `Folder`; connection `h-8 gap-2 pr-2 text-sm` with a 14 px
//!   `Check` (invisible unless selected) and the `DatabaseIcon`.
//! - Searching expands every group and keeps the connections whose name or group path matches.
//! - Keyboard: ArrowDown / ArrowUp over the connections, Enter selects, Escape closes.

use crate::workspace::metrics::ds;
use std::cell::Cell;
use std::collections::HashSet;
use std::rc::Rc;

use gpui_kit::component::input::{InputEvent, InputState};
use gpui_kit::component::{h_flex, v_flex};
use gpui_kit::{
    canvas, div, prelude::*, svg, App, Bounds, Context, Entity, EventEmitter, FontWeight, KeyDownEvent, Pixels,
    ScrollHandle, SharedString, Subscription, Window,
};

use super::searchable_select::{popover_layer, production_badge, search_box, step_highlight, ListKey, TRIGGER_HEIGHT};
use crate::database_icon::database_icon;
use crate::icons::IconName;
use crate::sidebar::layout::{OrderEntry, SidebarLayout};
use crate::theme::{with_opacity, DbxTheme};

/// `list-class="w-96"`.
pub const LIST_WIDTH: f32 = 384.;
/// Connection rows `h-8`, group rows `h-7`.
pub const CONNECTION_ROW_HEIGHT: f32 = 32.;
pub const GROUP_ROW_HEIGHT: f32 = 28.;

/// What the picker needs of a connection (`ConnectionPickerConnection` plus the icon).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PickerConnection {
    pub id: String,
    pub name: String,
    /// `connectionIconType(config)`.
    pub icon_type: String,
    /// `reason === "connection"` of the production context (the badge).
    pub production: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PickerRowKind {
    Group,
    Connection,
}

/// `ConnectionPickerRow`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PickerRow {
    pub key: String,
    pub kind: PickerRowKind,
    pub id: String,
    pub label: String,
    pub depth: usize,
    pub collapsed: bool,
}

fn connection_row(connection: &PickerConnection, depth: usize) -> PickerRow {
    PickerRow {
        key: format!("connection:{}", connection.id),
        kind: PickerRowKind::Connection,
        id: connection.id.clone(),
        label: if connection.name.is_empty() { connection.id.clone() } else { connection.name.clone() },
        depth,
        collapsed: false,
    }
}

fn collect_layout_ids(entries: &[OrderEntry], into: &mut HashSet<String>) {
    for entry in entries {
        match entry {
            OrderEntry::Connection { id } => {
                into.insert(id.clone());
            }
            OrderEntry::Group { children, .. } => collect_layout_ids(children, into),
        }
    }
}

fn matches_query(name: &str, group_path: &[String], query: &str) -> bool {
    name.to_lowercase().contains(query) || group_path.join(" / ").to_lowercase().contains(query)
}

/// The connections and groups the rows are built from.
struct Lookup<'a> {
    connections: &'a [PickerConnection],
    layout: &'a SidebarLayout,
}

impl<'a> Lookup<'a> {
    fn connection(&self, id: &str) -> Option<&'a PickerConnection> {
        self.connections.iter().find(|connection| connection.id == id)
    }

    fn group_name(&self, id: &str) -> Option<String> {
        self.layout.groups.iter().find(|group| group.id == id).map(|group| group.name.clone())
    }

    /// `subtreeHasConnection`.
    fn has_connection(&self, entries: &[OrderEntry]) -> bool {
        entries.iter().any(|entry| match entry {
            OrderEntry::Connection { id } => self.connection(id).is_some(),
            OrderEntry::Group { id, children } => self.group_name(id).is_some() && self.has_connection(children),
        })
    }

    /// `visitSearch`.
    fn search(&self, entries: &[OrderEntry], depth: usize, path: &[String], query: &str) -> Vec<PickerRow> {
        let mut out = Vec::new();
        for entry in entries {
            match entry {
                OrderEntry::Connection { id } => {
                    let Some(connection) = self.connection(id) else { continue };
                    let row = connection_row(connection, depth);
                    if matches_query(&row.label, path, query) {
                        out.push(row);
                    }
                }
                OrderEntry::Group { id, children } => {
                    let Some(name) = self.group_name(id) else { continue };
                    let mut next = path.to_vec();
                    next.push(name.clone());
                    let rows = self.search(children, depth + 1, &next, query);
                    if rows.is_empty() {
                        continue;
                    }
                    out.push(PickerRow {
                        key: format!("group:{id}"),
                        kind: PickerRowKind::Group,
                        id: id.clone(),
                        label: name,
                        depth,
                        collapsed: false,
                    });
                    out.extend(rows);
                }
            }
        }
        out
    }

    /// `visitTree`.
    fn tree(&self, entries: &[OrderEntry], depth: usize, collapsed: &HashSet<String>, out: &mut Vec<PickerRow>) {
        for entry in entries {
            match entry {
                OrderEntry::Connection { id } => {
                    if let Some(connection) = self.connection(id) {
                        out.push(connection_row(connection, depth));
                    }
                }
                OrderEntry::Group { id, children } => {
                    let Some(name) = self.group_name(id) else { continue };
                    // A group that holds none of the picker's connections is skipped.
                    if !self.has_connection(children) {
                        continue;
                    }
                    let is_collapsed = collapsed.contains(id);
                    out.push(PickerRow {
                        key: format!("group:{id}"),
                        kind: PickerRowKind::Group,
                        id: id.clone(),
                        label: name,
                        depth,
                        collapsed: is_collapsed,
                    });
                    if !is_collapsed {
                        self.tree(children, depth + 1, collapsed, out);
                    }
                }
            }
        }
    }
}

/// `buildConnectionPickerRows`.
pub fn build_picker_rows(
    layout: &SidebarLayout,
    connections: &[PickerConnection],
    collapsed: &HashSet<String>,
    search: &str,
) -> Vec<PickerRow> {
    let lookup = Lookup { connections, layout };
    let query = crate::connections::js::trim(search).to_lowercase();
    let mut layout_ids = HashSet::new();
    collect_layout_ids(&layout.order, &mut layout_ids);
    let mut rows = Vec::new();
    if query.is_empty() {
        lookup.tree(&layout.order, 0, collapsed, &mut rows);
    } else {
        rows = lookup.search(&layout.order, 0, &[], &query);
    }
    // Connections the layout does not place stay reachable at the top level.
    for connection in connections {
        if layout_ids.contains(&connection.id) {
            continue;
        }
        let row = connection_row(connection, 0);
        if query.is_empty() || matches_query(&row.label, &[], &query) {
            rows.push(row);
        }
    }
    rows
}

/// `connectionPickerSelectableRows`.
pub fn selectable_rows(rows: &[PickerRow]) -> Vec<&PickerRow> {
    rows.iter().filter(|row| row.kind == PickerRowKind::Connection).collect()
}

/// What the picker tells its owner.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ConnectionTreeSelectEvent {
    /// `update:modelValue`.
    Selected(String),
    /// `update:open` true.
    Opened,
}

pub struct ConnectionTreeSelect {
    value: String,
    connections: Vec<PickerConnection>,
    layout: SidebarLayout,
    placeholder: SharedString,
    empty_text: SharedString,
    open: bool,
    collapsed: HashSet<String>,
    highlight: Option<usize>,
    search: Entity<InputState>,
    scroll: ScrollHandle,
    trigger_bounds: Rc<Cell<Bounds<Pixels>>>,
    _subscription: Subscription,
}

impl EventEmitter<ConnectionTreeSelectEvent> for ConnectionTreeSelect {}

impl ConnectionTreeSelect {
    pub fn new(
        placeholder: SharedString,
        search_placeholder: SharedString,
        empty_text: SharedString,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let search = cx.new(|cx| InputState::new(window, cx).placeholder(search_placeholder));
        let subscription =
            cx.subscribe_in(&search, window, |this: &mut Self, _, event: &InputEvent, _, cx| match event {
                InputEvent::Change if this.open => {
                    this.highlight = if this.selectable(cx).is_empty() { None } else { Some(0) };
                    this.scroll_to_highlight(cx);
                    cx.notify();
                }
                InputEvent::PressEnter { .. } => this.choose_highlighted(cx),
                _ => {}
            });
        Self {
            value: String::new(),
            connections: Vec::new(),
            layout: SidebarLayout::default(),
            placeholder,
            empty_text,
            open: false,
            collapsed: HashSet::new(),
            highlight: None,
            search,
            scroll: ScrollHandle::new(),
            trigger_bounds: Rc::default(),
            _subscription: subscription,
        }
    }

    pub fn set_value(&mut self, value: impl Into<String>, cx: &mut Context<Self>) {
        let value = value.into();
        if self.value != value {
            self.value = value;
            cx.notify();
        }
    }

    pub fn set_connections(
        &mut self,
        connections: Vec<PickerConnection>,
        layout: SidebarLayout,
        cx: &mut Context<Self>,
    ) {
        self.connections = connections;
        self.layout = layout;
        cx.notify();
    }

    pub fn is_open(&self) -> bool {
        self.open
    }

    pub fn highlight(&self) -> Option<usize> {
        self.highlight
    }

    /// The rows for the current search text.
    pub fn rows(&self, cx: &App) -> Vec<PickerRow> {
        let query = self.search.read(cx).value().to_string();
        build_picker_rows(&self.layout, &self.connections, &self.collapsed, &query)
    }

    fn selectable(&self, cx: &App) -> Vec<String> {
        self.rows(cx).into_iter().filter(|row| row.kind == PickerRowKind::Connection).map(|row| row.id).collect()
    }

    fn selected_connection(&self) -> Option<&PickerConnection> {
        self.connections.iter().find(|connection| connection.id == self.value)
    }

    /// `selectedLabel`.
    pub fn selected_label(&self) -> String {
        if self.value.is_empty() {
            return self.placeholder.to_string();
        }
        self.selected_connection()
            .map(|connection| if connection.name.is_empty() { self.value.clone() } else { connection.name.clone() })
            .unwrap_or_else(|| self.value.clone())
    }

    pub fn open(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.open {
            return;
        }
        self.open = true;
        self.search.update(cx, |input, cx| input.set_value("", window, cx));
        let selectable = self.selectable(cx);
        self.highlight =
            selectable.iter().position(|id| *id == self.value).or(if selectable.is_empty() { None } else { Some(0) });
        self.scroll_to_highlight(cx);
        self.search.update(cx, |input, cx| input.focus(window, cx));
        cx.emit(ConnectionTreeSelectEvent::Opened);
        cx.notify();
    }

    pub fn close(&mut self, cx: &mut Context<Self>) {
        if self.open {
            self.open = false;
            self.highlight = None;
            cx.notify();
        }
    }

    fn toggle_group(&mut self, id: &str, cx: &mut Context<Self>) {
        // Searching keeps every group open (`isSearchActive`).
        if !crate::connections::js::trim(&self.search.read(cx).value()).is_empty() {
            return;
        }
        if !self.collapsed.remove(id) {
            self.collapsed.insert(id.to_string());
        }
        cx.notify();
    }

    /// `selectConnection`.
    pub fn select(&mut self, id: &str, cx: &mut Context<Self>) {
        self.open = false;
        self.highlight = None;
        cx.emit(ConnectionTreeSelectEvent::Selected(id.to_string()));
        cx.notify();
    }

    fn choose_highlighted(&mut self, cx: &mut Context<Self>) {
        if !self.open {
            return;
        }
        let selectable = self.selectable(cx);
        if let Some(id) = self.highlight.and_then(|index| selectable.get(index)) {
            let id = id.clone();
            self.select(&id, cx);
        }
    }

    /// ArrowDown / ArrowUp of `handleKeydown` over the connections, with wrap, keeping the row in view
    /// (`scrollHighlightedRowIntoView`). Home and End stay with the search box.
    fn list_key(&mut self, key: ListKey, cx: &mut Context<Self>) -> bool {
        if !matches!(key, ListKey::Up | ListKey::Down) {
            return false;
        }
        let total = self.selectable(cx).len();
        self.highlight = step_highlight(self.highlight, total, key == ListKey::Down);
        self.scroll_to_highlight(cx);
        cx.notify();
        true
    }

    /// The list's children are the rows (groups included), so the highlighted connection's row index
    /// is the child to reveal.
    fn scroll_to_highlight(&self, cx: &App) {
        let Some(index) = self.highlight else { return };
        let rows = self.rows(cx);
        let target =
            rows.iter().filter(|row| row.kind == PickerRowKind::Connection).nth(index).map(|row| row.key.clone());
        if let Some(position) = target.and_then(|key| rows.iter().position(|row| row.key == key)) {
            self.scroll.scroll_to_item(position);
        }
    }

    fn key_down(&mut self, event: &KeyDownEvent, cx: &mut Context<Self>) {
        match event.keystroke.key.as_str() {
            "down" | "up" => {
                let key = if event.keystroke.key == "down" { ListKey::Down } else { ListKey::Up };
                if self.list_key(key, cx) {
                    cx.stop_propagation();
                }
            }
            "enter" => {
                self.choose_highlighted(cx);
                cx.stop_propagation();
            }
            "escape" => {
                self.close(cx);
                cx.stop_propagation();
            }
            _ => {}
        }
    }
}

impl gpui_kit::Render for ConnectionTreeSelect {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = DbxTheme::get(cx);
        let bounds_cell = self.trigger_bounds.clone();
        let hover_bg = with_opacity(theme.muted, 0.5);
        let selected = self.selected_connection().cloned();
        let label_slot = match &selected {
            Some(connection) => h_flex()
                .min_w_0()
                .items_center()
                .gap(ds(6.))
                .child(database_icon(&connection.icon_type, ds(14.), cx))
                .child(div().min_w_0().truncate().child(self.selected_label()))
                .when(connection.production, |row| row.child(production_badge("toolbar-connection-production", &theme)))
                .into_any_element(),
            None => div()
                .min_w_0()
                .truncate()
                .text_color(theme.muted_foreground)
                .child(self.placeholder.clone())
                .into_any_element(),
        };
        let trigger = h_flex()
            .id("toolbar-connection-trigger")
            .debug_selector(|| "toolbar-connection".into())
            .relative()
            .h(ds(TRIGGER_HEIGHT))
            .max_w(ds(224.))
            .min_w_0()
            .flex_shrink(1.)
            .items_center()
            .justify_between()
            .gap_1()
            .px_1()
            .rounded(theme.radius_md)
            .text_size(ds(12.))
            .line_height(ds(16.))
            .font_weight(FontWeight::MEDIUM)
            .text_color(theme.foreground)
            .cursor_pointer()
            .hover(move |style| style.bg(hover_bg))
            .on_click(cx.listener(|this, _, window, cx| {
                if this.open {
                    this.close(cx);
                } else {
                    this.open(window, cx);
                }
            }))
            .child(
                canvas(move |bounds, _, _| bounds_cell.set(bounds), |_, _, _, _| {})
                    .absolute()
                    .top_0()
                    .left_0()
                    .size_full(),
            )
            .child(label_slot)
            .child(svg().path(IconName::ChevronDown.path()).size(ds(12.)).flex_shrink_0().opacity(0.6));

        let popup = self.open.then(|| self.render_popup(window, &theme, cx));
        div().flex().min_w_0().flex_shrink(1.).child(trigger).children(popup)
    }
}

impl ConnectionTreeSelect {
    fn render_popup(&mut self, window: &mut Window, theme: &DbxTheme, cx: &mut Context<Self>) -> impl IntoElement {
        let rows = self.rows(cx);
        let selectable: Vec<String> =
            rows.iter().filter(|row| row.kind == PickerRowKind::Connection).map(|row| row.id.clone()).collect();
        let highlighted = self.highlight.and_then(|index| selectable.get(index)).cloned();
        let searching = !crate::connections::js::trim(&self.search.read(cx).value()).is_empty();
        let (accent, accent_fg, muted) = (theme.accent, theme.accent_foreground, theme.muted_foreground);

        // The rows are the tracked list's own children (`scroll_to_highlight`).
        let body: Vec<gpui_kit::AnyElement> = if rows.is_empty() {
            vec![div()
                .debug_selector(|| "toolbar-connection-empty".into())
                .px_2()
                .py_2()
                .text_color(muted)
                .child(self.empty_text.clone())
                .into_any_element()]
        } else {
            rows.into_iter()
                .enumerate()
                .map(|(index, row)| {
                    let indent = ds(8. + row.depth as f32 * 14.);
                    let id = row.id.clone();
                    match row.kind {
                        PickerRowKind::Group => {
                            let chevron = if row.collapsed { IconName::ChevronRight } else { IconName::ChevronDown };
                            h_flex()
                                .id(SharedString::from(format!("picker-group-{index}")))
                                .debug_selector({
                                    let id = id.clone();
                                    move || format!("toolbar-connection-group-{id}")
                                })
                                .h(ds(GROUP_ROW_HEIGHT))
                                .w_full()
                                .min_w_0()
                                .flex_shrink_0()
                                .items_center()
                                .gap(ds(6.))
                                .pl(indent)
                                .pr_2()
                                .rounded(theme.radius_md)
                                .text_size(ds(12.))
                                .line_height(ds(16.))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(muted)
                                .when(!searching, |row| {
                                    row.cursor_pointer()
                                        .hover(move |style| style.bg(with_opacity(accent, 0.6)).text_color(accent_fg))
                                        .on_click(cx.listener(move |this, _, _, cx| this.toggle_group(&id, cx)))
                                })
                                .child(svg().path(chevron.path()).size(ds(12.)).flex_shrink_0())
                                .child(svg().path(IconName::Folder.path()).size(ds(14.)).flex_shrink_0())
                                .child(div().min_w_0().truncate().child(row.label))
                                .into_any_element()
                        }
                        PickerRowKind::Connection => {
                            let is_selected = id == self.value;
                            let active = highlighted.as_deref() == Some(id.as_str());
                            let icon_type = self
                                .connections
                                .iter()
                                .find(|connection| connection.id == id)
                                .map(|connection| connection.icon_type.clone())
                                .unwrap_or_default();
                            let check_id = id.clone();
                            h_flex()
                                .id(SharedString::from(format!("picker-connection-{index}")))
                                .debug_selector({
                                    let id = id.clone();
                                    move || format!("toolbar-connection-option-{id}")
                                })
                                .h(ds(CONNECTION_ROW_HEIGHT))
                                .w_full()
                                .min_w_0()
                                .flex_shrink_0()
                                .items_center()
                                .gap_2()
                                .pl(indent)
                                .pr_2()
                                .rounded(theme.radius_md)
                                .cursor_pointer()
                                .when(active, |row| row.bg(accent).text_color(accent_fg))
                                .hover(move |style| style.bg(accent).text_color(accent_fg))
                                .on_click(cx.listener(move |this, _, _, cx| this.select(&id, cx)))
                                .child(
                                    svg()
                                        .path(IconName::Check.path())
                                        .debug_selector({
                                            let id = check_id;
                                            move || format!("toolbar-connection-check-{id}")
                                        })
                                        .size(ds(14.))
                                        .flex_shrink_0()
                                        .opacity(if is_selected { 1. } else { 0. }),
                                )
                                .child(database_icon(&icon_type, ds(14.), cx))
                                .child(div().min_w_0().flex_1().truncate().child(row.label))
                                .into_any_element()
                        }
                    }
                })
                .collect()
        };
        let list = v_flex()
            .id("toolbar-connection-list")
            .debug_selector(|| "toolbar-connection-list".into())
            .max_h(ds(super::searchable_select::LIST_MAX_HEIGHT))
            .overflow_y_scroll()
            .track_scroll(&self.scroll)
            .py_1()
            .children(body);
        popover_layer(
            "connection-tree-select-backdrop",
            self.trigger_bounds.get(),
            window.viewport_size(),
            Some(LIST_WIDTH),
            LIST_WIDTH,
            theme,
            cx,
            |this: &mut Self, _, cx| this.close(cx),
            |this: &mut Self, event, _, cx| this.key_down(event, cx),
            |this: &mut Self, key, _, cx| this.list_key(key, cx),
            v_flex().child(search_box(&self.search, theme)).child(list),
        )
    }
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;

    use gpui_kit::{px, TestAppContext, VisualTestContext};
    use serde_json::json;

    use super::*;

    fn connection(id: &str, name: &str) -> PickerConnection {
        PickerConnection { id: id.into(), name: name.into(), icon_type: "postgres".into(), production: false }
    }

    fn layout() -> SidebarLayout {
        SidebarLayout::from_value(Some(&json!({
            "groups": [
                { "id": "g1", "name": "Prod", "collapsed": false },
                { "id": "g2", "name": "Empty", "collapsed": false },
                { "id": "g3", "name": "Inner", "collapsed": false }
            ],
            "order": [
                { "type": "connection", "id": "a" },
                { "type": "group", "id": "g1", "children": [
                    { "type": "connection", "id": "b" },
                    { "type": "group", "id": "g3", "children": [{ "type": "connection", "id": "c" }] }
                ] },
                { "type": "group", "id": "g2", "children": [] }
            ]
        })))
    }

    fn all() -> Vec<PickerConnection> {
        vec![connection("a", "Alpha"), connection("b", "Beta"), connection("c", "Gamma"), connection("d", "")]
    }

    fn summary(rows: &[PickerRow]) -> Vec<String> {
        rows.iter()
            .map(|row| {
                let kind = if row.kind == PickerRowKind::Group { "G" } else { "C" };
                format!("{}{}{}:{}", " ".repeat(row.depth), kind, if row.collapsed { "+" } else { "" }, row.label)
            })
            .collect()
    }

    #[test]
    fn rows_follow_the_layout_and_append_unplaced_connections() {
        let rows = build_picker_rows(&layout(), &all(), &HashSet::new(), "");
        assert_eq!(
            summary(&rows),
            ["C:Alpha", "G:Prod", " C:Beta", " G:Inner", "  C:Gamma", "C:d"],
            "empty group skipped, unnamed connection shows its id"
        );
        assert_eq!(selectable_rows(&rows).len(), 4);
    }

    #[test]
    fn collapsed_groups_hide_their_children() {
        let collapsed: HashSet<String> = ["g1".to_string()].into();
        let rows = build_picker_rows(&layout(), &all(), &collapsed, "");
        assert_eq!(summary(&rows), ["C:Alpha", "G+:Prod", "C:d"]);
    }

    #[test]
    fn search_expands_groups_and_matches_the_group_path() {
        let collapsed: HashSet<String> = ["g1".to_string()].into();
        // By name: the ancestors of the match stay.
        let rows = build_picker_rows(&layout(), &all(), &collapsed, " gam ");
        assert_eq!(summary(&rows), ["G:Prod", " G:Inner", "  C:Gamma"]);
        // By group path: "prod / inner" matches Gamma only through its groups.
        let rows = build_picker_rows(&layout(), &all(), &HashSet::new(), "prod / inner");
        assert_eq!(summary(&rows), ["G:Prod", " G:Inner", "  C:Gamma"]);
        // Nothing matches.
        assert!(build_picker_rows(&layout(), &all(), &HashSet::new(), "zzz").is_empty());
    }

    fn setup(cx: &mut TestAppContext) -> (Entity<ConnectionTreeSelect>, VisualTestContext) {
        cx.update(|cx| gpui_kit::component::init(cx));
        let slot: Rc<RefCell<Option<Entity<ConnectionTreeSelect>>>> = Rc::default();
        let out = slot.clone();
        let window = cx.add_window(move |window, cx| {
            let select = cx.new(|cx| {
                let mut select = ConnectionTreeSelect::new(
                    "Select a connection".into(),
                    "Search".into(),
                    "No results".into(),
                    window,
                    cx,
                );
                select.connections = all();
                select.layout = layout();
                select.value = "b".into();
                select
            });
            *out.borrow_mut() = Some(select.clone());
            gpui_kit::component::Root::new(select, window, cx)
        });
        let select = slot.borrow_mut().take().expect("select");
        (select, VisualTestContext::from_window(window.into(), cx))
    }

    #[gpui_kit::test]
    fn connection_tree_select_groups_and_search(cx: &mut TestAppContext) {
        let (select, mut cx) = setup(cx);
        cx.simulate_resize(gpui_kit::size(px(900.), px(600.)));
        cx.run_until_parked();
        assert_eq!(cx.update(|_, cx| select.read(cx).selected_label()), "Beta");
        cx.update(|window, cx| select.update(cx, |select, cx| select.open(window, cx)));
        cx.run_until_parked();
        let card = cx.debug_bounds("connection-tree-select-backdrop-card").expect("card");
        assert_eq!(f32::from(card.size.width), LIST_WIDTH, "w-96");
        let beta = cx.debug_bounds("toolbar-connection-option-b").expect("Beta");
        let alpha = cx.debug_bounds("toolbar-connection-option-a").expect("Alpha");
        // The indent is the row's `padding-left` (`8 + 14 * depth`), so the rows share an origin and
        // the leading check icon is what moves.
        let beta_check = cx.debug_bounds("toolbar-connection-check-b").expect("Beta check");
        let alpha_check = cx.debug_bounds("toolbar-connection-check-a").expect("Alpha check");
        assert_eq!(f32::from(beta.size.height), CONNECTION_ROW_HEIGHT);
        assert_eq!(beta.origin.x, alpha.origin.x, "the rows share an origin");
        assert!(
            (f32::from(beta_check.origin.x) - f32::from(alpha_check.origin.x) - 14.).abs() < 0.5,
            "grouped rows are indented 14 px"
        );
        assert!(cx.debug_bounds("toolbar-connection-group-g1").is_some());
        // Opening highlights the selected connection (the second selectable row).
        assert_eq!(cx.update(|_, cx| select.read(cx).highlight()), Some(1));
        // ArrowDown / ArrowUp reach the list while the search box has the focus, with wrap.
        let total = cx.update(|_, cx| select.read(cx).selectable(cx).len());
        cx.simulate_keystrokes("down");
        assert_eq!(cx.update(|_, cx| select.read(cx).highlight()), Some((1 + 1) % total));
        cx.simulate_keystrokes("up");
        assert_eq!(cx.update(|_, cx| select.read(cx).highlight()), Some(1));
        cx.simulate_input("gam");
        cx.run_until_parked();
        assert!(cx.debug_bounds("toolbar-connection-option-a").is_none(), "filtered out");
        assert!(cx.debug_bounds("toolbar-connection-option-c").is_some());
        cx.simulate_keystrokes("enter");
        assert!(!cx.update(|_, cx| select.read(cx).is_open()));
    }

    #[gpui_kit::test]
    fn placeholder_without_a_connection(cx: &mut TestAppContext) {
        let (select, mut cx) = setup(cx);
        cx.update(|_, cx| select.update(cx, |select, cx| select.set_value("", cx)));
        assert_eq!(cx.update(|_, cx| select.read(cx).selected_label()), "Select a connection");
    }
}
