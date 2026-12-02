# Test scenarios: P2.7 tabs, groups, history, SQL library, SQL files

Run these on the single build made after P2.8. "Tauri" is the normal DBX Lite app. "GPUI" is `dbx-gpui`. Do each step in both apps, side by side, at the same window size, theme and sidebar width. Use the default settings in both apps unless a step says otherwise.

Automated coverage (Task 11 fills in the list of test files and names; they run once, after P2.8):
- `cargo test -p dbx-gpui`: lib, `tabs_parity`, `tabs_restore`, `history_panel`, `sql_library`, `sql_files`, and `tabs_servers` (PostgreSQL and SQL Server against local containers, `--include-ignored`).
- `cargo test -p dbx-app` (`sql_files`).
- `node scripts/gpui/check-all.mjs`. Its "tabs parity drift" step compares the GPUI tab, history and saved-SQL rules with the Vue source.

## Before you start

- **Test databases.** Use your own databases or the local test containers. The containers are bound to 127.0.0.1 only, with password `DbxTest2026`, and are deleted after P2.8:

  | Database | Address | User |
  |---|---|---|
  | PostgreSQL | `127.0.0.1:55432` | `postgres` |
  | MySQL | `127.0.0.1:53306` | `root` |
  | SQL Server | `127.0.0.1:51433` | `sa` |

- **Same connections in both apps.** Create them in Tauri first, then run the GPUI importer. Give one connection a colour.
- **Test objects.** Use the `p24` schema or database from the P2.4 scenarios (`orders`, 250 rows; `customers`, 40 rows), plus a SQLite file with the same tables.
- **A folder of SQL files** for S16–S18, for example `~/dbx-p27-sql/`, with:
  - `a.sql`;
  - `sub/b.sql`;
  - `notes.txt`;
  - an empty `empty/` folder;
  - a `node_modules/` folder holding `c.sql`.
- **Data folder.** GPUI keeps its data in `~/Library/Application Support/com.dbx.lite.gpui-dev/`. Tauri's data is never touched, so tabs, history and library changes in one app do not appear in the other after the import.

## S1: Tab pills

Steps:
1. Open three query tabs on different connections, including the coloured one, and one table data tab.
2. Type into one query tab without saving.
3. Run `select pg_sleep(5)` in a PostgreSQL tab and watch its pill. Press Stop during the run.
4. Hover each pill.
5. Switch Settings → Appearance between the classic and separated layouts.

Expected:
- **Titles.** `connection@database` for query tabs and `table@database` for data tabs, the same as Tauri.
- **Icon.** The database logo for query tabs and the table icon for data tabs, with the same colours.
- **Dirty tab.** A `*` before the title, which turns italic and bold with a slight slant (GPUI: italic and bold, no extra slant; parity-gaps "Dirty title skew").
- **Running.** The icon becomes a blue spinner while running and amber while cancelling. It returns to the logo afterwards.
- **Colour.** The coloured connection's tab has a light wash of its colour. It is stronger when active, with a dark underline in classic and a coloured border in separated.
- **Tooltip.** Below the pill, the same rows as Tauri: Connection, Database, and Table plus comment for data tabs (GPUI shows it at the pointer).
- **Layouts.** Pill height, padding, borders and the active look match Tauri in both layouts.

## S2: Rename, pin, close

Steps:
1. Double-click a query tab, type a new name, press Enter. Repeat and press Escape.
2. Double-click a data tab.
3. Right-click a tab → **Pin Tab**. Pin a second tab. Click the pin icon on a pinned tab.
4. Middle-click a tab.
5. Click the X on the dirty tab from S1.
6. In the dialog, try Cancel, then Discard. Repeat with a fresh dirty tab and **Save**.

Expected:
- **Rename.** An inline field opens. Enter keeps the name; Escape restores the old one. Data tabs do not rename (Tauri: they toggle zen mode; GPUI does the same if zen mode exists by then, otherwise nothing happens).
- **Pins.** Pinned tabs move to the front, show a filled pin (GPUI: an outline pin in the same colour), and sit on their own row when regular tabs also exist. Clicking the pin unpins.
- **Middle click** closes the tab.
- **Unsaved dialog.** Title "Unsaved changes" with an amber warning icon, and the buttons Cancel, Discard and Save, as in Tauri. Cancel keeps the tab. Discard closes it. Save opens the Save to SQL Library dialog (S12), then closes the tab.

## S3: Tab context menu

