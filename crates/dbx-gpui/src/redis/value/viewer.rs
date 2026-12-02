//! The Redis value viewer shell (P5.3 Task 1, `components/redis/RedisValueViewer.vue`): the foreground and
//! background load, the header (key, refresh with the auto-refresh menu, copy, rename, delete, the type, size and
//! TTL badges), the TTL editor, the auto-refresh and countdown timers, and the body slot the later tasks fill.
//!
//! One viewer per selected key (Vue's `:key` remount): the browser drops the entity on a key switch, so its
//! in-flight reads find a dead entity and do nothing (rule 1). Every read carries the generation it started under
//! and a stale answer writes nothing (`load_gen`, `RVV:1498-1506`).
//!
//! Layout contract (Build 4): the root is `size_full`, the header `flex_none`, the body `flex_1().min_h_0()`.
//!
//! Logs and `Debug` carry ids and counts only (rule 7).

use std::cell::Cell;
use std::fmt;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use dbx_app::redis::{RedisCollectionPage, RedisStreamEntry, RedisValue, RedisValueData};
use futures::future::LocalBoxFuture;
use gpui_kit::component::{h_flex, tooltip::Tooltip, v_flex};
use gpui_kit::{
    div, prelude::*, AnyView, AnyWindowHandle, App, AsyncApp, Bounds, ClipboardItem, Context, Entity, EventEmitter,
    IntoElement, MouseButton, MouseDownEvent, Pixels, Render, SharedString, Subscription, Task, WeakEntity, Window,
};

use super::backend::{apply_expiry, Clock, KeyRef, LoadMore, RedisValueBackend};
use super::collection::frame::CollectionBody;
use super::json_pane::JsonBody;
use super::model::{
    collection_total, copy_payload_len, format_bytes, insert_statements, value_copy_text, CollectionItems,
};
use super::prefs::{read_prefs, remember_auto_refresh_enabled, remember_auto_refresh_interval, update_store};
use super::refresh::{
    display_ttl, should_pause_auto_refresh, ttl_countdown_tick, ttl_countdown_value, ttl_for_expiry_edit, PauseInputs,
    TickAction, AUTO_REFRESH_INTERVAL_OPTIONS,
};
use super::rename_dialog::{evaluate_rename, open_rename_dialog, RenameDecision, RenameDialog, RenameDialogEvent};
use super::stream::StreamBody;
use super::string_pane::StringBody;
use super::ttl_editor::{expire_at_for, TtlEditor, TtlEditorEvent};
use crate::connection_dialog::config::bounds_probe;
use crate::connection_dialog::widgets::{button_frame, icon, icon_button, ButtonVariant};
use crate::i18n::{t, t_args, tn};
use crate::icons::IconName;
use crate::redis::create_key::model::is_missing_key_error;
use crate::redis::expiry::{invalid_message_key, ExpiryMode};
use crate::redis::keylist::store::{key_raw_to_text, key_text_to_display};
use crate::redis::keylist::{KeyRecord, RawKey};
use crate::theme::{with_opacity, DbxTheme};
use crate::widgets::context_menu::{ContextMenu, ContextMenuEvent, MenuItem};
use crate::widgets::danger_confirm::{open_danger_dialog, DangerConfirm, DangerConfirmEvent};
use crate::widgets::value_view::text::sanitize_display_text;
use crate::workspace::metrics::ds;

/// The toasts' durations (ms).
const COPIED_TOAST_MS: u64 = 2_000;
const UNAVAILABLE_TOAST_MS: u64 = 3_000;
const FAILED_COPY_TOAST_MS: u64 = 5_000;
const ERROR_TOAST_MS: u64 = 3_000;
const RENAMED_TOAST_MS: u64 = 2_000;
const BINARY_INSERT_TOAST_MS: u64 = 3_000;
/// A copy over this many characters is formatted off the UI thread (rule 3, the find bar's own limit).
pub const COPY_BACKGROUND_MIN: usize = 256_000;
/// The first page `load_more` fetches for a zset sorted descending (`RVV:1507`).
const ZSET_DESC_PAGE: usize = 200;
/// The editor font the key text and values use (`dbx-editor-font-family`; P5.2 precedent).
const EDITOR_FONT: &str = "Menlo";

// ---------------------------------------------------------------------------------------------------------
// Props, events, kinds
// ---------------------------------------------------------------------------------------------------------

#[derive(Clone)]
pub struct ValueViewerProps {
    pub key: KeyRef,
    pub key_display: SharedString,
    pub metadata: Option<KeyRecord>,
}

impl fmt::Debug for ValueViewerProps {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ValueViewerProps")
            .field("key", &self.key)
            .field("key_display_len", &self.key_display.len())
            .field("has_metadata", &self.metadata.is_some())
            .finish()
    }
}

#[derive(Clone)]
pub enum ValueViewerEvent {
    /// `@loaded` (`onKeyLoaded`): the value the viewer now shows.
    Loaded(Arc<RedisValue>),
    /// `@deleted`: the key is gone (deleted here, expired, or confirmed missing).
    Deleted(RawKey),
    /// `@renamed`.
    Renamed { old: RawKey, new: RawKey, new_display: Arc<str> },
    /// A toast with its duration in ms. The pane's factory shows it (the viewer shows nothing itself).
    Toast(SharedString, u64),
}

impl fmt::Debug for ValueViewerEvent {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ValueViewerEvent::Loaded(value) => {
                write!(f, "Loaded(kind={}, items={})", value_kind_name(value), value_item_count(value))
            }
            ValueViewerEvent::Deleted(_) => write!(f, "Deleted"),
            ValueViewerEvent::Renamed { .. } => write!(f, "Renamed"),
            ValueViewerEvent::Toast(text, ms) => write!(f, "Toast({} bytes, {ms} ms)", text.len()),
        }
    }
}

impl EventEmitter<ValueViewerEvent> for RedisValueViewer {}

/// `redisKind`: what body the value gets. `Loading` until the first value lands.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ValueKind {
    String,
    Json,
    List,
    Set,
    Hash,
    Zset,
    Stream,
    Unknown,
    Loading,
}

fn kind_of(value: &RedisValue) -> ValueKind {
    match &value.data {
        RedisValueData::String { .. } => ValueKind::String,
        RedisValueData::Json { .. } => ValueKind::Json,
        RedisValueData::List { .. } => ValueKind::List,
        RedisValueData::Set { .. } => ValueKind::Set,
        RedisValueData::Hash { .. } => ValueKind::Hash,
        RedisValueData::Zset { .. } => ValueKind::Zset,
        RedisValueData::Stream { .. } => ValueKind::Stream,
        RedisValueData::Unknown => ValueKind::Unknown,
    }
}

fn value_kind_name(value: &RedisValue) -> &'static str {
    match kind_of(value) {
        ValueKind::String => "string",
        ValueKind::Json => "json",
        ValueKind::List => "list",
        ValueKind::Set => "set",
        ValueKind::Hash => "hash",
        ValueKind::Zset => "zset",
        ValueKind::Stream => "stream",
        ValueKind::Unknown => "unknown",
        ValueKind::Loading => "loading",
    }
}

fn value_item_count(value: &RedisValue) -> usize {
    match &value.data {
        RedisValueData::List { items, .. } => items.len(),
        RedisValueData::Set { items, .. } => items.len(),
        RedisValueData::Hash { items, .. } => items.len(),
        RedisValueData::Zset { items, .. } => items.len(),
        RedisValueData::Stream { entries, .. } => entries.len(),
        _ => 0,
    }
}

/// `load(options)` (`RVV:1498`). `notify_parent` and `select_default_member` default to true.
#[derive(Clone, Copy, Debug)]
pub struct LoadOptions {
    pub background: bool,
    pub notify_parent: bool,
    pub preserve_draft: bool,
    pub select_default_member: bool,
}

impl Default for LoadOptions {
    fn default() -> Self {
        LoadOptions { background: false, notify_parent: true, preserve_draft: false, select_default_member: true }
    }
}

