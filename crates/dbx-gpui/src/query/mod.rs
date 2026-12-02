//! Query tabs: the SQL editor bound to a connection target, the run flow over the result model
//! (`query_surface`), and the pieces they join: rules, executor, guards, toolbar, result pane.
//! The fixture surface opens as a workspace tab with `DBX_GPUI_FIXTURE=1` or a memory scenario
//! (`scenario.rs`).

pub mod executor;
pub mod fixture;
pub mod guarded;
pub mod guards;
pub mod parameter_dialog;
pub mod query_surface;
pub mod ranges;
pub mod redis_effects;
pub mod redis_safety;
pub mod result_pane;
pub mod results;
pub mod rules;
pub mod safety;
pub mod target;
pub mod target_picker;
pub mod toolbar;

pub use query_surface::{PageRequest, QuerySurface, QuerySurfaceEvent, RunOptions, TabRunState, RESULTS_PANE_PERCENT};

/// Env var that opens the fixture query surface on a normal launch.
pub const FIXTURE_ENV: &str = "DBX_GPUI_FIXTURE";

/// `DBX_GPUI_FIXTURE=1`.
pub fn fixture_requested() -> bool {
    std::env::var(FIXTURE_ENV).is_ok_and(|value| value.trim() == "1")
}
