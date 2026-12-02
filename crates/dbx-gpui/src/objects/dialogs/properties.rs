//! Edit Database Properties (`SidebarTreeItemDialogs.vue:624-695`) and Edit Schema Comment
//! (`SD:782-806`): one dialog, two kinds.
//!
//! - Database (`sm:max-w-[460px]`): the charset and collation selects for the MySQL family, or the
//!   comment textarea for the PostgreSQL family (`editableDatabasePropertyGroups`).
//! - Schema comment (`sm:max-w-[520px]`): the comment textarea.
//!
//! Both show the highlighted SQL preview under the fields (`max-h-32`, only when there is one), recomputed
//! on every change through the owner's preview function (synchronous, P3.1 R8; Vue's watchers,
//! `RH:3716-3718`, `RH:3734-3736`). Mod+Enter in the comment confirms. The footer is
//! `dangerDialog.cancel` and `dangerDialog.confirm`, both disabled while loading, and the confirm reads
//! `editDatabasePropertiesSaving` / `schemaCommentSaving` then. The owner loads the current values, drives
//! the loading state and closes the dialog after a save.

use std::rc::Rc;

use gpui_kit::component::input::{Enter, InputEvent, Textarea, TextareaState};
use gpui_kit::component::{v_flex, ActiveTheme as _};
use gpui_kit::{
    div, prelude::*, App, Context, Entity, EventEmitter, FocusHandle, IntoElement, KeyDownEvent, Render, StyledText,
    Subscription, WeakFocusHandle, Window,
};

use super::create_database::{dialog_surface, dialog_title, field_label, CharsetFields, PreviewHighlight};
use crate::connection_dialog::modal_queue::{button, footer, ButtonKind};
use crate::connection_dialog::overlay;
use crate::connection_dialog::widgets::{icon_button, ButtonVariant};
use crate::i18n::{t, t_args};
use crate::icons::IconName;
use crate::objects::charset::CharsetMetadata;
use crate::theme::DbxTheme;
use crate::workspace::metrics::ds;

/// `max-h-32` of the preview.
const PREVIEW_MAX_HEIGHT: f32 = 128.;
/// `min-h-28` of the textarea.
const COMMENT_MIN_HEIGHT: f32 = 112.;

/// Which dialog.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PropertiesKind {
    /// Edit Database Properties: the charset group and/or the comment group.
    Database { charset: bool, comment: bool },
    /// Edit Schema Comment.
    SchemaComment,
}

impl PropertiesKind {
    fn prefix(self) -> &'static str {
        match self {
            PropertiesKind::Database { .. } => "database-properties",
            PropertiesKind::SchemaComment => "schema-comment",
        }
    }

    /// `sm:max-w-[460px]` / `sm:max-w-[520px]`.
    pub fn width(self) -> f32 {
        match self {
            PropertiesKind::Database { .. } => 460.,
            PropertiesKind::SchemaComment => 520.,
        }
    }
}

/// What the fields hold.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct PropertyValues {
    pub charset: String,
    pub collation: String,
    pub comment: String,
}

/// What the dialog reports.
#[derive(Clone, Debug, PartialEq)]
pub enum PropertiesEvent {
    /// The confirm button or Mod+Enter in the comment, while not loading. The dialog stays: the owner
    /// closes it after the save.
    Confirm(PropertyValues),
    /// Cancel, Escape, the X button or an outside press; the dialog is closed.
    Cancel,
}

/// The preview of the values (`buildUpdateDatabasePropertiesSql(...).catch(() => "")`).
pub type PropertiesPreviewFn = Rc<dyn Fn(&PropertyValues) -> String>;

pub struct PropertiesDialog {
    kind: PropertiesKind,
    /// `node.label` of the title.
    name: String,
    charset: Option<CharsetFields>,
    comment: Option<Entity<TextareaState>>,
    preview_fn: PropertiesPreviewFn,
    preview: String,
    highlight: PreviewHighlight,
    loading: bool,
    closed: bool,
    focus: FocusHandle,
    restore_focus: Option<WeakFocusHandle>,
    _subscriptions: Vec<Subscription>,
}

/// The database dialog.
pub type DatabasePropertiesDialog = PropertiesDialog;
/// The schema comment dialog.
pub type SchemaCommentDialog = PropertiesDialog;

impl EventEmitter<PropertiesEvent> for PropertiesDialog {}

fn charset_of(dialog: &mut PropertiesDialog) -> Option<&mut CharsetFields> {
    dialog.charset.as_mut()
}

