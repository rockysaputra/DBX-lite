//! Runtime translations backed by the JSON tables generated from the Vue
//! locales (`scripts/gpui/generate-i18n.mjs`). Missing keys fall back to
//! English at generation time, as vue-i18n's `fallbackLocale: "en"` does; a key
//! absent everywhere renders as the key itself.

pub mod backend_errors;
pub mod format;
pub mod locale;

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};

use gpui_kit::{App, Global, SharedString};

pub use locale::{detect_locale, Locale};

/// A `t(key, {named})` for code that runs without an `App` (the pure connection helpers).
pub type Translate<'a> = &'a dyn Fn(&str, &[(&str, &str)]) -> String;

/// Active locale and its parsed table. Only one table is held at a time; a clone shares it (code
/// that needs a [`Translate`] while it mutates entities takes a clone).
#[derive(Clone)]
pub struct I18n {
    locale: Locale,
    table: Arc<HashMap<String, String>>,
}

impl Global for I18n {}

impl I18n {
    pub fn new(locale: Locale) -> I18n {
        I18n { locale, table: parse(locale) }
    }

    pub fn locale(&self) -> Locale {
        self.locale
    }

    pub fn set_locale(&mut self, locale: Locale) {
        if locale != self.locale {
            self.table = parse(locale);
            self.locale = locale;
        }
    }

    pub fn lookup(&self, key: &str) -> Option<&str> {
        self.table.get(key).map(String::as_str)
    }

    /// [`t_args`] against this table; usable as a [`Translate`].
    pub fn translate(&self, key: &str, args: &[(&str, &str)]) -> String {
        render(self.lookup(key), key, args)
    }
}

fn render(message: Option<&str>, key: &str, args: &[(&str, &str)]) -> String {
    let n = ["count", "n"]
        .iter()
        .find_map(|name| args.iter().find(|(k, _)| k == name))
        .and_then(|(_, v)| v.parse::<i64>().ok())
        .unwrap_or(1);
    match message {
        Some(s) => format::interpolate(format::select_plural(s, n), args),
        None => key.to_string(),
    }
}

fn parse(locale: Locale) -> Arc<HashMap<String, String>> {
    Arc::new(serde_json::from_str(locale.table_json()).expect("embedded locale table is valid JSON"))
}

fn warn_missing(key: &str) {
    static SEEN: Mutex<Option<HashSet<String>>> = Mutex::new(None);
    if let Ok(mut seen) = SEEN.lock() {
        if seen.get_or_insert_with(HashSet::new).insert(key.to_string()) {
            eprintln!("[DBX][i18n] missing key: {key}");
        }
    }
}

fn resolve<'a>(cx: &'a App, key: &str) -> Option<&'a str> {
    // No I18n global installed (e.g. before startup wiring): not a missing key.
    let i18n = cx.try_global::<I18n>()?;
    let found = i18n.lookup(key);
    if found.is_none() {
        warn_missing(key);
    }
    found
}

/// `t(key)`. Like vue-i18n, a message containing `|` renders its plural form
/// for n = 1 (`pluralDefault`); use [`tn`] when a real count is available.
pub fn t(cx: &App, key: &str) -> SharedString {
    t_args(cx, key, &[])
}

/// `t(key, {named})`. As in vue-i18n 11, a named `count` (else `n`) that parses
/// as an integer also selects the plural form; otherwise n = 1.
pub fn t_args(cx: &App, key: &str, args: &[(&str, &str)]) -> SharedString {
    render(resolve(cx, key), key, args).into()
}

/// `t(key, n)`; `{count}` and `{n}` are bound to `n` unless supplied.
pub fn tn(cx: &App, key: &str, n: i64, args: &[(&str, &str)]) -> SharedString {
    let Some(s) = resolve(cx, key) else {
        return key.to_string().into();
    };
    let num = n.to_string();
    let mut all: Vec<(&str, &str)> = args.to_vec();
    for name in ["count", "n"] {
        if !all.iter().any(|(k, _)| *k == name) {
            all.push((name, num.as_str()));
        }
    }
    format::interpolate(format::select_plural(s, n), &all).into()
}

#[cfg(test)]
mod tests {
    use super::format::{interpolate, select_plural};
    use super::*;

    #[test]
    fn locales_match_index_ts() {
        let src = include_str!("../../../../apps/desktop/src/i18n/index.ts");
        let decl = src.find("supportedLocales").unwrap();
        let open = decl + src[decl..].find("= [").unwrap() + 3;
        let list = &src[open..open + src[open..].find("];").unwrap()];
        let codes: Vec<&str> = list.split('"').skip(1).step_by(2).collect();
        let ours: Vec<&str> = Locale::ALL.iter().map(|l| l.code()).collect();
        assert_eq!(codes, ours);
    }

