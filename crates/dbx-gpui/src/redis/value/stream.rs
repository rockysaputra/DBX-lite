//! The Stream data tab of the Redis value viewer (P5.3 Task 7): the tab strip, the entry rows and "Load more".
//!
//! Vue: `RedisValueViewer.vue:114-117` (state), `:663-670` (rows), `:808-875` (`replaceStreamEntries`,
//! `loadMoreStreamEntries`), `:2171-2178`, `:3242-3260` (tab strip), `:3262-3315` (entries, load more).
//!
//! Entries are measured rows on a gpui `list()` (R3): the list builds only the rows on screen and its overdraw.
//! `stream_gen` is the Vue `streamEntriesRequestId`: a foreground reload and every "Load more" bump it, and an
//! answer for an older value drops (rule 1). The Consumer Groups tab is cut (R10): drawn disabled.
//!
//! Layout contract (Build 4): the root is `size_full().min_h_0()`, the tab strip `flex_none`, the list box
//! `flex_1().min_h_0()` with the `list()` filling it, the footer `flex_none`.
//!
//! Logs and `Debug` carry counts only (rule 7).

use std::fmt;
use std::rc::Rc;
use std::sync::Arc;

use dbx_app::redis::{RedisStreamEntry, RedisValue, RedisValueData};
use gpui_kit::component::{h_flex, v_flex};
use gpui_kit::{
    div, list, prelude::*, AnyElement, AnyView, App, ClickEvent, ClipboardItem, Context, Entity, ListAlignment,
    ListState, Render, SharedString, Subscription, WeakEntity, Window,
};

use super::backend::{KeyRef, RedisValueBackend};
use super::collection::frame::{row_action_button, ROW_GROUP};
use super::collection::member_dialog::{open_member_dialog, MemberDialog, MemberDialogEvent};
use super::collection::member_model::{MemberContext, MemberModel, MemberModelEvent, MemberValue, Selected};
use super::collection::state::MemberKey;
use super::model::{member_copy_text, Member};
use super::refresh::PauseInputs;
use super::viewer::{RedisValueViewer, ValueBodyView, ValueViewerEvent};
use crate::connection_dialog::widgets::{button_frame, icon, ButtonVariant};
use crate::i18n::t;
use crate::icons::IconName;
use crate::theme::{with_opacity, DbxTheme};
use crate::workspace::metrics::{ds, ds_px};
use crate::workspace::with_tooltip;

/// A row shows one line of a field: at most this many characters (the rest is the dialog's).
pub const FIELD_PREVIEW_CHARS: usize = 256;
const ERROR_TOAST_MS: u64 = 3_000;
const COPIED_TOAST_MS: u64 = 2_000;
const EDITOR_FONT: &str = "Menlo";
/// `text-blue-500`.
const FIELD_NAME_COLOR: u32 = 0x3b82f6;

/// One bounded line of a field's text (the cell truncates it further).
fn line_text(text: &str) -> String {
    text.chars().take(FIELD_PREVIEW_CHARS).map(|c| if c.is_control() { ' ' } else { c }).collect()
}

pub struct StreamPane {
    viewer: WeakEntity<RedisValueViewer>,
    backend: Rc<dyn RedisValueBackend>,
    key: KeyRef,
    /// `streamEntries`.
    entries: Vec<RedisStreamEntry>,
    /// `streamEntriesCursor`.
    cursor: Option<String>,
    /// `streamEntriesLoadingMore`.
    loading_more: bool,
    /// `streamEntriesRequestId`.
    stream_gen: u64,
    list_state: ListState,
    model: Entity<MemberModel>,
    dialog: Option<(Entity<MemberDialog>, Subscription)>,
    _model_subscription: Subscription,
}

impl fmt::Debug for StreamPane {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("StreamPane")
            .field("entries", &self.entries.len())
            .field("has_cursor", &self.cursor.is_some())
            .field("loading_more", &self.loading_more)
            .finish()
    }
}

