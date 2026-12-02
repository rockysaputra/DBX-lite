//! The Editor section, `EditorSettingsDialog.vue:5267-5766`, with the live preview strip above
//! the scroll area (`:5220-5230`). Top to bottom:
//! - the `1fr auto` grid: Font Family and Theme (+ "Customize" for a custom theme);
//! - Font Size (10–24 px range);
//! - the preview-control switches (`grid-cols-2 lg:grid-cols-4`, each with a help tooltip);
//! - execution: execute mode (dynamic label), default transaction mode, execute-all-on-blank-line
//!   (disabled unless the mode is `current`), execution target picker, dangerous-SQL confirm,
//!   continue on error;
//! - completion: trigger mode, select-first, auto-close brackets, space after completion, column
//!   sort, auto alias;
//! - other: insert value hints, word wrap, vim mode, regex match limit;
//! - saved SQL open target, the unsaved-close group, the two `generateSql*` switches and
//!   format-on-save;
//! - SQL variable syntax: the global switch, the database-type select and six sparse toggles;
//! - SQL file: the external editor size limit.
//!
//! Every control edits the page's [`SettingsDraft`] (the Editor helpers are [`EditorDraftExt`]);
//! Apply persists it (`persistSettings`), Reset Defaults resets `settings::reset::EDITOR`
//! (`resetDefaultsForTab("editor")`, `:1661-1692`). The preview editor follows the draft.

use crate::workspace::metrics::{ds, ds_px_cx};
use std::collections::HashMap;

use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::{Entity, Subscription};
use serde_json::{Map, Value};

use super::appearance::{
    display_font_family, help_icon, hint, range, select_trigger, separator, switch, FONT_FAMILIES,
};
use super::theme_customizer::{ThemeCustomizer, ThemeCustomizerEvent};
use super::*;
use crate::editor::themes::{sql_variable_syntax_database_types, EditorThemeId, BUILTIN_THEMES};
use crate::editor::SqlEditor;
use crate::i18n::t_args;
use crate::settings::draft::SettingsDraft;
use crate::settings::editor::Platform;
use crate::settings::editor::{
    clamp_external_sql_editor_max_mb, js_number_text, json_number, sql_variable_syntax_token,
    MAX_EXTERNAL_SQL_EDITOR_FILE_MB, MIN_EXTERNAL_SQL_EDITOR_FILE_MB, SQL_VARIABLE_SYNTAX_KEYS,
};
use crate::workspace::text_xs;

/// Tailwind `md` (768 px viewport).
const MD_BREAKPOINT: f32 = 768.;

/// The editor-settings keys the Editor tab edits (its part of `currentEditorSettingsDraft`).
pub const EDITOR_DRAFT_KEYS: [&str; 36] = [
    "fontFamily",
    "fontSize",
    "theme",
    "customThemes",
    "activeCustomThemeId",
    "executeMode",
    "defaultTransactionMode",
    "executeAllOnBlankLine",
    "showExecutionTargetPicker",
    "showStatementRunButtons",
    "showLineNumbers",
    "showCurrentStatementFrame",
    "showInsertValueHints",
    "autoAliasTables",
    "insertSpaceAfterCompletion",
    "sortCompletionColumnsAlphabetically",
    "selectFirstCompletionOnOpen",
    "completionTriggerMode",
    "wordWrap",
    "vimModeEnabled",
    "autoCloseBrackets",
    "sqlSemanticDiagnosticsMode",
    "confirmDangerousSqlExecution",
    "continueOnErrorOnBatch",
    "confirmUnsavedSqlClose",
    "appCloseUnsavedTabsMode",
    "savedSqlOpenTargetMode",
    "externalSqlEditorMaxMb",
    "regexMaxMatchCount",
    "generateSqlIncludeDatabaseName",
    "generateSqlQuoteIdentifiers",
    "formatSqlOnSqlFileSave",
    "showTableDdlHoverPreview",
    "sqlVariableSubstitutionEnabled",
    "sqlVariableSyntaxOverrides",
    "clickTableNavigationTarget",
];

/// The controls in Vue order: (the dialog ref the control binds, debug selector). Checked against
/// the template by `editor_controls_in_vue_order`.
pub const EDITOR_CONTROLS: [(&str, &str); 34] = [
    ("editFontFamily", "settings-editor-font-family"),
    ("themeSelectValue", "settings-editor-theme"),
    ("editFontSize", "settings-editor-font-size"),
    ("editShowStatementRunButtons", "settings-editor-show-statement-run-buttons"),
    ("editShowLineNumbers", "settings-editor-show-line-numbers"),
    ("editShowCurrentStatementFrame", "settings-editor-show-current-statement-frame"),
    ("editSqlSemanticDiagnosticsEnabled", "settings-editor-sql-semantic-diagnostics"),
    ("editShowTableDdlHoverPreview", "settings-editor-show-table-ddl-hover-preview"),
    ("editExecuteMode", "settings-editor-execute-mode"),
    ("editDefaultTransactionMode", "settings-editor-default-transaction-mode"),
    ("editExecuteAllOnBlankLine", "settings-editor-execute-all-on-blank-line"),
    ("editShowExecutionTargetPicker", "settings-editor-show-execution-target-picker"),
    ("editConfirmDangerousSqlExecution", "settings-editor-confirm-dangerous-sql"),
    ("editContinueOnErrorOnBatch", "settings-editor-continue-on-error"),
    ("editCompletionTriggerMode", "settings-editor-completion-trigger-mode"),
    ("editSelectFirstCompletionOnOpen", "settings-editor-select-first-completion-on-open"),
    ("editAutoCloseBrackets", "settings-editor-auto-close-brackets"),
    ("editInsertSpaceAfterCompletion", "settings-editor-insert-space-after-completion"),
    ("editSortCompletionColumnsAlphabetically", "settings-editor-sort-completion-columns-alphabetically"),
    ("editAutoAliasTables", "settings-editor-auto-alias-tables"),
    ("editShowInsertValueHints", "settings-editor-show-insert-value-hints"),
    ("editWordWrap", "settings-editor-word-wrap"),
    ("editVimModeEnabled", "settings-editor-vim-mode"),
    ("editRegexMaxMatchCount", "settings-regex-max-match-count"),
    ("editSavedSqlOpenTargetMode", "settings-editor-saved-sql-open-target"),
    ("editConfirmUnsavedSqlClose", "settings-editor-confirm-unsaved-sql-close"),
    ("editAppCloseUnsavedTabsMode", "settings-app-close-unsaved-tabs-mode"),
    ("editGenerateSqlIncludeDatabaseName", "settings-generate-sql-include-database-name"),
    ("editGenerateSqlQuoteIdentifiers", "settings-generate-sql-quote-identifiers"),
    ("editFormatSqlOnSqlFileSave", "settings-format-sql-on-sql-file-save"),
    ("editSqlVariableSubstitutionEnabled", "settings-sql-variable-substitution-enabled"),
    ("editSqlVariableSyntaxDatabaseType", "settings-sql-variable-syntax-database-type"),
    ("sqlVariableSyntaxToggle", "settings-sql-var-syntax-positional"),
    ("editExternalSqlEditorMaxMb", "settings-external-sql-editor-max-mb"),
];

/// `previewSqlNormal` / `previewSqlWithSyntaxError` (`EditorSettingsDialog.vue:4803-4816`).
pub const PREVIEW_SQL: &str =
    "SELECT u.id, u.name\nFROM users u\nORDER BY u.id LIMIT 5;\n\nSELECT o.id, o.total\nFROM orders o\nWHERE o.total > 100;";
pub const PREVIEW_SQL_WITH_SYNTAX_ERROR: &str =
    "SELECT u.id, u.name\nFOM users u\nORDER BY u.id LIMIT 5;\n\nSELECT o.id, o.total\nFROM orders o\nWHERE o.total > 100;";

// ---------------------------------------------------------------- draft

/// The Editor tab's name for the page draft.
pub type EditorDraft = SettingsDraft;

/// The Editor tab's draft helpers (`onSqlSemanticDiagnosticsEnabledChange`,
/// `setSqlVariableSyntaxToggle`, `handleThemeSave`).
pub trait EditorDraftExt {
    fn set_semantic_diagnostics(&mut self, enabled: bool);
    fn variable_syntax_toggle(&self, db_type: &str, key: &str) -> bool;
    fn set_variable_syntax_toggle(&mut self, db_type: &str, key: &str, value: bool);
    fn save_custom_themes(&mut self, themes: Vec<Map<String, Value>>, active_id: String);
}

impl EditorDraftExt for SettingsDraft {
    /// `onSqlSemanticDiagnosticsEnabledChange`: the switch also sets the mode.
    fn set_semantic_diagnostics(&mut self, enabled: bool) {
        self.set_editor("sqlSemanticDiagnosticsMode", Value::from(if enabled { "enabled" } else { "disabled" }));
    }

    /// `sqlVariableSyntaxToggle`: `overrides[db]?.[key] ?? true`.
    fn variable_syntax_toggle(&self, db_type: &str, key: &str) -> bool {
        self.value("sqlVariableSyntaxOverrides")
            .get(db_type)
            .and_then(|e| e.get(key))
            .and_then(Value::as_bool)
            .unwrap_or(true)
    }

