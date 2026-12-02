//! "Convert to delimited list" (`DelimitedListDialog.vue`): the list builder and the stored settings.

use serde_json::{json, Value};

use super::{CommandResult, Edit, Selection};

/// `STORAGE_KEY` (a `ui:` row of the settings store, as the registry lists it).
pub const STORAGE_KEY: &str = "dbx:delimited-list-settings";

/// `DelimitedListSettings`.
#[derive(Debug, Clone, PartialEq)]
pub struct DelimitedListSettings {
    /// As typed: `\n`, `\t` and `\r` are escapes ([`unescape_delimiter`]).
    pub column_delimiter: String,
    pub result_delimiter: String,
    pub quote_char: String,
    pub wrap_column: f64,
    pub prefix_text: String,
    pub suffix_text: String,
}

impl Default for DelimitedListSettings {
    /// `DEFAULT_SETTINGS`.
    fn default() -> Self {
        DelimitedListSettings {
            column_delimiter: "\\n".into(),
            result_delimiter: ",".into(),
            quote_char: "'".into(),
            wrap_column: 80.0,
            prefix_text: String::new(),
            suffix_text: String::new(),
        }
    }
}

impl DelimitedListSettings {
    /// `loadSettings`: `{ ...DEFAULT_SETTINGS, ...JSON.parse(raw) }`.
    pub fn from_value(value: Option<&Value>) -> Self {
        let mut settings = Self::default();
        let Some(object) = value.and_then(Value::as_object) else { return settings };
        let text = |key: &str, into: &mut String| {
            if let Some(s) = object.get(key).and_then(Value::as_str) {
                *into = s.to_string();
            }
        };
        text("columnDelimiter", &mut settings.column_delimiter);
        text("resultDelimiter", &mut settings.result_delimiter);
        text("quoteChar", &mut settings.quote_char);
        text("prefixText", &mut settings.prefix_text);
        text("suffixText", &mut settings.suffix_text);
        if let Some(n) = object.get("wrapColumn").and_then(Value::as_f64) {
            settings.wrap_column = n;
        }
        settings
    }

    /// `saveSettings`.
    pub fn to_value(&self) -> Value {
        json!({
            "columnDelimiter": self.column_delimiter,
            "resultDelimiter": self.result_delimiter,
            "quoteChar": self.quote_char,
            "wrapColumn": self.wrap_column,
            "prefixText": self.prefix_text,
            "suffixText": self.suffix_text,
        })
    }
}

/// `unescapeDelimiter`.
pub fn unescape_delimiter(raw: &str) -> String {
    raw.replace("\\t", "\t").replace("\\n", "\n").replace("\\r", "\r")
}

/// JS `string.length`.
fn js_len(text: &str) -> usize {
    text.encode_utf16().count()
}

/// `buildDelimitedList(text)`.
pub fn build_delimited_list(text: &str, settings: &DelimitedListSettings) -> String {
    let column_delimiter = unescape_delimiter(&settings.column_delimiter);
    let result_delimiter = &settings.result_delimiter;
    let quote = &settings.quote_char;

    let items: Vec<&str> = text
        .split(column_delimiter.as_str())
        .map(|s| s.trim_matches(crate::sql::tokens::is_js_space))
        .filter(|s| !s.is_empty())
        .collect();
    if items.is_empty() {
        return String::new();
    }
    let wrapped: Vec<String> = items
        .iter()
        .map(|item| format!("{quote}{}{item}{}{quote}", settings.prefix_text, settings.suffix_text))
        .collect();

    let mut lines: Vec<String> = Vec::new();
    let mut current = String::new();
    for (i, piece) in wrapped.iter().enumerate() {
        let separator = if i > 0 { result_delimiter.as_str() } else { "" };
        if i == 0 {
            current = piece.clone();
        } else if (js_len(&current) + js_len(separator) + js_len(piece)) as f64 > settings.wrap_column
            && !current.is_empty()
        {
            // The next line starts after the result delimiter that ends this one.
            lines.push(format!("{current}{result_delimiter}"));
            current = piece.clone();
        } else {
            current.push_str(separator);
            current.push_str(piece);
        }
    }
    if !current.is_empty() {
        lines.push(current);
    }
    lines.join("\n")
}

/// The dialog's preview: empty for blank text.
pub fn preview(text: &str, settings: &DelimitedListSettings) -> String {
    if text.trim_matches(crate::sql::tokens::is_js_space).is_empty() {
        return String::new();
    }
    build_delimited_list(text, settings)
}

/// `replaceSelectedEditorText(view, result)` (`queryEditorTextEdits.ts`): the main selection becomes
/// `insert` and the caret goes after it; `None` without a selection.
pub fn replace_selected_text(selection: &Selection, insert: &str) -> Option<CommandResult> {
    let main = selection.main_range();
    if main.is_empty() {
        return None;
    }
    Some(CommandResult {
        edits: vec![Edit::replace(main.range(), insert)],
        selection: Selection::cursor(main.from() + insert.len()),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_settings_quote_and_comma_separate() {
        assert_eq!(build_delimited_list("a\nb\nc", &DelimitedListSettings::default()), "'a','b','c'");
    }

    #[test]
    fn long_lists_wrap_after_the_delimiter() {
        // `'aaaa','bbbb'` is 13 columns, past the limit of 14 only from the third piece on.
        let settings = DelimitedListSettings { wrap_column: 14.0, ..Default::default() };
        assert_eq!(build_delimited_list("aaaa\nbbbb\ncccc", &settings), "'aaaa','bbbb',\n'cccc'");
        let narrow = DelimitedListSettings { wrap_column: 10.0, ..Default::default() };
        assert_eq!(build_delimited_list("aaaa\nbbbb\ncccc", &narrow), "'aaaa',\n'bbbb',\n'cccc'");
    }

    #[test]
    fn escapes_and_blank_text() {
        let settings = DelimitedListSettings { column_delimiter: "\\t".into(), ..Default::default() };
        assert_eq!(build_delimited_list("x\ty", &settings), "'x','y'");
        assert_eq!(preview("   ", &settings), "");
    }

    #[test]
    fn settings_round_trip_and_merge_over_defaults() {
        let stored = json!({"quoteChar": "\"", "wrapColumn": 20});
        let settings = DelimitedListSettings::from_value(Some(&stored));
        assert_eq!(
            (settings.quote_char.as_str(), settings.wrap_column, settings.result_delimiter.as_str()),
            ("\"", 20.0, ",")
        );
        assert_eq!(DelimitedListSettings::from_value(Some(&settings.to_value())), settings);
    }
}
