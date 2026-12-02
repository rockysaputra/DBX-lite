//! Connection import (P2.8 Task 10c, the import half): the file picker, the passphrase dialog, the
//! connection select dialog, `applyConnectionsImport`, the success and failure toasts and the
//! import-layout confirm.
//!
//! Mirrors `composables/useDialogSources.ts:345-511` (`onImportClick`, `onImportConfirm`,
//! `onImportConnectionsSelected`, `finishImport`, `clearPendingImportState`),
//! `components/config/ConfigPassphraseDialog.vue` (import mode),
//! `components/config/ConfigConnectionSelectDialog.vue` (import mode) and the import-layout dialog of
//! `components/layout/AppDialogs.vue:368-384`.
//!
//! Entry points: the sidebar Import menu ([`Workspace::import_connections`] per source) and the
//! welcome "Import Connections" (DBX source). The export entry stays disabled (Task 10).
//!
//! Threading: the file is read and parsed, the passphrase derived and decrypted, and the result
//! saved on `services::runtime()` (`blocking` / `on_runtime`); the UI thread only draws and
//! applies results. Secrets: the parsed connections live in an `Arc<ConnectionBundle>` until the
//! import ends (finished, failed or dismissed), then are dropped; saving goes through the
//! repository, which sends every secret to the Keychain vault. The passphrase lives in the dialog's
//! input and in one task's closure; it is not stored or logged. No type here prints its data.

use crate::workspace::metrics::{ds, ds_px};
use std::future::Future;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use dbx_core::models::connection::ConnectionConfig;
use gpui_kit::component::dialog::DialogEntrance;
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::{h_flex, v_flex, WindowExt as _};
use gpui_kit::{
    div, percentage, prelude::*, svg, Animation, AnimationExt as _, Context, Entity, FontWeight, IntoElement,
    PathPromptOptions, Render, SharedString, Subscription, Transformation, WeakEntity, Window,
};

use super::title_bar::Toast;
use super::welcome::{db_type_name, driver_label, is_local_file};
use super::Workspace;
use crate::connection_dialog::footer::{merge_connection_settings, on_runtime};
use crate::connection_dialog::widgets::{
    button_frame, dialog_close_slot, icon, icon_button, native_checkbox, small_button, text_button, ButtonVariant,
};
use crate::connections::transfer::apply::{
    apply_connections_import, apply_datagrip_keychain_passwords, apply_sidebar_layout, read_system_keychain_password,
};
use crate::connections::transfer::{
    parse_import, read_import_file, ConnectionBundle, DatagripPayload, ImportSource, TransferError,
};
use crate::database_icon::{connection_icon_type, database_icon};
use crate::i18n::{t, t_args};
use crate::icons::IconName;
use crate::services::Services;
use crate::settings::editor::EditorSettingsView;
use crate::sidebar::layout::SidebarLayout;
use crate::theme::{with_opacity, DbxTheme};

/// `ConfigPassphraseDialog.vue`: `sm:max-w-[440px]`.
pub const PASSPHRASE_DIALOG_WIDTH: f32 = 440.;
/// `ConfigConnectionSelectDialog.vue`: `sm:max-w-[520px]`.
pub const SELECT_DIALOG_WIDTH: f32 = 520.;
/// `AppDialogs.vue:369`: `sm:max-w-[400px]`.
pub const LAYOUT_CONFIRM_WIDTH: f32 = 400.;
/// `ConfigConnectionSelectDialog.vue`: the list is `h-72`.
const SELECT_LIST_HEIGHT: f32 = 288.;
/// `finishImport`: a DBX import toasts for 2000 ms, the others for 4000 ms; a failure for 4000 ms.
const DBX_TOAST_MS: u64 = 2_000;
const OTHER_TOAST_MS: u64 = 4_000;

type KeychainReader = Arc<dyn Fn(&str) -> String + Send + Sync>;

/// The import in progress (`pendingImportContent`, `pendingImportSource`, `pendingImportPreview`,
/// `pendingDataGripPayload`). Prints nothing.
struct Pending {
    source: ImportSource,
    /// The text of an encrypted file (ciphertext), for the decrypt. Plain files are parsed at once.
    content: String,
    preview: Option<Arc<ConnectionBundle>>,
    datagrip: Option<DatagripPayload>,
}

/// The import state a [`Workspace`] owns.
pub(super) struct ImportFlow {
    /// Bumped by every import start and every clear; a result or release of an older one is ignored.
    epoch: u64,
    pending: Option<Pending>,
    /// A decrypt is running (repeat clicks are ignored).
    decrypting: bool,
    /// `applyingImportSelection`.
    applying: bool,
    keychain: KeychainReader,
    passphrase: Option<WeakEntity<PassphraseDialog>>,
    select: Option<WeakEntity<SelectDialog>>,
    layout: Option<WeakEntity<LayoutConfirm>>,
}

