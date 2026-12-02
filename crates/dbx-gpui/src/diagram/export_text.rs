//! The text exports of the ER diagram: JSON, DBML and Mermaid, the file names and the PNG scale rule
//! (plan P4.5 Task 7). Pure (no GPUI types). Ports `lib/export/diagramFormats.ts` (`DF:`), recorded by
//! `scripts/gpui/diagram-parity.mjs` (sections `formats` and `pngScale`) into
//! `tests/fixtures/diagram-parity.json`.

use std::collections::BTreeMap;
use std::sync::OnceLock;

use regex::Regex;
use serde_json::{json, Map, Value};

use super::dialog::DiagramExportFormat;
use super::model::{Cardinality, CustomRelationship, DiagramLayer, DiagramPosition, DiagramRelationship, DiagramTable};
use crate::explain::js::json_stringify_pretty;

/// `MAX_PNG_CANVAS_SIDE` (`DF:145`).
pub const MAX_PNG_CANVAS_SIDE: f64 = 16384.;
/// `MAX_PNG_CANVAS_AREA` (`DF:146`).
pub const MAX_PNG_CANVAS_AREA: f64 = MAX_PNG_CANVAS_SIDE * MAX_PNG_CANVAS_SIDE;
/// `MIN_PNG_EXPORT_SCALE` (`DF:150`).
pub const MIN_PNG_EXPORT_SCALE: f64 = 0.05;

/// JS `\s` (and `String.prototype.trim`): the white space set of ECMAScript, which is not Rust's
/// `char::is_whitespace` (U+0085 is not JS white space, U+FEFF is).
pub fn js_is_space(c: char) -> bool {
    matches!(
        c,
        '\t' | '\n' | '\u{b}' | '\u{c}' | '\r' | ' ' | '\u{a0}' | '\u{1680}' | '\u{2000}'
            ..='\u{200a}' | '\u{2028}' | '\u{2029}' | '\u{202f}' | '\u{205f}' | '\u{3000}' | '\u{feff}'
    )
}

/// `fileToken` (`DF:38`): trimmed, every run outside `[\p{L}\p{N}._-]` becomes `-`, runs of `-` collapse and the
/// ends lose theirs.
fn file_token(value: &str) -> String {
    static OUTSIDE: OnceLock<Regex> = OnceLock::new();
    let outside = OUTSIDE.get_or_init(|| Regex::new(r"[^\p{L}\p{N}._-]+").expect("static pattern"));
    let trimmed = value.trim_matches(js_is_space);
    let replaced = outside.replace_all(trimmed, "-");
    let mut collapsed = String::with_capacity(replaced.len());
    for c in replaced.chars() {
        if c == '-' && collapsed.ends_with('-') {
            continue;
        }
        collapsed.push(c);
    }
    collapsed.trim_matches('-').to_string()
}

/// `diagramExportFileName` (`DF:78`).
pub fn diagram_export_file_name(
    connection_name: &str,
    database: &str,
    mode_is_engineering: bool,
    format: DiagramExportFormat,
) -> String {
    let context: Vec<String> =
        [connection_name, database].iter().map(|v| file_token(v)).filter(|v| !v.is_empty()).collect();
    let mode_suffix = if mode_is_engineering { "engineering-er" } else { "table-structure" };
    let ext = match format {
        DiagramExportFormat::Svg => "svg",
        DiagramExportFormat::Png => "png",
        DiagramExportFormat::Json => "json",
        DiagramExportFormat::Dbml => "dbml",
        DiagramExportFormat::Mermaid => "mmd",
    };
    let kind = match format {
        DiagramExportFormat::Svg | DiagramExportFormat::Png => mode_suffix,
        DiagramExportFormat::Json => "diagram",
        DiagramExportFormat::Dbml => "schema",
        DiagramExportFormat::Mermaid => "er",
    };
    let mut parts = vec!["dbx".to_string()];
    if context.is_empty() {
        parts.push("diagram".to_string());
    } else {
        parts.extend(context);
    }
    parts.push(kind.to_string());
    format!("{}.{ext}", parts.join("-"))
}

fn is_ident_start(c: char) -> bool {
    c.is_ascii_alphabetic() || c == '_'
}