impl PropertiesDialog {
    /// The dialog as it opens: the defaults (`utf8mb4` / `utf8mb4_unicode_ci`, an empty comment), no
    /// preview, loading (`openEditDatabasePropertiesDialog` `RH:3666-3673`, `openEditSchemaCommentDialog`
    /// `RH:3745-3747`).
    pub fn new(
        kind: PropertiesKind,
        name: &str,
        preview_fn: PropertiesPreviewFn,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let (show_charset, show_comment) = match kind {
            PropertiesKind::Database { charset, comment } => (charset, comment),
            PropertiesKind::SchemaComment => (false, true),
        };
        let mut subscriptions = Vec::new();
        let charset = show_charset.then(|| CharsetFields::new(kind.prefix(), window, cx));
        if let Some(fields) = &charset {
            subscriptions.extend(fields.subscribe(window, cx, charset_of, |this, cx| this.refresh_preview(cx)));
        }
        let comment = show_comment.then(|| {
            let placeholder = t(
                cx,
                match kind {
                    PropertiesKind::Database { .. } => "contextMenu.editDatabaseCommentPlaceholder",
                    PropertiesKind::SchemaComment => "contextMenu.schemaCommentPlaceholder",
                },
            );
            cx.new(|cx| {
                let mut state = TextareaState::new(window, cx).auto_grow(5, 12).placeholder(placeholder);
                state.set_disabled(true, cx);
                state
            })
        });
        if let Some(comment) = &comment {
            subscriptions.push(cx.subscribe(comment, |this, _, event: &InputEvent, cx| {
                if matches!(event, InputEvent::Change) {
                    this.refresh_preview(cx);
                }
            }));
        }
        PropertiesDialog {
            kind,
            name: name.to_string(),
            charset,
            comment,
            preview_fn,
            preview: String::new(),
            highlight: PreviewHighlight::default(),
            loading: true,
            closed: false,
            focus: cx.focus_handle(),
            restore_focus: None,
            _subscriptions: subscriptions,
        }
    }

    pub fn kind(&self) -> PropertiesKind {
        self.kind
    }

    pub fn values(&self, cx: &App) -> PropertyValues {
        let (charset, collation) = match &self.charset {
            Some(fields) => (fields.charset_value().to_string(), fields.collation_value().to_string()),
            None => (String::new(), String::new()),
        };
        let comment = self.comment.as_ref().map(|comment| comment.read(cx).value().to_string()).unwrap_or_default();
        PropertyValues { charset, collation, comment }
    }

    /// The comment textarea, when shown.
    pub fn comment_input(&self) -> Option<&Entity<TextareaState>> {
        self.comment.as_ref()
    }

    /// Types `text` into the comment (the loaded comment, and a test seam).
    pub fn set_comment(&mut self, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(comment) = &self.comment {
            let text = text.to_string();
            comment.update(cx, |input, cx| input.set_value(text, window, cx));
        }
        self.refresh_preview(cx);
    }

    /// A charset picked in the select (`updateEditDatabaseCharset`).
    pub fn choose_charset(&mut self, value: &str, cx: &mut Context<Self>) {
        if let Some(fields) = &mut self.charset {
            fields.set_charset(value, cx);
        }
        self.refresh_preview(cx);
    }

    /// The database's current charset and collation (`loadDatabaseCharsetProperties`).
    pub fn set_loaded_charset(&mut self, charset: &str, collation: &str, cx: &mut Context<Self>) {
        if let Some(fields) = &mut self.charset {
            fields.set_loaded_values(charset, collation, cx);
        }
        self.refresh_preview(cx);
    }

    pub fn set_charset_loading(&mut self, loading: bool, cx: &mut Context<Self>) {
        if let Some(fields) = &self.charset {
            fields.set_loading(loading, cx);
        }
    }

    /// `loadCreateDatabaseCharsetMetadata("edit")` answered.
    pub fn apply_charset_metadata(&mut self, meta: CharsetMetadata, cx: &mut Context<Self>) {
        if let Some(fields) = &mut self.charset {
            fields.apply_metadata(meta, cx);
        }
        self.refresh_preview(cx);
    }

    /// The charset reads failed: the fallback options.
    pub fn use_fallback_charsets(&mut self, cx: &mut Context<Self>) {
        if let Some(fields) = &mut self.charset {
            fields.use_fallback(cx);
        }
        self.refresh_preview(cx);
    }