Steps:
1. Right-click a regular query tab, a pinned tab, a data tab, the only open tab, the leftmost tab and the rightmost tab.
2. Use **Copy Name**, **Duplicate Tab**, **Locate in sidebar**, **Close Other Tabs**, **Close Tabs to the Right**, **Close All Tabs**.
3. With two dirty tabs open, use **Close All Tabs**.

Expected:
- **Menu.** Same items, order, separators, icons and disabled states as Tauri:
  - Shorten Tab Titles;
  - Rename Tab and Duplicate Tab;
  - Copy Name;
  - Open in new window;
  - Locate in sidebar;
  - Pin;
  - Split Right and Split Down;
  - Change Split Direction and Unsplit (when they apply);
  - Close Other / Left / Right / All;
  - Close Tab.
- **Open in new window** is greyed out in GPUI (P7).
- **Split Right / Down**, **Change Split Direction**, **Unsplit** and **Close Tab Group** work as in Tauri (S6). **Close All Tabs** is plain text, not red, as in Tauri.
- **Copy Name** copies the visible title and shows the "Copied" toast.
- **Locate** selects and flashes the tab's table or database in the sidebar.
- **Close variants** only touch tabs in the same row: pinned with pinned, regular with regular.
- **Two dirty tabs.** One dialog asks once, with "View 2 tabs" on hover, Discard All and Save All, as in Tauri.

## S4: Overflow, wrap and shortcuts

Steps:
1. Open about 15 query tabs so the strip overflows. Click the chevron at the right of the strip and type part of a title.
2. Set Settings → Editor → Tab layout to wrap (the organisation popover has no wrap item in either app).
3. Press `⌘W` on a tab with results, then again.
4. Press `Ctrl+Tab` (hold Ctrl), `⌘1`…`⌘9`, next tab and previous tab, and tab history back and forward with their default keys.
5. Open Settings, then press next tab.

Expected:
- **Overflow popover.** It appears only when the strip overflows. It lists this group's tabs with icon, `*`, title, pin and close, and filters as you type. "No matching tabs" shows when nothing matches.
- **Wrap.** The bar grows to several rows and the chevron disappears.
- **`⌘W`.** The first press clears the results and keeps the tab. The second closes it.
- **Next / previous tab.** They follow the order tabs were opened in, not the sorted or grouped display order, and wrap around, as in Tauri.
- **`Ctrl+Tab`.** The recent-tabs switcher opens. Releasing Ctrl activates the highlighted tab.
- **Tab history.** Back and forward walk the recently visited tabs and skip closed ones.
- **From Settings.** Next tab continues from the tab you were on before Settings.

## S5: Organisation: placement, grouping, sorting

Steps:
1. Click the organisation (filter) button at the end of the tab strip.
2. Set **Group by** to Connection, then Database, then Database type.
3. Right-click a group header → Edit Tab Group, rename it and pick a colour. Then Reset Tab Group, Collapse All, Expand All and Close Tab Group.
4. Set **Sort by** to title, then to created.
5. Set **Tab bar position** to Bottom, Left and Right. On Left, drag the column edge, type in its search field and collapse it.
6. Restart both apps.

Expected:
- **Popover.** Three radio sections: Tab bar position, Group by, Sort by, as in Tauri.
- **Groups.** Headers show a marker, the database logo, the label and, when collapsed, the count. Clicking toggles collapse (GPUI hides and shows the pills at once; Tauri animates over 140 ms). Duplicate labels get the same suffixes as Tauri.
- **Group menu.** The same items. Reset appears only for a customised group. The edit dialog limits names to 80 characters and offers the same 8 colours.
- **Sort.** The tabs are in the same order as Tauri for the same titles, including numbers ("q2" before "q10").
- **Left / Right.** A 240 px column with "Search open tabs...", the organisation button and the collapse toggle. The width can be dragged between 180 and 800 px. Collapsed (56 px, 72 px while a collapsed group shows its count), it shows icons only, with a red dot on a tab with unsaved changes. With pinned and other tabs on Top or Bottom, the pinned tabs get their own row (Top: regular row above pinned; Bottom: pinned above regular). Wrap layout ignores the vertical bar and makes the bar taller.
- **Save failure.** If the settings cannot be saved, the toast "Could not save tab settings: ..." shows (the bar still follows the pick, as in Tauri).
- **Restart.** Placement, grouping, sorting, the column width and the collapsed state are kept.

## S6: Split editors

Steps:
1. With three tabs, right-click one → **Split Right**. Right-click another → **Split Down**.
2. Split until four groups exist and look at the Split items.
3. **Change Split Direction**. Drag the divider between groups.
4. Click inside a group, then press `⌘T`.
5. Right-click a tab in the second group → **Unsplit**. Close every tab of a non-main group.
6. With only one tab open, right-click it.

