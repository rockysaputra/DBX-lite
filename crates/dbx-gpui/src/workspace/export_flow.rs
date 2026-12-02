//! Connection export (P2.8 Task 10c, the export half): the connection select dialog, the
//! passphrase dialog, the "export without encryption" confirm, the save panel and the file write.
//!
//! Mirrors `composables/useDialogSources.ts:366-432` (`onExportClick`, `onExportConnectionsSelected`,
//! `onExportConfirm`, `onRequestUnencryptedExport`, `onConfigUnencryptedExport*`),
//! `components/config/ConfigPassphraseDialog.vue` (export mode),
//! `components/config/ConfigConnectionSelectDialog.vue` (export mode, shared with the import half in
//! `import_flow.rs`), the unencrypted-export dialog of `components/layout/AppDialogs.vue:356-367`,
//! `stores/connectionStore.ts` `exportConnectionsToFile` :8561 and
//! `lib/backend/exportPassphraseSession.ts`.
//!
//! Threading: the Keychain reads, the PBKDF2 / AES work and the file write run on
//! `services::runtime()`; the UI thread draws dialogs and applies results.
//!
//! Secrets: the passphrase is remembered in memory for the session only (`remembered_passphrase`),
//! as Vue's `exportPassphraseSession`; it is never written to Storage, settings, a file, a log or a
//! toast. The exported text (which holds every selected password) lives in one task's closure
//! until the file is written. No type here prints its data.

use crate::workspace::metrics::{ds, ds_px};
use std::path::PathBuf;
use std::time::Duration;

use gpui_kit::component::dialog::DialogEntrance;
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::{h_flex, v_flex, WindowExt as _};
use gpui_kit::{
    div, prelude::*, Context, Entity, FontWeight, IntoElement, Render, SharedString, Subscription, WeakEntity, Window,
};

use super::import_flow::{blocking, frame, title_text, SelectDialog, SelectMode};
use super::title_bar::Toast;
use super::Workspace;
use crate::connection_dialog::footer::on_runtime;
use crate::connection_dialog::widgets::{
    button_frame, dialog_close_slot, icon, icon_button, text_button, ButtonVariant,
};
use crate::connections::transfer::bundle::{
    collect_export_bundle, export_file_content, ExportProtection, ExportTimeouts, DEFAULT_FILE_NAME,
};
use crate::connections::transfer::TransferError;
use crate::i18n::t;
use crate::icons::IconName;
use crate::services::Services;
use crate::settings::editor::EditorSettingsView;
use crate::theme::DbxTheme;

/// `ConfigPassphraseDialog.vue`: `sm:max-w-[440px]`.
pub const EXPORT_PASSPHRASE_DIALOG_WIDTH: f32 = 440.;
/// `AppDialogs.vue:357`: `sm:max-w-[440px]`.
pub const UNENCRYPTED_CONFIRM_WIDTH: f32 = 440.;
/// `toast(t("configExport.exportSuccess"), 2000)`.
const EXPORT_TOAST_MS: u64 = 2_000;
/// `ConfigPassphraseDialog.vue`: a passphrase needs at least 4 characters (`.length`, UTF-16 units).
pub const MIN_PASSPHRASE_UNITS: usize = 4;

/// The export state a [`Workspace`] owns.
#[derive(Default)]
pub(super) struct ExportFlow {
    /// Bumped by every export start and every clear; a result of an older one is ignored.
    epoch: u64,
    /// `rememberedExportPassphrase`: memory only, for the session.
    remembered_passphrase: String,
    /// `pendingExportConnectionIds`.
    pending_ids: Vec<String>,
    /// `configExportBusy`.
    busy: bool,
    /// The passphrase dialog is closing to open the unencrypted confirm (`onRequestUnencryptedExport`).
    to_confirm: bool,
    select: Option<WeakEntity<SelectDialog>>,
    passphrase: Option<WeakEntity<ExportPassphraseDialog>>,
    confirm: Option<WeakEntity<UnencryptedConfirm>>,
}

