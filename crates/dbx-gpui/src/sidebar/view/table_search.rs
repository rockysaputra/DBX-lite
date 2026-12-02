//! The per-folder table search row (`sidebarTableSearchEnabled`; Vue
//! `lib/sidebar/sidebarTableSearchControl.ts`, `TreeItem.vue:1477-1504`, `connectionStore.ts`
//! `refreshSidebarTableSearch` :6241).
//!
//! With the setting on, an expanded Tables folder that lists tables, views or materialized views
//! (or has a query) gets a search row as its first child: a box with a search icon and a clear
//! button. Typing lists only the matching tables of that folder (one request without paging,
//! the folder's `load_filtered`); clearing reloads the folder. Not ported (parity-gaps "Table
//! search row"): the local-index switch and its refresh button, and the simple display mode's
//! database / schema parents.

use std::collections::HashMap;

use gpui_kit::component::h_flex;
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::{
    div, prelude::*, svg, AnyElement, Context, Entity, IntoElement, MouseButton, SharedString, Subscription, Window,
};

use super::backend::LoadMode;
use super::tree::{Restore, SidebarTree};
use crate::i18n::t;
use crate::icons::IconName;
use crate::settings::editor::EditorSettingsView;
use crate::sidebar::model::FlatRow;
use crate::sidebar::node::{NodeType, TreeNode};
use crate::theme::{with_opacity, DbxTheme};
use crate::workspace::metrics::ds;

/// `tableSearchControlId`.
pub const CONTROL_SUFFIX: &str = ":__table_search";

pub fn control_id(parent_id: &str) -> String {
    format!("{parent_id}{CONTROL_SUFFIX}")
}

/// The parent of a control row id.
pub fn control_parent(id: &str) -> Option<&str> {
    id.strip_suffix(CONTROL_SUFFIX)
}

/// The search rows' state: whether the setting is on, each folder's query and its input.
#[derive(Default)]
pub struct TableSearchState {
    pub enabled: bool,
    /// `sidebarObjectDisplay === "simple"`: the parents are database and schema rows.
    pub simple: bool,
    queries: HashMap<String, String>,
    inputs: HashMap<String, (Entity<InputState>, Subscription)>,
}

impl TableSearchState {
    pub fn query(&self, parent_id: &str) -> &str {
        self.queries.get(parent_id).map(String::as_str).unwrap_or("")
    }
}

/// `parentHasSearchableTableList`.
fn has_searchable_children(node: &TreeNode) -> bool {
    node.children.as_deref().unwrap_or_default().iter().any(|child| {
        matches!(child.node_type, NodeType::Table | NodeType::View | NodeType::MaterializedView | NodeType::LoadMore)
    })
}

/// `insertSidebarTableSearchControls` for the grouped display: a control row after every expanded
/// Tables folder that lists tables or has a query.
pub fn insert_controls(
    rows: Vec<FlatRow>,
    node_of: impl Fn(&str) -> Option<TreeNode>,
    expanded: impl Fn(&str) -> bool,
    state: &TableSearchState,
) -> Vec<FlatRow> {
    let mut out = Vec::with_capacity(rows.len());
    for row in rows {
        let insert = node_of(&row.id).is_some_and(|node| {
            let parent = if state.simple {
                matches!(node.node_type, NodeType::Database | NodeType::Schema)
                    || matches!(&node.node_type, NodeType::Other(kind) if kind == "linked-server-schema")
            } else {
                node.node_type == NodeType::GroupTables
            };
            parent
                && expanded(&node.id)
                && (has_searchable_children(&node) || !js_trim(state.query(&node.id)).is_empty())
        });
        let (id, depth) = (row.id.clone(), row.depth);
        out.push(row);
        if insert {
            out.push(FlatRow { id: control_id(&id), depth: depth + 1 });
        }
    }
    out
}

fn js_trim(text: &str) -> &str {
    crate::connections::js::trim(text)
}

impl SidebarTree {
    /// `settingsStore.editorSettings.sidebarTableSearchEnabled`.
    pub(super) fn read_table_search_enabled(cx: &gpui_kit::App) -> bool {
        cx.try_global::<EditorSettingsView>()
            .and_then(|view| view.get("sidebarTableSearchEnabled"))
            .is_some_and(|value| value == &serde_json::Value::Bool(true))
    }

    /// The text in a folder's search box.
    pub fn table_search_query(&self, parent_id: &str) -> &str {
        self.table_search.query(parent_id)
    }

    /// Whether the visible rows hold the search row of `parent_id`.
    pub fn has_table_search_row(&self, parent_id: &str) -> bool {
        let id = control_id(parent_id);
        self.rows.iter().any(|row| row.id == id)
    }