impl StreamPane {
    pub fn new(
        viewer: WeakEntity<RedisValueViewer>,
        backend: Rc<dyn RedisValueBackend>,
        key: KeyRef,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let model = cx.new(MemberModel::new);
        let subscription = cx.subscribe(&model, |this, _, event: &MemberModelEvent, cx| {
            if let MemberModelEvent::Toast(text, ms) = event {
                this.toast(text.clone(), *ms, cx);
            }
        });
        StreamPane {
            viewer,
            backend,
            key,
            entries: Vec::new(),
            cursor: None,
            loading_more: false,
            stream_gen: 0,
            list_state: ListState::new(0, ListAlignment::Top, ds_px(600., window)),
            model,
            dialog: None,
            _model_subscription: subscription,
        }
    }

    // ----------------------------------------------------------------------------------------------- reads

    pub fn entries(&self) -> &[RedisStreamEntry] {
        &self.entries
    }

    pub fn next_cursor(&self) -> Option<&str> {
        self.cursor.as_deref()
    }

    pub fn is_loading_more(&self) -> bool {
        self.loading_more
    }

    pub fn stream_gen(&self) -> u64 {
        self.stream_gen
    }

    pub fn list_state(&self) -> &ListState {
        &self.list_state
    }

    pub fn model(&self) -> &Entity<MemberModel> {
        &self.model
    }

    pub fn dialog(&self) -> Option<&Entity<MemberDialog>> {
        self.dialog.as_ref().map(|(dialog, _)| dialog)
    }

    /// Rule 6: a stream pauses auto-refresh only for its detail dialog (`showMemberDetail`).
    pub fn pause_inputs(&self, cx: &App) -> PauseInputs {
        PauseInputs { member_dialog: self.model.read(cx).dialog_open(), ..PauseInputs::default() }
    }

    fn viewer_loading(&self, cx: &App) -> bool {
        self.viewer.read_with(cx, |viewer, _| viewer.is_loading()).unwrap_or(false)
    }

    // -------------------------------------------------------------------------------------------- entries

    /// `replaceStreamEntries` (`RVV:808-818`): the first page and the cursor come from the loaded value, and the
    /// generation bumps so a late "Load more" page drops.
    pub fn replace_entries(&mut self, value: &RedisValue, cx: &mut Context<Self>) {
        self.stream_gen += 1;
        self.loading_more = false;
        let (entries, cursor) = match &value.data {
            RedisValueData::Stream { entries, next_cursor, .. } => (entries.clone(), next_cursor.clone()),
            _ => (Vec::new(), None),
        };
        self.cursor = cursor;
        self.sync_list(entries);
        self.select_default_field(cx);
        cx.notify();
    }

    /// `selectDefaultMember` for a stream (`RVV:2160-2165`): the first field of the first entry, or none. The
    /// dialog stays closed; the row only paints as selected.
    fn select_default_field(&mut self, cx: &mut Context<Self>) {
        let selected = self.entries.first().and_then(|entry| Self::selected_field(entry, 0));
        match selected {
            Some(selected) => self.model.update(cx, |model, cx| model.select_member(selected, cx)),
            None => self.model.update(cx, |model, cx| model.clear_selected(cx)),
        }
    }

    /// What `viewMember(field, value, { kind: "stream", field, canEdit: false }, identity)` selects.
    fn selected_field(entry: &RedisStreamEntry, field_ix: usize) -> Option<Selected> {
        let field = entry.fields.get(field_ix)?;
        Some(Selected {
            title: field.field.clone().into(),
            value: MemberValue::Text(Arc::from(field.value.as_str())),
            key: Some(Self::field_identity(entry, field_ix)),
            context: MemberContext::Stream { field: field.field.clone() },
        })
    }

