//! Create Database (`SidebarTreeItemDialogs.vue:512-622`, `SD:144-166`), without the user
//! authorization section (ruling R6: its user providers are the P6 user admin).
//!
//! - [`CreateDatabaseDialog`] (`sm:max-w-[400px]`): the name input (Enter previews), the charset and
//!   collation selects when the connection offers them (`canSetCreateDatabaseCharset`), and the footer
//!   `dangerDialog.cancel` / `contextMenu.previewCreateDatabaseSql` (disabled while the trimmed name is
//!   blank). The owner hides it while the preview shows and shows it again on Back, with what was typed.
//! - [`CreateDatabasePreviewDialog`] (`sm:max-w-[720px]`): the highlighted plan SQL, the step results
//!   after Apply, and the footer: Cancel / Apply (`Loader2` while applying) before the run, Close after.
//!   Closing it before the run returns to the form (`updateCreateDatabasePreviewDialog`); while it
//!   applies it does not close.
//!
//! [`CharsetFields`] is the charset/collation pair shared with the database properties dialog: the
//! options are P3.3's [`crate::objects::charset`] metadata, a charset change moves the collation along
//! (`updateCreateDatabaseCharset`, `RH:3876-3880`) and loaded metadata re-picks the selection
//! (`loadCreateDatabaseCharsetMetadata`, `RH:3903-3935`).

use std::ops::Range;
use std::rc::Rc;
use std::time::Duration;

use gpui_kit::base::FocusTrapElement as _;
use gpui_kit::component::highlighter::HighlightTheme;
use gpui_kit::component::input::{InputEvent, InputState};
use gpui_kit::component::{h_flex, v_flex, ActiveTheme as _};
use gpui_kit::{
    div, percentage, prelude::*, svg, Animation, AnimationExt as _, App, Context, Entity, EventEmitter, FocusHandle,
    FontWeight, HighlightStyle, IntoElement, KeyDownEvent, Render, Rgba, SharedString, StyledText, Subscription,
    Transformation, WeakFocusHandle, Window,
};

use crate::connection_dialog::modal_queue::{button, button_frame, footer, ButtonKind};
use crate::connection_dialog::overlay;
use crate::connection_dialog::widgets::{icon_button, text_input, ButtonVariant};
use crate::editor::themes::{EditorLook, ResolvedEditorTheme};
use crate::i18n::{t, t_args};
use crate::icons::IconName;
use crate::objects::charset::{
    collation_options_for_charset, fallback_create_database_charset_metadata, next_create_database_collation,
    normalize_create_database_charset, CharsetMetadata,
};
use crate::objects::db_admin::StepStatus;
use crate::settings::editor::EditorSettingsView;
use crate::theme::{tailwind, DbxTheme};
use crate::widgets::danger_confirm::highlight_runs;
use crate::widgets::searchable_select::{SearchableSelect, SearchableSelectEvent};
use crate::workspace::metrics::ds;

/// `sm:max-w-[400px]`.
pub const CREATE_DATABASE_WIDTH: f32 = 400.;
/// `sm:max-w-[720px]`.
pub const CREATE_DATABASE_PREVIEW_WIDTH: f32 = 720.;
/// `min-h-44` of the preview.
const PREVIEW_MIN_HEIGHT: f32 = 176.;
/// The charset the dialogs start from (`openCreateDatabaseDialog`, `RH:3802-3803`).
pub const DEFAULT_CHARSET: &str = "utf8mb4";
pub const DEFAULT_COLLATION: &str = "utf8mb4_unicode_ci";

// ---------------------------------------------------------------------------------------------
// shared pieces

/// The highlighted runs of a preview text, cached per text and appearance (the P2 highlighter).
#[derive(Default)]
pub(crate) struct PreviewHighlight {
    cached: Option<(String, bool, Vec<(Range<usize>, HighlightStyle)>)>,
}

impl PreviewHighlight {
    pub(crate) fn runs(&mut self, text: &str, dark: bool, cx: &App) -> Vec<(Range<usize>, HighlightStyle)> {
        let stale = self.cached.as_ref().is_none_or(|(cached, cached_dark, _)| cached != text || *cached_dark != dark);
        if stale {
            let look =
                cx.try_global::<EditorSettingsView>().map_or_else(EditorLook::defaults, EditorLook::from_settings);
            let theme = ResolvedEditorTheme::current(&look, None, cx);
            let theme: &HighlightTheme = &theme.highlight;
            self.cached = Some((text.to_string(), dark, highlight_runs(text, theme)));
        }
        self.cached.as_ref().map(|(_, _, runs)| runs.clone()).unwrap_or_default()
    }
}

/// `text-xs font-medium text-muted-foreground` field label.
pub(crate) fn field_label(text: SharedString, theme: &DbxTheme) -> impl IntoElement {
    div()
        .text_size(ds(12.))
        .line_height(ds(16.))
        .font_weight(FontWeight::MEDIUM)
        .text_color(theme.muted_foreground)
        .child(text)
}

/// `DialogTitle`: `text-base leading-none font-medium`.
pub(crate) fn dialog_title(selector: &'static str, title: SharedString) -> impl IntoElement {
    v_flex().px_4().child(
        div()
            .debug_selector(move || selector.into())
            .text_size(ds(16.))
            .line_height(ds(16.))
            .font_weight(FontWeight::MEDIUM)
            .child(title),
    )
}

