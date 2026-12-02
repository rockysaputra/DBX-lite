//! The left pane of the Redis browser (`RedisKeyBrowser.vue:3141-3447`): toolbar, search row, the (disabled)
//! custom-grouping strip, the key tree or flat list on `VirtualList`, the empty states and the Load more /
//! Fetch all footer. One entity over a [`KeyList`] (the model) and the [`KeyTree`] (the namespace view).
//!
//! Rows are rebuilt on every list event (`Replaced`, `Appended`, `Removed`, ...). A rebuild of up to 10,000 keys
//! runs inline; a larger one, the no-expiry projection and the rebuild after a Fetch All publication run on a
//! background task and apply only if the pane's build generation is still current (review focus 3). After any rows
//! change the pane reports the scroll geometry to the model again, or the automatic fill chain stops after one
//! page.
//!
//! Later tasks fill `key_pane/{search_row,actions,create}.rs` (R10) and host the pane through `KeyPane::new`.

mod actions;
mod create;
mod rows;
mod search_row;

use std::cell::{Cell, RefCell};
use std::collections::HashSet;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use gpui_kit::component::{h_flex, tooltip::Tooltip, v_flex};
use gpui_kit::{
    canvas, div, prelude::*, AnyElement, App, ClipboardItem, Context, Entity, EventEmitter, FocusHandle, Focusable,
    KeyDownEvent, Modifiers, Pixels, Point, Render, SharedString, Subscription, WeakEntity, Window,
};

pub use self::actions::ActionsState;
pub use self::create::CreateState;
pub use self::search_row::SearchRowState;
use crate::connection_dialog::widgets::{button_frame, icon, ButtonVariant};
use crate::i18n::{t, t_args, tn};
use crate::icons::IconName;
use crate::redis::backend::RedisKeyBackend;
use crate::redis::bus::{redis_bus, RedisBusEvent};
use crate::redis::keylist::{
    ttl_badge_text, ttl_badge_tone, KeyList, KeyListEvent, KeyListSettings, KeyRecord, KeyStore, ListStatus, RawKey,
    SearchMode, TtlTone,
};
use crate::redis::tree::{
    build_snapshot, flat_rows, leaf_id, leaf_raw, row_mode, KeyTree, NodeRef, NodeView, RowMode, Selection, Snapshot,
    SnapshotConfig, TreeItem,
};
use crate::theme::{tailwind, with_opacity, DbxTheme};
use crate::widgets::context_menu::{ContextMenu, ContextMenuEvent, MenuItem};
use crate::widgets::virtual_list::{
    content_height, CheckResolver, CheckState, RowBuilder, RowContent, RowCtx, RowId, RowKind, RowMeta, RowSource,
    ScrollInfo, VirtualList, VirtualListEvent,
};
use crate::workspace::metrics::{ds, rem_scale};
use crate::workspace::title_bar::Toast;
use rows::Rows;

/// A rebuild or an append up to this many keys runs inline (`RKB` builds synchronously; GPUI keeps a frame
/// budget): anything larger runs on a background task.
pub const INLINE_BUILD_MAX_KEYS: usize = 10_000;

/// What the host (Task 9) and the actions (Tasks 7, 8) hear from the pane.
#[derive(Clone, PartialEq)]
pub enum KeyPaneEvent {
    /// The selected (detail) key changed; `None` when it was cleared or left the list.
    KeySelected(Option<RawKey>),
    /// A row click on a key (`onRowClick`): the host brings the Key detail panel to the front. A selection made
    /// by code (create key, rename) emits only `KeySelected`.
    KeyActivated(RawKey),
    /// Keys were deleted (Task 7): the host drops a detail pane showing one of them.
    KeysDeleted(Vec<RawKey>),
    /// A toast, with its duration in ms. The pane also shows it itself (`Toast::show`), so the host must not
    /// show it a second time; the event is for observers.
    Toast(SharedString, u64),
}

impl EventEmitter<KeyPaneEvent> for KeyPane {}

impl std::fmt::Debug for KeyPaneEvent {
    /// Variant names, counts and lengths only: never a key name, raw or toast text.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            KeyPaneEvent::KeySelected(raw) => match raw {
                Some(raw) => write!(f, "KeySelected(Some(<raw, {} bytes>))", raw.len()),
                None => write!(f, "KeySelected(None)"),
            },
            KeyPaneEvent::KeyActivated(raw) => write!(f, "KeyActivated(<raw, {} bytes>)", raw.len()),
            KeyPaneEvent::KeysDeleted(raws) => write!(f, "KeysDeleted({})", raws.len()),
            KeyPaneEvent::Toast(text, ms) => write!(f, "Toast(<{} bytes>, {ms})", text.len()),
        }
    }
}

/// `@container` breakpoints of `RKB:3770-3830` (320 and 240 design px).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WidthClass {
    Wide,
    /// `max-width: 320px`: the count wraps to its own row.
    Medium,
    /// `max-width: 240px`: the mode group takes a row, the fuzzy label hides.
    Narrow,
}

pub fn width_class(design_px: f32) -> WidthClass {
    if design_px <= 0.0 || design_px > 320.0 {
        WidthClass::Wide
    } else if design_px > 240.0 {
        WidthClass::Medium
    } else {
        WidthClass::Narrow
    }
}

/// A context menu row's action (`RKB:1689-1727`).
#[derive(Clone, PartialEq)]
pub enum PaneAction {
    /// `redis.createKey` on a group: `path + separator` is the prefilled name.
    CreateKey(String),
    /// `redis.copyKeyPath` / `redis.copyKeyName`: the text to copy (the display text, never the raw).
    Copy(String),
    /// `redis.deleteGroupKeys`.
    DeleteGroup(RowId),
}

impl std::fmt::Debug for PaneAction {
    /// Variant names and lengths only: the texts are key paths and names.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            PaneAction::CreateKey(text) => write!(f, "CreateKey(<{} bytes>)", text.len()),
            PaneAction::Copy(text) => write!(f, "Copy(<{} bytes>)", text.len()),
            PaneAction::DeleteGroup(_) => write!(f, "DeleteGroup(..)"),
        }
    }
}

/// What the list's row builder and check resolver read (they have no `Context`).
#[derive(Default)]
struct Shared {
    selection: Selection,
    /// The base tree every append merges into; `None` for flat rows.
    tree: Option<KeyTree>,
    /// The no-expiry projection tree, separate so `tree` stays the append base (`RKB:377-380`).
    filtered: Option<KeyTree>,
}

impl Shared {
    /// The tree the rows come from.
    fn display_tree(&self) -> Option<&KeyTree> {
        self.filtered.as_ref().or(self.tree.as_ref())
    }
}

pub struct KeyPane {
    connection_id: String,
    db: u32,
    backend: Rc<dyn RedisKeyBackend>,
    list: Entity<KeyList>,
    virtual_list: Entity<VirtualList>,
    menu: Entity<ContextMenu<PaneAction>>,
    focus: FocusHandle,
    shared: Rc<RefCell<Shared>>,
    rows: Rc<Rows>,
    /// The flat rows cover the first `n` store records (a flat list appends a page without a rebuild).
    flat_upto: Option<usize>,
    selected: Option<RawKey>,
    expanded: HashSet<RowId>,
    /// `refreshExpandedGroupIds` (#7173): the groups open before a reload, restored when a later page makes them
    /// appear again.
    refresh_expanded: HashSet<RowId>,
    no_expiry_only: bool,
    /// `filteredKeyCount`: the keys the list shows under the no-expiry filter.
    filtered_count: usize,
    mutating: bool,
    active: bool,
    /// Bumped on every rebuild: a background build applies only if it is still the newest.
    build_gen: u64,
    building: bool,
    /// The Fetch All generation whose rows are being built (`PublicationReady`).
    pending_publication: Option<u64>,
    /// Select all, waiting for a Fetch All: the list generation it started under (`RKB:772-792`).
    pending_select_all: Option<u64>,
    stop_requested: bool,
    /// A rename moved the store slot: the selected raw is the old one until the host selects the new one.
    keep_selected_once: bool,
    clock: Rc<dyn Fn() -> i64>,
    width: Rc<Cell<f32>>,
    drawn_class: Cell<WidthClass>,
    search_row: SearchRowState,
    actions: ActionsState,
    create: CreateState,
    _subscriptions: Vec<Subscription>,
}

fn system_now_ms() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as i64).unwrap_or(0)
}

