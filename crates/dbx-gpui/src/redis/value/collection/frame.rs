//! The collection frame (P5.3 Task 4, `RedisValueViewer.vue:2971-3069` list and set markup, `:1096-1150` search,
//! `:1610-1627` `loadMore`, `:1873-1930` member selection): the toolbar (count label, search box, add-row bar),
//! the column header, the rows and the "Load more" footer of a list, set, hash or zset. Tasks 5 and 6 plug their
//! rows, header, add bar and saver in through [`CollectionRowKind`].
//!
//! Async rules: a search and a `load_more` carry `search_gen` and drop a stale answer; `load()` (every applied
//! value) bumps it and resets the search box (`RVV:1550-1556`); `reload_preserving_search` re-applies the query
//! after a reload (`:1144-1151`). A page whose members total over 256 KiB builds its row previews on the
//! background executor (rule 3, `create_bounded_text_preview`); the full member text is read by the dialog only.
//!
//! Layout contract (Build 4): the root is `size_full`, the toolbar and header `flex_none`, the list box
//! `flex_1().min_h_0()` with the `uniform_list` filling it, rows `ds(32)` (R3).
//!
//! Logs and `Debug` carry counts only (rule 7).

use std::ops::Range;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use dbx_app::redis::{RedisValue, RedisValueData};
use dbx_core::db::redis_driver::RedisBlob;
use futures::future::LocalBoxFuture;
use gpui_kit::component::input::{Escape, Input, InputEvent, InputState};
use gpui_kit::component::{h_flex, v_flex};
use gpui_kit::{
    div, prelude::*, uniform_list, AnyElement, AnyView, AnyWindowHandle, App, ClickEvent, ClipboardItem, Context,
    Entity, Focusable, IntoElement, MouseButton, Pixels, Point, Render, SharedString, Subscription,
    UniformListScrollHandle, WeakEntity, Window,
};

use super::member_dialog::{open_member_dialog, MemberDialog, MemberDialogEvent};
use super::member_model::{MemberContext, MemberEdit, MemberModel, MemberModelEvent, MemberValue, Selected};
use super::state::{page_parts, CollectionKind, CollectionState, Item, MemberKey, PAGE_SIZE};
use crate::connection_dialog::widgets::{button_frame, icon, ButtonVariant};
use crate::i18n::{t, t_args};
use crate::icons::IconName;
use crate::query::rules::js_trim;
use crate::redis::value::backend::{Fut, KeyRef, LoadMore, RedisValueBackend};
use crate::redis::value::find::FindHost;
use crate::redis::value::model::{
    blob_bytes, blob_raw_text, blob_text, can_edit_member, member_copy_text, CollectionItems, Member, MemberKind,
};
use crate::redis::value::refresh::PauseInputs;
use crate::redis::value::viewer::{LoadOptions, LoadOutcome, RedisValueViewer, ValueBodyView, ValueViewerEvent};
use crate::theme::{with_opacity, DbxTheme};
use crate::widgets::context_menu::{ContextMenu, ContextMenuEvent, MenuItem};
use crate::widgets::danger_confirm::create_bounded_text_preview;
use crate::widgets::value_view::text::sanitize_display_text;
use crate::workspace::metrics::ds;

/// `REDIS_COLLECTION_ROW_HEIGHT` (`RVV:102`).
pub const ROW_HEIGHT: f32 = 32.;
/// The search debounce (`setTimeout(..., 400)`, `RVV:1104-1106`).
pub const SEARCH_DEBOUNCE: Duration = Duration::from_millis(400);
/// A page whose members total more base64 bytes than this builds its previews in the background (rule 3).
pub const BACKGROUND_PREVIEW_BYTES: usize = 256 * 1024;
/// The bound of a row's text: at most this many characters (the row shows one line of it).
pub const ROW_PREVIEW_CHARS: usize = 256;
const ROW_PREVIEW_LINES: usize = 4;
const ERROR_TOAST_MS: u64 = 3_000;
const COPIED_TOAST_MS: u64 = 2_000;
const COPY_FAILED_TOAST_MS: u64 = 5_000;
/// The hover group of one row: the reveal of its action buttons.
pub const ROW_GROUP: &str = "redis-collection-row";
/// The editor font the rows use (`dbx-editor-font-family`; P5.2 precedent).
const EDITOR_FONT: &str = "Menlo";

// ---------------------------------------------------------------------------------------------------------
// Row previews
// ---------------------------------------------------------------------------------------------------------

/// What a row knows of its member, computed once per page (inline for a small page, on the background executor
/// for a heavy one; rule 3): a bounded single line of the display text (`formatValue`), the member's identity and
/// whether it reads as text. A render never touches the member's bytes.
#[derive(Clone, Default)]
pub struct RowPreview {
    /// The list value, the set member, the hash field, the zset member.
    pub primary: SharedString,
    /// The hash value (empty for the other kinds).
    pub secondary: SharedString,
    /// `getRedisMemberSelectionKey`; `None` while the page's previews are still building.
    pub key: Option<MemberKey>,
    /// `redisBlobText(member) != null` (the hash field, the set member, the zset member); false while building.
    pub text_ok: bool,
}

/// The `Send` form of a [`RowPreview`], built on any thread.
struct RowData {
    primary: String,
    secondary: String,
    key: MemberKey,
    text_ok: bool,
}

impl From<RowData> for RowPreview {
    fn from(data: RowData) -> Self {
        RowPreview {
            primary: data.primary.into(),
            secondary: data.secondary.into(),
            key: Some(data.key),
            text_ok: data.text_ok,
        }
    }
}

/// `redisBlobText(blob) != null` without building the text: the bytes decode and are strict UTF-8.
pub fn blob_is_text(blob: &RedisBlob) -> bool {
    blob.encoding != dbx_core::db::redis_driver::RedisBlobEncoding::Binary
        && blob_bytes(blob).is_ok_and(|bytes| std::str::from_utf8(&bytes).is_ok())
}

/// `formatValue(blob)` bounded: the display text of the blob, line breaks as spaces, at most [`ROW_PREVIEW_CHARS`]
/// characters (the head and the tail around an ellipsis).
pub fn blob_row_text(blob: &RedisBlob) -> String {
    let text = sanitize_display_text(&blob_raw_text(blob));
    let preview = create_bounded_text_preview(&text, ROW_PREVIEW_CHARS, ROW_PREVIEW_LINES);
    let joined =
        if preview.truncated { format!("{}\u{2026}{}", preview.head, preview.tail) } else { preview.head.clone() };
    joined.chars().map(|ch| if matches!(ch, '\n' | '\r' | '\t') { ' ' } else { ch }).collect()
}

