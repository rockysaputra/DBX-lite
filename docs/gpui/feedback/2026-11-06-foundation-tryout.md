# Owner try-out of the Foundation build (2026-11-06)

Build: `.superpowers/builds/foundation/dbx-gpui`, run with `DBX_GPUI_FIXTURE=1`.
Owner verdict: starts fast; everything else fine except the items below. Each
item is a required fix in phase P2 and is checked again at the P2 try-out.

| # | Owner report | Expected (Tauri) | Fixed in |
|---|---|---|---|
| FB1 | Running the query several times opens a new result tab at the bottom each time | One result pane per editor: a re-run replaces the unpinned result; only pinned results stay (Tauri result header: pin, close, title chip) | P2a |
| FB2 | Title-bar toolbar (New Connection, New Query, Data Transfer, Driver Manager, More) is cramped against the traffic lights; text looks too small | Tauri's toolbar insets and spacing; text 2 px larger than the Foundation build (owner request) | P2a. Root cause of the small text and cramped spacing: the window rem was 13 px (`theme.font_size`), so every Tailwind size rendered at 81 % (`text-xs` 9.75 px, `gap-1` 3.25 px, `h-8` 26 px). P2.2 R1 set the rem to the browser's 16 px; the labels are Tauri's `text-xs` 12 px, which is also the requested +2 px |
| FB3 | Result grid looks and lays out worse than Tauri's | Tauri DataGrid: result header (pin, close, title chip, wrench, chevron), toolbar (Table Data, Summary, Chart, Messages, All rows, Columns, Explain Plan, Save Results, Refresh, Auto, Go to column, Add Row, Delete Row, Commit, Rollback), row-number column, header with key icon, name, type, sort and filter menu, monospace cells coloured by type with numbers right-aligned, footer (Total N rows, count total rows, time, SQL, page size, pagination, Export) | P2b |

Also noted by Claude during the importer dry run:

| # | Observation | Fix | Fixed in |
|---|---|---|---|
| FB4 | `dbx-gpui-import` refused to run because Tauri never checkpoints `dbx.db-wal` on quit | importer reads a temp copy of `dbx.db` plus its `-wal`; `--force` removed | done (Foundation) |
| FB5 | The importer report's KEY column is as wide as the longest key (a data-grid column-layout key holding a table and column list) | truncate long keys in the report | P2a |

Owner report after trying Build 1 (2026-11-07):

| # | Owner report | Expected (Tauri) | Fixed in |
|---|---|---|---|
| FB6 | New Connection dialog, Connection tab: the "Database information" label runs into its box (the icon overlaps the label text) | label column wide enough for the longest label, as in Vue's grid | Build 1 fix round |
| FB7 | The editor / results divider can't be dragged, so the result pane can't be made taller | `Splitpanes` divider, 12–80 %, size saved (`dbx-shared-results-pane-size`). It was parked as a gap for P2.7, and the owner needs it now | Build 1 fix round |
| FB8 | `SELECT *` on a 100k-row table makes the memory peak about 300 MB | investigate what Tauri does (row limit, paging) and how many rows and bytes GPUI keeps; reduce without changing what the user sees | Build 1 fix round |