impl Focusable for KeyPane {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl KeyPane {
    pub fn new(
        connection_id: String,
        db: u32,
        backend: Rc<dyn RedisKeyBackend>,
        settings: KeyListSettings,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let list = cx.new(|cx| KeyList::new(connection_id.clone(), db, backend.clone(), settings, cx));
        let shared = Rc::new(RefCell::new(Shared::default()));
        let rows = Rc::new(Rows::empty());
        let weak = cx.weak_entity();

        let builder: RowBuilder = {
            let weak = weak.clone();
            Rc::new(move |ctx: &RowCtx, window: &mut Window, cx: &mut App| match weak.upgrade() {
                Some(pane) => pane.read(cx).row_content(ctx, &weak, window, cx),
                None => RowContent { body: div().into_any_element(), trailing: None },
            })
        };
        let resolver: CheckResolver = {
            let shared = shared.clone();
            Rc::new(move |meta: &RowMeta| {
                let shared = shared.borrow();
                match meta.kind {
                    RowKind::Leaf => match leaf_raw(&meta.id) {
                        Some(raw) if shared.selection.is_checked(&RawKey::from(raw)) => CheckState::All,
                        _ => CheckState::None,
                    },
                    RowKind::Group { .. } => {
                        let loaded = shared.display_tree().map_or(0, |tree| tree.group_leaf_count(&meta.id));
                        shared.selection.group_state(&meta.id, loaded)
                    }
                }
            })
        };
        let source: Rc<dyn RowSource> = rows.clone();
        let virtual_list = cx.new(|cx| VirtualList::new(source, builder, resolver, cx));
        let menu = cx.new(|_| ContextMenu::<PaneAction>::new());

        let subscriptions = vec![
            cx.subscribe_in(&list, window, |this, _, event: &KeyListEvent, window, cx| {
                this.on_list_event(event.clone(), window, cx)
            }),
            cx.subscribe_in(&virtual_list, window, |this, _, event: &VirtualListEvent, window, cx| {
                this.on_list_view_event(event.clone(), window, cx)
            }),
            cx.subscribe_in(&menu, window, |this, _, event: &ContextMenuEvent<PaneAction>, window, cx| {
                if let ContextMenuEvent::Activated(action) = event {
                    this.apply_menu_action(action.clone(), window, cx);
                }
            }),
        ];
        let search_row = SearchRowState::new(window, cx);
        let actions = ActionsState::new(cx);
        let create = CreateState::new(cx);

        // The 1 s repaint of the TTL badges, only while a positive TTL is loaded and the tab is active.
        cx.spawn(async move |this, cx| loop {
            cx.background_executor().timer(Duration::from_secs(1)).await;
            if this.update(cx, |pane, cx| pane.tick(cx)).is_err() {
                break;
            }
        })
        .detach();

        KeyPane {
            connection_id,
            db,
            backend,
            list,
            virtual_list,
            menu,
            focus: cx.focus_handle(),
            shared,
            rows,
            flat_upto: None,
            selected: None,
            expanded: HashSet::new(),
            refresh_expanded: HashSet::new(),
            no_expiry_only: false,
            filtered_count: 0,
            mutating: false,
            active: true,
            build_gen: 0,
            building: false,
            pending_publication: None,
            pending_select_all: None,
            stop_requested: false,
            keep_selected_once: false,
            clock: Rc::new(system_now_ms),
            width: Rc::new(Cell::new(0.0)),
            drawn_class: Cell::new(WidthClass::Wide),
            search_row,
            actions,
            create,
            _subscriptions: subscriptions,
        }
    }

    // ------------------------------------------------------------------------------------ the public API

    pub fn key_list(&self) -> &Entity<KeyList> {
        &self.list
    }

    pub fn connection_id(&self) -> &str {
        &self.connection_id
    }

    pub fn db(&self) -> u32 {
        self.db
    }

    /// The raw of the key shown in the detail pane.
    pub fn selected(&self) -> Option<RawKey> {
        self.selected.clone()
    }

    /// Selects a key (the row highlight and the detail pane) without a click: a created or renamed key.
    pub fn select_key(&mut self, raw: Option<RawKey>, cx: &mut Context<Self>) {
        if self.selected == raw {
            return;
        }
        self.selected = raw.clone();
        self.sync_selected_row(cx);
        cx.emit(KeyPaneEvent::KeySelected(raw));
        cx.notify();
    }

    pub fn pane_focus_handle(&self) -> &FocusHandle {
        &self.focus
    }

    /// The tab is hidden (`pauseRedisBrowserBackgroundWork`): the model pauses and the countdown stops.
    pub fn pause(&mut self, cx: &mut Context<Self>) {
        // `clearTimeout(searchTimer)` (`RKB:2863-2865`): a pending value debounce or blur timer must not fire.
        self.cancel_search_timers();
        self.active = false;
        self.pending_select_all = None;
        self.list.update(cx, |list, cx| list.pause(cx));
    }

    /// The tab is shown again (`onActivated`): the model reloads when its keys were discarded.
    pub fn resume(&mut self, cx: &mut Context<Self>) {
        self.active = true;
        self.list.update(cx, |list, cx| list.resume(cx));
        cx.notify();
    }

    /// `dbx-redis-db-flushed` (`resetLoadedKeys`, `RKB:2823-2827`): nothing is loaded, the tree starts collapsed.
    pub fn on_db_flushed(&mut self, cx: &mut Context<Self>) {
        self.expanded.clear();
        self.refresh_expanded.clear();
        self.pending_select_all = None;
        self.shared.borrow_mut().selection.clear();
        self.list.update(cx, |list, cx| list.reset_loaded(cx));
    }

    /// Test seam for a pane that is hosted without a `RedisBrowser`: ensure the connection, then load the first
    /// page unconditionally. A hosted pane is started by `RedisBrowser::start` / `on_activated`; calling this
    /// on a pane a browser owns would load twice, or load while the tab is hidden.
    #[doc(hidden)]
    pub fn start(&mut self, cx: &mut Context<Self>) {
        let connected = self.backend.ensure_connected(&self.connection_id);
        cx.spawn(async move |this, cx| {
            let result = connected.await;
            let _ = this.update(cx, |pane, cx| {
                if result.is_err() {
                    eprintln!("redis: ensure_connected failed for connection {} db {}", pane.connection_id, pane.db);
                }
                pane.list.update(cx, |list, cx| list.load_keys(cx));
            });
        })
        .detach();
    }

    /// A selection or delete in progress owns the list (`selectionBusy`, `RKB:310`).
    pub fn selection_busy(&self, cx: &App) -> bool {
        let status = self.list.read(cx).status();
        self.mutating || status.loading || status.loading_more || status.fetching_all || status.search_pending
    }

    /// `mutatingKeys` (Task 7: a delete or a batch expiry owns the result set).
    pub fn set_mutating(&mut self, mutating: bool, cx: &mut Context<Self>) {
        if self.mutating == mutating {
            return;
        }
        self.mutating = mutating;
        self.list.update(cx, |list, cx| list.set_mutating(mutating, cx));
        self.sync_busy(cx);
        cx.notify();
    }

    pub fn is_mutating(&self) -> bool {
        self.mutating
    }

    /// `noExpiryOnly`: show only keys with `ttl == -1` (a separate projection, `RKB:368-380`); the checks clear.
    pub fn set_no_expiry_only(&mut self, on: bool, cx: &mut Context<Self>) {
        if self.no_expiry_only == on {
            return;
        }
        self.no_expiry_only = on;
        self.clear_selection(cx);
        self.rebuild(false, false, cx);
    }

    pub fn no_expiry_only(&self) -> bool {
        self.no_expiry_only
    }

    /// `resetCheckedKeys`.
    pub fn clear_selection(&mut self, cx: &mut Context<Self>) {
        self.shared.borrow_mut().selection.clear();
        self.virtual_list.update(cx, |list, cx| list.refresh(cx));
        cx.notify();
    }

    /// The checked raws (Task 7 deletes and expires them).
    pub fn checked_keys(&self) -> Vec<RawKey> {
        self.shared.borrow().selection.raws()
    }

    pub fn checked_count(&self) -> usize {
        self.shared.borrow().selection.len()
    }

    /// Keeps only these checked keys (a partial batch expiry keeps the failed ones checked).
    pub fn retain_checked(&mut self, keep: &HashSet<RawKey>, cx: &mut Context<Self>) {
        {
            let mut shared = self.shared.borrow_mut();
            let Shared { selection, tree, .. } = &mut *shared;
            selection.retain(keep, self.list.read(cx).store(), tree.as_ref());
        }
        self.virtual_list.update(cx, |list, cx| list.refresh(cx));
        cx.notify();
    }

    /// Rows after a change the pane did not hear about as an event: the search spec changed (`set_search`), or a
    /// mutation Task 7 or 8 made through the list.
    pub fn search_changed(&mut self, cx: &mut Context<Self>) {
        self.rebuild(false, true, cx);
    }

    /// `redisKeySeparator` / page size changed: the tree is rebuilt with the new separator.
    pub fn set_settings(&mut self, settings: KeyListSettings, cx: &mut Context<Self>) {
        let separator_changed = self.list.read(cx).settings().separator != settings.separator;
        self.list.update(cx, |list, _| {
            list.set_settings(settings);
            if separator_changed {
                list.invalidate(true);
            }
        });
        if separator_changed {
            self.rebuild(false, false, cx);
        }
    }

