//! The config step footer and what its buttons do (`ConnectionDialog.vue`):
//!
//! - Footer CD:8929-8965: Previous (new connections), the test status line with its Copy
//!   button, the visible-databases button ([`super::visible_databases`]), Test, and Save / Save &
//!   Connect.
//! - Test CD:3550-3592 with `applySuccessfulConnectionTest` / `persistSuccessfulConnectionTest`
//!   CD:2055-2096; the "Connection failed" modal CD:9015-9039 opened by `showConnectionError`
//!   CD:1843-1848; Save CD:5408-5468.
//!
//! Test and connect use the full submitted config (typed password included); only the copy
//! `save_connection` persists is blanked (`SubmitConfig::for_persist`). Every dbx-core future
//! runs on `services::runtime()`.

use crate::workspace::metrics::{ds, ds_px, ds_px_cx};
use std::future::Future;
use std::time::Duration;

use dbx_core::models::connection::{ConnectionConfig, ConnectionTestResult, DatabaseConnectionInfo};
use futures::future::BoxFuture;
use gpui_kit::component::dialog::DialogEntrance;
use gpui_kit::component::{h_flex, v_flex, WindowExt as _};
use gpui_kit::{
    div, prelude::*, px, rgb, AnyElement, App, ClipboardItem, Context, FocusHandle, FontWeight, IntoElement, Render,
    SharedString, Window,
};

use super::database_info::TestedInfo;
use super::dialog::{ConnectionDialog, ConnectionDialogEvent, TestScope, TestState};
use super::password_prompt::PasswordPromptQueue;
use super::widgets::{button_frame, dialog_close_slot, icon, icon_button, text_button, ButtonVariant};
use crate::connections::connect_flow::{connect_with_prompt, PasswordAnswer, PasswordPrompter};
use crate::connections::form::normalize_transport_layer;
use crate::connections::form_rows::{ConfigTab, SCHEMA_AWARE_TYPES};
use crate::connections::rules::validate_transport_layers;
use crate::connections::rules::{
    append_connection_error_hints, configured_database_product_name, connection_config_fingerprint,
    connection_uses_connection_root_schema_mode, normalize_database_connection_info,
};
use crate::connections::service::{self, SaveMode};
use crate::connections::submit::{
    connection_config_for_submit, form_value_for_submit, with_saved_database_info, SubmitConfig, SubmitError,
};
use crate::connections::timeout_inheritance;
use crate::connections::type_options::sql_server_uses_legacy_compatibility;
use crate::i18n::backend_errors::translate_backend_error;
use crate::i18n::{t, t_args};
use crate::icons::IconName;
use crate::services::{self, Services};
use crate::settings::editor::EditorSettingsView;
use crate::theme::{with_opacity, DbxTheme};
use crate::workspace::title_bar::Toast;
use crate::workspace::with_tooltip;

/// `text-green-600` / `text-red-600` (Tailwind v4 sRGB, CD:8936).
pub const TEST_SUCCESS_COLOR: u32 = super::widgets::GREEN_600;
pub const TEST_FAILURE_COLOR: u32 = super::widgets::RED_600;
/// `DialogContent class="sm:max-w-[680px]"` (CD:9016).
pub const ERROR_MODAL_WIDTH: f32 = 680.;
/// `<pre class="max-h-72">` (CD:9023).
pub const ERROR_DETAIL_MAX_HEIGHT: f32 = 288.;
/// `CONNECTION_ATTEMPT_CANCELLED_MESSAGE` (`stores/connectionStore.ts:392`).
pub const CONNECTION_ATTEMPT_CANCELLED_MESSAGE: &str = "Connection attempt was cancelled";
pub use crate::connections::timeout_inheritance::SHOW_NOTES_KEY;

/// `useToast().toast(message, ms)`.
pub(crate) fn toast(message: SharedString, ms: u64, cx: &mut App) {
    Toast::show(message, Duration::from_millis(ms), cx);
}

/// Runs `future` on the dbx-core runtime and resolves on any executor.
pub(crate) fn on_runtime<T: Send + 'static>(
    future: impl Future<Output = T> + Send + 'static,
) -> impl Future<Output = Result<T, String>> {
    let handle = services::runtime().map(|runtime| runtime.spawn(future));
    async move {
        match handle {
            Ok(handle) => handle.await.map_err(|error| format!("dbx-core task failed: {error}")),
            Err(error) => Err(error),
        }
    }
}

/// A prompter for windows without the prompt queue: every request is cancelled.
struct NoPrompter;