/// `formatValue(first.field)` for the dialog title: the display text of the field, or its bounded preview for a
/// field too big to show whole (the header truncates it either way).
fn hash_title(field: &RedisBlob) -> String {
    if field.raw_base64.len() > BACKGROUND_PREVIEW_BYTES {
        return blob_row_text(field);
    }
    sanitize_display_text(&blob_raw_text(field))
}

/// Whether `blob` can hold `text`: its base64 has the length of `text` with or without a byte order mark. A cheap
/// filter before the one decode that settles it (`blob_text` drops a leading mark).
fn may_hold_text(blob: &RedisBlob, text: &str) -> bool {
    let encoded = |bytes: usize| bytes.div_ceil(3) * 4;
    let len = blob.raw_base64.len();
    len == encoded(text.len()) || len == encoded(text.len() + 3)
}

fn item_blobs(item: &Item) -> (&RedisBlob, Option<&RedisBlob>) {
    match item {
        Item::List(item) => (&item.value, None),
        Item::Set(item) => (&item.member, None),
        Item::Hash(item) => (&item.field, Some(&item.value)),
        Item::Zset(item) => (&item.member, None),
    }
}

/// The preview, identity and text flag of one item (one pass over its bytes).
fn build_row(item: &Item) -> RowData {
    let (primary, secondary) = item_blobs(item);
    RowData {
        primary: blob_row_text(primary),
        secondary: secondary.map(blob_row_text).unwrap_or_default(),
        key: item.member_key(),
        text_ok: !matches!(item, Item::List(_)) && blob_is_text(primary),
    }
}

/// The member a row copies and opens (`row.value.value`, `.member`; a hash row's value).
pub fn item_member_blob(item: &Item) -> &RedisBlob {
    match item {
        Item::List(item) => &item.value,
        Item::Set(item) => &item.member,
        Item::Hash(item) => &item.value,
        Item::Zset(item) => &item.member,
    }
}

fn items_weight(items: &[Item]) -> usize {
    items
        .iter()
        .map(|item| {
            let (primary, secondary) = item_blobs(item);
            primary.raw_base64.len() + secondary.map_or(0, |blob| blob.raw_base64.len())
        })
        .sum()
}

// ---------------------------------------------------------------------------------------------------------
// The per-kind hooks
// ---------------------------------------------------------------------------------------------------------

/// What a row renderer is given.
pub struct RowCtx<'a> {
    pub pane: &'a WeakEntity<CollectionPane>,
    pub item: &'a Item,
    pub preview: &'a RowPreview,
    /// The index in [`CollectionState::items`].
    pub ix: usize,
    /// The place among the shown rows (`row.index`).
    pub position: usize,
    pub selected: bool,
    /// The copy menu is open on this row (the hash split button stays visible, `RVV:3135`).
    pub menu_open: bool,
    pub theme: &'a DbxTheme,
}

/// The result of a member write (Tasks 5 and 6).
#[derive(Clone)]
pub struct SaveDone {
    /// The context to restore after the reload (`nextContext`).
    pub next: MemberContext,
    /// A warning toast `(locale key, ms)` to show after the write (`redis.zsetAclCompatibilityWarning`, 5000).
    pub warning: Option<(&'static str, u64)>,
}

/// `saveMemberEdit`'s write per kind (`RVV:2098-2127`). The dialog validated the draft; `Err(message)` toasts for
/// 3000 ms and keeps the draft.
pub trait MemberSaver: 'static {
    fn save(
        &self,
        backend: &Rc<dyn RedisValueBackend>,
        key: &KeyRef,
        edit: &MemberEdit,
    ) -> LocalBoxFuture<'static, Result<SaveDone, String>>;
}

/// The kind-specific part of the frame: columns, rows, the add bar, the sort order and the member save.
pub trait CollectionRowKind: 'static {
    /// Called once when the kind is installed (create the add bar's inputs here).
    fn attach(&self, _pane: &WeakEntity<CollectionPane>, _window: &mut Window, _cx: &mut Context<CollectionPane>) {}
    /// The column header row (`grid border-b bg-muted/50 shrink-0`).
    fn header(&self, theme: &DbxTheme, cx: &mut Context<CollectionPane>) -> AnyElement;
    /// The row's cells, filling the frame's `ds(32)` row shell.
    fn row(&self, ctx: &RowCtx<'_>, window: &mut Window, cx: &mut Context<CollectionPane>) -> AnyElement;
    /// The add-row bar of the toolbar.
    fn add_row(&self, _window: &mut Window, _cx: &mut Context<CollectionPane>) -> Option<AnyElement> {
        None
    }
    /// The shown order of `items` (`sortedHashItems`, `sortedZsetItems`): indices into `items`.
    fn sorted(&self, items: &[Item]) -> Vec<usize> {
        (0..items.len()).collect()
    }
    /// The pane's sort changed (or the kind was installed): kinds that sort in [`Self::sorted`] keep a copy.
    fn set_sort_state(&self, _sort: super::state::Sort) {}
    /// The member save, when the kind edits members.
    fn saver(&self) -> Option<Rc<dyn MemberSaver>> {
        None
    }
    /// A `load()` replaced the rows (`apply_value`, not a search): the kind drops state tied to rows that are gone
    /// (`resetZsetInlineEdit`, `RVV:1562-1564`).
    fn on_page_applied(&self, _pane: &mut CollectionPane, _cx: &mut Context<CollectionPane>) {}
    /// Whether a click on the row opens the member (a zset row does not).
    fn row_clickable(&self) -> bool {
        true
    }
    /// Whether the row paints the selected background: the selection by default; a zset row only while it is
    /// edited inline (`:class="{ 'bg-accent/60': isEditingZsetRow(row.value) }"`, `RVV:3191`).
    fn row_highlighted(&self, _item: &Item, selected: bool) -> bool {
        selected
    }
}

/// A row action button (`h-5 w-5`, shown while the row is hovered): the one `.hover()` of the element is the
/// button's own; the reveal is the row group's (`group_hover`). The click does not reach the row.
pub fn row_action_button(
    id: impl Into<SharedString>,
    name: IconName,
    destructive: bool,
    disabled: bool,
    theme: &DbxTheme,
) -> gpui_kit::Stateful<gpui_kit::Div> {
    // The icon carries its own colour, so the destructive tint is set on the glyph (`text-destructive`).
    let color = if destructive { theme.destructive } else { theme.foreground };
    button_frame(id, ButtonVariant::Ghost, disabled, theme)
        .size(ds(20.))
        .child(icon(name, 12., color))
        .opacity(0.)
        .group_hover(ROW_GROUP, |style| style.opacity(1.))
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
}

// ---------------------------------------------------------------------------------------------------------
// The pane
// ---------------------------------------------------------------------------------------------------------