/// The validation of `ConfigPassphraseDialog.vue` `confirm()` in export mode: the i18n key of the
/// error, if any.
pub fn passphrase_error_key(passphrase: &str, confirm: &str) -> Option<&'static str> {
    if passphrase.is_empty() {
        return Some("configExport.passphraseRequired");
    }
    if passphrase != confirm {
        return Some("configExport.passphraseMismatch");
    }
    if passphrase.encode_utf16().count() < MIN_PASSPHRASE_UNITS {
        return Some("configExport.passphraseTooShort");
    }
    None
}

// ---------------------------------------------------------------------- passphrase dialog

/// `ConfigPassphraseDialog.vue` in export mode.
pub struct ExportPassphraseDialog {
    workspace: WeakEntity<Workspace>,
    input: Entity<InputState>,
    confirm_input: Entity<InputState>,
    /// `error`: the dialog's own message.
    error: Option<SharedString>,
    /// `externalError`: the last export failure.
    external_error: SharedString,
    /// `busy`.
    busy: bool,
    _enter: Subscription,
}

impl ExportPassphraseDialog {
    fn new(
        workspace: WeakEntity<Workspace>,
        remembered: String,
        external_error: SharedString,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let placeholder = t(cx, "configExport.passphrasePlaceholder");
        let confirm_placeholder = t(cx, "configExport.passphraseConfirmPlaceholder");
        let input = cx.new(|cx| InputState::new(window, cx).masked(true).placeholder(placeholder));
        let confirm_input = cx.new(|cx| InputState::new(window, cx).masked(true).placeholder(confirm_placeholder));
        if !remembered.is_empty() {
            // The remembered passphrase fills both fields.
            input.update(cx, |input, cx| input.set_value(remembered.clone(), window, cx));
            confirm_input.update(cx, |input, cx| input.set_value(remembered, window, cx));
        }
        // `@keydown.enter="confirm"` is on the confirm field only in export mode.
        let enter = cx.subscribe_in(&confirm_input, window, |this, _, event: &InputEvent, window, cx| {
            if let InputEvent::PressEnter { .. } = event {
                this.confirm(window, cx);
            }
        });
        ExportPassphraseDialog {
            workspace,
            input,
            confirm_input,
            error: None,
            external_error,
            busy: false,
            _enter: enter,
        }
    }

    /// `displayError`.
    pub fn display_error(&self) -> Option<SharedString> {
        self.error.clone().or_else(|| Some(self.external_error.clone()).filter(|text| !text.is_empty()))
    }

    pub fn is_busy(&self) -> bool {
        self.busy
    }

    /// Types both fields (test seam).
    pub fn set_passphrases(&mut self, passphrase: &str, confirm: &str, window: &mut Window, cx: &mut Context<Self>) {
        let (passphrase, confirm) = (passphrase.to_string(), confirm.to_string());
        self.input.update(cx, |input, cx| input.set_value(passphrase, window, cx));
        self.confirm_input.update(cx, |input, cx| input.set_value(confirm, window, cx));
        cx.notify();
    }

    /// The first field's text (test seam: the remembered passphrase echoes here).
    pub fn passphrase_text(&self, cx: &gpui_kit::App) -> String {
        self.input.read(cx).value().to_string()
    }

    /// `confirm()`: validation, then the workspace exports encrypted.
    pub fn confirm(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.busy {
            return;
        }
        let passphrase = self.input.read(cx).value().to_string();
        let confirm = self.confirm_input.read(cx).value().to_string();
        if let Some(key) = passphrase_error_key(&passphrase, &confirm) {
            self.error = Some(t(cx, key));
            cx.notify();
            return;
        }
        self.error = None;
        let workspace = self.workspace.clone();
        window.defer(cx, move |window, cx| {
            let _ = workspace
                .update(cx, |workspace, cx| workspace.run_export(ExportProtection::Encrypted(passphrase), window, cx));
        });
    }

    /// `emit("requestUnencrypted")`.
    pub fn request_unencrypted(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.busy {
            return;
        }
        let workspace = self.workspace.clone();
        window.defer(cx, move |window, cx| {
            let _ = workspace.update(cx, |workspace, cx| workspace.request_unencrypted_export(window, cx));
        });
    }

    fn set_busy(&mut self, busy: bool, cx: &mut Context<Self>) {
        self.busy = busy;
        cx.notify();
    }

