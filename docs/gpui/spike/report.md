# GPUI spike: memory measurement report

Date: 2026-11-06. Branch `gpui-rewrite` (base `c8b08ca8e`, uncommitted spike in `crates/dbx-gpui`).
Machine: Apple Silicon (`aarch64`), macOS 27.0.1, display scale 2.0 (from `window.scale_factor()`), window 1280×800 logical.
Build: release (`cargo run --release -p dbx-gpui`), gpui 0.2.2, gpui-component 0.5.1, Rust 1.94.1.
Raw data: `docs/gpui/spike/measurements.jsonl` (39 lines: 3 runs × 13 marks).

All numbers are MB with 1 MB = 1 MiB = 1,048,576 bytes, one decimal.

## Verdict

**The provisional gate fails on both limits.**

| Gate | Limit | Measured (median of 3) | Result |
|---|---:|---:|---|
| Five wide tabs | ≤ 300 MB | **366.0 MB** | FAIL (+66.0) |
| Idle | ≤ 150 MB | **202.3 MB** | FAIL (+52.3) |

The biggest single cost is graphics memory: 113.7 MB at both marks (see "Where the memory goes"). Without it, idle is 88.6 MB and five tabs is 252.3 MB. That points at a likely fix, but it is not a measured result. The gate is defined on total footprint, so it fails.

**What follows:** per spec §7.1.3, Phase 0 stopped here for the owner's go/no-go. The owner decided to proceed to Foundation (2026-11-06), with the toolchain raised to Rust 1.99.1. The same-session Tauri baseline (§7.1.2) has not been taken; the owner procedure is at the end of this report.

The spike is still well below the earlier Tauri samples (605–745 MB). That comparison is weak, though: the Tauri numbers come from another session and another method (see "Comparison with Tauri").

## Update: same scenario on the upgraded stack (Rust 1.99.1, gpui-kit 0.9.0)

After this report, the toolchain was raised to Rust 1.99.1 and the spike migrated to `gpui-kit =0.9.0` (gpui-pre 0.3.11, gpui-component 0.9.0). Same scenario, three fresh release runs; raw data in `docs/gpui/spike/measurements-gpui-kit.jsonl`. Medians, MB:

| Mark | Footprint | Graphics-tagged | Internal | RSS |
|---|---:|---:|---:|---:|
| idle | 182.7 (was 202.3) | 109.1 (was 113.7) | 39.5 (was 38.7) | 114.5 (was 114.8) |
| five-tabs | 389.5 (was 366.0) | 109.1 (was 113.7) | 197.9 (was 200.9) | 274.3 (was 277.1) |

- Idle is about 20 MB lower; five tabs is about 23 MB higher. About 48 MB of the five-tabs footprint is neither heap nor graphics-tagged and appears when the grids render; its cause is not yet known.
- The window stopped drawing partway through runs 2 and 3 (likely display sleep or a covered window during unattended runs). Idle and five-tabs samples are valid in all three runs; the cycle trend on this stack comes from run 1 only.
- The owner reviewed these differences, considered them acceptable, and decided to proceed to Foundation without a same-session Tauri baseline.

## How it was measured

- The app measures itself. At each mark it reads its own `phys_footprint` and `resident_size` with Mach `task_info(mach_task_self(), TASK_VM_INFO)`. This is the metric that Apple's `footprint` tool and Activity Monitor's "Memory" column show. It also records `internal`, `compressed`, the kernel's graphics-tagged footprint ledger, and the lifetime peak footprint.
- Each sample is one JSON line. GPUI is a single process, so one process covers everything (Tauri needs WebKit helper processes added in).
- Scenario: `DBX_GPUI_SCENARIO=five-wide-tabs`, using a fresh temp SQLite fixture and data dir per process.
- Each "tab" runs `WIDE_FIXTURE_SQL`: 10,000 rows × 20 columns of 80-character strings, with `max_rows = 10000`.
  - For each tab, the scenario waits until a frame has mounted its grid, scrolls it to row 5,000, and waits until a frame has applied the scroll.
  - Every five-tab sample shows 5/5 grids mounted and 5/5 scrolled to the middle.
- Every sample is taken at the **end** of its dwell, so it is the settled value:
  - `idle`: 15 s after the window opened, with no tabs.
  - `five-tabs`: 15 s after the fifth grid was scrolled.
  - `closed`: 30 s after closing all tabs.
  - Then 5 cycles, each with `cycle-N-open` (15 s after five tabs are open) and `cycle-N` (30 s after closing them).
- Three fresh processes, run one after another (`DBX_GPUI_RUN=1..3`). Command:
  `DBX_GPUI_SCENARIO=five-wide-tabs DBX_GPUI_RUN=<n> DBX_GPUI_MEASURE_OUT=docs/gpui/spike/measurements.jsonl cargo run --release -p dbx-gpui`

## Results: phys_footprint (MB)