impl Default for ImportFlow {
    fn default() -> Self {
        ImportFlow {
            epoch: 0,
            pending: None,
            decrypting: false,
            applying: false,
            keychain: Arc::new(read_system_keychain_password),
            passphrase: None,
            select: None,
            layout: None,
        }
    }
}

/// What the file task found.
enum Read {
    Encrypted(String),
    Parsed { bundle: ConnectionBundle, datagrip: Option<DatagripPayload> },
}

/// Runs `work` on the dbx-core runtime's blocking pool and resolves on any executor.
pub(super) fn blocking<T: Send + 'static>(
    work: impl FnOnce() -> T + Send + 'static,
) -> impl Future<Output = Result<T, String>> {
    let task = on_runtime(async move {
        tokio::task::spawn_blocking(work).await.map_err(|error| format!("dbx-core task failed: {error}"))
    });
    async move { task.await? }
}

/// The file flow of `readImportFile` + `parseConnectionsImport(content, null)`: `None` when no path
/// was picked.
fn read_and_parse(source: ImportSource, paths: Vec<PathBuf>) -> Result<Option<Read>, TransferError> {
    let Some(file) = read_import_file(source, &paths)? else { return Ok(None) };
    if file.encrypted {
        return Ok(Some(Read::Encrypted(file.content)));
    }
    let datagrip = match source {
        ImportSource::Datagrip => Some(crate::connections::transfer::datagrip::datagrip_payload(&file.content)?),
        _ => None,
    };
    let bundle = parse_import(&file.content, None)?;
    Ok(Some(Read::Parsed { bundle, datagrip }))
}

/// The text a failure toasts (`e?.message`): Vue's translated message where it has one.
pub fn import_error_text(cx: &gpui_kit::App, error: &TransferError) -> SharedString {
    match error.i18n_key() {
        Some(key) => t(cx, key),
        None => error.to_string().into(),
    }
}

/// `importSuccessMessage`.
fn success_message(cx: &gpui_kit::App, source: ImportSource, count: usize, filled: usize) -> SharedString {
    let (count, filled) = (count.to_string(), filled.to_string());
    if count == "0" {
        return t(cx, "configExport.importNone");
    }
    match source {
        ImportSource::Navicat => t_args(cx, "configExport.importNavicatSuccess", &[("count", &count)]),
        ImportSource::Dbeaver => t_args(cx, "configExport.importDbeaverSuccess", &[("count", &count)]),
        ImportSource::Datagrip => {
            t_args(cx, "configExport.importDatagripSuccess", &[("count", &count), ("filled", &filled)])
        }
        ImportSource::Dbx => t_args(cx, "configExport.importSuccess", &[("count", &count)]),
    }
}

/// `connectionMeta`: driver label, endpoint and database, blanks dropped, joined with " · ".
pub fn connection_meta(config: &ConnectionConfig) -> String {
    let database = config.database.clone().unwrap_or_default();
    [driver_label(config), endpoint_label(config), database]
        .into_iter()
        .filter(|part| !part.trim().is_empty())
        .collect::<Vec<_>>()
        .join(" · ")
}

/// `connectionEndpointLabel` without its Cloudflare D1, Spanner and GaussDB multi-host cases
/// (parity-gaps "Welcome subtitles").
fn endpoint_label(config: &ConnectionConfig) -> String {
    let db_type = db_type_name(config);
    let database = config.database.clone().unwrap_or_default();
    if is_local_file(&db_type, config.port) {
        return [config.host.as_str(), database.as_str()]
            .into_iter()
            .find(|value| !value.is_empty())
            .unwrap_or("local")
            .to_string();
    }
    if !config.host.is_empty() && config.port != 0 {
        if config.host.contains(',') {
            return config.host.clone();
        }
        let host = if config.host.contains(':') { format!("[{}]", config.host) } else { config.host.clone() };
        return format!("{host}:{}", config.port);
    }
    if config.host.is_empty() {
        database
    } else {
        config.host.clone()
    }
}

// ------------------------------------------------------------------------------ dialog frame

/// `DialogContent` (`grid gap-4 p-4 text-sm`) with its header, body and `DialogFooter`
/// (`bg-muted/50 border-t p-4`), and the ghost X at `top-2 right-2`.
pub(super) fn frame(
    id: &'static str,
    theme: &DbxTheme,
    title: impl IntoElement,
    body: impl IntoElement,
    footer: impl IntoElement,
    close: Option<impl IntoElement>,
) -> impl IntoElement {
    v_flex()
        .debug_selector(move || id.to_string())
        .relative()
        .w_full()
        .min_w_0()
        .text_size(ds(14.))
        .line_height(ds(20.))
        .child(v_flex().p(ds(16.)).gap(ds(16.)).child(title).child(body))
        .child(
            h_flex()
                .w_full()
                .justify_end()
                .gap(ds(8.))
                .p(ds(16.))
                .border_t_1()
                .border_color(theme.border)
                .bg(with_opacity(theme.muted, 0.5))
                .child(footer),
        )
        .children(close.map(|close| div().absolute().top(ds(8.)).right(ds(8.)).child(close)))
}

