//! SQLite (`usesLocalFilePathInput`, CD:6309-6405):
//!
//! - File path (`form.host`) with Browse (`browseDbFilePath` CD:5658) and Create
//!   (`createSqliteFilePath` CD:5725-5744: a save panel, `ensureSqliteFileExtension`, then an
//!   empty file), both disabled over SSH; the `:memory:` hint, or over SSH the remote path hint
//!   and the SQLCipher warning (CD:6340-6347);
//! - over SSH: the worker placement radios (`sqliteWorkerPlacement` CD:3184-3222) with their
//!   tooltips, the worker path and the install hint (CD:6351-6377);
//! - locally: the cipher key (`form.password`) and the extensions (`sqliteExtensionPaths`, with
//!   `browseSqliteExtensionPath` CD:5673-5692).
//!
//! Vue has no init script row for SQLite (`form.init_script` is DuckDB's, CD:6407).

use crate::workspace::metrics::ds;
use std::path::PathBuf;

use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::{h_flex, v_flex};
use gpui_kit::{div, prelude::*, rgb, AnyElement, Context, FontWeight, IntoElement, SharedString, Window};

use super::super::super::dialog::ConnectionDialog;
use super::super::super::widgets::{
    browse_button, form_label, form_row, icon_button, native_radio, password_input, text_input, ButtonVariant,
    TALL_CONTROL,
};
use super::super::{apply_field, Field};
use super::{driver_install_hint, muted_text, textarea, top_label, FormTextarea, AMBER_400, AMBER_500, AMBER_700};
use crate::connections::form::ConnectionForm;
use crate::i18n::t;
use crate::icons::IconName;
use crate::theme::{with_opacity, DbxTheme};
use crate::workspace::with_tooltip;

/// `SQLITE_DATABASE_FILE_EXTENSIONS` (`lib/database/databaseFileDetection.ts:3`).
pub const SQLITE_DATABASE_FILE_EXTENSIONS: [&str; 5] = ["db", "db3", "sqlite", "sqlite3", "sqlitedb"];

/// `sqliteWorkerPlacementOptions` (CD:3203-3222): value, label key, hint key, recommended.
pub const SQLITE_WORKER_PLACEMENT_OPTIONS: [(&str, &str, &str, bool); 3] = [
    ("session", "connection.sqliteWorkerPlacementSession", "connection.sqliteWorkerPlacementSessionHint", true),
    ("persist", "connection.sqliteWorkerPlacementPersist", "connection.sqliteWorkerPlacementPersistHint", false),
    ("preplaced", "connection.sqliteWorkerPlacementPreplaced", "connection.sqliteWorkerPlacementPreplacedHint", false),
];

/// `ensureSqliteFileExtension` CD:5720-5723: a path without a SQLite extension gets `.db`.
pub fn ensure_sqlite_file_extension(path: &str) -> String {
    let has_extension = path.rsplit_once('.').is_some_and(|(_, extension)| {
        SQLITE_DATABASE_FILE_EXTENSIONS.iter().any(|known| known.eq_ignore_ascii_case(extension))
    });
    if has_extension {
        path.to_string()
    } else {
        format!("{path}.db")
    }
}

/// `sqliteWorkerPlacement` getter: `dbx_sqlite_worker`, else "session".
pub fn sqlite_worker_placement(form: &ConnectionForm) -> String {
    let value = super::get_url_param(form.config.url_params.as_deref(), "dbx_sqlite_worker");
    if value.is_empty() {
        "session".into()
    } else {
        value
    }
}

/// `sqliteWorkerPlacement` setter CD:3186-3195.
pub fn set_sqlite_worker_placement(form: &mut ConnectionForm, value: &str) {
    let c = &mut form.config;
    let next = if value == "session" { "" } else { value };
    c.url_params = Some(super::set_url_param(c.url_params.as_deref(), "dbx_sqlite_worker", next));
    let has_path = !super::get_url_param(c.url_params.as_deref(), "dbx_sqlite_worker_path").is_empty();
    if value != "preplaced" && !has_path {
        form.sync_visible_object_filters();
        return;
    }
    if value == "session" {
        c.url_params = Some(super::set_url_param(c.url_params.as_deref(), "dbx_sqlite_worker_path", ""));
    }
    form.sync_visible_object_filters();
}

/// The File path and worker path placeholders (CD:6314, 6372, `filePathPlaceholder` CD:2994).
pub(super) fn placeholders(form: &ConnectionForm, cx: &gpui_kit::App) -> (SharedString, SharedString) {
    let file = if form.sqlite_uses_ssh() {
        t(cx, "connection.sqliteRemotePathPlaceholder")
    } else {
        "/path/to/database.db or :memory:".into()
    };
    let worker = if sqlite_worker_placement(form) == "persist" {
        t(cx, "connection.sqliteWorkerPersistPathPlaceholder")
    } else {
        t(cx, "connection.sqliteWorkerPreplacedPathPlaceholder")
    };
    (file, worker)
}

