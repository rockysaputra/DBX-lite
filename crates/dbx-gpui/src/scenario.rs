//! Scripted memory scenarios, selected with `DBX_GPUI_SCENARIO`.
//!
//! `five-wide-tabs` drives the query surface with GPUI timers and, at each mark, reads
//! this process's own `phys_footprint` ([`crate::footprint`]), prints
//! `DBX_GPUI_MARK <mark>` and appends one JSON line to `DBX_GPUI_MEASURE_OUT`.
//! Each mark is sampled at the end of its dwell, so the number is the settled
//! value: `idle` 15 s after the window is shown, `five-tabs` 15 s after the
//! fifth grid was scrolled, `closed` / `cycle-<n>` 30 s after clearing the results,
//! `cycle-<n>-open` 15 s after a cycle's five runs are open.
//!
//! The five "tabs" are five result runs of 10,000 x 20 rows, opened through the run-in-new-result
//! path (`Mod+\``) with an explicit 10,000-row pagination (Vue `options.pagination`), so the
//! workload stays comparable with the baseline (plan ruling R4). The JSON key `tabs` is kept and
//! counts runs (`runs` carries the same number).

use std::fs::OpenOptions;
use std::io::Write as _;
use std::path::PathBuf;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use gpui_kit::{AnyWindowHandle, AppContext as _, AsyncApp, Entity};

use crate::core_session::WIDE_FIXTURE_SQL;
use crate::footprint;
use crate::query::{QuerySurface, RunOptions};
pub use crate::tabs::result_cache::ResultCachePolicy;

/// Env var that selects a scenario at launch.
pub const SCENARIO_ENV: &str = "DBX_GPUI_SCENARIO";
/// Run number written into every JSON line (0 when unset).
pub const RUN_ENV: &str = "DBX_GPUI_RUN";
/// JSONL file the marks are appended to (stdout only when unset).
pub const MEASURE_OUT_ENV: &str = "DBX_GPUI_MEASURE_OUT";
/// Runs opened per round.
pub const TABS: usize = 5;
/// The explicit page size of a run (`options.pagination.limit`): the whole 10,000-row fixture.
pub const WIDE_PAGE_ROWS: usize = 10_000;
/// Polls (of `Plan::frame`) before giving up on a grid mount or scroll: 5 s.
pub const FRAME_POLLS: usize = 100;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Scenario {
    FiveWideTabs,
}

/// The result cache policy of a launch (plan Ruling R11): a memory scenario keeps every run in memory so
/// its workload stays the one the baseline measured; a normal launch evicts as Tauri does. `main` sets it
/// as a global before the window opens.
pub fn result_cache_policy(scenario: Option<Scenario>) -> ResultCachePolicy {
    match scenario {
        Some(_) => ResultCachePolicy::Disabled,
        None => ResultCachePolicy::Enabled,
    }
}

impl Scenario {
    pub fn parse(value: &str) -> Option<Scenario> {
        match value.trim() {
            "five-wide-tabs" => Some(Scenario::FiveWideTabs),
            _ => None,
        }
    }

    pub fn from_env() -> Option<Scenario> {
        std::env::var(SCENARIO_ENV).ok().as_deref().and_then(Scenario::parse)
    }
}

/// Dwell times of `five-wide-tabs`.
#[derive(Clone, Copy, Debug)]
pub struct Plan {
    pub idle: Duration,
    pub open: Duration,
    pub closed: Duration,
    /// Poll interval while waiting for a frame to mount / scroll a grid.
    pub frame: Duration,
    pub cycles: usize,
}

impl Plan {
    pub const FIVE_WIDE_TABS: Plan = Plan {
        idle: Duration::from_secs(15),
        open: Duration::from_secs(15),
        closed: Duration::from_secs(30),
        frame: Duration::from_millis(50),
        cycles: 5,
    };
}

/// What the result runs looked like when a mark was sampled.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct TabsState {
    /// Result runs held by the surface.
    pub runs: usize,
    pub grids_mounted: usize,
    /// Mounted grids whose top row, applied by a frame, is the middle row (±1).
    pub grids_scrolled: usize,
}