/// The dialog card: `bg-popover border rounded-lg shadow-lg`, `w` from the `sm:max-w-[..]`, centred in
/// the dialog layer, its focus trapped.
pub(crate) fn dialog_surface(
    selector: &'static str,
    trap: &'static str,
    width: f32,
    focus: &FocusHandle,
    content: impl IntoElement,
    theme: &DbxTheme,
) -> impl IntoElement {
    div().size_full().p(ds(overlay::VIEWPORT_MARGIN)).flex().items_center().justify_center().child(
        v_flex()
            .id(selector)
            .debug_selector(move || selector.into())
            .w(ds(width))
            .max_w_full()
            .max_h_full()
            .overflow_hidden()
            .bg(theme.popover)
            .text_color(theme.popover_foreground)
            .border_1()
            .border_color(theme.border)
            .rounded(theme.radius_lg)
            .shadow_lg()
            .child(content)
            .focus_trap(trap, focus),
    )
}

/// The spinning `Loader2 h-3.5 w-3.5 mr-1.5` of a busy button.
pub(crate) fn spinner(id: &'static str, color: Rgba) -> impl IntoElement {
    svg().path(IconName::LoaderCircle.path()).size(ds(14.)).mr(ds(6.)).flex_shrink_0().text_color(color).with_animation(
        id,
        Animation::new(Duration::from_secs(1)).repeat(),
        |svg, delta| svg.with_transformation(Transformation::rotate(percentage(delta))),
    )
}

/// The charset and collation `SearchableSelect`s (`allow-custom`, `trigger-variant="outline"`) and what
/// they hold: the metadata (the fallback until the server's arrives) and the two values.
pub(crate) struct CharsetFields {
    pub(crate) charset: Entity<SearchableSelect>,
    pub(crate) collation: Entity<SearchableSelect>,
    meta: CharsetMetadata,
    charset_value: String,
    collation_value: String,
}

