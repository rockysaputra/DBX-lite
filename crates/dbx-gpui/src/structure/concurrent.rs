//! PostgreSQL `CREATE INDEX CONCURRENTLY` availability and its timeout floor
//! (`lib/table/concurrentIndexAvailability.ts` "CIA", `TableStructureEditor.vue:3440-3504` "TSE",
//! `lib/sql/queryTimeout.ts:21,43-47` "QT").
//!
//! Two layers keep a stale `concurrently` flag from turning into a blocking `CREATE INDEX`:
//! layer A ([`normalize_unsupported_concurrent_indexes`]) clears or keeps the flag when availability
//! changes and reports the drafts it invalidated; layer B ([`concurrent_index_blocking`]) blocks the
//! preview and the apply while any flagged draft is no longer available.

use std::sync::LazyLock;

use regex::Regex;

use super::capabilities::TableStructureCapabilities;
use super::draft::IndexDraft;

/// Vue `ConcurrentIndexUnavailableReason` (CIA:12).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ConcurrentUnavailableReason {
    Existing,
    Partitioned,
    Unknown,
    Primary,
    MarkedForDrop,
    Unsupported,
}

/// Vue `ConcurrentIndexAvailability` (CIA:14-17): `reason` is `None` when enabled.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ConcurrentAvailability {
    pub enabled: bool,
    pub reason: Option<ConcurrentUnavailableReason>,
}

impl ConcurrentAvailability {
    const ENABLED: Self = Self { enabled: true, reason: None };

    fn unavailable(reason: ConcurrentUnavailableReason) -> Self {
        Self { enabled: false, reason: Some(reason) }
    }
}

/// The editor state the availability reads besides the draft and the capabilities:
/// `partitionStatusKnown`, `isPartitionedParent`, `indexesLoading` and
/// `concurrentAvailabilityInvalidated` (TSE:394, :3452, :3464-3465).
#[derive(Clone, Copy, Debug)]
pub struct ConcurrentInputs {
    pub partition_status_known: bool,
    pub is_partitioned_parent: bool,
    pub indexes_loading: bool,
    pub availability_invalidated: bool,
}

/// `getConcurrentIndexAvailability` (CIA:35-43), checked in Vue's order.
fn availability_for(
    has_original: bool,
    is_primary: bool,
    marked_for_drop: bool,
    is_partitioned_parent: bool,
    partition_status_known: bool,
    supports_index_concurrent: bool,
    supports_create_index: bool,
) -> ConcurrentAvailability {
    use ConcurrentUnavailableReason as R;
    if marked_for_drop {
        return ConcurrentAvailability::unavailable(R::MarkedForDrop);
    }
    if is_primary {
        return ConcurrentAvailability::unavailable(R::Primary);
    }
    if has_original {
        return ConcurrentAvailability::unavailable(R::Existing);
    }
    if is_partitioned_parent {
        return ConcurrentAvailability::unavailable(R::Partitioned);
    }
    if !partition_status_known {
        return ConcurrentAvailability::unavailable(R::Unknown);
    }
    if !supports_index_concurrent || !supports_create_index {
        return ConcurrentAvailability::unavailable(R::Unsupported);
    }
    ConcurrentAvailability::ENABLED
}

/// `concurrentIndexAvailabilityState` (TSE:3459-3469): the decision on the availability inputs
/// alone, without the indexes-loading flag.
fn availability_state(
    index: &IndexDraft,
    caps: &TableStructureCapabilities,
    inputs: &ConcurrentInputs,
) -> ConcurrentAvailability {
    availability_for(
        index.original.is_some(),
        index.is_primary,
        index.marked_for_drop,
        inputs.is_partitioned_parent,
        inputs.partition_status_known,
        caps.index_concurrent,
        caps.create_index,
    )
}

/// `concurrentIndexAvailability` (TSE:3451-3454 over CIA:35): unknown while the indexes load.
pub fn concurrent_index_availability(
    index: &IndexDraft,
    caps: &TableStructureCapabilities,
    inputs: &ConcurrentInputs,
) -> ConcurrentAvailability {
    if inputs.indexes_loading {
        return ConcurrentAvailability::unavailable(ConcurrentUnavailableReason::Unknown);
    }
    availability_state(index, caps, inputs)
}