    /// The group row ids of the visible rows, in order (tests and the host).
    pub fn visible_row_ids(&self) -> Vec<String> {
        self.rows.ids().map(|id| id.to_string()).collect()
    }

    /// Test seam: the address of each chunk of the visible rows (a flat append shares the earlier ones).
    pub fn row_chunk_ptrs(&self) -> Vec<usize> {
        self.rows.chunk_ptrs()
    }

    pub fn row_count(&self) -> usize {
        self.rows.len()
    }

    pub fn is_expanded(&self, group_id: &str) -> bool {
        self.expanded.contains(group_id)
    }

    pub fn expanded_groups(&self) -> Vec<String> {
        let mut ids: Vec<String> = self.expanded.iter().map(|id| id.to_string()).collect();
        ids.sort();
        ids
    }

    /// `isFuzzyHierarchyView` (`RKB:307`).
    pub fn is_fuzzy_hierarchy_view(&self, cx: &App) -> bool {
        self.row_mode(cx).fuzzy_hierarchy
    }

    /// Whether the rows are a plain flat list of keys.
    pub fn shows_flat_rows(&self, cx: &App) -> bool {
        self.row_mode(cx).flat
    }

    pub fn virtual_list(&self) -> &Entity<VirtualList> {
        &self.virtual_list
    }

    pub fn context_menu(&self) -> &Entity<ContextMenu<PaneAction>> {
        &self.menu
    }

    /// The pane's clock in unix ms (tests move it).
    pub fn set_clock(&mut self, clock: Rc<dyn Fn() -> i64>, cx: &mut Context<Self>) {
        self.clock = clock.clone();
        self.list.update(cx, |list, _| list.set_clock(clock));
    }

    /// The count text of the toolbar (`keyCountText`, `RKB:394-401`).
    pub fn key_count_text(&self, cx: &App) -> SharedString {
        let list = self.list.read(cx);
        let status = list.status();
        let store_len = list.store().len();
        if status.loading && store_len == 0 {
            return self.loading_text(cx);
        }
        let shown = self.displayed_count(&status, store_len);
        let search = list.search().is_search();
        if !search && status.last_total > 0 {
            return t_args(
                cx,
                "redis.loadedKeys",
                &[("loaded", &shown.to_string()), ("total", &status.last_total.to_string())],
            );
        }
        let count =
            if search && status.has_more && !status.fetching_all { format!("{shown}+") } else { shown.to_string() };
        t_args(cx, "redis.keys", &[("count", &count)])
    }

    /// `loadingEmptyText`.
    pub fn loading_text(&self, cx: &App) -> SharedString {
        let list = self.list.read(cx);
        let spec = list.search();
        if spec.is_value_mode() && !spec.value_query().is_empty() {
            return t(cx, if spec.mode == SearchMode::All { "redis.searchingAll" } else { "redis.searchingValues" });
        }
        t(cx, "redis.loadingKeys")
    }

    /// `displayedKeyCount`.
    fn displayed_count(&self, status: &ListStatus, store_len: usize) -> usize {
        if status.fetching_all {
            status.fetch_all_loaded
        } else if self.no_expiry_only {
            self.filtered_count
        } else {
            store_len
        }
    }

    /// `fetchAllProgressText`.
    fn fetch_all_progress_text(&self, cx: &App) -> SharedString {
        let list = self.list.read(cx);
        let status = list.status();
        let loaded = self.displayed_count(&status, list.store().len()).to_string();
        if status.last_total > 0 {
            t_args(cx, "redis.fetchAllProgress", &[("loaded", &loaded), ("total", &status.last_total.to_string())])
        } else {
            t_args(cx, "redis.fetchAllProgressUnknown", &[("loaded", &loaded)])
        }
    }

    fn row_mode(&self, cx: &App) -> RowMode {
        let list = self.list.read(cx);
        row_mode(list.search(), list.store().len())
    }

    fn separator(&self, cx: &App) -> String {
        self.list.read(cx).settings().separator.clone()
    }

    /// A toast, shown now and announced to observers.
    pub fn toast(&mut self, text: impl Into<SharedString>, ms: u64, cx: &mut Context<Self>) {
        let text: SharedString = text.into();
        Toast::show(text.clone(), Duration::from_millis(ms), cx);
        cx.emit(KeyPaneEvent::Toast(text, ms));
    }

    fn tick(&mut self, cx: &mut Context<Self>) {
        if self.active && self.list.read(cx).has_ttl_countdown() {
            self.virtual_list.update(cx, |list, cx| list.refresh(cx));
        }
    }

    // ----------------------------------------------------------------------------------- list events

    fn on_list_event(&mut self, event: KeyListEvent, _window: &mut Window, cx: &mut Context<Self>) {
        match event {
            KeyListEvent::Replaced => self.on_replaced(cx),
            KeyListEvent::Reset => {
                // `resetLoadedKeys` clears `expandedGroupIds` and `refreshExpandedGroupIds` (`RKB:1747-1748`).
                self.expanded.clear();
                self.refresh_expanded.clear();
                self.on_replaced(cx);
            }
            KeyListEvent::Upserted => {
                // `upsertCreatedKey` rebuilds with `rebuildTree(isSearchMode)` (`RKB:2118`).
                let expand_all = self.list.read(cx).search().is_search();
                self.rebuild(expand_all, false, cx);
            }
            KeyListEvent::KeyRenamed { old, new } => {
                // `onKeyRenamed` moves the check to the new raw (`RKB:1593-1598`).
                let mut shared = self.shared.borrow_mut();
                let Shared { selection, tree, filtered, .. } = &mut *shared;
                selection.rename(&old, &new, self.list.read(cx).store(), filtered.as_ref().or(tree.as_ref()));
            }
            KeyListEvent::Appended(range) => self.on_appended(range, cx),
            KeyListEvent::Removed => self.rebuild(false, true, cx),
            KeyListEvent::Renamed => {
                self.keep_selected_once = true;
                self.rebuild(false, true, cx);
            }
            KeyListEvent::MetadataChanged { membership_changed } => {
                if membership_changed && self.no_expiry_only {
                    self.rebuild(false, true, cx);
                } else {
                    self.virtual_list.update(cx, |list, cx| list.refresh(cx));
                    cx.notify();
                }
            }
            KeyListEvent::PublicationReady { generation, .. } => {
                self.pending_publication = Some(generation);
                let expand_all = self.list.read(cx).search().is_search();
                self.rebuild(expand_all, false, cx);
            }
            KeyListEvent::Busy => self.on_busy(cx),
            KeyListEvent::Stats(stats) => {
                let (connection_id, db) = (self.connection_id.clone(), self.db);
                redis_bus(cx).update(cx, |_, cx| cx.emit(RedisBusEvent::KeyStats { connection_id, db, stats }));
            }
            KeyListEvent::Failed(message) => self.toast(message, 5_000, cx),
        }
    }

    /// The store was cleared or rewritten. An empty store keeps the expansion for the reload that follows
    /// (`loadKeys`, `RKB:1043-1047`); a non-empty one is a rolled back Fetch All.
    fn on_replaced(&mut self, cx: &mut Context<Self>) {
        if self.list.read(cx).store().is_empty() {
            self.refresh_expanded = self.expanded.clone();
            self.build_gen += 1;
            self.building = false;
            self.filtered_count = 0;
            {
                let mut shared = self.shared.borrow_mut();
                shared.tree = None;
                shared.filtered = None;
                shared.selection.clear();
            }
            self.rows = Rc::new(Rows::empty());
            self.flat_upto = None;
            self.finish_rows(false, cx);
        } else {
            self.rebuild(false, false, cx);
        }
    }