impl CharsetFields {
    /// The selects with the dialog defaults (`utf8mb4`, `utf8mb4_unicode_ci`, the fallback options);
    /// their debug selectors are `<prefix>-charset` and `<prefix>-collation`.
    pub(crate) fn new<V: 'static>(prefix: &str, window: &mut Window, cx: &mut Context<V>) -> Self {
        let make = |id: String, kind: &str, window: &mut Window, cx: &mut Context<V>| {
            let key = |suffix: &str| format!("contextMenu.createDatabase{kind}{suffix}");
            let (placeholder, search, empty, loading) = (
                t(cx, &key("Placeholder")),
                t(cx, &key("SearchPlaceholder")),
                t(cx, &key("Empty")),
                t(cx, &key("Loading")),
            );
            let template = t_args(cx, &key("CustomOption"), &[("value", "\u{0}")]).to_string();
            cx.new(|cx| {
                let mut select = SearchableSelect::new(id, placeholder, search, empty, loading, window, cx);
                select.set_outline(true);
                select.set_allow_custom(
                    Rc::new(|value: &str| normalize_create_database_charset(value)),
                    Rc::new(move |value: &str| template.replace('\u{0}', value)),
                );
                select
            })
        };
        let charset = make(format!("{prefix}-charset"), "Charset", window, cx);
        let collation = make(format!("{prefix}-collation"), "Collation", window, cx);
        let fields = CharsetFields {
            charset,
            collation,
            meta: fallback_create_database_charset_metadata(),
            charset_value: DEFAULT_CHARSET.to_string(),
            collation_value: DEFAULT_COLLATION.to_string(),
        };
        fields.sync(cx);
        fields
    }

    pub(crate) fn charset_value(&self) -> &str {
        &self.charset_value
    }

    pub(crate) fn collation_value(&self) -> &str {
        &self.collation_value
    }

    #[cfg(test)]
    pub(crate) fn metadata(&self) -> &CharsetMetadata {
        &self.meta
    }

    /// The options the collation select lists for the chosen charset.
    pub(crate) fn collation_options(&self) -> Vec<String> {
        collation_options_for_charset(Some(&self.meta), &self.charset_value)
    }

    /// `updateCreateDatabaseCharset` / `updateEditDatabaseCharset` (`RH:3876-3886`): the collation
    /// follows the charset unless the user chose one.
    pub(crate) fn set_charset(&mut self, value: &str, cx: &mut App) {
        let previous = std::mem::replace(&mut self.charset_value, value.to_string());
        self.collation_value =
            next_create_database_collation(value, &previous, &self.collation_value, Some(&self.meta));
        self.sync(cx);
    }

    /// `v-model` of the collation select.
    pub(crate) fn set_collation(&mut self, value: &str, cx: &mut App) {
        self.collation_value = value.to_string();
        self.sync(cx);
    }

    /// `loadDatabaseCharsetProperties` (`RH:3648-3649`): a non-empty loaded value replaces the shown one,
    /// without moving the other.
    pub(crate) fn set_loaded_values(&mut self, charset: &str, collation: &str, cx: &mut App) {
        if !charset.is_empty() {
            self.charset_value = charset.to_string();
        }
        if !collation.is_empty() {
            self.collation_value = collation.to_string();
        }
        self.sync(cx);
    }

    /// `loadCreateDatabaseCharsetMetadata` after both reads answered (`RH:3912-3925`): a charset the server
    /// lacks moves to its first one (the collation following), else the collation is re-picked for it.
    pub(crate) fn apply_metadata(&mut self, meta: CharsetMetadata, cx: &mut App) {
        self.meta = meta;
        let first = self.meta.charsets.first().cloned();
        match first {
            Some(first) if !self.meta.charsets.contains(&self.charset_value) => self.set_charset(&first, cx),
            _ => {
                let charset = self.charset_value.clone();
                self.collation_value =
                    next_create_database_collation(&charset, &charset, &self.collation_value, Some(&self.meta));
                self.sync(cx);
            }
        }
    }

    /// A failed read keeps the fallback options (`RH:3927-3929`); the values stay.
    pub(crate) fn use_fallback(&mut self, cx: &mut App) {
        self.meta = fallback_create_database_charset_metadata();
        self.sync(cx);
    }

    /// Whether either select's card is open.
    pub(crate) fn is_open(&self, cx: &App) -> bool {
        self.charset.read(cx).is_open() || self.collation.read(cx).is_open()
    }

    /// `:loading="createDatabaseCharsetLoading"` on both selects.
    pub(crate) fn set_loading(&self, loading: bool, cx: &mut App) {
        self.charset.update(cx, |select, cx| select.set_loading(loading, cx));
        self.collation.update(cx, |select, cx| select.set_loading(loading, cx));
    }

    fn sync(&self, cx: &mut App) {
        let (charsets, charset) = (self.meta.charsets.clone(), self.charset_value.clone());
        self.charset.update(cx, |select, cx| {
            select.set_options(charsets, cx);
            select.set_value(charset, cx);
        });
        let (collations, collation) = (self.collation_options(), self.collation_value.clone());
        self.collation.update(cx, |select, cx| {
            select.set_options(collations, cx);
            select.set_value(collation, cx);
        });
    }

    /// Which select an event came from.
    pub(crate) fn subscribe<V: 'static>(
        &self,
        window: &mut Window,
        cx: &mut Context<V>,
        fields: impl Fn(&mut V) -> Option<&mut CharsetFields> + Clone + 'static,
        changed: impl Fn(&mut V, &mut Context<V>) + Clone + 'static,
    ) -> Vec<Subscription> {
        let (charset_fields, charset_changed) = (fields.clone(), changed.clone());
        vec![
            cx.subscribe_in(&self.charset, window, move |this, _, event: &SearchableSelectEvent, _, cx| {
                if let SearchableSelectEvent::Selected(value) = event {
                    if let Some(fields) = charset_fields(this) {
                        fields.set_charset(value, cx);
                    }
                    charset_changed(this, cx);
                }
            }),
            cx.subscribe_in(&self.collation, window, move |this, _, event: &SearchableSelectEvent, _, cx| {
                if let SearchableSelectEvent::Selected(value) = event {
                    if let Some(fields) = fields(this) {
                        fields.set_collation(value, cx);
                    }
                    changed(this, cx);
                }
            }),
        ]
    }

    /// `grid gap-2` (create) / `grid gap-3` (properties) of the two labelled selects.
    pub(crate) fn render(&self, gap: f32, theme: &DbxTheme, cx: &App) -> impl IntoElement {
        let field = |label: SharedString, select: &Entity<SearchableSelect>| {
            v_flex().gap(ds(6.)).child(field_label(label, theme)).child(select.clone())
        };
        v_flex()
            .gap(ds(gap))
            .child(field(t(cx, "contextMenu.createDatabaseCharset"), &self.charset))
            .child(field(t(cx, "contextMenu.createDatabaseCollation"), &self.collation))
    }
}

// ---------------------------------------------------------------------------------------------
// the form

/// What the form reports.
#[derive(Clone, Debug, PartialEq)]
pub enum CreateDatabaseEvent {
    /// Enter or `previewCreateDatabaseSql` with a non-blank name: the trimmed name and the selects.
    /// The form stays until the owner hides it (a failed build keeps it, `RH:4071-4073`).
    Preview { name: String, charset: String, collation: String },
    /// Cancel, Escape, the X button or an outside press; the form is closed for good.
    Cancel,
}

fn create_fields(dialog: &mut CreateDatabaseDialog) -> Option<&mut CharsetFields> {
    dialog.charset.as_mut()
}

pub struct CreateDatabaseDialog {
    input: Entity<InputState>,
    charset: Option<CharsetFields>,
    shown: bool,
    closed: bool,
    focus: FocusHandle,
    restore_focus: Option<WeakFocusHandle>,
    _subscriptions: Vec<Subscription>,
}

impl EventEmitter<CreateDatabaseEvent> for CreateDatabaseDialog {}

