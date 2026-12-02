//! The custom editor theme dialog: `components/editor/ThemeCustomizerDialog.vue` (570 lines).
//!
//! - [`CustomizerModel`] is the dialog's script: `localThemes` (a deep copy of the draft's
//!   `customThemes`), `activeEditId`, `jsonText` (re-synced from the active theme's colours on
//!   every change, `syncJson`), the preset picker, "My themes" (new, copy, rename, delete — at
//!   least one stays, `settings.customThemeKeepOne`), the JSON tab's paste-import and blur parse,
//!   and "Save and apply" (`handleSave`).
//! - [`ThemeCustomizer`] renders the `Dialog` (`sm:max-w-[860px] max-h-[90vh]`): the theme list
//!   (`w-48`), the Visual Edit / JSON Config tabs, the footer.
//!
//! Strings are the Vue i18n keys; the colour examples (`SELECT, WHERE, IF`, `Editor background`,
//! …) and the preset names are literals in the Vue file and are copied verbatim.

use crate::workspace::metrics::{ds, rem_px};
use std::time::Duration;

use gpui_kit::component::input::{Input, InputEvent, InputState, Textarea, TextareaState};
use gpui_kit::component::{h_flex, v_flex};
use gpui_kit::{
    anchored, deferred, div, point, prelude::*, px, svg, App, BoxShadow, Context, Div, Entity, EventEmitter,
    FocusHandle, FontWeight, KeyDownEvent, MouseButton, Pixels, SharedString, Size, Stateful, Subscription, Window,
};
use serde_json::{Map, Value};

use crate::editor::themes::{parse_css_color, CustomThemeColors};
use crate::i18n::{t, t_args};
use crate::icons::IconName;
use crate::theme::{with_opacity, DbxTheme};
use crate::workspace::text_sm;
use crate::workspace::title_bar::Toast;

/// `colorItems`: key, label key, example (literal), number.
pub const COLOR_ITEMS: [(&str, &str, &str, &str); 12] = [
    ("keyword", "settings.customThemeKeyword", "SELECT, WHERE, IF", "①"),
    ("field", "settings.customThemeField", "id, name, _var", "②"),
    ("function", "settings.customThemeFunction", "count, upper", "③"),
    ("string", "settings.customThemeString", "'hello', 'world'", "④"),
    ("number", "settings.customThemeNumber", "100, 3.14", "⑤"),
    ("comment", "settings.customThemeComment", "--, /* */", "⑥"),
    ("table", "settings.customThemeTable", "users, orders", "⑦"),
    ("operator", "settings.customThemeOperator", "=, >, <>", "⑧"),
    ("type", "settings.customThemeType", "INTEGER, TEXT", "⑨"),
    ("builtin", "settings.customThemeBuiltin", "FOUND, SQLERRM", "⑩"),
    ("background", "settings.customThemeBackground", "Editor background", "⑪"),
    ("foreground", "settings.customThemeForeground", "Default text color", "⑫"),
];

/// The colour keys of a preset, in `colorItems` order.
const PRESET_KEYS: [&str; 12] = [
    "keyword",
    "field",
    "function",
    "string",
    "number",
    "comment",
    "table",
    "operator",
    "type",
    "builtin",
    "background",
    "foreground",
];

/// `presetThemes` after "Default" (which is `DEFAULT_CUSTOM_THEME_COLORS`): name, then the
/// colours in [`PRESET_KEYS`] order.
pub const PRESET_THEMES: [(&str, [&str; 12]); 11] = [
    (
        "One Dark",
        [
            "#c678dd", "#e06c75", "#61afef", "#98c379", "#d19a66", "#5c6370", "#98c379", "#56b6c2", "#e5c07b",
            "#61afef", "#282c34", "#abb2bf",
        ],
    ),
    (
        "VS Code Dark+",
        [
            "#569cd6", "#9cdcfe", "#dcdcaa", "#ce9178", "#b5cea8", "#6a9955", "#ce9178", "#d4d4d4", "#4ec9b0",
            "#dcdcaa", "#1e1e1e", "#9cdcfe",
        ],
    ),
    (
        "Nord",
        [
            "#5e81ac", "#88c0d0", "#8fbcbb", "#a3be8c", "#b48ead", "#4c566a", "#a3be8c", "#a3be8c", "#ebcb8b",
            "#8fbcbb", "#2e3440", "#d8dee9",
        ],
    ),
    (
        "Okaidia",
        [
            "#f92672", "#a6e22e", "#fd971f", "#e6db74", "#ae81ff", "#8292a2", "#e6db74", "#f92672", "#66d9ef",
            "#fd971f", "#272822", "#f8f8f2",
        ],
    ),
    (
        "Material",
        [
            "#cf6edf", "#56c8d8", "#56c8d8", "#a3be8c", "#ffad42", "#808080", "#a3be8c", "#cf6edf", "#ffad42",
            "#56c8d8", "#2e3235", "#bdbdbd",
        ],
    ),
    (
        "Dracula",
        [
            "#ff79c6", "#8be9fd", "#50fa7b", "#f1fa8c", "#bd93f9", "#6272a4", "#f1fa8c", "#ff79c6", "#8be9fd",
            "#50fa7b", "#282a36", "#f8f8f2",
        ],
    ),
    (
        "Solarized Dark",
        [
            "#cb4b16", "#268bd2", "#b58900", "#2aa198", "#d33682", "#586e75", "#2aa198", "#cb4b16", "#859900",
            "#b58900", "#002b36", "#839496",
        ],
    ),
    (
        "VS Code Light+",
        [
            "#0000ff", "#001080", "#795e26", "#a31515", "#098658", "#008000", "#a31515", "#000000", "#267f99",
            "#795e26", "#ffffff", "#000000",
        ],
    ),
    (
        "Duotone Light",
        [
            "#6e4cbd", "#1a1a1a", "#6e4cbd", "#6e4cbd", "#6e4cbd", "#a0a0a0", "#6e4cbd", "#1a1a1a", "#6e4cbd",
            "#6e4cbd", "#faf8f5", "#1a1a1a",
        ],
    ),
    (
        "Duotone Dark",
        [
            "#9375f5", "#ddd", "#9375f5", "#9375f5", "#9375f5", "#777", "#9375f5", "#ddd", "#9375f5", "#9375f5",
            "#2a2734", "#ddd",
        ],
    ),
    (
        "Xcode",
        [
            "#ad3da4", "#5c2699", "#3d1c77", "#d12f1b", "#272ad8", "#9ba2aa", "#d12f1b", "#000000", "#234d97",
            "#3d1c77", "#ffffff", "#000000",
        ],
    ),
];