fn tabs_state(surface: &QuerySurface, cx: &gpui_kit::App) -> TabsState {
    let runs = surface.results(cx).runs().len();
    let (grids_mounted, grids_scrolled) = surface.result_pane().read(cx).grid_scroll_state(cx);
    TabsState { runs, grids_mounted, grids_scrolled }
}

/// `SystemTime` as RFC 3339 UTC with milliseconds.
pub fn rfc3339_utc(time: SystemTime) -> String {
    let since = time.duration_since(UNIX_EPOCH).unwrap_or_default();
    let secs = since.as_secs();
    let (days, rem) = ((secs / 86_400) as i64, secs % 86_400);
    // Howard Hinnant's civil_from_days.
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + (month <= 2) as i64;
    format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}.{:03}Z",
        rem / 3_600,
        rem / 60 % 60,
        rem % 60,
        since.subsec_millis()
    )
}

/// Writes one JSON line per mark.
pub struct Recorder {
    pub run: u32,
    pub out: Option<PathBuf>,
    pub scale_factor: Option<f32>,
    macos: String,
}

impl Recorder {
    pub fn new(run: u32, out: Option<PathBuf>) -> Self {
        Recorder { run, out, scale_factor: None, macos: footprint::macos_version() }
    }

    pub fn from_env() -> Self {
        let run = std::env::var(RUN_ENV).ok().and_then(|run| run.trim().parse().ok()).unwrap_or(0);
        Recorder::new(run, std::env::var_os(MEASURE_OUT_ENV).map(PathBuf::from))
    }

    pub fn line(&self, mark: &str, sample: footprint::MemorySample, state: TabsState, at: SystemTime) -> String {
        serde_json::json!({
            "run": self.run,
            "mark": mark,
            "physFootprintBytes": sample.phys_footprint,
            "rssBytes": sample.resident,
            "internalBytes": sample.internal,
            "compressedBytes": sample.compressed,
            "graphicsFootprintBytes": sample.graphics,
            "heapInUseBytes": sample.heap_in_use,
            "peakPhysFootprintBytes": sample.peak_phys_footprint,
            "timestamp": rfc3339_utc(at),
            "build": if cfg!(debug_assertions) { "debug" } else { "release" },
            "macOS": self.macos,
            "arch": std::env::consts::ARCH,
            "scaleFactor": self.scale_factor,
            "tabs": state.runs,
            "runs": state.runs,
            "gridsMounted": state.grids_mounted,
            "gridsScrolled": state.grids_scrolled,
        })
        .to_string()
    }

    /// Samples memory now and records `mark`.
    pub fn record(&self, mark: &str, state: TabsState) -> Result<(), String> {
        let sample = footprint::sample()?;
        let line = self.line(mark, sample, state, SystemTime::now());
        println!("DBX_GPUI_MARK {mark}");
        eprintln!("DBX_GPUI sample {line}");
        if let Some(path) = &self.out {
            if let Some(parent) = path.parent().filter(|parent| !parent.as_os_str().is_empty()) {
                std::fs::create_dir_all(parent).map_err(|error| format!("{}: {error}", parent.display()))?;
            }
            let mut file = OpenOptions::new()
                .create(true)
                .append(true)
                .open(path)
                .map_err(|error| format!("{}: {error}", path.display()))?;
            writeln!(file, "{line}").map_err(|error| format!("{}: {error}", path.display()))?;
        }
        Ok(())
    }
}

async fn wait(cx: &AsyncApp, duration: Duration) {
    cx.background_executor().timer(duration).await;
}

fn state(surface: &Entity<QuerySurface>, cx: &AsyncApp) -> TabsState {
    surface.read_with(cx, tabs_state)
}

/// Polls `done` on the surface every `plan.frame`, at most [`FRAME_POLLS`] times.
async fn wait_for(
    surface: &Entity<QuerySurface>,
    plan: &Plan,
    cx: &AsyncApp,
    done: impl Fn(&QuerySurface, &gpui_kit::App) -> bool,
) -> Result<bool, String> {
    for _ in 0..FRAME_POLLS {
        if surface.read_with(cx, &done) {
            return Ok(true);
        }
        wait(cx, plan.frame).await;
    }
    Ok(false)
}