pub struct CollectionPane {
    viewer: WeakEntity<RedisValueViewer>,
    backend: Rc<dyn RedisValueBackend>,
    key: KeyRef,
    state: CollectionState,
    previews: Vec<RowPreview>,
    preview_gen: u64,
    preview_pending: bool,
    order: Rc<Vec<usize>>,
    kind: Rc<dyn CollectionRowKind>,
    scroll: UniformListScrollHandle,
    // The search (`collectionSearchQuery`, `searchLoading`, `loadingMore`, `collectionSearchRequestId`).
    search_input: Entity<InputState>,
    query: String,
    debounce: u64,
    search_gen: u64,
    search_loading: bool,
    loading_more: bool,
    // The member selection, its draft and its dialog.
    model: Entity<MemberModel>,
    dialog: Option<(Entity<MemberDialog>, Subscription)>,
    /// `load({ selectDefaultMember: false })` is running (a member save, a reload that keeps the search).
    skip_default_selection: bool,
    zset_inline_edit: bool,
    hash_ttl_dialog: bool,
    menu: Entity<ContextMenu<Arc<str>>>,
    /// The row index the copy menu was opened for.
    menu_row: Option<usize>,
    _subscriptions: Vec<Subscription>,
}

impl std::fmt::Debug for CollectionPane {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CollectionPane")
            .field("key", &self.key)
            .field("state", &self.state)
            .field("search_loading", &self.search_loading)
            .field("loading_more", &self.loading_more)
            .finish()
    }
}

impl CollectionPane {
    pub fn new(
        viewer: WeakEntity<RedisValueViewer>,
        backend: Rc<dyn RedisValueBackend>,
        key: KeyRef,
        kind: CollectionKind,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let placeholder = t(cx, kind.search_placeholder_key());
        let search_input = cx.new(|cx| InputState::new(window, cx).placeholder(placeholder));
        let model = cx.new(MemberModel::new);
        let menu = cx.new(|_| {
            let mut menu = ContextMenu::<Arc<str>>::new();
            // `DropdownMenuContent align="end" class="w-44"` (`RVV:3141`).
            menu.set_min_width(176.);
            menu.set_align_end(true);
            menu
        });
        let subscriptions = vec![
            cx.subscribe_in(&search_input, window, |this, _, event: &InputEvent, window, cx| match event {
                InputEvent::Change => this.on_search_input(window, cx),
                InputEvent::PressEnter { .. } => this.search_enter(window, cx),
                _ => {}
            }),
            cx.subscribe_in(&model, window, |this, _, event: &MemberModelEvent, _, cx| match event {
                MemberModelEvent::Save(edit) => this.save_member(edit.clone(), cx),
                MemberModelEvent::Toast(text, ms) => this.toast(text.clone(), *ms, cx),
            }),
            cx.observe(&model, |_, _, cx| cx.notify()),
            cx.subscribe(&menu, |this, _, event: &ContextMenuEvent<Arc<str>>, cx| {
                if let ContextMenuEvent::Activated(text) = event {
                    this.copy_text(text.to_string(), cx);
                }
            }),
        ];
        let default_kind = super::default_rows::row_kind_for(kind);
        let mut pane = CollectionPane {
            viewer,
            backend,
            key,
            state: CollectionState::empty(kind),
            previews: Vec::new(),
            preview_gen: 0,
            preview_pending: false,
            order: Rc::new(Vec::new()),
            kind: default_kind,
            scroll: UniformListScrollHandle::new(),
            search_input,
            query: String::new(),
            debounce: 0,
            search_gen: 0,
            search_loading: false,
            loading_more: false,
            model,
            dialog: None,
            skip_default_selection: false,
            zset_inline_edit: false,
            hash_ttl_dialog: false,
            menu,
            menu_row: None,
            _subscriptions: subscriptions,
        };
        let kind = pane.kind.clone();
        pane.install_kind(kind, window, cx);
        pane
    }

    // ----------------------------------------------------------------------------------------------- reads

    pub fn state(&self) -> &CollectionState {
        &self.state
    }

    pub fn kind(&self) -> CollectionKind {
        self.state.kind()
    }

    pub fn model(&self) -> &Entity<MemberModel> {
        &self.model
    }

    pub fn dialog(&self) -> Option<&Entity<MemberDialog>> {
        self.dialog.as_ref().map(|(dialog, _)| dialog)
    }

    pub fn backend(&self) -> &Rc<dyn RedisValueBackend> {
        &self.backend
    }

    pub fn key(&self) -> &KeyRef {
        &self.key
    }

    pub fn viewer(&self) -> &WeakEntity<RedisValueViewer> {
        &self.viewer
    }

    pub fn previews(&self) -> &[RowPreview] {
        &self.previews
    }

    /// True while the previews of the last page build in the background (rule 3).
    pub fn preview_pending(&self) -> bool {
        self.preview_pending
    }

    /// The shown order: indices into `state().items()`.
    pub fn order(&self) -> &[usize] {
        &self.order
    }

    pub fn search_input(&self) -> &Entity<InputState> {
        &self.search_input
    }

    /// `collectionSearchQuery`.
    pub fn query(&self) -> &str {
        &self.query
    }

    pub fn is_search_loading(&self) -> bool {
        self.search_loading
    }

    pub fn is_loading_more(&self) -> bool {
        self.loading_more
    }

    pub fn search_gen(&self) -> u64 {
        self.search_gen
    }

    /// The copy menu `open_copy_menu` shows (a test seam).
    pub fn copy_menu(&self) -> &Entity<ContextMenu<Arc<str>>> {
        &self.menu
    }

    pub fn scroll_handle(&self) -> &UniformListScrollHandle {
        &self.scroll
    }

    /// `hasUnsavedRedisDraft`'s collection part (rule 5).
    pub fn has_draft(&self, cx: &App) -> bool {
        self.model.read(cx).has_retained_draft() || self.zset_inline_edit || self.hash_ttl_dialog
    }

    /// The inputs of the auto-refresh pause rule (rule 6), fed from this state.
    pub fn pause_inputs(&self, cx: &App) -> PauseInputs {
        PauseInputs {
            member_dialog: self.model.read(cx).dialog_open(),
            zset_inline_edit: self.zset_inline_edit,
            hash_ttl_dialog: self.hash_ttl_dialog,
            find_open: self.dialog().is_some_and(|dialog| dialog.read(cx).find_is_open()),
            collection_query: !js_trim(&self.query).is_empty(),
            active_filter: self.state.active_filter().is_some(),
            search_loading: self.search_loading,
            loading_more: self.loading_more,
            expanded_past_first_page: self.state.expanded_past_first_page(self.state.first_page_len()),
        }
    }