/// Every preset name in `presetThemes` order ("Default" first).
pub fn preset_names() -> Vec<&'static str> {
    std::iter::once("Default").chain(PRESET_THEMES.iter().map(|(name, _)| *name)).collect()
}

/// A preset's colours (`{ ...DEFAULT_CUSTOM_THEME_COLORS, ...preset.colors }`).
pub fn preset_colors(name: &str) -> Option<Map<String, Value>> {
    let mut colors = CustomThemeColors::defaults().0;
    if name == "Default" {
        return Some(colors);
    }
    let (_, values) = PRESET_THEMES.iter().find(|(n, _)| *n == name)?;
    for (key, value) in PRESET_KEYS.iter().zip(values) {
        colors.insert((*key).to_string(), Value::from(*value));
    }
    Some(colors)
}

/// `basicColors`.
pub const BASIC_COLORS: [[&str; 8]; 2] = [
    ["#000000", "#7f7f7f", "#880015", "#ed1c24", "#ff7f27", "#fff200", "#22b14c", "#00a2e8"],
    ["#3f48cc", "#a349a4", "#ffffff", "#c3c3c3", "#b97a57", "#ffaec9", "#ffc90e", "#efe4b0"],
];

/// `DEFAULT_CUSTOM_THEME_DDL_COLORS`.
fn default_ddl_colors() -> Value {
    crate::settings::editor::editor_defaults()
        .get("customThemes")
        .and_then(|t| t.get(0))
        .and_then(|t| t.get("ddlColors"))
        .cloned()
        .unwrap_or_else(|| Value::Object(Map::new()))
}

fn theme_id(theme: &Map<String, Value>) -> &str {
    theme.get("id").and_then(Value::as_str).unwrap_or_default()
}

/// The dialog's state and handlers (`ThemeCustomizerDialog.vue` `<script setup>`).
#[derive(Debug, Clone, PartialEq)]
pub struct CustomizerModel {
    pub themes: Vec<Map<String, Value>>,
    pub active_id: String,
    pub json_text: String,
    /// `renamingId` / `renamingName`.
    pub renaming: Option<(String, String)>,
    pub selected_preset: String,
    pub expanded_palette: Option<&'static str>,
}

/// A toast the dialog shows (`useToast().toast(message, ms)`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CustomizerToast {
    /// `settings.customThemeApplied` with the preset name, 2000 ms.
    PresetApplied(String),
    /// `settings.customThemeKeepOne`, 3000 ms.
    KeepOne,
    /// `settings.customThemeJsonError`, 3000 ms.
    JsonError,
}

impl CustomizerModel {
    /// The `open` watcher: deep copy, active id, `syncJson`.
    pub fn new(themes: Vec<Map<String, Value>>, active_id: &str) -> Self {
        let mut model = Self {
            themes,
            active_id: active_id.to_string(),
            json_text: String::new(),
            renaming: None,
            selected_preset: String::new(),
            expanded_palette: None,
        };
        model.sync_json();
        model
    }

    fn active_mut(&mut self) -> Option<&mut Map<String, Value>> {
        let id = self.active_id.clone();
        self.themes.iter_mut().find(|t| theme_id(t) == id)
    }

    /// `localColors`: the active theme's colours, else the defaults.
    pub fn active_colors(&self) -> Map<String, Value> {
        self.themes
            .iter()
            .find(|t| theme_id(t) == self.active_id)
            .and_then(|t| t.get("colors"))
            .and_then(Value::as_object)
            .cloned()
            .unwrap_or_else(|| CustomThemeColors::defaults().0)
    }

    /// `syncJson`: `JSON.stringify(theme?.colors ?? DEFAULT_CUSTOM_THEME_COLORS, null, 2)`.
    pub fn sync_json(&mut self) {
        let colors = self
            .themes
            .iter()
            .find(|t| theme_id(t) == self.active_id)
            .and_then(|t| t.get("colors"))
            .cloned()
            .unwrap_or_else(|| Value::Object(CustomThemeColors::defaults().0));
        self.json_text = serde_json::to_string_pretty(&colors).unwrap_or_default();
    }

    /// `activeEditId = theme.id`.
    pub fn select(&mut self, id: &str) {
        self.active_id = id.to_string();
        self.sync_json();
    }

    /// `handleColorChange`.
    pub fn set_color(&mut self, key: &str, value: &str) {
        if let Some(theme) = self.active_mut() {
            let mut colors = theme.get("colors").and_then(Value::as_object).cloned().unwrap_or_default();
            colors.insert(key.to_string(), Value::from(value));
            theme.insert("colors".into(), Value::Object(colors));
        }
        self.sync_json();
    }

    /// `applyBasicColor`: the colour, then the palette closes.
    pub fn apply_basic_color(&mut self, key: &str, value: &str) {
        self.set_color(key, value);
        self.expanded_palette = None;
    }

    /// `togglePalette`.
    pub fn toggle_palette(&mut self, key: &'static str) {
        self.expanded_palette = if self.expanded_palette == Some(key) { None } else { Some(key) };
    }

    /// `applyPreset`: the selected preset over the defaults, on the active theme.
    pub fn apply_preset(&mut self) -> Option<CustomizerToast> {
        let colors = preset_colors(&self.selected_preset)?;
        let name = self.selected_preset.clone();
        let theme = self.active_mut()?;
        theme.insert("colors".into(), Value::Object(colors));
        self.sync_json();
        Some(CustomizerToast::PresetApplied(name))
    }

