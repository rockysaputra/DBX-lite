//! The tree's search row and everything it drives (`ConnectionTree.vue` :2524-2582, :2690-2696):
//! the debounced query, Regex mode, the local-search switch, "Filter by type" and "Sort
//! connections" (the list options menu), the active-connections filter, Locate, and the
//! filtered display tree they produce.
//!
//! The filter (`filterSidebarTree`) never touches the live model: it runs over a copy whose
//! `is_expanded` flags come from the user's expansion state, and the result is a second
//! [`TreeModel`] ([`Display`]) the list draws from. Remote search reloads object folders with
//! the query as `filter` through the Task 3 loader, one sweep at a time, a new keystroke
//! superseding the previous run (`sidebarSearchTaskRunner.ts`).

use crate::workspace::metrics::{ds, ds_px, rem_scale};
use std::cell::Cell;
use std::collections::HashSet;
use std::rc::Rc;
use std::time::Duration;

use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::{h_flex, v_flex};
use gpui_kit::{
    anchored, canvas, deferred, div, point, prelude::*, px, size, svg, Animation, AnimationExt as _, App, Bounds,
    Context, Div, ElementId, Entity, Focusable as _, FontWeight, KeyDownEvent, MouseButton, Pixels, Rgba,
    ScrollStrategy, SharedString, Subscription, Transformation, Window,
};
use serde_json::Value;

use super::backend::LoadMode;
use super::tree::{Restore, SidebarTree};
use crate::connection_dialog::widgets::{button_frame, ring_shadow, ButtonVariant};
use crate::connections::js;
use crate::i18n::{t, t_args};
use crate::icons::IconName;
use crate::settings::editor::EditorSettingsView;
use crate::sidebar::layout::ConnectionSortMode;
use crate::sidebar::model::{TreeModel, TreeState};
use crate::sidebar::node::{NodeType, TreeNode};
use crate::sidebar::search::{
    collect_search_tasks, compile_search_regex, filter_tree, is_searchable_object_group, locate_step,
    remote_search_query, resolve_dispatch_mode, resolve_filter_guards, resolve_object_search_filter,
    searchable_node_types, subtree_preserver, with_expansion, DispatchMode, FilterContext, LocateStep, LocateTarget,
    SearchExpansion, SearchLoadingTracker, SearchQuery, SearchScope, SearchTask, SearchTaskKind, SweepContext,
};
use crate::theme::{mix, with_opacity, DbxTheme};
use crate::workspace::title_bar::Toast;
use crate::workspace::with_tooltip;

/// `CT:2524-2582` geometry, in px.
pub const SEARCH_INPUT_HEIGHT: f32 = 24.;
/// `pl-7`.
pub const SEARCH_PAD_LEFT: f32 = 28.;
/// `pr-[4.75rem]`.
pub const SEARCH_PAD_RIGHT: f32 = 76.;
/// `text-xs`.
pub const SEARCH_TEXT_SIZE: f32 = 12.;
/// The locate, list options and active-connections buttons (`h-6 w-6`).
pub const ROW_BUTTON_SIZE: f32 = 24.;
/// The debounce of `deferredSearchQuery` (CT:214-216).
pub const SEARCH_DEBOUNCE: Duration = Duration::from_millis(300);
/// How long the locate flash stays (`flashSidebarNode`, CT:1465-1468).
pub const HIGHLIGHT_HOLD: Duration = Duration::from_millis(1800);
/// The fade after it (`.tree-item-highlight { transition: background-color 0.28s ease-out }`).
pub const HIGHLIGHT_FADE: Duration = Duration::from_millis(280);
const FADE_STEPS: u32 = 14;
/// `bg-green-500` (Tailwind v4: oklch(72.3% 0.219 149.579)).
const GREEN_500: u32 = 0x00c950;

/// The filtered tree the list draws while a search, a type filter or the connected-only filter
/// is on.
pub(super) struct Display {
    pub model: TreeModel,
    /// Only `expanded` is used: the rows search opened, plus the ones that were open.
    pub state: TreeState,
}

/// Everything [`SidebarTree::recompute_display`] reads.
#[derive(Clone, PartialEq)]
struct DisplayKey {
    version: u64,
    expanded: HashSet<String>,
    connected: HashSet<String>,
    pinned: Vec<String>,
    collapsed: HashSet<String>,
    deferred: String,
    regex: bool,
    scopes: Vec<SearchScope>,
    connected_only: bool,
}

/// A remote search in progress (`loadSidebarSearchTargets`).
struct SearchRun {
    generation: u64,
    scheduled: HashSet<String>,
    /// Rows this run started loading and still waits for.
    waiting: HashSet<String>,
}

/// "Locate in sidebar" in progress (`locateTabInSidebar`).
struct LocateRun {
    target: LocateTarget,
    /// Rows already asked to load: a row that still has no children after its load is not asked again.
    attempted: HashSet<String>,
}

pub(super) struct SearchState {
    pub input: Entity<InputState>,
    /// `regexMode`.
    pub regex_mode: bool,
    /// `deferredSearchQuery`.
    pub deferred: String,
    /// `store.sidebarSearchQuery`: what folder loads filter by.
    pub remote_query: String,
    /// The text last turned into a debounce, to notice edits made elsewhere (type-to-search).
    seen: String,
    debounce: u64,
    /// `selectedSearchScopes`.
    pub scopes: Vec<SearchScope>,
    /// `searchCollapsedIds`.
    pub collapsed: HashSet<String>,
    pub expansion: SearchExpansion,
    pub tracker: SearchLoadingTracker,
    run: Option<SearchRun>,
    /// `showConnectedConnectionsOnly`.
    pub show_connected_only: bool,
    pub disconnecting_all: bool,
    pub options_open: bool,
    options_bounds: Rc<Cell<Bounds<Pixels>>>,
    pub display: Option<Display>,
    /// The inputs `display` was built from; an unchanged key skips the rebuild.
    display_key: Option<DisplayKey>,
    /// How many times the debounced query changed (a test seam).
    pub runs: usize,
    /// `isRootListPartial` as last applied to the drag state.
    partial: bool,
    locate: Option<LocateRun>,
    /// The active tab's sidebar target; P2.4 / P2.6 set it. Without one Locate does nothing.
    pub locate_target: Option<LocateTarget>,
    /// `animationId` of the locate button.
    pub locate_animation: u64,
    /// The flash after the highlight: the row and its remaining opacity.
    fade: Option<(String, f32)>,
    highlight_generation: u64,
}

impl SearchState {
    pub(super) fn new(window: &mut Window, cx: &mut Context<SidebarTree>) -> (SearchState, Subscription) {
        let placeholder = t(cx, "grid.search");
        let input = cx.new(|cx| InputState::new(window, cx).placeholder(placeholder));
        let subscription =
            cx.subscribe_in(&input, window, |this: &mut SidebarTree, input, event: &InputEvent, _, cx| {
                if matches!(event, InputEvent::Change) {
                    let text = input.read(cx).value().to_string();
                    if this.type_search != text {
                        this.type_search = text;
                    }
                    this.query_edited(cx);
                }
            });
        let state = SearchState {
            input,
            regex_mode: false,
            deferred: String::new(),
            remote_query: String::new(),
            seen: String::new(),
            debounce: 0,
            scopes: Vec::new(),
            collapsed: HashSet::new(),
            expansion: SearchExpansion::default(),
            tracker: SearchLoadingTracker::default(),
            run: None,
            show_connected_only: false,
            disconnecting_all: false,
            options_open: false,
            options_bounds: Rc::new(Cell::new(Bounds::default())),
            display: None,
            display_key: None,
            runs: 0,
            partial: false,
            locate: None,
            locate_target: None,
            locate_animation: 0,
            fade: None,
            highlight_generation: 0,
        };
        (state, subscription)
    }
}

