//! The model of one collection page set (P5.3 Task 4): the loaded items of a list, set, hash or zset, the scan
//! cursor, the total, the active server-side filter and the sort. Pure: no GPUI.
//!
//! Vue: `RedisValueViewer.vue:171-192`, `:630-640`, `:1096-1100` (`collectionCountLabel`), `:2179-2184`
//! (`collectionRowId`), `:780-785`, `redisValuePresentation.ts` (`getRedisMemberSelectionKey`).
//!
//! `Debug` of everything that holds member text prints counts only (rule 7).

use std::fmt;
use std::hash::{Hash, Hasher};

use dbx_app::redis::{
    RedisCollectionPage, RedisHashItem, RedisListItem, RedisSetItem, RedisValue, RedisValueData, RedisZsetItem,
};

/// The page size of a search and of `load_more` (`RVV:1132`, `:1619`).
pub const PAGE_SIZE: usize = 200;

/// The four collection kinds the frame serves.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CollectionKind {
    List,
    Set,
    Hash,
    Zset,
}

impl CollectionKind {
    /// The `key_type` the backend's `load_more` takes (`redisKind`).
    pub fn key_type(self) -> &'static str {
        match self {
            CollectionKind::List => "list",
            CollectionKind::Set => "set",
            CollectionKind::Hash => "hash",
            CollectionKind::Zset => "zset",
        }
    }

    /// The `collectionCountLabel` kind: `items`, `fields` or `members` (a set counts items, a zset members).
    pub fn count_noun(self) -> &'static str {
        match self {
            CollectionKind::List | CollectionKind::Set => "items",
            CollectionKind::Hash => "fields",
            CollectionKind::Zset => "members",
        }
    }

    /// `redis.{items|fields|members}`.
    pub fn count_key(self) -> &'static str {
        match self {
            CollectionKind::List | CollectionKind::Set => "redis.items",
            CollectionKind::Hash => "redis.fields",
            CollectionKind::Zset => "redis.members",
        }
    }

    /// `redis.loaded{Items|Fields|Members}`.
    pub fn loaded_key(self) -> &'static str {
        match self {
            CollectionKind::List | CollectionKind::Set => "redis.loadedItems",
            CollectionKind::Hash => "redis.loadedFields",
            CollectionKind::Zset => "redis.loadedMembers",
        }
    }

    /// The search box placeholder (`:2977`, `:3025`, `:3076`, `:3169`).
    pub fn search_placeholder_key(self) -> &'static str {
        match self {
            CollectionKind::List => "redis.searchItems",
            CollectionKind::Set | CollectionKind::Zset => "redis.searchMembers",
            CollectionKind::Hash => "redis.searchFields",
        }
    }

    pub fn of_value(value: &RedisValue) -> Option<Self> {
        match &value.data {
            RedisValueData::List { .. } => Some(CollectionKind::List),
            RedisValueData::Set { .. } => Some(CollectionKind::Set),
            RedisValueData::Hash { .. } => Some(CollectionKind::Hash),
            RedisValueData::Zset { .. } => Some(CollectionKind::Zset),
            _ => None,
        }
    }

    pub fn of_page(page: &RedisCollectionPage) -> Self {
        match page {
            RedisCollectionPage::List { .. } => CollectionKind::List,
            RedisCollectionPage::Set { .. } => CollectionKind::Set,
            RedisCollectionPage::Hash { .. } => CollectionKind::Hash,
            RedisCollectionPage::Zset { .. } => CollectionKind::Zset,
        }
    }
}

/// One loaded row's data.
#[derive(Clone)]
pub enum Item {
    List(RedisListItem),
    Set(RedisSetItem),
    Hash(RedisHashItem),
    Zset(RedisZsetItem),
}

impl fmt::Debug for Item {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Item::List(item) => write!(f, "List(#{})", item.index),
            Item::Set(_) => write!(f, "Set"),
            Item::Hash(_) => write!(f, "Hash"),
            Item::Zset(_) => write!(f, "Zset"),
        }
    }
}