Expected:
- **Split Right** puts the tab in a new group beside the first, focused. **Split Down** stacks groups. The new group slides in from its owner's side.
- **Four groups.** Split items are greyed out at four groups, and with a single tab.
- **Change Split Direction** flips all groups at once.
- **Divider.** The drag resizes the groups; the sizes are kept after restart.
- **New tabs** open in the group you clicked last.
- **Unsplit** moves the tab back to the first group. A group whose last tab closes disappears; the first group stays.
- **Tab bar on Left or Right.** All groups' bars sit in one full-height column beside the editors and the results pane, one equal slot per group; clicking a slot focuses that group.
- **Settings with splits.** Opening Settings hides every group and the results pane; all groups' bars stay above the page (or beside it with Left / Right), with the Settings tab in the focused group's bar. Closing Settings brings back the tab that was in front.
- **Known differences.** Double-clicking a divider between groups does nothing in GPUI (Tauri maximizes the next group).

## S7: Drag tabs

Steps:
1. Drag a tab a few pixels, then more than 24 px sideways within its strip.
2. Drag a tab into the second group's strip, before and after another tab.
3. Try to drag a regular tab in front of a pinned tab.

Expected:
- **Threshold.** Nothing happens until the pointer has moved about 24 px. Then a ghost pill follows the pointer and a line marks the drop place.
- **Across groups.** The drop moves the tab to the exact place, in the target group, and activates it.
- **Pins.** Regular tabs cannot be dropped among pinned tabs, and pinned tabs cannot be dropped among regular ones.
- **Empty space.** Dropping on another group's editor (not on a tab) puts the tab at the end of that group. Dropping on empty space of the tab's own group changes nothing. Releasing the drag on a tab does not activate it.

## S8: Shared results pane

Steps:
1. In a split layout, run a query in the left group, then click a tab in the right group, then click back.
2. Drag the divider between the editors and the results up and down to its limits.
3. Click the chevron to hide the results, then run again.
4. Open a table data tab.

Expected:
- **One pane.** One results pane under all groups shows the active query tab's results, as in Tauri.
- **Divider.** It stops at the same limits (results between 12 % and 80 % of the height). The size is kept across restarts.
- **Hide.** Hiding is per tab, and running reopens the pane.
- **Data tabs** show their own grid, with no shared pane.

## S9: Restart restores tabs

Steps:
1. Set up:
   - five tabs in two groups;
   - one pinned tab;
   - one renamed tab;
   - one unsaved scratch query with text;
   - one tab linked to a saved SQL file, edited but not saved;
   - one data tab.
2. Scroll and select text in one editor. Switch one result to the Summary view.
3. Quit both apps (`⌘Q`) and start them again.
4. Set the "Restore tabs on startup" setting to pinned only, restart. Then to none, restart. (Its GPUI settings control arrives with P2.8; the build after P2.8 has it.)
5. Delete a connection that has an open data tab, restart.

Expected:
- **After restart:**
  - the same tabs, order, groups, split direction, sizes, active tab and pins come back;
  - the renamed title is kept;
  - the scratch text is still there;
  - the linked tab shows its unsaved edit with the `*`;
  - the editor scroll position and the selection are restored;
  - the result view choice is kept;
  - a data tab is there but loads (connects and runs) only when you first open it; the connection of a query tab is not opened until you run it;
  - the column widths you dragged in a result grid are NOT back (Tauri keeps them in memory only, so GPUI does too); switching between tabs while the app runs keeps them.
- **Prompt-mode quit.** With "prompt", Discard in the dialog puts the text back to what was saved and quits; Cancel stays in the app. If the open tabs cannot be written (read-only disk) while drafts exist, the quit is cancelled with a message.
- **Quit without a prompt.** With the default "keep drafts" setting, quitting does not ask about unsaved scratch tabs; their text is kept. With the setting on "prompt", quitting asks first.
- **Pinned only / none.** Only pinned tabs, or no tabs, come back.
- **Deleted connection.** Its data tab is not restored. Query tabs of that connection stay, as in Tauri.
- **First start after import.** The tabs Tauri had open at import time appear in GPUI on its first start.

## S10: Old results move to disk

Steps:
1. Turn on "Auto-keep query results" in a tab and run five different queries.
2. Click Run 1.
3. Open seven tabs, each with a result, and switch between them.
4. Restart and click a tab that had a result.

