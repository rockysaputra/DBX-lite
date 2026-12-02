//! `lib/redis/redisKeyTemplates.ts`: the key-search templates (`user:{$id}`) a connection or the Data settings
//! offer under the search input.

use serde_json::Value;

use crate::redis::keylist::pattern::js_trim;

fn dedupe_trimmed<'a>(lines: impl IntoIterator<Item = &'a str>) -> Vec<String> {
    let mut seen = std::collections::HashSet::new();
    let mut templates = Vec::new();
    for line in lines {
        let template = js_trim(line);
        if template.is_empty() || !seen.insert(template.to_string()) {
            continue;
        }
        templates.push(template.to_string());
    }
    templates
}

/// `normalizeRedisKeyTemplates` over a list: trimmed, empty ones dropped, duplicates dropped, order kept.
pub fn normalize_templates(items: &[String]) -> Vec<String> {
    dedupe_trimmed(items.iter().map(String::as_str))
}

/// `normalizeRedisKeyTemplates` over any stored value: text splits at `\r?\n`, an array keeps its strings,
/// anything else is empty.
pub fn normalize_templates_value(value: &Value) -> Vec<String> {
    match value {
        Value::String(text) => dedupe_trimmed(text.split('\n').map(|line| line.strip_suffix('\r').unwrap_or(line))),
        Value::Array(items) => dedupe_trimmed(items.iter().filter_map(Value::as_str)),
        _ => Vec::new(),
    }
}

/// `resolveRedisKeyTemplates`: a connection list with at least one template overrides the global list.
pub fn resolve_templates(connection: &[String], global: &[String]) -> Vec<String> {
    let from_connection = normalize_templates(connection);
    if from_connection.is_empty() {
        normalize_templates(global)
    } else {
        from_connection
    }
}

/// `filterRedisKeyTemplates`: all of them for a blank query, else a case-insensitive `contains` of the trimmed
/// query.
pub fn filter_templates(templates: &[String], query: &str) -> Vec<String> {
    let query = js_trim(query).to_lowercase();
    if query.is_empty() {
        return templates.to_vec();
    }
    templates.iter().filter(|template| template.to_lowercase().contains(&query)).cloned().collect()
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn text_splits_on_crlf_and_arrays_keep_strings() {
        assert_eq!(normalize_templates_value(&json!("a\r\nb\n\na\r\n")), ["a", "b"]);
        assert_eq!(normalize_templates_value(&json!([1, "ok", null, " ok "])), ["ok"]);
        assert!(normalize_templates_value(&Value::Null).is_empty());
    }

    #[test]
    fn a_blank_connection_list_inherits_the_global_one() {
        let blank = vec!["  ".to_string(), String::new()];
        assert_eq!(resolve_templates(&blank, &["g".to_string()]), ["g"]);
        assert_eq!(resolve_templates(&["c".to_string()], &["g".to_string()]), ["c"]);
    }
}
