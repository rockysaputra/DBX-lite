//! The Set Database Alias dialog (`SidebarTreeItemDialogs.vue:398-415`, `DM:954-986`).
//!
//! `DialogContent sm:max-w-[420px]`: the title `redis.databaseAliasTitle {db}`, an input (placeholder
//! `redis.databaseAliasPlaceholder`, Enter confirms), the hint, and the footer: Clear Alias, Cancel and
//! Save (disabled while saving or when the trimmed input is empty). The save itself is the owner's
//! [`SaveFn`]; the dialog toasts, closes and reports [`AliasDialogEvent::Saved`] on success.

use std::rc::Rc;

use futures::future::BoxFuture;
use gpui_kit::base::FocusTrapElement as _;
use gpui_kit::component::input::{InputEvent, InputState};
use gpui_kit::component::v_flex;
use gpui_kit::{
    div, prelude::*, App, Context, Entity, EventEmitter, FocusHandle, FontWeight, IntoElement, KeyDownEvent, Render,
    Subscription, WeakFocusHandle, Window,
};

use super::alias::Aliases;
use crate::connection_dialog::footer::toast;
use crate::connection_dialog::modal_queue::{button, footer, ButtonKind};
use crate::connection_dialog::overlay;
use crate::connection_dialog::widgets::{icon_button, text_input, ButtonVariant};
use crate::i18n::{t, t_args};
use crate::icons::IconName;
use crate::theme::DbxTheme;
use crate::workspace::metrics::ds;

/// `sm:max-w-[420px]`.
pub const ALIAS_DIALOG_WIDTH: f32 = 420.;
/// `toast(.., 3000)`.
const SAVED_TOAST_MS: u64 = 3_000;
/// `toast(t("connection.saveFailed", ..), 5000)`.
const FAILED_TOAST_MS: u64 = 5_000;

/// `connectionStore.setRedisDatabaseAlias(connectionId, db, alias)`: the saved map.
pub type SaveFn = Rc<dyn Fn(Option<String>, &mut App) -> BoxFuture<'static, Result<Aliases, String>>>;

/// What the dialog reports.
#[derive(Clone, Debug, PartialEq)]
pub enum AliasDialogEvent {
    /// The alias was saved (or cleared); the dialog is closed. The owner refreshes the saved
    /// connections and tells the bus.
    Saved { db: u32, aliases: Aliases },
}

pub struct AliasDialog {
    db: u32,
    input: Entity<InputState>,
    save: SaveFn,
    /// `redisDatabaseAliasSaving`.
    saving: bool,
    closed: bool,
    focus: FocusHandle,
    restore_focus: Option<WeakFocusHandle>,
    _subscriptions: Vec<Subscription>,
}

impl EventEmitter<AliasDialogEvent> for AliasDialog {}

impl AliasDialog {
    /// `prepareRedisDatabaseAliasDialog`: the input starts on the current alias (`""` for none).
    pub fn new(db: u32, current: &str, save: SaveFn, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let placeholder = t(cx, "redis.databaseAliasPlaceholder");
        let initial = current.to_string();
        let input = cx.new(|cx| InputState::new(window, cx).placeholder(placeholder).default_value(initial));
        let subscriptions = vec![
            cx.subscribe_in(&input, window, |this, _, event: &InputEvent, window, cx| {
                // `@keydown.enter.prevent="confirmRedisDatabaseAlias"`.
                if let InputEvent::PressEnter { .. } = event {
                    this.confirm(window, cx);
                }
            }),
            cx.observe(&input, |_, _, cx| cx.notify()),
        ];
        AliasDialog {
            db,
            input,
            save,
            saving: false,
            closed: false,
            focus: cx.focus_handle(),
            restore_focus: None,
            _subscriptions: subscriptions,
        }
    }

    pub fn db(&self) -> u32 {
        self.db
    }

    /// The raw text of the input.
    pub fn text(&self, cx: &App) -> String {
        self.input.read(cx).value().to_string()
    }