    /// Replaces the entries and brings the measured list in line: a changed count splices the middle, an entry
    /// whose field count changed is measured again (`size-dependencies`, `RVV:3266`).
    fn sync_list(&mut self, entries: Vec<RedisStreamEntry>) {
        let old = std::mem::replace(&mut self.entries, entries);
        let new = &self.entries;
        if self.list_state.item_count() != old.len() {
            self.list_state.reset(new.len());
            return;
        }
        let same = |a: &RedisStreamEntry, b: &RedisStreamEntry| a.id == b.id && a.fields.len() == b.fields.len();
        let prefix = old.iter().zip(new).take_while(|(a, b)| same(a, b)).count();
        let suffix = old[prefix..].iter().rev().zip(new[prefix..].iter().rev()).take_while(|(a, b)| same(a, b)).count();
        let (old_end, new_end) = (old.len() - suffix, new.len() - suffix);
        if old_end != new_end || prefix != old_end {
            self.list_state.splice(prefix..old_end, new_end - prefix);
        }
        // Entries kept in place whose field count changed under the same id.
        for (ix, (a, b)) in old.iter().zip(new).enumerate() {
            if a.id == b.id && a.fields.len() != b.fields.len() && ix < new.len() {
                self.list_state.remeasure_items(ix..ix + 1);
            }
        }
    }

    /// `loadMoreStreamEntries` (`RVV:857-873`): only with a cursor, not while the viewer loads, not twice.
    pub fn load_more_entries(&mut self, cx: &mut Context<Self>) {
        let Some(cursor) = self.cursor.clone() else { return };
        if self.loading_more || self.viewer_loading(cx) {
            return;
        }
        self.stream_gen += 1;
        let generation = self.stream_gen;
        self.loading_more = true;
        let read = self.backend.stream_entries(self.key.clone(), Some(cursor));
        cx.notify();
        cx.spawn(async move |this, cx| {
            let result = read.await;
            let _ = this.update(cx, |pane, cx| pane.finish_more(generation, result, cx));
        })
        .detach();
    }

    fn finish_more(
        &mut self,
        generation: u64,
        result: Result<dbx_core::db::redis_driver::RedisStreamPage, String>,
        cx: &mut Context<Self>,
    ) {
        // A reload or another page owns the entries now: this answer writes nothing (rule 1). Every change of the
        // cursor bumps `stream_gen` (`replace_entries`, `load_more_entries`), so the generation also stands for Vue's
        // "the cursor is still the one this page was read from" check (`RVV:865`).
        if generation != self.stream_gen {
            return;
        }
        self.loading_more = false;
        match result {
            Err(message) => self.toast(message, ERROR_TOAST_MS, cx),
            Ok(page) => {
                let mut entries = std::mem::take(&mut self.entries);
                let old_len = entries.len();
                entries.extend(page.entries);
                self.cursor = page.next_cursor;
                self.entries = entries;
                let new_len = self.entries.len();
                if self.list_state.item_count() == old_len {
                    self.list_state.splice(old_len..old_len, new_len - old_len);
                } else {
                    self.list_state.reset(new_len);
                }
                // Copy value and copy insert statement read the loaded entries (`RVV:1743`, `:1830`).
                let all = self.entries.clone();
                self.with_viewer(cx, move |viewer, cx| viewer.set_stream_entries(all, cx));
            }
        }
        cx.notify();
    }

    // ------------------------------------------------------------------------------------------ viewer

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

    // ------------------------------------------------------------------------------------------ fields

    fn field_identity(entry: &RedisStreamEntry, field_index: usize) -> MemberKey {
        MemberKey::Stream(entry.id.clone(), field_index)
    }

    /// `viewMember(field, value, { kind: "stream", field, canEdit: false }, identity)`: selects the field and
    /// opens the member dialog, read only.
    pub fn view_field(&mut self, entry_ix: usize, field_ix: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(selected) = self.entries.get(entry_ix).and_then(|entry| Self::selected_field(entry, field_ix)) else {
            return;
        };
        self.model.update(cx, |model, cx| {
            model.view_member(selected, cx);
        });
        self.open_dialog(window, cx);
    }

    fn open_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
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