    /// `editDatabasePropertiesLoading` / `schemaCommentLoading`: the buttons and the comment are disabled.
    pub fn set_loading(&mut self, loading: bool, cx: &mut Context<Self>) {
        self.loading = loading;
        if let Some(comment) = &self.comment {
            comment.update(cx, |input, cx| input.set_disabled(loading, cx));
        }
        cx.notify();
    }

    pub fn is_loading(&self) -> bool {
        self.loading
    }

    pub fn is_closed(&self) -> bool {
        self.closed
    }

    /// The preview shown (`""`: none).
    pub fn preview(&self) -> &str {
        &self.preview
    }

    /// The preview recomputed from the fields.
    pub fn refresh_preview(&mut self, cx: &mut Context<Self>) {
        let values = self.values(cx);
        self.preview = (self.preview_fn)(&values);
        cx.notify();
    }

    /// The confirm button or Mod+Enter: nothing while loading (`RH:3692`, `RH:3767`).
    pub fn confirm(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        if self.closed || self.loading {
            return;
        }
        let values = self.values(cx);
        cx.emit(PropertiesEvent::Confirm(values));
    }

    /// Cancel, Escape, the X button, an outside press (`v-model:open`).
    pub fn cancel(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.closed {
            return;
        }
        self.close(window, cx);
        cx.emit(PropertiesEvent::Cancel);
    }

    /// Closes without an event (the owner, after a save).
    pub fn close(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.closed {
            return;
        }
        self.closed = true;
        overlay::close_dialog(cx.entity_id(), window, cx);
        overlay::restore_focus(&self.focus, self.restore_focus.take(), window, cx);
        let keep = cx.entity();
        cx.defer(move |cx| cx.defer(move |_| drop(keep)));
        cx.notify();
    }
}

impl Render for PropertiesDialog {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = DbxTheme::get(cx);
        let mono = cx.theme().mono_font_family.clone();
        let prefix = self.kind.prefix();
        let loading = self.loading;
        let select_open = self.charset.as_ref().is_some_and(|fields| fields.is_open(cx));
        let entity = cx.entity().downgrade();
        let outside = cx.entity().downgrade();
        let (cancel, cancel_x, confirm) = (cx.entity().downgrade(), cx.entity().downgrade(), cx.entity().downgrade());
        let (title, saving) = match self.kind {
            PropertiesKind::Database { .. } => (
                t_args(cx, "contextMenu.editDatabasePropertiesTitle", &[("name", &self.name)]),
                "contextMenu.editDatabasePropertiesSaving",
            ),
            PropertiesKind::SchemaComment => (
                t_args(cx, "contextMenu.editSchemaCommentTitle", &[("name", &self.name)]),
                "contextMenu.schemaCommentSaving",
            ),
        };

        // `grid gap-3`.
        let mut body = v_flex().px_4().gap_3().min_w_0();
        if let Some(fields) = &self.charset {
            body = body.child(fields.render(12., &theme, cx));
        }
        if let Some(comment) = &self.comment {
            let area =
                Textarea::new(comment).min_h(ds(COMMENT_MIN_HEIGHT)).px(ds(12.)).py(ds(8.)).text_size(ds(14.)).w_full();
            let submit = cx.entity().downgrade();
            let submit_action = submit.clone();
            let field = div()
                .debug_selector(move || format!("{prefix}-comment"))
                // `@keydown.meta.enter.prevent` / `@keydown.ctrl.enter.prevent` on the textarea
                // (`SD:668-669`, `SD:793-794`). The input binds the platform's Mod+Enter (⌘ on macOS,
                // Ctrl elsewhere) to `Enter { secondary: true }`, which inserts a newline. Key bindings
                // run before key-down listeners, so that pair is caught here in the capture phase,
                // before the textarea's own handler.
                .capture_action(move |action: &Enter, window, cx| {
                    if action.secondary {
                        let _ = submit_action.update(cx, |dialog, cx| dialog.confirm(window, cx));
                        cx.stop_propagation();
                    }
                })
                // The pair the input leaves unbound (Ctrl+Enter on macOS, ⌘+Enter elsewhere) arrives
                // as a key-down.
                .on_key_down(move |event: &KeyDownEvent, window, cx| {
                    let modifiers = event.keystroke.modifiers;
                    if event.keystroke.key == "enter" && (modifiers.platform || modifiers.control) {
                        let _ = submit.update(cx, |dialog, cx| dialog.confirm(window, cx));
                        cx.stop_propagation();
                    }
                })
                .child(area);
            body = body.child(match self.kind {
                PropertiesKind::Database { .. } => v_flex()
                    .gap(ds(6.))
                    .child(field_label(t(cx, "contextMenu.editDatabaseComment"), &theme))
                    .child(field),
                PropertiesKind::SchemaComment => v_flex().child(field),
            });
        }
        if !self.preview.is_empty() {
            let text = self.preview.clone();
            let runs = self.highlight.runs(&text, theme.dark, cx);
            body = body.child(
                div()
                    .id("properties-preview")
                    .debug_selector(move || format!("{prefix}-preview"))
                    .max_h(ds(PREVIEW_MAX_HEIGHT))
                    .overflow_y_scroll()
                    .p_3()
                    .rounded(ds(4.))
                    .bg(theme.muted)
                    .font_family(mono)
                    .text_size(ds(12.))
                    .line_height(ds(16.))
                    .whitespace_normal()
                    .child(StyledText::new(text).with_highlights(runs)),
            );
        }

