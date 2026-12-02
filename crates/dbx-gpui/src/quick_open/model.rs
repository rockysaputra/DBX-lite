//! The state of the Quick Open list (`useQuickOpen`, `:575-857`): the query, the selection and the
//! ranking of the four sources. No window and no I/O; the dialog feeds the sources and reads
//! [`QuickOpenModel::filtered`].

use std::collections::HashSet;

use super::items::{ItemKind, QuickOpenItem};
use super::matcher::match_quick_open_text;

/// `QUICK_OPEN_MAX_RESULTS`.
pub const MAX_RESULTS: usize = 200;
/// `INITIAL_SQL_LIBRARY_LIMIT`.
pub const INITIAL_SQL_LIBRARY_LIMIT: usize = 20;
/// `INITIAL_SQL_FILE_LIMIT`.
pub const INITIAL_SQL_FILE_LIMIT: usize = 20;
/// A label that matched nothing but the metadata is ranked after every label match.
pub const METADATA_PENALTY: f64 = 1000.;

/// An item with its rank (`MatchedItem`).
#[derive(Clone, PartialEq)]
pub struct MatchedItem {
    pub item: QuickOpenItem,
    /// Lower is better; `INFINITY` without a query.
    pub score: f64,
    /// UTF-16 offsets of the label characters to highlight.
    pub indices: Vec<usize>,
}

impl std::fmt::Debug for MatchedItem {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MatchedItem").field("item", &self.item).field("indices", &self.indices.len()).finish()
    }
}

#[derive(Default)]
pub struct QuickOpenModel {
    query: String,
    selected: usize,
    /// `allItems`: connections and the loaded tree.
    pub tree: Vec<QuickOpenItem>,
    /// `sqlLibraryAllItems`.
    pub library: Vec<QuickOpenItem>,
    /// `sqlFileItems`.
    pub sql_files: Vec<QuickOpenItem>,
    /// `remoteItems`.
    pub remote: Vec<QuickOpenItem>,
}

impl QuickOpenModel {
    /// An empty query over the tree and the library; the SQL files and the remote results come
    /// later.
    pub fn with_sources(tree: Vec<QuickOpenItem>, library: Vec<QuickOpenItem>) -> Self {
        QuickOpenModel { tree, library, ..Default::default() }
    }

    pub fn query(&self) -> &str {
        &self.query
    }

    pub fn selected(&self) -> usize {
        self.selected
    }

    /// `setQuery` and the `searchQuery` watcher: the selection returns to the first row. (The
    /// remote results of the previous query are dropped by the caller, which also starts the next
    /// search.)
    pub fn set_query(&mut self, query: &str) {
        self.query = query.to_string();
        self.selected = 0;
    }

    /// The hover (`@mouseenter="selectedIndex = index"`).
    pub fn select(&mut self, index: usize) {
        self.selected = index;
    }

    /// `selectNext`: stops on the last of `rows` rows. The caller holds the ranked list (Vue's
    /// `filteredItems` is a cached computed), so a key press ranks nothing.
    pub fn select_next(&mut self, rows: usize) {
        if self.selected + 1 < rows {
            self.selected += 1;
        }
    }

    /// `selectPrevious`: stops on the first row.
    pub fn select_previous(&mut self) {
        self.selected = self.selected.saturating_sub(1);
    }