/// `deferredSearchQuery`: trimmed, and lower-cased unless Regex mode is on (CT:206).
fn normalized_query(text: &str, regex: bool) -> String {
    let trimmed = js::trim(text);
    if regex {
        trimmed.to_string()
    } else {
        trimmed.to_lowercase()
    }
}

fn setting_bool(cx: &App, key: &str) -> bool {
    cx.try_global::<EditorSettingsView>().and_then(|view| view.get(key)).and_then(Value::as_bool).unwrap_or(false)
}

/// `sidebarConnectionSortMode`.
pub(super) fn connection_sort_mode(cx: &App) -> ConnectionSortMode {
    super::ViewSettings::read(cx).connection_sort_mode
}

/// `settingsStore.updateEditorSettings({ key: value })`: the global changes and the whole object
/// is saved on `services::runtime()`, never on the UI thread (without services, e.g. in a partial
/// test setup, only the global changes).
fn update_editor_setting(cx: &mut App, key: &'static str, value: Value) {
    crate::grid::settings::update_grid_setting(key, value, cx);
}

// =============================================================================================
// State: the query, the filters, the display tree
// =============================================================================================

impl SidebarTree {
    /// The text in the search box.
    pub fn search_text(&self) -> &str {
        &self.type_search
    }

    /// `deferredSearchQuery`.
    pub fn search_query(&self) -> &str {
        &self.search.deferred
    }

    pub fn regex_mode(&self) -> bool {
        self.search.regex_mode
    }

    /// Regex mode with an expression the engine rejects (the input shows the destructive border).
    pub fn regex_invalid(&self) -> bool {
        self.search.regex_mode && compile_search_regex(&self.type_search).invalid
    }

    pub fn search_scopes(&self) -> &[SearchScope] {
        &self.search.scopes
    }

    pub fn show_connected_only(&self) -> bool {
        self.search.show_connected_only
    }

    /// Whether a remote search is loading (the leading icon is the spinner).
    pub fn search_loading(&self) -> bool {
        self.search.tracker.is_loading()
    }

    /// How many times the debounced query changed (a test seam).
    pub fn search_runs(&self) -> usize {
        self.search.runs
    }

    pub fn set_locate_target(&mut self, target: Option<LocateTarget>) {
        self.search.locate_target = target;
    }

    /// The rows search opened itself and the ones it reloaded filtered (test accessor).
    pub fn search_tracked(&self) -> Vec<String> {
        self.search.expansion.tracked()
    }

    /// `resolveSidebarFilterGuards` over the live state.
    fn filter_guards(&self) -> crate::sidebar::search::FilterGuards {
        resolve_filter_guards(self.search.show_connected_only, &self.type_search, !self.search.scopes.is_empty())
    }

    /// `isRootListPartial`: the root list is filtered, so reordering it is off (`reorder-disabled`).
    pub(super) fn is_root_list_partial(&self) -> bool {
        self.filter_guards().is_root_list_partial
    }

    /// Passes a change of `isRootListPartial` on to the drag state.
    pub(super) fn sync_reorder_disabled(&mut self) {
        let partial = self.is_root_list_partial();
        if partial != self.search.partial {
            self.search.partial = partial;
            self.reorder_disabled = partial;
        }
    }

    /// The chevron of a connection group while filtering: the filter's own open state follows
    /// what the list shows (the group's layout flag is toggled by the caller).
    pub(super) fn search_note_toggle(&mut self, id: &str) {
        if !self.is_tree_search_filtering() || self.display_node(id).and_then(|node| node.children.as_ref()).is_none() {
            return;
        }
        if self.row_expanded(id) {
            self.search.collapsed.insert(id.to_string());
        } else {
            self.search.collapsed.remove(id);
        }
    }

    /// `isTreeSearchFiltering`.
    pub(super) fn is_tree_search_filtering(&self) -> bool {
        self.filter_guards().is_tree_search_filtering
    }

    /// `isSearchProjectionActive` (CT:1410): collapsing then keeps the subtree loaded.
    pub(super) fn search_projection_active(&self) -> bool {
        self.is_tree_search_filtering() || !self.search.deferred.is_empty()
    }

    /// Whether the rows shown are a filtered copy of the model.
    fn filtering_active(&self) -> bool {
        self.search.show_connected_only || !self.search.deferred.is_empty() || !self.search.scopes.is_empty()
    }

    /// A row as the list shows it: the filtered copy while a filter is on.
    pub(super) fn display_node(&self, id: &str) -> Option<&TreeNode> {
        match &self.search.display {
            Some(display) => display.model.node(id),
            None => self.model.node(id),
        }
    }

    /// Whether a row is drawn open.
    pub(super) fn row_expanded(&self, id: &str) -> bool {
        match &self.search.display {
            Some(display) => display.state.expanded.contains(id),
            None => self.state.expanded.contains(id),
        }
    }

    /// Rebuilds the filtered copy (`filteredNodes`, CT:779-796). Also resets the connected-only
    /// filter once nothing is connected (CT:229-235).
    pub(super) fn recompute_display(&mut self) {
        if self.search.show_connected_only && self.state.connected.is_empty() {
            self.search.show_connected_only = false;
        }
        if !self.filtering_active() {
            self.search.display = None;
            self.search.display_key = None;
            return;
        }
        let key = DisplayKey {
            version: self.model.version(),
            expanded: self.state.expanded.clone(),
            connected: self.state.connected.clone(),
            pinned: self.pinned.clone(),
            collapsed: self.search.collapsed.clone(),
            deferred: self.search.deferred.clone(),
            regex: self.search.regex_mode,
            scopes: self.search.scopes.clone(),
            connected_only: self.search.show_connected_only,
        };
        if self.search.display.is_some() && self.search.display_key.as_ref() == Some(&key) {
            return;
        }
        self.search.display_key = Some(key);
        let live = with_expansion(self.model.roots(), &self.state.expanded);
        let query = SearchQuery { text: self.search.deferred.clone(), regex: self.search.regex_mode };
        let context =
            FilterContext { collapsed: &self.search.collapsed, connected: &self.state.connected, pinned: &self.pinned };
        let active_only = self.search.show_connected_only.then_some(&self.state.connected);
        let filtered = filter_tree(&live, &query, &self.search.scopes, active_only, &context);
        let mut state = TreeState::default();
        state.expanded = filtered.expanded_ids();
        let mut model = TreeModel::default();
        model.set_roots(filtered.roots);
        self.search.display = Some(Display { model, state });
    }

