//! Sidebar name ordering: the `Intl.Collator(undefined, { numeric: true, sensitivity: "base" })`
//! the tree sorts with (lib/sidebar/sidebarNodeOrdering.ts:3, lib/sidebar/connectionListSort.ts:5),
//! and `sortSidebarTreeChildrenForParent` (sidebarNodeOrdering.ts:21-81).

use std::cmp::Ordering;

use unicode_normalization::char::is_combining_mark;
use unicode_normalization::UnicodeNormalization;

use super::node::{NodeType, TreeNode};

/// ICU root order of the ASCII punctuation and symbols (all sort after whitespace and before digits).
const ASCII_PUNCTUATION_ORDER: &str = "_-,;:!?.'\"()[]{}@*/\\&#%`^+<=>|~$";

/// One primary collation element. The derived order is the primary order: whitespace, then
/// punctuation and symbols, then digit runs (by numeric value), then Latin letters, then other scripts.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Element {
    Space(u32),
    Punctuation(u32),
    /// Digits without leading zeros (`"0"` for an all-zero run), compared by length, then text.
    Number(usize, String),
    Latin(u32),
    OtherLetter(u32),
}

fn primary_elements(text: &str) -> Vec<Element> {
    let folded: Vec<char> = text.nfd().filter(|c| !is_combining_mark(*c)).flat_map(char::to_lowercase).collect();
    let mut elements = Vec::with_capacity(folded.len());
    let mut index = 0;
    while index < folded.len() {
        let c = folded[index];
        if c.is_ascii_digit() {
            let start = index;
            while index < folded.len() && folded[index].is_ascii_digit() {
                index += 1;
            }
            let digits: String = folded[start..index].iter().collect();
            let trimmed = digits.trim_start_matches('0');
            let value = if trimmed.is_empty() { "0" } else { trimmed };
            elements.push(Element::Number(value.len(), value.to_string()));
            continue;
        }
        index += 1;
        let code = c as u32;
        let element = if c.is_whitespace() {
            Element::Space(code)
        } else if c.is_control() {
            // Control characters are completely ignorable in ICU.
            continue;
        } else if let Some(rank) = ASCII_PUNCTUATION_ORDER.find(c) {
            Element::Punctuation(rank as u32)
        } else if c.is_alphanumeric() {
            if code <= 0x024F {
                Element::Latin(code)
            } else {
                Element::OtherLetter(code)
            }
        } else {
            Element::Punctuation(0x100 + code)
        };
        elements.push(element);
    }
    elements
}

/// `Intl.Collator(numeric, sensitivity: "base").compare`: accents and case are ignored, and digit
/// runs compare by value (`t2 < T10`, `x01 = x1`). Equal names return `Equal`, so a stable sort
/// keeps their input order, as Vue's `Array.prototype.sort` does.
///
/// Latin letters (with accents removed by NFD) and ASCII punctuation follow the ICU root order.
/// Other scripts sort after Latin by code point, which may differ from the system locale's
/// collator (docs/gpui/parity-gaps.md, "Sidebar tree").
pub fn sidebar_collator_cmp(a: &str, b: &str) -> Ordering {
    primary_elements(a).cmp(&primary_elements(b))
}

fn sort_by_label(mut nodes: Vec<TreeNode>) -> Vec<TreeNode> {
    nodes.sort_by(|left, right| sidebar_collator_cmp(&left.label, &right.label));
    nodes
}

fn type_is(node: &TreeNode, names: &[&str]) -> bool {
    names.contains(&node.node_type.as_str())
}

/// `sortRecursive`: each child's own `children` and `hiddenChildren` are sorted for that child.
fn sort_recursive(mut node: TreeNode, db_type: Option<&str>) -> TreeNode {
    if let Some(children) = node.children.take() {
        node.children = Some(sort_children_for_parent(&node.node_type, children, db_type));
    }
    if let Some(hidden) = node.extra.get("hiddenChildren").filter(|value| value.is_array()) {
        if let Ok(hidden) = serde_json::from_value::<Vec<TreeNode>>(hidden.clone()) {
            let sorted = sort_children_for_parent(&node.node_type, hidden, db_type);
            if let Ok(value) = serde_json::to_value(sorted) {
                node.extra.insert("hiddenChildren".into(), value);
            }
        }
    }
    node
}

fn partition(nodes: Vec<TreeNode>, keep: impl Fn(&TreeNode) -> bool) -> (Vec<TreeNode>, Vec<TreeNode>) {
    nodes.into_iter().partition(|node| keep(node))
}

const SEARCH_ENGINE_TYPES: &[&str] =
    &["mongodb", "elasticsearch", "easysearch", "meilisearch", "qdrant", "milvus", "weaviate", "chromadb"];
