//! Display placement of pending new rows (`lib/dataGrid/gridNewRowPlacement.ts:1-138`).
//!
//! Pending rows live in an append-ordered buffer and the database has no row order of its own,
//! so "insert above / below a selected row" is display-only and lasts until the pending changes
//! are saved. [`build_ordered_rows`] merges the pending rows into the loaded source rows.

use std::collections::HashMap;

/// `GridNewRowPosition`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Position {
    Above,
    Below,
}

/// `GridNewRowPlacement`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Placement {
    /// `>= 0`: a source row (its source index). `< 0`: another pending row (its token, negated).
    pub anchor_id: i64,
    pub position: Position,
}

impl Placement {
    pub fn below_source(source_index: u32) -> Self {
        Self { anchor_id: i64::from(source_index), position: Position::Below }
    }

    pub fn below_new(token: u32) -> Self {
        Self { anchor_id: -i64::from(token), position: Position::Below }
    }
}

/// `GridOrderedRowEntry`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OrderedEntry {
    Source(u32),
    /// Index into the pending-row buffer.
    New(usize),
}

struct Node {
    entry: OrderedEntry,
    previous: Option<usize>,
    next: Option<usize>,
}

#[derive(Default)]
struct List {
    nodes: Vec<Node>,
    head: Option<usize>,
    tail: Option<usize>,
}

impl List {
    fn alloc(&mut self, entry: OrderedEntry) -> usize {
        self.nodes.push(Node { entry, previous: None, next: None });
        self.nodes.len() - 1
    }

    fn append(&mut self, node: usize) {
        match self.tail {
            None => {
                self.head = Some(node);
                self.tail = Some(node);
            }
            Some(tail) => {
                self.nodes[tail].next = Some(node);
                self.nodes[node].previous = Some(tail);
                self.tail = Some(node);
            }
        }
    }

    fn insert_before(&mut self, anchor: usize, node: usize) {
        let previous = self.nodes[anchor].previous;
        self.nodes[node].previous = previous;
        self.nodes[node].next = Some(anchor);
        match previous {
            Some(previous) => self.nodes[previous].next = Some(node),
            None => self.head = Some(node),
        }
        self.nodes[anchor].previous = Some(node);
    }

    fn insert_after(&mut self, anchor: usize, node: usize) {
        let next = self.nodes[anchor].next;
        self.nodes[node].previous = Some(anchor);
        self.nodes[node].next = next;
        match next {
            Some(next) => self.nodes[next].previous = Some(node),
            None => self.tail = Some(node),
        }
        self.nodes[anchor].next = Some(node);
    }
}

/// `buildOrderedGridRows`: the pending rows merged into `source_indices` (the loaded row order,
/// server sort and local filter applied).
///
/// `meta[i]` is `(token, placement)` of pending row `i`. Rows anchored "below" a target cluster
/// in creation order right after it; rows anchored "above" cluster immediately before it. An
/// anchor that is absent from the current source order (its source row was filtered out, or the
/// anchored pending row was deleted) falls back to the end of the list. Anchors only reference
/// rows that already exist, so processing pending rows in creation order keeps every anchor
/// placed before it is referenced.
pub fn build_ordered_rows(
    source_indices: impl IntoIterator<Item = u32>,
    meta: &[(u32, Option<Placement>)],
    new_row_count: usize,
) -> Vec<OrderedEntry> {
    let mut list = List::default();
    let mut source_nodes: HashMap<u32, usize> = HashMap::new();
    let mut pending_token_nodes: HashMap<u32, usize> = HashMap::new();
    let mut below_tail_nodes: HashMap<i64, usize> = HashMap::new();

    for source_index in source_indices {
        let node = list.alloc(OrderedEntry::Source(source_index));
        list.append(node);
        source_nodes.entry(source_index).or_insert(node);
    }

    for index in 0..new_row_count {
        let node = list.alloc(OrderedEntry::New(index));
        let item = meta.get(index);
        let Some(placement) = item.and_then(|(_, placement)| placement.as_ref()) else {
            list.append(node);
            if let Some((token, _)) = item {
                pending_token_nodes.insert(*token, node);
            }
            continue;
        };
        let token = item.map(|(token, _)| *token).unwrap_or_default();
        let anchor = if placement.anchor_id >= 0 {
            u32::try_from(placement.anchor_id).ok().and_then(|id| source_nodes.get(&id)).copied()
        } else {
            u32::try_from(-placement.anchor_id).ok().and_then(|id| pending_token_nodes.get(&id)).copied()
        };
        let Some(anchor) = anchor else {
            list.append(node);
            pending_token_nodes.insert(token, node);
            continue;
        };
        match placement.position {
            Position::Above => list.insert_before(anchor, node),
            Position::Below => {
                let after = below_tail_nodes.get(&placement.anchor_id).copied().unwrap_or(anchor);
                list.insert_after(after, node);
                below_tail_nodes.insert(placement.anchor_id, node);
            }
        }
        pending_token_nodes.insert(token, node);
    }

    let mut order = Vec::with_capacity(list.nodes.len());
    let mut current = list.head;
    while let Some(node) = current {
        order.push(list.nodes[node].entry);
        current = list.nodes[node].next;
    }
    order
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unplaced_rows_append_and_below_rows_cluster_in_creation_order() {
        let meta = [
            (1, Some(Placement { anchor_id: 0, position: Position::Below })),
            (2, Some(Placement { anchor_id: 0, position: Position::Below })),
            (3, None),
        ];
        let order = build_ordered_rows([0, 1], &meta, 3);
        assert_eq!(
            order,
            vec![
                OrderedEntry::Source(0),
                OrderedEntry::New(0),
                OrderedEntry::New(1),
                OrderedEntry::Source(1),
                OrderedEntry::New(2)
            ]
        );
    }

    #[test]
    fn missing_anchor_falls_back_to_the_end() {
        let meta = [(1, Some(Placement { anchor_id: 9, position: Position::Above }))];
        assert_eq!(build_ordered_rows([0], &meta, 1), vec![OrderedEntry::Source(0), OrderedEntry::New(0)]);
    }
}