    /// A key press, a paste or `type_search` changed: the debounce starts over.
    pub(super) fn query_edited(&mut self, cx: &mut Context<Self>) {
        if self.search.seen == self.type_search {
            return;
        }
        self.search.seen = self.type_search.clone();
        self.search.debounce += 1;
        let generation = self.search.debounce;
        let normalized = normalized_query(&self.type_search, self.search.regex_mode);
        if normalized.is_empty() {
            self.set_deferred(String::new(), cx);
            return;
        }
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(SEARCH_DEBOUNCE).await;
            let _ = this.update(cx, |this, cx| {
                if this.search.debounce == generation {
                    this.set_deferred(normalized, cx);
                }
            });
        })
        .detach();
    }

    fn set_deferred(&mut self, query: String, cx: &mut Context<Self>) {
        if self.search.deferred == query {
            return;
        }
        let old = std::mem::replace(&mut self.search.deferred, query);
        let was_regex = self.search.regex_mode;
        self.deferred_changed(old, was_regex, cx);
    }

    /// Sets the text of the search box (a typed edit, as far as the tree can tell).
    pub fn set_query(&mut self, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.type_search = text.to_string();
        let input = self.search.input.clone();
        let text = text.to_string();
        input.update(cx, |input, cx| input.set_value(text, window, cx));
        self.query_edited(cx);
    }

    /// Esc in the search box, or the clear button (`searchQuery = ""`).
    pub fn clear_query(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.set_query("", window, cx);
    }

    /// The regex toggle (CT:221-227): the query is re-read at once so a pending debounce cannot
    /// overwrite a case-sensitive expression.
    pub fn toggle_regex(&mut self, cx: &mut Context<Self>) {
        let was_regex = self.search.regex_mode;
        self.search.regex_mode = !was_regex;
        self.search.debounce += 1;
        let old =
            std::mem::replace(&mut self.search.deferred, normalized_query(&self.type_search, self.search.regex_mode));
        self.deferred_changed(old, was_regex, cx);
    }

    /// The local-search switch: `sidebarGlobalSearchLocal`.
    pub fn set_local_search(&mut self, local: bool, cx: &mut Context<Self>) {
        update_editor_setting(cx, "sidebarGlobalSearchLocal", Value::Bool(local));
        cx.notify();
    }

    pub fn local_search(&self, cx: &App) -> bool {
        setting_bool(cx, "sidebarGlobalSearchLocal")
    }

    /// The `watch([deferredSearchQuery, regexMode])` of CT:288-339.
    fn deferred_changed(&mut self, old_query: String, was_regex: bool, cx: &mut Context<Self>) {
        let query = self.search.deferred.clone();
        let regex = self.search.regex_mode;
        self.search.runs += 1;
        self.search.remote_query = remote_search_query(regex, &query).to_string();
        let mode = resolve_dispatch_mode(&query, regex, was_regex, setting_bool(cx, "sidebarGlobalSearchLocal"));
        // A new keystroke supersedes the previous search.
        self.search.run = None;
        match mode {
            // A projection over the loaded rows: no backend call.
            DispatchMode::Regex | DispatchMode::None => {
                self.search.tracker.cancel();
                self.restore_tracked(cx);
            }
            DispatchMode::Ordinary if query.is_empty() => {
                self.search.tracker.cancel();
                if !old_query.is_empty() {
                    self.restore_tracked(cx);
                }
            }
            DispatchMode::Ordinary => {
                let generation = self.search.tracker.begin();
                self.search.run = Some(SearchRun { generation, scheduled: HashSet::new(), waiting: HashSet::new() });
                self.changed(cx);
                self.search_advance(cx);
            }
        }
        self.changed(cx);
    }

    // ----------------------------------------------------------------------- scope and sort

    /// `toggleSearchScope`.
    pub fn toggle_scope(&mut self, scope: SearchScope, cx: &mut Context<Self>) {
        match self.search.scopes.iter().position(|selected| *selected == scope) {
            Some(index) => {
                self.search.scopes.remove(index);
            }
            None => self.search.scopes.push(scope),
        }
        self.changed(cx);
    }

    /// `clearSearchScopeFilter`.
    pub fn clear_scopes(&mut self, cx: &mut Context<Self>) {
        self.search.scopes.clear();
        self.changed(cx);
    }

    /// `updateConnectionListSortMode`: saved with the editor settings, and the roots re-sorted.
    pub fn set_sort_mode(&mut self, mode: &str, cx: &mut Context<Self>) {
        if !matches!(mode, "manual" | "asc" | "desc") {
            return;
        }
        update_editor_setting(cx, "sidebarConnectionSortMode", Value::String(mode.to_string()));
        let (configs, layout, pinned) = (self.configs.clone(), self.layout().cloned(), self.pinned.clone());
        self.set_connections(configs, layout, pinned, cx);
    }

    /// The `ActiveConnectionFilterButton` click.
    pub fn toggle_connected_only(&mut self, cx: &mut Context<Self>) {
        self.search.show_connected_only = !self.search.show_connected_only;
        self.changed(cx);
    }

    /// `disconnectAllActiveConnections` (CT:237-260). Failures of the backend calls are not
    /// observed (docs/gpui/parity-gaps.md).
    pub fn disconnect_all_active(&mut self, cx: &mut Context<Self>) {
        if self.search.disconnecting_all {
            return;
        }
        let mut ids: Vec<String> = self.state.connected.iter().cloned().collect();
        ids.sort();
        if ids.is_empty() {
            self.search.show_connected_only = false;
            self.changed(cx);
            return;
        }
        self.search.disconnecting_all = true;
        for id in &ids {
            self.disconnect(id, cx);
        }
        let count = ids.len().to_string();
        Toast::show(
            t_args(cx, "connection.disconnectedSelected", &[("count", &count)]),
            Duration::from_millis(2000),
            cx,
        );
        self.search.disconnecting_all = false;
        if self.state.connected.is_empty() {
            self.search.show_connected_only = false;
        }
        self.changed(cx);
    }

    // ---------------------------------------------------------------- toggling during a filter

    /// A chevron click while a filter is on (`onSearchToggle`, CT:1886-1892): the decision
    /// follows what the list shows, which search may have opened by itself. Returns whether the
    /// click was handled; a closed row whose children are not loaded falls through to the normal
    /// toggle, which loads them.
    pub(super) fn search_toggle(&mut self, id: &str, cx: &mut Context<Self>) -> bool {
        if !self.is_tree_search_filtering() || self.search.display.is_none() {
            return false;
        }
        let Some(shown) = self.display_node(id) else { return false };
        if shown.children.is_none() {
            return false;
        }
        if self.row_expanded(id) {
            self.search.collapsed.insert(id.to_string());
            if self.state.loading.contains(id) {
                self.cancel_load(id);
            }
            self.state.expanded.remove(id);
            self.changed(cx);
            return true;
        }
        self.search.collapsed.remove(id);
        let loaded = self.state.loaded.contains(id)
            || self.model.node(id).and_then(|node| node.children.as_ref()).is_some_and(|c| !c.is_empty());
        if loaded {
            self.state.expanded.insert(id.to_string());
            self.changed(cx);
            return true;
        }
        false
    }

    /// `collapseAllTreeNodes` while filtering (CT:2239-2246): every row with children is marked
    /// closed in the filter as well, or the filter would reopen them.
    pub(super) fn search_collapse_all(&mut self) {
        if !self.is_tree_search_filtering() {
            return;
        }
        fn expandable(nodes: &[TreeNode], out: &mut HashSet<String>) {
            for node in nodes {
                if let Some(children) = &node.children {
                    out.insert(node.id.clone());
                    expandable(children, out);
                }
            }
        }
        let mut ids = HashSet::new();
        expandable(self.model.roots(), &mut ids);
        self.search.collapsed = ids;
    }

    /// Collapses a row. While a search is on the subtree stays loaded (the release of a large
    /// collapsed subtree is skipped, `shouldReleaseCollapsedTreeNodeChildren`, RH:637).
    pub(super) fn collapse_node(&mut self, id: &str) {
        if self.search_projection_active() {
            self.state.expanded.remove(id);
        } else {
            self.model.collapse(id, &mut self.state);
        }
    }

    // -------------------------------------------------------------------- remote search

    /// The filter a folder load applies (`activeTreeLoadSearchFilter`): the query, unless a row
    /// above the folder already matches it by name.
    pub(super) fn search_filter_for(&self, id: &str) -> Option<String> {
        let node = self.model.node(id)?;
        if node.connection_id.is_none()
            || !is_searchable_object_group(&node.node_type)
            || self.search.remote_query.is_empty()
        {
            return None;
        }
        let query = SearchQuery { text: self.search.remote_query.clone(), regex: false };
        let searchable = searchable_node_types(&self.search.scopes);
        let filter = resolve_object_search_filter(self.model.roots(), id, &query, searchable.as_ref());
        (!filter.is_empty()).then_some(filter)
    }

    /// A folder load with the search filter: no cache read, nothing stored, no further page.
    /// The result is dropped when the query changed meanwhile (`isTreeLoadSearchChanged`).
    pub(super) fn load_filtered_node(&mut self, id: &str, filter: String, cx: &mut Context<Self>) {
        let Some(node) = self.model.node(id).cloned() else { return };
        let connection_id = node.connection_id.clone().unwrap_or_else(|| node.id.clone());
        let Some(config) = self.config(&connection_id).cloned() else { return };
        let generation = self.bump_generation(id);
        self.state.loading.insert(id.to_string());
        self.state.expanded.insert(id.to_string());
        self.changed(cx);
        let load = self.backend.load_filtered(config, node, filter.clone());
        let id = id.to_string();
        cx.spawn(async move |this, cx| {
            let result = load.await;
            let _ = this.update(cx, |this, cx| {
                if this.search.remote_query != filter {
                    if this.load_generation_is(&id, generation) {
                        this.state.loading.remove(&id);
                    }
                    this.changed(cx);
                    return;
                }
                if this.load_finished(&id, generation, result, Restore::None, false, cx) {
                    this.search.expansion.mark_filtered(&id, false);
                }
            });
        })
        .detach();
    }

    /// One step of the run: the rows not scheduled yet load; when nothing is left and nothing is
    /// loading the run ends (CT:366-379).
    pub(super) fn search_advance(&mut self, cx: &mut Context<Self>) {
        let Some(run) = self.search.run.as_mut() else { return };
        run.waiting.retain(|id| self.state.loading.contains(id));
        if !run.waiting.is_empty() {
            return;
        }
        let generation = run.generation;
        let query = SearchQuery { text: self.search.remote_query.clone(), regex: false };
        let preserves = subtree_preserver(&query, searchable_node_types(&self.search.scopes));
        let tasks = {
            let run = self.search.run.as_ref().expect("the run was just read");
            let context = SweepContext {
                connected: &self.state.connected,
                active_connection: self.active_connection.as_deref(),
                expanded: &self.state.expanded,
                loaded: &self.state.loaded,
                expansion: &self.search.expansion,
                preserves: &preserves,
            };
            collect_search_tasks(self.model.roots(), &context, &run.scheduled)
        };
        if tasks.is_empty() {
            self.search.run = None;
            self.search.tracker.end(generation);
            cx.notify();
            return;
        }
        for task in tasks {
            if let Some(run) = self.search.run.as_mut() {
                run.scheduled.insert(task.id.clone());
                run.waiting.insert(task.id.clone());
            }
            self.start_search_task(&task, cx);
        }
        // A task that could not start (no config, a row that is gone) is not waited for.
        if let Some(run) = self.search.run.as_mut() {
            run.waiting.retain(|id| self.state.loading.contains(id));
        }
        if self.search.run.as_ref().is_some_and(|run| run.waiting.is_empty()) {
            self.search_advance(cx);
        }
    }

    fn start_search_task(&mut self, task: &SearchTask, cx: &mut Context<Self>) {
        match task.kind {
            SearchTaskKind::ConnectionRoot => self.load_node(&task.id, false, LoadMode::Cached, Restore::None, cx),
            SearchTaskKind::Container => {
                self.search.expansion.mark_filtered(&task.id, task.was_collapsed);
                self.load_node(&task.id, true, LoadMode::Force, Restore::None, cx);
            }
            SearchTaskKind::FilterFolder => {
                self.search.expansion.mark_filtered(&task.id, task.was_collapsed);
                let filter = self.search_filter_for(&task.id).unwrap_or_else(|| self.search.remote_query.clone());
                self.load_filtered_node(&task.id, filter, cx);
            }
            SearchTaskKind::UnfilterFolder => {
                self.search.expansion.mark_unfiltered(&task.id);
                self.load_node(&task.id, true, LoadMode::Force, Restore::None, cx);
            }
        }
    }

    /// `restoreTrackedSearchTargets` (CT:454-462): folders search opened on its own close again
    /// and drop their filtered rows; the others reload in full.
    fn restore_tracked(&mut self, cx: &mut Context<Self>) {
        let tracked = self.search.expansion.tracked();
        if tracked.is_empty() {
            return;
        }
        let mut reload = Vec::new();
        for id in &tracked {
            let Some(node) = self.model.node(id).cloned() else { continue };
            let auto = self.search.expansion.is_auto_expanded(id);
            if is_searchable_object_group(&node.node_type) {
                if auto {
                    self.state.expanded.remove(id);
                    self.forget_below(id, &HashSet::new());
                    self.model.set_children(id, Vec::new());
                    self.state.loaded.remove(id);
                } else {
                    reload.push(id.clone());
                }
            } else if auto {
                self.state.expanded.remove(id);
            }
        }
        self.search.expansion.clear();
        for id in reload {
            self.load_node(&id, false, LoadMode::Force, Restore::None, cx);
        }
    }

    // ------------------------------------------------------------------------------ locate

    /// The Locate button: the active tab's target, if it has one (`if (!tab) return`).
    pub fn locate_active_tab(&mut self, cx: &mut Context<Self>) {
        self.search.locate_animation += 1;
        cx.notify();
        if let Some(target) = self.search.locate_target.clone() {
            self.locate(target, cx);
        }
    }

    /// `locateTabInSidebar` (CT:1564-1671): reconnects when needed, loads down to the target,
    /// clears the filters, opens the ancestors, selects the row, scrolls to it and flashes it.
    pub fn locate(&mut self, target: LocateTarget, cx: &mut Context<Self>) {
        if self.config(&target.connection_id).is_none() {
            return;
        }
        let connection_id = target.connection_id.clone();
        self.search.locate = Some(LocateRun { target, attempted: HashSet::new() });
        if !self.state.connected.contains(&connection_id) && !self.state.connecting.contains(&connection_id) {
            self.start_connect(&connection_id, cx);
            return;
        }
        self.locate_advance(cx);
    }

    /// Called after every finished load and connect: the next step of a locate run.
    pub(super) fn locate_advance(&mut self, cx: &mut Context<Self>) {
        let Some(run) = self.search.locate.as_ref() else { return };
        let connection_id = run.target.connection_id.clone();
        if self.state.connecting.contains(&connection_id) {
            return;
        }
        if !self.state.connected.contains(&connection_id) {
            // The reconnect failed: nothing to locate.
            self.search.locate = None;
            return;
        }
        // A row still loading answers on its own; this runs again when it does.
        if self.state.loading.iter().any(|id| self.search.locate.as_ref().is_some_and(|run| run.attempted.contains(id)))
        {
            return;
        }
        let target = run.target.clone();
        // A database holds its Queries row before anything is loaded, so that row does not count
        // as loaded children (same rule as `toggle`).
        let loaded = |node: &TreeNode| {
            self.state.loaded.contains(&node.id)
                || node
                    .children
                    .as_ref()
                    .is_some_and(|children| children.iter().any(|child| child.node_type.as_str() != "saved-sql-root"))
        };
        match locate_step(self.model.roots(), &loaded, &target) {
            LocateStep::Found(path) => {
                self.search.locate = None;
                self.finish_locate(&path, cx);
            }
            LocateStep::Load(id) => {
                // A row already loading calls back when it is done.
                if self.state.loading.contains(&id) {
                    return;
                }
                let first = self.search.locate.as_mut().is_some_and(|run| run.attempted.insert(id.clone()));
                if first {
                    self.load_node(&id, true, LoadMode::Cached, Restore::None, cx);
                } else {
                    self.search.locate = None;
                }
            }
            LocateStep::LoadAll(folder) => {
                let first =
                    self.search.locate.as_mut().is_some_and(|run| run.attempted.insert(format!("{folder}\0all")));
                if first {
                    self.load_all_for_locate(&folder, cx);
                } else {
                    self.search.locate = None;
                }
            }
            LocateStep::Missing => self.search.locate = None,
        }
    }

    /// `loadTableForLocate`: the table is past the first page, so the folder loads every page.
    fn load_all_for_locate(&mut self, folder_id: &str, cx: &mut Context<Self>) {
        let Some(folder) = self.model.node(folder_id).cloned() else { return };
        let connection_id = folder.connection_id.clone().unwrap_or_else(|| folder.id.clone());
        let Some(config) = self.config(&connection_id).cloned() else { return };
        let generation = self.bump_generation(folder_id);
        let load = self.backend.load_all_pages(config, folder);
        let folder_id = folder_id.to_string();
        cx.spawn(async move |this, cx| {
            let result = load.await;
            let _ = this.update(cx, |this, cx| {
                // A refresh, collapse or disconnect meanwhile supersedes this result.
                if !this.load_generation_is(&folder_id, generation) {
                    this.search.locate = None;
                    return this.changed(cx);
                }
                this.cancel_load(&folder_id);
                match result {
                    Ok(rows) => {
                        let rows = this.pin_loaded(&folder_id, rows);
                        this.model.set_children(&folder_id, rows);
                        this.state.loaded.insert(folder_id.clone());
                    }
                    Err(_) => this.search.locate = None,
                }
                this.locate_advance(cx);
            });
        })
        .detach();
    }

    /// The end of a locate run (CT:1605-1670).
    fn finish_locate(&mut self, path: &[String], cx: &mut Context<Self>) {
        // Clear every filter so the row is visible.
        if self.filter_guards().is_root_list_partial {
            self.search.debounce += 1;
            self.type_search.clear();
            self.search.seen.clear();
            // The box itself is emptied by the next paint (`render_search_row`).
            self.search.show_connected_only = false;
            self.search.scopes.clear();
            if !self.search.deferred.is_empty() {
                let old = std::mem::take(&mut self.search.deferred);
                let was_regex = self.search.regex_mode;
                self.deferred_changed(old, was_regex, cx);
            }
        }
        let Some((target, ancestors)) = path.split_last() else { return };
        // Open the ancestors; a row whose children never loaded stays closed (an arrow with
        // nothing under it, issue #5850). Connection groups open too.
        for id in ancestors {
            let Some(node) = self.model.node(id) else { continue };
            let usable = node.node_type == NodeType::ConnectionGroup
                || self.state.loaded.contains(id)
                || node.children.as_ref().is_some_and(|children| !children.is_empty());
            if usable {
                self.state.expanded.insert(id.clone());
            }
        }
        self.state.selected = Some(target.clone());
        self.state.selection = vec![target.clone()];
        self.state.anchor = Some(target.clone());
        self.changed(cx);
        self.scroll_to_row(target, cx);
        self.flash_row(target, cx);
    }

    /// `scrollToSidebarNode(..., { align: "smart" })`: the row lands around the upper third of
    /// the viewport (`scrollTopForSidebarNode`, sidebarActiveTabTarget.ts:351-379), to whole rows.
    pub(super) fn scroll_to_row(&mut self, id: &str, cx: &App) {
        let Some(index) = self.rows.iter().position(|row| row.id == id) else { return };
        let row_h = super::row::row_height(super::ViewSettings::read(cx).font_size).max(1.);
        let viewport = f32::from(self.scroll.0.borrow().base_handle.bounds().size.height) / rem_scale(cx);

        let offset_rows = ((viewport - row_h).max(0.) / 3. / row_h).round() as usize;
        self.scroll.scroll_to_item(index.saturating_sub(offset_rows), ScrollStrategy::Top);
    }

    /// `flashSidebarNode`: the warning tint, then the 0.28 s fade.
    pub(super) fn flash_row(&mut self, id: &str, cx: &mut Context<Self>) {
        self.search.highlight_generation += 1;
        let generation = self.search.highlight_generation;
        self.search.fade = None;
        self.highlighted = Some(id.to_string());
        let id = id.to_string();
        cx.notify();
        // The tint holds, then fades in steps; every step has its own deadline from the start.
        let hold_id = id.clone();
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(HIGHLIGHT_HOLD).await;
            let _ = this.update(cx, |this, cx| {
                if this.search.highlight_generation == generation {
                    this.highlighted = None;
                    this.search.fade = Some((hold_id, 1.));
                    cx.notify();
                }
            });
        })
        .detach();
        let step = HIGHLIGHT_FADE / FADE_STEPS;
        for index in 1..=FADE_STEPS {
            let id = id.clone();
            cx.spawn(async move |this, cx| {
                cx.background_executor().timer(HIGHLIGHT_HOLD + step * index).await;
                let _ = this.update(cx, |this, cx| {
                    if this.search.highlight_generation == generation {
                        let alpha = 1. - index as f32 / FADE_STEPS as f32;
                        this.search.fade = (alpha > 0.).then(|| (id, alpha));
                        cx.notify();
                    }
                });
            })
            .detach();
        }
    }

    /// The opacity of a row's locate tint while it fades out (`None` when it is not fading).
    pub(super) fn highlight_fade(&self, id: &str) -> Option<f32> {
        self.search.fade.as_ref().filter(|(fading, _)| fading == id).map(|(_, alpha)| *alpha)
    }

    /// Whether the locate flash is on, fading, or over (test accessor).
    pub fn highlight_phase(&self, id: &str) -> HighlightPhase {
        if self.highlighted.as_deref() == Some(id) {
            HighlightPhase::Holding
        } else if self.highlight_fade(id).is_some() {
            HighlightPhase::Fading
        } else {
            HighlightPhase::Off
        }
    }

    /// Whether the search box has the keyboard (the tree's type-to-search must not see its keys).
    pub(super) fn search_input_focused(&self, window: &Window, cx: &App) -> bool {
        self.search.input.read(cx).focus_handle(cx).is_focused(window)
    }

    /// `focusSearch`: focus the box and select its text.
    pub fn focus_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let input = self.search.input.clone();
        input.update(cx, |input, cx| input.focus(window, cx));
    }

    /// The hook of every finished load.
    pub(super) fn after_load(&mut self, cx: &mut Context<Self>) {
        self.search_advance(cx);
        self.locate_advance(cx);
    }
}