impl PasswordPrompter for NoPrompter {
    fn request(&self, _: String, _: String) -> BoxFuture<'static, Option<PasswordAnswer>> {
        Box::pin(async { None })
    }
}

/// `isSqlServerTlsHandshakeFailure` (CD:2022-2025).
fn is_sql_server_tls_handshake_failure(message: &str) -> bool {
    let text = message.to_lowercase();
    text.contains("sql server")
        && text.contains("tls")
        && (text.contains("handshake") || text.contains("eof") || text.contains("performing i/o"))
}

/// `mongodbAuthFailureHint` (`lib/mongo/mongoConnectionOptions.ts:57-96`); its hints are English
/// literals in Vue too.
pub fn mongodb_auth_failure_hint(message: &str) -> String {
    let lower = message.to_lowercase();
    let with = |hint: &str| format!("{message}\n\n{hint}");
    if lower.contains("tlsallowinvalidhostnames is an invalid option") {
        return with("DBX uses the Rust MongoDB driver (rustls), which does not accept tlsAllowInvalidHostnames in the connection string. Use tlsAllowInvalidCertificates=true instead. This is commonly required for AWS DocumentDB over an SSH tunnel because the local endpoint is 127.0.0.1 while the server certificate is issued for the DocumentDB hostname.");
    }
    if message.contains("certificate not valid for name \"127.0.0.1\"")
        || (message.contains("invalid peer certificate") && message.contains("127.0.0.1") && message.contains("docdb"))
    {
        return with("TLS hostname verification failed because the SSH tunnel connects to 127.0.0.1, but the DocumentDB certificate is issued for the cluster hostname. Add tlsAllowInvalidCertificates=true to URL params. Keep tlsCAFile configured so the certificate chain is still trusted when possible.");
    }
    if message.contains("cannot specify multiple seeds with directConnection=true") {
        return with("MongoDB directConnection=true can only be used with a single host. Remove directConnection=true when using a multi-host replica set URL, or keep only one reachable host if you need a direct connection.");
    }
    if message.contains("no records found") && message.contains("_mongodb._tcp.") {
        return with("MongoDB SRV URLs require a DNS hostname with SRV records. For an IP address or normal host:port endpoint, use mongodb://host:port instead of mongodb+srv://host.");
    }
    if message.contains("ReplicaSetNoPrimary") && message.contains("127.0.0.1:27017") {
        return with("The replica set is advertising 127.0.0.1:27017, which points back to this app machine instead of the MongoDB server. Add directConnection=true for a single reachable endpoint, or reconfigure the replica set members to advertise addresses reachable from this app.");
    }
    if message.contains("must be URL encoded") || message.contains("cannot contain unescaped %") {
        return with("MongoDB URL mode requires reserved characters in usernames and passwords to be percent-encoded. For example, @ becomes %40, # becomes %23, / becomes %2F, : becomes %3A, and % becomes %25.");
    }
    if message.contains("not authorized") && message.contains("listDatabases") {
        return with("This MongoDB user can authenticate but does not have permission to run listDatabases on admin. Grant listDatabases/cluster monitor privileges, or set a specific default database that the user can access.");
    }
    if message.contains("Current authentication database:") {
        return message.to_string();
    }
    let source = message.find("source='").and_then(|start| {
        let rest = &message[start + "source='".len()..];
        rest.find('\'').filter(|end| *end > 0).map(|end| &rest[..end])
    });
    let Some(source) = source.filter(|_| message.contains("Exception authenticating MongoCredential")) else {
        return message.to_string();
    };
    let verification = format!("Current authentication database: {source}. The server rejected these credentials. Verify the username and password, and confirm that the user was created in {source}.");
    if source.to_lowercase() == "admin" {
        return with(&verification);
    }
    with(&format!("{verification} If the user was created in admin, set Authentication database to admin or add authSource=admin to URL params."))
}

/// What a finished Save hands back to the UI thread: the connection save, the note-visibility
/// save, and the settings copy both wrote to (merged into the live global by key).
type SaveOutcome = (Result<ConnectionConfig, String>, Result<(), String>, EditorSettingsView);

/// Merges the connection keys a save / delete changed (`ours` against the `base` copy it started
/// from) into the live `EditorSettingsView` global, keeping any other change made meanwhile.
pub(crate) fn merge_connection_settings(base: &EditorSettingsView, ours: &EditorSettingsView, cx: &mut App) {
    let Some(mut live) = cx.try_global::<EditorSettingsView>().cloned() else { return };
    if timeout_inheritance::merge_connection_keys(base, ours, &mut live) {
        cx.set_global(live);
    }
}

