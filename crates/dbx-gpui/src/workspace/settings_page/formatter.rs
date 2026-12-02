//! The SQL Formatter tab: `EditorSettingsDialog.vue:5767-5843` (the "Editor shortcuts" box, then
//! `<SqlFormatterSettingsPanel>`, `components/editor/SqlFormatterSettingsPanel.vue`, 746 lines).
//!
//! - The shortcut box lists the 22 `formatterEditorShortcutIds` (`SD:1518-1541`) with Task 2's
//!   recorder row on the shared shortcuts draft (Ruling R11): editing a shortcut here is editing
//!   it on the Shortcuts tab.
//! - The panel edits the draft's `sqlFormatter` object. Import / Export / Restore defaults sit
//!   above the Form and JSON mode tabs.
//! - Everything that parses, validates or serialises a config goes through the formatter engine
//!   ([`crate::sql_format`]), so the error texts are `parseSqlFormatterConfig`'s. Replies arrive
//!   asynchronously; a reply for an older request is dropped (`parse_generation`).
//! - Invalid JSON in JSON mode sets [`ApplyBlocker::InvalidFormatterConfig`] (`validityChange`,
//!   `hasBlockingFormatterConfig`, `SD:1561`); the draft framework counts it only while this
//!   tab is active.
//!
//! The JSON editor is a plain multi-line text area, which is the panel's own fallback markup
//! (`SqlFormatterSettingsPanel.vue:728-734`): CodeMirror's JSON highlighting and line numbers need
//! a JSON grammar that GPUI does not ship (a row in `docs/gpui/parity-gaps.md`).

use std::path::{Path, PathBuf};
use std::time::Duration;

use crate::workspace::metrics::ds;
use gpui_kit::component::input::{InputEvent, Textarea, TextareaState};
use gpui_kit::component::{h_flex, v_flex};
use gpui_kit::{ClipboardItem, Entity, Subscription};
use serde_json::{Map, Value};

use super::form::RowHelp;
use super::*;
use crate::settings::draft::{json_same, ApplyBlocker};
use crate::shortcuts::conflicting_ids;
use crate::shortcuts::registry::definition;
use crate::sql_format::config::{
    SqlCase, SqlFormatterSettings, EXPRESSION_WIDTH_VALUES, LINES_BETWEEN_QUERIES_VALUES, TAB_WIDTH_VALUES,
};
use crate::sql_format::SqlFormatEngine;
use crate::workspace::title_bar::Toast;

/// Tailwind `md` (768 px viewport): the form grids switch from one column to their columns.
const MD_BREAKPOINT: f32 = 768.;

/// `formatterEditorShortcutIds` (`SD:1518-1541`).
pub const FORMATTER_EDITOR_SHORTCUT_IDS: [&str; 22] = [
    "formatSql",
    "toggleLineComment",
    "find",
    "replace",
    "saveSql",
    "acceptCompletion",
    "triggerCompletion",
    "indentMore",
    "indentLess",
    "insertLineBelow",
    "duplicateLine",
    "deleteLine",
    "moveLineUp",
    "moveLineDown",
    "copyLineUp",
    "copyLineDown",
    "undo",
    "redo",
    "selectAll",
    "uppercaseSelection",
    "lowercaseSelection",
    "toggleFold",
];

/// The file the Export button proposes (`exportConfig`).
pub const EXPORT_FILE_NAME: &str = "dbx-sql-formatter.json";

/// `toast(t("settings.sqlFormatterImportSuccess"))` and the copy toasts use `useToast`'s default.
const TOAST_MS: u64 = 2_000;

/// `activeMode`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FormatterMode {
    Form,
    Json,
}

/// What a finished parse is for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Intent {
    /// `validateJsonDraft`: message and validity only.
    Validate,
    /// `syncJsonDraft`: typing in the JSON text; a valid config becomes the settings.
    Sync,
    /// `applyJsonDraft`.
    Apply,
    /// `formatJsonDraft`.
    Format,
    /// `onImportFile`.
    Import,
}

/// The tab's own state (created when the tab first renders).
pub struct FormatterTab {
    pub mode: FormatterMode,
    json: Entity<TextareaState>,
    param_types: Entity<TextareaState>,
    /// `jsonValidationMessage`.
    pub json_message: String,
    /// `importError`.
    pub import_error: String,
    /// `advancedConfigError`.
    pub advanced_error: String,
    /// `focusedAdvancedOption === "paramTypes"`.
    param_focused: bool,
    /// The model the JSON text was last written from (or last accepted as): the model watch.
    text_model: Option<Value>,
    /// Newest parse request; older replies are dropped.
    parse_generation: u64,
    /// Newest text write; older serialise replies are dropped.
    text_generation: u64,
    _subscriptions: Vec<Subscription>,
}

impl FormatterTab {
    fn new(window: &mut Window, cx: &mut Context<SettingsPage>) -> Self {
        let json = cx.new(|cx| TextareaState::new(window, cx));
        let param_types = cx.new(|cx| TextareaState::new(window, cx));
        let subscriptions = vec![
            cx.subscribe_in(&json, window, |this, state, event: &InputEvent, window, cx| {
                if matches!(event, InputEvent::Change) {
                    let text = state.read(cx).value().to_string();
                    this.run_parse(text, Intent::Sync, window, cx);
                }
            }),
            cx.subscribe_in(&param_types, window, |this, _, event: &InputEvent, window, cx| match event {
                InputEvent::Focus => {
                    if let Some(tab) = this.formatter_tab.as_mut() {
                        tab.param_focused = true;
                    }
                }
                InputEvent::Blur => {
                    if let Some(tab) = this.formatter_tab.as_mut() {
                        tab.param_focused = false;
                    }
                    this.apply_advanced(window, cx);
                }
                _ => {}
            }),
        ];
        FormatterTab {
            mode: FormatterMode::Form,
            json,
            param_types,
            json_message: String::new(),
            import_error: String::new(),
            advanced_error: String::new(),
            param_focused: false,
            text_model: None,
            parse_generation: 0,
            text_generation: 0,
            _subscriptions: subscriptions,
        }
    }

    pub fn json_text(&self, cx: &App) -> String {
        self.json.read(cx).value().to_string()
    }

    pub fn param_types_text(&self, cx: &App) -> String {
        self.param_types.read(cx).value().to_string()
    }
}

// ------------------------------------------------------------------ pure helpers

