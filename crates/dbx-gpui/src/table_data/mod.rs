//! Table-data editing foundation (P2.6): the capability layer (`TC`, `TE`), the `TableMeta`
//! loader (`tableMetadataCache.ts`) and query-result metadata (`buildQueryMetadataPatch`).

pub mod capabilities;
pub mod conditions;
pub mod header;
pub mod keyset;
pub mod meta;
pub mod open_policy;
pub mod query_meta;
pub mod sql;
pub mod surface;

pub use capabilities::{SyntheticKey, TableDataCapability};
pub use meta::{CacheStatus, HeaderContext, TableMeta, TableMetaCache, TableMetaRequest};
pub use open_policy::{DataTabReuseMode, DataTabTarget, OpenMode};
pub use query_meta::{query_meta_patch, DisplaySourceColumn, QueryMetaPatch};
pub use surface::{LoadIntent, TableDataEvent, TableDataSurface};
