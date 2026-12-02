//! The hash rows of the collection frame (P5.3 Task 5): sortable Field and Value columns, the TTL column when the
//! server exposes hash field expiration, a resizable Field column, the add bar ("field" and "value" inputs, Set),
//! view, split copy and delete actions, and the member save (`RVV:419-428`, `:632-684`, `:1930-1957`,
//! `:2075-2135`, `:2382-2470`, `:3070-3161`).
//!
//! The sort is client-side over the loaded rows by the raw member text with `locale_compare`
//! (`localeCompare`, `RVV:672-684`); it sorts on the UI thread as Vue does (a very large member value makes a
//! value sort slow). A binary field is viewable and copyable, but its delete, TTL and edit controls are disabled
//! (`canDeleteHashItem`, `RVV:2186`).

use std::cell::{Cell, RefCell};
use std::ops::Deref;
use std::rc::Rc;

use futures::future::LocalBoxFuture;
use gpui_kit::component::h_flex;
use gpui_kit::{
    canvas, div, prelude::*, AnyElement, Bounds, ClickEvent, Context, CursorStyle, Entity, MouseButton, MouseDownEvent,
    MouseMoveEvent, MouseUpEvent, Pixels, SharedString, WeakEntity, Window,
};

use super::add_row::{run_add, AddRowBar, AddRowEvent, AddRowInput, AddRowSpec};
pub use super::copy_menu::copy_hash_row;
use super::copy_menu::hash_copy_button;
use super::default_rows::{actions_cell, cell, delete_button, view_button};
use super::frame::{CollectionPane, CollectionRowKind, MemberSaver, RowCtx, SaveDone};
use super::hash_ttl_dialog::start_edit_hash_field_ttl;
use super::member_model::{MemberContext, MemberEdit};
use super::state::{HashSortBy, Item, Sort, SortDir};
use crate::connection_dialog::widgets::{button_frame, icon, ButtonVariant};
use crate::diagram::model::locale_compare;
use crate::i18n::{t, tn};
use crate::icons::IconName;
use crate::query::rules::js_trim;
use crate::redis::keylist::ttl::format_ttl;
use crate::redis::value::backend::{KeyRef, RedisValueBackend};
use crate::redis::value::model::{blob_raw_text, blob_text};
use crate::theme::{with_opacity, DbxTheme};
use crate::widgets::value_view::text::sanitize_display_text;
use crate::workspace::metrics::{ds, ds_px_cx};
use crate::workspace::with_tooltip;

/// `hashFieldWidth` default (`RVV:189`).
pub const DEFAULT_FIELD_WIDTH: f32 = 280.;
const MIN_FIELD_WIDTH: f32 = 120.;
/// `clientWidth ?? 900` (`RVV:1931`).
const UNMEASURED_CONTAINER: f32 = 900.;
const ACTIONS_WIDTH: f32 = 84.;
/// `minmax(7rem, 9rem)`: the track takes its maximum while the row has room.
const TTL_WIDTH: f32 = 144.;
/// `minmax(12rem, 1fr)`.
const VALUE_MIN_WIDTH: f32 = 192.;
const TOAST_MS: u64 = 3_000;

// ---------------------------------------------------------------------------------------------------------
// Pure rules
// ---------------------------------------------------------------------------------------------------------

/// `toggleHashSort` (`RVV:419-428`): off -> asc -> desc -> off on the same column; another column starts asc.
pub fn toggle_hash_sort(sort: Sort, column: HashSortBy) -> Sort {
    if sort.hash_by == Some(column) && sort.hash_dir == SortDir::Desc {
        Sort { hash_by: None, ..sort }
    } else if sort.hash_by == Some(column) {
        Sort { hash_dir: SortDir::Desc, ..sort }
    } else {
        Sort { hash_by: Some(column), hash_dir: SortDir::Asc, ..sort }
    }
}

/// `sortedHashItems` (`RVV:672-684`): indices into `items`. A stable sort by the raw text with `localeCompare`;
/// descending flips the comparison (`* -1`), so equal rows keep their order in both directions.
pub fn sort_hash_items(items: &[Item], sort: Sort) -> Vec<usize> {
    let mut order: Vec<usize> = (0..items.len()).collect();
    let Some(column) = sort.hash_by else { return order };
    let texts: Vec<String> = items
        .iter()
        .map(|item| match item {
            Item::Hash(item) => blob_raw_text(match column {
                HashSortBy::Field => &item.field,
                HashSortBy::Value => &item.value,
            }),
            _ => String::new(),
        })
        .collect();
    let descending = sort.hash_dir == SortDir::Desc;
    order.sort_by(|&a, &b| {
        let ordering = locale_compare(&texts[a], &texts[b]);
        if descending {
            ordering.reverse()
        } else {
            ordering
        }
    });
    order
}