impl CreateDatabaseDialog {
    /// The empty form (`openCreateDatabaseDialog`, `RH:3800-3816`); `show_charset` is
    /// `canSetCreateDatabaseCharset`.
    pub fn new(show_charset: bool, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let placeholder = t(cx, "contextMenu.createDatabaseNamePlaceholder");
        let input = cx.new(|cx| InputState::new(window, cx).placeholder(placeholder));
        let mut subscriptions = vec![
            cx.subscribe_in(&input, window, |this, _, event: &InputEvent, window, cx| {
                if let InputEvent::PressEnter { .. } = event {
                    this.preview(window, cx);
                }
            }),
            cx.observe(&input, |_, _, cx| cx.notify()),
        ];
        let charset = show_charset.then(|| CharsetFields::new("create-database", window, cx));
        if let Some(fields) = &charset {
            subscriptions.extend(fields.subscribe(window, cx, create_fields, |_, cx| cx.notify()));
        }
        CreateDatabaseDialog {
            input,
            charset,
            shown: false,
            closed: false,
            focus: cx.focus_handle(),
            restore_focus: None,
            _subscriptions: subscriptions,
        }
    }

    pub fn name(&self, cx: &App) -> String {
        self.input.read(cx).value().to_string()
    }

    pub fn set_name(&mut self, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        let text = text.to_string();
        self.input.update(cx, |input, cx| input.set_value(text, window, cx));
        cx.notify();
    }

    pub fn input(&self) -> &Entity<InputState> {
        &self.input
    }

    /// The charset fields, when the connection offers them.
    #[cfg(test)]
    pub(crate) fn charset_fields(&self) -> Option<&CharsetFields> {
        self.charset.as_ref()
    }

    /// The selects' charset and collation (`utf8mb4` / `utf8mb4_unicode_ci` without the selects, as
    /// Vue still passes them: the core builder ignores them there).
    pub fn charset_values(&self) -> (String, String) {
        match &self.charset {
            Some(fields) => (fields.charset_value().to_string(), fields.collation_value().to_string()),
            None => (DEFAULT_CHARSET.to_string(), DEFAULT_COLLATION.to_string()),
        }
    }

    pub fn set_charset_loading(&mut self, loading: bool, cx: &mut Context<Self>) {
        if let Some(fields) = &self.charset {
            fields.set_loading(loading, cx);
        }
    }

    /// The server's charsets arrived (`RH:3910-3925`).
    pub fn apply_charset_metadata(&mut self, meta: CharsetMetadata, cx: &mut Context<Self>) {
        if let Some(fields) = &mut self.charset {
            fields.apply_metadata(meta, cx);
        }
        cx.notify();
    }

    /// The charset reads failed: the fallback options (`RH:3927-3929`).
    pub fn use_fallback_charsets(&mut self, cx: &mut Context<Self>) {
        if let Some(fields) = &mut self.charset {
            fields.use_fallback(cx);
        }
        cx.notify();
    }

    /// `:disabled="!createDatabaseName.trim()"`.
    pub fn is_preview_disabled(&self, cx: &App) -> bool {
        self.input.read(cx).value().trim().is_empty()
    }

    /// In the dialog layer now.
    pub fn is_shown(&self) -> bool {
        self.shown
    }

    pub fn is_closed(&self) -> bool {
        self.closed
    }

    /// Enter or the preview button: nothing for a blank name (`confirmCreateDatabase`, `RH:4031`).
    pub fn preview(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        if self.closed || !self.shown || self.is_preview_disabled(cx) {
            return;
        }
        let name = self.input.read(cx).value().trim().to_string();
        let (charset, collation) = self.charset_values();
        cx.emit(CreateDatabaseEvent::Preview { name, charset, collation });
    }

    /// `showCreateDatabaseDialog = false` before the preview shows: off the layer, what was typed kept.
    pub fn hide(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.shown {
            return;
        }
        self.shown = false;
        overlay::close_dialog(cx.entity_id(), window, cx);
        cx.notify();
    }

    /// `returnToCreateDatabaseDialog` (`SD:148-151`): back in the layer, the input focused. False when
    /// the layer is taken.
    pub fn reshow(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if self.closed || self.shown {
            return false;
        }
        let Some(host) = overlay::host(window, cx) else { return false };
        if host.read(cx).dialog().is_some() {
            return false;
        }
        self.shown = overlay::show_dialog(cx.entity().into(), window, cx);
        let input = self.input.clone();
        input.update(cx, |input, cx| input.focus(window, cx));
        cx.notify();
        self.shown
    }

    /// Cancel, Escape, the X button, an outside press.
    pub fn cancel(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.closed {
            return;
        }
        self.closed = true;
        self.shown = false;
        overlay::close_dialog(cx.entity_id(), window, cx);
        overlay::restore_focus(&self.focus, self.restore_focus.take(), window, cx);
        let keep = cx.entity();
        cx.defer(move |cx| cx.defer(move |_| drop(keep)));
        cx.emit(CreateDatabaseEvent::Cancel);
        cx.notify();
    }
}

impl Render for CreateDatabaseDialog {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = DbxTheme::get(cx);
        let disabled = self.is_preview_disabled(cx);
        let select_open = self.charset.as_ref().is_some_and(|fields| fields.is_open(cx));
        let entity = cx.entity().downgrade();
        let outside = cx.entity().downgrade();
        let (cancel, cancel_x, confirm) = (cx.entity().downgrade(), cx.entity().downgrade(), cx.entity().downgrade());