/// The settings object of a draft value: unknown keys (legacy config keys) are dropped and a value
/// that does not fit falls back to the defaults, as `normalizeSqlFormatterSettings` would.
pub fn settings_of(model: &Value) -> SqlFormatterSettings {
    let defaults = SqlFormatterSettings::default().to_value();
    let known: Map<String, Value> = match (model, &defaults) {
        (Value::Object(map), Value::Object(default)) => {
            map.iter().filter(|(key, _)| default.contains_key(*key)).map(|(k, v)| (k.clone(), v.clone())).collect()
        }
        _ => Map::new(),
    };
    SqlFormatterSettings::from_normalized(&Value::Object(known)).unwrap_or_default()
}

/// `stringifyAdvancedOption`: `JSON.stringify(paramTypes, null, 2)` (`null` when unset).
pub fn param_types_text(settings: &SqlFormatterSettings) -> String {
    match &settings.param_types {
        Some(value) => serde_json::to_string_pretty(value).unwrap_or_else(|_| "null".into()),
        None => "null".into(),
    }
}

/// The key of an option's label (`sqlFormatterOptionLabelKeys`, `SFPanel:100-116`).
pub fn option_label_key(option: &str) -> Option<&'static str> {
    Some(match option {
        "keywordCase" => "settings.sqlFormatterKeywordCase",
        "dataTypeCase" => "settings.sqlFormatterDataTypeCase",
        "functionCase" => "settings.sqlFormatterFunctionCase",
        "identifierCase" => "settings.sqlFormatterIdentifierCase",
        "indentStyle" => "settings.sqlFormatterIndentStyle",
        "useTabs" => "settings.sqlFormatterIndent",
        "tabWidth" => "settings.sqlFormatterTabWidth",
        "logicalOperatorNewline" => "settings.sqlFormatterLogicalOperatorNewline",
        "fromClauseLayout" => "settings.sqlFormatterFromClauseLayout",
        "expressionWidth" => "settings.sqlFormatterExpressionWidth",
        "linesBetweenQueries" => "settings.sqlFormatterLinesBetweenQueries",
        "preserveEmptyLines" => "settings.sqlFormatterPreserveEmptyLines",
        "denseOperators" => "settings.sqlFormatterDenseOperators",
        "newlineBeforeSemicolon" => "settings.sqlFormatterNewlineBeforeSemicolon",
        "paramTypes" => "settings.sqlFormatterParamTypes",
        _ => return None,
    })
}

/// `localizeSqlFormatterConfigError` (`SFPanel:140-158`). `translate(key, args)` is the i18n lookup.
pub fn localize_config_error(message: &str, translate: &dyn Fn(&str, &[(&str, &str)]) -> String) -> String {
    let exact = match message {
        "Invalid JSON." => Some("settings.sqlFormatterConfigErrorInvalidJson"),
        "Config must be a JSON object." => Some("settings.sqlFormatterConfigErrorObject"),
        "Unsupported config version." => Some("settings.sqlFormatterConfigErrorVersion"),
        "Unsupported formatter." => Some("settings.sqlFormatterConfigErrorFormatter"),
        "Unsupported formatter option: params." => Some("settings.sqlFormatterConfigErrorUnsupportedParams"),
        "Config options must be a JSON object." => Some("settings.sqlFormatterConfigErrorOptionsObject"),
        _ => None,
    };
    if let Some(key) = exact {
        return translate(key, &[]);
    }
    if let Some(option) = message.strip_prefix("Unknown formatter option: ").and_then(|rest| rest.strip_suffix('.')) {
        if !option.is_empty() {
            return translate("settings.sqlFormatterConfigErrorUnknownOption", &[("option", option)]);
        }
    }
    if let Some(option) =
        message.strip_prefix("Invalid formatter option value: ").and_then(|rest| rest.strip_suffix('.'))
    {
        if let Some(label_key) = option_label_key(option) {
            let label = translate(label_key, &[]);
            return translate("settings.sqlFormatterConfigErrorInvalidOptionValue", &[("option", &label)]);
        }
    }
    translate("settings.sqlFormatterConfigErrorInvalidConfig", &[])
}

/// A one-option edit of the stored object: `updateOption(key, value)`.
pub fn with_option(model: &Value, key: &str, value: Value) -> Value {
    let mut object = match model {
        Value::Object(map) => map.clone(),
        _ => match SqlFormatterSettings::default().to_value() {
            Value::Object(map) => map,
            _ => Map::new(),
        },
    };
    object.insert(key.to_string(), value);
    Value::Object(object)
}

/// The `{version, formatter, options: {paramTypes}}` text `applyAdvancedJsonOption` parses.
pub fn param_types_probe(parsed: &Value) -> String {
    serde_json::json!({ "version": 1, "formatter": "sql-formatter", "options": { "paramTypes": parsed } }).to_string()
}

/// `applyAdvancedJsonOption`'s first step: empty text is `null`; invalid JSON is `None`.
pub fn parse_param_types_draft(text: &str) -> Option<Value> {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return Some(Value::Null);
    }
    serde_json::from_str(trimmed).ok()
}

fn case_label_key(case: SqlCase) -> &'static str {
    match case {
        SqlCase::Upper => "settings.sqlFormatterCaseUpper",
        SqlCase::Lower => "settings.sqlFormatterCaseLower",
        SqlCase::Preserve => "settings.sqlFormatterCasePreserve",
    }
}

/// The case options in the panel's order (upper, lower, preserve).
const CASE_OPTIONS: [SqlCase; 3] = [SqlCase::Upper, SqlCase::Lower, SqlCase::Preserve];

fn case_value(case: SqlCase) -> &'static str {
    match case {
        SqlCase::Upper => "upper",
        SqlCase::Lower => "lower",
        SqlCase::Preserve => "preserve",
    }
}

/// A local select value: the option key with its value, so one handler serves every select.
fn tagged(key: &str, value: Value) -> Value {
    Value::Array(vec![Value::String(key.to_string()), value])
}

/// `onCaseOption`, `onTabWidth`, ...: the chosen value of a formatter select.
fn pick_formatter_option(page: &mut SettingsPage, value: &Value, cx: &mut Context<SettingsPage>) {
    if let [Value::String(key), value] = value.as_array().map(Vec::as_slice).unwrap_or_default() {
        page.set_formatter_option(key, value.clone(), cx);
    }
}

// ------------------------------------------------------------------ the page

impl SettingsPage {
    pub(super) fn ensure_formatter_tab(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.ensure_shortcuts_tab(window, cx);
        if self.formatter_tab.is_none() {
            self.formatter_tab = Some(FormatterTab::new(window, cx));
        }
    }

    /// The draft's `sqlFormatter` (`props.modelValue`).
    pub fn formatter_model(&self) -> Value {
        self.draft.value("sqlFormatter")
    }