/// `clampHashFieldWidth` (`RVV:1934-1939`): at least 120, at most the container minus 220 (never below 120);
/// the container is 900 until measured.
pub fn clamp_hash_field_width(width: f32, container: Option<f32>) -> f32 {
    let container = container.filter(|width| *width > 0.).unwrap_or(UNMEASURED_CONTAINER);
    let max = MIN_FIELD_WIDTH.max(container - 220.);
    width.max(MIN_FIELD_WIDTH).min(max)
}

/// A field whose text is `""` (a lone byte order mark reads as empty too): only a blob this short can be.
fn is_empty_text(blob: &dbx_core::db::redis_driver::RedisBlob) -> bool {
    blob.raw_base64.len() <= 8 && blob_text(blob).is_some_and(|text| text.is_empty())
}

/// `hashFieldTtlSupported` (`RVV:632-635`): some loaded row carries a field TTL.
pub fn hash_ttl_supported(items: &[Item]) -> bool {
    items.iter().any(|item| matches!(item, Item::Hash(item) if item.field_ttl.is_some()))
}

/// `hashFieldTtlLabel` (`RVV:2387-2391`) as `(locale key or text)`: `-` without a TTL, `redis.noExpiry` for -1,
/// else `formatTtl` (`-` when it has no unit).
pub fn hash_field_ttl_label(ttl: Option<i64>, cx: &gpui_kit::App) -> String {
    match ttl {
        None => "-".into(),
        Some(-1) => t(cx, "redis.noExpiry").to_string(),
        Some(ttl) => {
            let tr = |key: &str, n: i64| tn(cx, key, n, &[]).to_string();
            format_ttl(ttl, &tr).unwrap_or_else(|| "-".into())
        }
    }
}

// ---------------------------------------------------------------------------------------------------------
// The kind
// ---------------------------------------------------------------------------------------------------------

/// The state the header, the rows and the drag handlers share (closures are `'static`, the kind is `&self`).
pub struct HashState {
    sort: Cell<Sort>,
    field_width: Cell<f32>,
    ttl_supported: Cell<bool>,
    /// `(pointer x in window px, field width in design px)` while the resize handle is held.
    drag: Cell<Option<(f32, f32)>>,
    /// The header's bounds as last painted (`hashTableRef.clientWidth`).
    container: Rc<Cell<Bounds<Pixels>>>,
    bar: RefCell<Option<Entity<AddRowBar>>>,
}

impl HashState {
    /// The Field column's width in design px.
    pub fn field_width(&self) -> f32 {
        self.field_width.get()
    }

    /// `resizeHashColumns` (`RVV:1946-1950`): `start width + delta`, clamped by the measured container.
    pub fn resize_by(&self, delta_design_px: f32, container_design_px: Option<f32>) -> f32 {
        let start = self.drag.get().map_or(self.field_width.get(), |(_, width)| width);
        let width = clamp_hash_field_width(start + delta_design_px, container_design_px);
        self.field_width.set(width);
        width
    }

    pub fn is_ttl_supported(&self) -> bool {
        self.ttl_supported.get()
    }

    /// The add bar (a test seam).
    pub fn add_bar(&self) -> Option<Entity<AddRowBar>> {
        self.bar.borrow().clone()
    }
}

pub struct HashRows(Rc<HashState>);

impl HashRows {
    pub fn new() -> Self {
        HashRows(Rc::new(HashState {
            sort: Cell::new(Sort::default()),
            field_width: Cell::new(DEFAULT_FIELD_WIDTH),
            ttl_supported: Cell::new(false),
            drag: Cell::new(None),
            container: Rc::default(),
            bar: RefCell::new(None),
        }))
    }
}

impl Default for HashRows {
    fn default() -> Self {
        Self::new()
    }
}

impl Deref for HashRows {
    type Target = HashState;
    fn deref(&self) -> &HashState {
        &self.0
    }
}

/// `toggleHashSort` on the pane: the kind's copy and the pane's state change together, then the order refreshes.
fn toggle_sort(state: &HashState, column: HashSortBy, pane: &mut CollectionPane, cx: &mut Context<CollectionPane>) {
    let next = toggle_hash_sort(pane.state().sort(), column);
    state.sort.set(next);
    pane.set_sort(next, cx);
}