    /// `handleAddTheme`: `custom-<now>` named `<customThemeDefaultName> <n + 1>`.
    pub fn add_theme(&mut self, default_name: &str, now_ms: u128) {
        let id = format!("custom-{now_ms}");
        let mut theme = Map::new();
        theme.insert("id".into(), Value::from(id.clone()));
        theme.insert("name".into(), Value::from(format!("{default_name} {}", self.themes.len() + 1)));
        theme.insert("colors".into(), Value::Object(CustomThemeColors::defaults().0));
        theme.insert("ddlColors".into(), default_ddl_colors());
        self.themes.push(theme);
        self.select(&id);
    }

    /// `handleDeleteTheme`: refused with a toast for the last theme.
    pub fn delete_theme(&mut self, id: &str) -> Option<CustomizerToast> {
        if self.themes.len() <= 1 {
            return Some(CustomizerToast::KeepOne);
        }
        self.themes.retain(|t| theme_id(t) != id);
        if self.active_id == id {
            let first = self.themes.first().map(|t| theme_id(t).to_string()).unwrap_or_default();
            self.active_id = first;
        }
        self.sync_json();
        None
    }

    /// `handleDuplicateTheme`: `<name><customThemeCopySuffix>`.
    pub fn duplicate_theme(&mut self, id: &str, copy_suffix: &str, now_ms: u128) {
        let Some(source) = self.themes.iter().find(|t| theme_id(t) == id).cloned() else { return };
        let new_id = format!("custom-{now_ms}");
        let name = source.get("name").and_then(Value::as_str).unwrap_or_default();
        let mut theme = Map::new();
        theme.insert("id".into(), Value::from(new_id.clone()));
        theme.insert("name".into(), Value::from(format!("{name}{copy_suffix}")));
        theme.insert("colors".into(), source.get("colors").cloned().unwrap_or_else(|| Value::Object(Map::new())));
        let ddl = source.get("ddlColors").filter(|v| !v.is_null()).cloned().unwrap_or_else(default_ddl_colors);
        theme.insert("ddlColors".into(), ddl);
        self.themes.push(theme);
        self.select(&new_id);
    }

    pub fn start_rename(&mut self, id: &str) {
        let name = self.themes.iter().find(|t| theme_id(t) == id).and_then(|t| t.get("name")).and_then(Value::as_str);
        self.renaming = Some((id.to_string(), name.unwrap_or_default().to_string()));
    }

    /// `confirmRename`: a non-blank name, trimmed.
    pub fn confirm_rename(&mut self, name: &str) {
        if let Some((id, _)) = self.renaming.take() {
            let trimmed = name.trim();
            if let Some(theme) = self.themes.iter_mut().find(|t| theme_id(t) == id) {
                if !trimmed.is_empty() {
                    theme.insert("name".into(), Value::from(trimmed));
                }
            }
            self.sync_json();
        }
    }

    pub fn cancel_rename(&mut self) {
        self.renaming = None;
    }

    /// The JSON text as the colours `{ ...DEFAULT_CUSTOM_THEME_COLORS, ...parsed }`.
    fn parsed_json(text: &str) -> Option<Map<String, Value>> {
        let parsed: Value = serde_json::from_str(text).ok()?;
        Some(CustomThemeColors::merged_over_defaults(&parsed).0)
    }

    /// `handleJsonChange` (textarea blur): invalid JSON is ignored.
    pub fn json_change(&mut self, text: &str) {
        self.json_text = text.to_string();
        if let Some(colors) = Self::parsed_json(text) {
            if let Some(theme) = self.active_mut() {
                theme.insert("colors".into(), Value::Object(colors));
            }
            self.sync_json();
        }
    }

    /// `handleImport` ("Paste import"): invalid JSON shows `settings.customThemeJsonError` and
    /// keeps the draft.
    pub fn import(&mut self, text: &str) -> Option<CustomizerToast> {
        self.json_text = text.to_string();
        match Self::parsed_json(text) {
            Some(colors) => {
                if let Some(theme) = self.active_mut() {
                    theme.insert("colors".into(), Value::Object(colors));
                }
                self.sync_json();
                None
            }
            None => Some(CustomizerToast::JsonError),
        }
    }

    /// `handleExport`: (`dbx-theme-<name>.json`, the colours as pretty JSON).
    pub fn export(&self) -> Option<(String, String)> {
        let theme = self.themes.iter().find(|t| theme_id(t) == self.active_id)?;
        let name = theme.get("name").and_then(Value::as_str).unwrap_or_default();
        let colors = theme.get("colors").cloned().unwrap_or(Value::Null);
        // The browser download sanitises path characters; the save panel does not.
        let name: String = name.chars().map(|c| if matches!(c, '/' | '\\' | ':') { '-' } else { c }).collect();
        Some((format!("dbx-theme-{name}.json"), serde_json::to_string_pretty(&colors).unwrap_or_default()))
    }

    /// `handleSave`: the themes and the active id for `handleThemeSave`.
    pub fn save(&self) -> (Vec<Map<String, Value>>, String) {
        (self.themes.clone(), self.active_id.clone())
    }
}

fn now_ms() -> u128 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis())
}

fn show_toast(toast: CustomizerToast, cx: &mut App) {
    let (message, ms) = match toast {
        CustomizerToast::PresetApplied(name) => (t_args(cx, "settings.customThemeApplied", &[("name", &name)]), 2000),
        CustomizerToast::KeepOne => (t(cx, "settings.customThemeKeepOne"), 3000),
        CustomizerToast::JsonError => (t(cx, "settings.customThemeJsonError"), 3000),
    };
    Toast::show(message, Duration::from_millis(ms), cx);
}