/// What a body (string, JSON, collection, stream; Tasks 3-7) tells the shell. A body is an entity the later task
/// builds in `RedisValueViewer::ensure_body`.
pub trait ValueBodyView: 'static {
    fn view(&self) -> AnyView;
    /// A value was applied (a foreground or background load that was not held back by a draft).
    fn on_loaded(&self, value: &Arc<RedisValue>, cx: &mut App);
    /// `hasUnsavedRedisDraft` (the body's part, rule 5).
    fn has_draft(&self, cx: &App) -> bool;
    /// The inputs of the auto-refresh pause rule.
    fn pause_inputs(&self, cx: &App) -> PauseInputs;
    /// A panel drawn over the whole viewer, below its toasts (the find bar, `RVV:2720`).
    fn overlay(&self, _cx: &App) -> Option<AnyView> {
        None
    }
    /// Mod+F (`focusSearch`, `RVV:2622-2626`): true when the body took it.
    fn focus_find(&self, _window: &mut Window, _cx: &mut App) -> bool {
        false
    }
    /// A pointer-down landed inside the viewer, in the header or the body (`valueViewerSearchActive`, `RVV:2628`).
    fn set_surface_active(&self, _cx: &mut App) {}
    /// The rows a collection body shows now (`collectionItems`: the first page, then what `load_more` appended or
    /// a search replaced); copy value and copy insert statement read them. `None` for a body without rows.
    fn collection_items(&self, _cx: &App) -> Option<CollectionItems> {
        None
    }
}

/// What the auto-refresh menu chooses.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AutoRefreshChoice {
    Off,
    Every(u32),
}

/// How a load ended.
#[derive(Clone, PartialEq, Eq)]
pub enum LoadOutcome {
    /// `load` returned true: the value was applied.
    Applied,
    /// `load` returned false: stale, held back by a draft or by the poll's gate.
    NotApplied,
    /// `load` threw.
    Failed(String),
    /// The viewer is gone.
    Gone,
}

// Rule 7: a backend message can carry the key, only its length is printed.
impl fmt::Debug for LoadOutcome {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            LoadOutcome::Applied => write!(f, "Applied"),
            LoadOutcome::NotApplied => write!(f, "NotApplied"),
            LoadOutcome::Failed(message) => write!(f, "Failed({} bytes)", message.len()),
            LoadOutcome::Gone => write!(f, "Gone"),
        }
    }
}

struct RenameState {
    dialog: Entity<RenameDialog>,
    initial_name: String,
    initial_raw: RawKey,
    _subscription: Subscription,
}

// ---------------------------------------------------------------------------------------------------------
// The viewer
// ---------------------------------------------------------------------------------------------------------

pub struct RedisValueViewer {
    props: ValueViewerProps,
    backend: Rc<dyn RedisValueBackend>,
    clock: Rc<dyn Clock>,
    window: AnyWindowHandle,
    data: Option<Arc<RedisValue>>,
    /// `collectionItems`: the first page, then what `load_more` appended (Task 4 owns the appends).
    collection: CollectionItems,
    /// `streamEntries` (Task 7).
    stream_entries: Vec<RedisStreamEntry>,
    /// The decoded text a codec shows; copy value copies it instead of the raw value (Task 3).
    decoded_copy: Option<Arc<str>>,
    zset_desc: bool,
    load_gen: u64,
    /// The generation of the newest copy that formats off the UI thread; an older answer writes nothing.
    copy_gen: u64,
    /// The TTL a draft-held load brought while the kept value is still being cloned with it (see
    /// `keep_value_with_ttl`), with the load generation.
    ttl_hold: Option<(u64, i64)>,
    loading: bool,
    /// `refreshingValue`: a poll is in flight.
    refreshing: bool,
    auto_enabled: bool,
    auto_interval: u32,
    auto_gen: u64,
    countdown: i64,
    observed_at_ms: i64,
    tick_count: u32,
    /// The tab is shown (`pause`/`resume`, the twin of `onActivated`).
    tab_active: bool,
    /// The window is active (the twin of `visibilityState`).
    window_active: bool,
    countdown_task: Option<Task<()>>,
    auto_task: Option<Task<()>>,
    ttl_editor: Option<Entity<TtlEditor>>,
    ttl_subscription: Option<Subscription>,
    saving_ttl: bool,
    rename: Option<RenameState>,
    body: Option<Rc<dyn ValueBodyView>>,
    /// The kind the installed body was built for; a load of another kind drops it.
    body_kind: Option<ValueKind>,
    menu: Entity<ContextMenu<AutoRefreshChoice>>,
    menu_trigger: Rc<Cell<Bounds<Pixels>>>,
    _subscriptions: Vec<Subscription>,
}

impl RedisValueViewer {
    /// Starts the foreground load (`onMounted`, `void load()`): a failure of this first read shows nothing, as in
    /// Vue (the Refresh button reports its errors).
    pub fn new(
        props: ValueViewerProps,
        backend: Rc<dyn RedisValueBackend>,
        clock: Rc<dyn Clock>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let prefs = read_prefs(cx);
        let (auto_enabled, auto_interval) = (prefs.auto_refresh_enabled, prefs.auto_refresh_secs);
        let menu = cx.new(|_| {
            let mut menu = ContextMenu::<AutoRefreshChoice>::new();
            menu.set_min_width(160.);
            menu.set_align_end(true);
            menu
        });
        let subscriptions = vec![
            cx.subscribe(&menu, |this, _, event: &ContextMenuEvent<AutoRefreshChoice>, cx| {
                if let ContextMenuEvent::Activated(choice) = event {
                    match *choice {
                        AutoRefreshChoice::Off => this.disable_auto_refresh(cx),
                        AutoRefreshChoice::Every(seconds) => this.select_auto_refresh_interval(seconds, cx),
                    }
                }
            }),
            cx.observe_window_activation(window, |this, window, cx| {
                let active = window.is_window_active();
                this.set_window_active(active, cx);
            }),
        ];
        let now = clock.now_ms();
        let mut viewer = RedisValueViewer {
            props,
            backend,
            clock,
            window: window.window_handle(),
            data: None,
            collection: CollectionItems::None,
            stream_entries: Vec::new(),
            decoded_copy: None,
            zset_desc: false,
            load_gen: 0,
            copy_gen: 0,
            ttl_hold: None,
            loading: false,
            refreshing: false,
            auto_enabled,
            auto_interval,
            auto_gen: 0,
            countdown: 0,
            observed_at_ms: now,
            tick_count: 0,
            tab_active: true,
            // `observe_window_activation` fires on a change only: a viewer built in a background window starts idle.
            window_active: window.is_window_active(),
            countdown_task: None,
            auto_task: None,
            ttl_editor: None,
            ttl_subscription: None,
            saving_ttl: false,
            rename: None,
            body: None,
            body_kind: None,
            menu,
            menu_trigger: Rc::default(),
            _subscriptions: subscriptions,
        };
        viewer.spawn_load(LoadOptions::default(), false, cx);
        viewer
    }

    // ------------------------------------------------------------------------------------------ reads

    pub fn key(&self) -> &KeyRef {
        &self.props.key
    }

    pub fn key_raw(&self) -> &RawKey {
        &self.props.key.key_raw
    }

    pub fn kind(&self) -> ValueKind {
        match &self.data {
            Some(value) => kind_of(value),
            None => ValueKind::Loading,
        }
    }

    pub fn data(&self) -> Option<&Arc<RedisValue>> {
        self.data.as_ref()
    }

    pub fn is_loading(&self) -> bool {
        self.loading
    }

    pub fn backend(&self) -> &Rc<dyn RedisValueBackend> {
        &self.backend
    }

    pub fn clock(&self) -> &Rc<dyn Clock> {
        &self.clock
    }

    /// The handle of the window the viewer was built in (Tasks 3-7 build their body entities with it).
    pub fn window_handle(&self) -> AnyWindowHandle {
        self.window
    }

    pub fn collection(&self) -> &CollectionItems {
        &self.collection
    }

    pub fn stream_entries(&self) -> &[RedisStreamEntry] {
        &self.stream_entries
    }

    pub fn countdown(&self) -> i64 {
        self.countdown
    }