    /// `updateTableSearchQuery` (remote search): the query is stored and the folder lists only the
    /// matching tables; an empty query reloads the whole folder (`refreshSidebarTableSearch`).
    pub fn set_table_search_query(&mut self, parent_id: &str, text: &str, cx: &mut Context<Self>) {
        let query = js_trim(text).to_string();
        if self.table_search.queries.get(parent_id).map(String::as_str).unwrap_or("") == text {
            return;
        }
        if text.is_empty() {
            self.table_search.queries.remove(parent_id);
        } else {
            self.table_search.queries.insert(parent_id.to_string(), text.to_string());
        }
        let Some(node) = self.model.node(parent_id).cloned() else { return };
        let Some(config) = node.connection_id.as_deref().and_then(|id| self.config(id)).cloned() else { return };
        let generation = self.bump_generation(parent_id);
        self.state.loading.insert(parent_id.to_string());
        self.changed(cx);
        let load = if query.is_empty() {
            let load = self.backend.load_children_swr(config, node, LoadMode::Force);
            Box::pin(async move { Ok(load.await?.children) })
                as futures::future::BoxFuture<'static, Result<Option<Vec<TreeNode>>, String>>
        } else {
            self.backend.load_filtered(config, node, query.clone())
        };
        let id = parent_id.to_string();
        cx.spawn(async move |this, cx| {
            let result = load.await;
            let _ = this.update(cx, |this, cx| {
                // `expectedSidebarTableSearchQuery`: a newer query makes this result stale.
                if js_trim(this.table_search.query(&id)) != query {
                    if this.load_generation_is(&id, generation) {
                        this.state.loading.remove(&id);
                    }
                    this.changed(cx);
                    return;
                }
                this.load_finished(&id, generation, result, Restore::None, false, cx);
            });
        })
        .detach();
    }

    fn table_search_input(
        &mut self,
        parent_id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<InputState> {
        if let Some((input, _)) = self.table_search.inputs.get(parent_id) {
            return input.clone();
        }
        let placeholder = t(cx, "sidebar.searchTablesInCurrentScope");
        let input = cx.new(|cx| InputState::new(window, cx).placeholder(placeholder));
        let parent = parent_id.to_string();
        let subscription = cx.subscribe_in(&input, window, move |this, input, event: &InputEvent, _, cx| {
            if matches!(event, InputEvent::Change) {
                let text = input.read(cx).value().to_string();
                this.set_table_search_query(&parent, &text, cx);
            }
        });
        self.table_search.inputs.insert(parent_id.to_string(), (input.clone(), subscription));
        input
    }

    /// `clearTableSearchQuery`.
    pub fn clear_table_search(&mut self, parent_id: &str, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(input) = self.table_search.inputs.get(parent_id).map(|(input, _)| input.clone()) {
            input.update(cx, |input, cx| input.set_value("", window, cx));
        }
        self.set_table_search_query(parent_id, "", cx);
    }

    /// One search row (`TreeItem.vue:1477-1504`): `flex h-7 items-center gap-1.5 py-0.5 pr-2`, the
    /// box `h-6 rounded border pl-7 pr-6 text-xs`, a 12 px search icon at `left-2`, the clear
    /// button (16 px) while there is text.
    pub(super) fn render_table_search_row(
        &mut self,
        parent_id: &str,
        depth: usize,
        indent: f32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = DbxTheme::get(cx);
        let input = self.table_search_input(parent_id, window, cx);
        let has_text = !self.table_search.query(parent_id).is_empty();
        let parent = parent_id.to_string();
        let selector = SharedString::from(format!("sidebar-table-search-{parent_id}"));
        h_flex()
            .id(selector.clone())
            .debug_selector({
                let selector = selector.clone();
                move || selector.to_string()
            })
            .h(ds(28.))
            .items_center()
            .gap(ds(6.))
            .py(ds(2.))
            .pr(ds(8.))
            .pl(ds(depth as f32 * indent + 8.))
            // `@click.stop @dblclick.stop @mousedown.stop @keydown.stop`.
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(|_, _, cx| cx.stop_propagation())
            .child(
                div()
                    .relative()
                    .flex_1()
                    .min_w_0()
                    .h(ds(24.))
                    .rounded(ds(4.))
                    .border_1()
                    .border_color(theme.border)
                    .bg(with_opacity(theme.background, 0.8))
                    .child(
                        div().absolute().left(ds(8.)).top(ds(5.)).child(
                            svg().path(IconName::Search.path()).size(ds(12.)).text_color(theme.muted_foreground),
                        ),
                    )
                    .child(
                        div()
                            .pl(ds(24.))
                            .pr(ds(24.))
                            .child(Input::new(&input).appearance(false).bordered(false).h(ds(22.)).text_size(ds(12.))),
                    )
                    .when(has_text, |this| {
                        let clear_id = SharedString::from(format!("sidebar-table-search-clear-{parent}"));
                        this.child(
                            div()
                                .id(clear_id.clone())
                                .debug_selector({
                                    let clear_id = clear_id.clone();
                                    move || clear_id.to_string()
                                })
                                .absolute()
                                .right(ds(6.))
                                .top(ds(4.))
                                .size(ds(16.))
                                .flex()
                                .items_center()
                                .justify_center()
                                .rounded(ds(4.))
                                .cursor_pointer()
                                .hover(|style| style.bg(theme.muted))
                                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    cx.stop_propagation();
                                    this.clear_table_search(&parent, window, cx);
                                }))
                                .child(svg().path(IconName::X.path()).size(ds(12.)).text_color(theme.muted_foreground)),
                        )
                    }),
            )
            .into_any_element()
    }
}