/// What the dialog tells the settings page.
pub enum ThemeCustomizerEvent {
    /// `emit("save", themes, activeId)` + `update:open(false)`.
    Save(Vec<Map<String, Value>>, String),
    /// `update:open(false)` (Cancel, the close button, Escape).
    Close,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Tab {
    Visual,
    Json,
}

/// The dialog view.
pub struct ThemeCustomizer {
    pub model: CustomizerModel,
    tab: Tab,
    preset_menu_open: bool,
    json_input: Entity<TextareaState>,
    rename_input: Entity<InputState>,
    hex_input: Entity<InputState>,
    focus: FocusHandle,
    _subscriptions: Vec<Subscription>,
}

impl EventEmitter<ThemeCustomizerEvent> for ThemeCustomizer {}

impl ThemeCustomizer {
    pub fn new(themes: Vec<Map<String, Value>>, active_id: &str, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let model = CustomizerModel::new(themes, active_id);
        let json_input = cx.new(|cx| TextareaState::new(window, cx).default_value(model.json_text.clone()));
        let rename_input = cx.new(|cx| InputState::new(window, cx));
        let hex_input = cx.new(|cx| InputState::new(window, cx));
        let subscriptions = vec![
            cx.subscribe_in(&json_input, window, |this, input, event: &InputEvent, window, cx| {
                if matches!(event, InputEvent::Blur) {
                    let text = input.read(cx).value().to_string();
                    this.model.json_change(&text);
                    this.sync_inputs(window, cx);
                }
            }),
            cx.subscribe_in(&rename_input, window, |this, input, event: &InputEvent, window, cx| match event {
                InputEvent::PressEnter { .. } | InputEvent::Blur if this.model.renaming.is_some() => {
                    let name = input.read(cx).value().to_string();
                    this.model.confirm_rename(&name);
                    this.sync_inputs(window, cx);
                }
                _ => {}
            }),
            cx.subscribe_in(&hex_input, window, |this, input, event: &InputEvent, window, cx| {
                if matches!(event, InputEvent::Change) {
                    if let Some(key) = this.model.expanded_palette {
                        let value = input.read(cx).value().to_string();
                        this.model.set_color(key, &value);
                        this.sync_json_input(window, cx);
                        cx.notify();
                    }
                }
            }),
        ];
        let focus = cx.focus_handle();
        window.focus(&focus, cx);
        Self {
            model,
            tab: Tab::Visual,
            preset_menu_open: false,
            json_input,
            rename_input,
            hex_input,
            focus,
            _subscriptions: subscriptions,
        }
    }

    fn sync_json_input(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let text = self.model.json_text.clone();
        self.json_input.update(cx, |input, cx| {
            if input.value().as_ref() != text {
                input.set_value(text, window, cx);
            }
        });
    }

    fn sync_inputs(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.sync_json_input(window, cx);
        cx.notify();
    }

    fn update_model(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
        f: impl FnOnce(&mut CustomizerModel) -> Option<CustomizerToast>,
    ) {
        if let Some(toast) = f(&mut self.model) {
            show_toast(toast, cx);
        }
        self.sync_inputs(window, cx);
    }

    fn save(&mut self, cx: &mut Context<Self>) {
        let (themes, active) = self.model.save();
        cx.emit(ThemeCustomizerEvent::Save(themes, active));
    }

    fn start_rename(&mut self, id: String, window: &mut Window, cx: &mut Context<Self>) {
        self.model.start_rename(&id);
        let name = self.model.renaming.as_ref().map(|(_, n)| n.clone()).unwrap_or_default();
        self.rename_input.update(cx, |input, cx| {
            input.set_value(name, window, cx);
            input.focus(window, cx);
        });
        cx.notify();
    }

    fn open_palette(&mut self, key: &'static str, window: &mut Window, cx: &mut Context<Self>) {
        self.model.toggle_palette(key);
        if self.model.expanded_palette == Some(key) {
            let value = self.model.active_colors().get(key).and_then(Value::as_str).unwrap_or_default().to_string();
            self.hex_input.update(cx, |input, cx| input.set_value(value, window, cx));
        }
        cx.notify();
    }