    /// How many countdown ticks decremented the countdown (a test seam for the injected clock).
    pub fn tick_count(&self) -> u32 {
        self.tick_count
    }

    pub fn auto_refresh_enabled(&self) -> bool {
        self.auto_enabled
    }

    pub fn auto_refresh_interval(&self) -> u32 {
        self.auto_interval
    }

    pub fn is_refreshing(&self) -> bool {
        self.refreshing
    }

    /// Whether the countdown and poll timers are armed.
    pub fn timers_running(&self) -> (bool, bool) {
        (self.countdown_task.is_some(), self.auto_task.is_some())
    }

    pub fn is_editing_ttl(&self) -> bool {
        self.ttl_editor.is_some()
    }

    pub fn is_saving_ttl(&self) -> bool {
        self.saving_ttl
    }

    pub fn ttl_editor(&self) -> Option<&Entity<TtlEditor>> {
        self.ttl_editor.as_ref()
    }

    pub fn rename_dialog(&self) -> Option<&Entity<RenameDialog>> {
        self.rename.as_ref().map(|state| &state.dialog)
    }

    pub fn menu(&self) -> &Entity<ContextMenu<AutoRefreshChoice>> {
        &self.menu
    }

    pub fn metadata(&self) -> Option<&KeyRecord> {
        self.props.metadata.as_ref()
    }

    /// `hasUnsavedRedisDraft` (rule 5): the body's drafts. The TTL editor is not a draft; the poll skips it by its
    /// own rule.
    pub fn has_unsaved_draft(&self, cx: &App) -> bool {
        self.body.as_ref().is_some_and(|body| body.has_draft(cx))
    }

    pub fn pause_inputs(&self, cx: &App) -> PauseInputs {
        self.body.as_ref().map(|body| body.pause_inputs(cx)).unwrap_or_default()
    }

    /// `isStringValueTruncated`.
    pub fn is_string_truncated(&self) -> bool {
        matches!(self.data.as_deref().map(|v| &v.data), Some(RedisValueData::String { truncated: true, .. }))
    }

    /// `metadataSizeLabel` (`RVV:642-653`).
    pub fn size_label(&self) -> String {
        if let Some(RedisValueData::String { total_bytes: Some(total), .. }) = self.data.as_deref().map(|v| &v.data) {
            return format_bytes(*total);
        }
        let Some(metadata) = &self.props.metadata else { return String::new() };
        if metadata.size == 0 {
            return String::new();
        }
        if &*metadata.key_type == "string" {
            format_bytes(metadata.size)
        } else {
            metadata.size.to_string()
        }
    }

    // ----------------------------------------------------------------------------------- body hooks

    /// The browser calls this after `key_loaded` refreshed the key record (the size badge reads it,
    /// `RVV:341-346`).
    pub fn set_metadata(&mut self, metadata: Option<KeyRecord>, cx: &mut Context<Self>) {
        self.props.metadata = metadata;
        cx.notify();
    }

    /// Task 6: the zset sort direction `load` fetches the first page with (`zsetSortDir`).
    pub fn set_zset_sort_desc(&mut self, desc: bool) {
        self.zset_desc = desc;
    }

    /// Task 4: the rows the collection body shows now (`collectionItems`).
    pub fn set_collection_items(&mut self, items: CollectionItems, cx: &mut Context<Self>) {
        self.collection = items;
        cx.notify();
    }

    /// Task 7: the entries the stream body shows now (`streamEntries`).
    pub fn set_stream_entries(&mut self, entries: Vec<RedisStreamEntry>, cx: &mut Context<Self>) {
        self.stream_entries = entries;
        cx.notify();
    }

    /// Task 3: the text a codec shows, copied by copy value instead of the raw value (`stringDecodedText`).
    pub fn set_decoded_copy_text(&mut self, text: Option<Arc<str>>) {
        self.decoded_copy = text;
    }

    /// Tasks 3-7 build their body here, per kind, when a value is applied. Task 1 has none: the shell draws the
    /// unknown kind itself and a placeholder for the rest.
    fn ensure_body(&mut self, value: &Arc<RedisValue>, cx: &mut Context<Self>) {
        let kind = kind_of(value);
        // The key now holds another type: the old body is gone.
        if self.body_kind.is_some() && self.body_kind != Some(kind) {
            self.body = None;
            self.body_kind = None;
        }
        // A body built from this very value needs no `on_loaded`.
        let mut fresh = false;
        match kind {
            ValueKind::String
            | ValueKind::Json
            | ValueKind::List
            | ValueKind::Set
            | ValueKind::Hash
            | ValueKind::Zset
            | ValueKind::Stream => {
                if self.body_kind != Some(kind) {
                    let built = self.build_value_body(kind, value, cx);
                    match built {
                        Some(body) => {
                            self.body = Some(body);
                            self.body_kind = Some(kind);
                            fresh = true;
                        }
                        // The window is busy (its update is in progress): retry once it is free.
                        None => {
                            let (weak, value) = (cx.weak_entity(), value.clone());
                            cx.defer(move |cx| {
                                let _ = weak.update(cx, |viewer, cx| {
                                    viewer.ensure_body(&value, cx);
                                    cx.notify();
                                });
                            });
                        }
                    }
                }
            }
            ValueKind::Unknown | ValueKind::Loading => {
                self.body = None;
                self.body_kind = None;
            }
        }
        if !fresh {
            if let Some(body) = self.body.clone() {
                body.on_loaded(value, cx);
            }
        }
    }

    /// Builds the String or ReJSON body (Task 3). It needs a `Window`, which a load's continuation does not have:
    /// the viewer's own window handle supplies it. `None` when that window is mid-update.
    fn build_value_body(
        &mut self,
        kind: ValueKind,
        value: &Arc<RedisValue>,
        cx: &mut Context<Self>,
    ) -> Option<Rc<dyn ValueBodyView>> {
        let (viewer, backend, key, handle) =
            (cx.weak_entity(), self.backend.clone(), self.props.key.clone(), self.window);
        let value = value.clone();
        handle
            .update(&mut *cx, move |_, window, cx| match kind {
                ValueKind::Json => Some(JsonBody::build(viewer, backend, key, &value, window, cx)),
                ValueKind::List | ValueKind::Set | ValueKind::Hash | ValueKind::Zset => {
                    CollectionBody::build(viewer, backend, key, &value, window, cx)
                }
                ValueKind::Stream => Some(StreamBody::build(viewer, backend, key, &value, window, cx)),
                _ => Some(StringBody::build(viewer, backend, key, &value, window, cx)),
            })
            .ok()
            .flatten()
    }

    /// Tasks 3-7 install the body entity they built for the current value. A body installed by hand counts as the
    /// body of the kind on screen, so a later load of that kind reuses it.
    pub fn set_body(&mut self, body: Option<Rc<dyn ValueBodyView>>, cx: &mut Context<Self>) {
        self.body_kind = body.as_ref().and(self.data.as_deref().map(kind_of));
        self.body = body;
        cx.notify();
    }

    /// The installed body's view (a test seam: `downcast::<StringPane>()` reaches the pane).
    pub fn body_view(&self) -> Option<AnyView> {
        self.body.as_ref().map(|body| body.view())
    }

    /// A foreground load a body awaits (a Save reloads and keeps its saving state until the value lands).
    pub async fn reload_foreground(this: &WeakEntity<Self>, cx: &mut AsyncApp) -> LoadOutcome {
        Self::run_load(this, cx, LoadOptions::default(), None).await
    }

    /// A foreground load with explicit options (a zset sort reloads with `notifyParent: false`, `RVV:430-440`).
    pub async fn reload_with(this: &WeakEntity<Self>, cx: &mut AsyncApp, options: LoadOptions) -> LoadOutcome {
        Self::run_load(this, cx, options, None).await
    }

    // ----------------------------------------------------------------------------------------- toast

    fn toast(&mut self, text: impl Into<SharedString>, ms: u64, cx: &mut Context<Self>) {
        cx.emit(ValueViewerEvent::Toast(text.into(), ms));
    }

    // ------------------------------------------------------------------------------------------ load