    fn show_failure(&mut self, message: SharedString, cx: &mut Context<Self>) {
        self.external_error = message;
        cx.notify();
    }
}

impl Render for ExportPassphraseDialog {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = DbxTheme::get(cx);
        let busy = self.busy;
        let title = h_flex()
            .items_center()
            .gap(ds(8.))
            .text_size(ds(16.))
            .line_height(ds(16.))
            .font_weight(FontWeight::MEDIUM)
            .child(icon(IconName::Lock, 20., theme.foreground))
            .child(t(cx, "configExport.passphraseTitle"));
        let label = |text: SharedString| div().line_height(ds(14.)).font_weight(FontWeight::MEDIUM).child(text);
        let error = self.display_error().map(|message| {
            div().debug_selector(|| "export-passphrase-error".into()).text_color(theme.destructive).child(message)
        });
        let body = v_flex()
            .py(ds(16.))
            .gap(ds(16.))
            .child(
                div()
                    .debug_selector(|| "export-passphrase-hint".into())
                    .text_color(theme.muted_foreground)
                    .child(t(cx, "configExport.passphraseExportHint")),
            )
            .child(
                v_flex()
                    .gap(ds(8.))
                    .child(label(t(cx, "configExport.passphrase")))
                    .child(Styled::h(Input::new(&self.input).disabled(busy), ds(32.)).mask_toggle()),
            )
            .child(
                v_flex()
                    .gap(ds(8.))
                    .child(label(t(cx, "configExport.passphraseConfirm")))
                    .child(Styled::h(Input::new(&self.confirm_input).disabled(busy), ds(32.)).mask_toggle()),
            )
            .children(error);
        let unencrypted = button_frame("export-passphrase-unencrypted", ButtonVariant::Outline, busy, &theme)
            .h(ds(32.))
            .px(ds(10.))
            .child(t(cx, "configExport.exportUnencrypted"))
            .when(!busy, |button| {
                button.on_click(cx.listener(|this, _, window, cx| this.request_unencrypted(window, cx)))
            });
        let encrypted = button_frame("export-passphrase-confirm", ButtonVariant::Default, busy, &theme)
            .h(ds(32.))
            .px(ds(10.))
            .child(t(cx, "configExport.exportEncrypted"))
            .when(!busy, |button| button.on_click(cx.listener(|this, _, window, cx| this.confirm(window, cx))));
        let x = dialog_close_slot(
            "export-passphrase-x-slot",
            icon_button("export-passphrase-x", IconName::X, 28., 16., ButtonVariant::Ghost, busy, &theme),
        );
        frame(
            "export-passphrase-dialog",
            &theme,
            title,
            body,
            h_flex().gap(ds(8.)).child(unencrypted).child(encrypted),
            Some(x),
        )
    }
}

// --------------------------------------------------------------------- unencrypted confirm

/// The "Export without encryption?" dialog (`AppDialogs.vue:356-367`).
pub struct UnencryptedConfirm {
    workspace: WeakEntity<Workspace>,
    busy: bool,
}

impl UnencryptedConfirm {
    pub fn is_busy(&self) -> bool {
        self.busy
    }

    fn set_busy(&mut self, busy: bool, cx: &mut Context<Self>) {
        self.busy = busy;
        cx.notify();
    }
}