    /// `handleExport`: Vue downloads a blob as `dbx-theme-<name>.json`; GPUI asks where to save it.
    fn export(&mut self, cx: &mut Context<Self>) {
        let Some((file_name, text)) = self.model.export() else { return };
        let directory = dirs::download_dir().or_else(dirs::home_dir).unwrap_or_default();
        let path = cx.prompt_for_new_path(&directory, Some(&file_name));
        cx.spawn(async move |_, cx| {
            if let Ok(Ok(Some(path))) = path.await {
                let write = cx.update(|cx| write_export(path, text, cx));
                if let Err(error) = write.await {
                    eprintln!("DBX_GPUI theme-export-error {error}");
                }
            }
        })
        .detach();
    }
}

/// Writes the exported theme JSON on the background executor: a slow or network volume must
/// not freeze the UI (`formatter.rs` export does the same).
pub(crate) fn write_export(path: std::path::PathBuf, text: String, cx: &App) -> gpui_kit::Task<std::io::Result<()>> {
    cx.background_spawn(async move { std::fs::write(&path, text) })
}

/// `Button variant="outline" size="sm"` (`h-7 gap-1 px-2.5 text-[0.8rem]`).
fn outline_button(id: impl Into<gpui_kit::ElementId>, theme: &DbxTheme) -> Stateful<Div> {
    let (border, background, hover) = super::outline_colors(theme);
    h_flex()
        .id(id)
        .flex_shrink_0()
        .h(ds(28.))
        .px(ds(10.))
        .gap_1()
        .justify_center()
        .rounded(theme.radius_md)
        .border_1()
        .border_color(border)
        .bg(background)
        .hover(move |s| s.bg(hover))
        .text_size(ds(12.8))
        .font_weight(FontWeight::MEDIUM)
        .text_color(theme.foreground)
}

/// `Button variant="ghost" size="icon" class="h-5 w-5"` with a 12 px icon.
fn ghost_icon(
    id: impl Into<gpui_kit::ElementId>,
    icon: IconName,
    color: gpui_kit::Rgba,
    theme: &DbxTheme,
) -> Stateful<Div> {
    let hover = if theme.dark { with_opacity(theme.muted, 0.5) } else { theme.muted };
    h_flex()
        .id(id)
        .size(ds(20.))
        .justify_center()
        .rounded(theme.radius_md)
        .hover(move |s| s.bg(hover))
        .child(svg().path(icon.path()).size(ds(12.)).text_color(color))
}

fn swatch(color: &str) -> Div {
    let fill = parse_css_color(color).unwrap_or(gpui_kit::Rgba { r: 0., g: 0., b: 0., a: 0. });
    div().size(ds(24.)).rounded(ds(2.)).bg(fill)
}

impl ThemeCustomizer {
    fn render_list(&self, theme: &DbxTheme, cx: &mut Context<Self>) -> Div {
        let rows = self.model.themes.iter().map(|item| {
            let id = theme_id(item).to_string();
            let name = item.get("name").and_then(Value::as_str).unwrap_or_default().to_string();
            let active = id == self.model.active_id;
            let renaming = self.model.renaming.as_ref().is_some_and(|(r, _)| *r == id);
            let group: SharedString = format!("customizer-theme-{id}").into();
            let icon_color = if active { theme.primary_foreground } else { theme.foreground };
            let (select_id, rename_id, copy_id, delete_id) = (id.clone(), id.clone(), id.clone(), id.clone());
            let muted = theme.muted;
            text_sm(h_flex())
                .id(SharedString::from(format!("customizer-theme-{id}")))
                .debug_selector({
                    let id = id.clone();
                    move || format!("customizer-theme-{id}")
                })
                .group(group.clone())
                .gap_2()
                .px_2()
                .py(ds(6.))
                .rounded(theme.radius_md)
                .when(active, |row| row.bg(theme.primary).text_color(theme.primary_foreground))
                .when(!active, |row| row.hover(move |s| s.bg(muted)))
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.model.select(&select_id);
                    this.sync_inputs(window, cx);
                }))
                .child(if renaming {
                    div()
                        .flex_1()
                        .min_w_0()
                        .child(Input::new(&self.rename_input).h(ds(24.)).text_size(ds(12.)).px_1())
                        .into_any_element()
                } else {
                    div().flex_1().min_w_0().truncate().child(name).into_any_element()
                })
                .child(
                    h_flex()
                        .gap(ds(2.))
                        .invisible()
                        .group_hover(group, |s| s.visible())
                        .child(
                            ghost_icon(
                                SharedString::from(format!("customizer-rename-{id}")),
                                IconName::Pencil,
                                icon_color,
                                theme,
                            )
                            .on_click(cx.listener(move |this, _, window, cx| {
                                cx.stop_propagation();
                                this.start_rename(rename_id.clone(), window, cx);
                            })),
                        )
                        .child(
                            ghost_icon(
                                SharedString::from(format!("customizer-copy-{id}")),
                                IconName::Copy,
                                icon_color,
                                theme,
                            )
                            .on_click(cx.listener(move |this, _, window, cx| {
                                cx.stop_propagation();
                                let suffix = t(cx, "settings.customThemeCopySuffix");
                                this.update_model(window, cx, |m| {
                                    m.duplicate_theme(&copy_id, &suffix, now_ms());
                                    None
                                });
                            })),
                        )
                        .child(
                            ghost_icon(
                                SharedString::from(format!("customizer-delete-{id}")),
                                IconName::Trash2,
                                icon_color,
                                theme,
                            )
                            .on_click(cx.listener(move |this, _, window, cx| {
                                cx.stop_propagation();
                                this.update_model(window, cx, |m| m.delete_theme(&delete_id));
                            })),
                        ),
                )
        });
        v_flex()
            .w(ds(192.))
            .flex_shrink_0()
            .gap_2()
            .child(text_sm(div()).px_1().font_weight(FontWeight::MEDIUM).child(t(cx, "settings.customThemeMyThemes")))
            .child(
                v_flex()
                    .id("customizer-theme-list")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .gap_1()
                    .pr_1()
                    .children(rows),
            )
            .child(
                outline_button("customizer-new-theme", theme)
                    .debug_selector(|| "customizer-new-theme".into())
                    .w_full()
                    .child(svg().path(IconName::Plus.path()).size(ds(16.)).text_color(theme.foreground))
                    .child(t(cx, "settings.customThemeNewTheme"))
                    .on_click(cx.listener(|this, _, window, cx| {
                        let name = t(cx, "settings.customThemeDefaultName");
                        this.update_model(window, cx, |m| {
                            m.add_theme(&name, now_ms());
                            None
                        });
                    })),
            )
    }

    fn render_tabs(&self, theme: &DbxTheme, cx: &mut Context<Self>) -> Div {
        let tab = |id: &'static str, label: SharedString, value: Tab| {
            let active = self.tab == value;
            text_sm(h_flex())
                .id(id)
                .debug_selector(move || id.into())
                .flex_1()
                .h_full()
                .justify_center()
                .rounded(theme.radius_md)
                .font_weight(FontWeight::MEDIUM)
                .when(active, |t| t.bg(theme.background).text_color(theme.foreground))
                .when(!active, |t| t.text_color(theme.muted_foreground))
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.tab = value;
                    cx.notify();
                }))
                .child(label)
        };
        // `TabsList class="grid w-full grid-cols-2"` (`h-9 rounded-lg bg-muted p-[3px]`).
        h_flex()
            .w_full()
            .h(ds(36.))
            .p(ds(3.))
            .rounded(theme.radius_lg)
            .bg(theme.muted)
            .child(tab("customizer-tab-visual", t(cx, "settings.customThemeVisualEdit"), Tab::Visual))
            .child(tab("customizer-tab-json", t(cx, "settings.customThemeJsonConfig"), Tab::Json))
    }

    fn render_visual(&self, theme: &DbxTheme, cx: &mut Context<Self>) -> impl IntoElement {
        let colors = self.model.active_colors();
        let color = |key: &str| colors.get(key).and_then(Value::as_str).and_then(parse_css_color);
        // `previewCode`.
        let tokens: [(&str, &str, &str); 18] = [
            ("SELECT ", "keyword", "①"),
            ("id", "field", "②"),
            (", ", "operator", "⑧"),
            ("count", "function", "③"),
            ("(*) ", "operator", "⑧"),
            ("FROM ", "keyword", "①"),
            ("users", "table", "⑦"),
            (" ", "", ""),
            ("WHERE ", "keyword", "①"),
            ("status", "field", "②"),
            (" = ", "operator", "⑧"),
            ("'active'", "string", "④"),
            (" ", "", ""),
            ("AND ", "keyword", "①"),
            ("id", "field", "②"),
            (" > ", "operator", "⑧"),
            ("100", "number", "⑤"),
            (";", "operator", "⑧"),
        ];
        let mono = crate::theme::grid_font(cx).family;
        let preview = v_flex()
            .debug_selector(|| "customizer-preview".into())
            .rounded(theme.radius_lg)
            .border_1()
            .border_color(theme.border)
            .bg(gpui_kit::rgba(0x00000080))
            .p(ds(20.))
            .font_family(mono)
            .child(
                text_sm(div())
                    .mb_2()
                    .text_color(theme.muted_foreground)
                    .child(t(cx, "settings.customThemeLivePreview")),
            )
            .child(h_flex().flex_wrap().text_size(ds(18.)).line_height(ds(29.25)).children(tokens.iter().map(
                |(text, key, num)| {
                    h_flex()
                        .items_start()
                        .when_some(color(key), |s, c| s.text_color(c))
                        .child(text.replace(' ', "\u{a0}"))
                        .when(!num.is_empty(), |s| {
                            s.child(div().text_size(ds(20.)).line_height(ds(20.)).opacity(0.6).child(*num))
                        })
                },
            )))
            .child(
                h_flex()
                    .mt_2()
                    .text_size(ds(18.))
                    .when_some(color("comment"), |s, c| s.text_color(c))
                    .child(div().text_size(ds(20.)).child("⑥"))
                    .child(format!("\u{a0}-- {}", t(cx, "settings.customThemePreviewExample"))),
            );
        let preset_label = if self.model.selected_preset.is_empty() {
            t(cx, "settings.customThemeSelectPreset")
        } else {
            self.model.selected_preset.clone().into()
        };
        let presets = h_flex()
            .relative()
            .gap_2()
            .rounded(theme.radius_lg)
            .border_1()
            .border_color(theme.border)
            .p_3()
            .bg(with_opacity(theme.muted, 0.3))
            .child(
                svg().path(IconName::Palette.path()).size(ds(16.)).flex_shrink_0().text_color(theme.muted_foreground),
            )
            .child(
                text_sm(div())
                    .flex_shrink_0()
                    .text_color(theme.muted_foreground)
                    .child(format!("{}:", t(cx, "settings.customThemePreset"))),
            )
            .child(
                div()
                    .id("customizer-preset-trigger")
                    .debug_selector(|| "customizer-preset-trigger".into())
                    .flex_1()
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.preset_menu_open = !this.preset_menu_open;
                        cx.notify();
                    }))
                    .child(super::appearance::select_trigger(div().truncate().child(preset_label), 6., theme)),
            )
            .child(
                outline_button("customizer-apply-preset", theme)
                    .debug_selector(|| "customizer-apply-preset".into())
                    .h(ds(32.))
                    .child(svg().path(IconName::Copy.path()).size(ds(12.)).text_color(theme.foreground))
                    .child(t(cx, "settings.customThemeApply"))
                    .on_click(
                        cx.listener(|this, _, window, cx| this.update_model(window, cx, CustomizerModel::apply_preset)),
                    ),
            )
            .children(self.preset_menu_open.then(|| self.render_preset_menu(theme, cx)));
        let items = COLOR_ITEMS.iter().map(|(key, label_key, example, num)| {
            let key: &'static str = key;
            let value = colors.get(key).and_then(Value::as_str).unwrap_or_default().to_string();
            h_flex()
                .relative()
                .gap_3()
                .rounded(theme.radius_lg)
                .border_1()
                .border_color(theme.border)
                .p_3()
                .child(div().w(ds(32.)).flex_shrink_0().text_size(ds(20.)).font_weight(FontWeight::BOLD).child(*num))
                .child(
                    v_flex()
                        .flex_1()
                        .min_w_0()
                        .child(text_sm(div()).font_weight(FontWeight::MEDIUM).child(t(cx, label_key)))
                        .child(
                            crate::workspace::text_xs(div())
                                .truncate()
                                .text_color(theme.muted_foreground)
                                .child(*example),
                        ),
                )
                .child(
                    h_flex()
                        .id(SharedString::from(format!("customizer-color-{key}")))
                        .debug_selector(move || format!("customizer-color-{key}"))
                        .gap(ds(2.))
                        .p(ds(2.))
                        .rounded(ds(4.))
                        .border_1()
                        .border_color(theme.border)
                        .on_click(cx.listener(move |this, _, window, cx| {
                            cx.stop_propagation();
                            this.open_palette(key, window, cx);
                        }))
                        .child(swatch(&value))
                        .child(
                            svg().path(IconName::ChevronDown.path()).size(ds(12.)).text_color(theme.muted_foreground),
                        ),
                )
                .children((self.model.expanded_palette == Some(key)).then(|| self.render_palette(key, theme, cx)))
        });
        let mut grid = v_flex().gap_3();
        let items: Vec<_> = items.collect();
        let mut iter = items.into_iter();
        while let Some(first) = iter.next() {
            let second = iter.next();
            grid = grid.child(
                h_flex()
                    .gap_3()
                    .items_start()
                    .child(first.flex_1().min_w_0())
                    .children(second.map(|s| s.flex_1().min_w_0())),
            );
        }
        v_flex()
            .id("customizer-visual")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .gap_4()
            .pr_1()
            .child(preview)
            .child(presets)
            .child(grid)
    }

    /// The preset `SelectContent`, 4 px below its trigger.
    fn render_preset_menu(&self, theme: &DbxTheme, cx: &mut Context<Self>) -> impl IntoElement {
        let (surface, border, _) = super::menu_chrome(theme);
        let rows = preset_names().into_iter().map(|name| {
            let hover = theme.muted;
            text_sm(div())
                .id(SharedString::from(format!("customizer-preset-{name}")))
                .debug_selector(move || format!("customizer-preset-{name}"))
                .px(ds(6.))
                .py_1()
                .rounded(theme.radius_md)
                .hover(move |s| s.bg(hover))
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.model.selected_preset = name.to_string();
                    this.preset_menu_open = false;
                    cx.notify();
                }))
                .child(name)
        });
        v_flex()
            .absolute()
            .top(ds(52.))
            .left(ds(120.))
            .w(ds(240.))
            .p_1()
            .rounded(theme.radius_md)
            .border_1()
            .border_color(border)
            .bg(surface)
            .occlude()
            .children(rows)
    }

    /// The palette popup (`absolute right-0 top-full mt-1 rounded-lg border bg-popover p-2`).
    fn render_palette(&self, key: &'static str, theme: &DbxTheme, cx: &mut Context<Self>) -> impl IntoElement {
        let rows = BASIC_COLORS.iter().map(|row| {
            h_flex().gap_1().children(row.iter().map(|color| {
                let color: &'static str = color;
                div()
                    .id(SharedString::from(format!("customizer-basic-{key}-{color}")))
                    .size(ds(20.))
                    .rounded(ds(2.))
                    .border_1()
                    .border_color(with_opacity(theme.border, 0.5))
                    .bg(parse_css_color(color).unwrap_or(gpui_kit::rgb(0)))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.update_model(window, cx, |m| {
                            m.apply_basic_color(key, color);
                            None
                        });
                    }))
            }))
        });
        let value = self.model.active_colors().get(key).and_then(Value::as_str).unwrap_or_default().to_string();
        v_flex()
            .absolute()
            .right_0()
            .top_full()
            .mt_1()
            .p_2()
            .rounded(theme.radius_lg)
            .border_1()
            .border_color(theme.border)
            .bg(theme.popover)
            .occlude()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(v_flex().gap_1().children(rows))
            .child(
                h_flex()
                    .mt_2()
                    .pt_2()
                    .gap_2()
                    .border_t_1()
                    .border_color(theme.border)
                    .child(swatch(&value))
                    .child(div().w(ds(80.)).child(Input::new(&self.hex_input).h(ds(22.)).text_size(ds(12.)).px_2())),
            )
    }

    fn render_json(&self, theme: &DbxTheme, cx: &mut Context<Self>) -> impl IntoElement {
        v_flex()
            .flex_1()
            .min_h_0()
            .gap_4()
            .child(
                div().flex_1().min_h(ds(360.)).rounded(ds(6.)).bg(gpui_kit::rgba(0x00000080)).child(
                    Textarea::new(&self.json_input)
                        .h_full()
                        .p_4()
                        .text_size(ds(14.))
                        .font_family(crate::theme::grid_font(cx).family),
                ),
            )
            .child(
                h_flex()
                    .gap_2()
                    .child(
                        outline_button("customizer-json-import", theme)
                            .debug_selector(|| "customizer-json-import".into())
                            .child(t(cx, "settings.customThemePasteImport"))
                            .on_click(cx.listener(|this, _, window, cx| {
                                let text = this.json_input.read(cx).value().to_string();
                                this.update_model(window, cx, |m| m.import(&text));
                            })),
                    )
                    .child(
                        outline_button("customizer-json-export", theme)
                            .child(t(cx, "settings.customThemeExportJson"))
                            .on_click(cx.listener(|this, _, _, cx| this.export(cx))),
                    ),
            )
    }

    /// Renders the dialog over a `viewport`-sized overlay.
    pub fn render_dialog(&mut self, viewport: Size<Pixels>, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = DbxTheme::get(cx);
        let overlay = if theme.dark { with_opacity(theme.background, 0.7) } else { gpui_kit::rgba(0x00000040) };
        let rem = rem_px(cx);
        let shadow = |y: f32, blur: f32, spread: f32| BoxShadow {
            color: gpui_kit::rgba(0x0000001a).into(),
            offset: point(px(0.), ds(y).to_pixels(rem)),
            blur_radius: ds(blur).to_pixels(rem),
            spread_radius: ds(spread).to_pixels(rem),
            inset: false,
        };
        let body = match self.tab {
            Tab::Visual => self.render_visual(&theme, cx).into_any_element(),
            Tab::Json => self.render_json(&theme, cx).into_any_element(),
        };
        let (primary_bg, primary_fg) = (theme.primary, theme.primary_foreground);
        let content =
            v_flex()
                .id("theme-customizer")
                .debug_selector(|| "theme-customizer".into())
                .track_focus(&self.focus)
                .on_key_down(cx.listener(|this, event: &KeyDownEvent, _, cx| {
                    if event.keystroke.key == "escape" {
                        if this.model.renaming.is_some() {
                            this.model.cancel_rename();
                            cx.notify();
                        } else {
                            cx.emit(ThemeCustomizerEvent::Close);
                        }
                    }
                }))
                // As in Vue, the palette closes only from its swatch button or a basic colour.
                .relative()
                .w_full()
                .max_w(ds(860.))
                .max_h(viewport.height * 0.9)
                .overflow_hidden()
                .gap_4()
                .p_4()
                .rounded(theme.radius_lg)
                .border_1()
                .border_color(theme.border)
                .bg(theme.popover)
                .text_color(theme.popover_foreground)
                .text_size(ds(14.))
                .line_height(ds(20.))
                .shadow(vec![shadow(10., 15., -3.), shadow(4., 6., -4.)])
                .occlude()
                .child(
                    div()
                        .text_size(ds(16.))
                        .line_height(ds(16.))
                        .font_weight(FontWeight::MEDIUM)
                        .child(t(cx, "settings.customThemeTitle")),
                )
                .child(h_flex().flex_1().min_h_0().items_start().gap_4().child(self.render_list(&theme, cx)).child(
                    v_flex().flex_1().min_w_0().min_h_0().gap_2().child(self.render_tabs(&theme, cx)).child(body),
                ))
                .child(
                    h_flex()
                        .mx(ds(-16.))
                        .mb(ds(-16.))
                        .p_4()
                        .justify_end()
                        .gap_2()
                        .border_t_1()
                        .border_color(theme.border)
                        .bg(with_opacity(theme.muted, 0.5))
                        .child(
                            outline_button("customizer-cancel", &theme)
                                .debug_selector(|| "customizer-cancel".into())
                                .h(ds(32.))
                                .text_size(ds(14.))
                                .child(t(cx, "settings.cancel"))
                                .on_click(cx.listener(|_, _, _, cx| cx.emit(ThemeCustomizerEvent::Close))),
                        )
                        .child(
                            text_sm(h_flex())
                                .id("customizer-save")
                                .debug_selector(|| "customizer-save".into())
                                .h(ds(32.))
                                .px(ds(10.))
                                .rounded(theme.radius_md)
                                .bg(primary_bg)
                                .text_color(primary_fg)
                                .font_weight(FontWeight::MEDIUM)
                                .child(t(cx, "settings.customThemeSaveAndApply"))
                                .on_click(cx.listener(|this, _, _, cx| this.save(cx))),
                        ),
                );
        deferred(
            anchored().position(point(px(0.), px(0.))).child(
                h_flex()
                    .id("theme-customizer-overlay")
                    .w(viewport.width)
                    .h(viewport.height)
                    .p_4()
                    .justify_center()
                    .bg(overlay)
                    .occlude()
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .child(content),
            ),
        )
        .with_priority(4)
    }
}