    fn on_appended(&mut self, range: std::ops::Range<u32>, cx: &mut Context<Self>) {
        let mode = self.row_mode(cx);
        let has_tree = self.shared.borrow().tree.is_some();
        if mode.flat
            && !self.building
            && self.flat_upto == Some(range.start as usize)
            && range.len() <= INLINE_BUILD_MAX_KEYS
        {
            // A flat list only grows by a suffix: build the rows of this page, share the earlier chunks, and keep
            // the scroll position (the prefix did not move, so no id lookup is needed).
            let (suffix, kept) = {
                let list = self.list.read(cx);
                let store = list.store();
                let only_no_expiry = self.no_expiry_only;
                let indices = range.clone().filter(|&ix| !only_no_expiry || store.record(ix).ttl == -1);
                let suffix = flat_rows(store, indices, self.db);
                let kept = suffix.len();
                (suffix, kept)
            };
            self.rows = Rc::new(self.rows.appended(suffix));
            self.flat_upto = Some(range.end as usize);
            self.filtered_count += if self.no_expiry_only { kept } else { range.len() };
            if !self.list.read(cx).status().has_more {
                self.refresh_expanded.clear();
            }
            self.finish_rows(false, cx);
            return;
        }
        if mode.flat || !has_tree || range.len() > INLINE_BUILD_MAX_KEYS {
            // `treeKeys.length === 0 -> rebuildTree(isSearchMode)`; a flat list is its rows.
            self.rebuild(mode.expand_all, true, cx);
            return;
        }
        if self.building {
            // The background build snapshotted fewer keys: it catches up with these when it applies.
            return;
        }
        let separator = self.separator(cx);
        let mut return_rebuild = false;
        let merged = {
            let list = self.list.read(cx);
            let store = list.store();
            let mut shared = self.shared.borrow_mut();
            let tree = shared.tree.as_mut().expect("checked above");
            let added = tree.append(store, range.clone(), self.db, &separator);
            let mut no_expiry_new = 0;
            if self.no_expiry_only {
                no_expiry_new = range.clone().filter(|&ix| store.record(ix).ttl == -1).count();
                let items: Vec<TreeItem> = range
                    .clone()
                    .map(|ix| store.record(ix))
                    .filter(|rec| rec.ttl == -1)
                    .map(|rec| TreeItem { raw: rec.key_raw.clone(), display: rec.display.clone(), ttl: rec.ttl })
                    .collect();
                match shared.filtered.as_mut() {
                    Some(filtered) => {
                        filtered.append_items(
                            items.into_iter(),
                            self.db,
                            &separator,
                            &mut crate::diagram::model::locale_compare,
                        );
                    }
                    None => return_rebuild = true,
                }
            }
            (added, no_expiry_new)
        };
        if return_rebuild {
            return self.rebuild(mode.expand_all, true, cx);
        }
        let (added, no_expiry_new) = merged;
        self.filtered_count += no_expiry_new;
        // `mergeTree`: keep the groups that still exist, restore the reload snapshot (#7173), and a fuzzy search
        // opens the groups it just added.
        {
            let shared = self.shared.borrow();
            let tree = shared.tree.as_ref().expect("checked above");
            self.expanded.retain(|id| tree.contains_group(id));
            for id in &self.refresh_expanded {
                if tree.contains_group(id) {
                    self.expanded.insert(id.clone());
                }
            }
            if mode.fuzzy_hierarchy {
                self.expanded.extend(added);
            }
        }
        if !self.list.read(cx).status().has_more {
            self.refresh_expanded.clear();
        }
        self.reflatten();
        self.finish_rows(true, cx);
    }

    fn on_busy(&mut self, cx: &mut Context<Self>) {
        let status = self.list.read(cx).status();
        if !status.fetching_all {
            self.stop_requested = false;
        }
        self.sync_busy(cx);
        if let Some(started) = self.pending_select_all {
            if !status.fetching_all {
                self.pending_select_all = None;
                // A stopped Fetch All, a search change or an error leaves `has_more` or the generation moved:
                // select nothing rather than a partial result.
                if self.list.read(cx).generation() == started && !status.has_more {
                    self.select_all_loaded(cx);
                }
            }
        }
        cx.notify();
    }

    fn sync_busy(&mut self, cx: &mut Context<Self>) {
        let busy = self.selection_busy(cx);
        self.virtual_list.update(cx, |list, cx| list.set_disabled(busy, cx));
    }

    // ------------------------------------------------------------------------------------- the rows

    /// Rebuilds the rows from the store (`rebuildTree`): inline up to [`INLINE_BUILD_MAX_KEYS`] keys, else on a
    /// background task that applies only if no newer rebuild started meanwhile.
    fn rebuild(&mut self, expand_all: bool, keep_anchor: bool, cx: &mut Context<Self>) {
        self.build_gen += 1;
        let generation = self.build_gen;
        let (mode, items, built_len) = {
            let list = self.list.read(cx);
            let store = list.store();
            let items: Vec<TreeItem> = store
                .records()
                .iter()
                .map(|rec| TreeItem { raw: rec.key_raw.clone(), display: rec.display.clone(), ttl: rec.ttl })
                .collect();
            (row_mode(list.search(), store.len()), items, store.len())
        };
        let cfg = SnapshotConfig {
            db: self.db,
            separator: self.separator(cx),
            flat_rows: mode.flat,
            expand_all,
            expanded: if expand_all { HashSet::new() } else { self.expanded.clone() },
            no_expiry_only: self.no_expiry_only,
        };
        if built_len <= INLINE_BUILD_MAX_KEYS {
            self.building = false;
            let snapshot = build_snapshot(items, &cfg);
            self.apply_snapshot(snapshot, built_len, mode, keep_anchor, cx);
            return;
        }
        self.building = true;
        cx.spawn(async move |this, cx| {
            let snapshot = cx.background_executor().spawn(async move { build_snapshot(items, &cfg) }).await;
            let _ = this.update(cx, |pane, cx| {
                if pane.build_gen == generation {
                    pane.building = false;
                    pane.apply_snapshot(snapshot, built_len, mode, keep_anchor, cx);
                }
            });
        })
        .detach();
    }

    fn apply_snapshot(
        &mut self,
        snapshot: Snapshot,
        built_len: usize,
        mode: RowMode,
        keep_anchor: bool,
        cx: &mut Context<Self>,
    ) {
        let Snapshot { tree, filtered, expanded, rows, filtered_count } = snapshot;
        self.expanded = expanded;
        self.filtered_count = filtered_count;
        {
            let mut shared = self.shared.borrow_mut();
            shared.tree = tree;
            shared.filtered = filtered;
        }
        let now_len = self.list.read(cx).store().len();
        if now_len > built_len {
            // Pages were appended while the build ran.
            if mode.flat {
                return self.rebuild(mode.expand_all, keep_anchor, cx);
            }
            let separator = self.separator(cx);
            let no_expiry_new = {
                let list = self.list.read(cx);
                let store = list.store();
                let mut shared = self.shared.borrow_mut();
                let range = built_len as u32..now_len as u32;
                if let Some(tree) = shared.tree.as_mut() {
                    tree.append(store, range.clone(), self.db, &separator);
                }
                let mut fresh = 0;
                if let Some(filtered) = shared.filtered.as_mut() {
                    let items: Vec<TreeItem> = range
                        .map(|ix| store.record(ix))
                        .filter(|rec| rec.ttl == -1)
                        .map(|rec| TreeItem { raw: rec.key_raw.clone(), display: rec.display.clone(), ttl: rec.ttl })
                        .collect();
                    fresh = items.len();
                    filtered.append_items(
                        items.into_iter(),
                        self.db,
                        &separator,
                        &mut crate::diagram::model::locale_compare,
                    );
                }
                fresh
            };
            self.filtered_count += no_expiry_new;
            self.reflatten();
        } else {
            self.rows = Rc::new(Rows::from_flat(rows));
            self.flat_upto = mode.flat.then_some(built_len);
        }
        if !self.list.read(cx).status().has_more {
            self.refresh_expanded.clear();
        }
        self.finish_rows(keep_anchor, cx);
    }

    /// The visible rows from the display tree and the expansion (`flattenVisibleRedisKeyTree`).
    fn reflatten(&mut self) {
        let shared = self.shared.borrow();
        if let Some(tree) = shared.display_tree() {
            self.rows = Rc::new(Rows::from_flat(tree.flatten(&self.expanded)));
            self.flat_upto = None;
        }
    }

    /// The common tail of every rows change: selection and detail key still valid, the list's source swapped, the
    /// scroll geometry reported again, a Fetch All publication released.
    fn finish_rows(&mut self, keep_anchor: bool, cx: &mut Context<Self>) {
        {
            let mut shared = self.shared.borrow_mut();
            let Shared { selection, tree, .. } = &mut *shared;
            selection.prune_unloaded(self.list.read(cx).store(), tree.as_ref());
        }
        let keep_unloaded = self.keeps_unloaded_selection();
        if let Some(raw) = self.selected.clone() {
            if !self.list.read(cx).store().contains(&raw) && !keep_unloaded {
                self.selected = None;
                cx.emit(KeyPaneEvent::KeySelected(None));
            }
        }
        let source: Rc<dyn RowSource> = self.rows.clone();
        self.virtual_list.update(cx, |list, cx| list.set_source(source, keep_anchor, cx));
        self.sync_selected_row(cx);
        self.sync_busy(cx);
        self.report_scroll(cx);
        if let Some(generation) = self.pending_publication.take() {
            self.list.update(cx, |list, cx| list.finish_publication(generation, cx));
        }
        cx.notify();
    }

    /// A key being renamed is momentarily not in the store; the host selects the new raw right after.
    fn keeps_unloaded_selection(&mut self) -> bool {
        std::mem::take(&mut self.keep_selected_once)
    }

    fn sync_selected_row(&mut self, cx: &mut Context<Self>) {
        let id = self.selected.as_ref().map(|raw| -> RowId { Arc::from(leaf_id(self.db, raw)) });
        self.virtual_list.update(cx, |list, cx| list.set_selected(id, cx));
    }