/// `hashSet` (`RVV:2457-2466`).
fn submit(pane: &mut CollectionPane, bar: &Entity<AddRowBar>, window: &mut Window, cx: &mut Context<CollectionPane>) {
    let values = bar.read(cx).values(cx);
    let field = values.first().cloned().unwrap_or_default();
    let value = values.get(1).cloned().unwrap_or_default();
    if js_trim(&field).is_empty() {
        let message = t(cx, "redis.fieldRequired");
        pane.toast(message, TOAST_MS, cx);
        return;
    }
    let write = pane.backend().hash_set(pane.key().clone(), field, value);
    run_add(pane, bar, write, window, cx);
}

impl HashRows {
    /// A sortable header cell: the label and the sort arrow, one `.hover()` on the cell.
    fn sort_header(
        &self,
        id: &'static str,
        label: &'static str,
        column: HashSortBy,
        width: Option<f32>,
        border_right: bool,
        theme: &DbxTheme,
        cx: &mut Context<CollectionPane>,
    ) -> gpui_kit::Stateful<gpui_kit::Div> {
        let sort = self.sort.get();
        let name = if sort.hash_by == Some(column) {
            match sort.hash_dir {
                SortDir::Asc => IconName::ArrowUp,
                SortDir::Desc => IconName::ArrowDown,
            }
        } else {
            IconName::ArrowUpDown
        };
        let color = if sort.hash_by == Some(column) {
            theme.muted_foreground
        } else {
            with_opacity(theme.muted_foreground, 0.4)
        };
        let state = self.0.clone();
        cell(width, border_right, theme)
            .id(id)
            .debug_selector(move || id.to_string())
            .relative()
            .gap(ds(4.))
            .py(ds(4.))
            .text_size(ds(12.))
            .line_height(ds(16.))
            .font_weight(gpui_kit::FontWeight::MEDIUM)
            .text_color(theme.muted_foreground)
            .cursor_pointer()
            .hover({
                let accent = with_opacity(theme.accent, 0.5);
                move |style| style.bg(accent)
            })
            .child(label)
            .child(icon(name, 12., color))
            .on_click(cx.listener(move |pane, _: &ClickEvent, _, cx| toggle_sort(&state, column, pane, cx)))
    }
}

impl CollectionRowKind for HashRows {
    fn attach(&self, _pane: &WeakEntity<CollectionPane>, window: &mut Window, cx: &mut Context<CollectionPane>) {
        let spec = AddRowSpec {
            inputs: vec![
                AddRowInput { placeholder: "field", width: 96. },
                AddRowInput { placeholder: "value", width: 128. },
            ],
            button: "Set",
        };
        let bar = cx.new(|cx| AddRowBar::new(spec, window, cx));
        cx.subscribe_in(&bar, window, |pane, bar, event: &AddRowEvent, window, cx| {
            let AddRowEvent::Submit = event;
            submit(pane, bar, window, cx);
        })
        .detach();
        *self.bar.borrow_mut() = Some(bar);
    }