        let confirm_label = if loading { t(cx, saving) } else { t(cx, "dangerDialog.confirm") };
        let cancel_id: &'static str =
            if prefix == "schema-comment" { "schema-comment-cancel" } else { "database-properties-cancel" };
        let confirm_id: &'static str =
            if prefix == "schema-comment" { "schema-comment-confirm" } else { "database-properties-confirm" };
        let close_id: &'static str =
            if prefix == "schema-comment" { "schema-comment-close" } else { "database-properties-close" };
        let footer_row = footer(&theme)
            .child(button(
                cancel_id,
                t(cx, "dangerDialog.cancel"),
                ButtonKind::Outline,
                loading,
                &theme,
                move |_, window, cx| {
                    let _ = cancel.update(cx, |dialog, cx| dialog.cancel(window, cx));
                },
            ))
            .child(button(confirm_id, confirm_label, ButtonKind::Primary, loading, &theme, move |_, window, cx| {
                let _ = confirm.update(cx, |dialog, cx| dialog.confirm(window, cx));
            }));

        let content = v_flex()
            .id("properties-dialog")
            .debug_selector(move || format!("{prefix}-dialog"))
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
            .child(dialog_title("properties-title", title))
            .child(body)
            .child(footer_row)
            .child(div().absolute().top_2().right_2().child(
                icon_button(close_id, IconName::X, 28., 16., ButtonVariant::Ghost, false, &theme).on_click(
                    move |_, window, cx| {
                        let _ = cancel_x.update(cx, |dialog, cx| dialog.cancel(window, cx));
                    },
                ),
            ));

        let surface: &'static str =
            if prefix == "schema-comment" { "schema-comment-surface" } else { "database-properties-surface" };
        dialog_surface(surface, "properties-trap", self.kind.width(), &self.focus, content, &theme)
    }
}