    /// `maybeAutoLoadMoreRedisKeys` input: the geometry of the rows the list now shows.
    fn report_scroll(&mut self, cx: &mut Context<Self>) {
        let info = self.virtual_list.read(cx).scroll_info();
        let info = ScrollInfo { content_h: content_height(self.rows.len()), ..info };
        self.list.update(cx, |list, cx| list.on_scroll(info, cx));
    }

    fn on_list_view_event(&mut self, event: VirtualListEvent, window: &mut Window, cx: &mut Context<Self>) {
        match event {
            VirtualListEvent::RowClicked { id, modifiers, .. } => self.on_row_click(id, modifiers, window, cx),
            VirtualListEvent::CheckToggled { id, modifiers, .. } => self.toggle_check(&id, modifiers.shift, window, cx),
            VirtualListEvent::ContextMenu { id, position, .. } => self.open_menu(&id, position, window, cx),
            VirtualListEvent::Scrolled(info) => {
                let info = ScrollInfo { content_h: content_height(self.rows.len()), ..info };
                self.list.update(cx, |list, cx| list.on_scroll(info, cx));
            }
            VirtualListEvent::ExpandToggled { .. } => {}
        }
    }

    // ----------------------------------------------------------------------------- click and selection

    fn node_ref(&self, id: &RowId) -> NodeRef {
        match leaf_raw(id) {
            Some(raw) => NodeRef::Leaf { id: id.clone(), raw: RawKey::from(raw) },
            None => NodeRef::Group { id: id.clone() },
        }
    }

    /// `onRowClick` (`RKB:1526-1543`): Shift/Ctrl/Cmd toggles the check (and selects a leaf), a plain click
    /// toggles a group or selects a leaf.
    fn on_row_click(&mut self, id: RowId, modifiers: Modifiers, window: &mut Window, cx: &mut Context<Self>) {
        let modified = modifiers.shift || modifiers.control || modifiers.platform;
        let node = self.node_ref(&id);
        if modified && !self.selection_busy(cx) {
            self.toggle_check(&id, modifiers.shift, window, cx);
            if let NodeRef::Leaf { raw, .. } = node {
                window.focus(&self.focus, cx);
                self.select_key(Some(raw.clone()), cx);
                cx.emit(KeyPaneEvent::KeyActivated(raw));
            }
            return;
        }
        match node {
            NodeRef::Group { id } => self.toggle_group(&id, cx),
            NodeRef::Leaf { raw, .. } => {
                window.focus(&self.focus, cx);
                self.select_key(Some(raw.clone()), cx);
                cx.emit(KeyPaneEvent::KeyActivated(raw));
            }
        }
    }

    /// `toggleNodeCheck` (`RKB:741-763`).
    pub fn toggle_check(&mut self, id: &RowId, shift: bool, window: &mut Window, cx: &mut Context<Self>) {
        if self.selection_busy(cx) {
            return;
        }
        window.focus(&self.focus, cx);
        let node = self.node_ref(id);
        {
            let list = self.list.read(cx);
            let mut shared = self.shared.borrow_mut();
            let Shared { selection, tree, filtered, .. } = &mut *shared;
            let display = filtered.as_ref().or(tree.as_ref());
            selection.toggle_node(node, shift, &*self.rows, display, list.store());
        }
        self.virtual_list.update(cx, |list, cx| list.refresh(cx));
        cx.notify();
    }

    /// `toggleGroup` (`RKB:1506-1524`): flips the expansion, reports the new geometry, and starts the group's
    /// subtree fill when the model allows it.
    pub fn toggle_group(&mut self, id: &RowId, cx: &mut Context<Self>) {
        if self.pending_publication.take().is_some() {
            // The snapshot of a Fetch All is still being prepared: the toggle cancels it and rolls the rows back.
            self.list.update(cx, |list, _| {
                list.invalidate(true);
            });
            self.rebuild(false, true, cx);
        }
        let expanding = !self.expanded.contains(id);
        if expanding {
            self.expanded.insert(id.clone());
        } else {
            self.expanded.remove(id);
        }
        self.list.update(cx, |list, _| list.set_group_expanded(id, expanding));
        self.reflatten();
        self.finish_rows(true, cx);
        if expanding {
            let path = self.shared.borrow().tree.as_ref().and_then(|tree| tree.group_paths(id));
            if let Some(path) = path {
                let expanded = self.expanded.clone();
                self.list
                    .update(cx, |list, cx| list.fill_group_subtree(id, path, &|group| expanded.contains(group), cx));
            }
        }
    }

    /// `selectAllLoadedKeys` (`RKB:765-770`).
    fn select_all_loaded(&mut self, cx: &mut Context<Self>) {
        if self.selection_busy(cx) || self.list.read(cx).store().is_empty() {
            return;
        }
        let anchor = self.rows.ids().next();
        {
            let list = self.list.read(cx);
            let mut shared = self.shared.borrow_mut();
            let Shared { selection, tree, filtered, .. } = &mut *shared;
            if self.no_expiry_only {
                // Under the filter only the listed keys are selectable (`filteredFlatKeys`).
                let raws: Vec<RawKey> =
                    list.store().records().iter().filter(|rec| rec.ttl == -1).map(|rec| rec.key_raw.clone()).collect();
                selection.set_keys(raws.into_iter(), true, list.store(), filtered.as_ref().or(tree.as_ref()));
            } else {
                selection.select_all_loaded(list.store(), tree.as_ref());
            }
            selection.set_anchor(anchor);
        }
        self.virtual_list.update(cx, |list, cx| list.refresh(cx));
        cx.notify();
    }

    /// `selectAllKeys` (`RKB:772-792`): when more keys remain, fetch them all first and select only if that run
    /// finished for the same result.
    pub fn select_all(&mut self, cx: &mut Context<Self>) {
        let (empty, has_more) = {
            let list = self.list.read(cx);
            (list.store().is_empty(), list.status().has_more)
        };
        if self.selection_busy(cx) || (empty && !has_more) {
            return;
        }
        if !has_more {
            return self.select_all_loaded(cx);
        }
        self.list.update(cx, |list, cx| list.fetch_all(cx));
        let started = self.list.read(cx).generation();
        self.pending_select_all = Some(started);
        cx.notify();
    }

    /// `allKeysSelected` (`RKB:312-313`).
    pub fn all_keys_selected(&self, cx: &App) -> bool {
        let list = self.list.read(cx);
        let len = list.store().len();
        len > 0 && self.shared.borrow().selection.len() == len && !list.status().has_more
    }

    /// `clearAllCheckedKeys`.
    pub fn clear_all_checked(&mut self, cx: &mut Context<Self>) {
        if self.selection_busy(cx) || self.checked_count() == 0 {
            return;
        }
        self.clear_selection(cx);
    }

    /// `onKeyPaneKeydown`: Mod+A selects all, or clears when everything is selected.
    fn on_key_down(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let m = event.keystroke.modifiers;
        if !self.focus.is_focused(window) || self.selection_busy(cx) {
            return;
        }
        if !(m.control || m.platform) || m.alt || m.shift || !event.keystroke.key.eq_ignore_ascii_case("a") {
            return;
        }
        cx.stop_propagation();
        if self.all_keys_selected(cx) {
            self.clear_all_checked(cx);
        } else {
            self.select_all(cx);
        }
    }

    // ------------------------------------------------------------------------------------ context menu

    /// `redisKeyContextMenuItems` (`RKB:1689-1727`).
    pub fn menu_items(&self, id: &str, cx: &App) -> Vec<MenuItem<PaneAction>> {
        let shared = self.shared.borrow();
        let separator = self.separator(cx);
        let Some(tree) = shared.display_tree() else {
            // Flat rows are leaves only.
            return match leaf_raw(id).and_then(|raw| self.list.read(cx).store().get(raw)) {
                Some(rec) => vec![copy_item(t(cx, "redis.copyKeyName"), rec.display.to_string())],
                None => Vec::new(),
            };
        };
        match tree.node(id) {
            Some(NodeView::Group { .. }) => {
                let path = tree.group_paths(id).unwrap_or_default().join(&separator);
                let mut create = MenuItem::new(t(cx, "redis.createKey"));
                create.icon = Some(IconName::Plus);
                create.action = Some(PaneAction::CreateKey(format!("{path}{separator}")));
                let mut items = vec![create, copy_item(t(cx, "redis.copyKeyPath"), path)];
                // The fuzzy hierarchy holds only the loaded matches: its destructive action stays hidden.
                if !self.row_mode(cx).fuzzy_hierarchy {
                    let mut delete = MenuItem::new(t(cx, "redis.deleteGroupKeys"));
                    delete.icon = Some(IconName::Trash2);
                    delete.destructive = true;
                    delete.disabled = self.selection_busy(cx);
                    delete.action = Some(PaneAction::DeleteGroup(Arc::from(id)));
                    items.push(delete);
                }
                items
            }
            // `redisKeyNameCopyText`: the display text, never the raw.
            Some(NodeView::Leaf { display, .. }) => vec![copy_item(t(cx, "redis.copyKeyName"), display.to_string())],
            None => Vec::new(),
        }
    }