    /// `setSqlVariableSyntaxToggle`: stored sparsely, only `false` values, no entry for a type
    /// with every syntax on.
    fn set_variable_syntax_toggle(&mut self, db_type: &str, key: &str, value: bool) {
        let mut overrides = self.value("sqlVariableSyntaxOverrides").as_object().cloned().unwrap_or_default();
        let merged: Vec<(&str, bool)> = SQL_VARIABLE_SYNTAX_KEYS
            .iter()
            .map(|k| (*k, if *k == key { value } else { self.variable_syntax_toggle(db_type, k) }))
            .collect();
        if merged.iter().all(|(_, on)| *on) {
            overrides.remove(db_type);
        } else {
            let partial: Map<String, Value> =
                merged.iter().filter(|(_, on)| !on).map(|(k, _)| (k.to_string(), Value::Bool(false))).collect();
            overrides.insert(db_type.to_string(), Value::Object(partial));
        }
        self.set_editor("sqlVariableSyntaxOverrides", Value::Object(overrides));
    }

    /// `handleThemeSave`.
    fn save_custom_themes(&mut self, themes: Vec<Map<String, Value>>, active_id: String) {
        self.set_editor("customThemes", Value::Array(themes.into_iter().map(Value::Object).collect()));
        self.set_editor("activeCustomThemeId", Value::from(active_id));
        self.set_editor("theme", Value::from("custom"));
    }
}

// ---------------------------------------------------------------- tab state

/// The Editor tab's selects.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum EditorSelect {
    FontFamily,
    Theme,
    ExecuteMode,
    DefaultTransactionMode,
    CompletionTriggerMode,
    SavedSqlOpenTarget,
    AppCloseUnsavedTabsMode,
    VariableSyntaxDatabaseType,
}

/// One option of a select: value, label, and the theme swatch (`Some(dark)`).
struct SelectOption {
    value: String,
    label: SharedString,
    swatch: Option<bool>,
}

/// The Editor tab's state, owned by [`SettingsPage`].
pub struct EditorTab {
    pub preview: Entity<SqlEditor>,
    /// The draft revision the preview shows, and its SQL (`currentPreviewSql`).
    preview_revision: u64,
    preview_sql: &'static str,
    regex_input: Entity<InputState>,
    external_input: Entity<InputState>,
    open_select: Option<EditorSelect>,
    anchors: HashMap<EditorSelect, Rc<Cell<Bounds<Pixels>>>>,
    /// `editSqlVariableSyntaxDatabaseType` (`SQL_VARIABLE_SYNTAX_DATABASE_TYPES[0]`).
    pub variable_syntax_database_type: String,
    pub customizer: Option<Entity<ThemeCustomizer>>,
    _subscriptions: Vec<Subscription>,
}

fn number_text(value: &Value) -> String {
    match value {
        Value::Number(n) => n.to_string(),
        Value::String(s) => s.clone(),
        other => other.to_string(),
    }
}

impl EditorTab {
    pub fn new(draft: &SettingsDraft, window: &mut Window, cx: &mut Context<SettingsPage>) -> Self {
        let view = draft.view();
        let preview_sql = Self::preview_sql(draft);
        let preview = cx.new(|cx| {
            let mut editor = SqlEditor::preview(&view, window, cx);
            editor.set_text(preview_sql, window, cx);
            editor
        });
        let regex_text = number_text(&draft.value("regexMaxMatchCount"));
        let regex_input = cx.new(|cx| InputState::new(window, cx).default_value(regex_text));
        let external_text = number_text(&draft.value("externalSqlEditorMaxMb"));
        let external_input = cx.new(|cx| InputState::new(window, cx).default_value(external_text));
        let subscriptions = vec![
            cx.subscribe(&regex_input, |page, input, event: &InputEvent, cx| {
                if matches!(event, InputEvent::Change) {
                    // `v-model.number`: a number when the text parses, else the text.
                    let text = input.read(cx).value().to_string();
                    let value = text
                        .trim()
                        .parse::<f64>()
                        .ok()
                        .filter(|v| v.is_finite())
                        .map_or(Value::from(text), json_number);
                    page.edit_editor(cx, |draft| draft.set_editor("regexMaxMatchCount", value));
                }
            }),
            cx.subscribe_in(&external_input, window, |page, input, event: &InputEvent, window, cx| {
                if matches!(event, InputEvent::Change) {
                    page.update_external_max_mb(input.clone(), window, cx);
                }
            }),
        ];
        let first_type = sql_variable_syntax_database_types().first().copied().unwrap_or("mysql").to_string();
        Self {
            preview,
            preview_revision: draft.revision(),
            preview_sql,
            regex_input,
            external_input,
            open_select: None,
            anchors: HashMap::new(),
            variable_syntax_database_type: first_type,
            customizer: None,
            _subscriptions: subscriptions,
        }
    }

    /// `currentPreviewSql`.
    pub fn preview_sql(draft: &EditorDraft) -> &'static str {
        if draft.view().sql_semantic_diagnostics_enabled() {
            PREVIEW_SQL_WITH_SYNTAX_ERROR
        } else {
            PREVIEW_SQL
        }
    }

    fn anchor(&mut self, select: EditorSelect) -> Rc<Cell<Bounds<Pixels>>> {
        self.anchors.entry(select).or_insert_with(|| Rc::new(Cell::new(Bounds::default()))).clone()
    }

    /// Resets the number inputs to the draft (after Reset Defaults or Apply).
    pub(super) fn sync_inputs(&self, draft: &SettingsDraft, window: &mut Window, cx: &mut App) {
        let regex = number_text(&draft.value("regexMaxMatchCount"));
        let external = number_text(&draft.value("externalSqlEditorMaxMb"));
        for (input, text) in [(&self.regex_input, regex), (&self.external_input, external)] {
            input.update(cx, |input, cx| {
                if input.value().as_ref() != text {
                    input.set_value(text, window, cx);
                }
            });
        }
    }
}

impl SettingsPage {
    /// Creates the Editor tab's state the first time the tab renders (it needs the window).
    pub(super) fn ensure_editor_tab(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.editor_tab.is_none() {
            self.editor_tab = Some(EditorTab::new(&self.draft, window, cx));
        }
    }

    /// Changes the draft; the preview follows at the next render (`previewSettings` watchers).
    pub fn edit_editor(&mut self, cx: &mut Context<Self>, f: impl FnOnce(&mut SettingsDraft)) {
        f(self.draft_mut(cx));
    }

    /// `updateExternalSqlEditorMaxMbInput`: a value that is not a number or above the maximum is
    /// rejected (the input goes back to the draft); otherwise it is clamped and the input shows
    /// the clamped value.
    fn update_external_max_mb(&mut self, input: Entity<InputState>, window: &mut Window, cx: &mut Context<Self>) {
        let text = input.read(cx).value().to_string();
        let current = number_text(&self.draft.value("externalSqlEditorMaxMb"));
        let replacement = match js_number_text(&text) {
            Some(parsed) if parsed <= MAX_EXTERNAL_SQL_EDITOR_FILE_MB => {
                let normalized = clamp_external_sql_editor_max_mb(parsed);
                let shown = number_text(&json_number(normalized));
                self.edit_editor(cx, |draft| draft.set_editor("externalSqlEditorMaxMb", json_number(normalized)));
                (text != shown).then_some(shown)
            }
            _ => Some(current),
        };
        if let Some(replacement) = replacement {
            if replacement != text {
                input.update(cx, |input, cx| input.set_value(replacement, window, cx));
            }
        }
    }

    fn toggle_editor_select(&mut self, select: EditorSelect, cx: &mut Context<Self>) {
        if let Some(tab) = self.editor_tab.as_mut() {
            tab.open_select = if tab.open_select == Some(select) { None } else { Some(select) };
            cx.notify();
        }
    }

    fn choose_editor_option(&mut self, select: EditorSelect, value: String, cx: &mut Context<Self>) {
        if let Some(tab) = self.editor_tab.as_mut() {
            tab.open_select = None;
            if select == EditorSelect::VariableSyntaxDatabaseType {
                tab.variable_syntax_database_type = value;
                cx.notify();
                return;
            }
        }
        self.edit_editor(cx, |draft| match select {
            EditorSelect::FontFamily => draft.set_editor("fontFamily", Value::from(value)),
            // `onThemeChange`.
            EditorSelect::Theme => match value.strip_prefix("custom:") {
                Some(id) => {
                    draft.set_editor("theme", Value::from("custom"));
                    draft.set_editor("activeCustomThemeId", Value::from(id));
                }
                None => draft.set_editor("theme", Value::from(value)),
            },
            EditorSelect::ExecuteMode => draft.set_editor("executeMode", Value::from(value)),
            EditorSelect::DefaultTransactionMode => draft.set_editor("defaultTransactionMode", Value::from(value)),
            EditorSelect::CompletionTriggerMode => draft.set_editor("completionTriggerMode", Value::from(value)),
            EditorSelect::SavedSqlOpenTarget => draft.set_editor("savedSqlOpenTargetMode", Value::from(value)),
            EditorSelect::AppCloseUnsavedTabsMode => draft.set_editor("appCloseUnsavedTabsMode", Value::from(value)),
            EditorSelect::VariableSyntaxDatabaseType => {}
        });
    }

    fn open_theme_customizer(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.editor_tab.is_none() {
            return;
        }
        let themes: Vec<Map<String, Value>> = self
            .draft
            .value("customThemes")
            .as_array()
            .map(|a| a.iter().filter_map(|t| t.as_object().cloned()).collect())
            .unwrap_or_default();
        let active = self.draft.text("activeCustomThemeId");
        let customizer = cx.new(|cx| ThemeCustomizer::new(themes, &active, window, cx));
        let subscription = cx.subscribe(&customizer, |page, _, event: &ThemeCustomizerEvent, cx| {
            match event {
                ThemeCustomizerEvent::Save(themes, active) => {
                    let (themes, active) = (themes.clone(), active.clone());
                    page.edit_editor(cx, |draft| draft.save_custom_themes(themes, active));
                }
                ThemeCustomizerEvent::Close => {}
            }
            if let Some(tab) = page.editor_tab.as_mut() {
                tab.customizer = None;
            }
            cx.notify();
        });
        if let Some(tab) = self.editor_tab.as_mut() {
            tab.customizer = Some(customizer);
            tab._subscriptions.push(subscription);
        }
        cx.notify();
    }

