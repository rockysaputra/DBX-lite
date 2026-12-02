//! Function lists per dialect: the built-in signatures (SC:828-1177, SC:5053-5068), the English
//! descriptions (SC:749 `getFunctionDescriptions`), and the ClickHouse registry with its aggregate
//! combinators (`lib/sql/clickhouse/functionRegistry.ts`, `aggregateCombinators.ts`).

use std::collections::HashMap;

use super::data::{data, ClickHouseFunction};
use super::OrderedMap;

/// `activeFunctionSignatures(databaseType)`, in Map order.
pub fn active_function_signatures(database_type: Option<&str>) -> OrderedMap<Vec<String>> {
    let d = data();
    let common = if database_type == Some("cloudflare-d1") {
        &d.cloudflare_d1_common_function_names
    } else {
        &d.common_sql_function_names
    };
    let mut signatures: OrderedMap<Vec<String>> = d
        .sql_function_signatures
        .iter()
        .filter(|(name, _)| database_type.is_none() || common.contains(name))
        .cloned()
        .collect();
    let database = match database_type {
        Some("mysql") => Some(&d.mysql_function_signatures),
        Some("postgres") => Some(&d.postgres_function_signatures),
        Some("sqlite" | "rqlite" | "turso") => Some(&d.sqlite_function_signatures),
        Some("sqlserver") => Some(&d.sqlserver_function_signatures),
        Some("manticoresearch") => Some(&d.manticore_function_signatures),
        Some("doris" | "starrocks") => Some(&d.doris_function_signatures),
        _ => None,
    };
    if database_type == Some("cloudflare-d1") {
        for (name, parameters) in d.sqlite_function_signatures.iter().filter(|(name, _)| name != "NOW") {
            signatures.insert(name.clone(), parameters.clone());
        }
    }
    if let Some(database) = database {
        for (name, parameters) in database {
            signatures.insert(name.clone(), parameters.clone());
        }
    }
    signatures
}

/// `activeFunctionDescriptions`: Doris / StarRocks ship their own.
pub fn active_function_description(database_type: Option<&str>, name: &str) -> Option<&'static str> {
    matches!(database_type, Some("doris" | "starrocks"))
        .then(|| data().doris_function_docs.get(name).map(String::as_str))
        .flatten()
}

const DEFAULT_DESCRIPTIONS: &[(&str, &str)] = &[
    ("COUNT", "Returns the number of rows"),
    ("SUM", "Returns the sum of a numeric column"),
    ("AVG", "Returns the average of a numeric column"),
    ("MIN", "Returns the minimum value"),
    ("MAX", "Returns the maximum value"),
    ("GROUP_CONCAT", "Concatenates group values into a string"),
    ("STRING_AGG", "Concatenates strings in a group"),
    ("CONCAT", "Concatenates multiple strings"),
    ("CONCAT_WS", "Concatenates strings with a separator"),
    ("SUBSTRING", "Extracts a substring"),
    ("REPLACE", "Replaces content in a string"),
    ("TRIM", "Removes leading and trailing spaces"),
    ("UPPER", "Converts to uppercase"),
    ("LOWER", "Converts to lowercase"),
    ("LENGTH", "Returns string length"),
    ("REGEXP_REPLACE", "Replaces using a regular expression"),
    ("DATE_FORMAT", "Formats a date with a pattern"),
    ("DATEDIFF", "Calculates the difference between two dates"),
    ("DATE_ADD", "Adds to a date"),
    ("DATE_SUB", "Subtracts from a date"),
    ("EXTRACT", "Extracts a part from a date"),
    ("NOW", "Returns the current date and time"),
    ("CURRENT_DATE", "Returns the current date"),
    ("CURRENT_TIME", "Returns the current time"),
    ("CURRENT_TIMESTAMP", "Returns the current date and time"),
    ("CURDATE", "Returns the current date"),
    ("CURTIME", "Returns the current time"),
    ("LOCALTIME", "Returns the current local time"),
    ("LOCALTIMESTAMP", "Returns the current local date and time"),
    ("UTC_DATE", "Returns the current UTC date"),
    ("UTC_TIME", "Returns the current UTC time"),
    ("UTC_TIMESTAMP", "Returns the current UTC date and time"),
    ("SYSDATE", "Returns the current date and time"),
    ("DATE", "Extracts the date part"),
    ("TIME", "Extracts the time part"),
    ("TIMESTAMPDIFF", "Returns the difference between two datetimes"),
    ("YEAR", "Extracts the year"),
    ("MONTH", "Extracts the month"),
    ("DAY", "Extracts the day"),
    ("HOUR", "Extracts the hour"),
    ("MINUTE", "Extracts the minute"),
    ("SECOND", "Extracts the second"),
    ("DAYOFWEEK", "Returns the weekday index"),
    ("DAYOFYEAR", "Returns the day of year"),
    ("LAST_DAY", "Returns the last day of the month"),
    ("STR_TO_DATE", "Converts a string to a date"),
    ("IF", "Returns a value based on a condition"),
    ("LEFT", "Returns the leftmost characters"),
    ("RIGHT", "Returns the rightmost characters"),
    ("SUBSTRING_INDEX", "Returns a substring before a delimiter count"),
    ("CHAR_LENGTH", "Returns the character length"),
    ("INSTR", "Returns the position of a substring"),
    ("LOCATE", "Returns the position of a substring"),
    ("LPAD", "Left-pads a string to a length"),
    ("RPAD", "Right-pads a string to a length"),
    ("FIND_IN_SET", "Returns the index in a comma-separated list"),
    ("RAND", "Returns a random floating-point value"),
    ("MD5", "Returns the MD5 hash"),
    ("SHA1", "Returns the SHA1 hash"),
    ("SHA2", "Returns the SHA2 hash"),
    ("ROUND", "Rounds to the specified precision"),
    ("FLOOR", "Rounds down"),
    ("CEIL", "Rounds up"),
    ("ABS", "Returns the absolute value"),
    ("MOD", "Returns the remainder"),
    ("COALESCE", "Returns the first non-NULL argument"),
    ("IFNULL", "Returns an alternate value when NULL"),
    ("NULLIF", "Returns NULL when values are equal"),
    ("CAST", "Converts an expression to a specified type"),
    ("JSON_EXTRACT", "Extracts a value from JSON"),
    ("JSON_VALUE", "Extracts a scalar value from JSON"),
    ("JSON_OBJECT", "Creates a JSON object"),
    ("JSON_ARRAY", "Creates a JSON array"),
];