    fn open_menu(&mut self, id: &RowId, position: Point<Pixels>, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(raw) = leaf_raw(id) {
            // `onRedisRowContextMenu`: a leaf becomes the selected key.
            self.select_key(Some(RawKey::from(raw)), cx);
        }
        let items = self.menu_items(id, cx);
        self.menu.update(cx, |menu, cx| menu.open(position, items, window, cx));
    }

    pub fn apply_menu_action(&mut self, action: PaneAction, window: &mut Window, cx: &mut Context<Self>) {
        match action {
            PaneAction::CreateKey(prefill) => self.open_create_key(Some(prefill), window, cx),
            PaneAction::Copy(text) => self.copy_text(text, cx),
            PaneAction::DeleteGroup(id) => self.request_group_delete(id, window, cx),
        }
    }

    /// `copyRedisKeyName` (`RKB:1675-1687`).
    fn copy_text(&mut self, text: String, cx: &mut Context<Self>) {
        cx.write_to_clipboard(ClipboardItem::new_string(text));
        let copied = t(cx, "redis.copied");
        self.toast(copied, 2_000, cx);
    }

    // ----------------------------------------------------------------------------------- row drawing

    /// One row's body and trailing children (`RKB:3362-3422`); the shell, indent, checkbox and chevron are the
    /// widget's.
    fn row_content(&self, ctx: &RowCtx, weak: &WeakEntity<Self>, _window: &mut Window, cx: &App) -> RowContent {
        let theme = DbxTheme::get(cx);
        let list = self.list.read(cx);
        let store = list.store();
        let shared = self.shared.borrow();
        let id = ctx.meta.id.clone();
        let editor_font = "Menlo";
        match ctx.meta.kind {
            RowKind::Group { .. } => {
                let (label, count) = match shared.display_tree().and_then(|tree| tree.node(&id)) {
                    Some(NodeView::Group { label, leaf_count }) => (label.to_string(), leaf_count),
                    _ => (String::new(), 0),
                };
                let status = list.status();
                let fuzzy = self.row_mode(cx).fuzzy_hierarchy;
                let plus = if !fuzzy && status.has_more { "+" } else { "" };
                let open = matches!(ctx.meta.kind, RowKind::Group { expanded: true });
                let folder = if open { IconName::FolderOpen } else { IconName::FolderClosed };
                let title = if fuzzy {
                    Some(t_args(cx, "redis.loadedMatchingKeys", &[("count", &count.to_string())]))
                } else if status.has_more {
                    Some(t_args(cx, "redis.loadedGroupKeysPartial", &[("count", &count.to_string())]))
                } else {
                    None
                };
                let count_id = SharedString::from(format!("redis-group-count-{}", ctx.ix));
                let count_el = div()
                    .id(count_id)
                    .debug_selector({
                        let ix = ctx.ix;
                        move || format!("redis-group-count-{ix}")
                    })
                    .flex_shrink_0()
                    .ml(ds(4.))
                    .text_color(theme.muted_foreground)
                    .child(format!("({count}{plus})"))
                    .when_some(title, |el, title| {
                        el.tooltip(move |window, cx| Tooltip::new(title.clone()).build(window, cx))
                    });
                let body = h_flex()
                    .items_center()
                    .gap(ds(4.))
                    .min_w_0()
                    .child(icon(folder, 14., tailwind("amber-500")))
                    .child(div().min_w_0().truncate().font_family(editor_font).child(label))
                    .child(count_el)
                    .into_any_element();
                let trailing = (!fuzzy).then(|| {
                    let ix = ctx.ix;
                    let disabled = ctx.disabled;
                    let weak = weak.clone();
                    let group = id.clone();
                    row_delete_button(
                        ix,
                        "redis.deleteGroup",
                        disabled,
                        ctx.group.clone(),
                        &theme,
                        cx,
                        move |window, cx| {
                            let _ = weak.update(cx, |pane, cx| pane.request_group_delete(group.clone(), window, cx));
                        },
                    )
                });
                RowContent { body, trailing }
            }
            RowKind::Leaf => {
                let raw = leaf_raw(&id).unwrap_or_default();
                let record = store.get(raw);
                let label = match shared.display_tree().and_then(|tree| tree.node(&id)) {
                    Some(NodeView::Leaf { label, .. }) => label.to_string(),
                    _ => record.map(|rec| rec.display.to_string()).unwrap_or_default(),
                };
                let checked = ctx.check != CheckState::None;
                let key_icon = div()
                    .flex()
                    .items_center()
                    .justify_center()
                    .flex_shrink_0()
                    .size(ds(16.))
                    .opacity(if checked { 0.0 } else { 1.0 })
                    .group_hover(ctx.group.clone(), |style| style.opacity(0.0))
                    .child(icon(IconName::KeyRound, 14., with_opacity(theme.muted_foreground, 0.7)));
                let body = h_flex()
                    .items_center()
                    .gap(ds(4.))
                    .min_w_0()
                    .child(key_icon)
                    .child(div().min_w_0().truncate().font_family(editor_font).child(label))
                    .into_any_element();
                let mut badges = h_flex().items_center().gap(ds(4.));
                if let Some(rec) = record {
                    if !rec.key_type.is_empty() {
                        badges = badges.child(type_badge(&rec.key_type, &theme));
                    }
                    let now = (self.clock)();
                    let display = list.display_ttl(rec, now);
                    let translate = |key: &str, n: i64| tn(cx, key, n, &[]).to_string();
                    if let Some(text) = ttl_badge_text(rec.ttl, display, &translate) {
                        let tone = ttl_badge_tone(rec.ttl, display);
                        let title =
                            if rec.ttl == -1 { t(cx, "redis.noExpiry") } else { t(cx, "redis.ttlCountdownTitle") };
                        badges = badges.child(ttl_badge(ctx.ix, text, tone, title, &theme));
                    }
                }
                let ix = ctx.ix;
                let weak = weak.clone();
                let key = RawKey::from(raw);
                let delete = row_delete_button(
                    ix,
                    "redis.deleteKey",
                    ctx.disabled,
                    ctx.group.clone(),
                    &theme,
                    cx,
                    move |window, cx| {
                        let _ = weak.update(cx, |pane, cx| pane.request_key_delete(key.clone(), window, cx));
                    },
                );
                RowContent { body, trailing: Some(badges.child(delete).into_any_element()) }
            }
        }
    }

    // ----------------------------------------------------------------------------------- the layout

    fn measured_class(&self, cx: &App) -> WidthClass {
        width_class(self.width.get() / rem_scale(cx))
    }

    pub fn current_width_class(&self, cx: &App) -> WidthClass {
        self.measured_class(cx)
    }

    fn ghost_button(
        &self,
        id: &'static str,
        label: SharedString,
        disabled: bool,
        theme: &DbxTheme,
    ) -> gpui_kit::Stateful<gpui_kit::Div> {
        button_frame(id, ButtonVariant::Ghost, disabled, theme)
            .h(ds(24.))
            .px(ds(6.))
            .text_size(ds(12.))
            .line_height(ds(16.))
            .child(label)
    }

    fn render_actions(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let theme = DbxTheme::get(cx);
        let (store_len, status, searching) = {
            let list = self.list.read(cx);
            (list.store().len(), list.status(), list.search().is_search())
        };
        let _ = searching;
        let busy = self.selection_busy(cx);
        let checked = self.checked_count();
        let mut actions = h_flex()
            .id("redis-key-actions")
            .debug_selector(|| "redis-key-actions".into())
            .items_center()
            .justify_end()
            .gap(ds(4.))
            .min_w_0()
            .flex_shrink_0();
        if (store_len > 0 || status.has_more) && !self.all_keys_selected(cx) {
            let button = self
                .ghost_button("redis-select-all", t(cx, "redis.selectAllLoaded"), busy, &theme)
                .when(!busy, |b| b.on_click(cx.listener(|this, _, _, cx| this.select_all(cx))))
                .tooltip(|window, cx| Tooltip::new(t(cx, "redis.selectAllLoadedTitle")).build(window, cx));
            actions = actions.child(button);
        }
        if checked > 0 {
            let button = self
                .ghost_button("redis-deselect-all", t(cx, "redis.deselectAll"), busy, &theme)
                .when(!busy, |b| b.on_click(cx.listener(|this, _, _, cx| this.clear_all_checked(cx))));
            actions = actions.child(button);
            actions = actions.child(self.render_batch_buttons(window, cx));
        }
        let refresh_disabled = self.mutating || status.loading || status.loading_more || status.fetching_all;
        let refresh_icon = if status.loading {
            icon(IconName::LoaderCircle, 12., theme.foreground).into_any_element()
        } else {
            icon(IconName::RefreshCw, 12., theme.foreground).into_any_element()
        };
        actions = actions.child(
            button_frame("redis-refresh", ButtonVariant::Ghost, refresh_disabled, &theme)
                .size(ds(24.))
                .child(refresh_icon)
                .when(!refresh_disabled, |b| {
                    b.on_click(cx.listener(|this, _, window, cx| this.submit_search(window, cx)))
                }),
        );
        actions = actions.child(
            button_frame("redis-create-key", ButtonVariant::Ghost, false, &theme)
                .size(ds(24.))
                .child(icon(IconName::Plus, 12., theme.foreground))
                .on_click(cx.listener(|this, _, window, cx| this.open_create_key(None, window, cx)))
                .tooltip(|window, cx| Tooltip::new(t(cx, "redis.createKey")).build(window, cx)),
        );
        actions.into_any_element()
    }