/// Where the locate flash is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HighlightPhase {
    Holding,
    Fading,
    Off,
}

// =============================================================================================
// Drawing
// =============================================================================================

/// `cubic-bezier(x1, y1, x2, y2)` at progress `t`.
fn cubic_bezier(x1: f32, y1: f32, x2: f32, y2: f32, t: f32) -> f32 {
    let sample = |a: f32, b: f32, s: f32| 3. * a * (1. - s) * (1. - s) * s + 3. * b * (1. - s) * s * s + s * s * s;
    let (mut low, mut high) = (0f32, 1f32);
    for _ in 0..24 {
        let mid = (low + high) / 2.;
        if sample(x1, x2, mid) < t {
            low = mid;
        } else {
            high = mid;
        }
    }
    sample(y1, y2, (low + high) / 2.)
}

fn lerp(a: f32, b: f32, t: f32) -> f32 {
    a + (b - a) * t
}

/// `sidebar-locate-settle` (SidebarLocateButton.vue): rotation in degrees, scale, and how far the
/// colour has moved to primary, at `delta` of the 420 ms run.
fn locate_settle(delta: f32) -> (f32, f32, f32) {
    let ease = |p: f32| cubic_bezier(0.2, 0.85, 0.25, 1., p);
    if delta < 0.58 {
        let p = ease(delta / 0.58);
        (lerp(-18., 5., p), lerp(0.78, 1.12, p), p)
    } else {
        let p = ease((delta - 0.58) / 0.42);
        (lerp(5., 0., p), lerp(1.12, 1., p), 1. - p)
    }
}