    /// `filteredItems` (`:690-770`).
    pub fn filtered(&self) -> Vec<MatchedItem> {
        let blank =
            |item: &QuickOpenItem| MatchedItem { item: item.clone(), score: f64::INFINITY, indices: Vec::new() };
        if self.query.trim().is_empty() {
            // The tree, the 20 most recently used library files and the first 20 external files.
            let mut recent: Vec<&QuickOpenItem> = self.library.iter().collect();
            recent.sort_by(|a, b| b.recency.cmp(&a.recency));
            return self
                .tree
                .iter()
                .chain(recent.into_iter().take(INITIAL_SQL_LIBRARY_LIMIT))
                .chain(self.sql_files.iter().take(INITIAL_SQL_FILE_LIMIT))
                .map(blank)
                .collect();
        }
        let mut seen = HashSet::new();
        let mut matched: Vec<MatchedItem> = Vec::new();
        for item in self.tree.iter().chain(&self.library).chain(&self.sql_files).chain(&self.remote) {
            if !seen.insert(item.dedupe_key()) {
                continue;
            }
            let label = match_quick_open_text(&self.query, &item.label);
            let metadata = if label.is_none() { match_quick_open_text(&self.query, &item.search_text) } else { None };
            if let Some(found) = label.as_ref().or(metadata.as_ref()) {
                matched.push(MatchedItem {
                    item: item.clone(),
                    score: found.score + if label.is_some() { 0. } else { METADATA_PENALTY },
                    indices: if label.is_some() { found.indices.clone() } else { Vec::new() },
                });
            }
        }
        matched.sort_by(|a, b| {
            a.score
                .total_cmp(&b.score)
                .then_with(|| a.item.kind.order().cmp(&b.item.kind.order()))
                .then_with(|| a.item.label.encode_utf16().count().cmp(&b.item.label.encode_utf16().count()))
                .then_with(|| locale_compare(&a.item.label, &b.item.label))
        });
        matched.truncate(MAX_RESULTS);
        matched
    }
}

/// `a.label.localeCompare(b.label)` (`useQuickOpen.ts:812`) for the labels of a schema: ICU's root
/// collation puts `a` before `B` and `b` before `B`, so compare ignoring case first and use the byte
/// order, lower case first, only to break a tie.
fn locale_compare(a: &str, b: &str) -> std::cmp::Ordering {
    let fold = |text: &str| text.chars().flat_map(char::to_lowercase).collect::<String>();
    fold(a).cmp(&fold(b)).then_with(|| b.cmp(a))
}

/// `remoteSearchContexts` pieces that need no connection store: the constants.
pub const REMOTE_SEARCH_DEBOUNCE_MS: u64 = 180;
pub const REMOTE_SEARCH_MIN_QUERY_LENGTH: usize = 2;
pub const REMOTE_SEARCH_MAX_REQUESTS: usize = 8;
pub const REMOTE_SEARCH_CONCURRENCY: usize = 2;
pub const REMOTE_SEARCH_RESULTS_PER_REQUEST: usize = 25;
pub const REMOTE_SEARCH_MAX_RESULTS: usize = 100;

/// `REMOTE_SEARCH_UNSUPPORTED_TYPES`: engines without a table list to search.
pub fn remote_search_supported(db_type: &str) -> bool {
    !matches!(
        db_type,
        "redis"
            | "mongodb"
            | "elasticsearch"
            | "easysearch"
            | "meilisearch"
            | "qdrant"
            | "milvus"
            | "weaviate"
            | "chromadb"
            | "neo4j"
            | "influxdb"
            | "victoriametrics"
            | "etcd"
            | "zookeeper"
            | "mq"
            | "nacos"
            | "consul"
    )
}

/// One connection with the databases to search.
#[derive(Clone, PartialEq, Eq)]
pub struct SearchTarget {
    pub connection_id: String,
    pub databases: Vec<String>,
}

impl std::fmt::Debug for SearchTarget {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SearchTarget")
            .field("connection_id", &self.connection_id)
            .field("databases", &self.databases.len())
            .finish()
    }
}

/// `remoteSearchContexts` (`:530-575`): one `(connection, database)` per round across the
/// connections, up to 8, so the first connection's databases do not crowd out the others.
/// `targets` is in priority order already (active first, then connected).
pub fn interleave_contexts(targets: &[SearchTarget]) -> Vec<(String, String)> {
    let mut contexts = Vec::new();
    let mut index = 0;
    while contexts.len() < REMOTE_SEARCH_MAX_REQUESTS {
        let mut added = false;
        for target in targets {
            let Some(database) = target.databases.get(index) else { continue };
            contexts.push((target.connection_id.clone(), database.clone()));
            added = true;
            if contexts.len() >= REMOTE_SEARCH_MAX_REQUESTS {
                break;
            }
        }
        if !added {
            break;
        }
        index += 1;
    }
    contexts
}