/// The names `getFunctionDescriptions` covers (the i18n keys `editor.completion.functionDescriptions.*`).
pub fn description_names() -> impl Iterator<Item = &'static str> {
    DEFAULT_DESCRIPTIONS.iter().map(|(name, _)| *name)
}

/// `getFunctionDescriptions(t)`: a translated description, else the English one.
pub fn function_descriptions(translated: &HashMap<String, String>) -> HashMap<&'static str, String> {
    DEFAULT_DESCRIPTIONS
        .iter()
        .map(|(name, fallback)| {
            let text =
                translated.get(*name).filter(|text| !text.is_empty()).cloned().unwrap_or_else(|| fallback.to_string());
            (*name, text)
        })
        .collect()
}

// ---------------------------------------------------------------------------------------------
// ClickHouse
// ---------------------------------------------------------------------------------------------

/// A function from the registry or the combinator generator.
#[derive(Debug, Clone)]
pub struct ClickHouseCandidate<'a> {
    pub definition: &'a ClickHouseFunction,
    /// The generated name (`base + combinators`), or the definition's name.
    pub name: String,
    /// The generated signatures, or the definition's.
    pub signatures: Vec<Vec<Vec<String>>>,
    pub generated: bool,
}

fn registry_search<'a>(prefix: &str, limit: usize, kind: Option<&str>) -> Vec<ClickHouseCandidate<'a>> {
    let normalized = prefix.to_lowercase();
    data()
        .clickhouse_ordered
        .iter()
        .filter(|definition| kind.is_none_or(|kind| definition.kind == kind))
        .filter(|definition| {
            std::iter::once(&definition.name)
                .chain(definition.aliases.iter())
                .any(|key| key.to_lowercase().starts_with(&normalized))
        })
        .take(limit)
        .map(|definition| ClickHouseCandidate {
            definition,
            name: definition.name.clone(),
            signatures: definition.signatures.clone(),
            generated: definition.generated == Some(true),
        })
        .collect()
}

const COMBINATOR_SEQUENCES_LEN: usize = 4 * 2 * 3 * 2 * 5 - 1 + 2 * 5;

fn combinator_sequences() -> &'static [Vec<&'static str>] {
    static SEQUENCES: std::sync::OnceLock<Vec<Vec<&'static str>>> = std::sync::OnceLock::new();
    SEQUENCES.get_or_init(|| {
        let mut sequences = Vec::with_capacity(COMBINATOR_SEQUENCES_LEN);
        for collection in [None, Some("Array"), Some("Map"), Some("ForEach")] {
            for distinct in [false, true] {
                for fallback in [None, Some("OrDefault"), Some("OrNull")] {
                    for conditional in [false, true] {
                        for terminal in [None, Some("SimpleState"), Some("State"), Some("Merge"), Some("MergeState")] {
                            let mut sequence = Vec::new();
                            sequence.extend(collection);
                            if distinct {
                                sequence.push("Distinct");
                            }
                            sequence.extend(fallback);
                            if conditional {
                                sequence.push("If");
                            }
                            sequence.extend(terminal);
                            if !sequence.is_empty() {
                                sequences.push(sequence);
                            }
                        }
                    }
                }
            }
        }
        for conditional in [false, true] {
            for terminal in [None, Some("SimpleState"), Some("State"), Some("Merge"), Some("MergeState")] {
                let mut sequence = vec!["Resample"];
                if conditional {
                    sequence.push("If");
                }
                sequence.extend(terminal);
                sequences.push(sequence);
            }
        }
        sequences
    })
}