        let mut body = v_flex()
            .px_4()
            .gap_4()
            .min_w_0()
            .child(div().debug_selector(|| "create-database-name".into()).child(text_input(&self.input)));
        if let Some(fields) = &self.charset {
            body = body
                .child(div().debug_selector(|| "create-database-charsets".into()).child(fields.render(8., &theme, cx)));
        }

        let footer_row = footer(&theme)
            .child(button(
                "create-database-cancel",
                t(cx, "dangerDialog.cancel"),
                ButtonKind::Outline,
                false,
                &theme,
                move |_, window, cx| {
                    let _ = cancel.update(cx, |dialog, cx| dialog.cancel(window, cx));
                },
            ))
            .child(button(
                "create-database-preview",
                t(cx, "contextMenu.previewCreateDatabaseSql"),
                ButtonKind::Primary,
                disabled,
                &theme,
                move |_, window, cx| {
                    let _ = confirm.update(cx, |dialog, cx| dialog.preview(window, cx));
                },
            ));

        let content = v_flex()
            .id("create-database-dialog")
            .debug_selector(|| "create-database-dialog".into())
            .track_focus(&self.focus)
            .relative()
            .w_full()
            .pt_4()
            .gap_4()
            .text_size(ds(14.))
            .line_height(ds(20.))
            .text_color(theme.popover_foreground)
            .on_key_down(move |event: &KeyDownEvent, window, cx| {
                if event.keystroke.key == "escape" {
                    let _ = entity.update(cx, |dialog, cx| dialog.cancel(window, cx));
                    cx.stop_propagation();
                }
            })
            .on_mouse_down_out(move |_, window, cx| {
                // A guard prompt (R6) or a select card open when this frame was drawn takes the clicks.
                let covered = overlay::host(window, cx).is_some_and(|host| host.read(cx).prompt().is_some());
                if !covered && !select_open {
                    let _ = outside.update(cx, |dialog, cx| dialog.cancel(window, cx));
                }
            })
            .child(dialog_title("create-database-title", t(cx, "contextMenu.createDatabase")))
            .child(body)
            .child(footer_row)
            .child(
                div().absolute().top_2().right_2().child(
                    icon_button("create-database-close", IconName::X, 28., 16., ButtonVariant::Ghost, false, &theme)
                        .on_click(move |_, window, cx| {
                            let _ = cancel_x.update(cx, |dialog, cx| dialog.cancel(window, cx));
                        }),
                ),
            );

        dialog_surface(
            "create-database-surface",
            "create-database-trap",
            CREATE_DATABASE_WIDTH,
            &self.focus,
            content,
            &theme,
        )
    }
}

/// Opens the form in the overlay dialog layer and focuses the name input. `None` when the window has no
/// layer or a dialog is already open in it.
pub fn open_create_database_dialog(
    show_charset: bool,
    window: &mut Window,
    cx: &mut App,
) -> Option<Entity<CreateDatabaseDialog>> {
    let host = overlay::host(window, cx)?;
    if host.read(cx).dialog().is_some() {
        return None;
    }
    let dialog = cx.new(|cx| CreateDatabaseDialog::new(show_charset, window, cx));
    let restore = window.focused(cx).map(|focus| focus.downgrade());
    dialog.update(cx, |dialog, _| dialog.restore_focus = restore);
    overlay::show_dialog(dialog.clone().into(), window, cx);
    dialog.update(cx, |dialog, cx| {
        dialog.shown = true;
        let input = dialog.input.clone();
        input.update(cx, |input, cx| input.focus(window, cx));
    });
    Some(dialog)
}

// ---------------------------------------------------------------------------------------------
// the preview

/// What the preview reports.
#[derive(Clone, Debug, PartialEq)]
pub enum CreateDatabasePreviewEvent {
    /// `applyCreateDatabaseAuthorizationPlan`: the dialog stays; the owner drives the applying state and
    /// the results.
    Apply,
    /// Closed before the run (Cancel, Escape, X, outside): back to the form. The dialog is closed.
    Back,
    /// Closed after the run (Close, Escape, X, outside). The dialog is closed.
    Close,
}

/// One step of the result list (`createDatabaseAuthorizationResults`).
#[derive(Clone, Debug, PartialEq)]
pub struct CreateDatabaseStepView {
    /// `createDatabaseAuthorizationStepLabel`: `contextMenu.createDatabaseStep {database}`.
    pub label: String,
    pub status: StepStatus,
}

pub struct CreateDatabasePreviewDialog {
    sql: String,
    highlight: PreviewHighlight,
    applying: bool,
    results: Vec<CreateDatabaseStepView>,
    closed: bool,
    focus: FocusHandle,
    restore_focus: Option<WeakFocusHandle>,
}

impl EventEmitter<CreateDatabasePreviewEvent> for CreateDatabasePreviewDialog {}

impl CreateDatabasePreviewDialog {
    pub fn new(sql: String, cx: &mut Context<Self>) -> Self {
        CreateDatabasePreviewDialog {
            sql,
            highlight: PreviewHighlight::default(),
            applying: false,
            results: Vec::new(),
            closed: false,
            focus: cx.focus_handle(),
            restore_focus: None,
        }
    }

    pub fn sql(&self) -> &str {
        &self.sql
    }

    pub fn is_applying(&self) -> bool {
        self.applying
    }