| Mark | Run 1 | Run 2 | Run 3 | Median |
|---|---:|---:|---:|---:|
| idle | 202.9 | 202.3 | 198.5 | 202.3 |
| five-tabs | 366.0 | 365.7 | 366.2 | **366.0** |
| closed | 243.1 | 243.3 | 243.3 | 243.3 |
| cycle-1-open | 243.9 | 244.3 | 244.2 | 244.2 |
| cycle-1 | 122.5 | 226.1 | 226.2 | 226.1 |
| cycle-2-open | 122.5 | 226.4 | 226.6 | 226.4 |
| cycle-2 | 122.5 | 122.9 | 226.6 | 122.9 |
| cycle-3-open | 122.3 | 122.9 | 226.7 | 122.9 |
| cycle-3 | 122.3 | 122.9 | 226.7 | 122.9 |
| cycle-4-open | 122.0 | 99.6 | 227.0 | 122.0 |
| cycle-4 | 122.0 | 99.6 | 227.0 | 122.0 |
| cycle-5-open | 122.0 | 98.6 | 227.0 | 122.0 |
| cycle-5 | 122.0 | 98.7 | 123.4 | 122.0 |

The lifetime peak footprint (kernel ledger) is 365.8–372.5 MB, median 372.3. The worst transient moment was therefore only about 6 MB above the settled five-tabs sample.

## Results: RSS (MB)

| Mark | Run 1 | Run 2 | Run 3 | Median |
|---|---:|---:|---:|---:|
| idle | 114.9 | 114.3 | 114.8 | 114.8 |
| five-tabs | 277.1 | 276.6 | 277.3 | 277.1 |
| closed | 268.7 | 268.2 | 268.8 | 268.7 |
| cycle-1-open | 269.4 | 269.3 | 269.7 | 269.4 |
| cycle-1 | 269.5 | 269.3 | 269.8 | 269.5 |
| cycle-2-open | 269.4 | 269.5 | 270.1 | 269.5 |
| cycle-2 | 269.4 | 269.6 | 270.1 | 269.6 |
| cycle-3-open | 269.5 | 269.8 | 270.2 | 269.8 |
| cycle-3 | 269.5 | 269.8 | 270.2 | 269.8 |
| cycle-4-open | 269.5 | 269.8 | 270.4 | 269.8 |
| cycle-4 | 269.5 | 269.8 | 270.4 | 269.8 |
| cycle-5-open | 269.5 | 269.8 | 270.3 | 269.8 |
| cycle-5 | 269.5 | 269.8 | 270.4 | 269.8 |

## Where the memory goes (medians, MB)

| Mark | footprint | graphics-tagged | internal (heap etc.) | RSS |
|---|---:|---:|---:|---:|
| idle | 202.3 | 113.7 | 38.7 | 114.8 |
| five-tabs | 366.0 | 113.7 | 200.9 | 277.1 |

- **Graphics, 113.7 MB.** This is memory the kernel tags as graphics (Metal/IOSurface) and charges to the app. Footprint is larger than RSS at idle because of it.
  - At a random point in each run (after cycle 1, cycle 2 and cycle 5 respectively), it fell to 15.5 MB and stayed there. That fall is the ~100 MB drop in the cycle rows.
  - 15.5 MB is about one 2560×1600 BGRA frame buffer. The rest looks like drawables and other GPU buffers that macOS reclaims later.
  - So the real steady-state graphics cost may be close to 15 MB, but it is timing-dependent and the gate samples at 15 s. This has not been investigated in GPUI's renderer yet.
- **Result data, about 32 MB per tab.** `internal` grows by 162.2 MB for five tabs. The raw payload is about 16 MB per tab (200,000 × 80-byte strings). The rest is the `serde_json::Value` / `String` overhead of dbx-core's `QueryResult`.

## Cycle trend: no growth detectable, but the cycle metrics are blind

- **RSS.** RSS goes from 269.5 MB after cycle 1 (median) to 269.5–270.4 MB after cycle 5, about +0.1 MB per cycle ((cycle-5 − cycle-1) / 4 per run: 0.02, 0.14, 0.17 MB; median 0.14).
- **Footprint.** Footprint never rises across cycles. It only falls, when the graphics memory is reclaimed.
- **Why this is weak evidence.** After the first close, about 190 MB of pages stay resident but uncharged (RSS minus `internal` is 190.6 MB at `closed` (median), against 76 MB at idle and five-tabs), and new allocations reuse them first. A leak of tens of MB per cycle could therefore leave both RSS and footprint flat. These numbers show no growth, but they cannot prove there is none.
- **What does show the result is freed.** `closing_wide_tab_from_run_frees_result` runs a 10,000×20 query through `run_sql_in_new_tab`, mounts its grid, closes the tab, and asserts that the result `Arc` is gone. A mutation check confirms the test fails if a closed tab is leaked. This covers the result data only, not other per-tab state.
- **Next step (not done):** record live heap bytes (`malloc_zone_statistics(NULL, &stats).size_in_use`) at each mark, which counts live allocations regardless of page accounting.

**Caveat: the `cycle-N-open` and `closed` footprint values do not show live data.**
- After the first close, re-opening five tabs adds less than 1 MB of footprint, even though about 160 MB of results are live again.
- A separate in-process probe reproduced this on the same machine (the probe was a temporary test and was not kept, so these three numbers cannot be re-run from the repo):
  - allocate about 100 MB of 80-byte strings: footprint +102.6 MB;
  - free them: footprint −47.7 MB;
  - allocate the same amount again: footprint +0.1 MB, RSS unchanged.