    #[test]
    fn every_locale_has_en_keys() {
        let en = parse(Locale::En);
        for l in Locale::ALL {
            let t = parse(l);
            let missing: Vec<_> = en.keys().filter(|k| !t.contains_key(*k)).take(3).collect();
            assert!(missing.is_empty(), "{} lacks {missing:?}", l.code());
        }
    }

    #[test]
    fn ja_new_query_is_translated() {
        assert_eq!(I18n::new(Locale::Ja).lookup("toolbar.newQuery"), Some("新しいクエリ"));
        assert_eq!(I18n::new(Locale::En).lookup("toolbar.newQuery"), Some("New Query"));
    }

    #[test]
    fn set_locale_replaces_table() {
        let mut i = I18n::new(Locale::En);
        i.set_locale(Locale::Ja);
        assert_eq!(i.locale(), Locale::Ja);
        assert_eq!(i.lookup("toolbar.newQuery"), Some("新しいクエリ"));
    }

    #[test]
    fn language_tags_map_like_vue() {
        assert_eq!(Locale::from_language_tag("zh-Hant-HK"), Some(Locale::ZhTw));
        assert_eq!(Locale::from_language_tag("zh_CN"), Some(Locale::ZhCn));
        assert_eq!(Locale::from_language_tag("pt-PT"), Some(Locale::PtBr));
        assert_eq!(Locale::from_language_tag("en-GB"), Some(Locale::En));
        assert_eq!(Locale::from_language_tag("fr"), None);
    }

    #[test]
    fn detect_falls_back_to_en() {
        assert_eq!(detect_locale(&["fr-FR".into()]), Locale::En);
        assert_eq!(detect_locale(&["fr-FR".into(), "ja-JP".into()]), Locale::Ja);
    }

    #[test]
    fn missing_key_returns_key_and_missing_arg_renders_empty() {
        assert_eq!(I18n::new(Locale::En).lookup("no.such.key"), None);
        // vue-i18n 11.4.4: t("k") with "Show {count} more" -> "Show  more".
        assert_eq!(interpolate("Show {count} more...", &[]), "Show  more...");
        assert_eq!(interpolate("Show {count} more", &[("count", "3")]), "Show 3 more");
    }

    #[test]
    fn literal_escapes_unescaped() {
        assert_eq!(interpolate("Type {'@'} to mention", &[]), "Type @ to mention");
    }

    // Expected strings below are from vue-i18n 11.4.4 (apps/desktop node_modules),
    // t(key) / t(key, {count}) / t(key, n), en messages.
    const SNIPPET_HINT: &str = "Use {'${number:default text}'} to create an editable placeholder. Placeholders with the same number stay linked; for example:";
    const TABLE_FILTER_HINT: &str =
        "Matches full table names with regex. Do not type /.../. ^ means starts with, $ means ends with, | means or.";
    const RUNNING: &str = "{count} statement running | {count} statements running";

    #[test]
    fn literal_containing_closing_brace() {
        assert_eq!(
            interpolate(SNIPPET_HINT, &[]),
            "Use ${number:default text} to create an editable placeholder. Placeholders with the same number stay linked; for example:"
        );
    }

    #[test]
    fn pipe_without_count_matches_vue_plural_default() {
        // Vue: t("schemaDiff.tableFilterHint") renders form 0 (n = 1) only.
        let p = select_plural(TABLE_FILTER_HINT, 1);
        assert_eq!(
            p,
            "Matches full table names with regex. Do not type /.../. ^ means starts with, $ means ends with,"
        );
        // Vue: t(key, 0) and t(key, 2) render form 1.
        assert_eq!(select_plural(TABLE_FILTER_HINT, 0), "means or.");
        assert_eq!(select_plural(TABLE_FILTER_HINT, 2), "means or.");
        // Vue: t("editor.statementExecutionRunning") (no count) -> " statement running".
        assert_eq!(interpolate(select_plural(RUNNING, 1), &[]), " statement running");
    }

    #[test]
    fn counted_plural_matches_vue() {
        let f = |n: i64| {
            let num = n.to_string();
            interpolate(select_plural(RUNNING, n), &[("count", &num), ("n", &num)])
        };
        assert_eq!(f(0), "0 statements running");
        assert_eq!(f(1), "1 statement running");
        assert_eq!(f(2), "2 statements running");
    }

    #[test]
    fn plural_choice() {
        assert_eq!(select_plural("a | b", 1), "a");
        assert_eq!(select_plural("a | b", 2), "b");
        assert_eq!(select_plural("a | b", 0), "b");
        assert_eq!(select_plural("z | o | m", 0), "z");
        assert_eq!(select_plural("z | o | m", 1), "o");
        assert_eq!(select_plural("z | o | m", 5), "m");
    }
}
