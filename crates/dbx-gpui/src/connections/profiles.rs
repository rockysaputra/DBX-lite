//! The connection type catalogue: profile defaults, the picker options and their
//! categories, generated from the Vue tables by `scripts/gpui/connection-profiles.mjs`
//! (`types/generated/connectionProfiles.ts`, `lib/connection/liteConnectionOptions.ts`,
//! `dbCategoryMetadata` / `PICKER_SEARCH_ALIASES` in `ConnectionDialog.vue`).

use dbx_core::models::connection::DatabaseType;

use super::profiles_generated::{
    CATEGORY_ORDER, LITE_SPECIALTY, PICKER_OPTIONS, PROFILES, PROFILE_ICONS, SEARCH_ALIASES,
};

/// A `CONNECTION_PROFILES` entry: the defaults a new connection of this type starts with.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ConnectionProfile {
    pub key: &'static str,
    pub db_type: &'static str,
    pub label: &'static str,
    pub icon: &'static str,
    pub port: u16,
    pub user: &'static str,
    pub host: Option<&'static str>,
    pub url_params: Option<&'static str>,
}

/// A `CONNECTION_PICKER_OPTIONS` entry.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PickerOption {
    pub value: &'static str,
    pub label: &'static str,
    pub category: PickerCategory,
}

/// `ConnectionProfileCategory`; the categories Lite never shows stay as `Other(key)`.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum PickerCategory {
    Sql,
    Analytics,
    Lightweight,
    Document,
    Timeseries,
    Other(&'static str),
}

impl PickerCategory {
    /// The i18n key of the category title (`dbCategoryMetadata[].titleKey`).
    pub fn title_key(self) -> &'static str {
        CATEGORY_ORDER
            .iter()
            .find(|(category, _)| *category == self)
            .map(|(_, key)| *key)
            .expect("every picker category is in dbCategoryMetadata")
    }
}

/// `driverProfiles[key]`: every profile, Lite or not (saved connections of any type still load).
pub fn profile(key: &str) -> Option<&'static ConnectionProfile> {
    PROFILES.iter().find(|profile| profile.key == key)
}

/// `iconTypeMap[value] || value`: the `DatabaseIcon` type of a picker option.
pub fn picker_icon_type(value: &str) -> &str {
    PROFILE_ICONS.iter().find(|(key, _)| *key == value).map_or(value, |(_, icon)| *icon)
}

/// `filterLiteConnectionOptions(CONNECTION_PICKER_OPTIONS)`: every SQL option plus the
/// listed specialty databases, in picker order.
pub fn lite_picker_options() -> Vec<&'static PickerOption> {
    PICKER_OPTIONS
        .iter()
        .filter(|option| {
            option.category == PickerCategory::Sql
                || LITE_SPECIALTY
                    .iter()
                    .any(|(category, values)| *category == option.category && values.contains(&option.value))
        })
        .collect()
}

/// `dbCategoryDefinitions` for Lite: categories in `dbCategoryMetadata` order, empty ones dropped.
pub fn lite_categories() -> Vec<(PickerCategory, Vec<&'static PickerOption>)> {
    let options = lite_picker_options();
    CATEGORY_ORDER
        .iter()
        .map(|(category, _)| {
            (*category, options.iter().copied().filter(|option| option.category == *category).collect())
        })
        .filter(|(_, options): &(PickerCategory, Vec<&PickerOption>)| !options.is_empty())
        .collect()
}

/// `filteredDbCategories` (CD:2918-2938): case-insensitive substring match on the option
/// label and value, its profile label and type, the category title and the search aliases.
/// An empty query returns every category.
pub fn picker_search(
    query: &str,
    title: &dyn Fn(PickerCategory) -> String,
) -> Vec<(PickerCategory, Vec<&'static PickerOption>)> {
    let keyword = query.trim().to_lowercase();
    let categories = lite_categories();
    if keyword.is_empty() {
        return categories;
    }
    categories
        .into_iter()
        .map(|(category, options)| {
            let category_title = title(category);
            let matches =
                options.into_iter().filter(|option| matches_option(option, &keyword, &category_title)).collect();
            (category, matches)
        })
        .filter(|(_, options): &(PickerCategory, Vec<&PickerOption>)| !options.is_empty())
        .collect()
}