fn transform_last(
    mut groups: Vec<Vec<String>>,
    transform: impl FnOnce(Vec<String>) -> Vec<String>,
) -> Vec<Vec<String>> {
    if let Some(last) = groups.pop() {
        groups.push(transform(last));
    }
    groups
}

/// `applyCombinator` on one signature's parameter groups.
fn apply_combinator(groups: Vec<Vec<String>>, combinator: &str) -> Vec<Vec<String>> {
    match combinator {
        "Array" | "ForEach" => transform_last(groups, |group| {
            group
                .iter()
                .enumerate()
                .map(|(index, parameter)| {
                    if parameter.starts_with("...") {
                        "...arrays".to_string()
                    } else if index == 0 {
                        "array".to_string()
                    } else {
                        format!("array_{}", index + 1)
                    }
                })
                .collect()
        }),
        "Map" => transform_last(groups, |_| vec!["map".to_string()]),
        "If" => transform_last(groups, |mut group| {
            group.push("condition".to_string());
            group
        }),
        "Resample" => {
            let mut transformed = transform_last(groups, |mut group| {
                group.push("resampling_key".to_string());
                group
            });
            let at = transformed.len().saturating_sub(1);
            transformed.insert(at, vec!["start".to_string(), "end".to_string(), "step".to_string()]);
            transformed
        }
        "Merge" | "MergeState" => transform_last(groups, |_| vec!["state".to_string()]),
        _ => groups,
    }
}

/// `generateAggregateCombinatorCandidates(prefix, limit)`.
fn combinator_candidates<'a>(prefix: &str, limit: usize) -> Vec<ClickHouseCandidate<'a>> {
    let mut results = Vec::new();
    if limit == 0 {
        return results;
    }
    let normalized = prefix.to_lowercase();
    for base in &data().clickhouse_aggregates {
        if base.combinators == Some(false) {
            continue;
        }
        let base_name = base.name.to_lowercase();
        if !normalized.is_empty() && !base_name.starts_with(&normalized) && !normalized.starts_with(&base_name) {
            continue;
        }
        for sequence in combinator_sequences() {
            let name = format!("{}{}", base.name, sequence.concat());
            if !name.to_lowercase().starts_with(&normalized) {
                continue;
            }
            let signatures = base
                .signatures
                .iter()
                .map(|groups| {
                    sequence.iter().fold(groups.clone(), |groups, combinator| apply_combinator(groups, combinator))
                })
                .collect();
            results.push(ClickHouseCandidate { definition: base, name, signatures, generated: true });
            if results.len() == limit {
                return results;
            }
        }
    }
    results
}

/// `searchClickHouseFunctions(prefix, limit, kind)`.
pub fn search_clickhouse_functions<'a>(prefix: &str, limit: usize, kind: Option<&str>) -> Vec<ClickHouseCandidate<'a>> {
    let mut direct = registry_search(prefix, limit, kind);
    if direct.len() >= limit || kind.is_some_and(|kind| kind != "aggregate") {
        return direct;
    }
    let remaining = limit - direct.len();
    direct.extend(combinator_candidates(prefix, remaining));
    direct.truncate(limit);
    direct
}

impl ClickHouseCandidate<'_> {
    /// `formatFunctionSignatureApply`.
    pub fn apply(&self, omit_opening_paren: bool) -> String {
        if omit_opening_paren {
            return self.name.clone();
        }
        let preferred = self.definition.preferred_signature.unwrap_or(0);
        let groups = self.signatures.get(preferred).cloned().unwrap_or_default();
        let mut apply = self.name.clone();
        for group in groups {
            let fields: Vec<String> = group
                .iter()
                .filter(|parameter| !parameter.ends_with('?'))
                .map(|parameter| format!("${{{parameter}}}"))
                .collect();
            apply.push_str(&format!("({})", fields.join(", ")));
        }
        apply
    }

    /// `clickHouseFunctionDetail`.
    pub fn detail(&self) -> String {
        let status = match self.definition.status.as_deref() {
            Some(status) if status != "stable" => format!(" · {status}"),
            _ => String::new(),
        };
        let overloads =
            if self.signatures.len() > 1 { format!(" · {} overloads", self.signatures.len()) } else { String::new() };
        format!("ClickHouse · {}{overloads}{status}", self.definition.category)
    }
}