    /// `settings` (`normalizeSqlFormatterSettings(props.modelValue)`).
    pub fn formatter_settings(&self) -> SqlFormatterSettings {
        settings_of(&self.formatter_model())
    }

    pub fn formatter_mode(&self) -> FormatterMode {
        self.formatter_tab.as_ref().map_or(FormatterMode::Form, |tab| tab.mode)
    }

    fn translate_config_error(&self, message: &str, cx: &App) -> String {
        let translate = |key: &str, args: &[(&str, &str)]| -> String {
            if args.is_empty() {
                t(cx, key).to_string()
            } else {
                t_args(cx, key, args).to_string()
            }
        };
        localize_config_error(message, &translate)
    }

    // -------------------------------------------------------------- edits

    /// `updateSettings`: the settings become the draft value and both error lines clear.
    pub fn update_formatter_settings(&mut self, settings: &SqlFormatterSettings, cx: &mut Context<Self>) {
        if let Some(tab) = self.formatter_tab.as_mut() {
            tab.import_error.clear();
            tab.advanced_error.clear();
        }
        self.draft_mut(cx).set_editor("sqlFormatter", settings.to_value());
    }

    /// `updateOption(key, value)`.
    pub fn set_formatter_option(&mut self, key: &str, value: Value, cx: &mut Context<Self>) {
        if let Some(tab) = self.formatter_tab.as_mut() {
            tab.import_error.clear();
            tab.advanced_error.clear();
        }
        let next = with_option(&self.formatter_model(), key, value);
        self.draft_mut(cx).set_editor("sqlFormatter", next);
    }

    /// `restoreDefaults`: `updateSettings(DEFAULT_SQL_FORMATTER_SETTINGS)`.
    pub fn restore_formatter_defaults(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.update_formatter_settings(&SqlFormatterSettings::default(), cx);
        self.sync_formatter_inputs(window, cx);
    }

    /// `emitValidity`: only JSON mode can be invalid.
    fn set_formatter_valid(&mut self, valid: bool, cx: &mut Context<Self>) {
        let effective = self.formatter_mode() == FormatterMode::Json && !valid;
        self.draft_mut(cx).set_blocker(ApplyBlocker::InvalidFormatterConfig, effective);
    }

    fn set_json_message(&mut self, message: String, cx: &mut Context<Self>) {
        if let Some(tab) = self.formatter_tab.as_mut() {
            tab.json_message = message;
        }
        cx.notify();
    }

    /// Mode tabs (`activeMode` watch): entering JSON validates the text, first writing the model
    /// into it when the model moved on (the `props.modelValue` watch).
    pub fn set_formatter_mode(&mut self, mode: FormatterMode, window: &mut Window, cx: &mut Context<Self>) {
        let Some(tab) = self.formatter_tab.as_mut() else { return };
        if tab.mode == mode {
            return;
        }
        tab.mode = mode;
        if mode == FormatterMode::Json {
            self.refresh_json_text(window, cx);
        }
        cx.notify();
    }

    /// Writes the model into the JSON text when the text does not stand for it yet, then validates.
    fn refresh_json_text(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let model = self.formatter_model();
        let Some(tab) = self.formatter_tab.as_ref() else { return };
        let current = tab.text_model.as_ref().is_some_and(|text_model| json_same(text_model, &model));
        if current {
            let text = tab.json_text(cx);
            self.run_parse(text, Intent::Validate, window, cx);
        } else {
            self.write_json_text(model, true, window, cx);
        }
    }