/// `Switch size="sm"`: 24 x 14 px, a 12 px thumb moved 10 px when on.
fn switch_sm(checked: bool, disabled: bool, theme: &DbxTheme) -> Div {
    let (border, track) = match (checked, theme.dark) {
        (true, _) => (theme.primary, theme.primary),
        (false, false) => (with_opacity(theme.border, 0.8), theme.input),
        (false, true) => (with_opacity(theme.border, 0.9), with_opacity(theme.input, 0.8)),
    };
    div()
        .flex()
        .items_center()
        .flex_shrink_0()
        .w(ds(24.))
        .h(ds(14.))
        .rounded_full()
        .border_1()
        .border_color(border)
        .bg(track)
        .when(disabled, |switch| switch.opacity(0.5))
        .child(div().size(ds(12.)).ml(ds(if checked { 10. } else { 0. })).rounded_full().bg(if checked {
            theme.primary_foreground
        } else if theme.dark {
            theme.foreground
        } else {
            theme.background
        }))
}

fn icon(name: IconName, size_px: f32, color: Rgba) -> impl IntoElement {
    svg().path(name.path()).size(ds(size_px)).flex_shrink_0().text_color(color)
}

/// `[data-slot="select-content"]`: surface, border, shadow.
fn menu_chrome(theme: &DbxTheme) -> (Rgba, Rgba, Rgba) {
    if theme.dark {
        (gpui_kit::rgb(0x171717), gpui_kit::rgba(0xffffff1f), gpui_kit::rgba(0x00000073))
    } else {
        (gpui_kit::rgb(0xffffff), gpui_kit::rgba(0x0000001a), gpui_kit::rgba(0x0000001f))
    }
}