impl ConnectionDialog {
    /// The saved id while editing (`editingId`).
    pub(crate) fn editing_id(&self) -> Option<&str> {
        match self.mode() {
            super::dialog::DialogMode::Edit { id } => Some(id.as_str()),
            super::dialog::DialogMode::New { .. } => None,
        }
    }

    /// `connectionConfigForSubmit(id, generatedName)`: a blank name becomes `generated_name`
    /// when that is set, else a generated one.
    pub(crate) fn submit_config(&self, id: &str, generated_name: &str) -> Result<SubmitConfig, SubmitError> {
        let mut random = || uuid::Uuid::new_v4().as_u128() as u32;
        let generated = generated_name.trim();
        if !generated.is_empty() && self.form.config.name.trim().is_empty() {
            let mut form = self.form.clone();
            form.config.name = generated.to_string();
            return connection_config_for_submit(&form, id, &mut random);
        }
        connection_config_for_submit(&self.form, id, &mut random)
    }

    fn translate(cx: &App) -> impl Fn(&str, &[(&str, &str)]) -> String + '_ {
        move |key: &str, args: &[(&str, &str)]| t_args(cx, key, args).to_string()
    }

    /// `ensureConnectionHostResolvedFromUrl` (CD:3692-3696).
    pub(crate) fn ensure_connection_host_resolved(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if !self.form.has_pending_url_input() {
            return true;
        }
        let applied = self.apply_connection_url_to_form(cx);
        self.sync_inputs(window, cx);
        applied
    }

    pub fn is_testing(&self) -> bool {
        matches!(self.current_test_state(), TestState::Running { .. })
    }

    pub fn is_saving(&self) -> bool {
        self.saving
    }

    /// `testConnection` (CD:3550-3592). The result of a run that is no longer the current
    /// `testRunId` (a newer test, or a type / mode / URL change since) is dropped.
    pub fn test(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.testing_ssh_tunnel() {
            return;
        }
        if !self.ensure_connection_host_resolved(window, cx) {
            return;
        }
        self.form.test_run_id += 1;
        let run_id = self.form.test_run_id;
        self.test_state = TestState::Running { run_id };
        self.test_result_copied = false;
        let source_name = self.form.config.name.clone();
        let id = self.editing_id().map_or_else(|| self.draft_test_id.clone(), str::to_string);
        let config = match self.submit_config(&id, "") {
            Ok(submit) => submit.config,
            Err(error) => {
                let message = error.render(&Self::translate(cx));
                self.fail_test(run_id, message, window, cx);
                return;
            }
        };
        let Some(services) = cx.try_global::<Services>().cloned() else {
            self.fail_test(run_id, "Services are not available".into(), window, cx);
            return;
        };
        let task = on_runtime({
            let config = config.clone();
            async move { service::test_connection(&services, config).await }
        });
        cx.spawn_in(window, async move |this, cx| {
            let result = task.await.and_then(|result| result);
            let _ = this
                .update_in(cx, |this, window, cx| this.finish_test(run_id, config, source_name, result, window, cx));
        })
        .detach();
        cx.notify();
    }

    pub(crate) fn finish_test(
        &mut self,
        run_id: u64,
        config: ConnectionConfig,
        source_name: String,
        result: Result<ConnectionTestResult, String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if run_id != self.form.test_run_id {
            return;
        }
        match result {
            Ok(result) => {
                // `normalizeConnectionTestResult` (api): the product and database fall back to
                // the configured ones.
                let info = result.database_info.as_ref().and_then(|info| serde_json::to_value(info).ok());
                let product = configured_database_product_name(&config);
                let info =
                    normalize_database_connection_info(info.as_ref(), Some(&product), config.database.as_deref());
                let mut successful = config;
                if successful.db_type.as_str() == "mongodb" && result.message.to_lowercase().contains("legacy driver") {
                    self.form.set_mongo_driver_mode(true);
                    if let Ok(submit) = self.submit_config(&successful.id, &successful.name) {
                        successful = submit.config;
                    }
                }
                // `applySuccessfulConnectionTest`.
                self.tested = Some(TestedInfo {
                    fingerprint: connection_config_fingerprint(&successful, &source_name),
                    id: successful.id.clone(),
                    generated_name: successful.name.clone(),
                    info: info.clone(),
                });
                self.test_state =
                    TestState::Done { run_id, ok: true, message: result.message.clone(), scope: TestScope::Connection };
                self.persist_successful_test(info, &successful, &source_name, run_id, cx);
            }
            Err(raw) => {
                let message = append_connection_error_hints(
                    Some(&config),
                    &mongodb_auth_failure_hint(&raw),
                    &Self::translate(cx),
                );
                if config.db_type.as_str() == "sqlserver"
                    && !sql_server_uses_legacy_compatibility(&config)
                    && is_sql_server_tls_handshake_failure(&message)
                {
                    self.config_tab = ConfigTab::Advanced;
                }
                self.fail_test(run_id, message, window, cx);
            }
        }
        cx.notify();
    }

    /// A failed test: the red status line and the "Connection failed" modal.
    fn fail_test(&mut self, run_id: u64, message: String, window: &mut Window, cx: &mut Context<Self>) {
        self.tested = None;
        self.test_state = TestState::Done { run_id, ok: false, message: message.clone(), scope: TestScope::Connection };
        self.show_connection_error(message, window, cx);
        cx.notify();
    }

    /// `connectionConfigForSshTunnelTest` CD:3811-3815: `formValueForSubmit` with the id, the
    /// layers normalised and validated (`normalizeTransportLayersForSubmit` CD:3799-3809). The
    /// rest of `connectionConfigForSubmit` does not run, so a type's own checks do not block it.
    fn ssh_tunnel_test_config(&self, id: &str, cx: &App) -> Result<ConnectionConfig, String> {
        let translate = Self::translate(cx);
        let mut config = form_value_for_submit(&self.form).map_err(|error| error.render(&translate))?;
        config.id = id.to_string();
        config.transport_layers = config.transport_layers.iter().map(normalize_transport_layer).collect();
        validate_transport_layers(&mut config, &translate)?;
        Ok(config)
    }

    /// `testSshTunnel` (CD:3594-3614): Test SSH tunnel on the Tunnel / Proxy tab. It clears the
    /// status line, then shows "SSH tunnel connection successful" or the raw error (and the
    /// "Connection failed" modal). A result for an older `testRunId` is dropped.
    pub fn test_ssh_tunnel(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.is_testing() || self.testing_ssh_tunnel() {
            return;
        }
        self.form.test_run_id += 1;
        let run_id = self.form.test_run_id;
        self.ssh_test_run = Some(run_id);
        self.test_state = TestState::Idle;
        self.test_result_copied = false;
        cx.notify();
        let id = self.editing_id().map_or_else(|| self.draft_test_id.clone(), str::to_string);
        let config = match self.ssh_tunnel_test_config(&id, cx) {
            Ok(config) => config,
            Err(message) => return self.finish_ssh_tunnel_test(run_id, Err(message), window, cx),
        };
        let Some(services) = cx.try_global::<Services>().cloned() else {
            return self.finish_ssh_tunnel_test(run_id, Err("Services are not available".into()), window, cx);
        };
        let task = on_runtime(async move { service::test_ssh_tunnel(&services, config).await });
        cx.spawn_in(window, async move |this, cx| {
            let result = task.await.and_then(|result| result);
            let _ = this.update_in(cx, |this, window, cx| this.finish_ssh_tunnel_test(run_id, result, window, cx));
        })
        .detach();
    }

    fn finish_ssh_tunnel_test(
        &mut self,
        run_id: u64,
        result: Result<String, String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if run_id != self.form.test_run_id {
            return;
        }
        self.ssh_test_run = None;
        match result {
            Ok(message) => {
                self.test_state = TestState::Done { run_id, ok: true, message, scope: TestScope::SshTunnel };
            }
            Err(message) => {
                self.test_state =
                    TestState::Done { run_id, ok: false, message: message.clone(), scope: TestScope::SshTunnel };
                self.show_connection_error(message, window, cx);
            }
        }
        cx.notify();
    }

    /// `persistSuccessfulConnectionTest` (CD:2062-2096): while editing, a tested config that is
    /// still the saved one and the current draft stores its database info.
    fn persist_successful_test(
        &mut self,
        info: Option<DatabaseConnectionInfo>,
        config: &ConnectionConfig,
        source_name: &str,
        run_id: u64,
        cx: &mut Context<Self>,
    ) {
        let (Some(editing), Some(info)) = (self.editing_id().map(str::to_string), info) else { return };
        if self.saved_info.config_fingerprint.is_empty() {
            return;
        }
        let fingerprint = connection_config_fingerprint(config, source_name);
        let Ok(draft) = self.submit_config(&editing, &self.form.config.name) else { return };
        let draft_fingerprint = connection_config_fingerprint(&draft.config, &self.form.config.name);
        // `canPersistConnectionTestResult`.
        if config.id != editing
            || run_id != self.form.test_run_id
            || fingerprint != self.saved_info.config_fingerprint
            || draft_fingerprint != fingerprint
        {
            return;
        }
        let Some(services) = cx.try_global::<Services>().cloned() else { return };
        let task = on_runtime({
            let id = editing.clone();
            let info = info.clone();
            async move { services.connections().save_database_info(&id, Some(info)).await }
        });
        cx.spawn(async move |this, cx| {
            // The successful test stays valid when this optional metadata fails to save.
            if !matches!(task.await, Ok(Ok(()))) {
                return;
            }
            let _ = this.update(cx, |this, cx| {
                if run_id != this.form.test_run_id || this.editing_id() != Some(editing.as_str()) {
                    return;
                }
                this.saved_info.info = Some(info);
                this.saved_info.info_fingerprint = fingerprint;
                cx.notify();
            });
        })
        .detach();
    }

    /// `testResultMessage` (CD:3426-3430).
    pub fn test_result_message(&self, cx: &App) -> Option<(bool, String)> {
        let TestState::Done { ok, message, scope, .. } = self.current_test_state() else { return None };
        let text = if !ok {
            translate_backend_error(&Self::translate(cx), message)
        } else if *scope == TestScope::SshTunnel {
            t(cx, "connection.sshTunnelTestSuccess").to_string()
        } else {
            t(cx, "connection.testSuccess").to_string()
        };
        Some((*ok, text))
    }

    /// `copyTestResult` (CD:4946-4955).
    fn copy_test_result(&mut self, cx: &mut Context<Self>) {
        let Some((_, message)) = self.test_result_message(cx) else { return };
        cx.write_to_clipboard(ClipboardItem::new_string(message));
        self.test_result_copied = true;
        toast(t(cx, "grid.copied"), 2000, cx);
        cx.notify();
    }

    /// `showConnectionError` (CD:1843-1848): the "Connection failed" modal, a gpui-component
    /// `Root` dialog over the dialog layer. It closes itself (`DialogClose`, Esc, backdrop),
    /// never through `window.close_dialog`.
    pub(crate) fn show_connection_error(&mut self, message: String, window: &mut Window, cx: &mut Context<Self>) {
        let detail = translate_backend_error(&Self::translate(cx), &message);
        let modal = cx.new(|cx| ErrorModal { detail, copied: false, focus: cx.focus_handle() });
        self.error_modal = Some((modal.downgrade(), self.form.test_run_id));
        // No entrance / exit transition (parity-gaps "Transitions"): a closed modal leaves the
        // tree at once instead of sliding up.
        window.open_dialog(cx, move |dialog, window, _| {
            dialog
                .w(ds_px(ERROR_MODAL_WIDTH, window))
                .centered()
                .p_0()
                .close_button(false)
                .entrance(DialogEntrance::None)
                .child(modal.clone())
        });
    }

    /// `save` (CD:5408-5468). New: Save & Connect (JDBC: Save only); Edit: Save.
    pub fn save(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.ensure_connection_host_resolved(window, cx) {
            return;
        }
        if self.saving {
            return;
        }
        let info_for_save = self.visible_test_database_info().or_else(|| self.visible_saved_database_info());
        let editing = self.editing_id().map(str::to_string);
        let id = editing.clone().unwrap_or_else(|| self.draft_test_id.clone());
        let submit = match self.submit_config(&id, "") {
            Ok(submit) => {
                SubmitConfig { config: with_saved_database_info(submit.config, info_for_save.as_ref()), ..submit }
            }
            Err(error) => {
                let message = error.render(&Self::translate(cx));
                self.fail_save(message, window, cx);
                return;
            }
        };
        let (Some(services), Some(mut settings)) =
            (cx.try_global::<Services>().cloned(), cx.try_global::<EditorSettingsView>().cloned())
        else {
            self.fail_save("Services are not available".into(), window, cx);
            return;
        };
        let mode = match &editing {
            Some(_) => SaveMode::Edit,
            None => SaveMode::New { group_id: self.group.selected.clone() },
        };
        // `persistConnectionNoteVisibilityDraft`: only a changed draft is written.
        let persisted_note = settings.get(SHOW_NOTES_KEY).and_then(serde_json::Value::as_bool) == Some(true);
        let note = (self.note_draft_dirty && self.form.show_note_in_sidebar != persisted_note)
            .then_some(self.form.show_note_in_sidebar);
        self.saving = true;
        cx.notify();
        let base = settings.clone();
        let task = on_runtime({
            let submit = submit.clone();
            let base = base.clone();
            async move {
                let saved = service::save_connection(&services, &submit, mode, &mut settings).await;
                let mut note_saved = Ok(());
                if let (Ok(_), Some(show)) = (&saved, note) {
                    settings.set_raw(SHOW_NOTES_KEY, serde_json::Value::Bool(show));
                    note_saved = timeout_inheritance::save_connection_keys(&base, &settings, &services.storage).await;
                }
                (saved, note_saved, settings)
            }
        });
        cx.spawn_in(window, async move |this, cx| {
            let outcome = task.await;
            let _ = this.update_in(cx, |this, window, cx| this.finish_save(submit, base, outcome, window, cx));
        })
        .detach();
    }

    fn finish_save(
        &mut self,
        submit: SubmitConfig,
        base: EditorSettingsView,
        outcome: Result<SaveOutcome, String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.saving = false;
        cx.notify();
        let (saved, note_saved, settings) = match outcome {
            Ok(outcome) => outcome,
            Err(error) => return self.fail_save(error, window, cx),
        };
        // The settings copy holds what was stored, even after a failure (Task 5); only the keys
        // this save changed go into the live global.
        merge_connection_settings(&base, &settings, cx);
        let saved = match saved {
            Ok(saved) => saved,
            Err(cause) => return self.fail_save(mongodb_auth_failure_hint(&cause), window, cx),
        };
        let created = !self.is_editing();
        cx.emit(ConnectionDialogEvent::Saved { config: saved.clone(), created });
        if let Err(cause) = note_saved {
            let message =
                t_args(cx, "connection.savedSettingsFailed", &[("message", &mongodb_auth_failure_hint(&cause))]);
            return self.fail_save(message.to_string(), window, cx);
        }
        self.note_draft_dirty = false;
        if !created {
            self.close(window, cx);
            return;
        }
        self.draft_test_id = uuid::Uuid::new_v4().to_string();
        self.close(window, cx);
        if saved.db_type.as_str() == "jdbc" {
            return;
        }
        self.connect_after_save(submit.config, cx);
    }

    /// The connect after Save & Connect (CD:5442-5456): `ConnectStarted`, then the connect with
    /// the password prompt on the runtime, then `ConnectSucceeded` or `ConnectFailed`. A
    /// cancelled attempt reports nothing. The task keeps the dialog entity alive until then.
    fn connect_after_save(&mut self, config: ConnectionConfig, cx: &mut Context<Self>) {
        let name = config.name.clone();
        cx.emit(ConnectionDialogEvent::ConnectStarted(name.clone()));
        let Some(services) = cx.try_global::<Services>().cloned() else { return };
        let prompter: Box<dyn PasswordPrompter> = match PasswordPromptQueue::global(cx) {
            Some(queue) => Box::new(queue),
            None => Box::new(NoPrompter),
        };
        let hint_config = config.clone();
        let task = on_runtime(async move { connect_with_prompt(&services, config, prompter.as_ref()).await });
        let dialog = cx.entity();
        cx.spawn(async move |_, cx| {
            let result = task.await.and_then(|result| result);
            dialog.update(cx, |_, cx| match result {
                Ok(_) => cx.emit(ConnectionDialogEvent::ConnectSucceeded(name)),
                Err(message) if message.contains(CONNECTION_ATTEMPT_CANCELLED_MESSAGE) => {}
                Err(message) => {
                    let message = append_connection_error_hints(
                        Some(&hint_config),
                        &mongodb_auth_failure_hint(&message),
                        &Self::translate(cx),
                    );
                    cx.emit(ConnectionDialogEvent::ConnectFailed(message));
                }
            });
        })
        .detach();
    }

    /// A failed save: the red status line and the modal (CD:5460-5464).
    fn fail_save(&mut self, message: String, window: &mut Window, cx: &mut Context<Self>) {
        self.saving = false;
        let run_id = self.form.test_run_id;
        self.test_state = TestState::Done { run_id, ok: false, message: message.clone(), scope: TestScope::Connection };
        self.show_connection_error(message, window, cx);
        cx.notify();
    }

    /// The visible-schemas button (CD:8955): schema-aware types that filter databases and have a
    /// schema filter for the current database.
    fn visible_schemas_label(&self, cx: &App) -> Option<SharedString> {
        let c = &self.form.config;
        let db_type = c.db_type.as_str();
        if !SCHEMA_AWARE_TYPES.contains(&db_type) || connection_uses_connection_root_schema_mode(c) {
            return None;
        }
        let database = c.database.clone().unwrap_or_default();
        let selected = c.visible_schemas.as_ref()?.get(&database)?;
        Some(t_args(cx, "visibleSchemas.selectedCount", &[("selected", &selected.len().to_string()), ("total", "0")]))
    }

    /// The Save button's label (CD:8964).
    pub fn save_label_key(&self) -> &'static str {
        if self.saving {
            "common.loading"
        } else if self.is_editing() || self.form.config.db_type.as_str() == "jdbc" {
            "connection.save"
        } else {
            "connection.saveAndConnect"
        }
    }

    /// Whether Save is enabled (CD:8963: `isSaving || isTestingSshTunnel ||
    /// !hasRequiredConnectionTarget` disable it).
    pub fn can_save(&self) -> bool {
        !self.saving && !self.testing_ssh_tunnel() && self.form.has_required_connection_target()
    }

    /// `DialogFooter class="connection-dialog-footer flex min-w-0 shrink-0 items-center gap-2"`.
    pub(crate) fn render_config_footer(&mut self, theme: &DbxTheme, cx: &mut Context<Self>) -> AnyElement {
        let testing = self.is_testing();
        let busy_ssh = self.testing_ssh_tunnel();
        let back = (!self.is_editing()).then(|| {
            let disabled = self.saving || busy_ssh;
            button_frame("connection-footer-back", ButtonVariant::Outline, disabled, theme)
                .h(ds(32.))
                .px(ds(10.))
                .gap(ds(6.))
                .child(icon(IconName::ArrowLeft, 16., theme.foreground))
                .child(t(cx, "connection.back"))
                .when(!disabled, |button| {
                    button.on_click(cx.listener(|this, _, window, cx| this.back_to_picker(window, cx)))
                })
        });
        let status = self.test_result_message(cx).map(|(ok, message)| {
            let color = rgb(if ok { TEST_SUCCESS_COLOR } else { TEST_FAILURE_COLOR });
            let line = div()
                .id("connection-test-status")
                .debug_selector(|| "connection-test-status".into())
                .flex_1()
                .min_w_0()
                .truncate()
                .text_size(ds(12.))
                .line_height(ds(16.))
                .text_color(color)
                .child(message.clone());
            let line = with_tooltip(line, true, message.into());
            let copy = (!ok).then(|| {
                let (name, label) = if self.test_result_copied {
                    (IconName::Check, t(cx, "grid.copied"))
                } else {
                    (IconName::Copy, t(cx, "connection.copyTestResult"))
                };
                let button = icon_button("connection-test-copy", name, 20., 12., ButtonVariant::Ghost, false, theme)
                    .on_click(cx.listener(|this, _, _, cx| this.copy_test_result(cx)));
                with_tooltip(button, true, label)
            });
            (line, copy)
        });
        let (line, copy) = match status {
            Some((line, copy)) => (Some(line), copy),
            None => (None, None),
        };
        // `mr-auto flex min-w-0 flex-1 basis-0 items-center gap-2 overflow-hidden`.
        let left = h_flex()
            .debug_selector(|| "connection-footer-status".into())
            .flex_1()
            .flex_basis(px(0.))
            .min_w_0()
            .gap(ds(8.))
            .overflow_hidden()
            .children(back)
            .children(line)
            .children(copy);
        // CD:8950-8954: the visible-databases picker (the Oracle-like types list schemas in it).
        let visible = self.can_choose_visible_databases().then(|| self.render_visible_databases_button(theme, cx));
        let visible_schemas = self.visible_schemas_label(cx).map(|label| {
            button_frame("connection-footer-visible-schemas", ButtonVariant::Outline, true, theme)
                .h(ds(32.))
                .px(ds(10.))
                .gap(ds(6.))
                .child(icon(IconName::ListFilter, 16., theme.foreground).mr(ds(6.)))
                .child(label)
        });
        let test_disabled = testing || busy_ssh || self.saving;
        let test_label = t(cx, if testing { "connection.testing" } else { "connection.test" });
        let test = text_button("connection-footer-test", test_label, ButtonVariant::Outline, test_disabled, theme)
            .when(!test_disabled, |button| button.on_click(cx.listener(|this, _, window, cx| this.test(window, cx))));
        let save_disabled = !self.can_save();
        let save = text_button(
            "connection-footer-save",
            t(cx, self.save_label_key()),
            ButtonVariant::Default,
            save_disabled,
            theme,
        )
        .when(!save_disabled, |button| button.on_click(cx.listener(|this, _, window, cx| this.save(window, cx))));
        h_flex()
            .debug_selector(|| "connection-dialog-footer".into())
            .w_full()
            .min_w_0()
            .flex_shrink_0()
            .gap(ds(8.))
            .p(ds(16.))
            .border_t_1()
            .border_color(theme.border)
            .bg(with_opacity(theme.muted, 0.5))
            .rounded_b(theme.radius_lg - ds_px_cx(1., cx))
            .child(left)
            .children(visible)
            .children(visible_schemas)
            .child(test)
            .child(save)
            .into_any_element()
    }
}