fn matches_option(option: &PickerOption, keyword: &str, category_title: &str) -> bool {
    let profile = profile(option.value);
    let aliases = SEARCH_ALIASES.iter().find(|(key, _)| *key == option.value).map_or(&[][..], |(_, aliases)| *aliases);
    [option.label, option.value, profile.map_or("", |p| p.label), profile.map_or("", |p| p.db_type), category_title]
        .into_iter()
        .chain(aliases.iter().copied())
        .any(|value| value.to_lowercase().contains(keyword))
}

/// `databaseSelectionForCategory` (`lib/connection/databaseCategoryOptions.ts`): keep the
/// current selection when the category holds it, else select the category's first option.
/// Empty for a category Lite does not show (Vue's `undefined`: keep the selection).
pub fn database_selection_for_category(category: PickerCategory, current: &str) -> &'static str {
    let categories = lite_categories();
    let options = categories.iter().find(|(c, _)| *c == category).map(|(_, options)| options.as_slice()).unwrap_or(&[]);
    options.iter().find(|option| option.value == current).or_else(|| options.first()).map_or("", |option| option.value)
}

/// The `DatabaseType` whose serde name is `id` (`profile.db_type`).
pub fn database_type(id: &str) -> Option<DatabaseType> {
    DatabaseType::ALL.iter().copied().find(|db_type| db_type.as_str() == id)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn values(options: &[&PickerOption]) -> Vec<&'static str> {
        options.iter().map(|option| option.value).collect()
    }

    fn english_title(category: PickerCategory) -> String {
        match category {
            PickerCategory::Sql => "Relational",
            PickerCategory::Analytics => "Analytics",
            PickerCategory::Lightweight => "Lightweight",
            PickerCategory::Document => "Docs/Cache/Search",
            PickerCategory::Timeseries => "Time series",
            PickerCategory::Other(_) => "",
        }
        .to_string()
    }

    #[test]
    fn lite_catalogue_has_26_options_in_vue_order() {
        // r2 §0, in CONNECTION_PICKER_OPTIONS order.
        let expected = [
            "mysql",
            "postgres",
            "redis",
            "sqlite",
            "mongodb",
            "dynamodb",
            "clickhouse",
            "sqlserver",
            "oracle",
            "elasticsearch",
            "mariadb",
            "databricks",
            "firebird",
            "cockroachdb",
            "snowflake",
            "db2",
            "informix",
            "jdbcx",
            "cassandra",
            "spanner",
            "iris",
            "cache",
            "victoriametrics",
            "custom_mysql",
            "dolt",
            "custom_postgres",
        ];
        assert_eq!(values(&lite_picker_options()), expected);
    }

    #[test]
    fn categories_in_vue_order_without_empty() {
        let categories = lite_categories();
        let shape: Vec<(PickerCategory, usize)> = categories.iter().map(|(c, o)| (*c, o.len())).collect();
        assert_eq!(
            shape,
            [
                (PickerCategory::Sql, 16),
                (PickerCategory::Analytics, 3),
                (PickerCategory::Lightweight, 1),
                (PickerCategory::Document, 5),
                (PickerCategory::Timeseries, 1),
            ]
        );
        assert_eq!(
            values(&categories[0].1),
            [
                "mysql",
                "postgres",
                "sqlserver",
                "oracle",
                "mariadb",
                "firebird",
                "cockroachdb",
                "db2",
                "informix",
                "jdbcx",
                "spanner",
                "iris",
                "cache",
                "custom_mysql",
                "dolt",
                "custom_postgres"
            ]
        );
        assert_eq!(values(&categories[1].1), ["clickhouse", "databricks", "snowflake"]);
        assert_eq!(values(&categories[3].1), ["redis", "mongodb", "dynamodb", "elasticsearch", "cassandra"]);
        assert_eq!(PickerCategory::Sql.title_key(), "connection.databaseCategorySql");
        assert_eq!(PickerCategory::Timeseries.title_key(), "connection.databaseCategoryTimeseries");
        assert_eq!(PickerCategory::Other("mq").title_key(), "connection.databaseCategoryMq");
    }

    #[test]
    fn picker_search_matches_label_value_and_category() {
        let flat = |query: &str| -> Vec<&'static str> {
            picker_search(query, &english_title).iter().flat_map(|(_, options)| values(options)).collect()
        };
        // CockroachDB's profile type is "postgres" (matchesDbOption checks profile.type).
        assert_eq!(flat("postgre"), ["postgres", "cockroachdb", "custom_postgres"]);
        assert_eq!(flat("  PostGre "), flat("postgre"));
        let relational = picker_search("Relational", &english_title);
        assert_eq!(relational.len(), 1);
        assert_eq!(relational[0].0, PickerCategory::Sql);
        assert_eq!(relational[0].1.len(), 16);
        assert!(flat("relational").len() == 16);
        // Ignite (and its ignite3 alias) is not in the Lite catalogue.
        assert!(picker_search("ignite", &english_title).is_empty());
        assert!(flat("caché").contains(&"cache"));
        assert_eq!(picker_search("", &english_title), lite_categories());
        assert!(picker_search("no-such-database", &english_title).is_empty());
    }

    #[test]
    fn category_switch_keeps_or_selects_first() {
        assert_eq!(database_selection_for_category(PickerCategory::Sql, "mysql"), "mysql");
        assert_eq!(database_selection_for_category(PickerCategory::Sql, "dolt"), "dolt");
        assert_eq!(database_selection_for_category(PickerCategory::Analytics, "mysql"), "clickhouse");
        assert_eq!(database_selection_for_category(PickerCategory::Document, "mysql"), "redis");
        assert_eq!(database_selection_for_category(PickerCategory::Lightweight, "sqlite"), "sqlite");
    }

    #[test]
    fn profile_defaults_match_vue() {
        let mysql = profile("mysql").unwrap();
        assert_eq!(
            (mysql.db_type, mysql.label, mysql.port, mysql.user, mysql.url_params),
            ("mysql", "MySQL", 3306, "root", Some(""))
        );
        let sqlserver = profile("sqlserver").unwrap();
        assert_eq!((sqlserver.port, sqlserver.user), (1433, "sa"));
        let cockroach = profile("cockroachdb").unwrap();
        assert_eq!((cockroach.db_type, cockroach.port, cockroach.user), ("postgres", 26257, "root"));
        let dynamo = profile("dynamodb").unwrap();
        assert_eq!((dynamo.port, dynamo.host), (443, Some("dynamodb.us-east-1.amazonaws.com")));
        let cache = profile("cache").unwrap();
        assert_eq!(
            (cache.db_type, cache.label, cache.port, cache.user),
            ("iris", "InterSystems Caché", 1972, "_SYSTEM")
        );
        assert_eq!(profile("sqlite").unwrap().port, 0);
        assert!(profile("ignite").is_some(), "non-Lite profiles stay available for saved connections");
        assert!(profile("nope").is_none());
        assert_eq!(picker_icon_type("custom_mysql"), "mysql");
        assert_eq!(picker_icon_type("jdbc"), "jdbc");
    }

    #[test]
    fn every_lite_profile_maps_to_a_database_type() {
        for option in lite_picker_options() {
            let profile = profile(option.value).unwrap_or_else(|| panic!("{} has no profile", option.value));
            assert!(database_type(profile.db_type).is_some(), "{}: unknown db_type {}", option.value, profile.db_type);
        }
        assert_eq!(database_type("postgres"), Some(DatabaseType::Postgres));
        assert_eq!(database_type("nope"), None);
    }
}