/// `Badge` (default variant) `h-4 rounded-full px-1.5 text-[10px] leading-none`.
fn default_badge(text: SharedString, theme: &DbxTheme) -> gpui_kit::Div {
    div()
        .h(ds(16.))
        .px(ds(6.))
        .flex()
        .flex_shrink_0()
        .items_center()
        .justify_center()
        .rounded_full()
        .border_1()
        .border_color(gpui_kit::rgba(0x00000000))
        .bg(theme.primary)
        .text_color(theme.primary_foreground)
        .text_size(ds(10.))
        .line_height(ds(10.))
        .font_weight(FontWeight::MEDIUM)
        .whitespace_nowrap()
        .child(text)
}

impl ConnectionDialog {
    /// The SQLite rows; `None` for a row the generic arms draw.
    pub(crate) fn render_sqlite_row(
        &mut self,
        row: &'static str,
        wide: bool,
        theme: &DbxTheme,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let ssh = self.form.sqlite_uses_ssh();
        let element = match row {
            "connection.filePath" => {
                let control = self.render_sqlite_file_path(ssh, theme, cx);
                form_row(row, wide, false, form_label(t(cx, row), false), control).into_any_element()
            }
            "connection.sqliteWorkerPlacement" => {
                let control = self.render_sqlite_worker_placement(theme, cx);
                form_row(row, wide, true, top_label(t(cx, row)), control).into_any_element()
            }
            "connection.sqliteCipherKey" => {
                let control = password_input(self.inputs.input(Field::SqliteCipherKey)).w_full();
                form_row(row, wide, false, form_label(t(cx, row), false), control).into_any_element()
            }
            "connection.sqliteExtensions" => {
                let this = cx.entity().downgrade();
                let browse = browse_button(
                    "connection-sqlite-extension-browse",
                    t(cx, "connection.sqliteExtensionBrowse"),
                    false,
                    theme,
                    move |_, window, cx| {
                        let _ = this.update(cx, |this, cx| this.browse_sqlite_extensions(window, cx));
                    },
                );
                let area = textarea(self.inputs.forms.textarea(FormTextarea::SqliteExtensions), 76.);
                let control = v_flex()
                    .w_full()
                    .min_w_0()
                    .gap(ds(4.))
                    .child(
                        h_flex()
                            .items_start()
                            .gap(ds(4.))
                            .child(
                                div()
                                    .debug_selector(|| "connection-sqlite-extensions-input".into())
                                    .flex_1()
                                    .min_w_0()
                                    .child(area),
                            )
                            .child(browse),
                    )
                    .child(muted_text(t(cx, "connection.sqliteExtensionsHint"), theme));
                form_row(row, wide, true, top_label(t(cx, row)), control).into_any_element()
            }
            _ => return None,
        };
        Some(element)
    }

    /// CD:6311-6348.
    fn render_sqlite_file_path(&self, ssh: bool, theme: &DbxTheme, cx: &mut Context<Self>) -> impl IntoElement {
        let this = cx.entity().downgrade();
        let browse = browse_button(
            "connection-sqlite-browse",
            t(cx, "connection.sshKeyPathBrowse"),
            ssh,
            theme,
            move |_, window, cx| {
                let _ = this.update(cx, |this, cx| this.browse_sqlite_file(window, cx));
            },
        );
        let create = icon_button(
            "connection-sqlite-create-file",
            IconName::FilePlusCorner,
            TALL_CONTROL,
            16.,
            ButtonVariant::Outline,
            ssh,
            theme,
        )
        .when(!ssh, |button| button.on_click(cx.listener(|this, _, window, cx| this.create_sqlite_file(window, cx))));
        let create = with_tooltip(create, !ssh, t(cx, "connection.createSqliteFile"));
        let amber = if theme.dark { rgb(AMBER_400) } else { rgb(AMBER_700) };
        v_flex()
            .w_full()
            .min_w_0()
            .gap(ds(4.))
            .child(
                h_flex()
                    .w_full()
                    .gap(ds(4.))
                    .child(div().flex_1().min_w_0().child(text_input(self.inputs.input(Field::FilePath)).w_full()))
                    .child(browse)
                    .child(create),
            )
            .map(|control| {
                if ssh {
                    control.child(muted_text(t(cx, "connection.sqliteRemotePathHint"), theme)).child(
                        div()
                            .debug_selector(|| "connection-sqlite-ssh-cipher-hint".into())
                            .rounded(theme.radius_md)
                            .border_1()
                            .border_color(with_opacity(rgb(AMBER_500), 0.3))
                            .bg(with_opacity(rgb(AMBER_500), 0.05))
                            .px(ds(12.))
                            .py(ds(8.))
                            .text_size(ds(12.))
                            .line_height(ds(20.))
                            .text_color(amber)
                            .child(t(cx, "connection.sqliteSshCipherUnsupportedHint")),
                    )
                } else {
                    control.child(
                        muted_text(t(cx, "connection.memoryDatabasePathHint"), theme)
                            .debug_selector(|| "connection-sqlite-memory-hint".into()),
                    )
                }
            })
    }