impl Item {
    pub fn kind(&self) -> CollectionKind {
        match self {
            Item::List(_) => CollectionKind::List,
            Item::Set(_) => CollectionKind::Set,
            Item::Hash(_) => CollectionKind::Hash,
            Item::Zset(_) => CollectionKind::Zset,
        }
    }

    /// The identity of the member a row stands for (the raw bytes, never the text: two fields that read the same
    /// can differ in bytes). It hashes the whole `raw_base64`, so it is not for a render path: the row previews
    /// carry it, computed once per page.
    pub fn member_key(&self) -> MemberKey {
        match self {
            Item::List(item) => MemberKey::List(item.index),
            Item::Set(item) => MemberKey::Set(member_hash(&item.member.raw_base64)),
            Item::Hash(item) => MemberKey::Hash(member_hash(&item.field.raw_base64)),
            Item::Zset(item) => MemberKey::Zset(member_hash(&item.member.raw_base64), item.score.clone()),
        }
    }
}

/// A short stable hash of a member's `raw_base64` (rule 3: an identity never copies the member). The hasher has
/// fixed keys, so equal bytes give equal hashes in every call.
pub fn member_hash(raw_base64: &str) -> u64 {
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    raw_base64.hash(&mut hasher);
    hasher.finish()
}

/// `getRedisMemberSelectionKey`: which member is selected (`isSelectedMember`).
#[derive(Clone, PartialEq, Eq, Hash)]
pub enum MemberKey {
    List(u64),
    /// [`member_hash`] of the member's `raw_base64`.
    Set(u64),
    /// [`member_hash`] of the field's `raw_base64`.
    Hash(u64),
    /// [`member_hash`] of the member's `raw_base64`, and the score text.
    Zset(u64, String),
    /// A stream field: the entry id and the field's index (Task 7).
    Stream(String, usize),
}

impl fmt::Debug for MemberKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            MemberKey::List(index) => write!(f, "List(#{index})"),
            MemberKey::Set(_) => write!(f, "Set"),
            MemberKey::Hash(_) => write!(f, "Hash"),
            MemberKey::Zset(..) => write!(f, "Zset"),
            MemberKey::Stream(_, index) => write!(f, "Stream(field {index})"),
        }
    }
}