/// The "Connection failed" modal body (CD:9015-9039): title, `connection.fullErrorMessage`, the
/// `<pre>` (`max-h-72 overflow-y-auto whitespace-pre-wrap break-all rounded-md border
/// bg-muted/30 p-3 text-xs leading-5 text-destructive`), and Copy error / Close.
pub struct ErrorModal {
    pub detail: String,
    pub copied: bool,
    /// Tracked by the modal body, inside the `Root` dialog: a `Cancel` dispatched from it closes
    /// this modal (and only this one), as `DialogClose` does.
    pub(crate) focus: FocusHandle,
}

impl ErrorModal {
    /// `copyConnectionErrorDetail` (CD:4978-4987).
    fn copy(&mut self, cx: &mut Context<Self>) {
        if self.detail.is_empty() {
            return;
        }
        cx.write_to_clipboard(ClipboardItem::new_string(self.detail.clone()));
        self.copied = true;
        toast(t(cx, "grid.copied"), 2000, cx);
        cx.notify();
    }
}

impl Render for ErrorModal {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = DbxTheme::get(cx);
        let (copy_icon, copy_key) =
            if self.copied { (IconName::Check, "grid.copied") } else { (IconName::Copy, "connection.copyError") };
        // `<Copy class="mr-1.5 h-3.5 w-3.5" />` inside the button's `gap-1.5`.
        let copy = button_frame("connection-error-copy", ButtonVariant::Outline, false, &theme)
            .h(ds(32.))
            .px(ds(10.))
            .gap(ds(6.))
            .child(icon(copy_icon, 14., theme.foreground).mr(ds(6.)))
            .child(t(cx, copy_key))
            .on_click(cx.listener(|this, _, _, cx| this.copy(cx)));
        let close = dialog_close_slot(
            "connection-error-close-slot",
            text_button("connection-error-close", t(cx, "common.close"), ButtonVariant::Default, false, &theme),
        );
        let close_x = dialog_close_slot(
            "connection-error-x-slot",
            icon_button("connection-error-x", IconName::X, 28., 16., ButtonVariant::Ghost, false, &theme),
        );
        v_flex()
            .debug_selector(|| "connection-error-modal".into())
            .track_focus(&self.focus)
            .relative()
            .w_full()
            .min_w_0()
            .text_size(ds(14.))
            .line_height(ds(20.))
            .child(
                v_flex()
                    .px(ds(16.))
                    .pt(ds(16.))
                    .gap(ds(16.))
                    .child(
                        div()
                            .text_size(ds(16.))
                            .line_height(ds(16.))
                            .font_weight(FontWeight::MEDIUM)
                            .child(t(cx, "connection.connectFailedTitle")),
                    )
                    .child(
                        v_flex()
                            .min_w_0()
                            .gap(ds(8.))
                            .child(div().text_color(theme.muted_foreground).child(t(cx, "connection.fullErrorMessage")))
                            .child(
                                div()
                                    .id("connection-error-detail")
                                    .debug_selector(|| "connection-error-detail".into())
                                    .w_full()
                                    .min_w_0()
                                    .max_h(ds(ERROR_DETAIL_MAX_HEIGHT))
                                    .overflow_y_scroll()
                                    .rounded(theme.radius_md)
                                    .border_1()
                                    .border_color(theme.border)
                                    .bg(with_opacity(theme.muted, 0.3))
                                    .p(ds(12.))
                                    .text_size(ds(12.))
                                    .line_height(ds(20.))
                                    .font_family("Menlo")
                                    .text_color(theme.destructive)
                                    .child(self.detail.clone()),
                            ),
                    ),
            )
            .child(
                h_flex()
                    .debug_selector(|| "connection-error-footer".into())
                    .mt(ds(16.))
                    .w_full()
                    .justify_end()
                    .gap(ds(8.))
                    .p(ds(16.))
                    .border_t_1()
                    .border_color(theme.border)
                    .bg(with_opacity(theme.muted, 0.5))
                    .child(copy)
                    .child(close),
            )
            .child(div().absolute().top(ds(8.)).right(ds(8.)).child(close_x))
    }
}