    pub fn results(&self) -> &[CreateDatabaseStepView] {
        &self.results
    }

    pub fn is_closed(&self) -> bool {
        self.closed
    }

    pub fn set_applying(&mut self, applying: bool, cx: &mut Context<Self>) {
        self.applying = applying;
        cx.notify();
    }

    pub fn set_results(&mut self, results: Vec<CreateDatabaseStepView>, cx: &mut Context<Self>) {
        self.results = results;
        cx.notify();
    }

    /// The Apply button: nothing while applying or once results show.
    pub fn apply(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        if self.closed || self.applying || !self.results.is_empty() {
            return;
        }
        cx.emit(CreateDatabasePreviewEvent::Apply);
    }

    /// `updateCreateDatabasePreviewDialog(false)` (`SD:153-161`): ignored while applying; before the run
    /// it returns to the form, after it it closes.
    pub fn dismiss(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.closed || self.applying {
            return;
        }
        let event =
            if self.results.is_empty() { CreateDatabasePreviewEvent::Back } else { CreateDatabasePreviewEvent::Close };
        self.close(window, cx);
        cx.emit(event);
    }

    fn close(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.closed = true;
        overlay::close_dialog(cx.entity_id(), window, cx);
        overlay::restore_focus(&self.focus, self.restore_focus.take(), window, cx);
        let keep = cx.entity();
        cx.defer(move |cx| cx.defer(move |_| drop(keep)));
        cx.notify();
    }

    fn render_results(&self, theme: &DbxTheme, cx: &App) -> impl IntoElement {
        let mut list = v_flex()
            .debug_selector(|| "create-database-results".into())
            .gap_2()
            .p_3()
            .rounded(theme.radius_md)
            .border_1()
            .border_color(theme.border);
        for result in &self.results {
            let (icon, color, message) = match &result.status {
                StepStatus::Success => (IconName::Check, tailwind("green-600"), None),
                StepStatus::Failed(message) => (IconName::TriangleAlert, theme.destructive, Some(message.clone())),
            };
            let mut text = v_flex().min_w_0().child(div().child(SharedString::from(result.label.clone())));
            if let Some(message) = message.filter(|message| !message.is_empty()) {
                text = text.child(
                    div()
                        .debug_selector(|| "create-database-result-message".into())
                        .mt(ds(2.))
                        .text_color(theme.destructive)
                        .child(SharedString::from(message)),
                );
            }
            list = list.child(
                h_flex()
                    .items_start()
                    .gap_2()
                    .text_size(ds(12.))
                    .line_height(ds(16.))
                    .child(svg().path(icon.path()).mt(ds(2.)).size(ds(14.)).flex_shrink_0().text_color(color))
                    .child(text),
            );
        }
        let _ = cx;
        list
    }
}

impl Render for CreateDatabasePreviewDialog {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = DbxTheme::get(cx);
        let mono = cx.theme().mono_font_family.clone();
        let runs = self.highlight.runs(&self.sql, theme.dark, cx);
        let max_height = window.viewport_size().height * 0.48;
        let entity = cx.entity().downgrade();
        let outside = cx.entity().downgrade();
        let (cancel, cancel_x, apply, close) =
            (cx.entity().downgrade(), cx.entity().downgrade(), cx.entity().downgrade(), cx.entity().downgrade());

        // `max-h-[48vh] min-h-44 overflow-auto whitespace-pre-wrap rounded-md border bg-muted/30 p-3
        // font-mono text-xs leading-5`.
        let preview = div()
            .id("create-database-preview-sql")
            .debug_selector(|| "create-database-preview-sql".into())
            .max_h(max_height)
            .min_h(ds(PREVIEW_MIN_HEIGHT))
            .overflow_y_scroll()
            .p_3()
            .rounded(theme.radius_md)
            .border_1()
            .border_color(theme.border)
            .bg(crate::theme::with_opacity(theme.muted, 0.3))
            .font_family(mono)
            .text_size(ds(12.))
            .line_height(ds(20.))
            .whitespace_normal()
            .child(StyledText::new(self.sql.clone()).with_highlights(runs));
        let mut body = v_flex().px_4().gap_4().min_w_0().child(preview);
        if !self.results.is_empty() {
            body = body.child(self.render_results(&theme, cx));
        }

        let mut footer_row = footer(&theme);
        if self.results.is_empty() {
            let applying = self.applying;
            footer_row = footer_row
                .child(button(
                    "create-database-preview-cancel",
                    t(cx, "dangerDialog.cancel"),
                    ButtonKind::Outline,
                    applying,
                    &theme,
                    move |_, window, cx| {
                        let _ = cancel.update(cx, |dialog, cx| dialog.dismiss(window, cx));
                    },
                ))
                .child({
                    let frame = button_frame(
                        "create-database-apply",
                        ButtonKind::Primary,
                        applying,
                        &theme,
                        move |_, window, cx| {
                            let _ = apply.update(cx, |dialog, cx| dialog.apply(window, cx));
                        },
                    );
                    let frame = if applying {
                        frame.child(spinner("create-database-applying", theme.primary_foreground))
                    } else {
                        frame
                    };
                    frame.child(t(cx, "contextMenu.applyCreateDatabaseSql"))
                });
        } else {
            footer_row = footer_row.child(button(
                "create-database-result-close",
                t(cx, "contextMenu.closeCreateDatabaseResult"),
                ButtonKind::Primary,
                false,
                &theme,
                move |_, window, cx| {
                    let _ = close.update(cx, |dialog, cx| dialog.dismiss(window, cx));
                },
            ));
        }