impl Render for ThemeCustomizer {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let viewport = window.viewport_size();
        self.render_dialog(viewport, cx)
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    const CRATE: &str = env!("CARGO_MANIFEST_DIR");

    fn theme(id: &str, name: &str) -> Map<String, Value> {
        let mut map = Map::new();
        map.insert("id".into(), json!(id));
        map.insert("name".into(), json!(name));
        map.insert("colors".into(), Value::Object(CustomThemeColors::defaults().0));
        map.insert("ddlColors".into(), default_ddl_colors());
        map
    }

    #[test]
    fn customizer_keeps_at_least_one_theme() {
        let mut model = CustomizerModel::new(vec![theme("default", "Custom")], "default");
        assert_eq!(model.delete_theme("default"), Some(CustomizerToast::KeepOne));
        assert_eq!(model.themes.len(), 1);
        model.add_theme("Custom Theme", 42);
        assert_eq!(model.active_id, "custom-42");
        assert_eq!(model.themes[1]["name"], json!("Custom Theme 2"));
        // Deleting the active theme selects the first one.
        assert_eq!(model.delete_theme("custom-42"), None);
        assert_eq!(model.active_id, "default");
        assert_eq!(model.delete_theme("default"), Some(CustomizerToast::KeepOne));
    }

    #[test]
    fn customizer_json_import_rejects_invalid_and_keeps_draft() {
        let mut model = CustomizerModel::new(vec![theme("default", "Custom")], "default");
        model.set_color("keyword", "#123456");
        let before = model.themes.clone();
        assert_eq!(model.import("{ not json"), Some(CustomizerToast::JsonError));
        assert_eq!(model.themes, before);
        // Blur with invalid JSON is ignored silently.
        model.json_change("[");
        assert_eq!(model.themes, before);
        // Valid JSON is merged over the defaults (not over the current colours).
        assert_eq!(model.import(r##"{ "string": "#000000" }"##), None);
        let colors = model.active_colors();
        assert_eq!(colors["string"], json!("#000000"));
        assert_eq!(colors["keyword"], CustomThemeColors::defaults().0["keyword"]);
        assert!(model.json_text.contains("\"string\": \"#000000\""));
    }

    #[test]
    fn customizer_save_and_apply_sets_active_custom() {
        let mut model = CustomizerModel::new(vec![theme("default", "Custom")], "default");
        model.duplicate_theme("default", " (copy)", 7);
        assert_eq!(model.active_id, "custom-7");
        assert_eq!(model.themes[1]["name"], json!("Custom (copy)"));
        model.selected_preset = "Nord".into();
        assert_eq!(model.apply_preset(), Some(CustomizerToast::PresetApplied("Nord".into())));
        assert_eq!(model.active_colors()["background"], json!("#2e3440"));
        let (themes, active) = model.save();
        assert_eq!(active, "custom-7");
        assert_eq!(themes.len(), 2);
        // Renaming trims and ignores blank names.
        model.start_rename("custom-7");
        model.confirm_rename("  Mine ");
        assert_eq!(model.themes[1]["name"], json!("Mine"));
        model.start_rename("custom-7");
        model.confirm_rename("   ");
        assert_eq!(model.themes[1]["name"], json!("Mine"));
        assert_eq!(model.export().unwrap().0, "dbx-theme-Mine.json");
        model.start_rename("custom-7");
        model.confirm_rename("a/b\\c:d");
        assert_eq!(model.export().unwrap().0, "dbx-theme-a-b-c-d.json", "path characters are replaced");
    }

    /// A1: the export write runs on the background executor, not inside the foreground task.
    #[gpui_kit::test]
    fn export_write_runs_off_the_foreground_thread(cx: &mut gpui_kit::TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("dbx-theme-Mine.json");
        let task = cx.update(|cx| write_export(path.clone(), "{}".to_string(), cx));
        assert!(!path.exists(), "nothing is written synchronously on the foreground thread");
        cx.run_until_parked();
        cx.foreground_executor().block_test(task).unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "{}");
    }

    /// `presetThemes` and `colorItems` as written in `ThemeCustomizerDialog.vue`.
    #[test]
    fn presets_and_color_items_match_the_dialog_source() {
        let src = std::fs::read_to_string(format!(
            "{CRATE}/../../apps/desktop/src/components/editor/ThemeCustomizerDialog.vue"
        ))
        .unwrap();
        let start = src.find("const presetThemes = [").unwrap();
        let end = start + src[start..].find("\n];").unwrap();
        let block = &src[start..end];
        let names: Vec<&str> = block
            .lines()
            .filter_map(|line| line.trim().strip_prefix("name: \"").and_then(|s| s.strip_suffix("\",")))
            .collect();
        assert_eq!(names, preset_names());
        for (name, values) in PRESET_THEMES {
            let at = block.find(&format!("name: \"{name}\"")).unwrap();
            let body = &block[at..at + block[at..].find("},").unwrap()];
            for (key, value) in PRESET_KEYS.iter().zip(values) {
                assert!(body.contains(&format!("{key}: \"{value}\"")), "{name} {key} {value}");
            }
        }
        let items: Vec<(String, String, String)> = src
            .lines()
            .filter(|l| l.contains("as const, label: t("))
            .map(|l| {
                let q = |marker: &str| {
                    let s = &l[l.find(marker).unwrap() + marker.len()..];
                    s[..s.find('"').unwrap()].to_string()
                };
                (q("key: \""), q("label: t(\""), q("example: \""))
            })
            .collect();
        let ours: Vec<(String, String, String)> =
            COLOR_ITEMS.iter().map(|(k, l, e, _)| (k.to_string(), l.to_string(), e.to_string())).collect();
        assert_eq!(items, ours);
    }
}
