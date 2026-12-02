# Test scenarios: P3.1 background tasks, backend moves and guarded executor

Run these on the build made after P3.5 ("Build 3"). "Tauri" is the normal DBX Lite app; "GPUI" is `dbx-gpui` (or "DBX GPUI.app" from `scripts/gpui/bundle-macos.sh`). Do each step in both apps side by side, at the same window size, theme and sidebar width, using the default settings in both.

## Automated coverage

The `dbx-app` tests were written and run during P3.1, and they pass. The `dbx-gpui` tests were written during P3.1 and run at Build 3.

`cargo test -p dbx-app` covers the moved backend:

| Test | Kind | Covers |
|---|---|---|
| `--test sql_file_exec` | integration | read-only gate before registering; registry cleared after completion; cancel |
| `--test table_import` | integration | CSV import progress order; cancel before start |
| `--test transfer` | integration | single terminal Cancelled; Mongo structure-only code mapped back for Tauri |
| `--test database_export` | integration | synthesized Error event on failure |
| `--lib sql_file_exec`, `table_import`, `database_export`, `saved_sql_sync` | unit | moved Tauri unit tests, including the 13 SQL Library sync tests |

`cargo test -p dbx-gpui` covers the GPUI side, by file:
- `tasks/model.rs`: the `useExportTracker` spec cases. These include cancel racing completion, two exports to the same path staying separate, and Show more / Show less counts.
- `tasks/popover.rs`, `tasks/mod.rs`: the popover rows, failure dot and tooltip, Clear finished, cancel routing, and Esc.
- `grid/export/tracker_tests.rs`, `grid/export/progress.rs`, `query/query_surface.rs`: the grid export and the editor context-menu Export register a task, and Minimize hands the export off to the popover.
- `query/guarded.rs`: production confirm (including Esc), read-only unlock, the context guard, and cancel after completion.
- `objects/ops.rs`: drop, truncate, empty and vacuum SQL with the CASCADE options, per database type.
- `widgets/danger_confirm.rs`, `objects/confirm.rs`: the checkboxes, live SQL preview, loading state and cancel-running. Also how each dialog responds to Esc on the production prompt: drop, truncate and empty close, vacuum stays open.
- `workspace/tests.rs`: the background-tasks button sits between the update indicator and SQL Library.

`node scripts/gpui/check-all.mjs` checks the icon inventory and i18n.

## Before you start

- **A table with about 50,000 rows.** Use a local SQLite file, or a database of your own on localhost.
- **Export folder.** Exports go to a folder you can open in Finder.

## Steps

**S1. Export shows in the toolbar popover**
1. Open the table. Data grid → Export → CSV, all rows.
2. Expected: the background-tasks button in the toolbar shows a running indicator.
3. Click it. The popover lists the export with a live progress bar, a row count and the elapsed time. GPUI matches Tauri.

**S2. Minimize**
1. Start the same export and click Minimize in the export dialog.
2. Expected: the dialog closes and the export keeps running in the popover.
3. When it finishes, the row shows Done. Reveal opens Finder at the file.

**S3. Cancel from the popover**
1. Start a long export, open the popover, and click Cancel on the row.
2. Expected: the row shows Cancelled and no output file is left in the folder.

**S4. Two exports, one fails**
1. Start one export to a valid folder.
2. Start a second export to a path that can't be written, for example a read-only folder.
3. Expected:
   - the toolbar shows the failure dot;
   - hovering the failed row shows the error tooltip;
   - Copy copies the error;
   - Clear finished removes the failed row and keeps the running one.

**S5. More than 5 tasks**
1. Run 6 or more small exports.
2. Expected: the popover shows 5 rows and a "Show more" button. "Show less" collapses them again.

**S6. Export from the editor context menu**
1. In a query tab, run a SELECT. Right-click the editor → Export.
2. Expected: the export appears in the popover like S1.

**S7. Tauri regression**

Tauri only: these commands now run on the shared `dbx-app` code. Each must behave exactly as before P3.1:
- Execute SQL File, on a small `.sql` file with 3 statements;
- Import Data, a CSV into a SQLite table;
- Data Transfer, SQLite → SQLite, with one table;
- Export Database, SQLite to a `.sql` file;
- SQL Library sync: edit a saved SQL file and check the synced folder.

**S8. Guarded executor and object confirms**

These have no menu entry until P3.2. Their scenarios (production confirm, read-only unlock, and the Drop / Truncate / Empty / Vacuum dialogs) are in `p3-2-sidebar-actions.md`.