/// Opens [`TABS`] runs of [`WIDE_FIXTURE_SQL`] (10,000 rows) in new results. For each, waits until
/// a frame has mounted its grid, scrolls it to the middle row and waits until a frame has applied
/// the scroll, before opening the next.
async fn open_wide_runs(surface: &Entity<QuerySurface>, plan: &Plan, cx: &mut AsyncApp) -> Result<(), String> {
    for index in 0..TABS {
        let options =
            RunOptions { open_in_new_result: true, pagination: Some((WIDE_PAGE_ROWS, 0)), ..RunOptions::default() };
        let run = surface.update(cx, |surface, cx| surface.run_sql(WIDE_FIXTURE_SQL.into(), options, cx));
        run.await;
        let mounted = wait_for(surface, plan, cx, |surface, cx| surface.result_pane().read(cx).active_grid_mounted(cx))
            .await?
            && surface.update(cx, |surface, cx| {
                let pane = surface.result_pane().clone();
                pane.update(cx, |pane, cx| pane.scroll_active_grid_to_middle(cx))
            });
        let scrolled = mounted
            && wait_for(surface, plan, cx, |surface, cx| {
                surface.result_pane().read(cx).active_grid_scroll_top(cx).is_some()
            })
            .await?;
        if !scrolled {
            eprintln!(
                "DBX_GPUI warning: grid of run {index} mounted={mounted} scrolled={scrolled} (window not drawing?)"
            );
        }
    }
    Ok(())
}

/// `Mod+W`'s first press: drops every run and the displayed result.
fn clear_all(surface: &Entity<QuerySurface>, cx: &mut AsyncApp) {
    surface.update(cx, |surface, cx| {
        surface.clear_results(cx);
    })
}