    /// The options of `select` (`themeSelectOptions` for the theme).
    fn editor_select_options(&self, select: EditorSelect, cx: &App) -> Vec<SelectOption> {
        let option =
            |value: &str, key: &str| SelectOption { value: value.to_string(), label: t(cx, key), swatch: None };
        match select {
            EditorSelect::FontFamily => FONT_FAMILIES
                .iter()
                .map(|(value, label)| SelectOption { value: value.to_string(), label: (*label).into(), swatch: None })
                .collect(),
            EditorSelect::Theme => {
                let mut options: Vec<SelectOption> = BUILTIN_THEMES
                    .iter()
                    .map(|theme| SelectOption {
                        value: theme.value().to_string(),
                        label: if *theme == EditorThemeId::App {
                            t(cx, "settings.followAppTheme")
                        } else {
                            theme.label().into()
                        },
                        swatch: Some(theme.is_dark()),
                    })
                    .collect();
                {
                    for theme in self.draft.value("customThemes").as_array().into_iter().flatten() {
                        let id = theme.get("id").and_then(Value::as_str).unwrap_or_default();
                        let name = theme.get("name").and_then(Value::as_str).unwrap_or_default();
                        options.push(SelectOption {
                            value: format!("custom:{id}"),
                            label: name.to_string().into(),
                            swatch: Some(true),
                        });
                    }
                }
                options
            }
            EditorSelect::ExecuteMode => {
                vec![option("all", "settings.executeModeAll"), option("current", "settings.executeModeCurrent")]
            }
            EditorSelect::DefaultTransactionMode => vec![
                option("auto", "settings.defaultTransactionModeAuto"),
                option("manual", "settings.defaultTransactionModeManual"),
            ],
            EditorSelect::CompletionTriggerMode => vec![
                option("manual", "settings.completionTriggerModeManual"),
                option("require-prefix", "settings.completionTriggerModeRequirePrefix"),
                option("positional", "settings.completionTriggerModePositional"),
            ],
            EditorSelect::SavedSqlOpenTarget => vec![
                option("saved", "settings.savedSqlOpenTargetSaved"),
                option("current", "settings.savedSqlOpenTargetCurrent"),
            ],
            EditorSelect::AppCloseUnsavedTabsMode => vec![
                option("prompt", "settings.appCloseUnsavedTabsModePrompt"),
                option("keep-drafts", "settings.appCloseUnsavedTabsModeKeepDrafts"),
            ],
            EditorSelect::VariableSyntaxDatabaseType => sql_variable_syntax_database_types()
                .into_iter()
                .map(|db| SelectOption { value: db.to_string(), label: db.into(), swatch: None })
                .collect(),
        }
    }

    /// The select's current value.
    fn editor_select_value(&self, select: EditorSelect) -> String {
        let Some(tab) = self.editor_tab.as_ref() else { return String::new() };
        let d = &self.draft;
        match select {
            EditorSelect::FontFamily => d.text("fontFamily"),
            // `themeSelectValue`.
            EditorSelect::Theme => match d.text("theme").as_str() {
                "custom" => format!("custom:{}", d.text("activeCustomThemeId")),
                other => other.to_string(),
            },
            EditorSelect::ExecuteMode => d.text("executeMode"),
            EditorSelect::DefaultTransactionMode => d.text("defaultTransactionMode"),
            EditorSelect::CompletionTriggerMode => d.text("completionTriggerMode"),
            EditorSelect::SavedSqlOpenTarget => d.text("savedSqlOpenTargetMode"),
            EditorSelect::AppCloseUnsavedTabsMode => d.text("appCloseUnsavedTabsMode"),
            EditorSelect::VariableSyntaxDatabaseType => tab.variable_syntax_database_type.clone(),
        }
    }

    /// A `SelectTrigger` bound to `select`: `h-8`, the given width, the value's label.
    fn editor_select(
        &mut self,
        select: EditorSelect,
        id: &'static str,
        width: Option<f32>,
        small_text: bool,
        enabled: bool,
        theme: &DbxTheme,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let value = self.editor_select_value(select);
        let options = self.editor_select_options(select, cx);
        let current = options.iter().find(|o| o.value == value);
        let label: SharedString = match (select, current) {
            (_, Some(option)) => option.label.clone(),
            (EditorSelect::FontFamily, None) => display_font_family(&value).into(),
            (EditorSelect::Theme, None) => t(cx, "settings.selectTheme"),
            (_, None) => value.into(),
        };
        let swatch = current.and_then(|o| o.swatch);
        let anchor = self.editor_tab.as_mut().map(|tab| tab.anchor(select));
        let mut content = h_flex().min_w_0().gap_2();
        if let Some(dark) = swatch {
            content = content.child(theme_swatch(dark, theme));
        }
        content = content.child(div().min_w_0().truncate().child(label));
        let trigger = select_trigger(content, 6., theme).when(small_text, |t| t.text_size(ds(12.)).px_2());
        div()
            .id(id)
            .debug_selector(move || id.into())
            .relative()
            .flex_shrink_0()
            .when_some(width, |d, w| d.w(ds(w)))
            .when(!enabled, |d| d.opacity(0.5))
            .when(enabled, |d| d.on_click(cx.listener(move |this, _, _, cx| this.toggle_editor_select(select, cx))))
            .child(trigger)
            .children(anchor.map(|cell| {
                canvas(move |bounds, _, _| cell.set(bounds), |_, _, _, _| {}).absolute().top_0().left_0().size_full()
            }))
    }