/// One entry of the list options menu.
struct MenuItem {
    value: String,
    label: SharedString,
    icon: IconName,
    selected: bool,
    group: Option<SharedString>,
    separator_before: bool,
}

impl SidebarTree {
    /// `sidebarListOptionItems` (CT:509-533).
    fn list_option_items(&self, cx: &App) -> Vec<MenuItem> {
        let mode = connection_sort_mode(cx);
        let mut items = Vec::new();
        for (index, (value, key, icon, selected)) in [
            ("manual", "sidebar.sortConnectionsManual", IconName::ListOrdered, mode == ConnectionSortMode::Manual),
            ("asc", "sidebar.sortConnectionsAscending", IconName::ArrowDownAZ, mode == ConnectionSortMode::NameAsc),
            ("desc", "sidebar.sortConnectionsDescending", IconName::ArrowUpZA, mode == ConnectionSortMode::NameDesc),
        ]
        .into_iter()
        .enumerate()
        {
            items.push(MenuItem {
                value: format!("sort:{value}"),
                label: t(cx, key),
                icon,
                selected,
                group: (index == 0).then(|| t(cx, "sidebar.sortConnections")),
                separator_before: false,
            });
        }
        for (index, (scope, key, icon)) in [
            (SearchScope::Connection, "sidebar.searchScopeConnection", IconName::Server),
            (SearchScope::Database, "sidebar.searchScopeDatabase", IconName::Database),
            (SearchScope::Schema, "sidebar.searchScopeSchema", IconName::FolderTree),
            (SearchScope::Table, "sidebar.searchScopeTable", IconName::Table2),
            (SearchScope::View, "sidebar.searchScopeView", IconName::Eye),
        ]
        .into_iter()
        .enumerate()
        {
            items.push(MenuItem {
                value: format!("scope:{}", scope.as_str()),
                label: t(cx, key),
                icon,
                selected: self.search.scopes.contains(&scope),
                group: (index == 0).then(|| t(cx, "sidebar.filterByType")),
                separator_before: index == 0,
            });
        }
        if !self.search.scopes.is_empty() {
            items.push(MenuItem {
                value: "clear-scopes".into(),
                label: t(cx, "sidebar.clearFilter"),
                icon: IconName::RotateCcw,
                selected: false,
                group: None,
                separator_before: true,
            });
        }
        items
    }

    /// `selectSidebarListOption` (CT:563-573). The menu stays open (`close-on-select` is off).
    pub fn list_option_selected(&mut self, value: &str, cx: &mut Context<Self>) {
        if let Some(mode) = value.strip_prefix("sort:") {
            self.set_sort_mode(mode, cx);
        } else if let Some(scope) = value.strip_prefix("scope:") {
            if let Some(scope) = SearchScope::ALL.into_iter().find(|candidate| candidate.as_str() == scope) {
                self.toggle_scope(scope, cx);
            }
        } else if value == "clear-scopes" {
            self.clear_scopes(cx);
        }
        cx.notify();
    }

    pub fn toggle_list_options(&mut self, cx: &mut Context<Self>) {
        self.search.options_open = !self.search.options_open;
        cx.notify();
    }

    pub fn close_list_options(&mut self, cx: &mut Context<Self>) {
        if self.search.options_open {
            self.search.options_open = false;
            cx.notify();
        }
    }

    /// `hasCustomSidebarListOptions`.
    pub fn has_custom_list_options(&self, cx: &App) -> bool {
        connection_sort_mode(cx) != ConnectionSortMode::Manual || !self.search.scopes.is_empty()
    }

