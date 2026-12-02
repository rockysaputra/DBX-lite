# Test scenarios: P3.9 table import and data transfer

Run these on the build made after P4.5 ("Build 4"). "Tauri" is the normal DBX Lite app. "GPUI" is `dbx-gpui`. Do each step in both apps, side by side, at the same window size, theme and sidebar width.

Automated coverage (written during P3.9, run at Build 4):
- `cargo test -p dbx-gpui` runs these integration files:
  - `table_import_parity`: the table-import fixture replay (file readers, encodings, mapping, type inference);
  - `table_import_sqlite`: the import against a real SQLite file (create table, append, truncate, cancel);
  - `transfer_parity`: the transfer fixture replay (strategy, selections, request texts, task-library rules, case-count floors);
  - `transfer_sqlite`: a transfer between two SQLite files through the real backend;
  - `table_import_servers` and `transfer_servers`: `#[ignore]`, read the `DBX_GPUI_TEST_*_URL` variables; run with `--ignored` against the containers. They print a skip line when the variables are unset.
- Lib unit tests in `table_import/*`, `data_transfer/{model,library,library_raw,library_store,runner,dialog_tests,submit_tests,task_tree_tests,object_tree}`, `widgets/{choice_prompt,searchable_select}`, `workspace/tests.rs::transfer`, `workspace/table_import_flow` and `sidebar/view/tests_menu`.
- `node scripts/gpui/check-all.mjs`. Its "table import parity drift" and "transfer parity drift" steps compare the Rust rules with the Vue source and the fixtures.

## Before you start

- **Test databases.** Use the local containers, bound to 127.0.0.1 only, password `DbxTest2026`:

  | Database | Address | User |
  |---|---|---|
  | PostgreSQL | `127.0.0.1:55432` | `postgres` |
  | MySQL | `127.0.0.1:53306` | `root` |

  Also two SQLite files, `a.db` and `b.db`, each with a few tables.
- **Same connections in both apps.** Create them in Tauri first, then use the GPUI importer.
- **Test files.** A GBK-encoded CSV, an XLSX with three sheets, a JSON array-of-arrays file, a JSON object file, and a SQL dump of INSERTs with GBK text.
- **Window.** Start at 1440 x 900. The transfer dialog has a fixed size in GPUI (R4).

## S1: Import a CSV from the sidebar

Steps:
1. On a SQLite database, right-click and choose Import Data. Pick the GBK CSV.
2. Check the encoding line, choose "create table", change one column type in the mapping step, then import.

Expected:
- **Encoding.** Auto shows "Detected: GBK / GB18030".
- **Result.** The tree shows the new table, and its rows and the changed type match Tauri.
- **Data type box.** The data type is a typed box that commits as you type, like Tauri.

## S2: An XLSX with three sheets

Steps:
1. Import the XLSX. The sheets appear as batch chips.
2. Rename one table, then import all.
3. Give two sheets the same table name.

Expected:
- **Import.** Every sheet becomes a table; the renamed one carries the new name.
- **Duplicate name.** Start is blocked until the names differ.

## S3: JSON and SQL files

Steps:
1. Import the array-of-arrays JSON file, then the object JSON file, using the shape switch.
2. Import the SQL dump with GBK text.

Expected:
- **JSON.** Both shapes map to the same columns as Tauri.
- **SQL dump.** The GBK text is readable and every INSERT row arrives.

## S4: Table toolbox Import Data into an existing PostgreSQL table

Steps:
1. Open the table's data tab, open the toolbox and choose Import Data.
2. Check the auto-mapping. Skip one column. Leave a required column unmapped.
3. Choose truncate. Start, then cancel mid-run. Retry to Done.

Expected:
- **Mapping.** Auto-map matches Tauri; a skipped column shows "skip".
- **Warnings.** The required-unmapped warning and the truncate warning show.
- **Cancel and retry.** The run stops; the retry finishes Done and the data tab refreshes.
- **While running.** Esc, the X button and the backdrop do nothing (R3).

## S5: Read-only and production connections (import)

Steps:
1. Import into a read-only connection. Refuse the unlock, then allow it.
2. Import into a production connection.

Expected:
- **Read-only.** Refusing stops the import; allowing runs it.
- **Production.** No production prompt shows, as in Tauri (Q3).

## S6: Data Transfer from the toolbar

Steps:
1. With connections saved, click Data Transfer in the toolbar (it is disabled with none).
2. MySQL to PostgreSQL: pick three tables and a view. Look at the view's checkbox. Choose structure and data.
3. Start. Watch the tasks popover until Done.

Expected:
- **Cross-family view.** The view is disabled with its hint.
- **Progress.** The popover shows the run until Done.
- **Target tree.** The target schema is refreshed.
- **Dialog.** Closed on start; a new open is blank.

## S7: Rebuild and production safety

Steps:
1. Choose Rebuild on a PostgreSQL target. Open the strategy list.
2. Start and read the danger confirm.
3. Repeat against a production-marked target.

Expected:
- **Strategy list.** Rebuild is greyed for a target or content that cannot rebuild, and cannot be picked.
- **Rebuild.** The danger confirm shows the plan SQL.
- **Production target.** Only the production prompt shows.
- **Ownership.** On a PostgreSQL target with missing owners, the ownership prompt's three buttons (Cancel, Skip, Confirm) render and work; the message sits with the notes under the title.
- **Change while previewing.** Change the batch size or the quote option right after Start: the pending start is dropped (no prompt, no run).

## S8: The saved-task tree

Steps:
1. Save as new task; rename it; create folders; drag a task into a folder; duplicate; move; delete.
2. Reopen a task. Change a field and close the dialog.
3. Rename a task, then quit and reopen; check that an older task saved by Tauri with an unusual option is unchanged.

Expected:
- **Tree.** Every action matches Tauri, including conflict toasts and the delete confirm.
- **Unsaved changes.** The discard prompt shows.
- **Round trip.** Renaming and moving rewrite the library without losing a value Tauri saved that GPUI does not recognise.
- **Click after drop.** A click on another row right after a drop or a rename start is not swallowed.

## S9: Copy and Paste between connections

Steps:
1. Copy two tables on SQLite A. Right-click a database on SQLite B and choose Paste Table. Repeat with Mod+V and with the Tables folder row.
2. Run the transfer.
3. Make the target read-only, copy again, and paste.

Expected:
- **Transfer.** The dialog opens prefilled with the tables and the target; the clipboard stays.
- **Read-only target.** Paste Table does not open the transfer; it follows the paste path (the "no table to paste" toast).

## S10: Overlapping transfers

Steps:
1. Start a transfer into a table; while it runs, start a second one into the same table.

Expected:
- **Overlap.** The second is refused with the overlap error; the first is unaffected.

## S11: MongoDB structure only

Steps:
1. Transfer to a MongoDB endpoint with "structure only".

Expected:
- **Failure text.** The task fails with the English text (R2). Tauri shows the Chinese text; this is a deliberate difference.

## Deliberate differences from Tauri

- **R2.** The Mongo structure-only error and the "skipped N existing objects" suffix show in English.
- **R3.** The import dialog cannot be closed while it runs.
- **R4.** The transfer dialog has a fixed size and no resize handle.
- **R5.** There is no scope cancel on the production prompt; the prompt is modal.
- **Source context change.** Changing the source connection clears the object list and the selection.
