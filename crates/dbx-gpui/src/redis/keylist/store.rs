//! The loaded keys of one database: a flat record vector plus a map from the key's identity (`key_raw`,
//! base64 of the key bytes, R3) to its slot. One `Arc<str>` allocation per `key_raw`, shared by the record
//! and the map key (200,000 keys, review focus 3).

use std::collections::HashMap;
use std::fmt;
use std::ops::Range;
use std::sync::Arc;

use dbx_app::redis::RedisKeyInfo;
use dbx_core::db::redis_driver::{redis_key_bytes_to_raw, redis_key_raw_to_bytes};

use super::RawKey;

/// What a list row needs: identity, display text and the scan's metadata. `ttl` is -2 when unknown and -1
/// for no expiry.
#[derive(Clone, PartialEq)]
pub struct KeyRecord {
    pub key_raw: RawKey,
    pub display: Arc<str>,
    pub key_type: Arc<str>,
    pub ttl: i64,
    pub size: u64,
    pub preview: Arc<str>,
}

/// The key, its display text and the value preview are user data: `Debug` carries the type, the TTL and
/// the sizes only.
impl fmt::Debug for KeyRecord {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("KeyRecord")
            .field("key_type", &self.key_type)
            .field("ttl", &self.ttl)
            .field("size", &self.size)
            .field("key_len", &self.key_raw.len())
            .field("preview_len", &self.preview.len())
            .finish()
    }
}

#[derive(Default)]
pub struct KeyStore {
    records: Vec<KeyRecord>,
    by_raw: HashMap<RawKey, u32>,
    /// The few distinct key types (`string`, `hash`, ...), shared across records.
    types: Vec<Arc<str>>,
    empty: Option<Arc<str>>,
}

impl KeyStore {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn len(&self) -> usize {
        self.records.len()
    }

    pub fn is_empty(&self) -> bool {
        self.records.is_empty()
    }

    pub fn get(&self, raw: &str) -> Option<&KeyRecord> {
        self.by_raw.get(raw).map(|ix| &self.records[*ix as usize])
    }

    pub fn contains(&self, raw: &str) -> bool {
        self.by_raw.contains_key(raw)
    }

    pub fn index_of(&self, raw: &str) -> Option<u32> {
        self.by_raw.get(raw).copied()
    }

    /// Panics on an out-of-range slot (callers hold slots from this store).
    pub fn record(&self, ix: u32) -> &KeyRecord {
        &self.records[ix as usize]
    }

    pub fn records(&self) -> &[KeyRecord] {
        &self.records
    }

    fn intern_type(&mut self, key_type: &str) -> Arc<str> {
        if let Some(found) = self.types.iter().find(|known| known.as_ref() == key_type) {
            return found.clone();
        }
        let arc: Arc<str> = Arc::from(key_type);
        if self.types.len() < 32 {
            self.types.push(arc.clone());
        }
        arc
    }

    fn empty_text(&mut self) -> Arc<str> {
        self.empty.get_or_insert_with(|| Arc::from("")).clone()
    }

    /// `collectUniqueRedisKeys`: drops keys whose raw is already present (also within `keys`), appends the
    /// rest in order and returns the appended slot range.
    pub fn append_unique(&mut self, keys: Vec<RedisKeyInfo>) -> Range<u32> {
        let start = self.records.len() as u32;
        self.records.reserve(keys.len());
        self.by_raw.reserve(keys.len());
        for key in keys {
            if self.by_raw.contains_key(key.key_raw.as_str()) {
                continue;
            }
            let raw: RawKey = Arc::from(key.key_raw);
            let key_type = self.intern_type(&key.key_type);
            let preview = if key.value_preview.is_empty() { self.empty_text() } else { Arc::from(key.value_preview) };
            let ix = self.records.len() as u32;
            self.by_raw.insert(raw.clone(), ix);
            self.records.push(KeyRecord {
                key_raw: raw,
                display: Arc::from(key.key_display),
                key_type,
                ttl: key.ttl,
                size: key.size,
                preview,
            });
        }
        start..self.records.len() as u32
    }