/// `ItemKind` is only needed by callers matching on the list.
pub fn is_relation(kind: ItemKind) -> bool {
    matches!(kind, ItemKind::Table | ItemKind::View | ItemKind::MaterializedView)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::quick_open::items::{library_items, tree_items, ConnectionRef, LibraryFile};

    fn conn(id: &str, name: &str) -> ConnectionRef {
        ConnectionRef { id: id.into(), name: name.into() }
    }

    fn model_of(names: &[&str]) -> QuickOpenModel {
        let connections: Vec<_> = names.iter().enumerate().map(|(i, n)| conn(&format!("c{i}"), n)).collect();
        QuickOpenModel { tree: tree_items(&connections, &[]), ..Default::default() }
    }

    fn labels(model: &QuickOpenModel) -> Vec<String> {
        model.filtered().into_iter().map(|m| m.item.label).collect()
    }

    /// `useQuickOpen.spec.ts:142-172`.
    #[test]
    fn exact_before_prefix_before_substring_and_acronym_before_fuzzy() {
        let mut model = model_of(&["sale_payway_shop", "shop_attribute", "shop"]);
        model.set_query("shop");
        assert_eq!(labels(&model), ["shop", "shop_attribute", "sale_payway_shop"]);

        let mut model = model_of(&["giftcard_define_item", "groupon_apply_finance_invoice"]);
        model.set_query("gafi");
        assert_eq!(labels(&model), ["groupon_apply_finance_invoice", "giftcard_define_item"]);
        assert_eq!(model.filtered()[0].indices, [0, 8, 14, 22]);
    }

    /// `useQuickOpen.spec.ts:315-334`: metadata matches rank after label matches and highlight nothing.
    #[test]
    fn a_metadata_match_scores_over_a_thousand_and_has_no_highlight() {
        let mut database = crate::sidebar::node::TreeNode::new("d", "UserDB", crate::sidebar::node::NodeType::Database);
        database.database = Some("UserDB".into());
        database.connection_id = Some("conn1".into());
        let tree = tree_items(&[conn("conn1", "ProdConnection")], &[database]);
        let mut model = QuickOpenModel { tree, ..Default::default() };
        model.set_query("Prod");
        let found = model.filtered();
        let db = found.iter().find(|m| m.item.kind == ItemKind::Database).expect("database");
        assert!(db.score > 1000.);
        assert!(db.indices.is_empty());
        // The connection itself matches by label and comes first.
        assert_eq!(found[0].item.kind, ItemKind::Connection);
    }

    /// Equal scores order by type, then label length, then label.
    #[test]
    fn equal_scores_order_by_type_then_length_then_label() {
        let mut roots = Vec::new();
        let mut table = crate::sidebar::node::TreeNode::new("t", "orders", crate::sidebar::node::NodeType::Table);
        table.database = Some("db".into());
        table.connection_id = Some("c0".into());
        roots.push(table);
        let mut db = crate::sidebar::node::TreeNode::new("d", "orders", crate::sidebar::node::NodeType::Database);
        db.database = Some("orders".into());
        db.connection_id = Some("c0".into());
        roots.push(db);
        let mut model = QuickOpenModel { tree: tree_items(&[conn("c0", "orders")], &roots), ..Default::default() };
        model.set_query("orders");
        let kinds: Vec<_> = model.filtered().iter().map(|m| m.item.kind).collect();
        assert_eq!(kinds, [ItemKind::Connection, ItemKind::Database, ItemKind::Table]);
    }

    /// `useQuickOpen.spec.ts:202-220`, `:831-876`: no query lists every tree item, the 20 most recent
    /// library files and the first 20 SQL files; a query searches all of them.
    #[test]
    fn empty_query_limits_the_library_and_files_and_a_query_searches_all() {
        let files: Vec<LibraryFile> = (0..25)
            .map(|i| LibraryFile {
                id: format!("f{i}"),
                name: format!("query_{i:02}.sql"),
                connection_id: String::new(),
                opened_at: None,
                updated_at: format!("2026-01-{:02}", i + 1),
            })
            .collect();
        let mut model = QuickOpenModel {
            tree: tree_items(&[conn("a", "Alpha"), conn("b", "Beta")], &[]),
            library: library_items(&files, &[], "U", "D"),
            ..Default::default()
        };
        let empty = model.filtered();
        assert_eq!(empty.len(), 2 + 20);
        assert!(empty.iter().all(|m| m.score.is_infinite()));
        assert_eq!(empty[2].item.label, "query_24.sql", "most recent first");
        model.set_query("query");
        assert_eq!(model.filtered().len(), 25);
    }

    #[test]
    fn results_are_capped_at_200_when_searching() {
        let names: Vec<String> = (0..260).map(|i| format!("table_{i:03}")).collect();
        let refs: Vec<&str> = names.iter().map(String::as_str).collect();
        let mut model = model_of(&refs);
        assert_eq!(model.filtered().len(), 260, "no cap without a query");
        model.set_query("table");
        assert_eq!(model.filtered().len(), MAX_RESULTS);
    }

    /// The tree wins a duplicate against a remote result.
    #[test]
    fn a_remote_duplicate_of_a_tree_table_is_dropped() {
        let c = conn("c0", "C");
        let mut table = crate::sidebar::node::TreeNode::new("t", "users", crate::sidebar::node::NodeType::Table);
        table.database = Some("db".into());
        table.connection_id = Some("c0".into());
        let tree = tree_items(std::slice::from_ref(&c), &[table]);
        let remote = [
            crate::quick_open::items::remote_item(
                &crate::quick_open::items::RemoteTable {
                    name: "users".into(),
                    schema: None,
                    table_type: "table".into(),
                },
                &c,
                "db",
            ),
            crate::quick_open::items::remote_item(
                &crate::quick_open::items::RemoteTable {
                    name: "user_log".into(),
                    schema: None,
                    table_type: "table".into(),
                },
                &c,
                "db",
            ),
        ];
        let mut model = QuickOpenModel { tree, remote: remote.to_vec(), ..Default::default() };
        model.set_query("user");
        assert_eq!(labels(&model), ["users", "user_log"]);
    }

    /// `useQuickOpen.spec.ts:535-650`: the arrows stop at the ends, typing and `setQuery` reset it.
    #[test]
    fn keyboard_navigation_clamps_and_typing_resets() {
        let mut model = model_of(&["a1", "a2", "a3"]);
        assert_eq!(model.selected(), 0);
        model.select_previous();
        assert_eq!(model.selected(), 0, "not below the first row");
        model.select_next(3);
        model.select_next(3);
        model.select_next(3);
        assert_eq!(model.selected(), 2, "not past the last row");
        model.set_query("a");
        assert_eq!(model.selected(), 0);
        model.select(2);
        assert_eq!(model.selected(), 2);
        model.set_query("zzz");
        model.select_next(0);
        assert_eq!(model.selected(), 0, "no result, no move");
    }

    /// The last key of the ordering is `localeCompare` (`useQuickOpen.ts:812`): case folds first.
    #[test]
    fn equal_labels_order_like_locale_compare() {
        let mut model = model_of(&["beta", "Alpha", "Users", "users"]);
        model.set_query("");
        let mut found = model.filtered();
        found.sort_by(|a, b| locale_compare(&a.item.label, &b.item.label));
        let labels: Vec<_> = found.iter().map(|m| m.item.label.as_str()).collect();
        assert_eq!(labels, ["Alpha", "beta", "users", "Users"]);
    }

    #[test]
    fn unsupported_engines_are_not_searched_remotely() {
        for db in ["redis", "mongodb", "elasticsearch", "etcd", "nacos", "consul", "mq"] {
            assert!(!remote_search_supported(db), "{db}");
        }
        for db in ["postgres", "mysql", "sqlite", "sqlserver", "oracle"] {
            assert!(remote_search_supported(db), "{db}");
        }
    }

    /// `useQuickOpen.spec.ts:1035-1054`: one database per connection per round, capped at 8.
    #[test]
    fn contexts_interleave_the_connections_and_cap_at_eight() {
        let target = |id: &str, n: usize| SearchTarget {
            connection_id: id.into(),
            databases: (0..n).map(|i| format!("{id}db{i}")).collect(),
        };
        let contexts = interleave_contexts(&[target("a", 6), target("b", 2), target("c", 6)]);
        assert_eq!(contexts.len(), 8);
        let ids: Vec<_> = contexts.iter().map(|(c, d)| format!("{c}:{d}")).collect();
        assert_eq!(&ids[..6], ["a:adb0", "b:bdb0", "c:cdb0", "a:adb1", "b:bdb1", "c:cdb1"]);
        assert_eq!(&ids[6..], ["a:adb2", "c:cdb2"]);
        assert!(interleave_contexts(&[]).is_empty());
    }
}