pub(super) fn title_text(text: impl Into<SharedString>) -> gpui_kit::Div {
    // `DialogTitle`: `text-base leading-none font-medium`.
    div().text_size(ds(16.)).line_height(ds(16.)).font_weight(FontWeight::MEDIUM).child(text.into())
}

// ---------------------------------------------------------------------- passphrase dialog

/// `ConfigPassphraseDialog.vue` in import mode.
pub struct PassphraseDialog {
    workspace: WeakEntity<Workspace>,
    input: Entity<InputState>,
    /// `error`: the dialog's own message (`passphraseRequired`).
    error: Option<SharedString>,
    /// `externalError`: the last decrypt failure.
    external_error: SharedString,
    _enter: Subscription,
}

impl PassphraseDialog {
    fn new(workspace: WeakEntity<Workspace>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let placeholder = t(cx, "configExport.passphrasePlaceholder");
        let input = cx.new(|cx| InputState::new(window, cx).masked(true).placeholder(placeholder));
        let enter = cx.subscribe_in(&input, window, |this, _, event: &InputEvent, window, cx| {
            if let InputEvent::PressEnter { .. } = event {
                this.confirm(window, cx);
            }
        });
        PassphraseDialog { workspace, input, error: None, external_error: SharedString::default(), _enter: enter }
    }

    /// `displayError`.
    pub fn display_error(&self) -> Option<SharedString> {
        self.error.clone().or_else(|| Some(self.external_error.clone()).filter(|text| !text.is_empty()))
    }

    /// Types the passphrase (test seam).
    pub fn set_passphrase(&mut self, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        let text = text.to_string();
        self.input.update(cx, |input, cx| input.set_value(text, window, cx));
        cx.notify();
    }

    /// `confirm()`: an empty passphrase is `passphraseRequired`, else the workspace decrypts.
    pub fn confirm(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let passphrase = self.input.read(cx).value().to_string();
        if passphrase.is_empty() {
            self.error = Some(t(cx, "configExport.passphraseRequired"));
            cx.notify();
            return;
        }
        self.error = None;
        let workspace = self.workspace.clone();
        window.defer(cx, move |window, cx| {
            let _ = workspace.update(cx, |workspace, cx| workspace.confirm_import_passphrase(passphrase, window, cx));
        });
    }

    fn show_failure(&mut self, message: SharedString, cx: &mut Context<Self>) {
        self.external_error = message;
        cx.notify();
    }
}

impl Render for PassphraseDialog {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = DbxTheme::get(cx);
        let title = h_flex()
            .items_center()
            .gap(ds(8.))
            .text_size(ds(16.))
            .line_height(ds(16.))
            .font_weight(FontWeight::MEDIUM)
            .child(icon(IconName::Lock, 20., theme.foreground))
            .child(t(cx, "configExport.passphraseImportTitle"));
        let error = self.display_error().map(|message| {
            div().debug_selector(|| "import-passphrase-error".into()).text_color(theme.destructive).child(message)
        });
        let body = v_flex()
            .py(ds(16.))
            .gap(ds(16.))
            .child(
                div()
                    .debug_selector(|| "import-passphrase-hint".into())
                    .text_color(theme.muted_foreground)
                    .child(t(cx, "configExport.passphraseImportHint")),
            )
            .child(
                v_flex()
                    .gap(ds(8.))
                    // `Label`: `gap-2 text-sm leading-none font-medium`.
                    .child(
                        div()
                            .line_height(ds(14.))
                            .font_weight(FontWeight::MEDIUM)
                            .child(t(cx, "configExport.passphrase")),
                    )
                    .child(Styled::h(Input::new(&self.input), ds(32.)).mask_toggle()),
            )
            .children(error);
        let decrypt = button_frame("import-passphrase-confirm", ButtonVariant::Default, false, &theme)
            .h(ds(32.))
            .px(ds(10.))
            .child(t(cx, "configExport.decryptImport"))
            .on_click(cx.listener(|this, _, window, cx| this.confirm(window, cx)));
        let x = dialog_close_slot(
            "import-passphrase-x-slot",
            icon_button("import-passphrase-x", IconName::X, 28., 16., ButtonVariant::Ghost, false, &theme),
        );
        frame("import-passphrase-dialog", &theme, title, body, decrypt, Some(x))
    }
}