    /// Puts `rec` first (`upsertCreatedKey`: a created key shows on top); every other slot moves down.
    /// False (and no change) when the raw is already present.
    pub fn insert_front(&mut self, rec: KeyRecord) -> bool {
        if self.by_raw.contains_key(&rec.key_raw) {
            return false;
        }
        self.by_raw.insert(rec.key_raw.clone(), 0);
        self.records.insert(0, rec);
        self.reindex();
        true
    }

    /// Drops every record from `len` on (rolls a Fetch All publication back).
    pub fn truncate(&mut self, len: usize) {
        if len >= self.records.len() {
            return;
        }
        for rec in self.records.drain(len..) {
            self.by_raw.remove(&rec.key_raw);
        }
    }

    fn reindex(&mut self) {
        for (ix, rec) in self.records.iter().enumerate() {
            if let Some(slot) = self.by_raw.get_mut(&rec.key_raw) {
                *slot = ix as u32;
            }
        }
    }

    /// Removes one key; later slots shift down by one.
    pub fn remove(&mut self, raw: &str) -> bool {
        let Some(ix) = self.by_raw.remove(raw) else { return false };
        self.records.remove(ix as usize);
        for (offset, rec) in self.records[ix as usize..].iter().enumerate() {
            if let Some(slot) = self.by_raw.get_mut(&rec.key_raw) {
                *slot = ix + offset as u32;
            }
        }
        true
    }

    /// Removes many keys with one re-index; returns how many were present.
    pub fn remove_many(&mut self, raws: &[RawKey]) -> usize {
        let mut removed = 0;
        for raw in raws {
            if self.by_raw.remove(raw).is_some() {
                removed += 1;
            }
        }
        if removed > 0 {
            let by_raw = &self.by_raw;
            self.records.retain(|rec| by_raw.contains_key(&rec.key_raw));
            self.reindex();
        }
        removed
    }

    /// Renames in place: the slot keeps its position. False when `old` is absent or `new` is already another
    /// key (a rename never overwrites).
    pub fn rename(&mut self, old: &str, new: RawKey, display: Arc<str>) -> bool {
        let Some(&ix) = self.by_raw.get(old) else { return false };
        if old != new.as_ref() && self.by_raw.contains_key(&new) {
            return false;
        }
        self.by_raw.remove(old);
        self.by_raw.insert(new.clone(), ix);
        let rec = &mut self.records[ix as usize];
        rec.key_raw = new;
        rec.display = display;
        true
    }

    /// `updateRedisKeyInfoMetadataByRaw`: type, ttl, size and preview of the stored key (not its display);
    /// the slot stays. False when the key is absent.
    pub fn update_metadata(&mut self, rec: KeyRecord) -> bool {
        let Some(&ix) = self.by_raw.get(&rec.key_raw) else { return false };
        let key_type = self.intern_type(&rec.key_type);
        let slot = &mut self.records[ix as usize];
        slot.key_type = key_type;
        slot.ttl = rec.ttl;
        slot.size = rec.size;
        slot.preview = rec.preview;
        true
    }

    /// Replaces the whole record at the key's slot, display included (the stored `key_raw` allocation is
    /// kept). False when absent.
    pub fn replace(&mut self, rec: KeyRecord) -> bool {
        let Some(&ix) = self.by_raw.get(&rec.key_raw) else { return false };
        let old_raw = self.records[ix as usize].key_raw.clone();
        self.records[ix as usize] = KeyRecord { key_raw: old_raw, ..rec };
        true
    }

    pub fn clear(&mut self) {
        self.records = Vec::new();
        self.by_raw = HashMap::new();
    }
}

/// `redisKeyTextToRaw`: base64 of the UTF-8 bytes.
pub fn key_text_to_raw(text: &str) -> RawKey {
    Arc::from(redis_key_bytes_to_raw(text.as_bytes()))
}

/// `redisKeyRawToText`: `None` for a key that is not valid UTF-8 or not base64.
pub fn key_raw_to_text(raw: &str) -> Option<String> {
    String::from_utf8(redis_key_raw_to_bytes(raw).ok()?).ok()
}

/// `redisKeyTextToDisplay`: the backslash doubled (the display form of a key).
pub fn key_text_to_display(text: &str) -> String {
    text.replace('\\', "\\\\")
}