    /// The rows now shown as the viewer's `collectionItems` (copy value, copy insert statement).
    pub fn collection_items(&self) -> CollectionItems {
        let items = self.state.items();
        match self.state.kind() {
            CollectionKind::List => CollectionItems::List(
                items.iter().filter_map(|i| if let Item::List(i) = i { Some(i.clone()) } else { None }).collect(),
            ),
            CollectionKind::Set => CollectionItems::Set(
                items.iter().filter_map(|i| if let Item::Set(i) = i { Some(i.clone()) } else { None }).collect(),
            ),
            CollectionKind::Hash => CollectionItems::Hash(
                items.iter().filter_map(|i| if let Item::Hash(i) = i { Some(i.clone()) } else { None }).collect(),
            ),
            CollectionKind::Zset => CollectionItems::Zset(
                items.iter().filter_map(|i| if let Item::Zset(i) = i { Some(i.clone()) } else { None }).collect(),
            ),
        }
    }

    // ------------------------------------------------------------------------------- tasks 5 and 6 hooks

    /// Installs the kind-specific rows, header, add bar and saver.
    pub fn set_row_kind(&mut self, kind: Rc<dyn CollectionRowKind>, window: &mut Window, cx: &mut Context<Self>) {
        self.install_kind(kind, window, cx);
        self.refresh_order(cx);
    }

    fn install_kind(&mut self, kind: Rc<dyn CollectionRowKind>, window: &mut Window, cx: &mut Context<Self>) {
        self.kind = kind.clone();
        kind.set_sort_state(self.state.sort());
        let weak = cx.weak_entity();
        kind.attach(&weak, window, cx);
        cx.notify();
    }

    /// Recomputes the shown order (after a sort toggle or a page change).
    pub fn refresh_order(&mut self, cx: &mut Context<Self>) {
        self.order = Rc::new(self.kind.sorted(self.state.items()));
        cx.notify();
    }

    /// `zset_inline_edit`: a zset row is being edited in place (pauses auto-refresh, counts as a draft).
    pub fn set_zset_inline_edit(&mut self, editing: bool, cx: &mut Context<Self>) {
        self.zset_inline_edit = editing;
        cx.notify();
    }

    /// `showHashFieldTtlDialog` (pauses auto-refresh, counts as a draft).
    pub fn set_hash_ttl_dialog(&mut self, open: bool, cx: &mut Context<Self>) {
        self.hash_ttl_dialog = open;
        cx.notify();
    }

    /// Replaces the sort state; the caller re-applies the search through [`Self::reload_preserving_search`] or
    /// a search (a zset sort reloads, `RVV:255`).
    pub fn set_sort(&mut self, sort: super::state::Sort, cx: &mut Context<Self>) {
        self.state.set_sort(sort);
        self.kind.set_sort_state(sort);
        self.refresh_order(cx);
    }

    /// The copy-menu hook (`DropdownMenu` of a hash row, `RVV:3125-3140`): opens a menu of `(label, text)` entries
    /// at `position`; choosing one copies its text and toasts `redis.copied`.
    pub fn open_copy_menu(
        &mut self,
        row: usize,
        position: Point<Pixels>,
        entries: Vec<(SharedString, String)>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let items: Vec<MenuItem<Arc<str>>> = entries
            .into_iter()
            .map(|(label, text)| {
                let mut item = MenuItem::new(label);
                item.action = Some(Arc::from(text));
                item
            })
            .collect();
        self.menu_row = Some(row);
        self.menu.update(cx, |menu, cx| menu.open(position, items, window, cx));
    }

    /// The row whose copy menu is open: its split button stays visible (`has-[[data-state=open]]:opacity-100`,
    /// `RVV:3135`).
    pub fn copy_menu_row(&self, cx: &App) -> Option<usize> {
        self.menu_row.filter(|_| self.menu.read(cx).is_open())
    }

    /// `copyText`: the text goes to the clipboard and `redis.copied` shows.
    pub fn copy_text(&mut self, text: String, cx: &mut Context<Self>) {
        cx.write_to_clipboard(ClipboardItem::new_string(text));
        let message = t(cx, "redis.copied");
        self.toast(message, COPIED_TOAST_MS, cx);
    }

    /// The failure toast of a copy (`grid.copyFailed {message}`, 5000 ms), for a clipboard that reports one.
    pub fn copy_failed(&mut self, message: &str, cx: &mut Context<Self>) {
        let text = t_args(cx, "grid.copyFailed", &[("message", message)]);
        self.toast(text, COPY_FAILED_TOAST_MS, cx);
    }

    /// `copyMember(value)`: `redisMemberCopyText(blob)` of a row's member.
    pub fn copy_member(&mut self, ix: usize, cx: &mut Context<Self>) {
        let Some(item) = self.state.items().get(ix) else { return };
        let text = member_copy_text(Member::Blob(item_member_blob(item)));
        self.copy_text(text, cx);
    }

    // ---------------------------------------------------------------------------------- writes (T5, T6)

    /// A row write (`hashSet`, `listPush`, `setAdd`, `RVV:2457-2505`): `write` settles, `settled(ok)` runs (clear the
    /// add bar, lift its busy gate), an error toasts the backend message for 3000 ms and leaves the UI as it was,
    /// a success runs the foreground `load()` (default member selected).
    pub fn run_write(
        &mut self,
        write: Fut<()>,
        window: &mut Window,
        cx: &mut Context<Self>,
        settled: impl FnOnce(&mut Self, &mut Window, &mut Context<Self>, bool) + 'static,
    ) {
        let viewer = self.viewer.clone();
        cx.spawn_in(window, async move |this, cx| {
            let result = write.await;
            let ok = result.is_ok();
            let _ = this.update_in(cx, |pane, window, cx| {
                if let Err(message) = result {
                    pane.toast(message, ERROR_TOAST_MS, cx);
                }
                settled(pane, window, cx, ok);
            });
            if ok {
                let _ = RedisValueViewer::reload_foreground(&viewer, cx).await;
            }
        })
        .detach();
    }