Expected:
- **Runs.** Clicking an older run shows its result after a short load, as in Tauri. Older runs are kept on disk, not in memory.
- **Many tabs.** Switching back to a tab whose result was moved to disk reloads it.
- **After restart.** A result that had moved to disk reloads when its tab is first shown; kept runs reload when clicked (as in Tauri, the run strip shows first with "press to execute" below it). Tabs restored from the Tauri import show "The cached result is missing or incompatible." with "Run query again" (GPUI cannot read Tauri's cached results; see Known gaps); a Tauri run that is clicked shows "This result is no longer available".
- **Closing a tab.** Its results leave memory at once and its cached rows are deleted.

## S11: History panel

Steps:
1. Click the History button in the toolbar, then the SQL Library button.
2. Run a few successful, failing and `UPDATE` queries in GPUI.
3. In History, use the chips All / Query / Data / DDL / Failed, the search box, the time-range popover (also try an end date before the start date) and the connection/database scope popover.
4. Scroll down until "Load more" appears and click it.
5. Click an entry. Use Copy, and Restore to editor.
6. Right-click an entry: Restore, Copy SQL, Delete. Then the trash icon in the header.
7. On the welcome screen, click History.
8. Restart.

Expected:
- **Exclusive panels.** Opening SQL Library closes History, as in Tauri with "exclusive right panels" on (the default).
- **Live list.** Each run appears at the top while the panel is open.
- **Rows.** Each row is 72 px with:
  - the kind badge (SQL, Data, DDL);
  - the title;
  - the time `MM-DD HH:mm`;
  - one line of SQL;
  - `connection / database`;
  - the time in green, or "Failed" in red.
- **Filters** match Tauri's results for the same data. A wrong date range shows the same error. "Load more" adds the next page. The date fields are text fields (`yyyy/mm/dd`) instead of the browser's calendar picker (a known gap), and Apply stays disabled until both are dates.
- **Details dialog.** The same fields, the SQL with Copy, and the buttons Analyze with AI (greyed out in GPUI, P6), Restore to editor and, for data changes, Rollback.
- **Restore** replaces the active query tab's text, or opens a new tab when no query tab is active.
- **Delete and clear** ask first, with the same texts.
- **Panel width** is draggable from its left edge (180–800 px) and kept.
- **After restart** History is closed (it is never remembered), while SQL Library and SQL Files remember whether they were open.

## S12: Save SQL to the library

Steps:
1. In a new query tab with text, press `⌘S`.
2. Keep the suggested name, pick a folder, save. Watch the SQL Library toolbar icon.
3. Save again with `⌘S` after an edit.
4. Save another tab with the same name in the same folder, in different letter case.
5. In the folder picker, type a new folder name and choose "Create folder …".
6. Click the toolbar Save button on an empty tab.

Expected:
- **Dialog.** "Save to SQL Library", 420 px wide, with File name and Folder. The name is the tab title with spaces turned into `_`, plus `.sql`.
- **After save.** The tab title becomes the file name, the `*` disappears, and the toolbar library icon briefly turns into a check mark and back (GPUI omits the small flying animation; see Known gaps).
- **Second save** overwrites without a dialog.
- **Same name in another case.** An error toast; nothing is overwritten.
- **New folder.** It is created and used.
- **Empty tab.** The Save button is greyed out.

## S13: SQL Library panel

Steps:
1. Open SQL Library. Search by name, by SQL text and by connection name.
2. Create a folder, a subfolder, rename both (Enter, and Escape), drag a file into a folder.
3. Shift-click and ⌘-click several files, then "Move N SQL to Folder..." and Batch Delete.
4. Switch the sort to Date modified, then back.
5. Right-click the panel background, a folder, a file and a multi-selection.
6. Open a file, then open it again. Right-click a file → Open in Current Database.
7. Delete a folder with files and subfolders.

Expected:
- **Header and tree** match Tauri: title with the help tooltip, counts, the sort toggle, collapse-all (greyed out in date sort), New Folder, close. Files show their connection badge ("Unassociated", "Connection deleted").
- **Menus.** The same items and order as Tauri. Import, Export and Local Sync Directory items are greyed out in GPUI (P3). Open SQL Storage Directory opens Finder.
- **Open.** A second open switches to the existing tab rather than opening another. Open in Current Database uses the active tab's connection and database.
- **Delete folder** asks first and removes only that folder and what is inside it.
- **Restart.** A tab linked to a library file still shows the file's current text.

## S14: "Queries" in the sidebar

Steps:
1. Save two SQL files for database `p24` of a connection. Expand that database in the sidebar.
2. Click a file under "Queries". Right-click it, and right-click "Queries".
3. Copy a file and paste it under another database's "Queries".
4. With a library tab active, click the sidebar's locate button.

Expected:
- **Node.** A "Queries" node appears first under that database, only when it has files.
- **Click** opens the file in a tab.
- **Menus.** The same items as Tauri: Open, Copy File, Paste File, Export (greyed out in GPUI), Rename, Delete; Paste File on the root.
- **Paste** creates the copy for the other database.
- **Locate** selects the file node.

## S15: Welcome screen

Steps:
1. Close every tab. Look at the welcome screen.
2. Click a row in the SQL history list. Click History.

Expected:
- **SQL history list.** Up to six library files, in the same order as Tauri for the same open counts and dates, each with its connection, database and folder.
- **Clicking a row** opens the file and shows the "opened" toast.
- **History** opens the History panel.
- **Import** stays greyed out until the P2.8 import dialog (if not built earlier).

## S16: SQL Files panel

Steps:
1. Click the SQL Files toolbar button → Open Folder → choose the test folder.
2. Change the filter to `*.txt`, then to a broken regex such as `[`, then back to `*.sql`.
3. Right-click the folder header, the `sub` directory and a file. Create a new file named `new`, rename it, delete it.
4. Refresh all. Remove the folder.

Expected:
- **Tree.** `sub/b.sql` and `a.sql` are listed, directories first. `notes.txt`, `empty/` and `node_modules/` are not shown.
- **Filter.** `*.txt` lists `notes.txt`. A broken pattern keeps the previous filter.
- **Menus.** The same items and order as Tauri. Execute SQL file is greyed out in GPUI (P3).
- **New file.** It is created as `new.sql`. Rename and delete work, with the same delete confirm.
- **Restart.** The folder list and the filter are kept.

## S17: Open and save SQL files

Steps:
1. Click `a.sql` in SQL Files (a single click opens it, as in Tauri). Open it again.
2. In another tab, click the toolbar's Open SQL button and pick `sub/b.sql`.
3. Edit `a.sql` in the tab and press `⌘S`.
4. Open a file larger than 64 MB.

Expected:
- **Open.** The tab is titled `a.sql`. Opening it again switches to the same tab. It opens on the connection last used with that file, as in Tauri.
- **Open SQL** loads the file into the current tab and links it.
- **Save** writes back to the file on disk (not the library). The `*` disappears.
- **Too large.** Tauri opens the SQL file execution dialog. GPUI shows the "could not open" toast instead (P3).

## S18: File changed outside the app

Steps:
1. With `a.sql` open and clean, change it in another editor and switch back to DBX (click its window).
2. Make the tab dirty, change the file outside again, switch tabs and back.
3. Delete the file outside while its tab is open, switch back.
4. Change the file outside, then press `⌘S` in DBX without switching windows.

Expected:
- **Clean tab.** A dialog offers "Keep editor content" or "Load latest", without the unsaved warning, as in Tauri (a file with the same text only updates its stored version, silently). "Load latest" replaces the text and the tab stays clean.
- **Dirty tab.** The same dialog with the unsaved-changes warning. "Keep editor content" is not asked about again for that version of the file. When you save, it offers Cancel save, Load external version and Overwrite file instead.
- **Deleted file.** The deleted-file variant offers Close tab, Keep editing, Save as and Recreate file. A file that comes back within 180 ms is not reported.
- **Save without switching.** The save is checked first; the same dialog appears instead of overwriting the outside change.
- **When checks happen.** Only on tab switch, window focus and save. There is no live file watcher in either app.

## S19: Language

Steps: switch the app language to Chinese (or another one you read) and repeat S3, S5, S11 and S13.

Expected: menus, popovers, panel headers, empty texts, dialogs and toasts are translated as in Tauri.

## Known gaps at this stage

- **Greyed out, in Tauri's place:**
  - Open in new window (P7);
  - Analyze with AI and the AI panel (P6);
  - SQL Library import, export and local sync directory, and the sidebar file Export (P3);
  - Execute SQL file (P3).
- **Different:**
  - the tab group edit dialog's custom colour is a `#rrggbb` field instead of a native colour picker;
  - files over the editor size limit show a toast instead of the SQL file execution dialog (P3);
  - with "Format SQL on save" turned on (off by default), GPUI saves unformatted until P2.8;
  - the library save animation skips the flying ghost and only morphs the icon;
  - the result cache is GPUI's own format, so cached results imported from Tauri show as "not available" and need a re-run;
  - history rollback asks with the native macOS alert, as Tauri does; in GPUI it slides down from the window's title bar (a sheet) instead of floating in the middle of the screen.
- **Not built yet:**
  - opening `.sql` files from Finder or the command line, and restoring tabs after an app update (P7).