/// `collectionRowId` (`RVV:2179-2184`): the key of a row in the list. The position stands in for the member's
/// bytes, which would copy the whole member into an element id on every frame.
pub fn item_identity(item: &Item, ix: usize) -> String {
    match item {
        Item::List(item) => format!("list-{}", item.index),
        Item::Hash(_) => format!("hash-{ix}"),
        Item::Zset(_) => format!("zset-{ix}"),
        Item::Set(_) => format!("set-{ix}"),
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SortDir {
    Asc,
    Desc,
}

impl SortDir {
    /// What `load_more` takes (`sortDirection`).
    pub fn as_str(self) -> &'static str {
        match self {
            SortDir::Asc => "asc",
            SortDir::Desc => "desc",
        }
    }

    pub fn toggled(self) -> Self {
        match self {
            SortDir::Asc => SortDir::Desc,
            SortDir::Desc => SortDir::Asc,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HashSortBy {
    Field,
    Value,
}

/// `hashSortBy`, `hashSortDir`, `zsetSortDir` (`RVV:186-188`). Tasks 5 and 6 own the toggles and the orders.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Sort {
    pub hash_by: Option<HashSortBy>,
    pub hash_dir: SortDir,
    pub zset_dir: SortDir,
}

impl Default for Sort {
    fn default() -> Self {
        Sort { hash_by: None, hash_dir: SortDir::Asc, zset_dir: SortDir::Asc }
    }
}

/// `collectionCountLabel`'s arguments: the plain `{count}` text, or "n of m loaded".
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CountLabel {
    pub loaded: usize,
    /// `None` when no total is known, a filter is active, or the total equals what is loaded.
    pub total: Option<u64>,
}

pub struct CollectionState {
    kind: CollectionKind,
    items: Vec<Item>,
    cursor: Option<u64>,
    total: Option<u64>,
    active_filter: Option<String>,
    sort: Sort,
    first_page_len: usize,
}

impl fmt::Debug for CollectionState {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CollectionState")
            .field("kind", &self.kind)
            .field("items", &self.items.len())
            .field("cursor", &self.cursor)
            .field("total", &self.total)
            .field("filtered", &self.active_filter.is_some())
            .finish()
    }
}

/// The items and cursor of a page, and the kind it carries.
pub fn page_parts(page: RedisCollectionPage) -> (CollectionKind, Vec<Item>, Option<u64>) {
    match page {
        RedisCollectionPage::List { items, scan_cursor } => {
            (CollectionKind::List, items.into_iter().map(Item::List).collect(), scan_cursor)
        }
        RedisCollectionPage::Set { items, scan_cursor } => {
            (CollectionKind::Set, items.into_iter().map(Item::Set).collect(), scan_cursor)
        }
        RedisCollectionPage::Hash { items, scan_cursor } => {
            (CollectionKind::Hash, items.into_iter().map(Item::Hash).collect(), scan_cursor)
        }
        RedisCollectionPage::Zset { items, scan_cursor } => {
            (CollectionKind::Zset, items.into_iter().map(Item::Zset).collect(), scan_cursor)
        }
    }
}

impl CollectionState {
    /// The first page of a loaded value; `None` for a value that is not a collection.
    pub fn from_value(value: &RedisValue) -> Option<Self> {
        let (kind, items, cursor, total) = match &value.data {
            RedisValueData::List { items, total, scan_cursor } => {
                (CollectionKind::List, items.iter().cloned().map(Item::List).collect::<Vec<_>>(), *scan_cursor, *total)
            }
            RedisValueData::Set { items, total, scan_cursor } => {
                (CollectionKind::Set, items.iter().cloned().map(Item::Set).collect(), *scan_cursor, *total)
            }
            RedisValueData::Hash { items, total, scan_cursor } => {
                (CollectionKind::Hash, items.iter().cloned().map(Item::Hash).collect(), *scan_cursor, *total)
            }
            RedisValueData::Zset { items, total, scan_cursor } => {
                (CollectionKind::Zset, items.iter().cloned().map(Item::Zset).collect(), *scan_cursor, *total)
            }
            _ => return None,
        };
        let first_page_len = items.len();
        Some(CollectionState {
            kind,
            items,
            cursor,
            total: Some(total),
            active_filter: None,
            sort: Sort::default(),
            first_page_len,
        })
    }

    /// A state with no rows yet (a pane before its first value lands).
    pub fn empty(kind: CollectionKind) -> Self {
        CollectionState {
            kind,
            items: Vec::new(),
            cursor: None,
            total: None,
            active_filter: None,
            sort: Sort::default(),
            first_page_len: 0,
        }
    }

    pub fn kind(&self) -> CollectionKind {
        self.kind
    }

    pub fn items(&self) -> &[Item] {
        &self.items
    }

    pub fn len(&self) -> usize {
        self.items.len()
    }

    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    pub fn cursor(&self) -> Option<u64> {
        self.cursor
    }

    pub fn total(&self) -> Option<u64> {
        self.total
    }

    pub fn active_filter(&self) -> Option<&str> {
        self.active_filter.as_deref()
    }

    pub fn sort(&self) -> Sort {
        self.sort
    }

    pub fn set_sort(&mut self, sort: Sort) {
        self.sort = sort;
    }

    /// The length of the page the value was loaded with (`redisValueCollectionItems(data).length`).
    pub fn first_page_len(&self) -> usize {
        self.first_page_len
    }

    /// `hasMore` (`RVV:630`): a cursor above zero.
    pub fn has_more(&self) -> bool {
        self.cursor.is_some_and(|cursor| cursor > 0)
    }

    /// `collectionCountLabel(kind, loaded, activeQuery ? null : total)`: the total only shows with no filter active
    /// and when it differs from what is loaded.
    pub fn count_label_args(&self) -> CountLabel {
        let total = if self.active_filter.is_some() { None } else { self.total };
        let total = total.filter(|total| *total != self.items.len() as u64);
        CountLabel { loaded: self.items.len(), total }
    }

    /// A search result: the items and cursor are replaced and the filter becomes active (empty text clears it).
    pub fn replace_page(&mut self, items: Vec<Item>, cursor: Option<u64>, filter: Option<String>) {
        self.items = items;
        self.cursor = cursor;
        self.active_filter = filter.filter(|text| !text.is_empty());
    }

    /// `loadMore`'s answer: the items append, the cursor moves on.
    pub fn append_page(&mut self, items: Vec<Item>, cursor: Option<u64>) {
        self.items.extend(items);
        self.cursor = cursor;
    }

    /// `hasExpandedCollectionPage` (`RVV:780-783`): more rows than the first page held.
    pub fn expanded_past_first_page(&self, first_page_len: usize) -> bool {
        self.items.len() > first_page_len
    }
}

#[cfg(test)]
mod tests {
    use base64::Engine as _;
    use dbx_core::db::redis_driver::{RedisBlob, RedisBlobEncoding};

    use super::*;

    fn blob(bytes: &[u8]) -> RedisBlob {
        RedisBlob {
            raw_base64: base64::engine::general_purpose::STANDARD.encode(bytes),
            encoding: RedisBlobEncoding::Utf8,
        }
    }

    fn value(data: RedisValueData) -> RedisValue {
        RedisValue { key_display: "k".into(), key_raw: "az==".into(), ttl: -1, redis_type: "x".into(), data }
    }

    fn list(n: usize, total: u64, cursor: Option<u64>) -> RedisValue {
        let items = (0..n).map(|i| RedisListItem { index: i as u64, value: blob(b"v") }).collect();
        value(RedisValueData::List { items, total, scan_cursor: cursor })
    }

    #[test]
    fn state_from_value_for_four_kinds() {
        let set = value(RedisValueData::Set {
            items: vec![RedisSetItem { member: blob(b"a") }],
            total: 1,
            scan_cursor: None,
        });
        let hash = value(RedisValueData::Hash {
            items: vec![RedisHashItem { field: blob(b"f"), value: blob(b"v"), field_ttl: None }],
            total: 1,
            scan_cursor: None,
        });
        let zset = value(RedisValueData::Zset {
            items: vec![RedisZsetItem { score: "1".into(), member: blob(b"m") }],
            total: 9,
            scan_cursor: Some(3),
        });
        for (v, kind) in [
            (list(2, 2, None), CollectionKind::List),
            (set, CollectionKind::Set),
            (hash, CollectionKind::Hash),
            (zset, CollectionKind::Zset),
        ] {
            let state = CollectionState::from_value(&v).expect("a collection");
            assert_eq!(state.kind(), kind);
            assert!(!state.is_empty());
            assert!(state.items().iter().all(|item| item.kind() == kind));
        }
        let string = value(RedisValueData::Unknown);
        assert!(CollectionState::from_value(&string).is_none());
    }

    #[test]
    fn has_more_needs_cursor_above_zero() {
        for (cursor, more) in [(None, false), (Some(0), false), (Some(1), true), (Some(200), true)] {
            assert_eq!(CollectionState::from_value(&list(1, 5, cursor)).unwrap().has_more(), more, "{cursor:?}");
        }
    }

    #[test]
    fn count_label_shows_loaded_of_total() {
        let state = CollectionState::from_value(&list(2, 100, Some(5))).unwrap();
        assert_eq!(state.count_label_args(), CountLabel { loaded: 2, total: Some(100) });
        let same = CollectionState::from_value(&list(2, 2, None)).unwrap();
        assert_eq!(same.count_label_args(), CountLabel { loaded: 2, total: None });
    }

    #[test]
    fn count_label_drops_total_while_searching() {
        let mut state = CollectionState::from_value(&list(2, 100, Some(5))).unwrap();
        state.replace_page(vec![Item::List(RedisListItem { index: 7, value: blob(b"x") })], None, Some("x".into()));
        assert_eq!(state.count_label_args(), CountLabel { loaded: 1, total: None });
        assert_eq!(state.active_filter(), Some("x"));
        // An empty query clears the filter again and the total returns.
        state.replace_page(vec![], None, Some(String::new()));
        assert_eq!(state.active_filter(), None);
        assert_eq!(state.count_label_args().total, Some(100));
    }

    #[test]
    fn append_and_expansion() {
        let mut state = CollectionState::from_value(&list(2, 100, Some(5))).unwrap();
        assert!(!state.expanded_past_first_page(state.first_page_len()));
        state.append_page(vec![Item::List(RedisListItem { index: 2, value: blob(b"x") })], Some(0));
        assert_eq!(state.len(), 3);
        assert!(!state.has_more());
        assert!(state.expanded_past_first_page(state.first_page_len()));
        assert!(state.first_page_len() == 2);
    }

    #[test]
    fn member_identity_is_raw_base64() {
        // Two hash fields that read the same as text but differ in bytes stay distinct.
        let a = Item::Hash(RedisHashItem {
            field: RedisBlob { raw_base64: "/w==".into(), encoding: RedisBlobEncoding::Binary },
            value: blob(b"v"),
            field_ttl: None,
        });
        let b = Item::Hash(RedisHashItem {
            field: RedisBlob { raw_base64: "/g==".into(), encoding: RedisBlobEncoding::Binary },
            value: blob(b"v"),
            field_ttl: None,
        });
        assert_ne!(a.member_key(), b.member_key());
        assert_eq!(a.member_key(), a.clone().member_key());
        assert_eq!(item_identity(&a, 3), "hash-3");
        let z1 = Item::Zset(RedisZsetItem { score: "1".into(), member: blob(b"m") });
        let z2 = Item::Zset(RedisZsetItem { score: "2".into(), member: blob(b"m") });
        assert_ne!(z1.member_key(), z2.member_key());
        let list = Item::List(RedisListItem { index: 4, value: blob(b"m") });
        assert_eq!(item_identity(&list, 9), "list-4");
        // An element id never carries the member: a 10 MiB member leaves it short.
        let huge = Item::Set(RedisSetItem { member: blob(&vec![b'x'; 10 * 1024 * 1024]) });
        assert!(item_identity(&huge, 12).len() < 32);
        assert_eq!(list.member_key(), MemberKey::List(4));
    }

    #[test]
    fn debug_prints_no_member_text() {
        let item = Item::Set(RedisSetItem { member: blob(b"secret-member") });
        let state = CollectionState::from_value(&value(RedisValueData::Set {
            items: vec![RedisSetItem { member: blob(b"secret-member") }],
            total: 1,
            scan_cursor: None,
        }))
        .unwrap();
        for text in [format!("{item:?}"), format!("{state:?}"), format!("{:?}", item.member_key())] {
            assert!(!text.contains("c2VjcmV0"), "{text}");
            assert!(!text.contains("secret"), "{text}");
        }
    }

    #[test]
    fn kinds_name_their_labels() {
        assert_eq!(CollectionKind::Set.count_key(), "redis.items");
        assert_eq!(CollectionKind::Set.search_placeholder_key(), "redis.searchMembers");
        assert_eq!(CollectionKind::Zset.loaded_key(), "redis.loadedMembers");
        assert_eq!(CollectionKind::Hash.search_placeholder_key(), "redis.searchFields");
        assert_eq!(SortDir::Asc.toggled().as_str(), "desc");
    }
}
