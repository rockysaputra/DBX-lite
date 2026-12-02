//! Redis MONITOR in the query tab (P5.4 Task 5): the source of the stream (the dbx-app reader task behind a
//! seam tests replace) and the snapshot-to-result session helpers. The surface side is
//! `query::query_surface::redis_monitor`.

pub mod session;
pub mod source;