    /// The open select's `SelectContent`, 4 px below its trigger.
    pub(super) fn render_editor_select_menu(
        &self,
        viewport: Size<Pixels>,
        theme: &DbxTheme,
        cx: &mut Context<Self>,
    ) -> Option<impl IntoElement> {
        let tab = self.editor_tab.as_ref()?;
        let select = tab.open_select?;
        let anchor = tab.anchors.get(&select)?.get();
        let options = self.editor_select_options(select, cx);
        let current = self.editor_select_value(select);
        let (surface, border, shadow) = menu_chrome(theme);
        let (item_hover_bg, item_hover_fg) = if theme.dark {
            (gpui_kit::rgba(0xffffff1f), gpui_kit::rgb(0xf5f5f5))
        } else {
            (gpui_kit::rgba(0x17171714), gpui_kit::rgb(0x171717))
        };
        let foreground = theme.popover_foreground;
        let rows = options.into_iter().enumerate().map(|(index, option)| {
            let selected = option.value == current;
            let value = option.value.clone();
            let selector = format!("settings-editor-option-{}", option.value);
            text_sm(h_flex())
                .id(("settings-editor-option", index))
                .debug_selector(move || selector.clone())
                .relative()
                .w_full()
                .gap_2()
                .py(ds(6.))
                .pl_2()
                .pr(ds(32.))
                .rounded(theme.radius_md)
                .text_color(foreground)
                .hover(move |s| s.bg(item_hover_bg).text_color(item_hover_fg))
                .on_click(cx.listener(move |this, _, _, cx| this.choose_editor_option(select, value.clone(), cx)))
                .children(option.swatch.map(|dark| theme_swatch(dark, theme)))
                .child(div().min_w_0().truncate().child(option.label))
                .when(selected, |row| {
                    row.child(
                        svg()
                            .path(IconName::Check.path())
                            .absolute()
                            .right(ds(8.))
                            .size(ds(16.))
                            .text_color(foreground),
                    )
                })
        });
        let max_height = if select == EditorSelect::VariableSyntaxDatabaseType { ds(288.) } else { ds(384.) };
        Some(
            deferred(
                anchored().position(point(px(0.), px(0.))).child(
                    div()
                        .id("settings-editor-select-backdrop")
                        .w(viewport.width)
                        .h(viewport.height)
                        .occlude()
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(|this, _, _, cx| {
                                if let Some(tab) = this.editor_tab.as_mut() {
                                    tab.open_select = None;
                                }
                                cx.notify();
                            }),
                        )
                        .child(
                            v_flex()
                                .id("settings-editor-select-menu")
                                .debug_selector(|| "settings-editor-select-menu".into())
                                .absolute()
                                .left(anchor.origin.x)
                                .top(anchor.bottom() + ds_px_cx(4., cx))
                                .min_w(anchor.size.width.max(ds_px_cx(128., cx)))
                                .max_h(max_height)
                                .overflow_y_scroll()
                                .p_1()
                                .rounded(theme.radius_md)
                                .border_1()
                                .border_color(border)
                                .bg(surface)
                                .shadow(vec![BoxShadow {
                                    color: hsla(shadow),
                                    offset: point(px(0.), ds_px_cx(12., cx)),
                                    blur_radius: ds_px_cx(32., cx),
                                    spread_radius: px(0.),
                                    inset: false,
                                }])
                                .occlude()
                                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                                .children(rows),
                        ),
                ),
            )
            .with_priority(1),
        )
    }

    /// The live preview strip (`settings-editor-live-preview shrink-0 px-1 pr-2`, `space-y-2 py-2`):
    /// `settings.preview`, the read-only editor and, with diagnostics on, the hint.
    pub(super) fn render_editor_preview(
        &mut self,
        window: &mut Window,
        theme: &DbxTheme,
        cx: &mut Context<Self>,
    ) -> Div {
        let view = self.draft.view();
        let revision = self.draft.revision();
        let sql = EditorTab::preview_sql(&self.draft);
        let Some(tab) = self.editor_tab.as_mut() else { return div() };
        if tab.preview_revision != revision {
            tab.preview_revision = revision;
            tab.preview.update(cx, |editor, cx| editor.apply_settings(&view, cx));
            if tab.preview_sql != sql {
                tab.preview_sql = sql;
                tab.preview.update(cx, |editor, cx| editor.set_text(sql, window, cx));
            }
        }
        let tab = &*tab;
        let editor_theme = self.draft.text("theme");
        // `border-border` for the light themes listed in Vue, `border-border/50` otherwise.
        let border = if matches!(editor_theme.as_str(), "vscode-light" | "duotone-light" | "xcode") {
            theme.border
        } else {
            with_opacity(theme.border, 0.5)
        };
        let rows = PREVIEW_SQL.lines().count() as f32;
        let height = rows * view.font_size().max(1.) * crate::editor::themes::EDITOR_LINE_HEIGHT + 12.;
        div().debug_selector(|| "settings-editor-live-preview".into()).flex_shrink_0().px_1().pr_2().child(
            v_flex()
                .gap_2()
                .py_2()
                .child(label(t(cx, "settings.preview")))
                .child(
                    div()
                        .debug_selector(|| "settings-editor-preview-surface".into())
                        .max_w_full()
                        .h(ds(height))
                        .rounded(theme.radius_md)
                        .border_1()
                        .border_color(border)
                        .overflow_hidden()
                        .child(tab.preview.clone()),
                )
                .children(
                    view.sql_semantic_diagnostics_enabled()
                        .then(|| hint(t(cx, "settings.previewSyntaxErrorHint"), theme)),
                ),
        )
    }

    /// One `settings-item` switch row of the preview-control grid: `px-2 py-1.5`, a `text-xs`
    /// truncated label with a help tooltip, a small switch.
    fn preview_switch(
        &self,
        id: &'static str,
        label_key: &'static str,
        description_key: &'static str,
        checked: bool,
        theme: &DbxTheme,
        cx: &mut Context<Self>,
        on_toggle: fn(&mut EditorDraft, bool),
    ) -> Div {
        let description = t(cx, description_key);
        h_flex()
            .flex_1()
            .min_w_0()
            .justify_between()
            .gap_2()
            .rounded(theme.radius_md)
            .border_1()
            .border_color(theme.border)
            .bg(with_opacity(theme.muted, 0.2))
            .px_2()
            .py(ds(6.))
            .child(
                h_flex()
                    .min_w_0()
                    .gap_1()
                    .child(text_xs(div()).min_w_0().truncate().font_weight(FontWeight::MEDIUM).child(t(cx, label_key)))
                    .child(help_tooltip(SharedString::from(format!("{id}-help")), description, 12., theme)),
            )
            .child(
                div()
                    .id(id)
                    .debug_selector(move || id.into())
                    .on_click(cx.listener(move |this, _, _, cx| this.edit_editor(cx, |d| on_toggle(d, !checked))))
                    .child(switch_sm(checked, theme)),
            )
    }

    /// A `settings-item` row: label and description, then `control`.
    fn setting_row(title: SharedString, description: SharedString, control: impl IntoElement, theme: &DbxTheme) -> Div {
        h_flex()
            .flex_1()
            .min_w_0()
            .justify_between()
            .gap_4()
            .rounded(theme.radius_md)
            .border_1()
            .border_color(theme.border)
            .bg(with_opacity(theme.muted, 0.2))
            .px_3()
            .py_2()
            .child(v_flex().min_w_0().gap_1().child(label(title)).child(hint(description, theme)))
            .child(control)
    }

    /// A switch bound to a boolean draft key.
    fn draft_switch(
        &self,
        id: &'static str,
        key: &'static str,
        enabled: bool,
        theme: &DbxTheme,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let checked = self.draft.bool(key);
        div()
            .id(id)
            .debug_selector(move || id.into())
            .flex_shrink_0()
            .mt(ds(2.))
            .when(!enabled, |d| d.opacity(0.5))
            .when(enabled, |d| {
                d.on_click(cx.listener(move |this, _, _, cx| {
                    this.edit_editor(cx, |draft| draft.set_editor(key, Value::Bool(!checked)))
                }))
            })
            .child(switch(checked, theme))
    }

    fn switch_setting(
        &self,
        id: &'static str,
        key: &'static str,
        title_key: &str,
        description_key: &str,
        theme: &DbxTheme,
        cx: &mut Context<Self>,
    ) -> Div {
        Self::setting_row(t(cx, title_key), t(cx, description_key), self.draft_switch(id, key, true, theme, cx), theme)
    }

    pub(super) fn render_editor(&mut self, viewport: Size<Pixels>, theme: &DbxTheme, cx: &mut Context<Self>) -> Div {
        let md = viewport.width >= ds_px_cx(MD_BREAKPOINT, cx);
        let lg = viewport.width >= ds_px_cx(LG_BREAKPOINT, cx);
        let Some(tab) = self.editor_tab.as_ref() else { return div() };
        let draft = self.draft.clone();
        let variable_db = tab.variable_syntax_database_type.clone();
        let regex_input = tab.regex_input.clone();
        let external_input = tab.external_input.clone();

        // A grid of `columns` equal columns from `cells` (`(cell, spans the whole row)`).
        let grid = |cells: Vec<(Div, bool)>, columns: usize, gap: f32| {
            let mut out = v_flex().gap(ds(gap));
            let mut row: Vec<Div> = Vec::new();
            let flush = |row: &mut Vec<Div>, out: Div| -> Div {
                if row.is_empty() {
                    return out;
                }
                let mut line = h_flex().items_stretch().gap(ds(gap));
                for cell in row.drain(..) {
                    line = line.child(cell.flex_1().min_w_0());
                }
                out.child(line)
            };
            for (cell, full) in cells {
                if full || columns == 1 {
                    out = flush(&mut row, out);
                    out = out.child(cell);
                    continue;
                }
                row.push(cell);
                if row.len() == columns {
                    out = flush(&mut row, out);
                }
            }
            // A short last row keeps its cells at the column width.
            while !row.is_empty() && row.len() < columns {
                row.push(div());
            }
            flush(&mut row, out)
        };

        // Font family + theme (`grid gap-4 md:grid-cols-[1fr_auto]`).
        let font_family = v_flex().flex_1().min_w_0().gap_2().child(label(t(cx, "settings.fontFamily"))).child(
            self.editor_select(EditorSelect::FontFamily, "settings-editor-font-family", None, false, true, theme, cx)
                .w_full(),
        );
        let custom = draft.text("theme") == "custom";
        let theme_field = h_flex()
            .items_end()
            .gap_2()
            .child(
                v_flex().gap_2().child(label(t(cx, "settings.theme"))).child(
                    self.editor_select(EditorSelect::Theme, "settings-editor-theme", None, false, true, theme, cx)
                        .min_w(ds(80.))
                        .max_w(ds(200.)),
                ),
            )
            .when(custom, |row| {
                let (border, background, hover) = outline_colors(theme);
                row.child(
                    text_sm(h_flex())
                        .id("settings-editor-customize-theme")
                        .debug_selector(|| "settings-editor-customize-theme".into())
                        .h(ds(36.))
                        .px_4()
                        .rounded(theme.radius_md)
                        .border_1()
                        .border_color(border)
                        .bg(background)
                        .hover(move |s| s.bg(hover))
                        .font_weight(FontWeight::MEDIUM)
                        .child(svg().path(IconName::Settings.path()).mr_2().size(ds(16.)).text_color(theme.foreground))
                        .child(t(cx, "settings.customThemeConfigure"))
                        .on_click(cx.listener(|this, _, window, cx| this.open_theme_customizer(window, cx))),
                )
            });
        let top = if md {
            h_flex().items_start().gap_4().child(font_family).child(theme_field)
        } else {
            v_flex().gap_4().child(font_family).child(theme_field)
        };

        // Font size (`input type=range min=10 max=24 step=1`).
        let font_size = draft.value("fontSize").as_f64().unwrap_or(13.);
        let size_track: Rc<Cell<Bounds<Pixels>>> = Rc::new(Cell::new(Bounds::default()));
        let track = size_track.clone();
        let size_from = move |x: Pixels| {
            let b = track.get();
            let fraction = if b.size.width > px(0.) { ((x - b.origin.x) / b.size.width).clamp(0., 1.) } else { 0. };
            (10. + (fraction * 14.).round()) as i64
        };
        let size_from_down = size_from.clone();
        let font_size_block = v_flex()
            .gap_2()
            .child(
                h_flex().justify_between().child(label(t(cx, "settings.fontSize"))).child(
                    text_xs(div())
                        .text_color(theme.muted_foreground)
                        .child(format!("{}px", number_text(&json_number(font_size)))),
                ),
            )
            .child(
                div()
                    .id("settings-editor-font-size")
                    .debug_selector(|| "settings-editor-font-size".into())
                    .relative()
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, event: &gpui_kit::MouseDownEvent, _, cx| {
                            let size = size_from_down(event.position.x);
                            this.edit_editor(cx, |d| d.set_editor("fontSize", Value::from(size)));
                        }),
                    )
                    .on_mouse_move(cx.listener(move |this, event: &gpui_kit::MouseMoveEvent, _, cx| {
                        if event.pressed_button == Some(MouseButton::Left) {
                            let size = size_from(event.position.x);
                            if this.draft.value("fontSize") != Value::from(size) {
                                this.edit_editor(cx, |d| d.set_editor("fontSize", Value::from(size)));
                            }
                        }
                    }))
                    .child(range(((font_size - 10.) / 14.) as f32, theme))
                    .child(
                        canvas(move |bounds, _, _| size_track.set(bounds), |_, _, _, _| {})
                            .absolute()
                            .top_0()
                            .left_0()
                            .size_full(),
                    ),
            )
            .child(
                text_xs(h_flex())
                    .gap_2()
                    .text_color(theme.muted_foreground)
                    .child("10px")
                    .child(
                        div()
                            .flex_1()
                            .border_b_1()
                            .border_dashed()
                            .border_color(with_opacity(theme.muted_foreground, 0.3)),
                    )
                    .child("24px"),
            );

        // Preview controls (`grid grid-cols-2 gap-2 lg:grid-cols-4`).
        let preview_controls = grid(
            vec![
                (
                    self.preview_switch(
                        "settings-editor-show-statement-run-buttons",
                        "settings.showStatementRunButtons",
                        "settings.showStatementRunButtonsDescription",
                        draft.bool("showStatementRunButtons"),
                        theme,
                        cx,
                        |d, v| d.set_editor("showStatementRunButtons", Value::Bool(v)),
                    ),
                    false,
                ),
                (
                    self.preview_switch(
                        "settings-editor-show-line-numbers",
                        "settings.showLineNumbers",
                        "settings.showLineNumbersDescription",
                        draft.bool("showLineNumbers"),
                        theme,
                        cx,
                        |d, v| d.set_editor("showLineNumbers", Value::Bool(v)),
                    ),
                    false,
                ),
                (
                    self.preview_switch(
                        "settings-editor-show-current-statement-frame",
                        "settings.showCurrentStatementFrame",
                        "settings.showCurrentStatementFrameDescription",
                        draft.bool("showCurrentStatementFrame"),
                        theme,
                        cx,
                        |d, v| d.set_editor("showCurrentStatementFrame", Value::Bool(v)),
                    ),
                    false,
                ),
                (
                    self.preview_switch(
                        "settings-editor-sql-semantic-diagnostics",
                        "settings.sqlSemanticDiagnosticsEnabled",
                        "settings.sqlSemanticDiagnosticsEnabledDescription",
                        draft.view().sql_semantic_diagnostics_enabled(),
                        theme,
                        cx,
                        EditorDraft::set_semantic_diagnostics,
                    ),
                    false,
                ),
                (
                    self.preview_switch(
                        "settings-editor-show-table-ddl-hover-preview",
                        "settings.showTableDdlHoverPreview",
                        "settings.showTableDdlHoverPreviewDescription",
                        draft.bool("showTableDdlHoverPreview"),
                        theme,
                        cx,
                        |d, v| d.set_editor("showTableDdlHoverPreview", Value::Bool(v)),
                    ),
                    false,
                ),
            ],
            if lg { 4 } else { 2 },
            8.,
        );

        // Execution (`grid gap-4 md:grid-cols-2`).
        let execute_current = draft.text("executeMode") == "current";
        let execute_description =
            t_args(cx, "settings.executeModeDescription", &[("shortcut", &shortcut_display(&draft, "executeSql"))]);
        let execute_mode = Self::setting_row(
            t(cx, "settings.executeMode"),
            execute_description,
            self.editor_select(
                EditorSelect::ExecuteMode,
                "settings-editor-execute-mode",
                Some(192.),
                false,
                true,
                theme,
                cx,
            ),
            theme,
        );
        let transaction = Self::setting_row(
            t(cx, "settings.defaultTransactionMode"),
            t(cx, "settings.defaultTransactionModeDescription"),
            self.editor_select(
                EditorSelect::DefaultTransactionMode,
                "settings-editor-default-transaction-mode",
                Some(192.),
                false,
                true,
                theme,
                cx,
            ),
            theme,
        );
        let blank_line = Self::setting_row(
            t(cx, "settings.executeAllOnBlankLine"),
            t(cx, "settings.executeAllOnBlankLineDescription"),
            self.draft_switch(
                "settings-editor-execute-all-on-blank-line",
                "executeAllOnBlankLine",
                execute_current,
                theme,
                cx,
            ),
            theme,
        )
        .when(!execute_current, |row| row.opacity(0.5));
        let execution = grid(
            vec![
                (execute_mode, true),
                (transaction, false),
                (blank_line, false),
                (
                    self.switch_setting(
                        "settings-editor-show-execution-target-picker",
                        "showExecutionTargetPicker",
                        "settings.showExecutionTargetPicker",
                        "settings.showExecutionTargetPickerDescription",
                        theme,
                        cx,
                    ),
                    false,
                ),
                (
                    self.switch_setting(
                        "settings-editor-confirm-dangerous-sql",
                        "confirmDangerousSqlExecution",
                        "settings.confirmDangerousSqlExecution",
                        "settings.confirmDangerousSqlExecutionDescription",
                        theme,
                        cx,
                    ),
                    false,
                ),
                (
                    self.switch_setting(
                        "settings-editor-continue-on-error",
                        "continueOnErrorOnBatch",
                        "settings.continueOnErrorOnBatch",
                        "settings.continueOnErrorOnBatchDescription",
                        theme,
                        cx,
                    ),
                    false,
                ),
            ],
            if md { 2 } else { 1 },
            16.,
        );

        // Completion (`md:grid-cols-[minmax(0,1fr)_minmax(0,1fr)]`).
        let trigger_description_key = match draft.text("completionTriggerMode").as_str() {
            "manual" => "settings.completionTriggerModeManualDescription",
            "require-prefix" => "settings.completionTriggerModeRequirePrefixDescription",
            _ => "settings.completionTriggerModePositionalDescription",
        };
        let trigger_description =
            t_args(cx, trigger_description_key, &[("shortcut", &shortcut_display(&draft, "triggerCompletion"))]);
        let trigger_mode = Self::setting_row(
            t(cx, "settings.completionTriggerMode"),
            trigger_description,
            self.editor_select(
                EditorSelect::CompletionTriggerMode,
                "settings-editor-completion-trigger-mode",
                Some(176.),
                false,
                true,
                theme,
                cx,
            ),
            theme,
        )
        .items_start();
        let completion = grid(
            vec![
                (trigger_mode, false),
                (
                    self.switch_setting(
                        "settings-editor-select-first-completion-on-open",
                        "selectFirstCompletionOnOpen",
                        "settings.selectFirstCompletionOnOpen",
                        "settings.selectFirstCompletionOnOpenDescription",
                        theme,
                        cx,
                    ),
                    false,
                ),
                (
                    self.switch_setting(
                        "settings-editor-auto-close-brackets",
                        "autoCloseBrackets",
                        "settings.autoCloseBrackets",
                        "settings.autoCloseBracketsDescription",
                        theme,
                        cx,
                    ),
                    false,
                ),
                (
                    self.switch_setting(
                        "settings-editor-insert-space-after-completion",
                        "insertSpaceAfterCompletion",
                        "settings.insertSpaceAfterCompletion",
                        "settings.insertSpaceAfterCompletionDescription",
                        theme,
                        cx,
                    ),
                    false,
                ),
                (
                    self.switch_setting(
                        "settings-editor-sort-completion-columns-alphabetically",
                        "sortCompletionColumnsAlphabetically",
                        "settings.sortCompletionColumnsAlphabetically",
                        "settings.sortCompletionColumnsAlphabeticallyDescription",
                        theme,
                        cx,
                    ),
                    false,
                ),
                (
                    self.switch_setting(
                        "settings-editor-auto-alias-tables",
                        "autoAliasTables",
                        "settings.autoAliasTables",
                        "settings.autoAliasTablesDescription",
                        theme,
                        cx,
                    ),
                    false,
                ),
            ],
            if md { 2 } else { 1 },
            16.,
        );

        // Other.
        let number_input = |input: &Entity<InputState>, id: &'static str, width: f32| {
            div()
                .debug_selector(move || id.into())
                .flex_shrink_0()
                .w(ds(width))
                .child(Input::new(input).h(ds(28.)).px_2().text_size(ds(12.)))
        };
        let regex = Self::setting_row(
            t(cx, "settings.regexMaxMatchCount"),
            t(cx, "settings.regexMaxMatchCountDescription"),
            number_input(&regex_input, "settings-regex-max-match-count", 96.),
            theme,
        );
        let other = grid(
            vec![
                (
                    self.switch_setting(
                        "settings-editor-show-insert-value-hints",
                        "showInsertValueHints",
                        "settings.showInsertValueHints",
                        "settings.showInsertValueHintsDescription",
                        theme,
                        cx,
                    ),
                    false,
                ),
                (
                    self.switch_setting(
                        "settings-editor-word-wrap",
                        "wordWrap",
                        "settings.wordWrap",
                        "settings.wordWrapDescription",
                        theme,
                        cx,
                    ),
                    false,
                ),
                (
                    self.switch_setting(
                        "settings-editor-vim-mode",
                        "vimModeEnabled",
                        "settings.vimMode",
                        "settings.vimModeDescription",
                        theme,
                        cx,
                    ),
                    false,
                ),
                (regex, false),
            ],
            if md { 2 } else { 1 },
            16.,
        );

        // Saved SQL, unsaved close, generate SQL, format on save (`grid gap-3 md:grid-cols-2`).
        let saved_description = if draft.text("savedSqlOpenTargetMode") == "current" {
            t(cx, "settings.savedSqlOpenTargetCurrentDescription")
        } else {
            t(cx, "settings.savedSqlOpenTargetSavedDescription")
        };
        let saved_target = Self::setting_row(
            t(cx, "settings.savedSqlOpenTarget"),
            saved_description,
            self.editor_select(
                EditorSelect::SavedSqlOpenTarget,
                "settings-editor-saved-sql-open-target",
                Some(176.),
                true,
                true,
                theme,
                cx,
            ),
            theme,
        );
        let confirm_unsaved = draft.bool("confirmUnsavedSqlClose");
        let confirm_part = h_flex()
            .flex_1()
            .min_w_0()
            .items_start()
            .justify_between()
            .gap_4()
            .child(
                v_flex()
                    .min_w_0()
                    .gap_1()
                    .child(label(t(cx, "settings.confirmUnsavedSqlClose")))
                    .child(hint(t(cx, "settings.confirmUnsavedSqlCloseDescription"), theme)),
            )
            .child(self.draft_switch(
                "settings-editor-confirm-unsaved-sql-close",
                "confirmUnsavedSqlClose",
                true,
                theme,
                cx,
            ));
        let close_mode = confirm_unsaved.then(|| {
            h_flex()
                .flex_1()
                .min_w_0()
                .items_start()
                .justify_between()
                .gap_4()
                .when(md, |p| p.border_l_1().pl_4())
                .when(!md, |p| p.border_t_1().pt_4())
                .border_color(theme.border)
                .child(
                    v_flex()
                        .min_w_0()
                        .gap_1()
                        .child(h_flex().gap_2().child(label(t(cx, "settings.appCloseUnsavedTabsMode"))).child(
                            help_tooltip(
                                "settings-app-close-unsaved-tabs-mode-help".into(),
                                t(cx, "settings.appCloseUnsavedTabsModeDescription"),
                                14.,
                                theme,
                            ),
                        ))
                        .child(hint(t(cx, "settings.appCloseUnsavedTabsModeHint"), theme)),
                )
                .child(self.editor_select(
                    EditorSelect::AppCloseUnsavedTabsMode,
                    "settings-app-close-unsaved-tabs-mode",
                    Some(176.),
                    false,
                    true,
                    theme,
                    cx,
                ))
        });
        let unsaved_inner = if md {
            h_flex().items_start().gap_4().child(confirm_part).children(close_mode)
        } else {
            v_flex().gap_4().child(confirm_part).children(close_mode)
        };
        let unsaved = div()
            .debug_selector(|| "settings-editor-unsaved-sql-settings".into())
            .rounded(theme.radius_md)
            .border_1()
            .border_color(theme.border)
            .bg(with_opacity(theme.muted, 0.2))
            .p_3()
            .child(unsaved_inner);
        let files = grid(
            vec![
                (saved_target, true),
                (unsaved, true),
                (
                    self.switch_setting(
                        "settings-generate-sql-include-database-name",
                        "generateSqlIncludeDatabaseName",
                        "settings.generateSqlIncludeDatabaseName",
                        "settings.generateSqlIncludeDatabaseNameDescription",
                        theme,
                        cx,
                    ),
                    false,
                ),
                (
                    self.switch_setting(
                        "settings-generate-sql-quote-identifiers",
                        "generateSqlQuoteIdentifiers",
                        "settings.generateSqlQuoteIdentifiers",
                        "settings.generateSqlQuoteIdentifiersDescription",
                        theme,
                        cx,
                    ),
                    false,
                ),
                (
                    self.switch_setting(
                        "settings-format-sql-on-sql-file-save",
                        "formatSqlOnSqlFileSave",
                        "settings.formatSqlOnSqlFileSave",
                        "settings.formatSqlOnSqlFileSaveDescription",
                        theme,
                        cx,
                    ),
                    false,
                ),
            ],
            if md { 2 } else { 1 },
            12.,
        );

        // SQL variable syntax.
        let substitution = draft.bool("sqlVariableSubstitutionEnabled");
        let header = h_flex()
            .flex_wrap()
            .items_start()
            .justify_between()
            .gap_3()
            .child(
                v_flex()
                    .gap_1()
                    .child(
                        text_sm(div())
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(theme.muted_foreground)
                            .child(t(cx, "settings.sqlVariableSyntax")),
                    )
                    .child(hint(t(cx, "settings.sqlVariableSyntaxDescription"), theme)),
            )
            .child(
                h_flex()
                    .flex_wrap()
                    .justify_end()
                    .gap_3()
                    .child(
                        h_flex()
                            .gap_2()
                            .child(
                                text_xs(div())
                                    .font_weight(FontWeight::MEDIUM)
                                    .child(t(cx, "settings.sqlVariableSubstitutionEnabled")),
                            )
                            .child(self.draft_switch(
                                "settings-sql-variable-substitution-enabled",
                                "sqlVariableSubstitutionEnabled",
                                true,
                                theme,
                                cx,
                            )),
                    )
                    .child(self.editor_select(
                        EditorSelect::VariableSyntaxDatabaseType,
                        "settings-sql-variable-syntax-database-type",
                        Some(176.),
                        true,
                        substitution,
                        theme,
                        cx,
                    )),
            );
        let toggles: Vec<(Div, bool)> = SQL_VARIABLE_SYNTAX_KEYS
            .iter()
            .map(|key| {
                let key: &'static str = key;
                let on = draft.variable_syntax_toggle(&variable_db, key);
                let id: &'static str = match key {
                    "positional" => "settings-sql-var-syntax-positional",
                    "named" => "settings-sql-var-syntax-named",
                    "shell" => "settings-sql-var-syntax-shell",
                    "mybatis" => "settings-sql-var-syntax-mybatis",
                    "sqlserver" => "settings-sql-var-syntax-sqlserver",
                    _ => "settings-sql-var-syntax-atSet",
                };
                let db = variable_db.clone();
                let toggle = div()
                    .id(id)
                    .debug_selector(move || id.into())
                    .flex_shrink_0()
                    .mt(ds(2.))
                    .when(!substitution, |d| d.opacity(0.5))
                    .when(substitution, |d| {
                        d.on_click(cx.listener(move |this, _, _, cx| {
                            let db = db.clone();
                            this.edit_editor(cx, |draft| draft.set_variable_syntax_toggle(&db, key, !on));
                        }))
                    })
                    .child(switch(on, theme));
                let title = h_flex()
                    .gap(ds(6.))
                    .child(
                        text_xs(div())
                            .font_family(crate::theme::grid_font(cx).family)
                            .text_color(theme.primary)
                            .child(sql_variable_syntax_token(key)),
                    )
                    .child(label(t(cx, &format!("settings.sqlVariableSyntax_{key}"))));
                let row = h_flex()
                    .justify_between()
                    .gap_4()
                    .rounded(theme.radius_md)
                    .border_1()
                    .border_color(theme.border)
                    .bg(with_opacity(theme.muted, 0.2))
                    .px_3()
                    .py_2()
                    .when(!substitution, |r| r.opacity(0.5))
                    .child(
                        v_flex()
                            .min_w_0()
                            .gap_1()
                            .child(title)
                            .child(hint(t(cx, &format!("settings.sqlVariableSyntax_{key}Description")), theme)),
                    )
                    .child(toggle);
                (row, false)
            })
            .collect();
        let variable_syntax = v_flex().gap_3().child(header).child(grid(toggles, if md { 2 } else { 1 }, 12.));

        // SQL file.
        let min = number_text(&json_number(MIN_EXTERNAL_SQL_EDITOR_FILE_MB));
        let max = number_text(&json_number(MAX_EXTERNAL_SQL_EDITOR_FILE_MB));
        let sql_file = v_flex()
            .gap_3()
            .child(
                text_sm(div())
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(theme.muted_foreground)
                    .child(t(cx, "settings.sqlFileSection")),
            )
            .child(Self::setting_row(
                t(cx, "settings.externalSqlEditorMaxMb"),
                t_args(cx, "settings.externalSqlEditorMaxMbDescription", &[("min", &min), ("max", &max)]),
                number_input(&external_input, "settings-external-sql-editor-max-mb", 130.),
                theme,
            ));

        v_flex()
            .debug_selector(|| "settings-editor".into())
            .gap_5()
            .py_2()
            .child(top)
            .child(font_size_block)
            .child(preview_controls)
            .child(separator(theme))
            .child(execution)
            .child(separator(theme))
            .child(completion)
            .child(separator(theme))
            .child(other)
            .child(separator(theme))
            .child(files)
            .child(separator(theme))
            .child(variable_syntax)
            .child(separator(theme))
            .child(sql_file)
    }
}

