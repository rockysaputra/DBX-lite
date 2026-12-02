//! `components/grid/DataGridCopyColumnNamesDialog.vue` and `lib/dataGrid/dataGridColumnNameCopy.ts`:
//! the dialog behind Copy Column Names (the header and Copy submenu rows) and Copy Selected Column
//! Names. A prompt-layer dialog like the export dialogs; Copy hands the previewed text to the grid,
//! Esc, Cancel and a click outside close it. The separator is remembered in
//! `dbx-copy-column-names-separator` (the settings store row Vue keeps in `localStorage`).

use crate::workspace::metrics::ds;
use std::collections::HashMap;

use dbx_core::models::connection::DatabaseType;
use gpui_kit::component::{h_flex, v_flex};
use gpui_kit::{
    deferred, div, prelude::*, px, svg, App, Context, EventEmitter, FocusHandle, FontWeight, IntoElement, KeyDownEvent,
    Render, SharedString, Window,
};

use crate::connection_dialog::modal_queue::{button, footer, ButtonKind};
use crate::connection_dialog::overlay;
use crate::i18n::{t, t_args};
use crate::icons::IconName;
use crate::settings::SettingsStore;
use crate::theme::{with_opacity, DbxTheme};

/// `sm:max-w-[440px]`.
pub const COPY_COLUMN_NAMES_DIALOG_WIDTH: f32 = 440.;
/// The settings row (`SEPARATOR_STORAGE_KEY`).
pub const SEPARATOR_KEY: &str = "dbx-copy-column-names-separator";

/// `ColumnNameCopySeparator`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ColumnNameSeparator {
    #[default]
    Tab,
    Comma,
    Newline,
    CommaNewline,
}

impl ColumnNameSeparator {
    /// `COLUMN_NAME_COPY_SEPARATOR_OPTIONS`, in Vue's order.
    pub const ALL: [ColumnNameSeparator; 4] = [Self::Tab, Self::Comma, Self::Newline, Self::CommaNewline];

    /// The stored value.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Tab => "tab",
            Self::Comma => "comma",
            Self::Newline => "newline",
            Self::CommaNewline => "comma-newline",
        }
    }

    /// `isColumnNameCopySeparator`.
    pub fn parse(value: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|separator| separator.as_str() == value)
    }

    /// `COLUMN_NAME_COPY_SEPARATOR_VALUES`.
    pub fn text(self) -> &'static str {
        match self {
            Self::Tab => "\t",
            Self::Comma => ",",
            Self::Newline => "\n",
            Self::CommaNewline => ",\n",
        }
    }

    /// `COLUMN_NAME_COPY_SEPARATOR_LABELS` (the escape written out).
    pub fn label(self) -> &'static str {
        match self {
            Self::Tab => "\\t",
            Self::Comma => ",",
            Self::Newline => "\\n",
            Self::CommaNewline => ",\\n",
        }
    }
}

/// `loadColumnNameCopySeparator`: the stored separator, else a tab.
pub fn load_separator(cx: &App) -> ColumnNameSeparator {
    cx.try_global::<SettingsStore>()
        .and_then(|store| store.raw(SEPARATOR_KEY))
        .and_then(|value| value.as_str())
        .and_then(ColumnNameSeparator::parse)
        .unwrap_or_default()
}

/// `saveColumnNameCopySeparator`.
pub fn save_separator(separator: ColumnNameSeparator, cx: &mut App) {
    if !cx.has_global::<SettingsStore>() {
        return;
    }
    let value = serde_json::Value::String(separator.as_str().to_owned());
    if let Err(error) = cx.update_global::<SettingsStore, _>(|store, _| store.set_raw(SEPARATOR_KEY, value)) {
        eprintln!("DBX_GPUI copy column names separator not saved: {error}");
    }
}

/// `supportsColumnNameQuoting`: SQL identifier quoting applies to every database that speaks SQL
/// identifiers (not the document, search, vector or key-value stores, nor JDBC / IoTDB).
pub fn supports_column_name_quoting(database_type: Option<DatabaseType>) -> bool {
    let Some(db) = database_type.and_then(|db| serde_json::to_value(db).ok()) else { return false };
    let Some(name) = db.as_str() else { return false };
    !matches!(
        name,
        "redis"
            | "mongodb"
            | "elasticsearch"
            | "easysearch"
            | "meilisearch"
            | "qdrant"
            | "milvus"
            | "weaviate"
            | "chromadb"
            | "etcd"
            | "zookeeper"
            | "consul"
            | "mq"
            | "nacos"
            | "victoriametrics"
            | "jdbc"
            | "iotdb"
    )
}