    fn render_header(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let theme = DbxTheme::get(cx);
        let class = self.measured_class(cx);
        let mode = self.render_mode_group(cx);
        let actions = self.render_actions(window, cx);
        let text = self.key_count_text(cx);
        let count = div()
            .id("redis-key-count")
            .debug_selector(|| "redis-key-count".into())
            .min_w_0()
            .truncate()
            .whitespace_nowrap()
            .text_size(ds(12.))
            .line_height(ds(16.))
            .text_color(theme.muted_foreground)
            .child(text);
        match class {
            WidthClass::Wide => h_flex()
                .items_center()
                .gap(ds(6.))
                .child(mode)
                .child(count.flex_1().text_right())
                .child(actions)
                .into_any_element(),
            WidthClass::Medium => v_flex()
                .gap(ds(6.))
                .child(h_flex().items_center().gap(ds(6.)).child(mode).child(actions))
                .child(count)
                .into_any_element(),
            WidthClass::Narrow => v_flex()
                .gap(ds(6.))
                .child(mode)
                .child(h_flex().items_center().gap(ds(6.)).child(count).child(actions))
                .into_any_element(),
        }
    }

    /// `RKB:3288-3305`: the custom-grouping strip, drawn disabled for good (R4).
    fn render_grouping_strip(&self, cx: &App) -> AnyElement {
        let theme = DbxTheme::get(cx);
        h_flex()
            .id("redis-grouping-strip")
            .debug_selector(|| "redis-grouping-strip".into())
            .flex_shrink_0()
            .flex_wrap()
            .items_center()
            .gap(ds(4.))
            .border_b_1()
            .border_color(theme.border)
            .px(ds(8.))
            .py(ds(4.))
            .child(
                div()
                    .id("redis-grouping-toggle")
                    .debug_selector(|| "redis-grouping-toggle".into())
                    .flex()
                    .items_center()
                    .h(ds(24.))
                    .px(ds(6.))
                    .rounded(theme.radius_md)
                    .border_1()
                    .border_dashed()
                    .border_color(with_opacity(theme.border, 0.7))
                    .text_size(ds(12.))
                    .text_color(theme.muted_foreground)
                    .opacity(0.5)
                    .cursor_not_allowed()
                    .child(t(cx, "redisGrouping.toggle")),
            )
            .child(
                div()
                    .id("redis-grouping-settings")
                    .debug_selector(|| "redis-grouping-settings".into())
                    .flex()
                    .items_center()
                    .h(ds(24.))
                    .px(ds(6.))
                    .text_size(ds(12.))
                    .text_color(theme.foreground)
                    .opacity(0.5)
                    .cursor_not_allowed()
                    .child(t(cx, "redisGrouping.settings")),
            )
            .into_any_element()
    }

    fn render_body(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let theme = DbxTheme::get(cx);
        let (status, store_len) = {
            let list = self.list.read(cx);
            (list.status(), list.store().len())
        };
        let muted = theme.muted_foreground;
        let centered = || {
            v_flex()
                .flex_1()
                .min_h_0()
                .items_center()
                .justify_center()
                .p(ds(16.))
                .text_size(ds(12.))
                .line_height(ds(16.))
                .text_color(muted)
        };
        if store_len == 0 && !status.loading {
            return if status.has_more {
                let disabled = status.loading_more || status.search_pending || self.mutating;
                centered()
                    .id("redis-empty-scan")
                    .debug_selector(|| "redis-empty-scan".into())
                    .child(div().mb(ds(12.)).child(t(cx, "redis.noKeysInScanHint")))
                    .child(
                        button_frame("redis-empty-load-more", ButtonVariant::Outline, disabled, &theme)
                            .h(ds(28.))
                            .px(ds(10.))
                            .text_size(ds(12.))
                            .child(t(cx, "redis.loadMoreKeys"))
                            .when(!disabled, |b| b.on_click(cx.listener(|this, _, _, cx| this.load_more(cx)))),
                    )
                    .into_any_element()
            } else {
                centered()
                    .id("redis-empty")
                    .debug_selector(|| "redis-empty".into())
                    .child(t(cx, "redis.noKeys"))
                    .into_any_element()
            };
        }
        if status.loading && store_len == 0 {
            return centered()
                .id("redis-loading")
                .debug_selector(|| "redis-loading".into())
                .child(
                    h_flex()
                        .gap(ds(8.))
                        .items_center()
                        .child(icon(IconName::LoaderCircle, 14., muted))
                        .child(self.loading_text(cx)),
                )
                .into_any_element();
        }
        if self.no_expiry_only && self.rows.is_empty() {
            return centered()
                .id("redis-no-expiry-empty")
                .debug_selector(|| "redis-no-expiry-empty".into())
                .child(t(cx, "redis.noExpiryKeysEmpty"))
                .into_any_element();
        }
        // The list gets a definite height: a flex item that fills the pane.
        div()
            .id("redis-key-list")
            .debug_selector(|| "redis-key-list".into())
            .flex_1()
            .min_h_0()
            .w_full()
            .child(self.virtual_list.clone())
            .into_any_element()
    }

    /// The "Load more keys" buttons (`loadMore`): ignored while busy.
    pub fn load_more(&mut self, cx: &mut Context<Self>) {
        self.list.update(cx, |list, cx| list.load_more(cx));
    }