/// `formatShortcutDisplay(editShortcuts.value[id])`: the Shortcuts tab's draft of the action.
fn shortcut_display(draft: &SettingsDraft, id: &str) -> String {
    let shortcuts = draft.value("shortcuts");
    let shortcut = shortcuts.get(id).and_then(Value::as_str).unwrap_or("");
    crate::shortcuts::format_display(shortcut, draft.base_editor().platform())
}

/// `formatShortcutDisplay` (`lib/editor/shortcutDisplay.ts:93`), the shared port
/// (`crate::shortcuts::display`).
pub fn format_shortcut_display(shortcut: &str, mac: bool) -> String {
    crate::shortcuts::format_display(shortcut, if mac { Platform::Mac } else { Platform::Other })
}

/// `HelpTooltip`: the `CircleHelp` icon with the text in a tooltip.
fn help_tooltip(id: SharedString, text: SharedString, size: f32, theme: &DbxTheme) -> impl IntoElement {
    div()
        .id(id)
        .flex()
        .flex_shrink_0()
        .tooltip(move |window, cx| Tooltip::new(text.clone()).build(window, cx))
        .child(help_icon(size, theme))
}

/// The theme select's dot: `h-3 w-3 rounded-full border`, `bg-foreground border-foreground/20`
/// for a dark theme, `bg-muted-foreground/30 border-muted-foreground/40` otherwise.
fn theme_swatch(dark: bool, theme: &DbxTheme) -> Div {
    let (bg, border) = if dark {
        (theme.foreground, with_opacity(theme.foreground, 0.2))
    } else {
        (with_opacity(theme.muted_foreground, 0.3), with_opacity(theme.muted_foreground, 0.4))
    };
    div().size(ds(12.)).flex_shrink_0().rounded_full().border_1().border_color(border).bg(bg)
}