/// Opens the dialog in the overlay dialog layer (loading). `None` when the window has no layer or a
/// dialog is already open in it.
pub fn open_properties_dialog(
    kind: PropertiesKind,
    name: &str,
    preview_fn: PropertiesPreviewFn,
    window: &mut Window,
    cx: &mut App,
) -> Option<Entity<PropertiesDialog>> {
    let host = overlay::host(window, cx)?;
    if host.read(cx).dialog().is_some() {
        return None;
    }
    let dialog = cx.new(|cx| PropertiesDialog::new(kind, name, preview_fn, window, cx));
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

    use gpui_kit::{TestAppContext, VisualTestContext};

    use super::*;
    use crate::connection_dialog::modal_queue::test_support::{click, window};

    fn open(
        cx: &mut VisualTestContext,
        kind: PropertiesKind,
    ) -> (Entity<PropertiesDialog>, Rc<RefCell<Vec<PropertiesEvent>>>) {
        let preview: PropertiesPreviewFn = Rc::new(|values: &PropertyValues| {
            if values.comment.is_empty() && values.charset.is_empty() {
                String::new()
            } else {
                format!("-- {} {} {}", values.charset, values.collation, values.comment)
            }
        });
        let events: Rc<RefCell<Vec<PropertiesEvent>>> = Rc::default();
        let sink = events.clone();
        let dialog = cx.update(|window, cx| open_properties_dialog(kind, "app", preview, window, cx)).expect("opens");
        cx.update(|_, cx| {
            cx.subscribe(&dialog, move |_, event: &PropertiesEvent, _| sink.borrow_mut().push(event.clone())).detach();
        });
        cx.run_until_parked();
        (dialog, events)
    }

    /// The buttons are disabled and the confirm reads "Saving…" while loading (`SD:688-692`, `SD:798-802`).
    #[gpui_kit::test]
    fn loading_disables_the_buttons_and_says_saving(cx: &mut TestAppContext) {
        let mut cx = window(cx);
        let (dialog, events) = open(&mut cx, PropertiesKind::SchemaComment);
        assert!(cx.update(|_, cx| dialog.read(cx).is_loading()), "opens loading");
        click(&mut cx, "schema-comment-confirm");
        assert!(events.borrow().is_empty(), "nothing while loading");

        cx.update(|window, cx| {
            dialog.update(cx, |dialog, cx| {
                dialog.set_loading(false, cx);
                dialog.set_comment("orders", window, cx);
            })
        });
        cx.run_until_parked();
        assert_eq!(cx.update(|_, cx| dialog.read(cx).preview().to_string()), "--   orders");
        assert!(cx.debug_bounds("schema-comment-preview").is_some());
        click(&mut cx, "schema-comment-confirm");
        assert_eq!(
            *events.borrow(),
            [PropertiesEvent::Confirm(PropertyValues { comment: "orders".into(), ..Default::default() })]
        );
        assert!(cx.debug_bounds("schema-comment-dialog").is_some(), "the owner closes it after the save");
    }

    /// Types `sales` in the comment of an idle dialog, focuses it and presses `keystroke`.
    fn press_in_comment(
        cx: &mut VisualTestContext,
        kind: PropertiesKind,
        keystroke: &str,
    ) -> (Entity<PropertiesDialog>, Rc<RefCell<Vec<PropertiesEvent>>>) {
        let (dialog, events) = open(cx, kind);
        cx.update(|window, cx| {
            dialog.update(cx, |dialog, cx| {
                dialog.set_loading(false, cx);
                dialog.set_comment("sales", window, cx);
            })
        });
        let input = cx.update(|_, cx| dialog.read(cx).comment_input().cloned().unwrap());
        cx.update(|window, cx| {
            window.activate_window();
            input.update(cx, |input, cx| input.focus(window, cx));
        });
        cx.run_until_parked();
        cx.simulate_keystrokes(keystroke);
        cx.run_until_parked();
        (dialog, events)
    }

    /// `@keydown.meta.enter.prevent="confirm…"` on the comment (`SD:668`). ⌘Enter is the input's own
    /// secondary-Enter binding on macOS (the test platform): it confirms and inserts no newline.
    #[gpui_kit::test]
    fn mod_enter_in_the_comment_confirms(cx: &mut TestAppContext) {
        let mut cx = window(cx);
        let kind = PropertiesKind::Database { charset: false, comment: true };
        let (dialog, events) = press_in_comment(&mut cx, kind, "cmd-enter");
        assert!(cx.debug_bounds("database-properties-comment").is_some());
        assert_eq!(
            *events.borrow(),
            [PropertiesEvent::Confirm(PropertyValues { comment: "sales".into(), ..Default::default() })]
        );
        assert_eq!(cx.update(|_, cx| dialog.read(cx).values(cx).comment), "sales", "no newline (`.prevent`)");
    }

    /// `@keydown.ctrl.enter.prevent="confirm…"` (`SD:669`): the pair the input leaves unbound on macOS
    /// confirms through the key-down path.
    #[gpui_kit::test]
    fn ctrl_enter_in_the_comment_confirms(cx: &mut TestAppContext) {
        let mut cx = window(cx);
        let (dialog, events) = press_in_comment(&mut cx, PropertiesKind::SchemaComment, "ctrl-enter");
        assert_eq!(
            *events.borrow(),
            [PropertiesEvent::Confirm(PropertyValues { comment: "sales".into(), ..Default::default() })]
        );
        assert_eq!(cx.update(|_, cx| dialog.read(cx).values(cx).comment), "sales");
    }

    /// The charset kind: a picked charset moves the collation along and the preview follows.
    #[gpui_kit::test]
    fn charset_choice_moves_the_collation(cx: &mut TestAppContext) {
        let mut cx = window(cx);
        let (dialog, _) = open(&mut cx, PropertiesKind::Database { charset: true, comment: false });
        assert!(cx.debug_bounds("database-properties-comment").is_none(), "no comment for the charset group");
        cx.update(|_, cx| dialog.update(cx, |dialog, cx| dialog.choose_charset("latin1", cx)));
        let values = cx.update(|_, cx| dialog.read(cx).values(cx));
        assert_eq!((values.charset.as_str(), values.collation.as_str()), ("latin1", "latin1_swedish_ci"));
        assert_eq!(cx.update(|_, cx| dialog.read(cx).preview().to_string()), "-- latin1 latin1_swedish_ci ");
    }
}