fn is_ident_part(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '_'
}

/// `/^[A-Za-z_][A-Za-z0-9_]*$/`.
fn is_plain_ident(name: &str) -> bool {
    let mut chars = name.chars();
    chars.next().is_some_and(is_ident_start) && chars.all(is_ident_part)
}

/// `quoteIdent` (`DF:46`).
fn quote_ident(name: &str) -> String {
    if is_plain_ident(name) {
        return name.to_string();
    }
    format!("\"{}\"", name.replace('"', "\\\""))
}

/// `mermaidIdent` (`DF:51`): `[^A-Za-z0-9_]` is replaced per UTF-16 code unit, so an astral character gives two.
fn mermaid_ident(name: &str) -> String {
    let mut cleaned = String::with_capacity(name.len());
    for c in name.chars() {
        if is_ident_part(c) {
            cleaned.push(c);
        } else {
            for _ in 0..c.len_utf16() {
                cleaned.push('_');
            }
        }
    }
    if cleaned.is_empty() {
        "entity".to_string()
    } else {
        cleaned
    }
}

/// `/^[A-Za-z_][A-Za-z0-9_]*(?:\([^)]*\))?$/`.
fn is_dbml_plain_type(t: &str) -> bool {
    let mut chars = t.char_indices();
    match chars.next() {
        Some((_, c)) if is_ident_start(c) => {}
        _ => return false,
    }
    let mut rest = "";
    for (i, c) in chars {
        if !is_ident_part(c) {
            rest = &t[i..];
            break;
        }
    }
    if rest.is_empty() {
        return true;
    }
    match rest.strip_prefix('(').and_then(|inner| inner.strip_suffix(')')) {
        Some(inner) => !inner.contains(')'),
        None => false,
    }
}

/// `dbmlType` (`DF:56`).
fn dbml_type(data_type: &str) -> String {
    let trimmed = data_type.trim_matches(js_is_space);
    let t = if trimmed.is_empty() { "varchar" } else { trimmed };
    if is_dbml_plain_type(t) {
        return t.to_string();
    }
    format!("\"{}\"", t.replace('"', "\\\""))
}

fn dbml_ref_op(source: Cardinality, target: Cardinality) -> &'static str {
    match (source, target) {
        (Cardinality::One, Cardinality::One) => "-",
        (Cardinality::Many, Cardinality::Many) => "<>",
        (Cardinality::Many, Cardinality::One) => ">",
        (Cardinality::One, Cardinality::Many) => "<",
    }
}

fn mermaid_cardinality(source: Cardinality, target: Cardinality) -> &'static str {
    match (source, target) {
        (Cardinality::One, Cardinality::One) => "||--||",
        (Cardinality::One, Cardinality::Many) => "||--o{",
        (Cardinality::Many, Cardinality::One) => "}o--||",
        (Cardinality::Many, Cardinality::Many) => "}o--o{",
    }
}

/// `buildDiagramDbml` (`DF:90`).
pub fn build_diagram_dbml(tables: &[DiagramTable], rels: &[DiagramRelationship]) -> String {
    let mut lines: Vec<String> = vec!["// Generated by DBX".into(), String::new()];
    for table in tables {
        lines.push(format!("Table {} {{", quote_ident(&table.name)));
        for column in &table.columns {
            let mut attrs: Vec<&str> = Vec::new();
            if column.is_primary_key {
                attrs.push("pk");
            }
            if !column.is_nullable {
                attrs.push("not null");
            }
            let suffix = if attrs.is_empty() { String::new() } else { format!(" [{}]", attrs.join(", ")) };
            lines.push(format!("  {} {}{suffix}", quote_ident(&column.name), dbml_type(&column.data_type)));
        }
        lines.push("}".into());
        lines.push(String::new());
    }
    for rel in rels {
        let op = dbml_ref_op(rel.source_cardinality, rel.target_cardinality);
        lines.push(format!(
            "Ref: {}.{} {op} {}.{}",
            quote_ident(&rel.source_table),
            quote_ident(&rel.source_column),
            quote_ident(&rel.target_table),
            quote_ident(&rel.target_column)
        ));
    }
    if !rels.is_empty() {
        lines.push(String::new());
    }
    lines.join("\n")
}