/// What `formatColumnNamesForCopy` takes besides the names.
#[derive(Clone, Copy, Debug)]
pub struct FormatOptions<'a> {
    pub separator: ColumnNameSeparator,
    pub quote: bool,
    pub database_type: Option<DatabaseType>,
    pub show_by_comment: bool,
    pub comments: Option<&'a HashMap<String, String>>,
}

/// `formatColumnNamesForCopy` (`dataGridColumnNameCopy.ts:40-45`).
pub fn format_column_names_for_copy(names: &[String], options: &FormatOptions<'_>) -> String {
    let quote = options.quote && supports_column_name_quoting(options.database_type);
    let display: Vec<String> = match (options.show_by_comment, options.comments) {
        (true, Some(comments)) => names
            .iter()
            .map(|name| {
                comments.get(name).filter(|comment| !comment.is_empty()).cloned().unwrap_or_else(|| name.clone())
            })
            .collect(),
        _ => names.to_vec(),
    };
    let parts: Vec<String> = if quote {
        display.iter().map(|name| crate::query::target::quote_table_identifier(options.database_type, name)).collect()
    } else {
        display
    };
    parts.join(options.separator.text())
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CopyColumnNamesEvent {
    /// Copy was pressed: the previewed text.
    Copy(String),
    Cancel,
}

pub struct CopyColumnNamesDialog {
    names: Vec<String>,
    database_type: Option<DatabaseType>,
    comments: HashMap<String, String>,
    separator: ColumnNameSeparator,
    quote: bool,
    show_by_comment: bool,
    select_open: bool,
    done: bool,
    focus: FocusHandle,
}

impl EventEmitter<CopyColumnNamesEvent> for CopyColumnNamesDialog {}

impl CopyColumnNamesDialog {
    /// Opens with the last stored separator; the quote and comment switches start off.
    pub fn new(
        names: Vec<String>,
        database_type: Option<DatabaseType>,
        comments: HashMap<String, String>,
        cx: &mut Context<Self>,
    ) -> Self {
        Self {
            separator: load_separator(cx),
            names,
            database_type,
            comments,
            quote: false,
            show_by_comment: false,
            select_open: false,
            done: false,
            focus: cx.focus_handle(),
        }
    }

    pub fn focus_handle(&self) -> &FocusHandle {
        &self.focus
    }

    pub fn separator(&self) -> ColumnNameSeparator {
        self.separator
    }

    /// `showQuoteOption`.
    pub fn shows_quote_option(&self) -> bool {
        supports_column_name_quoting(self.database_type)
    }

    /// `showCommentOption`: some column has a comment.
    pub fn shows_comment_option(&self) -> bool {
        !self.comments.is_empty()
    }

    pub fn set_separator(&mut self, separator: ColumnNameSeparator, cx: &mut Context<Self>) {
        self.separator = separator;
        self.select_open = false;
        cx.notify();
    }

    pub fn set_quote(&mut self, quote: bool, cx: &mut Context<Self>) {
        self.quote = quote;
        cx.notify();
    }

    pub fn set_show_by_comment(&mut self, on: bool, cx: &mut Context<Self>) {
        self.show_by_comment = on;
        cx.notify();
    }

    /// `previewText`.
    pub fn preview(&self) -> String {
        format_column_names_for_copy(
            &self.names,
            &FormatOptions {
                separator: self.separator,
                quote: self.quote,
                database_type: self.database_type,
                show_by_comment: self.show_by_comment,
                comments: Some(&self.comments),
            },
        )
    }

    /// `confirmCopy`: remembers the separator, hands the text over and closes.
    pub fn confirm(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.done {
            return;
        }
        self.done = true;
        save_separator(self.separator, cx);
        let text = self.preview();
        overlay::close_prompt(cx.entity_id(), window, cx);
        cx.emit(CopyColumnNamesEvent::Copy(text));
    }

    pub fn cancel(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.done {
            return;
        }
        self.done = true;
        overlay::close_prompt(cx.entity_id(), window, cx);
        cx.emit(CopyColumnNamesEvent::Cancel);
    }
}

/// A shadcn `Switch` (`h-[1.15rem] w-8 rounded-full`) with its `text-sm` label, label first and
/// the switch at the right (`flex items-center justify-between gap-3`).
fn switch_row(
    id: &'static str,
    checked: bool,
    label: SharedString,
    theme: &DbxTheme,
    on_toggle: impl Fn(&mut Window, &mut App) + 'static,
) -> impl IntoElement {
    let thumb = div().size(ds(16.)).rounded_full().bg(theme.background).ml(ds(if checked { 14. } else { 0. }));
    h_flex()
        .justify_between()
        .gap(ds(12.))
        .child(div().flex_shrink_0().text_size(ds(14.)).line_height(ds(20.)).text_color(theme.foreground).child(label))
        .child(
            h_flex()
                .id(id)
                .debug_selector(move || id.to_string())
                .w(ds(32.))
                .h(ds(18.4))
                .items_center()
                .flex_shrink_0()
                .rounded_full()
                .border_1()
                .border_color(gpui_kit::rgba(0x00000000))
                .bg(if checked { theme.primary } else { theme.input })
                .cursor_pointer()
                .child(thumb)
                .on_click(move |_, window, cx| on_toggle(window, cx)),
        )
}

impl Render for CopyColumnNamesDialog {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = DbxTheme::get(cx);
        let this = cx.entity().downgrade();
        let count = self.names.len().to_string();
        let title = t_args(cx, "grid.copyColumnNamesTitle", &[("count", &count)]);

        // The separator `Select` (`h-8 w-44 text-xs`): its list opens under the trigger.
        let toggle = this.clone();
        let trigger = h_flex()
            .id("copy-column-names-separator")
            .debug_selector(|| "copy-column-names-separator".into())
            .h(ds(32.))
            .w(ds(176.))
            .px_2()
            .items_center()
            .justify_between()
            .rounded(theme.radius_md)
            .border_1()
            .border_color(theme.input)
            .text_size(ds(12.))
            .cursor_pointer()
            .child(div().child(self.separator.label()))
            .child(svg().path(IconName::ChevronDown.path()).size(ds(16.)).text_color(theme.muted_foreground))
            .on_click(move |_, _, cx| {
                let _ = toggle.update(cx, |dialog, cx| {
                    dialog.select_open = !dialog.select_open;
                    cx.notify();
                });
            });
        let list = self.select_open.then(|| {
            let mut rows = v_flex()
                .id("copy-column-names-separator-list")
                .debug_selector(|| "copy-column-names-separator-list".into())
                .occlude()
                .absolute()
                .top(ds(36.))
                .right(px(0.))
                .w(ds(176.))
                .p(ds(4.))
                .rounded(theme.radius_md)
                .border_1()
                .border_color(with_opacity(theme.foreground, 0.1))
                .bg(theme.popover)
                .text_color(theme.popover_foreground)
                .shadow_md();
            for separator in ColumnNameSeparator::ALL {
                let pick = this.clone();
                rows = rows.child(
                    h_flex()
                        .id(separator.as_str())
                        .debug_selector(move || format!("copy-column-names-separator-{}", separator.as_str()))
                        .w_full()
                        .px_2()
                        .py(ds(6.))
                        .rounded(ds(6.))
                        .text_size(ds(12.))
                        .cursor_pointer()
                        .hover(move |style| style.bg(theme.accent).text_color(theme.accent_foreground))
                        .when(self.separator == separator, |row| row.bg(theme.accent))
                        .child(separator.label())
                        .on_click(move |_, _, cx| {
                            let _ = pick.update(cx, |dialog, cx| dialog.set_separator(separator, cx));
                        }),
                );
            }
            deferred(rows)
        });
        let separator_row = h_flex()
            .justify_between()
            .gap(ds(12.))
            .child(
                div()
                    .flex_shrink_0()
                    .text_size(ds(14.))
                    .line_height(ds(20.))
                    .text_color(theme.foreground)
                    .child(t(cx, "grid.copyColumnNamesSeparator")),
            )
            .child(div().relative().child(trigger).children(list));

        let mut body = v_flex().px_4().py_2().gap(ds(12.)).child(separator_row);
        if self.shows_quote_option() {
            let quote = this.clone();
            let checked = self.quote;
            body = body.child(switch_row(
                "copy-column-names-quote",
                checked,
                t(cx, "grid.copyColumnNamesQuote"),
                &theme,
                move |_, cx| {
                    let _ = quote.update(cx, |dialog, cx| dialog.set_quote(!checked, cx));
                },
            ));
        }
        if self.shows_comment_option() {
            let comment = this.clone();
            let checked = self.show_by_comment;
            body = body.child(switch_row(
                "copy-column-names-comment",
                checked,
                t(cx, "grid.copyColumnNamesShowComment"),
                &theme,
                move |_, cx| {
                    let _ = comment.update(cx, |dialog, cx| dialog.set_show_by_comment(!checked, cx));
                },
            ));
        }
        // `max-h-40 min-h-16 overflow-auto whitespace-pre-wrap break-all rounded-[6px] border border-input
        // bg-muted/30 px-2.5 py-1.5 text-xs`.
        body = body.child(
            v_flex()
                .gap(ds(6.))
                .child(
                    div()
                        .text_size(ds(14.))
                        .line_height(ds(20.))
                        .text_color(theme.foreground)
                        .child(t(cx, "grid.copyColumnNamesPreview")),
                )
                .child(
                    div()
                        .id("copy-column-names-preview")
                        .debug_selector(|| "copy-column-names-preview".into())
                        .w_full()
                        .min_h(ds(64.))
                        .max_h(ds(160.))
                        .overflow_y_scroll()
                        .rounded(ds(6.))
                        .border_1()
                        .border_color(theme.input)
                        .bg(with_opacity(theme.muted, 0.3))
                        .px(ds(10.))
                        .py(ds(6.))
                        .text_size(ds(12.))
                        .line_height(ds(16.))
                        .child(self.preview()),
                ),
        );

        let cancel = this.clone();
        let confirm = this.clone();
        let escape = this.clone();
        let outside = this.clone();
        v_flex()
            .id("copy-column-names-dialog")
            .debug_selector(|| "copy-column-names-dialog".into())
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
                    let _ = escape.update(cx, |dialog, cx| dialog.cancel(window, cx));
                    cx.stop_propagation();
                }
            })
            .on_mouse_down_out(move |_, window, cx| {
                let _ = outside.update(cx, |dialog, cx| dialog.cancel(window, cx));
            })
            .child(
                v_flex()
                    .px_4()
                    .child(div().text_size(ds(16.)).line_height(ds(16.)).font_weight(FontWeight::MEDIUM).child(title)),
            )
            .child(body)
            .child(
                footer(&theme)
                    .child(button(
                        "copy-column-names-cancel",
                        t(cx, "dangerDialog.cancel"),
                        ButtonKind::Outline,
                        false,
                        &theme,
                        move |_, window, cx| {
                            let _ = cancel.update(cx, |dialog, cx| dialog.cancel(window, cx));
                        },
                    ))
                    .child(button(
                        "copy-column-names-copy",
                        t(cx, "grid.copy"),
                        ButtonKind::Primary,
                        false,
                        &theme,
                        move |_, window, cx| {
                            let _ = confirm.update(cx, |dialog, cx| dialog.confirm(window, cx));
                        },
                    )),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names() -> Vec<String> {
        ["id", "name", "created at"].map(str::to_owned).to_vec()
    }

    fn options(separator: ColumnNameSeparator) -> FormatOptions<'static> {
        FormatOptions { separator, quote: false, database_type: None, show_by_comment: false, comments: None }
    }

    #[test]
    fn copy_column_names_dialog_separators_and_quote() {
        // The separators first, then the quoting switch (see `quote_follows_the_database`).
        let names = names();
        assert_eq!(format_column_names_for_copy(&names, &options(ColumnNameSeparator::Tab)), "id\tname\tcreated at");
        assert_eq!(format_column_names_for_copy(&names, &options(ColumnNameSeparator::Comma)), "id,name,created at");
        assert_eq!(
            format_column_names_for_copy(&names, &options(ColumnNameSeparator::Newline)),
            "id\nname\ncreated at"
        );
        assert_eq!(
            format_column_names_for_copy(&names, &options(ColumnNameSeparator::CommaNewline)),
            "id,\nname,\ncreated at"
        );
        assert_eq!(ColumnNameSeparator::parse("comma-newline"), Some(ColumnNameSeparator::CommaNewline));
        assert_eq!(ColumnNameSeparator::parse("semicolon"), None);
        assert_eq!(
            ColumnNameSeparator::ALL.map(ColumnNameSeparator::label),
            ["\\t", ",", "\\n", ",\\n"],
            "the select shows the escapes"
        );
    }

    #[test]
    fn quote_follows_the_database() {
        let names = names();
        let quoted = |db| {
            format_column_names_for_copy(
                &names,
                &FormatOptions { quote: true, database_type: db, ..options(ColumnNameSeparator::Comma) },
            )
        };
        assert_eq!(quoted(Some(DatabaseType::Mysql)), "`id`,`name`,`created at`");
        assert_eq!(quoted(Some(DatabaseType::Postgres)), "\"id\",\"name\",\"created at\"");
        // A database without SQL identifiers ignores the switch.
        assert_eq!(quoted(Some(DatabaseType::MongoDb)), "id,name,created at");
        assert!(supports_column_name_quoting(Some(DatabaseType::Sqlite)));
        assert!(!supports_column_name_quoting(Some(DatabaseType::Redis)));
        assert!(!supports_column_name_quoting(None));
    }

    #[test]
    fn show_by_comment_falls_back_to_the_name() {
        let names = names();
        let comments: HashMap<String, String> = [("id".to_owned(), "Identifier".to_owned())].into();
        let text = format_column_names_for_copy(
            &names,
            &FormatOptions { show_by_comment: true, comments: Some(&comments), ..options(ColumnNameSeparator::Comma) },
        );
        assert_eq!(text, "Identifier,name,created at");
    }
}
