# Test scenarios: P2.1 toolbar and connection store

Run these on the single build made after P2.8. "Tauri" means the normal DBX Lite app; "GPUI" means `dbx-gpui`.

Automated coverage already passing:
- `cargo test -p dbx-gpui` (lib 243, connection_repository 13, importer 19, importer_no_temp_files 1, startup_connections 3)
- `cargo test -p dbx-app`
- the real Keychain round trip on a test-only service

## Before you start

- Quit DBX Lite (Tauri) with Cmd+Q.
- Optional: in Keychain Access, search `com.dbx.lite.gpui-dev`. Before the first import there is nothing.

## S1: Toolbar spacing (FB2)

Steps:
1. Open Tauri and GPUI side by side, same window width, light theme.
2. Look at the gap between the green traffic light and the "New Connection" icon.
3. Look at the vertical position of the traffic lights against the "New Connection" text.
4. Enter fullscreen (Ctrl+Cmd+F) in GPUI, then leave it.
5. Resize the GPUI window narrower and wider.

Expected:
- **Gap:** GPUI's gap equals Tauri's: the first button starts 8 px after the green button, measured by the app, not a fixed 70 px.
- **Vertical position:** the traffic lights' centre is level with the middle of the "New Connection" text in both apps.
- **Fullscreen:** the traffic lights are hidden and the toolbar starts 8 px from the left edge. After leaving fullscreen the spacing from step 2 returns.
- **Resize:** spacing and vertical centring stay correct at every width.

## S2: Toolbar text size (FB2)

Steps: compare the labels New Connection, New Query, Data Transfer, Driver Manager and More.

Expected:
- GPUI labels are 12 px, the same as Tauri's `text-xs`. The Foundation build drew them at 9.75 px (window
  rem 13 px instead of 16 px, fixed in P2.2 R1), so this is also the 2 px increase you asked for. If you
  still want 14 px, say so and it becomes an owner exception again.
- Icons are the same size as Tauri's.
- Text sits 1 px lower inside the button, like Tauri.

## S3: Importer dry run (FB4, FB5)

Steps:
```bash
cd /Users/rockysaputra/project/solo/dbx-lite/.worktrees/gpui-rewrite/<build dir>
./dbx-gpui-import --dry-run
```

Expected:
- **WAL:** no "dbx.db-wal is not empty" error. Changes Tauri never checkpointed are counted.
- **Paths:** the found paths are the same as before (WebKit root, `com.dbx.lite`).
- **Secrets:** "secrets would move to the Keychain: N" shows counts only, and no password text appears anywhere.
- **Column width:** the long `dbx-data-grid-column-layout:…` key is cut at 60 characters plus `…`, and every line is at most 100 characters.
- **No files written:** nothing is written. The `com.dbx.lite.gpui-dev` folder is not created by a dry run, and nothing appears in Keychain Access.

## S4: Real import

Steps:
1. Tauri quit (Cmd+Q).
2. Run `./dbx-gpui-import --yes`.
3. Open Keychain Access and search `com.dbx.lite.gpui-dev`.

Expected:
- **Result:** the import ends without errors and reports the same counts as the dry run.
- **Keychain:** exactly **one** item, service `com.dbx.lite.gpui-dev`, account `vault`. It is not one item per password.
- **Tauri untouched:** `~/Library/Application Support/com.dbx.lite/` is unchanged, and Tauri still opens and connects as before.

## S5: Imported connections appear in GPUI

Steps:
1. Launch GPUI normally (not the fixture mode).
2. If macOS asks "dbx-gpui wants to use your confidential information stored in 'com.dbx.lite.gpui-dev'", click **Always Allow**.
3. Look at the sidebar and the welcome screen.

Expected:
- **Keychain prompt:** at most one prompt per new build, not one per connection.
- **Sidebar:** lists your connections in the same order as Tauri's sidebar. Groups are flattened for now; the grouped tree comes in P2.3. Pinned connections are not moved to the top yet (P2.3).
- **Welcome quick-start:** lists the same connections.
- **Connecting:** not possible yet (P2.2 dialog, P2.3 tree).

## S6: Unfinished Tauri transaction (safety)

Hard to reproduce by hand. It only happens if Tauri crashed mid-write in rollback-journal mode.

Expected: if `dbx.db-journal` exists with a non-zero header, the importer stops with "dbx.db has an unfinished transaction (dbx.db-journal). Open and quit DBX Lite once, then import again." and writes nothing.

## Known gaps at this stage

- **No grouped tree yet** (sidebar shows connections only, no groups).
- **No pinning** (pinned connections are not moved to the top).
- **No connecting.**
- **UI scale is fixed at 100 %**, so the inset formula uses scale 1.