/// Runs `five-wide-tabs` (see the module docs) on `surface` in `window`.
pub async fn five_wide_tabs(
    surface: Entity<QuerySurface>,
    window: AnyWindowHandle,
    plan: Plan,
    recorder: &mut Recorder,
    cx: &mut AsyncApp,
) -> Result<(), String> {
    recorder.scale_factor = cx.update_window(window, |_, window, _| window.scale_factor()).ok();

    wait(cx, plan.idle).await;
    recorder.record("idle", state(&surface, cx))?;

    open_wide_runs(&surface, &plan, cx).await?;
    wait(cx, plan.open).await;
    recorder.record("five-tabs", state(&surface, cx))?;

    clear_all(&surface, cx);
    wait(cx, plan.closed).await;
    recorder.record("closed", state(&surface, cx))?;

    for cycle in 1..=plan.cycles {
        open_wide_runs(&surface, &plan, cx).await?;
        wait(cx, plan.open).await;
        recorder.record(&format!("cycle-{cycle}-open"), state(&surface, cx))?;
        clear_all(&surface, cx);
        wait(cx, plan.closed).await;
        recorder.record(&format!("cycle-{cycle}"), state(&surface, cx))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::{cell::RefCell, rc::Rc};

    use gpui_kit::TestAppContext;

    use super::*;
    use crate::query::query_surface::tests::{setup, wait_until};

    #[test]
    fn scenario_parses_env() {
        assert_eq!(Scenario::parse("five-wide-tabs"), Some(Scenario::FiveWideTabs));
        assert_eq!(Scenario::parse(" five-wide-tabs\n"), Some(Scenario::FiveWideTabs));
        assert_eq!(Scenario::parse("five-tabs"), None);
        assert_eq!(Scenario::parse(""), None);
    }

    /// Ruling R11: only the scenario runner disables the result cache; a normal launch keeps it on.
    #[test]
    fn scenario_runner_disables_result_cache() {
        assert_eq!(result_cache_policy(Some(Scenario::FiveWideTabs)), ResultCachePolicy::Disabled);
        assert_eq!(result_cache_policy(None), ResultCachePolicy::Enabled);
        assert_eq!(ResultCachePolicy::default(), ResultCachePolicy::Enabled);
    }

    /// Under the disabled policy a workspace-style surface with storage keeps all five runs in memory:
    /// nothing is written to `tab_runtime_cache` and no run is evicted.
    #[gpui_kit::test]
    fn disabled_policy_keeps_every_run_in_memory(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let (surface, mut cx) = setup(cx, &dir);
        let services =
            crate::services::open(crate::app_paths::AppPaths::at(dir.path().join("data"))).expect("services");
        let storage = services.storage.clone();
        cx.update(|_, cx| {
            cx.set_global(services);
            cx.set_global(result_cache_policy(Some(Scenario::FiveWideTabs)));
        });
        for _ in 0..3 {
            let options = RunOptions { open_in_new_result: true, ..RunOptions::default() };
            let run = cx.update(|_, cx| {
                surface.update(cx, |surface, cx| surface.run_sql("select 1 as one".into(), options, cx))
            });
            let done = Rc::new(RefCell::new(false));
            let flag = done.clone();
            cx.update(|_, cx| {
                cx.spawn(async move |_| {
                    run.await;
                    *flag.borrow_mut() = true;
                })
                .detach()
            });
            wait_until(&mut cx, |_| *done.borrow());
        }
        cx.run_until_parked();
        cx.update(|_, cx| {
            let results = surface.read(cx).results(cx);
            assert!(results.runs().len() >= 3);
            assert!(results.runs().iter().all(|run| run.loaded), "a run left memory");
        });
        let rows = crate::services::runtime().unwrap().block_on(storage.list_tab_runtime_cache_metadata()).unwrap();
        assert!(rows.is_empty(), "the disabled cache wrote {rows:?}");
    }

    #[test]
    fn rfc3339_formats_utc() {
        assert_eq!(rfc3339_utc(UNIX_EPOCH), "1970-01-01T00:00:00.000Z");
        let t = UNIX_EPOCH + Duration::from_millis(1_700_000_000_123);
        assert_eq!(rfc3339_utc(t), "2023-11-14T22:13:20.123Z");
        let leap = UNIX_EPOCH + Duration::from_secs(951_782_400); // 2000-02-29
        assert_eq!(rfc3339_utc(leap), "2000-02-29T00:00:00.000Z");
    }

    #[test]
    fn line_has_measurement_fields() {
        let mut recorder = Recorder::new(2, None);
        recorder.scale_factor = Some(2.0);
        let sample = footprint::MemorySample {
            phys_footprint: 123,
            resident: 456,
            graphics: Some(7),
            heap_in_use: Some(9),
            ..Default::default()
        };
        let state = TabsState { runs: 5, grids_mounted: 5, grids_scrolled: 4 };
        let line: serde_json::Value =
            serde_json::from_str(&recorder.line("five-tabs", sample, state, UNIX_EPOCH)).unwrap();
        assert_eq!(line["run"], 2);
        assert_eq!(line["mark"], "five-tabs");
        assert_eq!(line["physFootprintBytes"], 123);
        assert_eq!(line["rssBytes"], 456);
        assert_eq!(line["graphicsFootprintBytes"], 7);
        assert_eq!(line["heapInUseBytes"], 9);
        assert!(line["peakPhysFootprintBytes"].is_null());
        assert_eq!(line["timestamp"], "1970-01-01T00:00:00.000Z");
        assert_eq!(line["build"], if cfg!(debug_assertions) { "debug" } else { "release" });
        assert_eq!(line["arch"], std::env::consts::ARCH);
        assert!(line["macOS"].as_str().is_some_and(|v| !v.is_empty()));
        assert_eq!(line["scaleFactor"], 2.0);
        assert_eq!(
            (line["tabs"].clone(), line["runs"].clone(), line["gridsMounted"].clone(), line["gridsScrolled"].clone()),
            (5.into(), 5.into(), 5.into(), 4.into())
        );
    }

    /// Ruling R4: the workload is unchanged. Five runs of 10,000 x 20 are held at once, each one
    /// mounted as a grid, and clearing the results releases them.
    #[gpui_kit::test]
    fn scenario_five_wide_tabs_keeps_workload(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let (surface, mut cx) = setup(cx, &dir);
        let plan = Plan {
            idle: Duration::ZERO,
            open: Duration::ZERO,
            closed: Duration::ZERO,
            frame: Duration::ZERO,
            cycles: 0,
        };
        let done = Rc::new(RefCell::new(None));
        let finished = done.clone();
        let opened = surface.clone();
        cx.update(|_, cx| {
            cx.spawn(async move |cx| {
                *finished.borrow_mut() = Some(open_wide_runs(&opened, &plan, cx).await);
            })
            .detach()
        });
        wait_until(&mut cx, |_| done.borrow().is_some());
        done.borrow_mut().take().unwrap().expect("runs opened");

        let weak = cx.update(|_, cx| {
            let state = tabs_state(surface.read(cx), cx);
            assert_eq!((state.runs, state.grids_mounted, state.grids_scrolled), (5, 5, 5));
            let results = surface.read(cx).results(cx);
            for run in results.runs() {
                let set = run.displayed.active_set().expect("a result in every run");
                assert_eq!((set.result.rows.len(), set.result.columns.len()), (10_000, 20));
            }
            results
                .runs()
                .iter()
                .filter_map(|run| run.displayed.active_set())
                .map(|set| std::sync::Arc::downgrade(&set.result))
                .collect::<Vec<_>>()
        });

        cx.update(|_, cx| surface.update(cx, |surface, cx| assert!(surface.clear_results(cx))));
        cx.run_until_parked();
        assert!(weak.iter().all(|result| result.upgrade().is_none()), "cleared runs still hold their rows");
        assert_eq!(cx.update(|_, cx| tabs_state(surface.read(cx), cx)), TabsState::default());
    }

    /// The real driver with zero dwell times and one cycle: every mark is
    /// written, all five grids are mounted and scrolled, and close empties the set.
    #[gpui_kit::test]
    fn five_wide_tabs_writes_every_mark(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let out = dir.path().join("out/measurements.jsonl");
        let (surface, mut cx) = setup(cx, &dir);
        let window = cx.update(|window, _| window.window_handle());
        let plan = Plan {
            idle: Duration::ZERO,
            open: Duration::ZERO,
            closed: Duration::ZERO,
            frame: Duration::ZERO,
            cycles: 1,
        };

        let done = Rc::new(RefCell::new(None));
        let finished = done.clone();
        let mut recorder = Recorder::new(7, Some(out.clone()));
        cx.update(|_, cx| {
            cx.spawn(async move |cx| {
                let result = five_wide_tabs(surface, window, plan, &mut recorder, cx).await;
                *finished.borrow_mut() = Some(result);
            })
            .detach()
        });
        wait_until(&mut cx, |_| done.borrow().is_some());
        done.borrow_mut().take().unwrap().expect("scenario ran");

        let lines: Vec<serde_json::Value> =
            std::fs::read_to_string(&out).unwrap().lines().map(|line| serde_json::from_str(line).unwrap()).collect();
        let marks: Vec<&str> = lines.iter().map(|line| line["mark"].as_str().unwrap()).collect();
        assert_eq!(marks, ["idle", "five-tabs", "closed", "cycle-1-open", "cycle-1"]);
        for line in &lines {
            assert_eq!(line["run"], 7);
            assert!(line["physFootprintBytes"].as_u64().unwrap() > 0);
        }
        for open in [&lines[1], &lines[3]] {
            assert_eq!((open["tabs"].as_u64(), open["gridsMounted"].as_u64()), (Some(5), Some(5)), "{open}");
            assert_eq!(open["gridsScrolled"].as_u64(), Some(5), "{open}");
        }
        for closed in [&lines[0], &lines[2], &lines[4]] {
            assert_eq!(closed["tabs"].as_u64(), Some(0), "{closed}");
        }
    }
}