/// `Switch size="sm"`: 24 x 14 px, 12 px thumb moved 10 px when on.
fn switch_sm(checked: bool, theme: &DbxTheme) -> Div {
    let (border, track) = match (checked, theme.dark) {
        (true, _) => (theme.primary, theme.primary),
        (false, false) => (with_opacity(theme.border, 0.8), theme.input),
        (false, true) => (with_opacity(theme.border, 0.9), with_opacity(theme.input, 0.8)),
    };
    div()
        .flex()
        .items_center()
        .flex_shrink_0()
        .w(ds(24.))
        .h(ds(14.))
        .rounded_full()
        .border_1()
        .border_color(border)
        .bg(track)
        .child(div().size(ds(12.)).ml(ds(if checked { 10. } else { 0. })).rounded_full().bg(if checked {
            theme.primary_foreground
        } else if theme.dark {
            theme.foreground
        } else {
            theme.background
        }))
}

#[cfg(test)]
mod tests {
    use std::{cell::RefCell, rc::Rc};

    use gpui_kit::{size, Bounds, Modifiers, Pixels, TestAppContext, VisualTestContext};
    use serde_json::json;

    use super::*;
    use crate::app_paths::AppPaths;
    use crate::editor::themes::{CustomThemeColors, EditorThemeId};
    use crate::i18n::{I18n, Locale};
    use crate::services::{self, Services};
    use crate::settings::SettingsStore;
    use crate::workspace::Workspace;