    /// `requestHashDel` and its siblings (`RVV:2258-2275`): the danger confirm with `details`, then `write` (built
    /// only after the confirm), then the foreground reload; see [`RedisValueViewer::request_member_delete`].
    pub fn request_member_delete(
        &mut self,
        details_key: &'static str,
        details_args: Vec<(&'static str, String)>,
        write: impl FnOnce(&Rc<dyn RedisValueBackend>, &KeyRef) -> Fut<()> + 'static,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let viewer = self.viewer.clone();
        let _ =
            viewer.update(cx, |viewer, cx| viewer.request_member_delete(details_key, details_args, write, window, cx));
    }

    // ----------------------------------------------------------------------------------- viewer plumbing

    /// Runs `f` on the viewer once the current effect cycle ends: the viewer is leased while it calls this pane.
    fn with_viewer(
        &self,
        cx: &mut Context<Self>,
        f: impl FnOnce(&mut RedisValueViewer, &mut Context<RedisValueViewer>) + 'static,
    ) {
        let viewer = self.viewer.clone();
        cx.defer(move |cx| {
            let _ = viewer.update(cx, f);
        });
    }

    pub fn toast(&self, text: impl Into<SharedString>, ms: u64, cx: &mut Context<Self>) {
        let text = text.into();
        self.with_viewer(cx, move |_, cx| cx.emit(ValueViewerEvent::Toast(text, ms)));
    }

    // ------------------------------------------------------------------------------------------- load

    /// The loaded value (a foreground load or an applied poll, `RVV:1550-1600`): `load()` resets the search box and
    /// the filter, replaces the rows and selects the default member (unless a save reloads).
    pub fn apply_value(&mut self, value: &Arc<RedisValue>, window: &mut Window, cx: &mut Context<Self>) {
        let Some(mut state) = CollectionState::from_value(value) else { return };
        state.set_sort(self.state.sort());
        // `clearTimeout(collectionSearchTimer)`, `collectionSearchRequestId++`, the box and the filter cleared.
        self.debounce += 1;
        self.search_gen += 1;
        self.search_loading = false;
        self.query.clear();
        self.search_input.update(cx, |input, cx| input.set_value(String::new(), window, cx));
        self.state = state;
        self.rebuild_previews(0, cx);
        self.refresh_order(cx);
        // `resetZsetInlineEdit` when the edited row is not in the new page (`RVV:1562-1564`).
        let kind = self.kind.clone();
        kind.on_page_applied(self, cx);
        if !self.skip_default_selection {
            self.select_default_member(cx);
        }
        cx.notify();
    }

    /// `selectDefaultMember` for a collection: the first row, or none.
    fn select_default_member(&mut self, cx: &mut Context<Self>) {
        let first = self.selected_for(0, cx);
        match first {
            Some(selected) => self.model.update(cx, |model, cx| model.select_member(selected, cx)),
            None => self.model.update(cx, |model, cx| model.clear_selected(cx)),
        }
    }

    /// Builds the previews of `items[from..]`: inline for a small page, on the background executor above 256 KiB.
    fn rebuild_previews(&mut self, from: usize, cx: &mut Context<Self>) {
        self.preview_gen += 1;
        let generation = self.preview_gen;
        self.previews.truncate(from);
        let tail = &self.state.items()[from.min(self.state.len())..];
        if items_weight(tail) <= BACKGROUND_PREVIEW_BYTES {
            self.preview_pending = false;
            self.previews.extend(tail.iter().map(|item| RowPreview::from(build_row(item))));
            return;
        }
        self.preview_pending = true;
        self.previews.extend(tail.iter().map(|_| RowPreview::default()));
        let items: Vec<Item> = tail.to_vec();
        cx.spawn(async move |this, cx| {
            let built: Vec<RowData> =
                cx.background_executor().spawn(async move { items.iter().map(build_row).collect() }).await;
            let _ = this.update(cx, |pane, cx| {
                // A newer page (or a search) makes these previews stale (rule 1).
                if pane.preview_gen != generation {
                    return;
                }
                for (offset, data) in built.into_iter().enumerate() {
                    if let Some(preview) = pane.previews.get_mut(from + offset) {
                        *preview = RowPreview::from(data);
                    }
                }
                pane.preview_pending = false;
                cx.notify();
            });
        })
        .detach();
    }

    // ----------------------------------------------------------------------------------------- search

    /// `onCollectionSearchInput` (`RVV:1103-1106`): the text changed, the search runs 400 ms after the last key.
    fn on_search_input(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let text = self.search_input.read(cx).value().to_string();
        if text == self.query {
            return;
        }
        self.query = text;
        self.start_debounce(window, cx);
        cx.notify();
    }

    fn start_debounce(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        self.debounce += 1;
        let generation = self.debounce;
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(SEARCH_DEBOUNCE).await;
            let _ = this.update(cx, |pane, cx| {
                if pane.debounce == generation {
                    pane.run_search(cx);
                }
            });
        })
        .detach();
    }

    /// Types `text` into the search box as the user would (a test seam and the paste target).
    pub fn type_query(&mut self, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        let value = text.to_owned();
        self.search_input.update(cx, |input, cx| input.set_value(value, window, cx));
        self.on_search_input(window, cx);
    }

    /// Enter: the search runs now and the debounce is cancelled (`RVV:1108-1113`).
    pub fn search_enter(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let text = self.search_input.read(cx).value().to_string();
        self.query = text;
        self.debounce += 1;
        self.run_search(cx);
        let _ = window;
    }

    /// Escape: the box clears and the search runs with no query (`RVV:1114-1120`).
    pub fn search_escape(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.debounce += 1;
        self.query.clear();
        self.search_input.update(cx, |input, cx| input.set_value(String::new(), window, cx));
        self.run_search(cx);
    }

    /// Puts `text` in the box without typing (the query a reload re-applies).
    fn set_query_text(&mut self, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.query = text.to_owned();
        let value = text.to_owned();
        self.search_input.update(cx, |input, cx| input.set_value(value, window, cx));
    }

    /// `onCollectionSearch` (`RVV:1124-1142`).
    pub fn run_search(&mut self, cx: &mut Context<Self>) {
        let query = js_trim(&self.query).to_owned();
        let kind = self.state.kind();
        self.search_gen += 1;
        let generation = self.search_gen;
        self.search_loading = true;
        let sort_direction = (kind == CollectionKind::Zset).then(|| self.state.sort().zset_dir.as_str().to_owned());
        let request = LoadMore {
            key: self.key.clone(),
            key_type: kind.key_type().to_owned(),
            cursor: 0,
            count: PAGE_SIZE,
            filter: (!query.is_empty()).then(|| query.clone()),
            sort_direction,
        };
        let read = self.backend.load_more(request);
        cx.notify();
        cx.spawn(async move |this, cx| {
            let result = read.await;
            let _ = this.update(cx, |pane, cx| pane.finish_search(generation, kind, query, result, cx));
        })
        .detach();
    }

    fn finish_search(
        &mut self,
        generation: u64,
        kind: CollectionKind,
        query: String,
        result: Result<dbx_app::redis::RedisCollectionPage, String>,
        cx: &mut Context<Self>,
    ) {
        // A stale answer writes nothing (rule 1); only the current request clears `searchLoading`.
        if generation != self.search_gen {
            return;
        }
        self.search_loading = false;
        match result {
            Err(message) => self.toast(message, ERROR_TOAST_MS, cx),
            Ok(page) => {
                let (page_kind, items, cursor) = page_parts(page);
                if page_kind == kind {
                    self.state.replace_page(items, cursor, Some(query));
                    self.rebuild_previews(0, cx);
                    self.refresh_order(cx);
                    // `if (!hasRetainedMemberDraft.value) clearSelectedMember()`.
                    if !self.model.read(cx).has_retained_draft() {
                        self.model.update(cx, |model, cx| model.clear_selected(cx));
                    }
                }
            }
        }
        cx.notify();
    }

    /// `loadMore` (`RVV:1610-1627`): the next page of the active filter appends.
    pub fn load_more(&mut self, cx: &mut Context<Self>) {
        // A page still building its previews owns them: a second page would make that build stale.
        if !self.state.has_more() || self.loading_more || self.search_loading || self.preview_pending {
            return;
        }
        let Some(cursor) = self.state.cursor() else { return };
        let kind = self.state.kind();
        let generation = self.search_gen;
        self.loading_more = true;
        let sort_direction = (kind == CollectionKind::Zset).then(|| self.state.sort().zset_dir.as_str().to_owned());
        let request = LoadMore {
            key: self.key.clone(),
            key_type: kind.key_type().to_owned(),
            cursor,
            count: PAGE_SIZE,
            filter: self.state.active_filter().map(str::to_owned),
            sort_direction,
        };
        let read = self.backend.load_more(request);
        cx.notify();
        cx.spawn(async move |this, cx| {
            let result = read.await;
            let _ = this.update(cx, |pane, cx| {
                pane.loading_more = false;
                // A search that started meanwhile owns the rows now (rule 1).
                if generation == pane.search_gen {
                    match result {
                        Err(message) => pane.toast(message, ERROR_TOAST_MS, cx),
                        Ok(page) => {
                            let (page_kind, items, cursor) = page_parts(page);
                            if page_kind == kind {
                                let from = pane.state.len();
                                pane.state.append_page(items, cursor);
                                pane.rebuild_previews(from, cx);
                                pane.refresh_order(cx);
                            }
                        }
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// `reloadPreservingCollectionSearch` (`RVV:1144-1151`): a foreground reload that selects no default member,
    /// then the previous query runs again. Hash TTL saves, zset sorts and member saves use it.
    pub fn reload_preserving_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.reload_preserving_search_with(LoadOptions::default(), window, cx, |_, _, _, _| {});
    }

    /// [`Self::reload_preserving_search`] with explicit load options and a callback that sees how the load ended
    /// (it runs before the search is re-applied, which a failed load skips).
    pub fn reload_preserving_search_with(
        &mut self,
        options: LoadOptions,
        window: &mut Window,
        cx: &mut Context<Self>,
        done: impl FnOnce(&mut Self, &mut Window, &mut Context<Self>, &LoadOutcome) + 'static,
    ) {
        let active = self.state.active_filter().map(str::to_owned).filter(|text| !text.is_empty());
        let query = active.unwrap_or_else(|| js_trim(&self.query).to_owned());
        self.skip_default_selection = true;
        let viewer = self.viewer.clone();
        cx.spawn_in(window, async move |this, cx| {
            let outcome = RedisValueViewer::reload_with(&viewer, cx, options).await;
            let _ = this.update_in(cx, |pane, window, cx| {
                pane.skip_default_selection = false;
                done(pane, window, cx, &outcome);
                if !query.is_empty() && !matches!(outcome, LoadOutcome::Failed(_)) {
                    pane.set_query_text(&query, window, cx);
                    pane.run_search(cx);
                }
            });
        })
        .detach();
    }

    /// `toggleZsetSort` (`RVV:430-440`): ignored while the viewer loads, a page loads or a zset row is edited
    /// inline; flips the direction, reloads with the preserved search (`notifyParent: false`) and on an error
    /// restores the direction and toasts it for 3000 ms.
    pub fn toggle_zset_sort(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let loading = self.viewer.read_with(cx, |viewer, _| viewer.is_loading()).unwrap_or(true);
        if self.state.kind() != CollectionKind::Zset || loading || self.loading_more || self.zset_inline_edit {
            return;
        }
        let sort = self.state.sort();
        let previous = sort.zset_dir;
        self.apply_zset_dir(previous.toggled(), cx);
        let options = LoadOptions { notify_parent: false, ..LoadOptions::default() };
        self.reload_preserving_search_with(options, window, cx, move |pane, _, cx, outcome| {
            if let LoadOutcome::Failed(message) = outcome {
                pane.apply_zset_dir(previous, cx);
                pane.toast(message.clone(), ERROR_TOAST_MS, cx);
            }
        });
    }

    /// The zset direction in the pane's sort and in the viewer's next load.
    fn apply_zset_dir(&mut self, dir: super::state::SortDir, cx: &mut Context<Self>) {
        let sort = super::state::Sort { zset_dir: dir, ..self.state.sort() };
        let desc = dir == super::state::SortDir::Desc;
        // Called from a click or a task, never while the viewer is leased: the next `load` reads it at once.
        let _ = self.viewer.update(cx, |viewer, _| viewer.set_zset_sort_desc(desc));
        self.set_sort(sort, cx);
    }

    // ------------------------------------------------------------------------------------------ members

    /// What `selectMember` takes for the item at `ix` (`RVV:3000-3050`, `selectDefaultMember`).
    pub fn selected_for(&self, ix: usize, cx: &App) -> Option<Selected> {
        let item = self.state.items().get(ix)?;
        // The identity is the page's, computed with the previews; a page still building hashes this one member.
        let key = self.previews.get(ix).and_then(|preview| preview.key.clone()).unwrap_or_else(|| item.member_key());
        Some(match item {
            Item::List(item) => Selected {
                title: format!("#{}", item.index).into(),
                value: MemberValue::Blob(item.value.clone()),
                key: Some(key),
                context: MemberContext::List {
                    index: item.index,
                    can_edit: can_edit_member(MemberKind::List, Some(&item.value)),
                },
            },
            Item::Set(item) => {
                let member = blob_text(&item.member);
                Selected {
                    title: t(cx, "redis.member"),
                    value: MemberValue::Blob(item.member.clone()),
                    key: Some(key),
                    context: MemberContext::Set {
                        can_edit: member.is_some() && can_edit_member(MemberKind::Set, Some(&item.member)),
                        member,
                    },
                }
            }
            Item::Hash(item) => {
                let field = blob_text(&item.field);
                Selected {
                    title: hash_title(&item.field).into(),
                    value: MemberValue::Blob(item.value.clone()),
                    key: Some(key),
                    context: MemberContext::Hash {
                        can_edit: field.is_some() && can_edit_member(MemberKind::Hash, Some(&item.value)),
                        field,
                    },
                }
            }
            Item::Zset(item) => {
                let member = blob_text(&item.member);
                Selected {
                    title: item.score.clone().into(),
                    value: MemberValue::Blob(item.member.clone()),
                    key: Some(key),
                    context: MemberContext::Zset {
                        can_edit: member.is_some() && can_edit_member(MemberKind::Zset, Some(&item.member)),
                        member,
                        score: item.score.clone(),
                    },
                }
            }
        })
    }

    /// `viewMember`: selects the row's member (unless a draft is retained) and shows the dialog.
    pub fn view_item(&mut self, ix: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(selected) = self.selected_for(ix, cx) else { return };
        self.model.update(cx, |model, cx| {
            model.view_member(selected, cx);
        });
        self.open_dialog(window, cx);
    }

    /// Shows the member detail dialog over the current selection (`showMemberDetail = true`).
    pub fn open_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.dialog.as_ref().is_some_and(|(dialog, _)| !dialog.read(cx).is_closed()) {
            return;
        }
        let Some(dialog) = open_member_dialog(self.model.clone(), window, cx) else { return };
        let subscription = cx.subscribe(&dialog, |this, _, event: &MemberDialogEvent, cx| {
            let MemberDialogEvent::Closed = event;
            this.dialog = None;
            cx.notify();
        });
        self.dialog = Some((dialog, subscription));
        cx.notify();
    }

    /// `isSelectedMember` for the item at `ix`.
    fn is_selected(&self, key: &MemberKey, cx: &App) -> bool {
        self.model.read(cx).is_selected(key)
    }

    /// `restoreSelectedMember` / `resolveSelectedMember` (`RVV:2186-2270`): after a save and its reload the
    /// edited member is selected again, from the rows when found, else from the edited text.
    pub fn restore_selected_member(&mut self, context: MemberContext, fallback: &str, cx: &mut Context<Self>) {
        let found = self.state.items().iter().position(|item| match (item, &context) {
            (Item::List(item), MemberContext::List { index, .. }) => item.index == *index,
            (Item::Set(item), MemberContext::Set { member: Some(member), .. }) => {
                may_hold_text(&item.member, member) && blob_text(&item.member).as_deref() == Some(member.as_str())
            }
            (Item::Hash(item), MemberContext::Hash { field: Some(field), .. }) => {
                may_hold_text(&item.field, field) && blob_text(&item.field).as_deref() == Some(field.as_str())
            }
            (Item::Zset(item), MemberContext::Zset { member: Some(member), score, .. }) => {
                item.score == *score
                    && may_hold_text(&item.member, member)
                    && blob_text(&item.member).as_deref() == Some(member.as_str())
            }
            _ => false,
        });
        match found.and_then(|ix| self.selected_for(ix, cx)) {
            Some(selected) => self.model.update(cx, |model, cx| model.select_member(selected, cx)),
            None => {
                // `context.field ?? selectedMemberTitle.value` (`RVV:2204`): never a blank title.
                let previous = self.model.read(cx).selected().map(|selected| selected.title.clone());
                let title: SharedString = match &context {
                    MemberContext::List { index, .. } => format!("#{index}").into(),
                    MemberContext::Set { .. } => t(cx, "redis.member"),
                    MemberContext::Hash { field, .. } => {
                        field.clone().map(SharedString::from).or(previous).unwrap_or_default()
                    }
                    MemberContext::Zset { score, .. } => score.clone().into(),
                    MemberContext::Stream { field } => field.clone().into(),
                };
                let selected = Selected { title, value: MemberValue::Text(Arc::from(fallback)), key: None, context };
                self.model.update(cx, |model, cx| model.select_member(selected, cx));
            }
        }
    }

    /// `saveMemberEdit`'s write, reload and restore (`RVV:2098-2135`). The kind's saver does the write.
    fn save_member(&mut self, edit: MemberEdit, cx: &mut Context<Self>) {
        let Some(saver) = self.kind.saver() else { return };
        self.model.update(cx, |model, cx| model.set_saving(true, cx));
        let write = saver.save(&self.backend, &self.key, &edit);
        let viewer = self.viewer.clone();
        cx.spawn(async move |this, cx| {
            let written = write.await;
            let done = match written {
                Err(message) => {
                    let _ = this.update(cx, |pane, cx| {
                        pane.model.update(cx, |model, cx| model.set_saving(false, cx));
                        // An empty message is the saver's "nothing to write" (`if (!context.member) return`).
                        if !message.is_empty() {
                            pane.toast(message, ERROR_TOAST_MS, cx);
                        }
                    });
                    return;
                }
                Ok(done) => done,
            };
            let _ = this.update(cx, |pane, cx| {
                // `isEditingMember = false`, then `load({ selectDefaultMember: false })`.
                pane.model.update(cx, |model, cx| model.finish_edit(cx));
                pane.skip_default_selection = true;
                if let Some((key, ms)) = done.warning {
                    let message = t(cx, key);
                    pane.toast(message, ms, cx);
                }
            });
            let _ = RedisValueViewer::reload_foreground(&viewer, cx).await;
            let _ = this.update(cx, |pane, cx| {
                pane.skip_default_selection = false;
                pane.restore_selected_member(done.next, &edit.value, cx);
                pane.model.update(cx, |model, cx| model.set_saving(false, cx));
            });
        })
        .detach();
    }

    // ------------------------------------------------------------------------------------------- find

    /// Mod+F while the dialog is open (`valueSearchSupported = showMemberDetail || ...`): its find bar opens.
    pub fn focus_find(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let Some(dialog) = self.dialog().cloned() else { return false };
        dialog.update(cx, |dialog, cx| dialog.open_find(window, cx))
    }
}

// ---------------------------------------------------------------------------------------------------------
// The view
// ---------------------------------------------------------------------------------------------------------

impl CollectionPane {
    fn render_toolbar(&mut self, theme: &DbxTheme, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let kind = self.state.kind();
        let label = self.state.count_label_args();
        let count_text = match label.total {
            None => t_args(cx, kind.count_key(), &[("count", &label.loaded.to_string())]),
            Some(total) => {
                t_args(cx, kind.loaded_key(), &[("loaded", &label.loaded.to_string()), ("total", &total.to_string())])
            }
        };
        let focused = self.search_input.read(cx).focus_handle(cx).is_focused(window);
        let border = if focused { with_opacity(theme.primary, 0.6) } else { with_opacity(theme.border, 0.7) };
        let search = div()
            .id("redis-collection-search")
            .debug_selector(|| "redis-collection-search".into())
            .relative()
            .flex_1()
            .min_w_0()
            .max_w(ds(240.))
            .h(ds(24.))
            .rounded(theme.radius_md)
            .border_1()
            .border_color(border)
            .bg(theme.background)
            .overflow_hidden()
            // Escape clears the box and searches with no query.
            .capture_action(cx.listener(|this, _: &Escape, window, cx| {
                this.search_escape(window, cx);
                cx.stop_propagation();
            }))
            .child(div().absolute().left(ds(6.)).top(ds(5.)).child(icon(
                IconName::Search,
                12.,
                with_opacity(theme.muted_foreground, 0.8),
            )))
            .child(
                Input::new(&self.search_input)
                    .appearance(false)
                    .bordered(false)
                    .focus_bordered(false)
                    .h(ds(22.))
                    .pl(ds(22.))
                    .pr(ds(8.))
                    .text_size(ds(12.)),
            );
        let kind_hooks = self.kind.clone();
        let add_row = kind_hooks.add_row(window, cx);
        h_flex()
            .id("redis-collection-toolbar")
            .debug_selector(|| "redis-collection-toolbar".into())
            .w_full()
            .flex_none()
            .items_center()
            .gap(ds(8.))
            .px(ds(16.))
            .py(ds(6.))
            .border_b_1()
            .border_color(theme.border)
            .child(
                div()
                    .id("redis-collection-count")
                    .debug_selector(|| "redis-collection-count".into())
                    .flex_shrink_0()
                    .text_size(ds(12.))
                    .line_height(ds(16.))
                    .text_color(theme.muted_foreground)
                    .child(count_text),
            )
            .child(search)
            .child(div().flex_1())
            .children(add_row)
    }

    fn render_rows(&mut self, range: Range<usize>, window: &mut Window, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let theme = DbxTheme::get(cx);
        let weak = cx.weak_entity();
        let kind = self.kind.clone();
        let clickable = kind.row_clickable();
        let menu_row = self.copy_menu_row(cx);
        let mut rows = Vec::with_capacity(range.len());
        for position in range {
            let Some(&ix) = self.order.get(position) else { break };
            let Some(item) = self.state.items().get(ix) else { continue };
            let preview = self.previews.get(ix).cloned().unwrap_or_default();
            // Nothing here reads the member's bytes: the key and the text flag came with the preview.
            let selected = preview.key.as_ref().is_some_and(|key| self.is_selected(key, cx));
            let highlighted = kind.row_highlighted(item, selected);
            let identity = super::state::item_identity(item, ix);
            let ctx = RowCtx {
                pane: &weak,
                item,
                preview: &preview,
                ix,
                position,
                selected,
                menu_open: menu_row == Some(ix),
                theme: &theme,
            };
            let cells = kind.row(&ctx, window, cx);
            let selector = format!("redis-collection-row-{position}");
            let hover = with_opacity(theme.accent, 0.5);
            let shell = div()
                .id(SharedString::from(identity))
                .debug_selector(move || selector)
                .group(ROW_GROUP)
                .w_full()
                .h(ds(ROW_HEIGHT))
                .flex_none()
                .border_b_1()
                .border_color(theme.border)
                .font_family(EDITOR_FONT)
                .text_size(ds(14.))
                .text_color(theme.foreground)
                .when(highlighted, |row| row.bg(with_opacity(theme.accent, 0.6)))
                .hover(move |style| style.bg(hover))
                .when(clickable, |row| {
                    row.cursor_pointer().on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                        this.view_item(ix, window, cx);
                    }))
                })
                .child(cells);
            rows.push(shell.into_any_element());
        }
        rows
    }

    fn render_footer(&mut self, theme: &DbxTheme, cx: &mut Context<Self>) -> Option<AnyElement> {
        if !self.state.has_more() {
            return None;
        }
        let disabled = self.loading_more || self.search_loading;
        let loading = self.loading_more;
        let button = button_frame("redis-collection-load-more", ButtonVariant::Outline, disabled, theme)
            .w_full()
            .h(ds(28.))
            .gap(ds(6.))
            .text_size(ds(12.))
            .when(loading, |button| button.child(icon(IconName::LoaderCircle, 12., theme.foreground)))
            .child(t(cx, "redis.loadMoreKeys"));
        let button = if disabled { button } else { button.on_click(cx.listener(|this, _, _, cx| this.load_more(cx))) };
        Some(div().id("redis-collection-footer").w_full().flex_none().p(ds(8.)).child(button).into_any_element())
    }
}

impl Render for CollectionPane {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = DbxTheme::get(cx);
        let toolbar = self.render_toolbar(&theme, window, cx);
        let kind = self.kind.clone();
        let header = kind.header(&theme, cx);
        let footer = self.render_footer(&theme, cx);
        let count = self.order.len();
        let list = uniform_list(
            "redis-collection-rows",
            count,
            cx.processor(|this, range: Range<usize>, window, cx| this.render_rows(range, window, cx)),
        )
        .track_scroll(&self.scroll)
        .size_full();
        v_flex()
            .id("redis-collection-pane")
            .debug_selector(|| "redis-collection-pane".into())
            .relative()
            .size_full()
            .min_h_0()
            .overflow_hidden()
            .bg(theme.background)
            .child(self.menu.clone())
            .child(toolbar)
            .child(header)
            .child(
                div()
                    .id("redis-collection-list")
                    .debug_selector(|| "redis-collection-list".into())
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .child(list),
            )
            .children(footer)
    }
}