/// `buildDiagramMermaid` (`DF:114`).
pub fn build_diagram_mermaid(tables: &[DiagramTable], rels: &[DiagramRelationship]) -> String {
    let mut lines: Vec<String> = vec!["erDiagram".into()];
    for table in tables {
        lines.push(format!("  {} {{", mermaid_ident(&table.name)));
        for column in &table.columns {
            let source = if column.data_type.is_empty() { "unknown" } else { column.data_type.as_str() };
            // `.replace(/\s+/g, "_")` then `.replace(/[^A-Za-z0-9_]/g, "")`: a white space run is one `_`.
            let mut token = String::new();
            let mut in_space = false;
            for c in source.chars() {
                if js_is_space(c) {
                    if !in_space {
                        token.push('_');
                    }
                    in_space = true;
                } else {
                    in_space = false;
                    if is_ident_part(c) {
                        token.push(c);
                    }
                }
            }
            if token.is_empty() {
                token = "unknown".into();
            }
            let key = if column.is_primary_key { " PK" } else { "" };
            lines.push(format!("    {token} {}{key}", mermaid_ident(&column.name)));
        }
        lines.push("  }".into());
    }
    for rel in rels {
        let label = format!("{} -> {}", rel.source_column, rel.target_column).replace('"', "'");
        lines.push(format!(
            "  {} {} {} : \"{label}\"",
            mermaid_ident(&rel.source_table),
            mermaid_cardinality(rel.source_cardinality, rel.target_cardinality),
            mermaid_ident(&rel.target_table)
        ));
    }
    lines.push(String::new());
    lines.join("\n")
}

/// Everything `exportDiagram("json")` writes (`SDD:1913-1942`). `tables` and `relationships` are the visible ones;
/// `positions`, `layers`, `custom` and the match ids are the stored state.
pub struct JsonSnapshot<'a> {
    pub connection_name: &'a str,
    pub database: &'a str,
    pub schema_key: &'a str,
    pub exported_at: &'a str,
    pub tables: &'a [DiagramTable],
    pub relationships: &'a [DiagramRelationship],
    pub positions: &'a BTreeMap<String, DiagramPosition>,
    pub layers: &'a [DiagramLayer],
    pub custom: &'a [CustomRelationship],
    pub match_confirms: &'a [String],
    pub match_ignores: &'a [String],
}

fn to_value<T: serde::Serialize>(value: &T) -> Value {
    serde_json::to_value(value).unwrap_or(Value::Null)
}

/// `positions.value` as a JSON object in insertion order, as `JSON.stringify` writes it (SDD:1935). The store is a
/// `BTreeMap`, so the original insertion order is gone; positions are filled in table order (`applyInitialLayout`,
/// `fillMissingTablePositions`), so the keys of `tables` come first (as `schema.name` or the bare name) and the
/// rest follow sorted.
fn ordered_positions(tables: &[DiagramTable], positions: &BTreeMap<String, DiagramPosition>) -> Value {
    let mut out = Map::new();
    let put = |key: &str, out: &mut Map<String, Value>| {
        if let Some(position) = positions.get(key) {
            if !out.contains_key(key) {
                out.insert(key.to_string(), to_value(position));
            }
        }
    };
    for table in tables {
        if let Some(schema) = table.schema.as_deref().filter(|schema| !schema.is_empty()) {
            put(&format!("{schema}.{}", table.name), &mut out);
        }
        put(&table.name, &mut out);
    }
    for key in positions.keys() {
        put(key, &mut out);
    }
    Value::Object(out)
}

