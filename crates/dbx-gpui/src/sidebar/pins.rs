//! Pinned tree rows (lib/app/pinnedItems.ts): the v2 pin key, pinned-first sibling order and
//! drag reordering of the pinned list. The pinned list is the persisted, ordered list of pin keys
//! (`pinnedTreeNodeOrder`); a legacy entry is a bare node id.

use std::collections::{HashMap, HashSet};

use super::layout::DropPosition;
use super::node::TreeNode;

/// `encodeURIComponent`: everything but `A-Z a-z 0-9 - _ . ! ~ * ' ( )` is UTF-8 percent-encoded.
fn encode_uri_component(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for byte in text.bytes() {
        if byte.is_ascii_alphanumeric() || b"-_.!~*'()".contains(&byte) {
            out.push(byte as char);
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

fn non_empty(value: Option<&str>) -> Option<&str> {
    value.filter(|value| !value.is_empty())
}

/// `treeNodePinKey` (pinnedItems.ts:50-55): the node id without a connection, else
/// `<connectionId>:pin:v2:<encodeURIComponent(JSON [database, schema, catalog, type, name, signature, id])>`,
/// where `name` is `objectName || tableName || label`.
pub fn pin_key(node: &TreeNode) -> String {
    let Some(connection_id) = non_empty(node.connection_id.as_deref()) else { return node.id.clone() };
    let name =
        non_empty(node.object_name.as_deref()).or_else(|| non_empty(node.table_name.as_deref())).unwrap_or(&node.label);
    let signature = node.extra.get("signature").and_then(|value| value.as_str()).unwrap_or_default();
    let payload = [
        node.database.as_deref().unwrap_or_default(),
        node.schema.as_deref().unwrap_or_default(),
        node.catalog.as_deref().unwrap_or_default(),
        node.node_type.as_str(),
        name,
        signature,
        &node.id,
    ];
    let json = serde_json::to_string(&payload).expect("string array serializes");
    format!("{connection_id}:pin:v2:{}", encode_uri_component(&json))
}

/// `PinnedTreeNodeIdentity` (pinnedItems.ts:7-16) without the id: what
/// `pinnedTreeNodeIdentityMatches` (:83-95) compares, so a reloaded or renamed row with another id
/// still matches. A missing field is `""`, as Vue's `|| ""`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PinIdentity {
    pub connection_id: String,
    pub database: String,
    pub schema: String,
    pub catalog: String,
    pub node_type: String,
    pub name: String,
    pub signature: String,
}

/// `treeNodePinIdentity` (pinnedItems.ts:37-48).
pub fn pin_identity(node: &TreeNode) -> PinIdentity {
    let name =
        non_empty(node.object_name.as_deref()).or_else(|| non_empty(node.table_name.as_deref())).unwrap_or(&node.label);
    PinIdentity {
        connection_id: node.connection_id.clone().unwrap_or_default(),
        database: node.database.clone().unwrap_or_default(),
        schema: node.schema.clone().unwrap_or_default(),
        catalog: node.catalog.clone().unwrap_or_default(),
        node_type: node.node_type.as_str().to_string(),
        name: name.to_string(),
        signature: node.extra.get("signature").and_then(|value| value.as_str()).unwrap_or_default().to_string(),
    }
}

/// `decodeURIComponent`; `None` where it throws (a malformed escape or invalid UTF-8).
fn decode_uri_component(text: &str) -> Option<String> {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'%' {
            let hex = bytes.get(index + 1..index + 3)?;
            if !hex.iter().all(u8::is_ascii_hexdigit) {
                return None;
            }
            out.push(u8::from_str_radix(std::str::from_utf8(hex).ok()?, 16).ok()?);
            index += 3;
        } else {
            out.push(bytes[index]);
            index += 1;
        }
    }
    String::from_utf8(out).ok()
}

/// `parseTreeNodePinKey` (pinnedItems.ts:57-70): the identity of a v2 key; `None` for a legacy id
/// or a malformed key.
pub fn parse_pin_key(key: &str) -> Option<PinIdentity> {
    const MARKER: &str = ":pin:v2:";
    let at = key.find(MARKER).filter(|at| *at > 0)?;
    let json = decode_uri_component(&key[at + MARKER.len()..])?;
    let payload: Vec<String> = serde_json::from_str(&json).ok()?;
    let [database, schema, catalog, node_type, name, signature, _id]: [String; 7] = payload.try_into().ok()?;
    Some(PinIdentity { connection_id: key[..at].to_string(), database, schema, catalog, node_type, name, signature })
}

/// `pinnedTreeNodeOrderKeyMatchesNode` (pinnedItems.ts:97-101): the node's key, its legacy id, or a
/// v2 key of the same identity.
fn pin_matches_node(key: &str, node: &TreeNode) -> bool {
    key == pin_key(node) || key == node.id || parse_pin_key(key).is_some_and(|identity| identity == pin_identity(node))
}

/// `removePinnedTreeNodesFromOrder` (pinnedItems.ts:103-127): the keys, legacy ids and identities of
/// `nodes` and of every row below them leave the list, so an object recreated under the same
/// identity does not inherit a deleted pin.
pub fn remove_pins_from_order(pinned: &[String], nodes: &[TreeNode]) -> Vec<String> {
    fn visit(nodes: &[TreeNode], keys: &mut HashSet<String>, identities: &mut Vec<PinIdentity>) {
        for node in nodes {
            keys.insert(pin_key(node));
            keys.insert(node.id.clone());
            identities.push(pin_identity(node));
            visit(node.children.as_deref().unwrap_or_default(), keys, identities);
        }
    }
    let (mut keys, mut identities) = (HashSet::new(), Vec::new());
    visit(nodes, &mut keys, &mut identities);
    normalize_pinned(pinned)
        .into_iter()
        .filter(|key| !keys.contains(key) && !parse_pin_key(key).is_some_and(|identity| identities.contains(&identity)))
        .collect()
}

/// `replacePinnedTreeNodeInOrder` (pinnedItems.ts:130-141): when `old` is pinned (by key, legacy id or
/// identity), every pin of `old` or `new` goes and `new`'s key takes the place of the first one.
/// Unchanged (but normalized) when `old` is not pinned.
pub fn replace_pin_in_order(pinned: &[String], old: &TreeNode, new: &TreeNode) -> Vec<String> {
    let normalized = normalize_pinned(pinned);
    let Some(old_index) = normalized.iter().position(|key| pin_matches_node(key, old)) else { return normalized };
    let remove = |key: &String| pin_matches_node(key, old) || pin_matches_node(key, new);
    let at = normalized[..old_index].iter().filter(|key| !remove(key)).count();
    let mut next: Vec<String> = normalized.iter().filter(|key| !remove(key)).cloned().collect();
    next.insert(at, pin_key(new));
    normalize_pinned(&next)
}

/// `normalizePinnedTreeNodeOrder`: empty keys and repeats dropped.
pub fn normalize_pinned(pinned: &[String]) -> Vec<String> {
    let mut seen = HashSet::new();
    pinned.iter().filter(|key| !key.is_empty() && seen.insert(key.as_str())).cloned().collect()
}

/// `orderPinnedTreeNodes(nodes, pinnedOrder)` (pinnedItems.ts:259-284): `pinned` rows first, in
/// pinned-list order (rows whose key is not listed follow in their input order), then the others
/// in input order. The input order is the natural (layout / backend) order.
pub fn order_pinned(nodes: Vec<TreeNode>, pinned: &[String]) -> Vec<TreeNode> {
    order_pinned_with(nodes, pinned, &|_| false)
}

/// `orderPinnedTreeNodes` with `isFixedPriority`: fixed rows (the default database or schema)
/// come before every pinned row, in input order.
pub fn order_pinned_with(
    nodes: Vec<TreeNode>,
    pinned: &[String],
    is_fixed: &dyn Fn(&TreeNode) -> bool,
) -> Vec<TreeNode> {
    let ranks: HashMap<String, usize> =
        normalize_pinned(pinned).into_iter().enumerate().map(|(rank, key)| (key, rank)).collect();
    let mut fixed = Vec::new();
    let mut ranked: Vec<(Option<usize>, usize, TreeNode)> = Vec::new();
    let mut unpinned = Vec::new();
    for (index, node) in nodes.into_iter().enumerate() {
        if is_fixed(&node) {
            fixed.push(node);
        } else if node.pinned == Some(true) {
            ranked.push((ranks.get(&pin_key(&node)).copied(), index, node));
        } else {
            unpinned.push(node);
        }
    }
    ranked.sort_by(|(left_rank, left_index, _), (right_rank, right_index, _)| match (left_rank, right_rank) {
        (Some(left), Some(right)) => left.cmp(right),
        (Some(_), None) => std::cmp::Ordering::Less,
        (None, Some(_)) => std::cmp::Ordering::Greater,
        (None, None) => left_index.cmp(right_index),
    });
    fixed.into_iter().chain(ranked.into_iter().map(|(_, _, node)| node)).chain(unpinned).collect()
}

/// `reorderPinnedTreeNodeOrder` (pinnedItems.ts:176-184): `dragged` moves before or after
/// `target`; unchanged (but normalized) when either is not listed or they are the same key.
/// `Inside` counts as `After`, as Vue's `position === "before" ? … : …` does.
pub fn reorder_pinned(pinned: &[String], dragged: &str, target: &str, position: DropPosition) -> Vec<String> {
    let normalized = normalize_pinned(pinned);
    if dragged == target || !normalized.iter().any(|key| key == dragged) || !normalized.iter().any(|key| key == target)
    {
        return normalized;
    }
    let mut next: Vec<String> = normalized.into_iter().filter(|key| key != dragged).collect();
    let target_index = next.iter().position(|key| key == target).expect("target is listed");
    let at = if position == DropPosition::Before { target_index } else { target_index + 1 };
    next.insert(at, dragged.to_string());
    next
}

/// `migrateLegacyPinnedTreeNodeOrder` (pinnedItems.ts:143-169): a bare node id is replaced in place
/// by that node's v2 key (or dropped when the key is listed too), depth first over `nodes`.
pub fn migrate_legacy_pinned(nodes: &[TreeNode], pinned: &[String]) -> Vec<String> {
    fn visit(nodes: &[TreeNode], next: &mut Vec<String>) {
        for node in nodes {
            let key = pin_key(node);
            if key != node.id {
                if let Some(legacy) = next.iter().position(|entry| *entry == node.id) {
                    if next.iter().any(|entry| *entry == key) {
                        next.remove(legacy);
                    } else {
                        next[legacy] = key;
                    }
                }
            }
            visit(node.children.as_deref().unwrap_or_default(), next);
        }
    }
    let mut next = normalize_pinned(pinned);
    visit(nodes, &mut next);
    normalize_pinned(&next)
}

/// `syncPinnedTreeNodeStateInPlace` (pinnedItems.ts:342-361): every row's `pinned` is whether its
/// key (or its legacy id) is listed, and every sibling list is put in pinned-first order. The
/// current order of each list is its natural order.
pub fn apply_pins(nodes: Vec<TreeNode>, pinned: &[String], is_fixed: &dyn Fn(&TreeNode) -> bool) -> Vec<TreeNode> {
    let listed: HashSet<&str> = pinned.iter().map(String::as_str).collect();
    fn visit(
        nodes: Vec<TreeNode>,
        pinned: &[String],
        listed: &HashSet<&str>,
        is_fixed: &dyn Fn(&TreeNode) -> bool,
    ) -> Vec<TreeNode> {
        let nodes = nodes
            .into_iter()
            .map(|mut node| {
                node.pinned = Some(listed.contains(pin_key(&node).as_str()) || listed.contains(node.id.as_str()));
                if let Some(children) = node.children.take() {
                    node.children = Some(visit(children, pinned, listed, is_fixed));
                }
                node
            })
            .collect();
        order_pinned_with(nodes, pinned, is_fixed)
    }
    visit(nodes, pinned, &listed, is_fixed)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sidebar::node::NodeType;

    #[test]
    fn pin_key_is_the_v2_key() {
        let mut node = TreeNode::new("c1:db", "db", NodeType::Database);
        node.connection_id = Some("c1".into());
        node.database = Some("db".into());
        assert_eq!(
            pin_key(&node),
            "c1:pin:v2:%5B%22db%22%2C%22%22%2C%22%22%2C%22database%22%2C%22db%22%2C%22%22%2C%22c1%3Adb%22%5D"
        );
        assert_eq!(pin_key(&TreeNode::new("g1", "Prod", NodeType::ConnectionGroup)), "g1");
    }

    #[test]
    fn reorder_moves_before_and_after() {
        let order: Vec<String> = ["a", "b", "c"].map(String::from).to_vec();
        assert_eq!(reorder_pinned(&order, "c", "a", DropPosition::Before), ["c", "a", "b"]);
        assert_eq!(reorder_pinned(&order, "a", "c", DropPosition::After), ["b", "c", "a"]);
        assert_eq!(reorder_pinned(&order, "x", "a", DropPosition::Before), ["a", "b", "c"]);
    }

    #[test]
    fn legacy_id_becomes_the_v2_key_in_place() {
        let mut node = TreeNode::new("c1", "Conn", NodeType::Connection);
        node.connection_id = Some("c1".into());
        let key = pin_key(&node);
        let pinned: Vec<String> = ["g1", "c1", "g2"].map(String::from).to_vec();
        assert_eq!(migrate_legacy_pinned(&[node], &pinned), ["g1".to_string(), key, "g2".to_string()]);
    }

    /// `shop` → `__tables` → `orders` on `c1`.
    fn shop() -> (TreeNode, TreeNode) {
        let row = |id: &str, label: &str, node_type: NodeType| {
            let mut node = TreeNode::new(id, label, node_type);
            node.connection_id = Some("c1".into());
            node.database = Some("shop".into());
            node
        };
        let mut table = row("c1:shop:__tables:orders", "orders", NodeType::Table);
        table.table_name = Some("orders".into());
        let mut folder = row("c1:shop:__tables", "tree.tables", NodeType::GroupTables);
        folder.children = Some(vec![table.clone()]);
        let mut database = row("c1:shop", "shop", NodeType::Database);
        database.children = Some(vec![folder]);
        (database, table)
    }

    #[test]
    fn parse_pin_key_round_trips_the_identity() {
        let (_, table) = shop();
        assert_eq!(parse_pin_key(&pin_key(&table)), Some(pin_identity(&table)));
        assert_eq!(parse_pin_key("c1:shop"), None, "a legacy id has no identity");
        assert_eq!(parse_pin_key(":pin:v2:%5B%5D"), None, "no connection");
        assert_eq!(parse_pin_key("c1:pin:v2:%ZZ"), None, "a malformed escape");
        assert_eq!(parse_pin_key("c1:pin:v2:%5B%22a%22%5D"), None, "not seven strings");
    }

    /// C2 (`removePinnedTreeNodesFromOrder`, `connectionStore.pinned.spec.ts:45`): removing a database
    /// drops the pins of the rows below it, and a pin of the same identity under another id.
    #[test]
    fn remove_pins_drops_descendant_and_identity_matches() {
        let (database, table) = shop();
        let pinned = vec!["g1".to_string(), pin_key(&table)];
        assert_eq!(remove_pins_from_order(&pinned, std::slice::from_ref(&database)), ["g1"]);

        let mut other_id = table.clone();
        other_id.id = "c1:shop:orders".into();
        let pinned = vec![pin_key(&other_id), "g1".to_string(), table.id.clone()];
        assert_eq!(remove_pins_from_order(&pinned, std::slice::from_ref(&table)), ["g1"]);

        // Another table keeps its pin.
        let mut users = table.clone();
        users.id = "c1:shop:__tables:users".into();
        users.label = "users".into();
        users.table_name = Some("users".into());
        let pinned = vec![pin_key(&users)];
        assert_eq!(remove_pins_from_order(&pinned, std::slice::from_ref(&table)), pinned);
    }

    /// C2 (`replacePinnedTreeNodeInOrder`): an old pin stored under another id still moves, in place, to
    /// the new key; a pin already matching the new node is dropped; nothing changes when old is not pinned.
    #[test]
    fn replace_pin_matches_identity_and_keeps_the_place() {
        let (_, table) = shop();
        let mut legacy = table.clone();
        legacy.id = "c1:shop:orders".into();
        let mut renamed = table.clone();
        renamed.label = "orders_2024".into();
        renamed.table_name = Some("orders_2024".into());
        let pinned = vec!["g1".to_string(), pin_key(&legacy), "g2".to_string(), pin_key(&renamed)];
        assert_eq!(
            replace_pin_in_order(&pinned, &table, &renamed),
            ["g1".to_string(), pin_key(&renamed), "g2".to_string()]
        );
        let unpinned = vec!["g1".to_string()];
        assert_eq!(replace_pin_in_order(&unpinned, &table, &renamed), unpinned);
    }
}