        let content = v_flex()
            .id("create-database-preview-dialog")
            .debug_selector(|| "create-database-preview-dialog".into())
            .track_focus(&self.focus)
            .relative()
            .w_full()
            .pt_4()
            .gap_4()
            .text_size(ds(14.))
            .line_height(ds(20.))
            .text_color(theme.popover_foreground)
            .on_key_down(move |event: &KeyDownEvent, window, cx| {
                if event.keystroke.key == "escape" {
                    let _ = entity.update(cx, |dialog, cx| dialog.dismiss(window, cx));
                    cx.stop_propagation();
                }
            })
            .on_mouse_down_out(move |_, window, cx| {
                let covered = overlay::host(window, cx).is_some_and(|host| host.read(cx).prompt().is_some());
                if !covered {
                    let _ = outside.update(cx, |dialog, cx| dialog.dismiss(window, cx));
                }
            })
            .child(dialog_title("create-database-preview-title", t(cx, "contextMenu.createDatabaseSqlPreview")))
            .child(body)
            .child(footer_row)
            .child(
                div().absolute().top_2().right_2().child(
                    icon_button(
                        "create-database-preview-close",
                        IconName::X,
                        28.,
                        16.,
                        ButtonVariant::Ghost,
                        false,
                        &theme,
                    )
                    .on_click(move |_, window, cx| {
                        let _ = cancel_x.update(cx, |dialog, cx| dialog.dismiss(window, cx));
                    }),
                ),
            );

        dialog_surface(
            "create-database-preview-surface",
            "create-database-preview-trap",
            CREATE_DATABASE_PREVIEW_WIDTH,
            &self.focus,
            content,
            &theme,
        )
    }
}