/// `buildDiagramJson` (`DF:86`): `JSON.stringify(snapshot, null, 2)` and a newline. The mode is always `table`.
/// A table's `schema` is omitted when absent (`JSON.stringify` drops `undefined`).
pub fn build_diagram_json(s: &JsonSnapshot) -> String {
    let tables: Vec<Value> = s
        .tables
        .iter()
        .map(|table| {
            let mut out = Map::new();
            out.insert("name".into(), json!(table.name));
            if let Some(schema) = &table.schema {
                out.insert("schema".into(), json!(schema));
            }
            let columns: Vec<Value> = table
                .columns
                .iter()
                .map(|c| json!({ "name": c.name, "dataType": c.data_type, "nullable": c.is_nullable, "primaryKey": c.is_primary_key }))
                .collect();
            let foreign_keys: Vec<Value> = table
                .foreign_keys
                .iter()
                .map(|fk| json!({ "name": fk.name, "column": fk.column, "refTable": fk.ref_table, "refColumn": fk.ref_column }))
                .collect();
            out.insert("columns".into(), Value::Array(columns));
            out.insert("foreignKeys".into(), Value::Array(foreign_keys));
            Value::Object(out)
        })
        .collect();
    let snapshot = json!({
        "meta": {
            "connectionName": s.connection_name,
            "database": s.database,
            "schema": s.schema_key,
            "mode": "table",
            "exportedAt": s.exported_at,
        },
        "tables": tables,
        "relationships": to_value(&s.relationships),
        "positions": ordered_positions(s.tables, s.positions),
        "layers": to_value(&s.layers),
        "customRelationships": to_value(&s.custom),
        "matchConfirms": s.match_confirms,
        "matchIgnores": s.match_ignores,
    });
    format!("{}\n", json_stringify_pretty(&snapshot))
}

/// `resolvePngExportScale` (`DF:152`): the largest scale that keeps both sides and the area inside the canvas
/// limits; the request is returned unchanged for invalid input.
pub fn resolve_png_export_scale(width: f64, height: f64, requested: f64) -> f64 {
    if !width.is_finite()
        || !height.is_finite()
        || width <= 0.
        || height <= 0.
        || !requested.is_finite()
        || requested <= 0.
    {
        return requested;
    }
    let side_scale = (MAX_PNG_CANVAS_SIDE / width).min(MAX_PNG_CANVAS_SIDE / height);
    let area_scale = (MAX_PNG_CANVAS_AREA / (width * height)).sqrt();
    requested.min(side_scale).min(area_scale)
}

/// `new Date(ms).toISOString()` for years 0..=9999: `2026-11-23T10:00:00.000Z` (the crate has no chrono).
pub fn iso_utc_millis(unix_ms: i64) -> String {
    let days = unix_ms.div_euclid(86_400_000);
    let ms_of_day = unix_ms.rem_euclid(86_400_000);
    // Howard Hinnant's `civil_from_days`.
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let year = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = if month <= 2 { year + 1 } else { year };
    let (hour, minute, second, milli) =
        (ms_of_day / 3_600_000, ms_of_day / 60_000 % 60, ms_of_day / 1_000 % 60, ms_of_day % 1_000);
    format!("{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}.{milli:03}Z")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn iso_known_values() {
        assert_eq!(iso_utc_millis(0), "1970-01-01T00:00:00.000Z");
        assert_eq!(iso_utc_millis(951_782_400_000), "2000-02-29T00:00:00.000Z");
        assert_eq!(iso_utc_millis(1_795_428_000_123), "2026-11-23T10:00:00.123Z");
        assert_eq!(iso_utc_millis(-1), "1969-12-31T23:59:59.999Z");
    }

    #[test]
    fn json_positions_follow_table_order_not_alphabetical() {
        let table = |name: &str| DiagramTable {
            name: name.into(),
            schema: None,
            columns: vec![],
            foreign_keys: vec![],
            indexes: vec![],
        };
        let tables = [table("zeta"), table("alpha"), table("mid")];
        let positions: BTreeMap<String, DiagramPosition> = ["alpha", "mid", "zeta", "orphan"]
            .into_iter()
            .map(|name| (name.to_string(), DiagramPosition { x: 1., y: 2. }))
            .collect();
        let json = ordered_positions(&tables, &positions);
        let keys: Vec<&str> = json.as_object().unwrap().keys().map(String::as_str).collect();
        assert_eq!(keys, ["zeta", "alpha", "mid", "orphan"]);
    }

    #[test]
    fn file_token_cases() {
        assert_eq!(file_token("  My DB / prod  "), "My-DB-prod");
        assert_eq!(file_token("--a--b--"), "a-b");
        assert_eq!(file_token("a.b_c-d"), "a.b_c-d");
    }
}