    /// Types `text` into the input (test seam and paste target).
    pub fn set_text(&mut self, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        let text = text.to_string();
        self.input.update(cx, |input, cx| input.set_value(text, window, cx));
        cx.notify();
    }

    pub fn is_saving(&self) -> bool {
        self.saving
    }

    pub fn is_closed(&self) -> bool {
        self.closed
    }

    /// The Save button's disabled state: `redisDatabaseAliasSaving || !input.trim()`.
    pub fn is_save_disabled(&self, cx: &App) -> bool {
        self.saving || self.input.read(cx).value().trim().is_empty()
    }

    /// Enter and the Save button (`confirmRedisDatabaseAlias`): Enter on an empty input saves `""`, which
    /// clears the alias, as in Vue (only the button is disabled).
    pub fn confirm(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let text = self.input.read(cx).value().to_string();
        self.save_alias(Some(text), window, cx);
    }

    /// Clear Alias (`clearRedisDatabaseAlias`): the input empties and `None` is saved.
    pub fn clear(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.saving || self.closed {
            return;
        }
        self.set_text("", window, cx);
        self.save_alias(None, window, cx);
    }

    /// `saveRedisDatabaseAlias(alias)`: ignored while a save runs. A trimmed non-empty alias is set, anything
    /// else clears; success toasts and closes, failure toasts `connection.saveFailed` and keeps the dialog.
    pub fn save_alias(&mut self, alias: Option<String>, window: &mut Window, cx: &mut Context<Self>) {
        if self.saving || self.closed {
            return;
        }
        self.saving = true;
        cx.notify();
        let normalized = alias.as_deref().map(|alias| crate::connections::js::trim(alias).to_string());
        let normalized = normalized.filter(|alias| !alias.is_empty());
        let app: &mut App = cx;
        let save = (self.save)(alias, app);
        let db = self.db;
        cx.spawn_in(window, async move |this, cx| {
            let result = save.await;
            let _ = this.update_in(cx, |this, window, cx| {
                this.saving = false;
                match result {
                    Ok(aliases) => {
                        let db_text = db.to_string();
                        let message = match &normalized {
                            Some(alias) => {
                                t_args(cx, "redis.databaseAliasSaved", &[("db", &db_text), ("alias", alias)])
                            }
                            None => t_args(cx, "redis.databaseAliasCleared", &[("db", &db_text)]),
                        };
                        toast(message, SAVED_TOAST_MS, cx);
                        this.close(window, cx);
                        cx.emit(AliasDialogEvent::Saved { db, aliases });
                    }
                    Err(message) => {
                        toast(t_args(cx, "connection.saveFailed", &[("message", &message)]), FAILED_TOAST_MS, cx);
                        cx.notify();
                    }
                }
            });
        })
        .detach();
    }

    /// Cancel, Escape, the X button, an outside press (`showRedisDatabaseAliasDialog = false`); ignored while
    /// saving, as the disabled Cancel button is.
    pub fn cancel(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.saving {
            return;
        }
        self.close(window, cx);
    }

    /// Takes the dialog out of the dialog layer.
    pub fn close(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.closed {
            return;
        }
        self.closed = true;
        overlay::close_dialog(cx.entity_id(), window, cx);
        overlay::restore_focus(&self.focus, self.restore_focus.take(), window, cx);
        // The layer's handle may be the last one, and an emit queued in this update is lost if the
        // entity is released first (the same two deferrals as the rename dialog).
        let keep = cx.entity();
        cx.defer(move |cx| cx.defer(move |_| drop(keep)));
        cx.notify();
    }
}

impl Render for AliasDialog {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = DbxTheme::get(cx);
        let save_disabled = self.is_save_disabled(cx);
        let saving = self.saving;
        let title = t_args(cx, "redis.databaseAliasTitle", &[("db", &self.db.to_string())]);
        let entity = cx.entity().downgrade();
        let outside = cx.entity().downgrade();
        let (clear, cancel, cancel_x, confirm) =
            (cx.entity().downgrade(), cx.entity().downgrade(), cx.entity().downgrade(), cx.entity().downgrade());