/// CIA:53 `CREATE [UNIQUE] INDEX CONCURRENTLY [IF NOT EXISTS] [schema.]name`, flag `i`. Keywords
/// fold ASCII only, as a non-unicode JavaScript regex does; the identifier classes already list
/// both cases.
static CONCURRENT_INDEX_NAME: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r#"(?i-u:CREATE)\s+(?:(?i-u:UNIQUE)\s+)?(?i-u:INDEX)\s+(?i-u:CONCURRENTLY)\s+(?:(?i-u:IF)\s+(?i-u:NOT)\s+(?i-u:EXISTS)\s+)?(?:(?:"[^"]+"|[A-Za-z_][A-Za-z0-9_$]*)\s*\.\s*)?(?:"([^"]+)"|([A-Za-z_][A-Za-z0-9_$]*))"#,
    )
    .expect("valid concurrent index regex")
});

/// `concurrentIndexNamesInStatements` (CIA:53-61): the first match per statement.
pub fn concurrent_index_names_in_statements(statements: &[String]) -> Vec<String> {
    statements
        .iter()
        .filter_map(|sql| {
            let captures = CONCURRENT_INDEX_NAME.captures(sql)?;
            let name = captures.get(1).or_else(|| captures.get(2))?.as_str();
            (!name.is_empty()).then(|| name.to_string())
        })
        .collect()
}

/// Layer A: `normalizeUnsupportedConcurrentIndexes` (CIA:70-80) run the way
/// `normalizeConcurrentIndexDraftsForCurrentAvailability` runs it (TSE:3478-3486). A no-op when the
/// dialect has no concurrent builds (TSE:3482). Every flagged draft that is no longer available is
/// reported; an `Unknown` reason keeps the flag (a later probe may restore it), every other reason
/// clears it. The resolver ignores the indexes-loading flag (TSE:3456-3458).
pub fn normalize_unsupported_concurrent_indexes(
    indexes: Vec<IndexDraft>,
    caps: &TableStructureCapabilities,
    inputs: &ConcurrentInputs,
) -> (Vec<IndexDraft>, Vec<String>) {
    if !caps.index_concurrent {
        return (indexes, Vec::new());
    }
    let mut invalidated = Vec::new();
    let normalized = indexes
        .into_iter()
        .map(|mut index| {
            if index.concurrently != Some(true) {
                return index;
            }
            let availability = availability_state(&index, caps, inputs);
            if availability.enabled {
                return index;
            }
            invalidated.push(index.id.clone());
            if availability.reason != Some(ConcurrentUnavailableReason::Unknown) {
                index.concurrently = Some(false);
            }
            index
        })
        .collect();
    (normalized, invalidated)
}

/// Layer B: `concurrentIndexBlockingWarning` (TSE:3498-3504) as a flag. Dialects without
/// concurrent builds never block (the core builder ignores the flag there).
pub fn concurrent_index_blocking(
    indexes: &[IndexDraft],
    caps: &TableStructureCapabilities,
    inputs: &ConcurrentInputs,
) -> bool {
    caps.index_concurrent
        && indexes.iter().any(|index| {
            index.concurrently == Some(true) && !concurrent_index_availability(index, caps, inputs).enabled
        })
}

/// `CONCURRENT_INDEX_QUERY_TIMEOUT_SECS` (QT:21): the 30-minute floor for a concurrent build.
pub const CONCURRENT_INDEX_QUERY_TIMEOUT_SECS: u64 = 1800;

/// `queryTimeoutSecsForConcurrentIndex` (QT:43-47): the floor applies only to a concurrent build,
/// never overrides unlimited (0) and never shortens a larger timeout.
pub fn query_timeout_secs_for_concurrent_index(configured: u64, has_concurrent: bool) -> u64 {
    if !has_concurrent || configured == 0 {
        return configured;
    }
    configured.max(CONCURRENT_INDEX_QUERY_TIMEOUT_SECS)
}