impl Render for UnencryptedConfirm {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = DbxTheme::get(cx);
        let busy = self.busy;
        let workspace = self.workspace.clone();
        // `onConfigUnencryptedExportCancel`: back to the passphrase dialog.
        let cancel_workspace = self.workspace.clone();
        let cancel = if busy {
            text_button("export-unencrypted-cancel", t(cx, "dangerDialog.cancel"), ButtonVariant::Outline, true, &theme)
                .into_any_element()
        } else {
            dialog_close_slot(
                "export-unencrypted-cancel-slot",
                text_button(
                    "export-unencrypted-cancel",
                    t(cx, "dangerDialog.cancel"),
                    ButtonVariant::Outline,
                    false,
                    &theme,
                )
                .on_click(move |_, window, cx| {
                    let workspace = cancel_workspace.clone();
                    window.defer(cx, move |window, cx| {
                        let _ = workspace.update(cx, |workspace, cx| workspace.cancel_unencrypted_export(window, cx));
                    });
                }),
            )
            .into_any_element()
        };
        let confirm = text_button(
            "export-unencrypted-confirm",
            t(cx, "configExport.confirmUnencryptedExport"),
            ButtonVariant::Destructive,
            busy,
            &theme,
        )
        .when(!busy, |button| {
            button.on_click(move |_, window, cx| {
                let workspace = workspace.clone();
                window.defer(cx, move |window, cx| {
                    let _ = workspace
                        .update(cx, |workspace, cx| workspace.run_export(ExportProtection::Plaintext, window, cx));
                });
            })
        });
        frame(
            "export-unencrypted-dialog",
            &theme,
            title_text(t(cx, "configExport.unencryptedWarningTitle")),
            div()
                .debug_selector(|| "export-unencrypted-message".into())
                .text_color(theme.muted_foreground)
                .child(t(cx, "configExport.unencryptedWarningDescription")),
            h_flex().gap(ds(8.)).child(cancel).child(confirm),
            None::<gpui_kit::Div>,
        )
    }
}

// ------------------------------------------------------------------------------- the flow

impl Workspace {
    /// The export dialogs, for tests.
    pub fn export_dialogs(
        &self,
    ) -> (Option<Entity<SelectDialog>>, Option<Entity<ExportPassphraseDialog>>, Option<Entity<UnencryptedConfirm>>)
    {
        let flow = &self.export_flow;
        (
            flow.select.as_ref().and_then(WeakEntity::upgrade),
            flow.passphrase.as_ref().and_then(WeakEntity::upgrade),
            flow.confirm.as_ref().and_then(WeakEntity::upgrade),
        )
    }

    /// The passphrase remembered for this session (tests).
    pub fn remembered_export_passphrase(&self) -> &str {
        &self.export_flow.remembered_passphrase
    }

    /// The connection ids chosen in the select dialog (`pendingExportConnectionIds`).
    pub fn pending_export_ids(&self) -> &[String] {
        &self.export_flow.pending_ids
    }

    /// `clearPendingExportState`.
    fn clear_export_state(&mut self) {
        self.export_flow.epoch += 1;
        self.export_flow.pending_ids.clear();
        self.export_flow.busy = false;
        self.export_flow.to_confirm = false;
    }

    /// `onExportClick`: opens the select dialog over the saved connections.
    pub fn export_connections(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.import_menu_open = false;
        self.clear_export_state();
        let workspace = cx.weak_entity();
        let connections = self.saved_configs.clone();
        let dialog = cx.new(|_| SelectDialog::new(workspace, SelectMode::Export, connections));
        self.export_flow.select = Some(dialog.downgrade());
        let content = dialog.clone();
        window.open_dialog(cx, move |dialog, window, cx| {
            let dismissable = content.read(cx).dismissable();
            dialog
                .w(ds_px(super::import_flow::SELECT_DIALOG_WIDTH, window))
                .centered()
                .p_0()
                .close_button(false)
                .entrance(DialogEntrance::None)
                .overlay_closable(dismissable)
                .keyboard(dismissable)
                .child(content.clone())
        });
        cx.notify();
    }

    /// `onExportConnectionsSelected(ids)`: the select dialog closes and the passphrase dialog opens.
    pub(super) fn confirm_export_selection(&mut self, ids: Vec<String>, window: &mut Window, cx: &mut Context<Self>) {
        if ids.is_empty() {
            return;
        }
        self.export_flow.pending_ids = ids;
        if self.export_flow.select.as_ref().and_then(WeakEntity::upgrade).is_some() {
            window.close_dialog(cx);
        }
        self.open_export_passphrase_dialog(SharedString::default(), window, cx);
    }