    fn render_footer(&mut self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let theme = DbxTheme::get(cx);
        let (status, store_len) = {
            let list = self.list.read(cx);
            (list.status(), list.store().len())
        };
        let mut out = Vec::new();
        if self.row_mode(cx).fuzzy_limit_reached {
            out.push(
                div()
                    .id("redis-fuzzy-limit")
                    .debug_selector(|| "redis-fuzzy-limit".into())
                    .flex_shrink_0()
                    .border_t_1()
                    .border_color(theme.border)
                    .px(ds(12.))
                    .py(ds(8.))
                    .text_center()
                    .text_size(ds(12.))
                    .line_height(ds(16.))
                    .text_color(theme.muted_foreground)
                    .child(t_args(cx, "redis.fuzzyTreeLimit", &[("count", &store_len.to_string())]))
                    .into_any_element(),
            );
        }
        if status.has_more && !status.fetching_all {
            let more_disabled = status.loading_more || status.loading || status.search_pending || self.mutating;
            let all_disabled = status.loading || status.search_pending || self.mutating;
            let more_label = if status.loading_more {
                h_flex()
                    .gap(ds(6.))
                    .items_center()
                    .child(icon(IconName::LoaderCircle, 12., theme.foreground))
                    .child(t(cx, "redis.loadMoreKeys"))
                    .into_any_element()
            } else {
                t(cx, "redis.loadMoreKeys").into_any_element()
            };
            out.push(
                h_flex()
                    .id("redis-footer")
                    .debug_selector(|| "redis-footer".into())
                    .flex_shrink_0()
                    .border_t_1()
                    .border_color(theme.border)
                    .px(ds(8.))
                    .py(ds(6.))
                    .gap(ds(6.))
                    .child(
                        button_frame("redis-load-more", ButtonVariant::Outline, more_disabled, &theme)
                            .flex_1()
                            .h(ds(28.))
                            .text_size(ds(12.))
                            .child(more_label)
                            .when(!more_disabled, |b| b.on_click(cx.listener(|this, _, _, cx| this.load_more(cx)))),
                    )
                    .child(
                        button_frame("redis-fetch-all", ButtonVariant::Outline, all_disabled, &theme)
                            .flex_1()
                            .h(ds(28.))
                            .text_size(ds(12.))
                            .child(t(cx, "redis.fetchAllKeys"))
                            .when(!all_disabled, |b| {
                                b.on_click(cx.listener(|this, _, _, cx| this.list.update(cx, |l, cx| l.fetch_all(cx))))
                            }),
                    )
                    .into_any_element(),
            );
        }
        if status.fetching_all {
            let stop_disabled = self.stop_requested || self.mutating;
            out.push(
                v_flex()
                    .id("redis-fetch-all-bar")
                    .debug_selector(|| "redis-fetch-all-bar".into())
                    .flex_shrink_0()
                    .border_t_1()
                    .border_color(theme.border)
                    .px(ds(8.))
                    .py(ds(6.))
                    .gap(ds(4.))
                    .child(
                        div()
                            .id("redis-fetch-all-progress")
                            .debug_selector(|| "redis-fetch-all-progress".into())
                            .text_center()
                            .text_size(ds(12.))
                            .line_height(ds(16.))
                            .text_color(theme.muted_foreground)
                            .child(self.fetch_all_progress_text(cx)),
                    )
                    .child(
                        button_frame("redis-stop-fetch-all", ButtonVariant::Destructive, stop_disabled, &theme)
                            .w_full()
                            .h(ds(28.))
                            .text_size(ds(12.))
                            .child(t(cx, "redis.stopFetchAll"))
                            .when(!stop_disabled, |b| {
                                b.on_click(cx.listener(|this, _, _, cx| {
                                    this.stop_requested = true;
                                    this.list.update(cx, |l, cx| l.stop_fetch_all(cx));
                                    cx.notify();
                                }))
                            }),
                    )
                    .into_any_element(),
            );
        }
        out
    }
}

fn copy_item(label: SharedString, text: String) -> MenuItem<PaneAction> {
    let mut item = MenuItem::new(label);
    item.icon = Some(IconName::Copy);
    item.action = Some(PaneAction::Copy(text));
    item
}

/// `typeColor` (`RKB:2378-2398`).
fn type_color(key_type: &str, theme: &DbxTheme) -> gpui_kit::Rgba {
    match key_type {
        "string" => tailwind("green-500"),
        "list" => tailwind("blue-500"),
        "set" => tailwind("purple-500"),
        "zset" => tailwind("amber-500"),
        "hash" => tailwind("orange-500"),
        "stream" => tailwind("teal-500"),
        _ => theme.muted_foreground,
    }
}

/// `Badge variant="outline" class="text-xs px-1.5 py-0"`.
fn type_badge(key_type: &str, theme: &DbxTheme) -> gpui_kit::Div {
    div()
        .flex()
        .items_center()
        .flex_shrink_0()
        .h(ds(20.))
        .px(ds(6.))
        .rounded(ds(999.))
        .border_1()
        .border_color(theme.border)
        .text_size(ds(12.))
        .line_height(ds(16.))
        .whitespace_nowrap()
        .text_color(type_color(key_type, theme))
        .child(key_type.to_string())
}

/// `redisTtlBadgeClass` (`RKB:598-602`): amber for no expiry, red within the hour, muted otherwise.
fn ttl_badge(ix: usize, text: String, tone: TtlTone, title: SharedString, theme: &DbxTheme) -> impl IntoElement {
    let (fg, bg, border) = match (tone, theme.dark) {
        (TtlTone::NoExpiry, false) => (tailwind("amber-700"), tailwind("amber-50"), tailwind("amber-300")),
        (TtlTone::NoExpiry, true) => {
            (tailwind("amber-300"), with_opacity(tailwind("amber-500"), 0.1), with_opacity(tailwind("amber-500"), 0.4))
        }
        (TtlTone::Soon, false) => (tailwind("red-600"), tailwind("red-50"), tailwind("red-300")),
        (TtlTone::Soon, true) => {
            (tailwind("red-300"), with_opacity(tailwind("red-500"), 0.1), with_opacity(tailwind("red-500"), 0.4))
        }
        (TtlTone::Normal, _) => (theme.muted_foreground, with_opacity(theme.muted, 0.6), theme.border),
    };
    div()
        .id(("redis-ttl-badge", ix))
        .debug_selector(move || format!("redis-ttl-badge-{ix}"))
        .flex()
        .items_center()
        .flex_shrink_0()
        .rounded(ds(4.))
        .border_1()
        .border_color(border)
        .bg(bg)
        .px(ds(6.))
        .py(ds(2.))
        .text_size(ds(11.))
        .line_height(ds(11.))
        .whitespace_nowrap()
        .text_color(fg)
        .tooltip(move |window, cx| Tooltip::new(title.clone()).build(window, cx))
        .child(text)
}

/// The hover-only trash button of a row (`opacity-0 group-hover:opacity-100`). The row shell owns the only
/// `.hover()`: the reveal is the row's group.
fn row_delete_button(
    ix: usize,
    title_key: &str,
    disabled: bool,
    group: SharedString,
    theme: &DbxTheme,
    cx: &App,
    on_click: impl Fn(&mut Window, &mut App) + 'static,
) -> AnyElement {
    let title = t(cx, title_key);
    let button =
        button_frame(SharedString::from(format!("redis-row-delete-{ix}")), ButtonVariant::Ghost, disabled, theme)
            .size(ds(20.))
            .child(icon(IconName::Trash2, 12., theme.destructive))
            .on_mouse_down(gpui_kit::MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .when(!disabled, |b| {
                b.on_click(move |_, window, cx| {
                    cx.stop_propagation();
                    on_click(window, cx);
                })
            })
            .tooltip(move |window, cx| Tooltip::new(title.clone()).build(window, cx));
    div().opacity(0.0).group_hover(group, |style| style.opacity(1.0)).child(button).into_any_element()
}

impl Render for KeyPane {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = DbxTheme::get(cx);
        let class = self.measured_class(cx);
        self.drawn_class.set(class);
        // The container query: the width is known only after layout; re-render once when its class changed.
        cx.defer_in(window, |this, _, cx| {
            if this.measured_class(cx) != this.drawn_class.get() {
                cx.notify();
            }
        });
        let width = self.width.clone();
        let probe = canvas(move |bounds, _, _| width.set(f32::from(bounds.size.width)), |_, _, _, _| {})
            .absolute()
            .top_0()
            .left_0()
            .size_full();
        let header = self.render_header(window, cx);
        let search_row = self.render_search_row(window, cx);
        let strip = self.render_grouping_strip(cx);
        let body = self.render_body(cx);
        let footer = self.render_footer(cx);
        v_flex()
            .id("redis-key-pane")
            .debug_selector(|| "redis-key-pane".into())
            .track_focus(&self.focus)
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| this.on_key_down(event, window, cx)))
            .relative()
            .size_full()
            .overflow_hidden()
            .bg(theme.background)
            .text_color(theme.foreground)
            .child(probe)
            .child(
                v_flex()
                    .id("redis-key-toolbar")
                    .debug_selector(|| "redis-key-toolbar".into())
                    .flex_shrink_0()
                    .border_b_1()
                    .border_color(theme.border)
                    .px(ds(8.))
                    .py(ds(8.))
                    .child(header)
                    .child(search_row),
            )
            .child(strip)
            .child(body)
            .children(footer)
            .child(self.menu.clone())
    }
}

/// `KeyStore` records of the visible leaves (`redisRowKeyInfo`), for hosts that need a row's metadata.
pub fn record_of<'a>(store: &'a KeyStore, id: &str) -> Option<&'a KeyRecord> {
    leaf_raw(id).and_then(|raw| store.get(raw))
}

impl KeyPane {
    /// The TTL badge text of a loaded key at the pane's clock (`redisTtlBadgeText`): `None` when the TTL is
    /// unknown (-2) or the key is not loaded.
    pub fn ttl_badge_text_for(&self, raw: &str, cx: &App) -> Option<String> {
        let list = self.list.read(cx);
        let rec = list.store().get(raw)?;
        let display = list.display_ttl(rec, (self.clock)());
        let translate = |key: &str, n: i64| tn(cx, key, n, &[]).to_string();
        ttl_badge_text(rec.ttl, display, &translate)
    }

    /// The `(n)` / `(n+)` text of a group row (`RKB:3377-3379`); `None` for an unknown or leaf id.
    pub fn group_count_text(&self, id: &str, cx: &App) -> Option<String> {
        let shared = self.shared.borrow();
        let NodeView::Group { leaf_count, .. } = shared.display_tree()?.node(id)? else { return None };
        let more = !self.row_mode(cx).fuzzy_hierarchy && self.list.read(cx).status().has_more;
        Some(format!("({leaf_count}{})", if more { "+" } else { "" }))
    }

    /// The label a visible row draws (a leaf's last segment, or a group's name).
    pub fn row_label(&self, id: &str, cx: &App) -> Option<String> {
        let shared = self.shared.borrow();
        match shared.display_tree().and_then(|tree| tree.node(id)) {
            Some(NodeView::Group { label, .. }) | Some(NodeView::Leaf { label, .. }) => Some(label.to_string()),
            None => {
                let rec = self.list.read(cx).store().get(leaf_raw(id)?)?;
                Some(rec.display.to_string())
            }
        }
    }
}

impl KeyPane {
    /// A background rebuild of a large key set is in flight (the rows shown are the previous ones).
    pub fn is_building(&self) -> bool {
        self.building
    }
}
