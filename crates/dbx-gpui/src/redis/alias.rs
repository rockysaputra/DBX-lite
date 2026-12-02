//! Redis database aliases and the sidebar's `dbN · alias (count)` labels.
//!
//! Mirrors `lib/redis/redisDatabaseAlias.ts` (RDA) and `setRedisDatabaseAlias`
//! (connectionStore.ts:3623-3629). Database numbers go through JS `Number(...)`, so `"03"`, `" 7 "`
//! and `"1e1"` are databases 3, 7 and 10, and `""` is database 0.

use std::collections::HashMap;

use crate::connections::js;

/// `RedisDatabaseAliases`: database index (canonical decimal) to alias.
pub type Aliases = HashMap<String, String>;

/// `redisDatabaseKey` (RDA:3-6): the canonical index text of a non-negative integer, else `None`.
fn database_key(database: &str) -> Option<String> {
    let index = js::number(database);
    if !index.is_finite() || index.fract() != 0.0 || index < 0.0 {
        return None;
    }
    // `-0 + 0` is `0`; JS prints integers from 1e21 on in exponent form (`1e+21`).
    let index = index + 0.0;
    Some(if index >= 1e21 {
        let text = format!("{index:e}");
        let (mantissa, exponent) = text.split_once('e').unwrap_or((&text, "0"));
        format!("{mantissa}e+{exponent}")
    } else {
        format!("{index}")
    })
}

/// Whether `key` is a canonical array index, which JS `Object.entries` lists first, ascending.
fn array_index(key: &str) -> Option<u32> {
    let canonical = key == "0" || (!key.starts_with('0') && !key.is_empty() && key.bytes().all(|b| b.is_ascii_digit()));
    canonical.then(|| key.parse::<u32>().ok().filter(|index| *index != u32::MAX)).flatten()
}

/// `normalizeRedisDatabaseAliases` (RDA:8-18): keys that parse as integers >= 0 (`"03"` -> `"3"`),
/// trimmed non-empty values. An empty result is Vue's `undefined`.
///
/// Two keys that name one database (`"3"` and `"03"`) keep the later one in JS entry order:
/// canonical indexes ascending, then the others. Their insertion order is not in a `HashMap`, so
/// the others are taken in text order.
pub fn normalize_aliases(value: &Aliases) -> Aliases {
    let mut entries: Vec<(&String, &String)> = value.iter().collect();
    entries.sort_by(|(a, _), (b, _)| match (array_index(a), array_index(b)) {
        (Some(x), Some(y)) => x.cmp(&y),
        (Some(_), None) => std::cmp::Ordering::Less,
        (None, Some(_)) => std::cmp::Ordering::Greater,
        (None, None) => a.cmp(b),
    });
    let mut aliases = Aliases::new();
    for (database, alias) in entries {
        let alias = js::trim(alias);
        if let (Some(key), false) = (database_key(database), alias.is_empty()) {
            aliases.insert(key, alias.to_string());
        }
    }
    aliases
}

/// `redisDatabaseAlias` (RDA:20-23): the trimmed alias of a database, `None` when missing or blank.
pub fn alias_of(aliases: &Aliases, db: &str) -> Option<String> {
    let key = database_key(db)?;
    aliases.get(&key).map(|alias| js::trim(alias)).filter(|alias| !alias.is_empty()).map(str::to_string)
}

/// `redisDatabaseLabel` (RDA:25-30) over an alias already looked up: `db3 · alias (123)`.
pub fn label_for(db: &str, alias: Option<&str>, total_keys: Option<u64>) -> String {
    let key = database_key(db).unwrap_or_else(|| db.to_string());
    let name = match alias.filter(|alias| !alias.is_empty()) {
        Some(alias) => format!("db{key} · {alias}"),
        None => format!("db{key}"),
    };
    match total_keys {
        Some(total) => format!("{name} ({total})"),
        None => name,
    }
}

/// `redisDatabaseLabel`: `db3 · alias (123)`, `db3 (123)`, `db3 · alias` or `db3`.
pub fn database_label(db: &str, aliases: &Aliases, total_keys: Option<u64>) -> String {
    label_for(db, alias_of(aliases, db).as_deref(), total_keys)
}

/// `setRedisDatabaseAlias`' map edit (CS:3623-3629): a trimmed non-empty alias sets the database,
/// anything else deletes it; the result is normalized.
pub fn with_alias(aliases: &Aliases, db: u32, alias: Option<&str>) -> Aliases {
    let mut next = aliases.clone();
    let key = db.to_string();
    match alias.map(js::trim).filter(|alias| !alias.is_empty()) {
        Some(alias) => next.insert(key, alias.to_string()),
        None => next.remove(&key),
    };
    normalize_aliases(&next)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn map(pairs: &[(&str, &str)]) -> Aliases {
        pairs.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect()
    }

    #[test]
    fn normalizes_keys_and_trims_values() {
        let input = map(&[("0", "  default  "), ("03", " orders "), ("invalid", "ignored"), ("4", "")]);
        assert_eq!(normalize_aliases(&input), map(&[("0", "default"), ("3", "orders")]));
        assert!(normalize_aliases(&map(&[("0", " ")])).is_empty());
    }

    #[test]
    fn database_keys_follow_js_number() {
        assert_eq!(database_key("03").as_deref(), Some("3"));
        assert_eq!(database_key(" 7 ").as_deref(), Some("7"));
        assert_eq!(database_key("").as_deref(), Some("0"));
        assert_eq!(database_key("-0").as_deref(), Some("0"));
        assert_eq!(database_key("1e1").as_deref(), Some("10"));
        assert_eq!(database_key("0x10").as_deref(), Some("16"));
        assert_eq!(database_key("1e21").as_deref(), Some("1e+21"));
        for bad in ["-1", "1.5", "x", "NaN", "Infinity", "inf"] {
            assert_eq!(database_key(bad), None, "{bad}");
        }
    }

    #[test]
    fn colliding_keys_keep_the_later_one_in_js_order() {
        // `Object.entries` lists "3" before "03".
        assert_eq!(normalize_aliases(&map(&[("3", "a"), ("03", "b")])), map(&[("3", "b")]));
    }

    #[test]
    fn with_alias_sets_and_deletes() {
        let base = map(&[("3", "orders")]);
        assert_eq!(with_alias(&base, 0, Some("  main ")), map(&[("0", "main"), ("3", "orders")]));
        assert_eq!(with_alias(&base, 3, Some("  ")), Aliases::new());
        assert_eq!(with_alias(&base, 3, None), Aliases::new());
        assert_eq!(with_alias(&base, 7, None), base);
    }

    #[test]
    fn labels_follow_the_spec() {
        assert_eq!(database_label("3", &map(&[("3", "orders")]), Some(128)), "db3 · orders (128)");
        assert_eq!(database_label("0", &Aliases::new(), Some(0)), "db0 (0)");
        assert_eq!(database_label("2", &map(&[("2", "cache")]), None), "db2 · cache");
        assert_eq!(database_label("abc", &Aliases::new(), None), "dbabc");
    }
}