    fn header(&self, theme: &DbxTheme, cx: &mut Context<CollectionPane>) -> AnyElement {
        let state = self.0.clone();
        let field = self
            .sort_header(
                "redis-hash-sort-field",
                "Field",
                HashSortBy::Field,
                Some(state.field_width.get()),
                true,
                theme,
                cx,
            )
            .child(self.resize_handle(cx));
        let value = self
            .sort_header("redis-hash-sort-value", "Value", HashSortBy::Value, None, false, theme, cx)
            .min_w(ds(VALUE_MIN_WIDTH));
        let container = state.container.clone();
        let dragging = state.drag.get().is_some();
        let (move_state, up_state) = (state.clone(), state.clone());
        let move_pane = cx.weak_entity();
        let up_pane = cx.weak_entity();
        let probe = canvas(
            move |bounds, _, _| container.set(bounds),
            move |_, _, window, _| {
                if !dragging {
                    return;
                }
                window.set_window_cursor_style(CursorStyle::ResizeColumn);
                let (state, pane) = (move_state.clone(), move_pane.clone());
                window.on_mouse_event(move |event: &MouseMoveEvent, phase, _, cx| {
                    if !phase.capture() {
                        return;
                    }
                    let Some((start_x, _)) = state.drag.get() else { return };
                    let scale = f32::from(ds_px_cx(1., cx)).max(0.01);
                    let delta = (f32::from(event.position.x) - start_x) / scale;
                    let container = f32::from(state.container.get().size.width) / scale;
                    state.resize_by(delta, Some(container));
                    let _ = pane.update(cx, |_, cx| cx.notify());
                });
                let (state, pane) = (up_state.clone(), up_pane.clone());
                window.on_mouse_event(move |_: &MouseUpEvent, phase, _, cx| {
                    if phase.capture() && state.drag.get().is_some() {
                        state.drag.set(None);
                        let _ = pane.update(cx, |_, cx| cx.notify());
                    }
                });
            },
        )
        .absolute()
        .top_0()
        .left_0()
        .size_full();
        h_flex()
            .id("redis-collection-header")
            .debug_selector(|| "redis-collection-header".into())
            .relative()
            .w_full()
            .flex_none()
            .border_b_1()
            .border_color(theme.border)
            .bg(with_opacity(theme.muted, 0.5))
            .child(field)
            .child(value)
            .when(state.ttl_supported.get(), |header| {
                header.child(
                    super::default_rows::header_cell("", Some(TTL_WIDTH), false, theme)
                        .debug_selector(|| "redis-hash-ttl-header".into())
                        .child(t(cx, "redis.columnTTL")),
                )
            })
            .child(div().flex_none().w(ds(ACTIONS_WIDTH)))
            .child(probe)
            .into_any_element()
    }

    fn row(&self, ctx: &RowCtx<'_>, _window: &mut Window, cx: &mut Context<CollectionPane>) -> AnyElement {
        let theme = ctx.theme;
        // The text flag came with the page's previews (no decode per frame); `""` reads as absent, as in Vue's
        // `if (!field) return` and `v-if="redisBlobText(field) && ..."`.
        let (has_field, field_ttl) = match ctx.item {
            Item::Hash(item) => (ctx.preview.text_ok && !is_empty_text(&item.field), item.field_ttl),
            _ => (false, None),
        };
        let ix = ctx.ix;
        let delete = delete_button(
            ctx,
            !ctx.preview.text_ok,
            move |pane, window, cx| {
                let Some(Item::Hash(item)) = pane.state().items().get(ix) else { return };
                let Some(field) = blob_text(&item.field).filter(|field| !field.is_empty()) else { return };
                let shown = sanitize_display_text(&field);
                pane.request_member_delete(
                    "dangerDialog.redisHashFieldDetails",
                    vec![("field", shown)],
                    move |backend: &Rc<dyn RedisValueBackend>, key: &KeyRef| backend.hash_del(key.clone(), field),
                    window,
                    cx,
                );
            },
            cx,
        );
        let ttl_cell = self.ttl_supported.get().then(|| {
            let cell = div()
                .id(SharedString::from(format!("redis-row-ttl-cell-{}", ctx.position)))
                .h_full()
                .w(ds(TTL_WIDTH))
                .flex_none()
                .px(ds(8.))
                .flex()
                .items_center()
                .min_w_0();
            match (has_field, field_ttl) {
                (true, Some(ttl)) => {
                    let label = hash_field_ttl_label(field_ttl, cx);
                    let button = button_frame(
                        SharedString::from(format!("redis-row-ttl-{}", ctx.position)),
                        ButtonVariant::Ghost,
                        false,
                        theme,
                    )
                    .h(ds(24.))
                    .min_w_0()
                    .max_w_full()
                    .justify_start()
                    .px(ds(6.))
                    .text_size(ds(12.))
                    .text_color(theme.muted_foreground)
                    .child(div().overflow_hidden().whitespace_nowrap().text_ellipsis().child(label))
                    .on_click(cx.listener(move |pane, _: &ClickEvent, window, cx| {
                        cx.stop_propagation();
                        let Some(Item::Hash(item)) = pane.state().items().get(ix) else { return };
                        let Some(field) = blob_text(&item.field).filter(|field| !field.is_empty()) else { return };
                        start_edit_hash_field_ttl(pane, field, ttl, window, cx);
                    }));
                    cell.child(with_tooltip(button, true, t(cx, "redis.expiry")))
                }
                _ => cell.child(div().px(ds(6.)).text_size(ds(12.)).text_color(theme.muted_foreground).child("-")),
            }
        });
        h_flex()
            .size_full()
            .items_center()
            .child(
                cell(Some(self.field_width.get()), true, theme)
                    .text_color(gpui_kit::rgb(0x3b82f6))
                    .child(ctx.preview.primary.clone()),
            )
            .child(
                cell(None, false, theme)
                    .min_w(ds(VALUE_MIN_WIDTH))
                    .text_color(theme.muted_foreground)
                    .child(ctx.preview.secondary.clone()),
            )
            .children(ttl_cell)
            .child(
                actions_cell(ACTIONS_WIDTH).child(view_button(ctx, cx)).child(hash_copy_button(ctx, cx)).child(delete),
            )
            .into_any_element()
    }