    fn open_export_passphrase_dialog(
        &mut self,
        external_error: SharedString,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let workspace = cx.weak_entity();
        let remembered = self.export_flow.remembered_passphrase.clone();
        let dialog = cx.new(|cx| ExportPassphraseDialog::new(workspace, remembered, external_error, window, cx));
        self.export_flow.passphrase = Some(dialog.downgrade());
        self.export_flow.to_confirm = false;
        let epoch = self.export_flow.epoch;
        // `onConfigPassphraseOpenChange(false)` in export mode: closing discards the pending
        // selection unless the unencrypted confirm takes over.
        cx.observe_release(&dialog, move |this, _, _| {
            if this.export_flow.epoch == epoch && !this.export_flow.to_confirm {
                this.clear_export_state();
            }
        })
        .detach();
        let content = dialog.clone();
        window.open_dialog(cx, move |dialog, window, cx| {
            let dismissable = !content.read(cx).is_busy();
            dialog
                .w(ds_px(EXPORT_PASSPHRASE_DIALOG_WIDTH, window))
                .centered()
                .p_0()
                .close_button(false)
                .entrance(DialogEntrance::None)
                .overlay_closable(dismissable)
                .keyboard(dismissable)
                .child(content.clone())
        });
        let input = dialog.read(cx).input.clone();
        input.update(cx, |input, cx| input.focus(window, cx));
    }

    /// `onRequestUnencryptedExport`: the passphrase dialog closes, the confirm opens.
    pub(super) fn request_unencrypted_export(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.export_flow.busy {
            return;
        }
        self.export_flow.to_confirm = true;
        window.close_dialog(cx);
        self.open_unencrypted_confirm(window, cx);
    }

    fn open_unencrypted_confirm(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let workspace = cx.weak_entity();
        let confirm = cx.new(|_| UnencryptedConfirm { workspace, busy: false });
        self.export_flow.confirm = Some(confirm.downgrade());
        let epoch = self.export_flow.epoch;
        // `onConfigUnencryptedExportOpenChange(false)` goes back to the passphrase dialog; the pending
        // selection is kept.
        cx.observe_release(&confirm, move |this, _, _| {
            if this.export_flow.epoch == epoch {
                this.export_flow.to_confirm = false;
            }
        })
        .detach();
        let content = confirm.clone();
        window.open_dialog(cx, move |dialog, window, cx| {
            let dismissable = !content.read(cx).is_busy();
            dialog
                .w(ds_px(UNENCRYPTED_CONFIRM_WIDTH, window))
                .centered()
                .p_0()
                .close_button(false)
                .entrance(DialogEntrance::None)
                .overlay_closable(dismissable)
                .keyboard(dismissable)
                .child(content.clone())
        });
    }

    /// `onConfigUnencryptedExportCancel`: the confirm closes (its Cancel button already closes the
    /// dialog) and the passphrase dialog opens again.
    pub(super) fn cancel_unencrypted_export(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.export_flow.busy {
            return;
        }
        self.open_export_passphrase_dialog(SharedString::default(), window, cx);
    }

    /// `onExportConfirm` / `onConfigUnencryptedExportConfirm`: reads the connections (Keychain
    /// passwords included), builds and, when encrypted, encrypts the file text on the runtime; then
    /// the save panel; then the write. A cancelled panel leaves the dialog as it is; a failure shows
    /// `configExport.exportFailed` in the passphrase dialog; success remembers the passphrase,
    /// closes the dialogs, clears the selection and toasts `configExport.exportSuccess`.
    pub(super) fn run_export(&mut self, protection: ExportProtection, window: &mut Window, cx: &mut Context<Self>) {
        if self.export_flow.busy || self.export_flow.pending_ids.is_empty() {
            return;
        }
        let (Some(services), Some(settings)) =
            (cx.try_global::<Services>().cloned(), cx.try_global::<EditorSettingsView>().cloned())
        else {
            return;
        };
        self.export_flow.busy = true;
        self.set_export_busy(true, cx);
        let epoch = self.export_flow.epoch;
        let selected = self.export_flow.pending_ids.clone();
        let timeouts = ExportTimeouts::from_settings(&settings);
        let encrypted = matches!(protection, ExportProtection::Encrypted(_));
        let remember = match &protection {
            ExportProtection::Encrypted(passphrase) => Some(passphrase.clone()),
            ExportProtection::Plaintext => None,
        };
        let build = on_runtime(async move {
            let bundle = collect_export_bundle(&services, Some(&selected), &timeouts).await?;
            let content = blocking(move || export_file_content(&bundle, &protection))
                .await?
                .map_err(|error: TransferError| error.to_string())?;
            Ok::<String, String>(content)
        });
        cx.spawn_in(window, async move |this, cx| {
            let content = match build.await.and_then(|result| result) {
                Ok(content) => content,
                Err(message) => {
                    let required = message == TransferError::PassphraseRequired.to_string();
                    let _ =
                        this.update_in(cx, |this, window, cx| this.fail_export(epoch, required, encrypted, window, cx));
                    return;
                }
            };
            let directory = dirs::download_dir().or_else(dirs::home_dir).unwrap_or_else(|| PathBuf::from("."));
            let receiver = this.update(cx, |_, cx| cx.prompt_for_new_path(&directory, Some(DEFAULT_FILE_NAME)));
            let Ok(receiver) = receiver else { return };
            let picked = receiver.await;
            let path = match picked {
                Ok(Ok(Some(path))) => path,
                // `if (!path) return "cancelled"`: nothing changes.
                Ok(Ok(None)) => {
                    let _ = this.update(cx, |this, cx| {
                        if this.export_flow.epoch == epoch {
                            this.set_export_busy(false, cx);
                        }
                    });
                    return;
                }
                _ => {
                    let _ =
                        this.update_in(cx, |this, window, cx| this.fail_export(epoch, false, encrypted, window, cx));
                    return;
                }
            };
            let written = blocking(move || std::fs::write(&path, content).map_err(|_| ())).await;
            let ok = matches!(written, Ok(Ok(())));
            let _ = this.update_in(cx, |this, window, cx| {
                if ok {
                    this.finish_export(epoch, remember, window, cx);
                } else {
                    this.fail_export(epoch, false, encrypted, window, cx);
                }
            });
        })
        .detach();
    }