/// Opens the preview of `sql` in the overlay dialog layer. `None` when the window has no layer or a
/// dialog is already open in it.
pub fn open_create_database_preview(
    sql: String,
    window: &mut Window,
    cx: &mut App,
) -> Option<Entity<CreateDatabasePreviewDialog>> {
    let host = overlay::host(window, cx)?;
    if host.read(cx).dialog().is_some() {
        return None;
    }
    let dialog = cx.new(|cx| CreateDatabasePreviewDialog::new(sql, cx));
    let restore = window.focused(cx).map(|focus| focus.downgrade());
    dialog.update(cx, |dialog, _| dialog.restore_focus = restore);
    overlay::show_dialog(dialog.clone().into(), window, cx);
    let focus = dialog.read(cx).focus.clone();
    focus.focus(window, cx);
    Some(dialog)
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;

    use dbx_core::types::QueryResult;
    use gpui_kit::{TestAppContext, VisualTestContext};
    use serde_json::json;

    use super::*;
    use crate::connection_dialog::modal_queue::test_support::{click, window};
    use crate::objects::charset::parse_create_database_charset_metadata;

    fn open(
        cx: &mut VisualTestContext,
        show_charset: bool,
    ) -> (Entity<CreateDatabaseDialog>, Rc<RefCell<Vec<CreateDatabaseEvent>>>) {
        let events: Rc<RefCell<Vec<CreateDatabaseEvent>>> = Rc::default();
        let sink = events.clone();
        let dialog = cx.update(|window, cx| open_create_database_dialog(show_charset, window, cx)).expect("opens");
        cx.update(|_, cx| {
            cx.subscribe(&dialog, move |_, event: &CreateDatabaseEvent, _| sink.borrow_mut().push(event.clone()))
                .detach();
        });
        cx.run_until_parked();
        (dialog, events)
    }

    fn result(columns: &[&str], rows: Vec<Vec<serde_json::Value>>) -> QueryResult {
        serde_json::from_value(json!({ "columns": columns, "rows": rows, "affected_rows": 0, "execution_time_ms": 0 }))
            .unwrap()
    }

    /// `:disabled="!createDatabaseName.trim()"`; the preview carries the trimmed name and the defaults.
    #[gpui_kit::test]
    fn preview_needs_a_name_and_reports_the_selection(cx: &mut TestAppContext) {
        let mut cx = window(cx);
        let (dialog, events) = open(&mut cx, true);
        assert!(cx.debug_bounds("create-database-charsets").is_some(), "the selects show");
        click(&mut cx, "create-database-preview");
        assert!(events.borrow().is_empty(), "a blank name previews nothing");

        cx.update(|window, cx| dialog.update(cx, |dialog, cx| dialog.set_name("  shop ", window, cx)));
        cx.run_until_parked();
        click(&mut cx, "create-database-preview");
        assert_eq!(
            *events.borrow(),
            [CreateDatabaseEvent::Preview {
                name: "shop".into(),
                charset: DEFAULT_CHARSET.into(),
                collation: DEFAULT_COLLATION.into()
            }]
        );
        assert!(cx.debug_bounds("create-database-dialog").is_some(), "the form stays until the owner hides it");
    }

    /// `loadCreateDatabaseCharsetMetadata` (`RH:3912-3925`): a charset the server lacks moves to its
    /// first one, the collation following; a charset change keeps a chosen collation only when the user
    /// picked it.
    #[gpui_kit::test]
    fn loaded_metadata_repicks_the_selection(cx: &mut TestAppContext) {
        let mut cx = window(cx);
        let (dialog, _) = open(&mut cx, true);
        let charsets =
            result(&["Charset", "Default collation"], vec![vec![json!("latin1"), json!("latin1_swedish_ci")]]);
        // The server lists no `utf8mb4` charset but knows its collations: the default collation the form
        // started with is that charset's default, so it follows the new charset.
        let collations = result(
            &["Collation", "Charset", "Default"],
            vec![
                vec![json!("latin1_bin"), json!("latin1"), json!("")],
                vec![json!("latin1_swedish_ci"), json!("latin1"), json!("Yes")],
                vec![json!("utf8mb4_unicode_ci"), json!("utf8mb4"), json!("Yes")],
            ],
        );
        let meta = parse_create_database_charset_metadata(&charsets, &collations);
        cx.update(|_, cx| dialog.update(cx, |dialog, cx| dialog.apply_charset_metadata(meta, cx)));
        cx.run_until_parked();
        let values = cx.update(|_, cx| dialog.read(cx).charset_values());
        assert_eq!(values, ("latin1".to_string(), "latin1_swedish_ci".to_string()));
        let options = cx.update(|_, cx| dialog.read(cx).charset_fields().unwrap().collation_options());
        assert_eq!(options, ["latin1_swedish_ci", "latin1_bin"]);

        cx.update(|_, cx| dialog.update(cx, |dialog, cx| dialog.use_fallback_charsets(cx)));
        let fallback = fallback_create_database_charset_metadata();
        let meta = cx.update(|_, cx| dialog.read(cx).charset_fields().unwrap().metadata().clone());
        assert_eq!(meta, fallback);
    }

    /// Back from the preview (`returnToCreateDatabaseDialog`): the form comes back with what was typed.
    #[gpui_kit::test]
    fn hide_and_reshow_keep_the_name(cx: &mut TestAppContext) {
        let mut cx = window(cx);
        let (dialog, _) = open(&mut cx, false);
        assert!(cx.debug_bounds("create-database-charsets").is_none(), "no selects without charsets");
        cx.update(|window, cx| {
            dialog.update(cx, |dialog, cx| {
                dialog.set_name("shop", window, cx);
                dialog.hide(window, cx);
            })
        });
        cx.run_until_parked();
        assert!(cx.debug_bounds("create-database-dialog").is_none());
        let preview = cx.update(|window, cx| open_create_database_preview("-- x".into(), window, cx)).expect("preview");
        cx.run_until_parked();
        click(&mut cx, "create-database-preview-cancel");
        assert!(cx.update(|_, cx| preview.read(cx).is_closed()));
        assert!(cx.update(|window, cx| dialog.update(cx, |dialog, cx| dialog.reshow(window, cx))));
        cx.run_until_parked();
        assert!(cx.debug_bounds("create-database-dialog").is_some());
        assert_eq!(cx.update(|_, cx| dialog.read(cx).name(cx)), "shop");
    }

    /// `updateCreateDatabasePreviewDialog` (`SD:153-161`): no close while applying; Back before the run,
    /// Close after it.
    #[gpui_kit::test]
    fn preview_closes_by_phase(cx: &mut TestAppContext) {
        let mut cx = window(cx);
        let events: Rc<RefCell<Vec<CreateDatabasePreviewEvent>>> = Rc::default();
        let sink = events.clone();
        let preview =
            cx.update(|window, cx| open_create_database_preview("CREATE DATABASE x;".into(), window, cx)).unwrap();
        cx.update(|_, cx| {
            cx.subscribe(&preview, move |_, event: &CreateDatabasePreviewEvent, _| {
                sink.borrow_mut().push(event.clone())
            })
            .detach();
        });
        cx.run_until_parked();
        click(&mut cx, "create-database-apply");
        assert_eq!(*events.borrow(), [CreateDatabasePreviewEvent::Apply]);
        cx.update(|window, cx| {
            preview.update(cx, |dialog, cx| {
                dialog.set_applying(true, cx);
                dialog.dismiss(window, cx);
            })
        });
        assert!(cx.update(|_, cx| !preview.read(cx).is_closed()), "applying keeps it open");
        cx.update(|_, cx| {
            preview.update(cx, |dialog, cx| {
                dialog.set_applying(false, cx);
                dialog.set_results(
                    vec![CreateDatabaseStepView { label: "x".into(), status: StepStatus::Failed("boom".into()) }],
                    cx,
                );
            })
        });
        cx.run_until_parked();
        assert!(cx.debug_bounds("create-database-result-message").is_some(), "the failure shows under its step");
        assert!(cx.debug_bounds("create-database-apply").is_none(), "only Close remains");
        click(&mut cx, "create-database-result-close");
        assert_eq!(events.borrow().last(), Some(&CreateDatabasePreviewEvent::Close));
        assert!(cx.debug_bounds("create-database-preview-dialog").is_none());
    }
}