// --------------------------------------------------------------------------- select dialog

/// `mode` of `ConfigConnectionSelectDialog.vue`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SelectMode {
    Import,
    Export,
}

/// `ConfigConnectionSelectDialog.vue` in import or export mode.
pub struct SelectDialog {
    workspace: WeakEntity<Workspace>,
    mode: SelectMode,
    connections: Vec<ConnectionConfig>,
    /// `selectedIds`, in selection order.
    selected: Vec<String>,
    /// `busy`: the selected connections are being saved.
    busy: bool,
}

impl SelectDialog {
    pub(super) fn new(workspace: WeakEntity<Workspace>, mode: SelectMode, connections: Vec<ConnectionConfig>) -> Self {
        let selected = connections.iter().map(|c| c.id.clone()).filter(|id| !id.is_empty()).collect();
        SelectDialog { workspace, mode, connections, selected, busy: false }
    }

    pub fn mode(&self) -> SelectMode {
        self.mode
    }

    pub fn selected(&self) -> &[String] {
        &self.selected
    }

    pub fn is_busy(&self) -> bool {
        self.busy
    }

    /// Escape, a click outside and the X close the dialog only while nothing is being saved.
    pub fn dismissable(&self) -> bool {
        !self.busy
    }

    /// `canConfirm`: something is selected and nothing is running.
    pub fn can_confirm(&self) -> bool {
        !self.selected.is_empty() && !self.busy
    }

    pub fn toggle(&mut self, id: &str, cx: &mut Context<Self>) {
        if self.busy {
            return;
        }
        match self.selected.iter().position(|selected| selected == id) {
            Some(at) => {
                self.selected.remove(at);
            }
            None => self.selected.push(id.to_string()),
        }
        cx.notify();
    }

    pub fn select_all(&mut self, cx: &mut Context<Self>) {
        if self.busy {
            return;
        }
        self.selected = self.connections.iter().map(|c| c.id.clone()).filter(|id| !id.is_empty()).collect();
        cx.notify();
    }

    pub fn deselect_all(&mut self, cx: &mut Context<Self>) {
        if self.busy {
            return;
        }
        self.selected.clear();
        cx.notify();
    }

    /// `confirm()`: the workspace saves the selected connections.
    pub fn confirm(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.can_confirm() {
            return;
        }
        let ids = self.selected.clone();
        let workspace = self.workspace.clone();
        let mode = self.mode;
        window.defer(cx, move |window, cx| {
            let _ = workspace.update(cx, |workspace, cx| match mode {
                SelectMode::Import => workspace.confirm_import_selection(ids, window, cx),
                SelectMode::Export => workspace.confirm_export_selection(ids, window, cx),
            });
        });
    }
}

impl Render for SelectDialog {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = DbxTheme::get(cx);
        let busy = self.busy;
        let total = self.connections.len().to_string();
        let selected_count = self.selected.len();
        let title = h_flex()
            .items_center()
            .justify_between()
            .gap(ds(12.))
            // `pr-8`
            .pr(ds(32.))
            .child(
                div()
                    .debug_selector(|| "import-select-title".into())
                    .text_size(ds(16.))
                    .line_height(ds(16.))
                    .font_weight(FontWeight::MEDIUM)
                    .child(t(
                        cx,
                        match self.mode {
                            SelectMode::Import => "configExport.selectImportTitle",
                            SelectMode::Export => "configExport.selectExportTitle",
                        },
                    )),
            )
            .child(
                div()
                    .debug_selector(|| "import-select-count".into())
                    .text_size(ds(14.))
                    .line_height(ds(20.))
                    .font_weight(FontWeight::NORMAL)
                    .text_color(theme.muted_foreground)
                    .child(t_args(
                        cx,
                        "configExport.selectedCount",
                        &[("selected", &selected_count.to_string()), ("total", &total)],
                    )),
            );