    /// `setJsonDraftText(serializeSqlFormatterConfig(model))`, then (when `validate`) validates it.
    fn write_json_text(&mut self, model: Value, validate: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(tab) = self.formatter_tab.as_mut() else { return };
        tab.text_generation += 1;
        let generation = tab.text_generation;
        let reply = SqlFormatEngine::global().serialize_config(model.clone());
        cx.spawn_in(window, async move |this, cx| {
            let result = reply.await;
            let _ = this.update_in(cx, |this, window, cx| {
                let Some(tab) = this.formatter_tab.as_mut() else { return };
                if tab.text_generation != generation {
                    return;
                }
                let Ok(text) = result else { return };
                tab.text_model = Some(model);
                tab.json.update(cx, |state, cx| state.set_value(text.clone(), window, cx));
                if validate {
                    this.run_parse(text, Intent::Validate, window, cx);
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// `parseSqlFormatterConfig(text)` on the engine; the reply is applied by [`Self::finish_parse`].
    fn run_parse(&mut self, text: String, intent: Intent, window: &mut Window, cx: &mut Context<Self>) {
        let Some(tab) = self.formatter_tab.as_mut() else { return };
        tab.parse_generation += 1;
        let generation = tab.parse_generation;
        let reply = SqlFormatEngine::global().parse_config(text);
        cx.spawn_in(window, async move |this, cx| {
            let result = reply.await;
            let _ = this.update_in(cx, |this, window, cx| this.finish_parse(generation, intent, result, window, cx));
        })
        .detach();
    }

    fn finish_parse(
        &mut self,
        generation: u64,
        intent: Intent,
        result: Result<Result<SqlFormatterSettings, String>, crate::sql_format::FormatError>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.formatter_tab.as_ref().is_none_or(|tab| tab.parse_generation != generation) {
            return;
        }
        // An engine failure reads as an invalid config (`localizeSqlFormatterConfigError` default).
        let parsed = match result {
            Ok(parsed) => parsed,
            Err(error) => Err(error.to_string()),
        };
        match parsed {
            Ok(settings) => {
                self.set_json_message(String::new(), cx);
                match intent {
                    Intent::Validate => {}
                    Intent::Sync => {
                        self.update_formatter_settings(&settings, cx);
                        // The text stands for the model it just produced: no rewrite.
                        let model = self.formatter_model();
                        if let Some(tab) = self.formatter_tab.as_mut() {
                            tab.text_model = Some(model);
                        }
                    }
                    Intent::Apply => {
                        self.update_formatter_settings(&settings, cx);
                        self.write_json_text(settings.to_value(), false, window, cx);
                    }
                    Intent::Format => self.write_json_text(settings.to_value(), false, window, cx),
                    Intent::Import => {
                        self.update_formatter_settings(&settings, cx);
                        self.sync_formatter_inputs(window, cx);
                        Toast::show(t(cx, "settings.sqlFormatterImportSuccess"), Duration::from_millis(TOAST_MS), cx);
                    }
                }
                if intent != Intent::Import {
                    self.set_formatter_valid(true, cx);
                }
            }
            Err(message) => {
                let text = self.translate_config_error(&message, cx);
                if intent == Intent::Import {
                    if let Some(tab) = self.formatter_tab.as_mut() {
                        tab.import_error = text;
                    }
                } else {
                    self.set_json_message(text, cx);
                    self.set_formatter_valid(false, cx);
                }
            }
        }
        cx.notify();
    }

    /// After Reset Defaults, Apply or an outside change: the param types text and (in JSON mode)
    /// the JSON text follow the draft.
    pub(super) fn sync_formatter_inputs(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.formatter_tab.is_none() {
            return;
        }
        self.sync_param_types(window, cx);
        if self.formatter_mode() == FormatterMode::Json {
            self.refresh_json_text(window, cx);
        }
    }

    /// The `settings.paramTypes` watch: unless the textarea has the focus it shows the setting.
    fn sync_param_types(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let wanted = param_types_text(&self.formatter_settings());
        let Some(tab) = self.formatter_tab.as_ref() else { return };
        if tab.param_focused || tab.param_types_text(cx) == wanted {
            return;
        }
        tab.param_types.update(cx, |state, cx| state.set_value(wanted, window, cx));
    }

    /// `applyAdvancedJsonOption` (on blur).
    fn apply_advanced(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(tab) = self.formatter_tab.as_ref() else { return };
        let draft = tab.param_types_text(cx);
        let Some(parsed) = parse_param_types_draft(&draft) else {
            let message = self.translate_config_error("Invalid JSON.", cx);
            if let Some(tab) = self.formatter_tab.as_mut() {
                tab.advanced_error = message;
            }
            cx.notify();
            return;
        };
        let reply = SqlFormatEngine::global().parse_config(param_types_probe(&parsed));
        cx.spawn_in(window, async move |this, cx| {
            let result = reply.await;
            let _ = this.update_in(cx, |this, window, cx| {
                let outcome = match result {
                    Ok(outcome) => outcome,
                    Err(error) => Err(error.to_string()),
                };
                match outcome {
                    Ok(settings) => {
                        this.set_formatter_option(
                            "paramTypes",
                            serde_json::to_value(&settings.param_types).unwrap_or(Value::Null),
                            cx,
                        );
                        let text = param_types_text(&settings);
                        if let Some(tab) = this.formatter_tab.as_ref() {
                            tab.param_types.update(cx, |state, cx| state.set_value(text, window, cx));
                        }
                    }
                    Err(message) => {
                        let text = this.translate_config_error(&message, cx);
                        if let Some(tab) = this.formatter_tab.as_mut() {
                            tab.advanced_error = text;
                        }
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    // -------------------------------------------------------------- import, export, copy

    /// `importConfig`: the file chooser, then [`Self::import_from_path`].
    pub fn import_formatter_config(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(tab) = self.formatter_tab.as_mut() {
            tab.import_error.clear();
        }
        let receiver = cx.prompt_for_paths(gpui_kit::PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: None,
        });
        cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(Some(paths))) = receiver.await else { return };
            let Some(path) = paths.into_iter().next() else { return };
            let _ = this.update_in(cx, |this, window, cx| this.import_from_path(path, window, cx));
        })
        .detach();
    }

    /// `onImportFile`: reads the file off the UI thread and parses it; an unreadable file shows its
    /// error in `importError`.
    pub fn import_from_path(&mut self, path: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        let read = cx.background_spawn(async move { std::fs::read_to_string(path) });
        cx.spawn_in(window, async move |this, cx| {
            let result = read.await;
            let _ = this.update_in(cx, |this, window, cx| match result {
                Ok(text) => this.run_parse(text, Intent::Import, window, cx),
                Err(error) => {
                    if let Some(tab) = this.formatter_tab.as_mut() {
                        tab.import_error = error.to_string();
                    }
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// `exportConfig`: the save panel, then [`Self::export_to_path`].
    pub fn export_formatter_config(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let directory = dirs::document_dir().or_else(dirs::home_dir).unwrap_or_else(|| PathBuf::from("."));
        let receiver = cx.prompt_for_new_path(&directory, Some(EXPORT_FILE_NAME));
        cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(Some(path))) = receiver.await else { return };
            let _ = this.update_in(cx, |this, _, cx| this.export_to_path(path, cx));
        })
        .detach();
    }

    /// Writes `serializeSqlFormatterConfig(settings)` to `path`; a failure shows in `importError`'s line.
    pub fn export_to_path(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        let reply = SqlFormatEngine::global().serialize_config(self.formatter_model());
        cx.spawn(async move |this, cx| {
            let outcome = match reply.await {
                Ok(text) => {
                    let target: PathBuf = path;
                    cx.background_spawn(async move { write_text(&target, &text) }).await
                }
                Err(error) => Err(error.to_string()),
            };
            let _ = this.update(cx, |this, cx| {
                if let (Err(message), Some(tab)) = (outcome, this.formatter_tab.as_mut()) {
                    tab.import_error = message;
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// `copyJsonDraft`.
    pub fn copy_formatter_json(&mut self, cx: &mut Context<Self>) {
        let Some(tab) = self.formatter_tab.as_ref() else { return };
        let text = tab.json_text(cx);
        cx.write_to_clipboard(ClipboardItem::new_string(text));
        Toast::show(t(cx, "settings.sqlFormatterCopyJsonSuccess"), Duration::from_millis(TOAST_MS), cx);
    }

    /// `applyJsonDraft` / `formatJsonDraft`.
    fn json_action(&mut self, intent: Intent, window: &mut Window, cx: &mut Context<Self>) {
        let Some(tab) = self.formatter_tab.as_ref() else { return };
        let text = tab.json_text(cx);
        self.run_parse(text, intent, window, cx);
    }

    // -------------------------------------------------------------- render

    pub(super) fn render_formatter(
        &mut self,
        window: &mut Window,
        theme: &DbxTheme,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        self.sync_param_types(window, cx);
        super::shortcuts::refresh_shortcut_blocker(&mut self.draft);
        let wide = window.viewport_size().width >= super::super::metrics::ds_px(MD_BREAKPOINT, window);
        let shortcuts = self.render_formatter_shortcuts(theme, cx);
        let panel = self.render_formatter_panel(wide, theme, cx);
        Self::form_section("settings-formatter").child(shortcuts).child(panel)
    }

    /// `space-y-3 rounded-md border border-border/70 bg-muted/10 p-3` with the 22 rows.
    fn render_formatter_shortcuts(&mut self, theme: &DbxTheme, cx: &mut Context<Self>) -> Stateful<Div> {
        let platform = self.platform();
        let shortcuts = self.draft_shortcuts();
        let conflicts = conflicting_ids(&shortcuts, platform);
        let editing = self.shortcuts_tab.as_ref().and_then(|tab| tab.editing);
        let mut list = v_flex()
            .id("settings-formatter-shortcuts-list")
            .debug_selector(|| "settings-formatter-shortcuts-list".into())
            .overflow_hidden()
            .rounded(theme.radius_md)
            .border_1()
            .border_color(with_opacity(theme.border, 0.7))
            .bg(theme.background);
        let ids: Vec<&'static str> =
            FORMATTER_EDITOR_SHORTCUT_IDS.iter().copied().filter(|id| definition(id).is_some()).collect();
        for (index, id) in ids.into_iter().enumerate() {
            let value = shortcuts.get(id).and_then(Value::as_str).unwrap_or("").to_string();
            let row = self.render_shortcut_row(
                id,
                &value,
                index == 0,
                editing == Some(id),
                conflicts.contains(&id),
                false,
                theme,
                cx,
            );
            list = list.child(row);
        }
        v_flex()
            .id("settings-formatter-shortcuts")
            .debug_selector(|| "settings-formatter-shortcuts".into())
            .gap_3()
            .rounded(theme.radius_md)
            .border_1()
            .border_color(with_opacity(theme.border, 0.7))
            .bg(with_opacity(theme.muted, 0.1))
            .p_3()
            .child(
                div()
                    .text_size(ds(14.))
                    .font_weight(FontWeight::MEDIUM)
                    .child(t(cx, "settings.sqlFormatterEditorShortcuts")),
            )
            .child(list)
    }

    fn render_formatter_panel(&mut self, wide: bool, theme: &DbxTheme, cx: &mut Context<Self>) -> Stateful<Div> {
        let (mode, import_error) = self
            .formatter_tab
            .as_ref()
            .map_or((FormatterMode::Form, String::new()), |tab| (tab.mode, tab.import_error.clone()));
        let toolbar = h_flex()
            .flex_wrap()
            .items_center()
            .gap_2()
            .child(
                formatter_button(
                    "settings-formatter-import",
                    IconName::Download,
                    t(cx, "settings.sqlFormatterImport"),
                    theme,
                )
                .on_click(cx.listener(|this, _, window, cx| this.import_formatter_config(window, cx))),
            )
            .child(
                formatter_button(
                    "settings-formatter-export",
                    IconName::Upload,
                    t(cx, "settings.sqlFormatterExport"),
                    theme,
                )
                .on_click(cx.listener(|this, _, window, cx| this.export_formatter_config(window, cx))),
            )
            .child(
                formatter_button(
                    "settings-formatter-restore",
                    IconName::RotateCcw,
                    t(cx, "settings.sqlFormatterRestoreDefaults"),
                    theme,
                )
                .on_click(cx.listener(|this, _, window, cx| this.restore_formatter_defaults(window, cx))),
            );
        let mode_tab = |id: &'static str, label_key: &'static str, target: FormatterMode, cx: &mut Context<Self>| {
            let active = mode == target;
            div()
                .id(id)
                .debug_selector(move || id.into())
                .flex_1()
                .h(ds(28.))
                .flex()
                .items_center()
                .justify_center()
                .rounded(theme.radius_md)
                .text_size(ds(14.))
                .font_weight(FontWeight::MEDIUM)
                .when(active, |tab| tab.bg(theme.background).text_color(theme.foreground))
                .when(!active, |tab| tab.text_color(theme.muted_foreground))
                .on_click(cx.listener(move |this, _, window, cx| this.set_formatter_mode(target, window, cx)))
                .child(t(cx, label_key))
        };
        let tabs = h_flex()
            .w_full()
            .p(ds(3.))
            .rounded(theme.radius_lg)
            .bg(theme.muted)
            .child(mode_tab("settings-formatter-mode-form", "settings.sqlFormatterFormMode", FormatterMode::Form, cx))
            .child(mode_tab("settings-formatter-mode-json", "settings.sqlFormatterJsonMode", FormatterMode::Json, cx));
        let body = match mode {
            FormatterMode::Form => self.render_formatter_form(wide, theme, cx),
            FormatterMode::Json => self.render_formatter_json(theme, cx),
        };
        v_flex()
            .id("settings-formatter-panel")
            .debug_selector(|| "settings-formatter-panel".into())
            .gap_4()
            .child(toolbar)
            .children(
                (!import_error.is_empty()).then(|| error_box("settings-formatter-import-error", import_error, theme)),
            )
            .child(v_flex().gap_2().child(tabs).child(body))
    }

    /// `TabsContent value="form"` (`SFPanel:511-707`).
    fn render_formatter_form(&mut self, wide: bool, theme: &DbxTheme, cx: &mut Context<Self>) -> Stateful<Div> {
        let settings = self.formatter_settings();
        let case_select = |this: &mut Self,
                           id: &'static str,
                           label_key: &'static str,
                           key: &'static str,
                           current: SqlCase,
                           cx: &mut Context<Self>| {
            let options = CASE_OPTIONS
                .iter()
                .map(|case| (tagged(key, Value::from(case_value(*case))), t(cx, case_label_key(*case))))
                .collect();
            let select = this.form_local_select(
                id,
                tagged(key, Value::from(case_value(current))),
                options,
                None,
                pick_formatter_option,
                theme,
                cx,
            );
            form_field_block(t(cx, label_key), select)
        };
        let keyword = case_select(
            self,
            "settings-formatter-keyword-case",
            "settings.sqlFormatterKeywordCase",
            "keywordCase",
            settings.keyword_case,
            cx,
        );
        let function = case_select(
            self,
            "settings-formatter-function-case",
            "settings.sqlFormatterFunctionCase",
            "functionCase",
            settings.function_case,
            cx,
        );
        let data_type = case_select(
            self,
            "settings-formatter-data-type-case",
            "settings.sqlFormatterDataTypeCase",
            "dataTypeCase",
            settings.data_type_case,
            cx,
        );
        let identifier = case_select(
            self,
            "settings-formatter-identifier-case",
            "settings.sqlFormatterIdentifierCase",
            "identifierCase",
            settings.identifier_case,
            cx,
        );

        // Indent: Spaces / Tabs buttons.
        let indent_button = |id: &'static str, label_key: &'static str, tabs: bool, cx: &mut Context<Self>| {
            let selected = settings.use_tabs == tabs;
            choice_chrome(
                h_flex()
                    .id(id)
                    .debug_selector(move || id.into())
                    .h(ds(32.))
                    .px_3()
                    .justify_center()
                    .rounded(theme.radius_md)
                    .border_1()
                    .text_size(ds(14.))
                    .font_weight(FontWeight::MEDIUM),
                selected,
                true,
                theme,
            )
            .on_click(cx.listener(move |this, _, _, cx| this.set_formatter_option("useTabs", Value::Bool(tabs), cx)))
            .child(t(cx, label_key))
        };
        let indent = form_field_block(
            t(cx, "settings.sqlFormatterIndent"),
            h_flex()
                .gap_2()
                .child(div().flex_1().child(indent_button(
                    "settings-formatter-indent-spaces",
                    "settings.sqlFormatterIndentSpaces",
                    false,
                    cx,
                )))
                .child(div().flex_1().child(indent_button(
                    "settings-formatter-indent-tabs",
                    "settings.sqlFormatterIndentTabs",
                    true,
                    cx,
                ))),
        );
        let number_select = |this: &mut Self,
                             id: &'static str,
                             label_key: &'static str,
                             key: &'static str,
                             values: Vec<i64>,
                             current: i64,
                             cx: &mut Context<Self>| {
            let options =
                values.iter().map(|n| (tagged(key, Value::from(*n)), SharedString::from(n.to_string()))).collect();
            let select = this.form_local_select(
                id,
                tagged(key, Value::from(current)),
                options,
                None,
                pick_formatter_option,
                theme,
                cx,
            );
            form_field_block(t(cx, label_key), select)
        };
        let tab_width = number_select(
            self,
            "settings-formatter-tab-width",
            "settings.sqlFormatterTabWidth",
            "tabWidth",
            TAB_WIDTH_VALUES.iter().map(|n| i64::from(*n)).collect(),
            i64::from(settings.tab_width),
            cx,
        );
        let style_options = crate::sql_format::config::IndentStyle::ALL
            .iter()
            .map(|style| {
                let (value, label_key) = match style {
                    crate::sql_format::config::IndentStyle::Standard => {
                        ("standard", "settings.sqlFormatterIndentStyleStandard")
                    }
                    crate::sql_format::config::IndentStyle::TabularLeft => {
                        ("tabularLeft", "settings.sqlFormatterIndentStyleTabularLeft")
                    }
                    crate::sql_format::config::IndentStyle::TabularRight => {
                        ("tabularRight", "settings.sqlFormatterIndentStyleTabularRight")
                    }
                };
                (tagged("indentStyle", Value::from(value)), t(cx, label_key))
            })
            .collect();
        let style_value = serde_json::to_value(settings.indent_style).unwrap_or(Value::Null);
        let style_select = self.form_local_select(
            "settings-formatter-indent-style",
            tagged("indentStyle", style_value),
            style_options,
            None,
            pick_formatter_option,
            theme,
            cx,
        );
        let indent_style = form_field_block(t(cx, "settings.sqlFormatterIndentStyle"), style_select);

        let logical_options = crate::sql_format::config::LogicalOperatorNewline::ALL
            .iter()
            .map(|option| {
                let (value, label_key) = match option {
                    crate::sql_format::config::LogicalOperatorNewline::Before => {
                        ("before", "settings.sqlFormatterLogicalBefore")
                    }
                    crate::sql_format::config::LogicalOperatorNewline::After => {
                        ("after", "settings.sqlFormatterLogicalAfter")
                    }
                    crate::sql_format::config::LogicalOperatorNewline::None => {
                        ("none", "settings.sqlFormatterLogicalSameLine")
                    }
                };
                (tagged("logicalOperatorNewline", Value::from(value)), t(cx, label_key))
            })
            .collect();
        let logical_value = serde_json::to_value(settings.logical_operator_newline).unwrap_or(Value::Null);
        let logical_select = self.form_local_select(
            "settings-formatter-logical-operator-newline",
            tagged("logicalOperatorNewline", logical_value),
            logical_options,
            None,
            pick_formatter_option,
            theme,
            cx,
        );
        let logical = form_field_block(t(cx, "settings.sqlFormatterLogicalOperatorNewline"), logical_select);

        let from_options = crate::sql_format::config::FromClauseLayout::ALL
            .iter()
            .map(|option| {
                let (value, label_key) = match option {
                    crate::sql_format::config::FromClauseLayout::NewLine => {
                        ("newLine", "settings.sqlFormatterFromNewLine")
                    }
                    crate::sql_format::config::FromClauseLayout::SameLine => {
                        ("sameLine", "settings.sqlFormatterFromSameLine")
                    }
                };
                (tagged("fromClauseLayout", Value::from(value)), t(cx, label_key))
            })
            .collect();
        let from_value = serde_json::to_value(settings.from_clause_layout).unwrap_or(Value::Null);
        let from_select = self.form_local_select(
            "settings-formatter-from-clause-layout",
            tagged("fromClauseLayout", from_value),
            from_options,
            None,
            pick_formatter_option,
            theme,
            cx,
        );
        let from_layout = form_field_block(t(cx, "settings.sqlFormatterFromClauseLayout"), from_select);
        let expression_width = number_select(
            self,
            "settings-formatter-expression-width",
            "settings.sqlFormatterExpressionWidth",
            "expressionWidth",
            EXPRESSION_WIDTH_VALUES.iter().map(|n| i64::from(*n)).collect(),
            i64::from(settings.expression_width),
            cx,
        );
        let lines_between = number_select(
            self,
            "settings-formatter-lines-between-queries",
            "settings.sqlFormatterLinesBetweenQueries",
            "linesBetweenQueries",
            LINES_BETWEEN_QUERIES_VALUES.iter().map(|n| i64::from(*n)).collect(),
            i64::from(settings.lines_between_queries),
            cx,
        );

        let switch_row =
            |id: &'static str, label_key: &'static str, key: &'static str, checked: bool, cx: &mut Context<Self>| {
                let control = div()
                    .id(id)
                    .debug_selector(move || id.into())
                    .flex_shrink_0()
                    .on_click(
                        cx.listener(move |this, _, _, cx| this.set_formatter_option(key, Value::Bool(!checked), cx)),
                    )
                    .child(super::appearance::switch(checked, theme));
                super::form::form_row(id, t(cx, label_key), RowHelp::None, control, theme)
            };
        let preserve = switch_row(
            "settings-formatter-preserve-empty-lines",
            "settings.sqlFormatterPreserveEmptyLines",
            "preserveEmptyLines",
            settings.preserve_empty_lines,
            cx,
        );
        let dense = switch_row(
            "settings-formatter-dense-operators",
            "settings.sqlFormatterDenseOperators",
            "denseOperators",
            settings.dense_operators,
            cx,
        );
        let semicolon = switch_row(
            "settings-formatter-newline-before-semicolon",
            "settings.sqlFormatterNewlineBeforeSemicolon",
            "newlineBeforeSemicolon",
            settings.newline_before_semicolon,
            cx,
        );

        let (param_state, advanced_error) = match self.formatter_tab.as_ref() {
            Some(tab) => (Some(tab.param_types.clone()), tab.advanced_error.clone()),
            None => (None, String::new()),
        };
        let advanced = v_flex()
            .gap_3()
            .rounded(theme.radius_md)
            .border_1()
            .border_color(with_opacity(theme.border, 0.7))
            .bg(with_opacity(theme.muted, 0.1))
            .p_3()
            .child(
                div()
                    .text_size(ds(14.))
                    .font_weight(FontWeight::MEDIUM)
                    .child(t(cx, "settings.sqlFormatterAdvancedOptions")),
            )
            .child(form_field_block(
                t(cx, "settings.sqlFormatterParamTypes"),
                div()
                    .id("settings-formatter-param-types")
                    .debug_selector(|| "settings-formatter-param-types".into())
                    .w_full()
                    .children(
                        param_state
                            .map(|state| Textarea::new(&state).h(ds(112.)).text_size(ds(12.)).font_family("Menlo")),
                    ),
            ))
            .children(
                (!advanced_error.is_empty())
                    .then(|| error_box("settings-formatter-advanced-error", advanced_error, theme)),
            );

        v_flex()
            .id("settings-formatter-form")
            .debug_selector(|| "settings-formatter-form".into())
            .gap_4()
            .pt_2()
            .child(grid(vec![keyword, function, data_type, identifier], wide, None))
            .child(grid(vec![indent, tab_width, indent_style], wide, Some(vec![None, Some(160.), Some(192.)])))
            .child(grid(vec![logical, from_layout, expression_width, lines_between], wide, None))
            .child(grid_two(vec![preserve, dense, semicolon], wide))
            .child(advanced)
    }

    /// `TabsContent value="json"` (`SFPanel:709-743`).
    fn render_formatter_json(&mut self, theme: &DbxTheme, cx: &mut Context<Self>) -> Stateful<Div> {
        let (json, message) = match self.formatter_tab.as_ref() {
            Some(tab) => (Some(tab.json.clone()), tab.json_message.clone()),
            None => (None, String::new()),
        };
        let apply_enabled = message.is_empty();
        let apply = formatter_button(
            "settings-formatter-json-apply",
            IconName::Save,
            t(cx, "settings.sqlFormatterShortcutApply"),
            theme,
        )
        .when(!apply_enabled, |button| button.opacity(0.5))
        .when(apply_enabled, |button| {
            button.on_click(cx.listener(|this, _, window, cx| this.json_action(Intent::Apply, window, cx)))
        });
        let buttons = h_flex()
            .flex_wrap()
            .items_center()
            .gap_2()
            .child(
                formatter_button(
                    "settings-formatter-json-format",
                    IconName::WandSparkles,
                    t(cx, "settings.sqlFormatterShortcutFormatJson"),
                    theme,
                )
                .on_click(cx.listener(|this, _, window, cx| this.json_action(Intent::Format, window, cx))),
            )
            .child(
                formatter_button(
                    "settings-formatter-json-copy",
                    IconName::Copy,
                    t(cx, "settings.sqlFormatterCopyJson"),
                    theme,
                )
                .on_click(cx.listener(|this, _, _, cx| this.copy_formatter_json(cx))),
            )
            .child(apply);
        v_flex()
            .id("settings-formatter-json")
            .debug_selector(|| "settings-formatter-json".into())
            .gap_3()
            .pt_2()
            .child(buttons)
            .child(
                div()
                    .id("settings-formatter-json-text")
                    .debug_selector(|| "settings-formatter-json-text".into())
                    .w_full()
                    .min_h(ds(320.))
                    .children(
                        json.map(|state| Textarea::new(&state).h(ds(320.)).text_size(ds(12.)).font_family("Menlo")),
                    ),
            )
            .children((!message.is_empty()).then(|| error_box("settings-formatter-json-message", message, theme)))
    }
}

/// Writes `text` to `path` (the Export button).
fn write_text(path: &Path, text: &str) -> Result<(), String> {
    std::fs::write(path, text).map_err(|error| error.to_string())
}

/// `Button variant="outline" size="sm"` with a 16 px icon and `mr-2`.
fn formatter_button(id: &'static str, icon: IconName, text: SharedString, theme: &DbxTheme) -> Stateful<Div> {
    let (border, background, hover) = super::outline_colors(theme);
    h_flex()
        .id(id)
        .debug_selector(move || id.into())
        .flex_shrink_0()
        .h(ds(28.))
        .px(ds(10.))
        .gap(ds(8.))
        .justify_center()
        .rounded(theme.radius_md)
        .border_1()
        .border_color(border)
        .bg(background)
        .hover(move |style| style.bg(hover))
        .text_size(ds(12.8))
        .font_weight(FontWeight::MEDIUM)
        .text_color(theme.foreground)
        .child(svg().path(icon.path()).size(ds(16.)).text_color(theme.foreground))
        .child(text)
}

/// `space-y-2`: a `Label`, then the control.
fn form_field_block(title: SharedString, control: impl IntoElement) -> Div {
    v_flex().min_w_0().flex_1().gap_2().child(label(title)).child(control)
}

/// `rounded-md border border-destructive/40 bg-destructive/10 px-3 py-2 text-xs text-destructive`.
fn error_box(id: &'static str, text: String, theme: &DbxTheme) -> Stateful<Div> {
    div()
        .id(id)
        .debug_selector(move || id.into())
        .rounded(theme.radius_md)
        .border_1()
        .border_color(with_opacity(theme.destructive, 0.4))
        .bg(with_opacity(theme.destructive, 0.1))
        .px_3()
        .py_2()
        .text_size(ds(12.))
        .text_color(theme.destructive)
        .child(text)
}

/// `grid gap-4 md:grid-cols-N`: a row from `md` up (fixed widths where given), else a column.
fn grid(items: Vec<Div>, wide: bool, widths: Option<Vec<Option<f32>>>) -> Div {
    if !wide {
        return v_flex().gap_4().children(items);
    }
    let widths = widths.unwrap_or_default();
    h_flex().gap_4().items_start().children(items.into_iter().enumerate().map(|(index, item)| {
        match widths.get(index).copied().flatten() {
            Some(width) => item.flex_none().w(ds(width)),
            None => item,
        }
    }))
}

/// `grid gap-3 md:grid-cols-2`: the three switch rows, two per row.
fn grid_two(items: Vec<Div>, wide: bool) -> Div {
    if !wide {
        return v_flex().gap_3().children(items);
    }
    let mut rows = v_flex().gap_3();
    let mut iter = items.into_iter();
    while let Some(first) = iter.next() {
        let second = iter.next();
        rows = rows.child(
            h_flex()
                .gap_3()
                .child(div().flex_1().min_w_0().child(first))
                .child(div().flex_1().min_w_0().children(second)),
        );
    }
    rows
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::shortcuts::registry::definitions;
    use serde_json::json;

    fn translate(key: &str, args: &[(&str, &str)]) -> String {
        let mut out = key.to_string();
        for (name, value) in args {
            out.push_str(&format!("[{name}={value}]"));
        }
        out
    }

    #[test]
    fn shortcut_ids_are_the_22_vue_rows() {
        assert_eq!(FORMATTER_EDITOR_SHORTCUT_IDS.len(), 22);
        let source = std::fs::read_to_string(format!(
            "{}/../../apps/desktop/src/components/editor/EditorSettingsDialog.vue",
            env!("CARGO_MANIFEST_DIR")
        ))
        .unwrap();
        let start = source.find("const formatterEditorShortcutIds").expect("list");
        let block = &source[start..source[start..].find("];").map(|end| start + end).unwrap()];
        let vue: Vec<&str> = block.split('"').skip(1).step_by(2).collect();
        assert_eq!(vue, FORMATTER_EDITOR_SHORTCUT_IDS);
        let known: Vec<&str> = definitions().iter().map(|def| def.id).collect();
        for id in FORMATTER_EDITOR_SHORTCUT_IDS {
            assert!(known.contains(&id), "{id} is a registry shortcut");
        }
    }

    #[test]
    fn config_errors_are_localised_like_vue() {
        let cases = [
            ("Invalid JSON.", "settings.sqlFormatterConfigErrorInvalidJson"),
            ("Config must be a JSON object.", "settings.sqlFormatterConfigErrorObject"),
            ("Unsupported config version.", "settings.sqlFormatterConfigErrorVersion"),
            ("Unsupported formatter.", "settings.sqlFormatterConfigErrorFormatter"),
            ("Unsupported formatter option: params.", "settings.sqlFormatterConfigErrorUnsupportedParams"),
            ("Config options must be a JSON object.", "settings.sqlFormatterConfigErrorOptionsObject"),
            ("something else", "settings.sqlFormatterConfigErrorInvalidConfig"),
        ];
        for (message, key) in cases {
            assert_eq!(localize_config_error(message, &translate), key, "{message}");
        }
        assert_eq!(
            localize_config_error("Unknown formatter option: bogus.", &translate),
            "settings.sqlFormatterConfigErrorUnknownOption[option=bogus]"
        );
        assert_eq!(
            localize_config_error("Invalid formatter option value: tabWidth.", &translate),
            "settings.sqlFormatterConfigErrorInvalidOptionValue[option=settings.sqlFormatterTabWidth]"
        );
        // An invalid value of an unlabelled option is the generic text.
        assert_eq!(
            localize_config_error("Invalid formatter option value: nope.", &translate),
            "settings.sqlFormatterConfigErrorInvalidConfig"
        );
    }

    #[test]
    fn every_error_text_has_a_locale_entry() {
        let en: Value = serde_json::from_str(
            &std::fs::read_to_string(format!("{}/locales/en.json", env!("CARGO_MANIFEST_DIR"))).unwrap(),
        )
        .unwrap();
        for key in [
            "settings.sqlFormatterConfigErrorInvalidJson",
            "settings.sqlFormatterConfigErrorObject",
            "settings.sqlFormatterConfigErrorVersion",
            "settings.sqlFormatterConfigErrorFormatter",
            "settings.sqlFormatterConfigErrorUnsupportedParams",
            "settings.sqlFormatterConfigErrorOptionsObject",
            "settings.sqlFormatterConfigErrorUnknownOption",
            "settings.sqlFormatterConfigErrorInvalidOptionValue",
            "settings.sqlFormatterConfigErrorInvalidConfig",
        ] {
            assert!(en.get(key).is_some(), "{key}");
        }
    }

    #[test]
    fn option_edits_keep_the_other_keys() {
        let model = SqlFormatterSettings::default().to_value();
        let next = with_option(&model, "tabWidth", json!(4));
        assert_eq!(next["tabWidth"], 4);
        assert_eq!(next["keywordCase"], model["keywordCase"]);
        let settings = settings_of(&next);
        assert_eq!(settings.tab_width, 4);
        // Unknown (legacy) keys are dropped; garbage falls back to the defaults.
        let legacy = with_option(&model, "legacyKey", json!(true));
        assert_eq!(settings_of(&legacy), SqlFormatterSettings::default());
        assert_eq!(settings_of(&json!("nope")), SqlFormatterSettings::default());
    }

    #[test]
    fn param_types_draft_follows_vue() {
        assert_eq!(parse_param_types_draft("  "), Some(Value::Null));
        assert_eq!(parse_param_types_draft("{\"named\": [\"x\"]}"), Some(json!({ "named": ["x"] })));
        assert_eq!(parse_param_types_draft("{oops"), None);
        assert_eq!(param_types_text(&SqlFormatterSettings::default()), "null");
        let probe: Value = serde_json::from_str(&param_types_probe(&json!(null))).unwrap();
        assert_eq!(probe, json!({ "version": 1, "formatter": "sql-formatter", "options": { "paramTypes": null } }));
    }

    #[test]
    fn restore_defaults_is_the_default_object() {
        // `updateSettings(DEFAULT_SQL_FORMATTER_SETTINGS)` stores exactly the defaults.
        let defaults = SqlFormatterSettings::default();
        assert_eq!(settings_of(&defaults.to_value()), defaults);
        assert_eq!(
            defaults.to_value(),
            *crate::settings::editor::editor_defaults().get("sqlFormatter").expect("default")
        );
    }
}

/// Test hook: types into the JSON text, as a keystroke would (`syncJsonDraft`).
#[cfg(test)]
impl SettingsPage {
    pub(super) fn type_into_json(&mut self, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(tab) = self.formatter_tab.as_ref() else { return };
        tab.json.update(cx, |state, cx| state.set_value(text.to_string(), window, cx));
        self.run_parse(text.to_string(), Intent::Sync, window, cx);
    }
}
