//! Typed handles for registered settings. `Key::name` is the Vue localStorage
//! key; the store persists it as row `ui:<name>`.

use std::marker::PhantomData;

use serde_json::Value;

use super::registry::SettingKind;

pub struct Key<T> {
    pub name: &'static str,
    _t: PhantomData<T>,
}

impl<T> Key<T> {
    pub const fn new(name: &'static str) -> Self {
        Key { name, _t: PhantomData }
    }
}

impl<T> Clone for Key<T> {
    fn clone(&self) -> Self {
        *self
    }
}

impl<T> Copy for Key<T> {}

impl<T> std::fmt::Debug for Key<T> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Key({})", self.name)
    }
}

/// `lib/app/appTheme.ts` `AppThemeMode`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ThemeMode {
    Light,
    Dark,
    System,
}

impl ThemeMode {
    pub fn as_str(self) -> &'static str {
        match self {
            ThemeMode::Light => "light",
            ThemeMode::Dark => "dark",
            ThemeMode::System => "system",
        }
    }
}

/// Conversion between a setting's stored JSON and its Rust type. `from_json`
/// normalizes through `kind` first (aliases, clamping, string forms) and
/// returns `None` for a value the kind rejects.
pub trait SettingValue: Sized {
    fn from_json(v: &Value, kind: &SettingKind) -> Option<Self>;
    fn to_json(&self) -> Value;
}

fn normalized(v: &Value, kind: &SettingKind) -> Option<Value> {
    kind.normalize(v).value()
}

impl SettingValue for bool {
    fn from_json(v: &Value, kind: &SettingKind) -> Option<Self> {
        normalized(v, kind)?.as_bool()
    }
    fn to_json(&self) -> Value {
        Value::Bool(*self)
    }
}

impl SettingValue for f32 {
    fn from_json(v: &Value, kind: &SettingKind) -> Option<Self> {
        normalized(v, kind)?.as_f64().map(|number| number as f32)
    }
    fn to_json(&self) -> Value {
        Value::from(f64::from(*self))
    }
}

impl SettingValue for String {
    fn from_json(v: &Value, kind: &SettingKind) -> Option<Self> {
        normalized(v, kind)?.as_str().map(str::to_string)
    }
    fn to_json(&self) -> Value {
        Value::from(self.as_str())
    }
}

impl SettingValue for Option<String> {
    fn from_json(v: &Value, kind: &SettingKind) -> Option<Self> {
        match normalized(v, kind)? {
            Value::Null => Some(None),
            Value::String(text) => Some(Some(text)),
            _ => None,
        }
    }
    fn to_json(&self) -> Value {
        self.as_deref().map_or(Value::Null, Value::from)
    }
}

impl SettingValue for ThemeMode {
    fn from_json(v: &Value, kind: &SettingKind) -> Option<Self> {
        match normalized(v, kind)?.as_str()? {
            "light" => Some(ThemeMode::Light),
            "dark" => Some(ThemeMode::Dark),
            "system" => Some(ThemeMode::System),
            _ => None,
        }
    }
    fn to_json(&self) -> Value {
        Value::from(self.as_str())
    }
}

impl SettingValue for Value {
    fn from_json(v: &Value, kind: &SettingKind) -> Option<Self> {
        normalized(v, kind)
    }
    fn to_json(&self) -> Value {
        self.clone()
    }
}

pub const SIDEBAR_OPEN: Key<bool> = Key::new("dbx-sidebar-open");
pub const SIDEBAR_WIDTH: Key<f32> = Key::new("dbx-sidebar-width");
pub const AI_PANEL_OPEN: Key<bool> = Key::new("dbx-ai-panel-open");
pub const SQL_LIBRARY_OPEN: Key<bool> = Key::new("dbx-sql-library-open");
pub const SQL_FILE_PANEL_OPEN: Key<bool> = Key::new("dbx-sql-file-panel-open");
/// `usePanelResize.ts`: the right panels' widths (`registry.rs` holds the defaults 360 / 288 / 288 / 288).
pub const AI_PANEL_WIDTH: Key<f32> = Key::new("dbx-ai-panel-width");
pub const HISTORY_WIDTH: Key<f32> = Key::new("dbx-history-width");
pub const SQL_LIBRARY_WIDTH: Key<f32> = Key::new("dbx-sql-library-width");
pub const SQL_FILE_PANEL_WIDTH: Key<f32> = Key::new("dbx-sql-file-panel-width");
/// `lib/sqlFile/sqlFileFolders.ts`: the folders the SQL Files panel opens (a JSON array of paths).
pub const SQL_FILE_FOLDERS: Key<Value> = Key::new("dbx-sql-file-folders");
/// The file-name filter of the SQL Files panel (`*.sql` by default; a glob or a regular expression).
pub const SQL_FILE_FILTER: Key<String> = Key::new("dbx-sql-file-filter");
/// `lib/sql/externalSqlFileTarget.ts`: the connection remembered for each external file (max 200).
pub const EXTERNAL_SQL_FILE_TARGETS: Key<Value> = Key::new("dbx-external-sql-file-targets-v1");
pub const TAB_BAR_WIDTH: Key<f32> = Key::new("dbx-tab-bar-width");
pub const TAB_BAR_COLLAPSED: Key<bool> = Key::new("dbx-tab-bar-collapsed");
pub const RESULTS_PANE_SIZE: Key<f32> = Key::new("dbx-results-pane-size");
pub const SHARED_RESULTS_PANE_SIZE: Key<f32> = Key::new("dbx-shared-results-pane-size");
pub const THEME: Key<ThemeMode> = Key::new("dbx-theme");
pub const THEME_PALETTE: Key<String> = Key::new("dbx-theme-palette");
pub const CORNER_STYLE: Key<String> = Key::new("dbx-corner-style");
pub const LOCALE: Key<Option<String>> = Key::new("dbx-locale");