        // `DialogTitle`: `text-base leading-none font-medium`.
        let header = v_flex().px_4().child(
            div()
                .debug_selector(|| "alias-title".into())
                .text_size(ds(16.))
                .line_height(ds(16.))
                .font_weight(FontWeight::MEDIUM)
                .child(title),
        );
        // `grid gap-2`: the input and `text-xs text-muted-foreground`.
        let body = v_flex()
            .px_4()
            .gap_2()
            .min_w_0()
            .child(div().debug_selector(|| "alias-input".into()).child(text_input(&self.input)))
            .child(
                div()
                    .debug_selector(|| "alias-hint".into())
                    .text_size(ds(12.))
                    .line_height(ds(16.))
                    .text_color(theme.muted_foreground)
                    .child(t(cx, "redis.databaseAliasHint")),
            );
        let footer_row = footer(&theme)
            .child(button(
                "alias-clear",
                t(cx, "redis.clearDatabaseAlias"),
                ButtonKind::Outline,
                saving,
                &theme,
                move |_, window, cx| {
                    let _ = clear.update(cx, |dialog, cx| dialog.clear(window, cx));
                },
            ))
            .child(button(
                "alias-cancel",
                t(cx, "dangerDialog.cancel"),
                ButtonKind::Outline,
                saving,
                &theme,
                move |_, window, cx| {
                    let _ = cancel.update(cx, |dialog, cx| dialog.cancel(window, cx));
                },
            ))
            .child(button(
                "alias-save",
                t(cx, "common.save"),
                ButtonKind::Primary,
                save_disabled,
                &theme,
                move |_, window, cx| {
                    let _ = confirm.update(cx, |dialog, cx| dialog.confirm(window, cx));
                },
            ));

        let content = v_flex()
            .id("alias-dialog")
            .debug_selector(|| "alias-dialog".into())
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
                let covered = overlay::host(window, cx).is_some_and(|host| host.read(cx).prompt().is_some());
                if !covered {
                    let _ = outside.update(cx, |dialog, cx| dialog.cancel(window, cx));
                }
            })
            .child(header)
            .child(body)
            .child(footer_row)
            .child(div().absolute().top_2().right_2().child(
                icon_button("alias-close", IconName::X, 28., 16., ButtonVariant::Ghost, false, &theme).on_click(
                    move |_, window, cx| {
                        let _ = cancel_x.update(cx, |dialog, cx| dialog.cancel(window, cx));
                    },
                ),
            ));

        div().size_full().p(ds(overlay::VIEWPORT_MARGIN)).flex().items_center().justify_center().child(
            v_flex()
                .id("alias-surface")
                .debug_selector(|| "alias-surface".into())
                .w(ds(ALIAS_DIALOG_WIDTH))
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
                .focus_trap("alias-trap", &self.focus),
        )
    }
}

/// Opens the dialog in the overlay dialog layer of `window` and focuses its input. `None` when the window
/// has no layer or a dialog is already open in it.
pub fn open_alias_dialog(
    db: u32,
    current: &str,
    save: SaveFn,
    window: &mut Window,
    cx: &mut App,
) -> Option<Entity<AliasDialog>> {
    use gpui_kit::AppContext as _;
    let host = overlay::host(window, cx)?;
    if host.read(cx).dialog().is_some() {
        return None;
    }
    let dialog = cx.new(|cx| AliasDialog::new(db, current, save, window, cx));
    let restore = window.focused(cx).map(|focus| focus.downgrade());
    dialog.update(cx, |dialog, _| dialog.restore_focus = restore);
    overlay::show_dialog(dialog.clone().into(), window, cx);
    let input = dialog.read(cx).input.clone();
    input.update(cx, |input, cx| input.focus(window, cx));
    Some(dialog)
}