    fn add_row(&self, _window: &mut Window, _cx: &mut Context<CollectionPane>) -> Option<AnyElement> {
        self.bar.borrow().clone().map(|bar| bar.into_any_element())
    }

    /// `sortedHashItems`, and the TTL column's visibility follows the rows now loaded.
    fn sorted(&self, items: &[Item]) -> Vec<usize> {
        self.ttl_supported.set(hash_ttl_supported(items));
        sort_hash_items(items, self.sort.get())
    }

    fn saver(&self) -> Option<Rc<dyn MemberSaver>> {
        Some(Rc::new(HashSaver))
    }
}

impl HashRows {
    /// The invisible column-resize handle on the Field cell's right edge (`cursor-col-resize`). Its press stops
    /// there, so a drag never toggles the sort.
    fn resize_handle(&self, cx: &mut Context<CollectionPane>) -> impl IntoElement {
        let state = self.0.clone();
        div()
            .id("redis-hash-resize")
            .debug_selector(|| "redis-hash-resize".into())
            .absolute()
            .top_0()
            .right_0()
            .h_full()
            .w(ds(6.))
            .cursor_col_resize()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |pane, event: &MouseDownEvent, _, cx| {
                    cx.stop_propagation();
                    state.drag.set(Some((f32::from(event.position.x), state.field_width.get())));
                    let _ = pane;
                    cx.notify();
                }),
            )
    }
}

// ---------------------------------------------------------------------------------------------------------
// The save
// ---------------------------------------------------------------------------------------------------------

/// `saveMemberEdit`'s hash arm (`RVV:2106-2113`): `hash_field_update(old, new, value)`; the dialog context
/// becomes the new field. The empty-field check and the JSON compaction ran in `request_save`.
pub struct HashSaver;

impl MemberSaver for HashSaver {
    fn save(
        &self,
        backend: &Rc<dyn RedisValueBackend>,
        key: &KeyRef,
        edit: &MemberEdit,
    ) -> LocalBoxFuture<'static, Result<SaveDone, String>> {
        // `if (context.field == null) return`.
        let MemberContext::Hash { field: Some(old), .. } = &edit.context else {
            return Box::pin(async { Err(String::new()) });
        };
        let new_field = edit.field.clone().unwrap_or_else(|| old.clone());
        let write = backend.hash_field_update(key.clone(), old.clone(), new_field.clone(), edit.value.clone());
        Box::pin(async move {
            write.await?;
            Ok(SaveDone { next: MemberContext::Hash { field: Some(new_field), can_edit: true }, warning: None })
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sort_toggle_cycles_asc_desc_off() {
        let off = Sort::default();
        let asc = toggle_hash_sort(off, HashSortBy::Field);
        assert_eq!((asc.hash_by, asc.hash_dir), (Some(HashSortBy::Field), SortDir::Asc));
        let desc = toggle_hash_sort(asc, HashSortBy::Field);
        assert_eq!((desc.hash_by, desc.hash_dir), (Some(HashSortBy::Field), SortDir::Desc));
        assert_eq!(toggle_hash_sort(desc, HashSortBy::Field).hash_by, None);
        // Another column restarts ascending.
        let value = toggle_hash_sort(desc, HashSortBy::Value);
        assert_eq!((value.hash_by, value.hash_dir), (Some(HashSortBy::Value), SortDir::Asc));
    }

    #[test]
    fn clamp_follows_vue() {
        assert_eq!(clamp_hash_field_width(50., Some(1000.)), 120.);
        assert_eq!(clamp_hash_field_width(900., Some(1000.)), 780.);
        assert_eq!(clamp_hash_field_width(300., Some(1000.)), 300.);
        // A narrow container never pushes the maximum under 120.
        assert_eq!(clamp_hash_field_width(500., Some(200.)), 120.);
        // Unmeasured: 900 wide.
        assert_eq!(clamp_hash_field_width(2000., None), 680.);
    }
}