// ---------------------------------------------------------------------------------------------------------
// The body
// ---------------------------------------------------------------------------------------------------------

/// The `ValueBodyView` of a list, set, hash or zset key.
pub struct CollectionBody {
    pane: Entity<CollectionPane>,
    window: AnyWindowHandle,
}

impl CollectionBody {
    pub fn build(
        viewer: WeakEntity<RedisValueViewer>,
        backend: Rc<dyn RedisValueBackend>,
        key: KeyRef,
        value: &Arc<RedisValue>,
        window: &mut Window,
        cx: &mut App,
    ) -> Option<Rc<dyn ValueBodyView>> {
        let kind = CollectionKind::of_value(value)?;
        if matches!(value.data, RedisValueData::Unknown) {
            return None;
        }
        let pane = cx.new(|cx| CollectionPane::new(viewer, backend, key, kind, window, cx));
        pane.update(cx, |pane, cx| pane.apply_value(value, window, cx));
        Some(Rc::new(CollectionBody { pane, window: window.window_handle() }))
    }

    pub fn pane(&self) -> &Entity<CollectionPane> {
        &self.pane
    }
}

impl ValueBodyView for CollectionBody {
    fn view(&self) -> AnyView {
        self.pane.clone().into()
    }

    fn on_loaded(&self, value: &Arc<RedisValue>, cx: &mut App) {
        let (pane, value, window) = (self.pane.clone(), value.clone(), self.window);
        // The window is leased when a load lands inside one of its updates: wait for the cycle to end.
        cx.defer(move |cx| {
            let _ = window.update(cx, |_, window, cx| pane.update(cx, |pane, cx| pane.apply_value(&value, window, cx)));
        });
    }

    fn has_draft(&self, cx: &App) -> bool {
        self.pane.read(cx).has_draft(cx)
    }

    fn pause_inputs(&self, cx: &App) -> PauseInputs {
        self.pane.read(cx).pause_inputs(cx)
    }

    fn focus_find(&self, window: &mut Window, cx: &mut App) -> bool {
        self.pane.update(cx, |pane, cx| pane.focus_find(window, cx))
    }

    fn collection_items(&self, cx: &App) -> Option<CollectionItems> {
        Some(self.pane.read(cx).collection_items())
    }
}