    /// `load(options)`'s start: a new generation, and `loading` for a foreground read. The returned future reads
    /// the value; a descending zset takes its first page from `load_more` (`RVV:1507-1521`).
    fn begin_load(
        &mut self,
        options: LoadOptions,
        cx: &mut Context<Self>,
    ) -> (u64, LocalBoxFuture<'static, Result<RedisValue, String>>) {
        self.load_gen += 1;
        if !options.background {
            self.loading = true;
            cx.notify();
        }
        let (backend, key, desc) = (self.backend.clone(), self.props.key.clone(), self.zset_desc);
        let future: LocalBoxFuture<'static, Result<RedisValue, String>> = Box::pin(async move {
            let mut value = backend.get_value(key.clone()).await?;
            if desc && matches!(value.data, RedisValueData::Zset { .. }) {
                let page = backend
                    .load_more(LoadMore {
                        key,
                        key_type: "zset".into(),
                        cursor: 0,
                        count: ZSET_DESC_PAGE,
                        filter: None,
                        sort_direction: Some("desc".into()),
                    })
                    .await?;
                if let (
                    RedisCollectionPage::Zset { items: page_items, scan_cursor: cursor },
                    RedisValueData::Zset { items, scan_cursor, .. },
                ) = (page, &mut value.data)
                {
                    *items = page_items;
                    *scan_cursor = cursor;
                }
            }
            Ok(value)
        });
        (self.load_gen, future)
    }

    /// The end of `load(options)` for the answer of generation `generation`. `poll_gen` is the auto-refresh
    /// generation of a poll (`shouldApply`, `RVV:344-346`).
    fn finish_load(
        &mut self,
        generation: u64,
        options: LoadOptions,
        poll_gen: Option<u64>,
        result: Result<RedisValue, String>,
        cx: &mut Context<Self>,
    ) -> LoadOutcome {
        if generation != self.load_gen {
            return LoadOutcome::NotApplied;
        }
        let outcome = match result {
            Err(message) => LoadOutcome::Failed(message),
            Ok(value) => self.apply_value(value, options, poll_gen, cx),
        };
        if !options.background {
            self.loading = false;
            if self.data.is_some() {
                self.start_refresh_timers(cx);
            }
        }
        cx.notify();
        outcome
    }

    fn apply_value(
        &mut self,
        value: RedisValue,
        options: LoadOptions,
        poll_gen: Option<u64>,
        cx: &mut Context<Self>,
    ) -> LoadOutcome {
        if let Some(poll) = poll_gen {
            if poll != self.auto_gen
                || self.has_unsaved_draft(cx)
                || should_pause_auto_refresh(&self.pause_inputs(cx))
                || !self.auto_enabled
                || !self.can_run()
            {
                return LoadOutcome::NotApplied;
            }
        }
        // `none`: the key expired between refreshes (`RVV:1520-1534`).
        if value.redis_type == "none" {
            if options.background && options.preserve_draft && self.has_unsaved_draft(cx) {
                return LoadOutcome::NotApplied;
            }
            self.data = None;
            self.collection = CollectionItems::None;
            self.stream_entries.clear();
            self.body = None;
            self.body_kind = None;
            self.stop_refresh_timers();
            cx.emit(ValueViewerEvent::Deleted(self.props.key.key_raw.clone()));
            return LoadOutcome::Applied;
        }
        if options.preserve_draft && self.has_unsaved_draft(cx) {
            if self.data.is_some() {
                self.keep_value_with_ttl(value, options.notify_parent, cx);
            }
            return LoadOutcome::NotApplied;
        }
        let value = Arc::new(value);
        self.ttl_hold = None;
        self.data = Some(value.clone());
        self.sync_countdown(value.ttl);
        self.decoded_copy = None;
        self.collection = CollectionItems::from_value(&value);
        self.stream_entries = match &value.data {
            RedisValueData::Stream { entries, .. } => entries.clone(),
            _ => Vec::new(),
        };
        if options.notify_parent {
            cx.emit(ValueViewerEvent::Loaded(value.clone()));
        }
        self.ensure_body(&value, cx);
        LoadOutcome::Applied
    }

    /// A load held back by a draft keeps the value on screen and takes only the new TTL (`RVV:1535-1544`). The
    /// countdown follows at once. An unshared value is edited in place; a shared one is cloned with the new TTL, and
    /// the held-back value dropped, on the background executor (rule 3: either can be tens of MiB) under the load
    /// generation, and lands only while it is still the value on screen. Until then the countdown reads the new TTL
    /// from `ttl_hold`.
    fn keep_value_with_ttl(&mut self, held_back: RedisValue, notify: bool, cx: &mut Context<Self>) {
        let ttl = held_back.ttl;
        self.sync_countdown(ttl);
        let in_place = self.data.as_mut().and_then(Arc::get_mut).map(|data| data.ttl = ttl).is_some();
        if in_place {
            cx.background_executor().spawn(async move { drop(held_back) }).detach();
            if let (true, Some(data)) = (notify, self.data.clone()) {
                cx.emit(ValueViewerEvent::Loaded(data));
            }
            return;
        }
        let Some(current) = self.data.clone() else { return };
        let generation = self.load_gen;
        self.ttl_hold = Some((generation, ttl));
        let before = current.clone();
        cx.spawn(async move |this, cx| {
            let preserved = cx
                .background_executor()
                .spawn(async move {
                    let preserved = Arc::new(RedisValue { ttl, ..(*current).clone() });
                    drop(held_back);
                    preserved
                })
                .await;
            let _ = this.update(cx, |viewer, cx| {
                if viewer.ttl_hold.is_some_and(|(held, _)| held == generation) {
                    viewer.ttl_hold = None;
                }
                let still_current = viewer.data.as_ref().is_some_and(|data| Arc::ptr_eq(data, &before));
                if viewer.load_gen != generation || !still_current {
                    return;
                }
                viewer.data = Some(preserved.clone());
                viewer.update_countdown();
                if notify {
                    cx.emit(ValueViewerEvent::Loaded(preserved));
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// `load(options)` as one awaitable: begin, read, finish.
    async fn run_load(
        this: &WeakEntity<Self>,
        cx: &mut AsyncApp,
        options: LoadOptions,
        poll_gen: Option<u64>,
    ) -> LoadOutcome {
        let Ok((generation, read)) = this.update(cx, |viewer, cx| viewer.begin_load(options, cx)) else {
            return LoadOutcome::Gone;
        };
        let result = read.await;
        this.update(cx, |viewer, cx| viewer.finish_load(generation, options, poll_gen, result, cx))
            .unwrap_or(LoadOutcome::Gone)
    }

    /// A load nobody awaits: `report` toasts a failure (the Refresh button), else it is silent (`onMounted`).
    fn spawn_load(&mut self, options: LoadOptions, report: bool, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            let outcome = Self::run_load(&this, cx, options, None).await;
            if let (LoadOutcome::Failed(message), true) = (outcome, report) {
                let _ = this.update(cx, |viewer, cx| viewer.toast(message, ERROR_TOAST_MS, cx));
            }
        })
        .detach();
    }

    /// The Refresh button (`refreshValueAndStreamGroups`): a foreground load; the error toasts. Vue disables the
    /// button while loading, polling or a draft exists (`:disabled="loading || refreshingValue ||
    /// hasUnsavedRedisDraft"`, `RVV:2744`) and asks nothing, so a call in that state does nothing.
    pub fn reload(&mut self, options: LoadOptions, _window: &mut Window, cx: &mut Context<Self>) {
        if !options.background && !self.can_refresh(cx) {
            return;
        }
        self.spawn_load(options, true, cx);
    }

    /// The Refresh button's enabled state (`:disabled="loading || refreshingValue || hasUnsavedRedisDraft"`).
    pub fn can_refresh(&self, cx: &App) -> bool {
        !(self.loading || self.refreshing || self.has_unsaved_draft(cx))
    }

    /// The TTL badge (`RVV:2776-2787`): `TTL: {formatTtl(displayTtl)}` while the key expires, `redis.noExpiry` for
    /// -1, none for anything else.
    pub fn ttl_badge_text(&self, cx: &App) -> Option<String> {
        let data = self.data.as_ref()?;
        if data.ttl > 0 {
            let tr = |key: &str, n: i64| tn(cx, key, n, &[]).to_string();
            let shown = crate::redis::keylist::ttl::format_ttl(display_ttl(self.countdown, data.ttl), &tr);
            Some(format!("TTL: {}", shown.unwrap_or_default()))
        } else if data.ttl == -1 {
            Some(t(cx, "redis.noExpiry").to_string())
        } else {
            None
        }
    }

    // ----------------------------------------------------------------------------------------- timers

    fn can_run(&self) -> bool {
        self.tab_active && self.window_active
    }

    /// `syncCountdownTtl`.
    fn sync_countdown(&mut self, server_ttl: i64) {
        self.countdown = server_ttl;
        self.observed_at_ms = self.clock.now_ms();
    }

    /// `updateCountdownTtl`.
    fn update_countdown(&mut self) {
        if let Some(data) = &self.data {
            let ttl = self.ttl_hold.map_or(data.ttl, |(_, ttl)| ttl);
            self.countdown = ttl_countdown_value(ttl, self.observed_at_ms, self.clock.now_ms());
        }
    }

    /// `startRefreshTimers`.
    fn start_refresh_timers(&mut self, cx: &mut Context<Self>) {
        self.start_countdown(cx);
        self.start_auto_refresh(cx);
    }

    /// `stopRefreshTimers`.
    fn stop_refresh_timers(&mut self) {
        self.stop_auto_refresh();
        self.stop_countdown();
    }

    fn start_countdown(&mut self, cx: &mut Context<Self>) {
        self.stop_countdown();
        if self.data.is_none() || !self.can_run() {
            return;
        }
        self.update_countdown();
        self.countdown_task = Some(cx.spawn(async move |this, cx| loop {
            cx.background_executor().timer(Duration::from_secs(1)).await;
            if this.update(cx, |viewer, cx| viewer.countdown_tick(cx)).is_err() {
                break;
            }
        }));
    }

    fn stop_countdown(&mut self) {
        self.countdown_task = None;
    }

    /// One second of the countdown (`computeTtlCountdownTick`).
    fn countdown_tick(&mut self, cx: &mut Context<Self>) {
        if ttl_countdown_tick(self.countdown) == TickAction::Decrement {
            self.tick_count += 1;
            self.update_countdown();
            cx.notify();
        }
    }

    fn start_auto_refresh(&mut self, cx: &mut Context<Self>) {
        self.stop_auto_refresh();
        if !self.auto_enabled || self.data.is_none() || !self.can_run() {
            return;
        }
        let period = Duration::from_secs(u64::from(self.auto_interval));
        self.auto_task = Some(cx.spawn(async move |this, cx| loop {
            cx.background_executor().timer(period).await;
            if this.update(cx, |viewer, cx| viewer.poll(cx)).is_err() {
                break;
            }
        }));
    }

    /// `stopAutoRefresh`: a poll in flight is invalidated.
    fn stop_auto_refresh(&mut self) {
        self.auto_gen += 1;
        self.refreshing = false;
        self.auto_task = None;
    }

    /// `refreshAutoValue` (`RVV:333-366`): one background poll, never overlapping.
    fn poll(&mut self, cx: &mut Context<Self>) {
        if self.refreshing
            || self.loading
            || self.ttl_editor.is_some()
            || self.saving_ttl
            || self.has_unsaved_draft(cx)
            || should_pause_auto_refresh(&self.pause_inputs(cx))
            || !self.auto_enabled
            || self.data.is_none()
            || !self.can_run()
        {
            return;
        }
        self.auto_gen += 1;
        let poll_gen = self.auto_gen;
        self.refreshing = true;
        let options = LoadOptions { background: true, preserve_draft: true, ..LoadOptions::default() };
        cx.spawn(async move |this, cx| {
            let outcome = Self::run_load(&this, cx, options, Some(poll_gen)).await;
            let _ = this.update(cx, |viewer, cx| viewer.finish_poll(poll_gen, outcome, cx));
        })
        .detach();
    }

    fn finish_poll(&mut self, poll_gen: u64, outcome: LoadOutcome, cx: &mut Context<Self>) {
        if poll_gen != self.auto_gen {
            return;
        }
        self.refreshing = false;
        if let LoadOutcome::Failed(_) = outcome {
            // A failed background read must not retry in a tight loop; the stored switch stays as the user left it
            // (`RVV:354-362`), only the in-memory one turns off.
            self.stop_auto_refresh();
            self.auto_enabled = false;
        }
        cx.notify();
    }

    /// `onDeactivated`: the tab is hidden (P5.2 R5).
    pub fn pause(&mut self, cx: &mut Context<Self>) {
        self.tab_active = false;
        self.stop_refresh_timers();
        cx.notify();
    }

    /// `onActivated`.
    pub fn resume(&mut self, cx: &mut Context<Self>) {
        self.tab_active = true;
        if self.data.is_some() {
            self.start_refresh_timers(cx);
        }
        cx.notify();
    }

    /// The window left or entered the foreground (the twin of `handleDocumentVisibilityChange`). Also the seam the
    /// tests use.
    pub fn set_window_active(&mut self, active: bool, cx: &mut Context<Self>) {
        if self.window_active == active {
            return;
        }
        self.window_active = active;
        if active {
            if self.data.is_some() {
                self.start_refresh_timers(cx);
            }
        } else {
            self.stop_refresh_timers();
        }
        cx.notify();
    }

    /// `disableAutoRefresh`.
    pub fn disable_auto_refresh(&mut self, cx: &mut Context<Self>) {
        self.auto_enabled = false;
        update_store(cx, |store| remember_auto_refresh_enabled(store, false));
        self.stop_auto_refresh();
        cx.notify();
    }

    /// `selectAutoRefreshInterval`.
    pub fn select_auto_refresh_interval(&mut self, seconds: u32, cx: &mut Context<Self>) {
        self.auto_interval = seconds;
        update_store(cx, |store| remember_auto_refresh_interval(store, seconds));
        if !self.auto_enabled {
            self.auto_enabled = true;
            update_store(cx, |store| remember_auto_refresh_enabled(store, true));
        }
        self.start_auto_refresh(cx);
        cx.notify();
    }

    /// Mod+F (`focusSearch`, `RVV:2622-2626`): the body's find, when its surface is active or its bar is open.
    /// False declines, and the key search takes the shortcut.
    pub fn focus_find(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        match self.body.clone() {
            Some(body) => body.focus_find(window, cx),
            None => false,
        }
    }

    // ------------------------------------------------------------------------------------- TTL editor

    /// `currentEditableTtl`.
    fn current_editable_ttl(&self) -> i64 {
        match &self.data {
            Some(data) => ttl_for_expiry_edit(self.countdown, data.ttl),
            None => -1,
        }
    }

    /// `startEditTtl`.
    pub fn start_edit_ttl(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.data.is_none() || self.saving_ttl || self.ttl_editor.is_some() {
            return;
        }
        let ttl = self.current_editable_ttl();
        let editor = cx.new(|cx| TtlEditor::new(ttl, window, cx));
        let subscription =
            cx.subscribe_in(&editor, window, |this, editor, event: &TtlEditorEvent, window, cx| match event {
                TtlEditorEvent::Save => this.save_ttl(window, cx),
                TtlEditorEvent::Cancel => this.cancel_edit_ttl(cx),
                TtlEditorEvent::ModeChanged { from, to } => {
                    // Convert the live TTL at the moment of switching, not the stale fetched value (`RVV:2340-2347`).
                    if *to == ExpiryMode::At && *from != ExpiryMode::At {
                        let ttl = this.current_editable_ttl();
                        if ttl > 0 {
                            let at = expire_at_for(this.clock.now_ms(), ttl);
                            editor.update(cx, |editor, cx| editor.set_expire_at(at, cx));
                        }
                    }
                }
            });
        editor.update(cx, |editor, cx| editor.focus(window, cx));
        self.ttl_editor = Some(editor);
        self.ttl_subscription = Some(subscription);
        cx.notify();
    }

    /// `cancelEditTtl`: ignored while saving.
    pub fn cancel_edit_ttl(&mut self, cx: &mut Context<Self>) {
        if self.saving_ttl {
            return;
        }
        self.close_ttl_editor(cx);
    }

    fn close_ttl_editor(&mut self, cx: &mut Context<Self>) {
        self.ttl_editor = None;
        self.ttl_subscription = None;
        cx.notify();
    }

    /// `saveTtl` (`RVV:2352-2380`): validate, apply the policy, reload. A second Save while saving is ignored.
    pub fn save_ttl(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        if self.saving_ttl {
            return;
        }
        let Some(editor) = self.ttl_editor.clone() else { return };
        let policy = match editor.read(cx).validate(self.clock.now_ms()) {
            Ok(policy) => policy,
            Err(reason) => {
                let message = t(cx, invalid_message_key(reason));
                self.toast(message, UNAVAILABLE_TOAST_MS, cx);
                return;
            }
        };
        self.saving_ttl = true;
        editor.update(cx, |editor, cx| editor.set_saving(true, cx));
        let (backend, key) = (self.backend.clone(), self.props.key.clone());
        cx.spawn(async move |this, cx| {
            let applied = apply_expiry(&*backend, &key, &policy).await;
            match applied {
                Err(error) => {
                    // The expiry command may have raced with a deletion or succeeded before a transport error.
                    let _ = Self::refresh_ttl_state(&this, cx, Some(&error)).await;
                    let _ = this.update(cx, |viewer, cx| {
                        viewer.toast(error, ERROR_TOAST_MS, cx);
                        viewer.finish_ttl_save(cx);
                    });
                }
                Ok(()) => {
                    let _ = this.update(cx, |viewer, cx| viewer.close_ttl_editor_after_save(cx));
                    let refresh_error = Self::refresh_ttl_state(&this, cx, None).await;
                    let _ = this.update(cx, |viewer, cx| {
                        if let Some(error) = refresh_error {
                            viewer.toast(error, ERROR_TOAST_MS, cx);
                        }
                        viewer.finish_ttl_save(cx);
                    });
                }
            }
        })
        .detach();
    }

    fn close_ttl_editor_after_save(&mut self, cx: &mut Context<Self>) {
        self.ttl_editor = None;
        self.ttl_subscription = None;
        cx.notify();
    }

    fn finish_ttl_save(&mut self, cx: &mut Context<Self>) {
        self.saving_ttl = false;
        if let Some(editor) = &self.ttl_editor {
            editor.update(cx, |editor, cx| editor.set_saving(false, cx));
        }
        cx.notify();
    }

    /// `refreshTtlState` (`RVV:2292-2315`): a foreground reload that keeps the draft. RedisJSON can lose a key
    /// between TYPE and JSON.GET, so a "key no longer exists" failure (or one signalled by the expiry call) is
    /// retried once, and `Deleted` is emitted only if the retry confirms it. `None` = settled.
    async fn refresh_ttl_state(this: &WeakEntity<Self>, cx: &mut AsyncApp, signal: Option<&str>) -> Option<String> {
        let options = LoadOptions { preserve_draft: true, ..LoadOptions::default() };
        match Self::run_load(this, cx, options, None).await {
            LoadOutcome::Failed(error) => {
                if !signal.is_some_and(is_missing_key_error) && !is_missing_key_error(&error) {
                    return Some(error);
                }
                match Self::run_load(this, cx, options, None).await {
                    LoadOutcome::Failed(retry) => {
                        if is_missing_key_error(&retry) {
                            let _ = this.update(cx, |viewer, cx| {
                                cx.emit(ValueViewerEvent::Deleted(viewer.props.key.key_raw.clone()));
                            });
                            None
                        } else {
                            Some(retry)
                        }
                    }
                    _ => None,
                }
            }
            _ => None,
        }
    }

    // ------------------------------------------------------------------------------------ the actions

    /// `requestDeleteKey`: the danger confirm, then `delete_key`, then `Deleted` (`RVV:1678-1686`).
    pub fn request_delete(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let key_text = sanitize_display_text(&self.props.key_display);
        let mut spec = DangerConfirm::new("");
        spec.message = Some(t(cx, "dangerDialog.deleteMessage"));
        spec.details = Some(t_args(cx, "dangerDialog.redisKeyDetails", &[("key", &key_text)]).to_string());
        spec.confirm_label = Some(t(cx, "dangerDialog.deleteConfirm"));
        spec.show_suppress = false;
        let mut ticket = open_danger_dialog(spec, window, cx);
        cx.spawn(async move |this, cx| {
            loop {
                match ticket.next().await {
                    Some(DangerConfirmEvent::Confirmed { .. }) => break,
                    None | Some(DangerConfirmEvent::Cancelled) => return,
                    Some(_) => {}
                }
            }
            let Ok(delete) = this.update(cx, |viewer, _| viewer.backend.delete_key(viewer.props.key.clone())) else {
                return;
            };
            let result = delete.await;
            let _ = this.update(cx, |viewer, cx| match result {
                Ok(()) => cx.emit(ValueViewerEvent::Deleted(viewer.props.key.key_raw.clone())),
                Err(message) => viewer.toast(message, ERROR_TOAST_MS, cx),
            });
        })
        .detach();
    }

    /// `requestHashDel`, `requestSetRemove`, `requestListRemove` and `confirmDelete` (`RVV:2258-2275`, `:2515-2531`):
    /// the same danger confirm as the key delete with the member `details`; `write` runs only after Confirm, then
    /// the foreground `load()` (`:2467-2470`). A failed write toasts its message (Vue lets it reject).
    pub fn request_member_delete(
        &mut self,
        details_key: &'static str,
        details_args: Vec<(&'static str, String)>,
        write: impl FnOnce(&Rc<dyn RedisValueBackend>, &KeyRef) -> super::backend::Fut<()> + 'static,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // `{key}` is the formatted key; the caller adds `{field}`, `{index}` or `{member}` (already formatted).
        let key_text = sanitize_display_text(&self.props.key_display);
        let mut args: Vec<(&str, &str)> = vec![("key", &key_text)];
        args.extend(details_args.iter().map(|(name, value)| (*name, value.as_str())));
        let mut spec = DangerConfirm::new("");
        spec.message = Some(t(cx, "dangerDialog.deleteMessage"));
        spec.details = Some(t_args(cx, details_key, &args).to_string());
        spec.confirm_label = Some(t(cx, "dangerDialog.deleteConfirm"));
        spec.show_suppress = false;
        let mut ticket = open_danger_dialog(spec, window, cx);
        cx.spawn(async move |this, cx| {
            loop {
                match ticket.next().await {
                    Some(DangerConfirmEvent::Confirmed { .. }) => break,
                    None | Some(DangerConfirmEvent::Cancelled) => return,
                    Some(_) => {}
                }
            }
            let Ok(delete) = this.update(cx, |viewer, _| write(&viewer.backend, &viewer.props.key)) else {
                return;
            };
            match delete.await {
                Ok(()) => {
                    let _ = Self::reload_foreground(&this, cx).await;
                }
                Err(message) => {
                    let _ = this.update(cx, |viewer, cx| viewer.toast(message, ERROR_TOAST_MS, cx));
                }
            }
        })
        .detach();
    }

    /// `openRenameKeyDialog`.
    pub fn open_rename(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(data) = self.data.clone() else { return };
        if self.rename.is_some() {
            return;
        }
        // Display text escapes backslashes and binary bytes. Prefer the original UTF-8 text when available so
        // confirming an unchanged name is a true no-op.
        let initial_name = key_raw_to_text(&self.props.key.key_raw).unwrap_or_else(|| data.key_display.clone());
        let Some(dialog) = open_rename_dialog(&initial_name, window, cx) else { return };
        let subscription =
            cx.subscribe_in(&dialog, window, |this, dialog, event: &RenameDialogEvent, window, cx| match event {
                RenameDialogEvent::Submit(name) => this.submit_rename(name.clone(), dialog.clone(), window, cx),
                RenameDialogEvent::Closed => this.rename = None,
            });
        self.rename = Some(RenameState {
            dialog,
            initial_name,
            initial_raw: self.props.key.key_raw.clone(),
            _subscription: subscription,
        });
    }

    /// `renameKey` (`RVV:1704-1731`).
    fn submit_rename(
        &mut self,
        name: String,
        dialog: Entity<RenameDialog>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(state) = &self.rename else { return };
        let decision = evaluate_rename(&name, &state.initial_name, &state.initial_raw, &self.props.key.key_raw);
        let new_raw = match decision {
            RenameDecision::Required => {
                let message = t(cx, "redis.renameKeyNameRequired").to_string();
                dialog.update(cx, |dialog, cx| dialog.set_error(message, cx));
                return;
            }
            RenameDecision::Unchanged => {
                dialog.update(cx, |dialog, cx| dialog.close(window, cx));
                return;
            }
            RenameDecision::Rename(new_raw) => new_raw,
        };
        dialog.update(cx, |dialog, cx| dialog.set_saving(true, cx));
        let old_raw = self.props.key.key_raw.clone();
        let old_display = self.props.key_display.to_string();
        let rename = self.backend.rename_key(self.props.key.clone(), new_raw.clone());
        cx.spawn_in(window, async move |this, cx| {
            let result = rename.await;
            let _ = this.update_in(cx, |viewer, window, cx| match result {
                Ok(()) => {
                    let message =
                        t_args(cx, "redis.renameKeySuccess", &[("oldName", &old_display), ("newName", &name)]);
                    viewer.toast(message, RENAMED_TOAST_MS, cx);
                    dialog.update(cx, |dialog, cx| dialog.close(window, cx));
                    cx.emit(ValueViewerEvent::Renamed {
                        old: old_raw,
                        new: new_raw,
                        new_display: Arc::from(key_text_to_display(&name).as_str()),
                    });
                }
                Err(message) => dialog.update(cx, |dialog, cx| dialog.set_error(message, cx)),
            });
        })
        .detach();
    }

    /// The rows on screen: a collection body's own (searched, paged), else the first page.
    fn shown_collection(&self, cx: &App) -> CollectionItems {
        self.body.as_ref().and_then(|body| body.collection_items(cx)).unwrap_or_else(|| self.collection.clone())
    }

    fn copy_to_clipboard(&mut self, text: String, done_key: &str, done_ms: u64, cx: &mut Context<Self>) {
        // `copyToClipboard` cannot fail here; the failure toast (`grid.copyFailed`) stays for a clipboard backend
        // that reports one.
        cx.write_to_clipboard(ClipboardItem::new_string(text));
        let message = t(cx, done_key);
        self.toast(message, done_ms, cx);
    }

    /// `copyValue` (`RVV:1732-1750`). A value over 256,000 characters is formatted on the background executor
    /// under `copy_gen` (rule 3); only the clipboard write and the toast come back to the UI thread.
    pub fn copy_value(&mut self, cx: &mut Context<Self>) {
        let Some(data) = self.data.clone() else { return };
        if self.is_string_truncated() {
            let message = t(cx, "redis.largeStringPreviewActionUnavailable");
            self.toast(message, UNAVAILABLE_TOAST_MS, cx);
            return;
        }
        // Copy the decoded text while a codec is decoding the string value.
        if let Some(decoded) = &self.decoded_copy {
            let text = decoded.to_string();
            self.copy_to_clipboard(text, "redis.copied", COPIED_TOAST_MS, cx);
            return;
        }
        let (items, stream) = (self.shown_collection(cx), self.stream_entries.clone());
        if copy_payload_len(&data, &items, &stream) <= COPY_BACKGROUND_MIN {
            let text = value_copy_text(&data, &items, &stream);
            self.copy_to_clipboard(text, "redis.copied", COPIED_TOAST_MS, cx);
            return;
        }
        self.copy_gen += 1;
        let generation = self.copy_gen;
        cx.spawn(async move |this, cx| {
            let text = cx.background_executor().spawn(async move { value_copy_text(&data, &items, &stream) }).await;
            let _ = this.update(cx, |viewer, cx| {
                if viewer.copy_gen == generation {
                    viewer.copy_to_clipboard(text, "redis.copied", COPIED_TOAST_MS, cx);
                }
            });
        })
        .detach();
    }

    /// `copyInsertStatement` (`RVV:1848-1865`), off the UI thread above 256,000 characters like [`Self::copy_value`].
    pub fn copy_insert_statement(&mut self, cx: &mut Context<Self>) {
        let Some(data) = self.data.clone() else { return };
        if self.is_string_truncated() {
            let message = t(cx, "redis.largeStringPreviewActionUnavailable");
            self.toast(message, UNAVAILABLE_TOAST_MS, cx);
            return;
        }
        let (items, stream) = (self.shown_collection(cx), self.stream_entries.clone());
        if copy_payload_len(&data, &items, &stream) <= COPY_BACKGROUND_MIN {
            let statement = insert_statements(&data, &items, &stream);
            self.finish_copy_insert(statement, cx);
            return;
        }
        self.copy_gen += 1;
        let generation = self.copy_gen;
        cx.spawn(async move |this, cx| {
            let statement =
                cx.background_executor().spawn(async move { insert_statements(&data, &items, &stream) }).await;
            let _ = this.update(cx, |viewer, cx| {
                if viewer.copy_gen == generation {
                    viewer.finish_copy_insert(statement, cx);
                }
            });
        })
        .detach();
    }

    fn finish_copy_insert(&mut self, statement: Option<String>, cx: &mut Context<Self>) {
        match statement {
            Some(statement) if !statement.is_empty() => {
                self.copy_to_clipboard(statement, "redis.copyInsertStatement", COPIED_TOAST_MS, cx)
            }
            _ => {
                let message = t(cx, "redis.copyInsertStatementBinary");
                self.toast(message, BINARY_INSERT_TOAST_MS, cx);
            }
        }
    }

    /// The failure toast of a copy (`grid.copyFailed {message}`, 5000 ms), for a clipboard that reports one.
    pub fn copy_failed(&mut self, message: &str, cx: &mut Context<Self>) {
        let text = t_args(cx, "grid.copyFailed", &[("message", message)]);
        self.toast(text, FAILED_COPY_TOAST_MS, cx);
    }

    fn open_auto_refresh_menu(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let bounds = self.menu_trigger.get();
        let position = gpui_kit::point(bounds.right(), bounds.bottom());
        let mut label = MenuItem::new(t(cx, "redis.autoRefresh"));
        label.disabled = true;
        let mut off = MenuItem::new(t(cx, "serverDashboard.off"));
        off.checked = !self.auto_enabled;
        off.action = Some(AutoRefreshChoice::Off);
        let mut items = vec![label, MenuItem::separator(), off];
        for seconds in AUTO_REFRESH_INTERVAL_OPTIONS {
            let mut item = MenuItem::new(format!("{seconds}s"));
            item.checked = self.auto_enabled && self.auto_interval == seconds;
            item.action = Some(AutoRefreshChoice::Every(seconds));
            items.push(item);
        }
        self.menu.update(cx, |menu, cx| menu.open(position, items, window, cx));
    }
}

// ---------------------------------------------------------------------------------------------------------
// View
// ---------------------------------------------------------------------------------------------------------

fn badge(id: &'static str, text: String, secondary: bool, theme: &DbxTheme) -> gpui_kit::Stateful<gpui_kit::Div> {
    let base = div()
        .id(id)
        .debug_selector(move || id.into())
        .flex_none()
        .h(ds(20.))
        .px(ds(8.))
        .flex()
        .items_center()
        .rounded(ds(6.))
        .text_size(ds(12.))
        .line_height(ds(16.))
        .child(text);
    if secondary {
        base.bg(theme.secondary).text_color(theme.secondary_foreground)
    } else {
        base.border_1().border_color(theme.border).text_color(theme.muted_foreground)
    }
}

impl Render for RedisValueViewer {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = DbxTheme::get(cx);
        let root = v_flex()
            .id("redis-value-viewer")
            .debug_selector(|| "redis-value-viewer".into())
            .relative()
            .size_full()
            .overflow_hidden()
            .bg(theme.background)
            .text_color(theme.foreground)
            // `handleValueViewerPointerDown` (`RVV:2628-2631`): a pointer-down anywhere in the viewer, header
            // included, makes Mod+F find in the value.
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _: &MouseDownEvent, _, cx| {
                    if let Some(body) = this.body.clone() {
                        body.set_surface_active(cx);
                    }
                }),
            )
            .child(self.menu.clone());
        if self.loading {
            return root.child(
                div()
                    .id("redis-value-loading")
                    .debug_selector(|| "redis-value-loading".into())
                    .flex_1()
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_color(theme.muted_foreground)
                    .child(t(cx, "common.loading")),
            );
        }
        let Some(data) = self.data.clone() else {
            return root.child(div().id("redis-value-empty").flex_1());
        };
        let overlay = self.body.as_ref().and_then(|body| body.overlay(cx));
        root.child(self.render_header(&data, &theme, cx)).child(self.render_body(&data, &theme, cx)).children(overlay)
    }
}

impl RedisValueViewer {
    fn render_header(&mut self, data: &Arc<RedisValue>, theme: &DbxTheme, cx: &mut Context<Self>) -> impl IntoElement {
        let truncated = self.is_string_truncated();
        let unavailable = t(cx, "redis.largeStringPreviewActionUnavailable");
        let refresh_disabled = !self.can_refresh(cx);
        let auto_title = if self.auto_enabled {
            format!("{}: {}s", t(cx, "redis.autoRefresh"), self.auto_interval)
        } else {
            t(cx, "redis.autoRefresh").to_string()
        };
        let tip = |title: SharedString| {
            move |window: &mut Window, cx: &mut App| Tooltip::new(title.clone()).build(window, cx)
        };

        let refresh_title = t(cx, "grid.refresh");
        let refresh_button = icon_button(
            "redis-value-refresh",
            IconName::RefreshCw,
            28.,
            14.,
            ButtonVariant::Ghost,
            refresh_disabled,
            theme,
        )
        .rounded(ds(0.))
        .debug_selector(|| "redis-value-refresh".into())
        .tooltip(tip(refresh_title))
        .when(!refresh_disabled, |button| {
            button.on_click(cx.listener(|this, _, window, cx| this.reload(LoadOptions::default(), window, cx)))
        });

        let probe = self.menu_trigger.clone();
        let mut chevron = button_frame("redis-value-auto-refresh", ButtonVariant::Ghost, false, theme)
            .h(ds(28.))
            .w(ds(20.))
            .px(ds(0.))
            .rounded(ds(0.))
            .border_l_1()
            .border_color(theme.border)
            .relative()
            .debug_selector(|| "redis-value-auto-refresh".into())
            .tooltip(tip(auto_title.into()))
            .on_click(cx.listener(|this, _, window, cx| this.open_auto_refresh_menu(window, cx)))
            .child(bounds_probe(&probe))
            .child(icon(IconName::ChevronDown, 12., if self.auto_enabled { theme.primary } else { theme.foreground }));
        if self.auto_enabled {
            chevron = chevron.bg(with_opacity(theme.primary, 0.1));
        }
        let refresh_group = h_flex()
            .flex_none()
            .h(ds(28.))
            .overflow_hidden()
            .rounded(ds(6.))
            .border_1()
            .border_color(theme.border)
            .child(refresh_button)
            .child(chevron);

        let copy_value =
            icon_button("redis-value-copy", IconName::Copy, 28., 14., ButtonVariant::Ghost, truncated, theme)
                .debug_selector(|| "redis-value-copy".into())
                .tooltip(tip(if truncated { unavailable.clone() } else { t(cx, "grid.copyValue") }))
                .when(!truncated, |button| button.on_click(cx.listener(|this, _, _, cx| this.copy_value(cx))));
        let copy_insert = icon_button(
            "redis-value-copy-insert",
            IconName::CopyPlus,
            28.,
            14.,
            ButtonVariant::Ghost,
            truncated,
            theme,
        )
        .debug_selector(|| "redis-value-copy-insert".into())
        .tooltip(tip(if truncated { unavailable } else { t(cx, "redis.copyInsertStatement") }))
        .when(!truncated, |button| button.on_click(cx.listener(|this, _, _, cx| this.copy_insert_statement(cx))));
        let rename = icon_button("redis-value-rename", IconName::Pencil, 28., 14., ButtonVariant::Ghost, false, theme)
            .debug_selector(|| "redis-value-rename".into())
            .tooltip(tip(t(cx, "redis.renameKey")))
            .on_click(cx.listener(|this, _, window, cx| this.open_rename(window, cx)));
        let delete = button_frame("redis-value-delete", ButtonVariant::Ghost, false, theme)
            .size(ds(28.))
            .debug_selector(|| "redis-value-delete".into())
            .child(icon(IconName::Trash2, 14., theme.destructive))
            .on_click(cx.listener(|this, _, window, cx| this.request_delete(window, cx)));

        let row1 = h_flex()
            .h(ds(36.))
            .flex_none()
            .items_center()
            .gap(ds(8.))
            .px(ds(16.))
            .child(
                div()
                    .id("redis-value-key")
                    .debug_selector(|| "redis-value-key".into())
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .font_family(EDITOR_FONT)
                    .text_size(ds(14.))
                    .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                    .child(sanitize_display_text(&data.key_display)),
            )
            .child(refresh_group)
            .child(copy_value)
            .child(copy_insert)
            .child(rename)
            .child(delete);

        let mut row2 = h_flex()
            .min_h(ds(28.))
            .flex_none()
            .flex_wrap()
            .items_center()
            .gap(ds(8.))
            .px(ds(16.))
            .pb(ds(4.))
            .child(badge("redis-value-type", data.redis_type.to_uppercase(), true, theme).font_family(EDITOR_FONT));
        let size = self.size_label();
        if !size.is_empty() {
            row2 =
                row2.child(badge("redis-value-size", format!("{}: {}", t(cx, "redis.columnSize"), size), false, theme));
        }
        match &self.ttl_editor {
            None => {
                if let Some(text) = self.ttl_badge_text(cx) {
                    let saving = self.saving_ttl;
                    row2 = row2.child(
                        badge("redis-value-ttl", text, false, theme)
                            .cursor_pointer()
                            .hover(|style| style.bg(theme.accent))
                            .tooltip(tip(t(cx, "redis.expiry")))
                            .when(!saving, |el| {
                                el.on_click(cx.listener(|this, _, window, cx| this.start_edit_ttl(window, cx)))
                            }),
                    );
                }
            }
            Some(editor) => row2 = row2.child(editor.clone()),
        }
        v_flex().flex_none().border_b_1().border_color(theme.border).bg(theme.background).child(row1).child(row2)
    }

    fn render_body(&mut self, data: &Arc<RedisValue>, theme: &DbxTheme, cx: &App) -> impl IntoElement {
        let body =
            div().id("redis-value-body").debug_selector(|| "redis-value-body".into()).flex_1().min_h_0().w_full();
        if let Some(view) = self.body.as_ref().map(|body| body.view()) {
            return body.flex().flex_col().child(div().size_full().child(view));
        }
        match kind_of(data) {
            ValueKind::Unknown => body.overflow_y_scroll().p(ds(16.)).child(
                div().font_family(EDITOR_FONT).text_size(ds(14.)).whitespace_normal().child(value_copy_text(
                    data,
                    &CollectionItems::None,
                    &[],
                )),
            ),
            // A body is built right after a load; this is the frame before it exists.
            ValueKind::String
            | ValueKind::Json
            | ValueKind::List
            | ValueKind::Set
            | ValueKind::Hash
            | ValueKind::Zset
            | ValueKind::Stream
            | ValueKind::Loading => body
                .flex()
                .items_center()
                .justify_center()
                .text_color(theme.muted_foreground)
                .child(t(cx, "common.loading")),
        }
    }
}

/// `collection_total` is re-exported for the later bodies' "n of m" label.
pub fn total_of(value: &RedisValue) -> Option<u64> {
    collection_total(value)
}