    fn set_export_busy(&mut self, busy: bool, cx: &mut Context<Self>) {
        self.export_flow.busy = busy;
        if let Some(dialog) = self.export_flow.passphrase.as_ref().and_then(WeakEntity::upgrade) {
            dialog.update(cx, |dialog, cx| dialog.set_busy(busy, cx));
        }
        if let Some(confirm) = self.export_flow.confirm.as_ref().and_then(WeakEntity::upgrade) {
            confirm.update(cx, |confirm, cx| confirm.set_busy(busy, cx));
        }
    }

    /// The success path: the passphrase is remembered only now (`rememberExportPassphrase`).
    fn finish_export(&mut self, epoch: u64, remember: Option<String>, window: &mut Window, cx: &mut Context<Self>) {
        if self.export_flow.epoch != epoch {
            return;
        }
        if let Some(passphrase) = remember {
            self.export_flow.remembered_passphrase = passphrase;
        }
        self.set_export_busy(false, cx);
        let confirm_open = self.export_flow.confirm.as_ref().and_then(WeakEntity::upgrade).is_some();
        let passphrase_open = self.export_flow.passphrase.as_ref().and_then(WeakEntity::upgrade).is_some();
        // The topmost dialog is the one that started the export.
        if confirm_open || passphrase_open {
            window.close_dialog(cx);
        }
        self.clear_export_state();
        Toast::show(t(cx, "configExport.exportSuccess"), Duration::from_millis(EXPORT_TOAST_MS), cx);
    }

    /// The failure path. Encrypted: the passphrase dialog shows `exportFailed` (or
    /// `passphraseRequired`). Unencrypted: the confirm closes and the passphrase dialog opens with
    /// `exportFailed`. Nothing of the error text reaches the user.
    fn fail_export(
        &mut self,
        epoch: u64,
        required: bool,
        encrypted: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.export_flow.epoch != epoch {
            return;
        }
        self.set_export_busy(false, cx);
        let key = if required { "configExport.passphraseRequired" } else { "configExport.exportFailed" };
        let message = t(cx, key);
        if encrypted {
            if let Some(dialog) = self.export_flow.passphrase.as_ref().and_then(WeakEntity::upgrade) {
                dialog.update(cx, |dialog, cx| dialog.show_failure(message, cx));
            }
            return;
        }
        self.export_flow.to_confirm = true;
        if self.export_flow.confirm.as_ref().and_then(WeakEntity::upgrade).is_some() {
            window.close_dialog(cx);
        }
        self.open_export_passphrase_dialog(message, window, cx);
    }
}