        let rows: Vec<gpui_kit::AnyElement> = if self.connections.is_empty() {
            vec![div()
                .debug_selector(|| "import-select-empty".into())
                .px(ds(12.))
                .py(ds(32.))
                .flex()
                .justify_center()
                .text_color(theme.muted_foreground)
                .child(t(cx, "configExport.noConnections"))
                .into_any_element()]
        } else {
            let hover = with_opacity(theme.muted, 0.5);
            let last = self.connections.len() - 1;
            self.connections
                .iter()
                .enumerate()
                .map(|(index, connection)| {
                    let id = connection.id.clone();
                    let checked = self.selected.contains(&connection.id);
                    let selector = format!("import-select-row-{}", connection.id);
                    let icon_type =
                        connection_icon_type(&db_type_name(connection), connection.driver_profile.as_deref())
                            .to_string();
                    h_flex()
                        .id(SharedString::from(selector.clone()))
                        .debug_selector(move || selector.clone())
                        .w_full()
                        .items_start()
                        .gap(ds(12.))
                        .px(ds(12.))
                        .py(ds(8.))
                        .border_color(theme.border)
                        .when(index != last, |row| row.border_b_1())
                        .when(busy, |row| row.opacity(0.6))
                        .when(!busy, |row| {
                            row.cursor_pointer().hover(move |style| style.bg(hover)).on_click(cx.listener(
                                move |this, _, _, cx| {
                                    this.toggle(&id, cx);
                                },
                            ))
                        })
                        .child(native_checkbox(checked, busy, &theme).mt(ds(4.)))
                        .child(div().mt(ds(2.)).child(database_icon(&icon_type, ds(16.), cx)))
                        .child(
                            v_flex()
                                .min_w_0()
                                .flex_1()
                                .child(
                                    div()
                                        .truncate()
                                        .text_size(ds(14.))
                                        .line_height(ds(20.))
                                        .font_weight(FontWeight::MEDIUM)
                                        .child(connection.name.clone()),
                                )
                                .child(
                                    div()
                                        .truncate()
                                        .text_size(ds(12.))
                                        .line_height(ds(16.))
                                        .text_color(theme.muted_foreground)
                                        .child(connection_meta(connection)),
                                ),
                        )
                        .into_any_element()
                })
                .collect()
        };

        let body = v_flex()
            .py(ds(8.))
            .gap(ds(12.))
            .child(
                h_flex()
                    .items_center()
                    .gap(ds(8.))
                    .child(
                        small_button("import-select-all", None, t(cx, "configExport.selectAll"), busy, &theme)
                            .when(!busy, |button| button.on_click(cx.listener(|this, _, _, cx| this.select_all(cx)))),
                    )
                    .child(
                        small_button("import-select-none", None, t(cx, "configExport.deselectAll"), busy, &theme)
                            .when(!busy, |button| button.on_click(cx.listener(|this, _, _, cx| this.deselect_all(cx)))),
                    ),
            )
            .child(
                div()
                    .id("import-select-list")
                    .debug_selector(|| "import-select-list".into())
                    .h(ds(SELECT_LIST_HEIGHT))
                    .min_w_0()
                    .rounded(theme.radius_md)
                    .border_1()
                    .border_color(theme.border)
                    .overflow_y_scroll()
                    .children(rows),
            );

        let can_confirm = self.can_confirm();
        let spinner = busy.then(|| {
            svg()
                .path(IconName::LoaderCircle.path())
                .size(ds(16.))
                .flex_shrink_0()
                .text_color(theme.primary_foreground)
                .mr(ds(6.))
                .with_animation(
                    "import-select-spinner",
                    Animation::new(Duration::from_secs(1)).repeat(),
                    |svg, delta| svg.with_transformation(Transformation::rotate(percentage(delta))),
                )
        });
        let confirm = button_frame("import-select-confirm", ButtonVariant::Default, !can_confirm, &theme)
            .h(ds(32.))
            .px(ds(10.))
            .children(spinner)
            .child(match self.mode {
                SelectMode::Import => {
                    t_args(cx, "configExport.importSelected", &[("count", &selected_count.to_string())])
                }
                SelectMode::Export => t(cx, "configExport.next"),
            })
            .when(can_confirm, |button| button.on_click(cx.listener(|this, _, window, cx| this.confirm(window, cx))));
        let x = (!busy).then(|| {
            dialog_close_slot(
                "import-select-x-slot",
                icon_button("import-select-x", IconName::X, 28., 16., ButtonVariant::Ghost, false, &theme),
            )
        });
        frame("import-select-dialog", &theme, title, body, confirm, x)
    }
}

// ---------------------------------------------------------------------------- layout confirm

/// The import-layout confirm (`AppDialogs.vue:368-384`).
pub struct LayoutConfirm {
    workspace: WeakEntity<Workspace>,
    layout: SidebarLayout,
}

impl LayoutConfirm {
    pub fn layout(&self) -> &SidebarLayout {
        &self.layout
    }
}