    /// CD:6351-6377.
    fn render_sqlite_worker_placement(&self, theme: &DbxTheme, cx: &mut Context<Self>) -> impl IntoElement {
        let placement = sqlite_worker_placement(&self.form);
        let radios = SQLITE_WORKER_PLACEMENT_OPTIONS.iter().map(|&(value, label_key, hint_key, recommended)| {
            let checked = placement == value;
            let label = t(cx, label_key);
            let hint = t(cx, hint_key);
            let badge = t(cx, "connection.sqliteWorkerPlacementDefault");
            let this = cx.entity().downgrade();
            let selector = format!("connection-sqlite-worker-{value}");
            div()
                .id(SharedString::from(selector.clone()))
                .debug_selector(move || selector.clone())
                .flex()
                .items_center()
                .gap(ds(6.))
                .text_size(ds(14.))
                .line_height(ds(20.))
                .cursor_pointer()
                .child(native_radio(checked, theme))
                .child(label.clone())
                .when(recommended, |option| option.child(default_badge(badge.clone(), theme)))
                .on_click(move |_, _, cx| {
                    let _ = this.update(cx, |this, cx| {
                        set_sqlite_worker_placement(&mut this.form, value);
                        cx.notify();
                    });
                })
                .tooltip(move |window, cx| {
                    let theme = DbxTheme::get(cx);
                    let (label, hint, badge) = (label.clone(), hint.clone(), badge.clone());
                    // `TooltipContent side="bottom" class="max-w-[18rem] flex-col items-start
                    // gap-1 py-2 text-left"`: the label (+ badge) in `font-medium`, then the
                    // hint `text-[11px] leading-relaxed text-background/80`.
                    Tooltip::element(move |_, cx| {
                        let theme = DbxTheme::get(cx);
                        v_flex()
                            .debug_selector(|| crate::workspace::TOOLTIP_SELECTOR.into())
                            .max_w(ds(288.))
                            .items_start()
                            .gap(ds(4.))
                            .child(
                                h_flex()
                                    .gap(ds(6.))
                                    .font_weight(FontWeight::MEDIUM)
                                    .child(label.clone())
                                    .when(recommended, |title| title.child(default_badge(badge.clone(), &theme))),
                            )
                            .child(
                                div()
                                    .text_size(ds(11.))
                                    .line_height(ds(17.875))
                                    .text_color(with_opacity(theme.background, 0.8))
                                    .child(hint.clone()),
                            )
                    })
                    .px(ds(12.))
                    .py(ds(8.))
                    .text_size(ds(12.))
                    .line_height(ds(16.))
                    .bg(theme.foreground)
                    .text_color(theme.background)
                    .border_0()
                    .build(window, cx)
                })
        });
        let show_hint = !self.row_context().agent_driver_installed;
        v_flex()
            .w_full()
            .min_w_0()
            .gap(ds(8.))
            .child(h_flex().min_h(ds(36.)).flex_wrap().gap_x_5().gap_y_2().children(radios))
            .when(placement != "session", |control| {
                control.child(text_input(self.inputs.input(Field::SqliteWorkerPath)).w_full())
            })
            .when(show_hint, |control| {
                control.child(driver_install_hint("connection-sqlite-worker-install-hint", theme, cx))
            })
    }

    /// `browseDbFilePath` (CD:5658-5671): the chosen file becomes `form.host`.
    pub(crate) fn browse_sqlite_file(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.pick_files(false, window, cx, |this, paths, _| {
            if let Some(path) = paths.into_iter().next() {
                apply_field(&mut this.form, Field::FilePath, &path);
            }
        });
    }

    /// `browseSqliteExtensionPath` (CD:5673-5692): the chosen files are appended.
    pub(crate) fn browse_sqlite_extensions(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.pick_files(true, window, cx, |this, paths, _| {
            let existing = super::sqlite_extension_paths_from_params(this.form.config.url_params.as_deref());
            let mut lines: Vec<String> = super::path_lines(&existing).map(str::to_string).collect();
            lines.extend(paths);
            super::apply_textarea(&mut this.form, FormTextarea::SqliteExtensions, &lines.join("\n"));
        });
    }

    /// `createSqliteFilePath` (CD:5725-5744): a save panel (suggested `database.db`), the path
    /// with a SQLite extension becomes `form.host`, then an empty file is written there. A
    /// failed write is only logged, as in Vue.
    pub(crate) fn create_sqlite_file(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let directory = dirs::home_dir().unwrap_or_else(|| PathBuf::from("."));
        let receiver = cx.prompt_for_new_path(&directory, Some("database.db"));
        cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(Some(path))) = receiver.await else { return };
            let path = ensure_sqlite_file_extension(&path.to_string_lossy());
            let _ = this.update_in(cx, |this, _, cx| {
                apply_field(&mut this.form, Field::FilePath, &path);
                cx.notify();
            });
            if let Err(error) = std::fs::write(&path, "") {
                eprintln!("DBX_GPUI connection-dialog create-sqlite-file {error}");
            }
        })
        .detach();
    }
}