- This is consistent with heap pages that macOS's system allocator (libmalloc) frees, marks reusable and then rewrites not being charged back to `phys_footprint`. The mechanism was not verified beyond this probe.
- The first `five-tabs` mark is valid: the gap between RSS and `internal` is 76.1 MB at idle and 76.2 MB at five-tabs, so no resident-but-uncharged pages had built up yet (the same gap is 190.6 MB at `closed`, median). That is why the gate uses it. Activity Monitor shows the same metric, so it has the same blind spot (the Tauri samples may too). For repeated open/close, RSS is the better upper bound.

## Comparison with Tauri (different session, different method)

| Build | Five wide tabs | Source |
|---|---:|---|
| Tauri Lite (Vue/WebKit) | 605–745 MB (635 MB earlier sample) | `docs/dbx-lite-design.md` "Native budget experiment" |
| GPUI spike | 366.0 MB (median of 3) | this report |

The Tauri numbers are **not a same-session baseline**:
- They were taken earlier, with Apple's `footprint` summed over the native + WebKit + GPU + network processes.
- They used a 2-result / 32 MiB residency trial build, and an unrecorded result shape.
- Their "MB" unit was not specified.
- The 605 MB figure was taken about a minute after the tabs opened, after GPU memory had been reclaimed; the GPUI numbers are sampled at 15 s, and GPUI shows its own ~100 MB graphics drop at a random later point. The two are not taken at equivalent moments.

Read them as "the WebView build was in the 600–750 range", not as a paired ratio. A real comparison needs the owner procedure below.

## What the spike does not include, and the likely effect

| Missing in spike | Expected effect on memory |
|---|---|
| i18n string tables | Small increase (a few MB of strings) |
| Full sidebar: many connections, schema trees, search | Increase, scales with schema size |
| Settings and other dialogs | Small increase, mostly while open |
| AI assistant panel (chat history, markdown rendering) | Increase while in use |
| One editor per query tab (the spike shares one editor) | Increase per tab: editor buffers plus highlighting |
| Other drivers, MCP server, SSH, import/export | Increase (runtime state, connection pools) |
| More fonts / CJK fallback glyphs | Increase in the glyph atlas (graphics memory) |
| Result residency budget/spill (Tauri: 5 results / 128 MiB) | **Decrease** for many tabs |
| Unmounting inactive grids (the spike keeps all five mounted) | Small decrease |
| Compact result storage instead of `serde_json::Value` (about 32 MB/tab here) | **Decrease**, possibly large |
| Tuning or releasing GPU buffers (113.7 MB graphics now) | **Decrease**, possibly about 100 MB at idle |

Overall: the missing features push the number up. The three decreases at the bottom are the levers that could bring it under the gate. None of them is built or measured yet.

## Not tested

- **IME (CJK input): not tested, requires owner.**
- **VoiceOver: not tested, requires owner.**
- No visual check or screenshot was taken (the screenshot tool is blocked in this session).

## Owner procedure: same-session Tauri baseline

From `docs/dbx-lite-profiling.md`, stages A, F and H. Run it on this machine, in the same login session, right after (or right before) the GPUI runs. Keep the display at scale 2.0, the window at 1280×800, Web Inspector closed, and no other apps opening or closing during the run.

1. Build release once: `node scripts/lite/run.mjs build`.
2. For each of runs 1–3:
   - Create a new empty data dir and an empty SQLite file. Never use your real DBX data.
   - Launch: `DBX_DATA_DIR=/absolute/path/to/fresh-dir node scripts/lite/run.mjs start`.
3. Attribute PIDs before sampling. Capture the process list before and after launch, and note the native app PID plus the WebKit WebContent, GPU and Networking PIDs belonging to DBX Lite. Their parent can be launchd, so do not rely on PPID.
4. **A, idle:** open the SQLite file, wait 15 s, then run:
   `python3 scripts/lite/sample-macos.py --label A --pids <NATIVE> <WEBKIT> <GPU> <NETWORK> --output tauri-measurements.jsonl`
5. **F, one wide result:** in one query tab, run the same SQL as the spike (`WIDE_FIXTURE_SQL` in `crates/dbx-gpui/src/core_session.rs`: 10,000 rows × 20 columns of 80 characters), with the result limit at 10,000. Scroll to the middle, wait 15 s, then sample with `--label F`.
6. **H, five wide tabs:** open four more query tabs and run the same SQL in each, scrolling each to the middle. Wait 15 s, then sample with `--label H`. This is the number to compare with GPUI `five-tabs`.
7. Quit the app and repeat from step 2 for the next run.
8. Then, in the same session, run the GPUI scenario three times with the command under "How it was measured", using a new output file.

Compare the sum of `footprint` over the attributed PIDs (Tauri) with `physFootprintBytes` (GPUI), and keep the raw output. Also record the commit, macOS version, window size and display scale.