    /// `copyMember(field.value)`: the value goes to the clipboard and `redis.copied` shows.
    pub fn copy_field(&mut self, entry_ix: usize, field_ix: usize, cx: &mut Context<Self>) {
        let Some(field) = self.entries.get(entry_ix).and_then(|entry| entry.fields.get(field_ix)) else { return };
        let text = member_copy_text(Member::Text(&field.value));
        cx.write_to_clipboard(ClipboardItem::new_string(text));
        let message = t(cx, "redis.copied");
        self.toast(message, COPIED_TOAST_MS, cx);
    }

    // ------------------------------------------------------------------------------------------ render

    fn render_entry(&mut self, ix: usize, cx: &mut Context<Self>) -> AnyElement {
        let theme = DbxTheme::get(cx);
        let Some(entry) = self.entries.get(ix) else { return div().into_any_element() };
        let hover = with_opacity(theme.accent, 0.5);
        let selected_bg = with_opacity(theme.accent, 0.6);
        let id_line = div()
            .mb(ds(4.))
            .text_size(ds(12.))
            .text_color(theme.muted_foreground)
            .child(SharedString::from(entry.id.clone()));
        let mut fields = Vec::with_capacity(entry.fields.len());
        for (fi, field) in entry.fields.iter().enumerate() {
            let selected = self.model.read(cx).is_selected(&Self::field_identity(entry, fi));
            let selector = format!("redis-stream-field-{ix}-{fi}");
            let actions = h_flex()
                .flex_none()
                .w(ds(56.))
                .justify_end()
                .gap(ds(4.))
                .child(with_tooltip(
                    row_action_button(format!("redis-stream-view-{ix}-{fi}"), IconName::Eye, false, false, &theme)
                        .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                            cx.stop_propagation();
                            this.view_field(ix, fi, window, cx);
                        })),
                    true,
                    t(cx, "redis.viewMember"),
                ))
                .child(with_tooltip(
                    row_action_button(format!("redis-stream-copy-{ix}-{fi}"), IconName::Copy, false, false, &theme)
                        .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                            cx.stop_propagation();
                            this.copy_field(ix, fi, cx);
                        })),
                    true,
                    t(cx, "redis.copyMember"),
                ));
            fields.push(
                h_flex()
                    .id(SharedString::from(format!("redis-stream-field-row-{ix}-{fi}")))
                    .debug_selector(move || selector)
                    .group(ROW_GROUP)
                    .w_full()
                    .gap(ds(12.))
                    .py(ds(2.))
                    .cursor_pointer()
                    .when(selected, |row| row.bg(selected_bg))
                    .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| this.view_field(ix, fi, window, cx)))
                    .child(
                        div()
                            .flex_basis(ds(0.))
                            .flex_grow(0.35)
                            .min_w(ds(96.))
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_ellipsis()
                            .text_color(gpui_kit::rgb(FIELD_NAME_COLOR))
                            .child(SharedString::from(line_text(&field.field))),
                    )
                    .child(
                        div()
                            .flex_basis(ds(0.))
                            .flex_grow(1.)
                            .min_w_0()
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_ellipsis()
                            .text_color(theme.muted_foreground)
                            .child(SharedString::from(line_text(&field.value))),
                    )
                    .child(actions),
            );
        }
        let selector = format!("redis-stream-entry-{ix}");
        v_flex()
            .id(SharedString::from(format!("redis-stream-entry-row-{ix}")))
            .debug_selector(move || selector)
            .w_full()
            .px(ds(16.))
            .py(ds(8.))
            .border_b_1()
            .border_color(theme.border)
            .font_family(EDITOR_FONT)
            .text_size(ds(14.))
            .text_color(theme.foreground)
            .hover(move |style| style.bg(hover))
            .child(id_line)
            .children(fields)
            .into_any_element()
    }

    fn render_tabs(&self, theme: &DbxTheme, cx: &App) -> AnyElement {
        let tab = |id: &'static str| {
            div()
                .id(id)
                .debug_selector(move || id.into())
                .h_full()
                .flex_none()
                .px(ds(12.))
                .flex()
                .items_center()
                .text_size(ds(12.))
                .border_b_2()
        };
        let data = tab("redis-stream-tab-data")
            .border_color(theme.foreground)
            .text_color(theme.foreground)
            .child(t(cx, "redis.streamData"));
        // R10: the Consumer Groups tab is cut; it is drawn and does nothing.
        let groups = tab("redis-stream-tab-groups")
            .border_color(gpui_kit::rgba(0x00000000))
            .text_color(theme.muted_foreground)
            .opacity(0.5)
            .cursor_not_allowed()
            .child(t(cx, "redis.consumerGroups"));
        h_flex()
            .id("redis-stream-tabs")
            .debug_selector(|| "redis-stream-tabs".into())
            .h(ds(36.))
            .flex_none()
            .w_full()
            .items_stretch()
            .border_b_1()
            .border_color(theme.border)
            .px(ds(16.))
            .child(data)
            .child(groups)
            .into_any_element()
    }

    fn render_footer(&mut self, theme: &DbxTheme, cx: &mut Context<Self>) -> Option<AnyElement> {
        self.cursor.as_ref()?;
        let loading = self.loading_more;
        let disabled = loading || self.viewer_loading(cx);
        let button = button_frame("redis-stream-more", ButtonVariant::Outline, disabled, theme)
            .w_full()
            .h(ds(28.))
            .gap(ds(6.))
            .text_size(ds(12.))
            .when(loading, |button| button.child(icon(IconName::LoaderCircle, 12., theme.foreground)))
            .child(t(cx, "redis.loadMoreEntries"));
        let button =
            if disabled { button } else { button.on_click(cx.listener(|this, _, _, cx| this.load_more_entries(cx))) };
        Some(
            div()
                .id("redis-stream-footer")
                .w_full()
                .flex_none()
                .border_t_1()
                .border_color(theme.border)
                .p(ds(8.))
                .child(button)
                .into_any_element(),
        )
    }
}