impl Render for LayoutConfirm {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = DbxTheme::get(cx);
        let cancel = dialog_close_slot(
            "import-layout-cancel-slot",
            text_button("import-layout-cancel", t(cx, "dangerDialog.cancel"), ButtonVariant::Outline, false, &theme),
        );
        let workspace = self.workspace.clone();
        let layout = self.layout.clone();
        let apply = dialog_close_slot(
            "import-layout-apply-slot",
            text_button(
                "import-layout-apply",
                t(cx, "configExport.importLayoutApply"),
                ButtonVariant::Default,
                false,
                &theme,
            )
            .on_click(move |_, _, cx| {
                let layout = layout.clone();
                let _ = workspace.update(cx, |workspace, cx| workspace.apply_imported_layout(layout, cx));
            }),
        );
        let x = dialog_close_slot(
            "import-layout-x-slot",
            icon_button("import-layout-x", IconName::X, 28., 16., ButtonVariant::Ghost, false, &theme),
        );
        frame(
            "import-layout-dialog",
            &theme,
            title_text(t(cx, "configExport.importLayoutTitle")),
            div()
                .debug_selector(|| "import-layout-message".into())
                .text_color(theme.muted_foreground)
                .child(t(cx, "configExport.importLayoutConfirm")),
            h_flex().gap(ds(8.)).child(cancel).child(apply),
            Some(x),
        )
    }
}

// ------------------------------------------------------------------------------- the flow

impl Workspace {
    /// The import dialogs' state, for tests.
    pub fn import_dialogs(&self) -> (Option<Entity<PassphraseDialog>>, Option<Entity<SelectDialog>>) {
        let flow = &self.import_flow;
        (flow.passphrase.as_ref().and_then(WeakEntity::upgrade), flow.select.as_ref().and_then(WeakEntity::upgrade))
    }

    /// The open import-layout confirm, if any.
    pub fn import_layout_confirm(&self) -> Option<Entity<LayoutConfirm>> {
        self.import_flow.layout.as_ref().and_then(WeakEntity::upgrade)
    }

    /// Whether an import is in progress (`pendingImportPreview` or `pendingImportContent` set).
    pub fn import_in_progress(&self) -> bool {
        self.import_flow.pending.is_some()
    }

    /// Replaces the Keychain lookup the DataGrip import reads passwords with (tests pass a fake;
    /// the app reads the macOS Keychain).
    pub fn set_import_keychain_reader(&mut self, reader: impl Fn(&str) -> String + Send + Sync + 'static) {
        self.import_flow.keychain = Arc::new(reader);
    }

    /// `clearPendingImportState`.
    fn clear_import_state(&mut self) {
        self.import_flow.epoch += 1;
        self.import_flow.pending = None;
        self.import_flow.decrypting = false;
        self.import_flow.applying = false;
    }

    fn import_toast(message: SharedString, ms: u64, cx: &mut gpui_kit::App) {
        Toast::show(message, Duration::from_millis(ms), cx);
    }