const USER_ADMIN_TYPES: &[&str] = &["user-admin", "dameng-users", "dameng-roles"];

/// `sortSidebarTreeChildrenForParent` (sidebarNodeOrdering.ts:21-81). `db_type` is the connection's
/// effective database type. Children of other parents keep their order (their own children are
/// still sorted for them).
pub fn sort_children_for_parent(parent: &NodeType, children: Vec<TreeNode>, db_type: Option<&str>) -> Vec<TreeNode> {
    let normalized: Vec<TreeNode> = children.into_iter().map(|child| sort_recursive(child, db_type)).collect();

    match parent.as_str() {
        "mongo-db" => {
            let (grid_fs, collections) = partition(normalized, |child| type_is(child, &["mongo-gridfs"]));
            [grid_fs, sort_by_label(collections)].concat()
        }
        "vector-database" | "mongo-buckets" => sort_by_label(normalized),
        "connection" => {
            let (saved_sql, rest) = partition(normalized, |child| type_is(child, &["saved-sql-root"]));
            let (user_admin, regular) = partition(rest, |child| type_is(child, USER_ADMIN_TYPES));
            let middle = if db_type.is_some_and(|t| SEARCH_ENGINE_TYPES.contains(&t)) {
                let (system, objects) = partition(regular, |child| type_is(child, &["meilisearch-system"]));
                [sort_by_label(objects), system].concat()
            } else if db_type == Some("duckdb") {
                let (schemas, rest) = partition(regular, |child| child.node_type == NodeType::Schema);
                let (databases, rest) = partition(rest, |child| child.node_type == NodeType::Database);
                [sort_by_label(schemas), sort_by_label(databases), rest].concat()
            } else if regular.iter().all(|child| child.node_type == NodeType::Database)
                || regular.iter().all(|child| child.node_type == NodeType::Schema)
            {
                sort_by_label(regular)
            } else {
                regular
            };
            [saved_sql, middle, user_admin].concat()
        }
        "database" if db_type == Some("sqlserver") => {
            let (groups, rest) = partition(normalized, |child| child.node_type.as_str().starts_with("group-"));
            let (schemas, rest) = partition(rest, |child| child.node_type == NodeType::Schema);
            [groups, sort_by_label(schemas), rest].concat()
        }
        "database" if normalized.iter().all(|child| child.node_type == NodeType::Schema) => sort_by_label(normalized),
        _ => normalized,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sorted(names: &[&str]) -> Vec<String> {
        let mut names: Vec<String> = names.iter().map(|name| name.to_string()).collect();
        names.sort_by(|a, b| sidebar_collator_cmp(a, b));
        names
    }

    #[test]
    fn collator_numeric_and_case_insensitive() {
        assert_eq!(sidebar_collator_cmp("t2", "T10"), Ordering::Less);
        assert_eq!(sidebar_collator_cmp("db2", "db10"), Ordering::Less);
        assert_eq!(sidebar_collator_cmp("a1b2", "a1b10"), Ordering::Less);
        assert_eq!(sidebar_collator_cmp("x01", "x1"), Ordering::Equal);
        assert_eq!(sidebar_collator_cmp("a", "A"), Ordering::Equal);
        assert_eq!(sidebar_collator_cmp("é", "e"), Ordering::Equal);
        assert_eq!(sidebar_collator_cmp("éclair", "eclair"), Ordering::Equal);
        assert_eq!(sidebar_collator_cmp("Z", "a"), Ordering::Greater);
        assert_eq!(sidebar_collator_cmp("_x", "a"), Ordering::Less);
        assert_eq!(sidebar_collator_cmp("0", "a"), Ordering::Less);
        assert_eq!(sidebar_collator_cmp("a b", "a_b"), Ordering::Less);
        assert_eq!(sidebar_collator_cmp("", "a"), Ordering::Less);
        assert_eq!(sidebar_collator_cmp("中文", "abc"), Ordering::Greater);
        // Ties keep their input order (stable sort), like Vue's Array.prototype.sort.
        assert_eq!(sorted(&["b", "Äpple", "apple", "A"]), ["A", "Äpple", "apple", "b"]);
        assert_eq!(sorted(&["apple", "Äpple"]), ["apple", "Äpple"]);
    }

    #[test]
    fn connection_children_put_queries_first_and_user_admin_last() {
        let node = |id: &str, t: &str| TreeNode::new(id, id, NodeType::parse(t));
        let children = vec![
            node("admin", "user-admin"),
            node("zeta", "database"),
            node("q", "saved-sql-root"),
            node("alpha", "database"),
        ];
        let ids: Vec<String> = sort_children_for_parent(&NodeType::Connection, children, Some("mysql"))
            .into_iter()
            .map(|node| node.id)
            .collect();
        assert_eq!(ids, ["q", "alpha", "zeta", "admin"]);
    }
}