impl Render for StreamPane {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = DbxTheme::get(cx);
        let tabs = self.render_tabs(&theme, cx);
        let footer = self.render_footer(&theme, cx);
        let rows =
            list(self.list_state.clone(), cx.processor(|this, ix: usize, _window, cx| this.render_entry(ix, cx)))
                .size_full();
        v_flex()
            .id("redis-stream-pane")
            .debug_selector(|| "redis-stream-pane".into())
            .relative()
            .size_full()
            .min_h_0()
            .overflow_hidden()
            .bg(theme.background)
            .child(tabs)
            .child(
                div()
                    .id("redis-stream-list")
                    .debug_selector(|| "redis-stream-list".into())
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .child(rows),
            )
            .children(footer)
    }
}

// ---------------------------------------------------------------------------------------------------------
// The body
// ---------------------------------------------------------------------------------------------------------

/// The `ValueBodyView` of a stream key.
pub struct StreamBody {
    pane: Entity<StreamPane>,
}

impl StreamBody {
    pub fn build(
        viewer: WeakEntity<RedisValueViewer>,
        backend: Rc<dyn RedisValueBackend>,
        key: KeyRef,
        value: &Arc<RedisValue>,
        window: &mut Window,
        cx: &mut App,
    ) -> Rc<dyn ValueBodyView> {
        let pane = cx.new(|cx| StreamPane::new(viewer, backend, key, window, cx));
        pane.update(cx, |pane, cx| pane.replace_entries(value, cx));
        Rc::new(StreamBody { pane })
    }

    pub fn pane(&self) -> &Entity<StreamPane> {
        &self.pane
    }
}

impl ValueBodyView for StreamBody {
    fn view(&self) -> AnyView {
        self.pane.clone().into()
    }

    fn on_loaded(&self, value: &Arc<RedisValue>, cx: &mut App) {
        self.pane.update(cx, |pane, cx| pane.replace_entries(value, cx));
    }

    fn has_draft(&self, _cx: &App) -> bool {
        false
    }

    fn pause_inputs(&self, cx: &App) -> PauseInputs {
        self.pane.read(cx).pause_inputs(cx)
    }
}