    /// `onImportClick(source)`: the platform Open panel (gpui has no title or extension filter, see
    /// parity-gaps), then the file is read and parsed on the runtime. An encrypted DBX file asks
    /// for its passphrase; a DBX import then lets the user pick connections; the others are
    /// applied at once. A cancelled panel does nothing; a failure clears the state and toasts.
    pub fn import_connections(&mut self, source: ImportSource, window: &mut Window, cx: &mut Context<Self>) {
        self.import_menu_open = false;
        let receiver = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: source.multiple(),
            prompt: None,
        });
        cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(Some(paths))) = receiver.await else { return };
            if paths.is_empty() {
                return;
            }
            let outcome = blocking(move || read_and_parse(source, paths)).await;
            let _ = this.update_in(cx, |this, window, cx| this.on_import_read(source, outcome, window, cx));
        })
        .detach();
    }

    fn on_import_read(
        &mut self,
        source: ImportSource,
        outcome: Result<Result<Option<Read>, TransferError>, String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let read = match outcome {
            Ok(Ok(Some(read))) => read,
            Ok(Ok(None)) => return,
            Ok(Err(error)) => {
                self.clear_import_state();
                Self::import_toast(import_error_text(cx, &error), OTHER_TOAST_MS, cx);
                return;
            }
            Err(error) => {
                self.clear_import_state();
                Self::import_toast(error.into(), OTHER_TOAST_MS, cx);
                return;
            }
        };
        self.clear_import_state();
        match read {
            Read::Encrypted(content) => {
                self.import_flow.pending = Some(Pending { source, content, preview: None, datagrip: None });
                self.open_passphrase_dialog(window, cx);
            }
            Read::Parsed { bundle, datagrip } => {
                let preview = Arc::new(bundle);
                self.import_flow.pending =
                    Some(Pending { source, content: String::new(), preview: Some(preview.clone()), datagrip });
                if source == ImportSource::Dbx {
                    self.open_select_dialog(&preview, window, cx);
                } else {
                    self.apply_import(None, window, cx);
                }
            }
        }
    }

    fn open_passphrase_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let workspace = cx.weak_entity();
        let dialog = cx.new(|cx| PassphraseDialog::new(workspace, window, cx));
        self.import_flow.passphrase = Some(dialog.downgrade());
        let epoch = self.import_flow.epoch;
        // `onConfigPassphraseOpenChange(false)`: closing without a preview discards the import.
        cx.observe_release(&dialog, move |this, _, _| {
            if this.import_flow.epoch == epoch && this.import_flow.pending.as_ref().is_some_and(|p| p.preview.is_none())
            {
                this.clear_import_state();
            }
        })
        .detach();
        let content = dialog.clone();
        window.open_dialog(cx, move |dialog, window, _| {
            dialog
                .w(ds_px(PASSPHRASE_DIALOG_WIDTH, window))
                .centered()
                .p_0()
                .close_button(false)
                .entrance(DialogEntrance::None)
                .child(content.clone())
        });
        let input = dialog.read(cx).input.clone();
        input.update(cx, |input, cx| input.focus(window, cx));
    }

    /// `onImportConfirm(passphrase)`: derives the key and decrypts on the runtime. A failure shows in
    /// the dialog (`configExport.wrongPassphrase` for a wrong passphrase); success closes it and
    /// opens the connection select.
    pub(super) fn confirm_import_passphrase(
        &mut self,
        passphrase: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.import_flow.decrypting {
            return;
        }
        let Some(content) = self.import_flow.pending.as_ref().map(|p| p.content.clone()) else { return };
        self.import_flow.decrypting = true;
        let epoch = self.import_flow.epoch;
        let task = blocking(move || parse_import(&content, Some(&passphrase)));
        cx.spawn_in(window, async move |this, cx| {
            let outcome = task.await;
            let _ = this.update_in(cx, |this, window, cx| {
                if this.import_flow.epoch != epoch {
                    return;
                }
                this.import_flow.decrypting = false;
                let dialog = this.import_flow.passphrase.as_ref().and_then(WeakEntity::upgrade);
                match outcome {
                    Ok(Ok(bundle)) => {
                        let preview = Arc::new(bundle);
                        if let Some(pending) = this.import_flow.pending.as_mut() {
                            pending.preview = Some(preview.clone());
                            pending.content = String::new();
                        }
                        if dialog.is_some() {
                            window.close_dialog(cx);
                        }
                        this.open_select_dialog(&preview, window, cx);
                    }
                    Ok(Err(error)) => {
                        let message = import_error_text(cx, &error);
                        if let Some(dialog) = dialog {
                            dialog.update(cx, |dialog, cx| dialog.show_failure(message, cx));
                        }
                    }
                    Err(error) => {
                        if let Some(dialog) = dialog {
                            dialog.update(cx, |dialog, cx| dialog.show_failure(error.into(), cx));
                        }
                    }
                }
            });
        })
        .detach();
    }

    fn open_select_dialog(&mut self, preview: &Arc<ConnectionBundle>, window: &mut Window, cx: &mut Context<Self>) {
        let workspace = cx.weak_entity();
        let connections = preview.connections.clone();
        let dialog = cx.new(|_| SelectDialog::new(workspace, SelectMode::Import, connections));
        self.import_flow.select = Some(dialog.downgrade());
        let epoch = self.import_flow.epoch;
        // `onConfigConnectionSelectOpenChange(false)` (import): the preview is discarded.
        cx.observe_release(&dialog, move |this, _, _| {
            if this.import_flow.epoch == epoch {
                this.clear_import_state();
            }
        })
        .detach();
        let content = dialog.clone();
        window.open_dialog(cx, move |dialog, window, cx| {
            let dismissable = content.read(cx).dismissable();
            dialog
                .w(ds_px(SELECT_DIALOG_WIDTH, window))
                .centered()
                .p_0()
                .close_button(false)
                .entrance(DialogEntrance::None)
                .overlay_closable(dismissable)
                .keyboard(dismissable)
                .child(content.clone())
        });
    }

    /// `onImportConnectionsSelected(ids)`.
    pub(super) fn confirm_import_selection(&mut self, ids: Vec<String>, window: &mut Window, cx: &mut Context<Self>) {
        if self.import_flow.applying || self.import_flow.pending.as_ref().is_none_or(|p| p.preview.is_none()) {
            return;
        }
        self.apply_import(Some(ids), window, cx);
    }

    /// `applyConnectionsImport(preview, ids)` on the runtime, then `finishImport`. While the select
    /// dialog's connections are saved it shows its spinner and cannot be dismissed; a failure
    /// toasts and leaves it open.
    fn apply_import(&mut self, selected: Option<Vec<String>>, window: &mut Window, cx: &mut Context<Self>) {
        let Some((source, preview)) =
            self.import_flow.pending.as_ref().and_then(|p| p.preview.clone().map(|preview| (p.source, preview)))
        else {
            return;
        };
        let (Some(services), Some(mut settings)) =
            (cx.try_global::<Services>().cloned(), cx.try_global::<EditorSettingsView>().cloned())
        else {
            self.clear_import_state();
            return;
        };
        self.import_flow.applying = true;
        let select = self.import_flow.select.as_ref().and_then(WeakEntity::upgrade);
        if let Some(select) = &select {
            select.update(cx, |dialog, cx| {
                dialog.busy = true;
                cx.notify();
            });
        }
        let epoch = self.import_flow.epoch;
        let base = settings.clone();
        let task = on_runtime(async move {
            let outcome = apply_connections_import(&services, &preview, selected.as_deref(), &mut settings).await;
            (outcome, settings)
        });
        cx.spawn_in(window, async move |this, cx| {
            let outcome = task.await;
            let _ = this.update_in(cx, |this, window, cx| {
                if this.import_flow.epoch != epoch {
                    return;
                }
                this.import_flow.applying = false;
                if let Some(select) = &select {
                    select.update(cx, |dialog, cx| {
                        dialog.busy = false;
                        cx.notify();
                    });
                }
                let result = match outcome {
                    Ok((result, settings)) => {
                        // The settings copy holds what was stored, even after a failure.
                        merge_connection_settings(&base, &settings, cx);
                        result
                    }
                    Err(error) => Err(error),
                };
                this.reload_connections(cx);
                match result {
                    Ok(outcome) => {
                        if select.is_some() {
                            window.close_dialog(cx);
                        }
                        this.finish_import(source, outcome.count, outcome.layout, window, cx);
                    }
                    Err(error) => {
                        // A direct import (non DBX) clears the state; the select dialog stays open.
                        if select.is_none() {
                            this.clear_import_state();
                        }
                        Self::import_toast(error.into(), OTHER_TOAST_MS, cx);
                    }
                }
            });
        })
        .detach();
    }

    /// `finishImport`: the DataGrip Keychain passwords, the toast, the layout confirm, the clear.
    fn finish_import(
        &mut self,
        source: ImportSource,
        count: usize,
        layout: Option<SidebarLayout>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let payload = self.import_flow.pending.as_ref().and_then(|p| p.datagrip.clone());
        let services = cx.try_global::<Services>().cloned();
        let epoch = self.import_flow.epoch;
        match (source, count > 0, payload, services) {
            (ImportSource::Datagrip, true, Some(payload), Some(services)) => {
                let reader = self.import_flow.keychain.clone();
                let task = on_runtime(async move {
                    apply_datagrip_keychain_passwords(&services, &payload, move |service| reader(service)).await
                });
                cx.spawn_in(window, async move |this, cx| {
                    let filled = task.await.unwrap_or(0);
                    let _ = this.update_in(cx, |this, window, cx| {
                        if filled > 0 {
                            this.reload_connections(cx);
                        }
                        if this.import_flow.epoch == epoch {
                            this.show_import_result(source, count, filled, layout, window, cx);
                        }
                    });
                })
                .detach();
            }
            _ => self.show_import_result(source, count, 0, layout, window, cx),
        }
    }

    fn show_import_result(
        &mut self,
        source: ImportSource,
        count: usize,
        filled: usize,
        layout: Option<SidebarLayout>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let ms = if source == ImportSource::Dbx { DBX_TOAST_MS } else { OTHER_TOAST_MS };
        Self::import_toast(success_message(cx, source, count, filled), ms, cx);
        // Cleared before the confirm opens: the confirm owns the layout it offers.
        self.clear_import_state();
        if let Some(layout) = layout.filter(SidebarLayout::has_entries) {
            let workspace = cx.weak_entity();
            let confirm = cx.new(|_| LayoutConfirm { workspace, layout });
            self.import_flow.layout = Some(confirm.downgrade());
            let content = confirm.clone();
            window.open_dialog(cx, move |dialog, window, _| {
                dialog
                    .w(ds_px(LAYOUT_CONFIRM_WIDTH, window))
                    .centered()
                    .p_0()
                    .close_button(false)
                    .entrance(DialogEntrance::None)
                    .child(content.clone())
            });
        }
    }

    /// The confirm's Apply: `connectionStore.applySidebarLayout(layout)`.
    pub(super) fn apply_imported_layout(&mut self, layout: SidebarLayout, cx: &mut Context<Self>) {
        let Some(services) = cx.try_global::<Services>().cloned() else { return };
        let task = on_runtime(async move { apply_sidebar_layout(&services, &layout).await });
        cx.spawn(async move |this, cx| {
            let outcome = task.await.and_then(|result| result);
            let _ = this.update(cx, |this, cx| {
                this.reload_connections(cx);
                if let Err(error) = outcome {
                    Self::import_toast(t_args(cx, "connection.saveFailed", &[("message", &error)]), OTHER_TOAST_MS, cx);
                }
            });
        })
        .detach();
    }
}