    const CRATE: &str = env!("CARGO_MANIFEST_DIR");

    fn dialog_source() -> String {
        std::fs::read_to_string(format!("{CRATE}/../../apps/desktop/src/components/editor/EditorSettingsDialog.vue"))
            .unwrap()
    }

    fn draft(stored: Value) -> EditorDraft {
        SettingsDraft::new(
            &EditorSettingsView::from_stored(Some(&stored), Platform::Other),
            &dbx_core::storage::DesktopSettings::default(),
        )
    }

    /// What Apply would write for this draft.
    fn applied(d: &EditorDraft) -> EditorSettingsView {
        d.commit().0
    }

    /// Runs the page until a pending Apply has saved.
    fn settle(page: &Entity<SettingsPage>, cx: &mut VisualTestContext) {
        for _ in 0..400 {
            cx.run_until_parked();
            if !cx.update(|_, cx| page.read(cx).apply_in_flight()) {
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        panic!("Apply did not finish");
    }

    /// A workspace over fresh tempdir services (as `settings_page::tests::setup`), Settings open on
    /// the Editor tab, in a tall window so every control is laid out.
    fn open_editor_tab(cx: &mut TestAppContext, dir: &tempfile::TempDir) -> (Entity<Workspace>, VisualTestContext) {
        cx.executor().allow_parking();
        let services = services::open(AppPaths::at(dir.path().join("data"))).expect("services");
        let rt = services::runtime().unwrap();
        let settings = SettingsStore::open(services.storage.clone(), rt).expect("settings");
        let editor_settings = EditorSettingsView::load(&services.storage, rt);
        cx.update(|cx| {
            gpui_kit::component::init(cx);
            crate::editor::init(cx);
            cx.set_global(services);
            cx.set_global(settings);
            cx.set_global(editor_settings);
            cx.set_global(I18n::new(Locale::En));
        });
        let slot = Rc::new(RefCell::new(None));
        let out = slot.clone();
        let window = cx.add_window(move |window, cx| {
            let workspace = cx.new(|cx| Workspace::new(window, cx));
            *out.borrow_mut() = Some(workspace.clone());
            gpui_kit::component::Root::new(workspace, window, cx)
        });
        let workspace = slot.borrow_mut().take().expect("workspace view");
        let mut cx = VisualTestContext::from_window(window.into(), cx);
        cx.simulate_resize(size(px(1280.), px(4000.)));
        cx.run_until_parked();
        click(&mut cx, "toolbar-settings");
        click(&mut cx, "settings-nav-editor");
        (workspace, cx)
    }

    fn click(cx: &mut VisualTestContext, selector: &'static str) {
        let bounds = cx.debug_bounds(selector).unwrap_or_else(|| panic!("{selector} not rendered"));
        cx.simulate_click(bounds.center(), Modifiers::none());
        cx.run_until_parked();
    }

    fn page(workspace: &Entity<Workspace>, cx: &mut VisualTestContext) -> Entity<SettingsPage> {
        cx.update(|_, cx| workspace.read(cx).editor_group().read(cx).settings_page().cloned().expect("settings page"))
    }

    fn draft_value(page: &Entity<SettingsPage>, key: &str, cx: &mut VisualTestContext) -> Value {
        cx.update(|_, cx| page.read(cx).draft().value(key))
    }

    /// `b` comes after `a` in reading order: on a lower row, or on the same row further right.
    fn after(a: Bounds<Pixels>, b: Bounds<Pixels>) -> bool {
        let same_row = b.top() < a.bottom() && a.top() < b.bottom();
        if same_row {
            b.left() > a.left()
        } else {
            b.top() >= a.bottom()
        }
    }

    /// The template binds the controls in this order (`EditorSettingsDialog.vue:5267-5766`), and
    /// the page renders them in it.
    #[gpui_kit::test]
    fn editor_controls_in_vue_order(cx: &mut TestAppContext) {
        let src = dialog_source();
        let start = src.find(r#"<section v-if="activeSettingsTab === 'editor'""#).expect("editor section");
        let end = start + src[start..].find("</section>").unwrap();
        let section = &src[start..end];
        let binding = regex::Regex::new(r#"(?:v-model(?:\.number)?|:model-value|:value)="([A-Za-z]+)"#).unwrap();
        let mut vue: Vec<&str> = binding
            .captures_iter(section)
            .map(|c| c.get(1).unwrap().as_str())
            .filter(|name| {
                name.starts_with("edit") || *name == "themeSelectValue" || *name == "sqlVariableSyntaxToggle"
            })
            .collect();
        vue.dedup();
        let ours: Vec<&str> = EDITOR_CONTROLS.iter().map(|(name, _)| *name).collect();
        assert_eq!(ours, vue);

        let dir = tempfile::tempdir().unwrap();
        let (workspace, mut cx) = open_editor_tab(cx, &dir);
        let page = page(&workspace, &mut cx);
        assert_eq!(cx.update(|_, cx| page.read(cx).active_category()), SettingsCategory::Editor);
        // `appCloseUnsavedTabsMode` shows while `confirmUnsavedSqlClose` (default true) is on.
        let mut last: Option<(&str, Bounds<Pixels>)> = None;
        for (_, id) in EDITOR_CONTROLS {
            let bounds = cx.debug_bounds(id).unwrap_or_else(|| panic!("{id} not rendered"));
            if let Some((previous, before)) = last {
                assert!(after(before, bounds), "{id} ({bounds:?}) is not after {previous} ({before:?})");
            }
            last = Some((id, bounds));
        }
        // The preview strip sits above the scroll area.
        let preview = cx.debug_bounds("settings-editor-live-preview").expect("preview");
        let content = cx.debug_bounds("settings-content").expect("content");
        assert!(preview.bottom() <= content.top());
    }

    #[gpui_kit::test]
    fn execute_all_on_blank_line_disabled_unless_current(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let (workspace, mut cx) = open_editor_tab(cx, &dir);
        let page = page(&workspace, &mut cx);
        assert_eq!(draft_value(&page, "executeMode", &mut cx), json!("current"));
        click(&mut cx, "settings-editor-execute-all-on-blank-line");
        assert_eq!(draft_value(&page, "executeAllOnBlankLine", &mut cx), json!(true));
        // Mode "all": the switch is disabled.
        click(&mut cx, "settings-editor-execute-mode");
        click(&mut cx, "settings-editor-option-all");
        assert_eq!(draft_value(&page, "executeMode", &mut cx), json!("all"));
        click(&mut cx, "settings-editor-execute-all-on-blank-line");
        assert_eq!(draft_value(&page, "executeAllOnBlankLine", &mut cx), json!(true));
        // Apply stamps `executeModeDefaultVersion`, without which a stored "all" reads as "current".
        cx.update(|_, cx| page.update(cx, |page, cx| page.apply_settings(cx)));
        settle(&page, &mut cx);
        let view = cx.update(|_, cx| cx.global::<EditorSettingsView>().clone());
        assert_eq!(view.execute_mode(), "all");
        assert!(view.execute_all_on_blank_line());
    }

    #[test]
    fn variable_syntax_overrides_stored_sparsely() {
        let mut d = draft(json!({}));
        assert!(d.variable_syntax_toggle("mysql", "named"));
        d.set_variable_syntax_toggle("mysql", "named", false);
        d.set_variable_syntax_toggle("mysql", "atSet", false);
        assert_eq!(d.value("sqlVariableSyntaxOverrides"), json!({ "mysql": { "named": false, "atSet": false } }));
        assert!(!d.variable_syntax_toggle("mysql", "named"));
        assert!(d.variable_syntax_toggle("postgres", "named"));
        d.set_variable_syntax_toggle("mysql", "named", true);
        assert_eq!(d.value("sqlVariableSyntaxOverrides"), json!({ "mysql": { "atSet": false } }));
        // Every syntax back on: no entry at all.
        d.set_variable_syntax_toggle("mysql", "atSet", true);
        assert_eq!(d.value("sqlVariableSyntaxOverrides"), json!({}));
        // Stored `true` values are dropped on load (`normalizeSqlVariableSyntaxOverrides`).
        let d = draft(
            json!({ "sqlVariableSyntaxOverrides": { "mysql": { "named": true, "shell": false }, "x": 1, "pg": {} } }),
        );
        assert_eq!(d.value("sqlVariableSyntaxOverrides"), json!({ "mysql": { "shell": false } }));
        // Apply writes the sparse object.
        let mut d = draft(json!({}));
        d.set_variable_syntax_toggle("sqlite", "positional", false);
        let target = applied(&d);
        assert_eq!(target.raw()["sqlVariableSyntaxOverrides"], json!({ "sqlite": { "positional": false } }));
    }

    #[test]
    fn semantic_diagnostics_switch_sets_mode() {
        let mut d = draft(json!({}));
        assert_eq!(d.value("sqlSemanticDiagnosticsMode"), json!("auto"));
        assert!(!d.view().sql_semantic_diagnostics_enabled());
        assert_eq!(EditorTab::preview_sql(&d), PREVIEW_SQL);
        d.set_semantic_diagnostics(true);
        assert_eq!(d.value("sqlSemanticDiagnosticsMode"), json!("enabled"));
        assert!(d.view().sql_semantic_diagnostics_enabled());
        assert_eq!(EditorTab::preview_sql(&d), PREVIEW_SQL_WITH_SYNTAX_ERROR);
        let target = applied(&d);
        assert_eq!(target.raw()["sqlSemanticDiagnosticsMode"], json!("enabled"));
        assert_eq!(target.raw()["sqlSemanticDiagnosticsEnabled"], json!(true));
        d.set_semantic_diagnostics(false);
        assert_eq!(d.value("sqlSemanticDiagnosticsMode"), json!("disabled"));
        // A legacy record with only the boolean reads as that mode.
        assert_eq!(
            draft(json!({ "sqlSemanticDiagnosticsEnabled": true })).value("sqlSemanticDiagnosticsMode"),
            json!("enabled")
        );
    }

    #[gpui_kit::test]
    fn preview_follows_draft_font_and_theme(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let (workspace, mut cx) = open_editor_tab(cx, &dir);
        let page = page(&workspace, &mut cx);
        click(&mut cx, "settings-editor-theme");
        click(&mut cx, "settings-editor-option-nord");
        cx.update(|_, cx| page.update(cx, |page, cx| page.edit_editor(cx, |d| d.set_editor("fontSize", json!(18)))));
        cx.run_until_parked();
        let preview = cx.update(|_, cx| page.read(cx).editor_tab.as_ref().unwrap().preview.clone());
        let look = cx.update(|_, cx| preview.read(cx).look().clone());
        assert_eq!(look.theme, EditorThemeId::Nord);
        assert_eq!(look.font_size, 18.);
        // The applied settings are untouched until Apply.
        let applied = cx.update(|_, cx| cx.global::<EditorSettingsView>().clone());
        assert_eq!(applied.theme(), "app");
        assert_eq!(applied.font_size(), 13.);
        assert!(cx.update(|_, cx| page.read(cx).has_changes(cx)));
        // The diagnostics switch shows the hint and the preview SQL with the syntax error.
        click(&mut cx, "settings-editor-sql-semantic-diagnostics");
        assert_eq!(cx.update(|_, cx| preview.read(cx).text(cx)), PREVIEW_SQL_WITH_SYNTAX_ERROR);
        assert_eq!(draft_value(&page, "sqlSemanticDiagnosticsMode", &mut cx), json!("enabled"));
    }

    #[gpui_kit::test]
    fn apply_reconfigures_open_editors(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let (workspace, mut cx) = open_editor_tab(cx, &dir);
        let page = page(&workspace, &mut cx);
        let editor = cx.update(|window, cx| cx.new(|cx| SqlEditor::new(window, cx)));
        cx.update(|_, cx| {
            page.update(cx, |page, cx| {
                page.edit_editor(cx, |d| {
                    d.set_editor("fontSize", json!(16));
                    d.set_editor("theme", json!("one-dark"));
                    d.set_editor("wordWrap", json!(true));
                });
            })
        });
        assert_eq!(cx.update(|_, cx| editor.read(cx).look().font_size), 13.);
        click(&mut cx, "settings-apply");
        settle(&page, &mut cx);
        let look = cx.update(|_, cx| editor.read(cx).look().clone());
        assert_eq!(look.font_size, 16.);
        assert_eq!(look.theme, EditorThemeId::OneDark);
        assert!(!cx.update(|_, cx| page.read(cx).has_changes(cx)));
        // Persisted: a restart reads the new values.
        let storage = cx.update(|_, cx| cx.global::<Services>().storage.clone());
        let reloaded = EditorSettingsView::load(&storage, services::runtime().unwrap());
        assert_eq!(reloaded.font_size(), 16.);
        assert_eq!(reloaded.theme(), "one-dark");
        assert!(reloaded.word_wrap());
    }

    /// `resetDefaultsForTab("editor")` resets exactly these keys, in this order.
    #[test]
    fn editor_reset_list_matches_dialog_source() {
        let src = dialog_source();
        let start = src.find("function resetDefaultsForTab(tab: SettingsCategory) {").unwrap();
        let body = &src[start..start + src[start..].find("} else if (tab === \"formatter\")").unwrap()];
        let keys: Vec<&str> = body
            .lines()
            .filter_map(|line| line.split("DEFAULT_EDITOR_SETTINGS.").nth(1))
            .map(|rest| rest.trim_end_matches([';', ')']))
            .collect();
        let ours: Vec<&str> = crate::settings::reset::EDITOR
            .iter()
            .map(|entry| match entry.target {
                crate::settings::reset::ResetTarget::Editor(key) => key,
                other => panic!("{other:?}"),
            })
            .collect();
        assert_eq!(keys, ours);
        for key in ["theme", "snippets", "shortcuts", "sqlFormatter", "customThemes"] {
            assert!(!keys.contains(&key), "{key} is not reset by the Editor tab");
        }
        // Reset puts the defaults in the draft and leaves the rest alone.
        let mut d = draft(
            json!({ "fontSize": 18, "theme": "nord", "sqlVariableSyntaxOverrides": { "mysql": { "named": false } } }),
        );
        d.reset_tab(SettingsCategory::Editor);
        assert_eq!(d.value("fontSize"), json!(13));
        assert_eq!(d.value("sqlVariableSyntaxOverrides"), json!({}));
        assert_eq!(d.value("theme"), json!("nord"));
        assert!(d.has_changes());
    }

    #[test]
    fn theme_select_uses_custom_ids() {
        let mut d = draft(json!({}));
        // A fresh install has no custom theme (`normalizeEditorSettings({})`).
        assert_eq!(d.value("customThemes"), json!([]));
        let theme = json!({ "id": "custom-1", "name": "Mine", "colors": {} });
        d.save_custom_themes(vec![theme.as_object().unwrap().clone()], "custom-1".into());
        assert_eq!(d.value("theme"), json!("custom"));
        assert_eq!(d.value("activeCustomThemeId"), json!("custom-1"));
        let view = d.view();
        assert_eq!(
            EditorThemeId::parse(&view.theme(), &view.active_custom_theme_id()),
            Some(EditorThemeId::Custom("custom-1".into()))
        );
        // `customThemeColors` follows the active theme on Apply.
        let target = applied(&d);
        assert_eq!(target.raw()["customThemeColors"]["keyword"], CustomThemeColors::defaults().0["keyword"]);
    }

    #[test]
    fn shortcut_display_matches_vue() {
        assert_eq!(format_shortcut_display("Mod+Enter", true), "⌘ ↵");
        assert_eq!(format_shortcut_display("Mod+Enter", false), "Ctrl + ↵");
        assert_eq!(format_shortcut_display("Shift+Mod+F", false), "Ctrl + Shift + F");
        assert_eq!(format_shortcut_display("", false), "—");
        assert_eq!(format_shortcut_display("Mod+K Mod+S", true), "⌘ K, ⌘ S");
    }

    #[test]
    fn external_max_mb_clamps_like_the_input() {
        assert_eq!(clamp_external_sql_editor_max_mb(0.), 1.);
        assert_eq!(clamp_external_sql_editor_max_mb(12.4), 12.);
        assert_eq!(js_number_text(""), Some(0.));
        assert_eq!(js_number_text("abc"), None);
        assert_eq!(draft(json!({ "externalSqlEditorMaxMb": "9000" })).value("externalSqlEditorMaxMb"), json!(4096));
        assert_eq!(draft(json!({ "externalSqlEditorMaxMb": "x" })).value("externalSqlEditorMaxMb"), json!(64));
        assert_eq!(draft(json!({ "regexMaxMatchCount": 50 })).value("regexMaxMatchCount"), json!(1000));
        assert_eq!(draft(json!({ "regexMaxMatchCount": 250.4 })).value("regexMaxMatchCount"), json!(250));
    }
}