    /// The row above the list: `connection-tree-search sticky top-0 z-10 bg-background px-2 py-1`.
    pub(super) fn render_search_row(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = DbxTheme::get(cx);
        // Text typed onto the tree (type-to-search) shows in the box.
        let input = self.search.input.clone();
        if input.read(cx).value().as_ref() != self.type_search {
            let text = self.type_search.clone();
            input.update(cx, |input, cx| input.set_value(text, window, cx));
            self.query_edited(cx);
        }
        let invalid = self.regex_invalid();
        let focused = self.search_input_focused(window, cx);
        let has_text = !self.type_search.is_empty();
        let regex_on = self.search.regex_mode;
        let local_on = self.local_search(cx);
        let loading = self.search.tracker.is_loading();
        let muted = theme.muted_foreground;
        let ring = if invalid { theme.destructive } else { theme.ring };
        let border = if invalid { theme.destructive } else { theme.border };
        let hover_bg = theme.accent;
        let hover_fg = theme.foreground;
        let custom_options = self.has_custom_list_options(cx);
        let connected_count = self.state.connected.len();
        let pressed_only = self.search.show_connected_only;
        let options_bounds = self.search.options_bounds.clone();

        // The leading icon: the spinner during a remote search.
        let leading = if loading {
            div().debug_selector(|| "sidebar-search-icon".into()).absolute().left(ds(8.)).top(ds(6.)).child(
                svg().path(IconName::LoaderCircle.path()).size(ds(12.)).text_color(muted).with_animation(
                    "sidebar-search-spinner",
                    Animation::new(Duration::from_secs(1)).repeat(),
                    |svg, delta| svg.with_transformation(Transformation::rotate(gpui_kit::percentage(delta))),
                ),
            )
        } else {
            div().debug_selector(|| "sidebar-search-icon".into()).absolute().left(ds(8.)).top(ds(6.)).child(icon(
                IconName::Search,
                12.,
                muted,
            ))
        };

        let text_field = div()
            .id("sidebar-search-field")
            .debug_selector(|| "sidebar-search-input".into())
            .w_full()
            .h(ds(SEARCH_INPUT_HEIGHT))
            .rounded(theme.radius_sm.max(ds_px(4., window)))
            .border_1()
            .border_color(border)
            .bg(theme.background)
            .overflow_hidden()
            .when(focused, |field| field.shadow(ring_shadow(ring, cx)))
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                // `isCancelSearchShortcut`: Escape clears the box.
                if event.keystroke.key == "escape" {
                    this.clear_query(window, cx);
                    cx.stop_propagation();
                }
            }))
            .child(
                Input::new(&input)
                    .appearance(false)
                    .bordered(false)
                    .focus_bordered(false)
                    .h(ds(SEARCH_INPUT_HEIGHT - 2.))
                    .pl(ds(SEARCH_PAD_LEFT))
                    .pr(ds(SEARCH_PAD_RIGHT))
                    .text_size(ds(SEARCH_TEXT_SIZE)),
            );

        let clear = has_text.then(|| {
            with_tooltip(
                h_flex()
                    .id("sidebar-search-clear")
                    .debug_selector(|| "sidebar-search-clear".into())
                    .size(ds(20.))
                    .flex_shrink_0()
                    .items_center()
                    .justify_center()
                    .rounded(theme.radius_sm)
                    .text_color(muted)
                    .hover(move |style| style.bg(hover_bg).text_color(hover_fg))
                    .on_click(cx.listener(|this, _, window, cx| this.clear_query(window, cx)))
                    .child(icon(IconName::X, 12., muted)),
                true,
                t(cx, "common.clear"),
            )
        });

        // `SidebarRegexToggleButton`: `h-5 min-w-5 rounded-sm px-0.5 font-mono text-[10px]`.
        let regex_color = if invalid {
            theme.destructive
        } else if regex_on {
            theme.primary
        } else {
            muted
        };
        let regex_toggle = with_tooltip(
            h_flex()
                .id("sidebar-search-regex")
                .debug_selector(|| "sidebar-search-regex".into())
                .h(ds(20.))
                .min_w(ds(20.))
                .flex_shrink_0()
                .px(ds(2.))
                .items_center()
                .justify_center()
                .rounded(theme.radius_sm)
                .font_family("Menlo")
                .text_size(ds(10.))
                .text_color(regex_color)
                .when(regex_on, |button| button.bg(with_opacity(theme.primary, 0.1)).font_weight(FontWeight::BOLD))
                .hover(move |style| style.bg(hover_bg).text_color(hover_fg))
                .on_click(cx.listener(|this, _, _, cx| this.toggle_regex(cx)))
                .child(div().w(ds(16.)).h(ds(14.)).flex().items_center().justify_center().child(".*")),
            true,
            t(cx, "sidebar.regexSearchTooltip"),
        );

        let local_switch = with_tooltip(
            div()
                .id("sidebar-search-local")
                .debug_selector(|| "sidebar-search-local".into())
                .flex_shrink_0()
                .child(switch_sm(local_on, regex_on, &theme))
                .when(!regex_on, |switch| {
                    switch.on_click(cx.listener(move |this, _, _, cx| this.set_local_search(!local_on, cx)))
                }),
            true,
            t(cx, "sidebar.globalLocalSearchTooltip"),
        );

        let controls = h_flex()
            .absolute()
            .top_0()
            .bottom_0()
            .right(ds(2.))
            .items_center()
            .children(clear)
            .child(regex_toggle)
            .child(local_switch);

        let search_box = div().relative().min_w_0().flex_1().child(text_field).child(leading).child(controls);

        // `SidebarLocateButton`.
        let animation = self.search.locate_animation;
        let locate_icon = {
            let base = svg().path(IconName::LocateFixed.path()).size(ds(14.)).text_color(muted);
            if animation > 0 {
                let primary = theme.primary;
                base.with_animation(
                    ElementId::from(("sidebar-locate-icon", animation as usize)),
                    Animation::new(Duration::from_millis(420)),
                    move |svg, delta| {
                        let (degrees, scale, tint) = locate_settle(delta);
                        svg.text_color(mix(primary, muted, tint)).with_transformation(
                            Transformation::rotate(gpui_kit::radians(degrees.to_radians()))
                                .with_scaling(size(scale, scale)),
                        )
                    },
                )
                .into_any_element()
            } else {
                base.into_any_element()
            }
        };
        let locate_pulse = (animation > 0).then(|| {
            let primary = theme.primary;
            div()
                .absolute()
                .left(ds(11. - 3.))
                .top(ds(11. - 3.))
                .size(ds(6.))
                .rounded_full()
                .border_1()
                .border_color(primary)
                .opacity(0.)
                .with_animation(
                    ElementId::from(("sidebar-locate-pulse", animation as usize)),
                    Animation::new(Duration::from_millis(440)),
                    move |pulse, delta| {
                        let scale = lerp(0.4, 3.2, delta);
                        let extent = 6. * scale;
                        pulse
                            .left(ds(11. - extent / 2.))
                            .top(ds(11. - extent / 2.))
                            .size(ds(extent))
                            .opacity(lerp(0.75, 0., delta))
                    },
                )
        });
        let locate = with_tooltip(
            div()
                .id("sidebar-locate")
                .debug_selector(|| "sidebar-locate".into())
                .relative()
                .flex()
                .flex_shrink_0()
                .items_center()
                .justify_center()
                .overflow_hidden()
                .size(ds(ROW_BUTTON_SIZE))
                .rounded(theme.radius_sm.max(ds_px(4., window)))
                .border_1()
                .border_color(theme.border)
                .hover(move |style| style.bg(hover_bg))
                .on_click(cx.listener(|this, _, _, cx| this.locate_active_tab(cx)))
                .child(locate_icon)
                .children(locate_pulse),
            true,
            t(cx, "sidebar.locateActiveTab"),
        );

        // `LightDropdown` trigger with `SidebarListOptionsIcon`.
        let options_label = format!("{} / {}", t(cx, "sidebar.sortConnections"), t(cx, "sidebar.filterByType"));
        let filtered = !self.search.scopes.is_empty();
        let options_color = if custom_options { theme.primary } else { muted };
        let options_icon = div()
            .relative()
            .size(ds(14.))
            .child(icon(
                if filtered { IconName::ListFilter } else { IconName::SlidersHorizontal },
                14.,
                if filtered { theme.primary } else { options_color },
            ))
            .when(filtered, |holder| {
                holder.child(
                    div()
                        .absolute()
                        .right(ds(-2.))
                        .top(ds(-2.))
                        .size(ds(4.))
                        .rounded_full()
                        .bg(theme.primary)
                        .border_1()
                        .border_color(theme.background),
                )
            });
        let options = with_tooltip(
            div()
                .id("sidebar-list-options")
                .debug_selector(|| "sidebar-list-options".into())
                .relative()
                .flex()
                .flex_shrink_0()
                .items_center()
                .justify_center()
                .size(ds(ROW_BUTTON_SIZE))
                .rounded(theme.radius_sm.max(ds_px(4., window)))
                .border_1()
                .border_color(if custom_options { with_opacity(theme.primary, 0.3) } else { theme.border })
                .when(custom_options, |button| button.bg(with_opacity(theme.primary, 0.1)))
                .when(!custom_options, |button| button.hover(move |style| style.bg(hover_bg)))
                .on_click(cx.listener(|this, _, _, cx| this.toggle_list_options(cx)))
                .child(options_icon)
                .child(
                    canvas(move |bounds, _, _| options_bounds.set(bounds), |_, _, _, _| {})
                        .absolute()
                        .top_0()
                        .left_0()
                        .size_full(),
                ),
            true,
            options_label.into(),
        );

        // `ActiveConnectionFilterButton`.
        let (dot_size, dot_color, dot_fill) = if connected_count > 0 {
            let green = gpui_kit::rgb(GREEN_500);
            (6., green, Some(green))
        } else {
            (12., if pressed_only { theme.primary } else { muted }, None)
        };
        let active_filter = with_tooltip(
            div()
                .id("sidebar-active-filter")
                .debug_selector(|| "sidebar-active-filter".into())
                .relative()
                .flex()
                .flex_shrink_0()
                .items_center()
                .justify_center()
                .size(ds(ROW_BUTTON_SIZE))
                .rounded(theme.radius_sm.max(ds_px(4., window)))
                .border_1()
                .border_color(if pressed_only { with_opacity(theme.primary, 0.3) } else { theme.border })
                .text_color(if pressed_only { theme.primary } else { muted })
                .when(pressed_only, |button| button.bg(with_opacity(theme.primary, 0.1)))
                .hover(move |style| style.bg(hover_bg))
                .on_click(cx.listener(|this, _, _, cx| this.toggle_connected_only(cx)))
                .child(
                    div()
                        .debug_selector(|| "sidebar-active-filter-dot".into())
                        .size(ds(dot_size))
                        .rounded_full()
                        .border_color(dot_color)
                        .border(ds(1.5))
                        .when_some(dot_fill, |dot, fill| dot.bg(fill)),
                ),
            true,
            t(cx, "sidebar.showActiveConnectionsOnly"),
        );

        div()
            .id("sidebar-search-row")
            .debug_selector(|| "sidebar-search-row".into())
            .flex_shrink_0()
            .px_2()
            .py_1()
            .bg(theme.background)
            .child(h_flex().items_center().gap_1().child(search_box).child(locate).child(options).child(active_filter))
    }

    /// The list options menu (`LightDropdown`, `align="end"`, 4 px below the trigger).
    pub(super) fn render_list_options_menu(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<impl IntoElement> {
        if !self.search.options_open {
            return None;
        }
        let theme = DbxTheme::get(cx);
        let anchor = self.search.options_bounds.get();
        let viewport = window.viewport_size();
        let (surface, border, shadow) = menu_chrome(&theme);
        let items = self.list_option_items(cx);
        let rows = items.into_iter().enumerate().map(|(index, item)| {
            let value = item.value.clone();
            let selected = item.selected;
            let accent = theme.accent;
            let accent_fg = theme.accent_foreground;
            let color = if selected { theme.primary } else { theme.popover_foreground };
            let mut block = v_flex();
            if item.separator_before {
                block = block.child(div().h(ds(1.)).mx(ds(-4.)).my_1().bg(theme.border));
            }
            if let Some(group) = item.group.clone() {
                block = block.child(
                    div()
                        .px(ds(6.))
                        .py_1()
                        .text_size(ds(11.))
                        .line_height(ds(16.))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(theme.muted_foreground)
                        .child(group),
                );
            }
            block.child(
                h_flex()
                    .id(("sidebar-list-option", index))
                    .debug_selector(move || format!("sidebar-option-{value}"))
                    .w_full()
                    .items_center()
                    .gap(ds(6.))
                    .px(ds(6.))
                    .py_1()
                    .rounded(theme.radius_md)
                    .text_size(ds(14.))
                    .line_height(ds(20.))
                    .text_color(color)
                    .when(selected, |row| row.bg(with_opacity(theme.primary, 0.1)))
                    .when(!selected, |row| row.hover(move |style| style.bg(accent).text_color(accent_fg)))
                    .on_click({
                        let value = item.value.clone();
                        cx.listener(move |this, _, _, cx| this.list_option_selected(&value, cx))
                    })
                    // `Check` h-3 w-3, invisible unless selected.
                    .child(
                        div()
                            .size(ds(12.))
                            .flex_shrink_0()
                            .when(selected, |slot| slot.child(icon(IconName::Check, 12., theme.primary))),
                    )
                    .child(icon(item.icon, 14., theme.muted_foreground))
                    .child(div().truncate().child(item.label.clone())),
            )
        });
        Some(
            deferred(
                anchored().position(point(px(0.), px(0.))).child(
                    div()
                        .id("sidebar-list-options-backdrop")
                        .w(viewport.width)
                        .h(viewport.height)
                        .occlude()
                        .on_mouse_down(MouseButton::Left, cx.listener(|this, _, _, cx| this.close_list_options(cx)))
                        .child(
                            v_flex()
                                .id("sidebar-list-options-menu")
                                .debug_selector(|| "sidebar-list-options-menu".into())
                                .absolute()
                                .right(viewport.width - anchor.right())
                                .top(anchor.bottom() + ds_px(4., window))
                                .min_w(ds(128.))
                                .p_1()
                                .rounded(theme.radius_md)
                                .border_1()
                                .border_color(border)
                                .bg(surface)
                                .shadow(vec![gpui_kit::BoxShadow {
                                    color: shadow.into(),
                                    offset: point(px(0.), ds_px(12., window)),
                                    blur_radius: ds_px(32., window),
                                    spread_radius: px(0.),
                                    inset: false,
                                }])
                                .occlude()
                                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                                .on_key_down(cx.listener(|this, event: &KeyDownEvent, _, cx| {
                                    if event.keystroke.key == "escape" {
                                        this.close_list_options(cx);
                                    }
                                }))
                                .children(rows),
                        ),
                ),
            )
            .with_priority(1),
        )
    }

    /// The footer button while the connected-only filter is on (CT:2690-2696):
    /// `shrink-0 border-t border-border bg-background px-2 py-2`.
    pub(super) fn render_disconnect_all(&mut self, cx: &mut Context<Self>) -> Option<Div> {
        if !self.search.show_connected_only || self.state.connected.is_empty() {
            return None;
        }
        let theme = DbxTheme::get(cx);
        let busy = self.search.disconnecting_all;
        let glyph = if busy {
            div().flex_shrink_0().child(
                svg().path(IconName::LoaderCircle.path()).size(ds(14.)).text_color(theme.foreground).with_animation(
                    "sidebar-disconnect-all-spinner",
                    Animation::new(Duration::from_secs(1)).repeat(),
                    |svg, delta| svg.with_transformation(Transformation::rotate(gpui_kit::percentage(delta))),
                ),
            )
        } else {
            div().flex_shrink_0().child(icon(IconName::Unplug, 14., theme.foreground))
        };
        let button = button_frame("sidebar-disconnect-all", ButtonVariant::Outline, busy, &theme)
            .h(ds(28.))
            .w_full()
            .gap(ds(6.))
            .text_size(ds(12.))
            .line_height(ds(16.))
            .child(glyph)
            .child(t(cx, "sidebar.disconnectAllActiveConnections"))
            .when(!busy, |button| button.on_click(cx.listener(|this, _, _, cx| this.disconnect_all_active(cx))));
        Some(
            div()
                .flex_shrink_0()
                .border_t_1()
                .border_color(theme.border)
                .bg(theme.background)
                .px_2()
                .py_2()
                .child(button),
        )
    }
}
