# Test scenarios: P4.5 ER diagram, export and Field Lineage

Run these on the build made after P4.5 ("Build 4"). "Tauri" is the normal DBX Lite app. "GPUI" is `dbx-gpui`. Do each step in both apps, side by side, at the same window size (start at 1440 x 900), theme and sidebar width. The databases are throwaway containers bound to 127.0.0.1 (PostgreSQL and MySQL) and a SQLite file; remove the containers with their volumes afterwards.

Automated coverage (written during P4.5, run at Build 4):
- `cargo test -p dbx-gpui` runs these integration files:
  - `diagram_model`: relationships (foreign-key cardinality, custom relationships, merge with inferred edges), the table filter, the grid, the join SQL, the ICU `localeCompare` order against Node;
  - `diagram_geometry`: the edge router (obstacle route, the 0.85 rule, the elbow fallback), handle picking, waypoint and SVG helpers, replayed from the fixture;
  - `diagram_layout`: the left-to-right layout, connectivity order, layer sizing, new-layer placement, table drops into and out of layers, missing-position fill, canvas visibility, multi-schema ids;
  - `diagram_storage`: the imported `dbx:diagram:` rows (read lazily per key), position sanitising, multi-schema layer names, a malformed layer keeping the good ones, and that only the positions and layers rows are ever written;
  - `diagram_loader`: batches of 4 and at most 12 requests in flight, progress (`0/N` first, then per batch), a columns error counted and the table kept empty, foreign-key and index errors swallowed, a schema-list error, the raw query schema, a stale load calling the backend no more;
  - `diagram_canvas`: the cards, edges, hover and pick tolerance, card press versus pan, the drag updating only attached edges, layer header drag, zoom buttons (x1.2 around the centre), wheel zoom at the 0.05 and 2 limits, fit, Space pan, selection surviving a reload;
  - `diagram_dialog`: the load chain (prefill, `public`, non-schema-aware), the loading text including `0/N`, the `partialError` toast (5000 ms), connect failure, closing and a scope change cancelling a load, a superseded load landing nothing, the refresh confirmation (asked, cancelled, confirmed through its button), schema select reset, search and the Related / All toggle, Copy SQL, the open-table event, restored positions and layers, the persisted first layout and its pane width, imported rows left untouched, the disabled P4.6 buttons, the connection trigger for an unlisted type, the empty-diagram hint by capability;
  - `diagram_layers`: the Layers panel (add, rename rules, lock, assign, hide, focus, delete), undo and redo (cap 50, Mod+Z, Mod+Y), the minimap drag, click and wheel, zoom controls, fullscreen entry and exit;
  - `diagram_export`: the five formats replayed from the fixture (JSON, DBML, Mermaid, SVG, PNG), file names, the PNG scale clamp, a cancelled picker, the written file and its toast, the failure toast;
  - `lineage_logic`: the analyzer (four kinds, both directions, quoted names, the 20-history and 40-table caps), identifier matching, snippets, replayed from the fixture;
  - `lineage_dialog`: the loader order, batches of 6 and progress, a failing table or view, the history error, a stale load, the dialog states (loading, cancel, Analyze Again, empty, error, a missing connection), filters, search, open table, copy.
- Lib tests: `diagram::*` pure helpers, `sidebar::menus` (the tag walk now includes a column row), `sidebar::view::tests_menu` (the diagram and lineage events carry their prefill), `workspace::tests` (`mod diagram`: the hand-off opens a new data tab and closes the diagram, an outside press closes the dialog; `parity_gaps_cover_the_er_diagram`).
- `node scripts/gpui/check-all.mjs`. Its "diagram parity drift" and "lineage parity drift" steps compare the model, geometry, layout, export and lineage logic with the Vue source and the fixtures (`scripts/gpui/diagram-parity.mjs`, `lineage-parity.mjs`; their own tests are `diagram-parity.test.mjs` and `lineage-parity.test.mjs`).

## Before you start

- **Test databases.** PostgreSQL on `127.0.0.1:55432` (user `postgres`) and MySQL on `127.0.0.1:53306` (user `root`), password `DbxTest2026`, plus a SQLite file.
- **Same connections in both apps.** Create them in Tauri first, then use the GPUI importer.
- **Test objects.** In PostgreSQL schema `p45` and in the MySQL database `p45`: `customers (id pk, name)`, `orders (id pk, customer_id fk to customers)`, `order_items (id pk, order_id fk to orders, sku)`, an unrelated `audit_log (id pk)`, and a view `v_orders as select id, customer_id from orders`. In PostgreSQL add a second schema `p45b` with a table `customers` (the same name as the first). In the SQLite file the same four tables and the view.
- **Window.** 1440 x 900, so every toolbar button is inside the window.

## S1: open

Steps:
1. In the sidebar, right-click the PostgreSQL database node, then the `p45` schema node, then the `orders` table node, then the `v_orders` view node. Choose View Diagram on each.
2. Select three tables (`customers`, `orders`, `order_items`) with Ctrl or Cmd and open View Diagram from one of them.
3. Open the same menu on the MySQL database and on a SQLite table.
4. Right-click a column of `orders` and choose Field Lineage (S7).

Expected:
- **Prefill.** The connection, database and schema selects match the node. A table or view node has the diagram open with that table as the focus table (a view node: no focus table, all tables of the schema are shown).
- **Scope.** The multi-selection shows only those three tables, plus a Related / All Tables toggle that appears only with a focus table.
- **Where the entry shows.** The same rows in both apps (database, schema, table, view; Field Lineage on a column only).
- **Outside press.** A click on the dimmed backdrop closes the dialog in both apps; so do Escape and the close control.

## S2: load, partial failure, refresh, close while loading

Steps:
1. Open the diagram on a schema with many tables (create 30 empty tables). Watch the loading text.
2. Revoke the SELECT privilege (or use a role without access) on one table so its columns call fails, then open the diagram.
3. Press Refresh, answer Cancel, press Refresh again and confirm.
4. Start a load, then close the dialog before it ends. Reopen it.

Expected:
- **Progress.** The text is "Loading..." until the table list is known, then `0/30` at once and `n/30` after each batch of four tables.
- **Partial failure.** A 5 s toast "could not load N table(s)" and the failed table drawn with no columns.
- **Refresh.** The confirm asks first. Cancel loads nothing. Confirm reloads and keeps the saved positions and layers.
- **Close while loading.** Nothing lands after the close and no later batch is requested (watch the server's statement log); the reopened dialog starts clean.

## S3: canvas

Steps:
1. Drag a card: its edges follow. Close and reopen the diagram: the position stays.
2. Drag a card into a layer and out of it. Drag a layer by its header.
3. Wheel zoom down to the lowest zoom and up to the highest. Pinch on a trackpad. Hold Space and drag over a card.
4. Click Fit, zoom in, zoom out, the minimap (drag, click, wheel) and Fullscreen, then leave Fullscreen.
5. Hover an edge, click an edge, click the background.

Expected:
- **Positions.** Persisted for the scope (schema key `__all__` for several schemas) and restored on reopen.
- **Zoom.** Between 5 % and 200 %; fit pads 15 %. The zoom buttons change the zoom by x1.2 around the centre.
- **Edges.** Hover thickens and recolours, a click selects it within 14 px, a background click clears. Edge ends sit on the cards' handles as in Tauri.
- **Fullscreen.** The dialog fills the window and the transform is kept; leaving restores the size.
- **Keyboard.** Space arms the pan once the canvas has the focus; the canvas takes the focus when the dialog opens.

## S4: persistence and import

Steps:
1. On a profile that has used the Tauri diagram, run the GPUI importer, then open the same schema in GPUI.
2. Use the diagram (move cards, add a layer), close, and compare the stored rows before and after (`ui:dbx:diagram:*`).

Expected:
- **First run.** The Tauri layers, positions and custom relationships show; the relationship edges the Tauri session had drawn from custom relationships are present.
- **Rows written.** Only `positions` and `layers` change. The `relationships`, `draft-tables`, `live-patches` and `match-*` rows are byte-equal after a session.
- **Expected differences (parity-gaps).** Draft tables, live patches and inferred edges are not shown.

## S5: layers

Steps:
1. Add a layer, rename it (empty and duplicate names are refused), lock and unlock it, add tables to it from the panel, hide it, focus it, delete it.
2. Undo and redo each step with Mod+Z and Mod+Y (and Mod+Shift+Z); type in the search box and press Mod+Z.
3. Set a layer to `auto`.

Expected:
- **Panel.** Names, colours, collapse and counts match Tauri; the panel is open by default and its width can be dragged.
- **History.** Fifty steps at most; undo and redo restore positions and layers; Mod+Z in a text field edits the text.
- **Lock.** Locking is not stored: after a reopen the layer is unlocked in both apps.
- **Expected difference.** Setting `auto` stores the mode but runs no relayout (P4.6).

## S6: export

Steps:
1. Export each of SVG, PNG, JSON, DBML and Mermaid from the Export menu. Open them in a text editor; render Mermaid on mermaid.live, DBML on dbdiagram.io, the SVG in a browser and the PNG in an image viewer.
2. Cancel the save panel once. Export into a read-only folder.

Expected:
- **Files.** The same content as Tauri for the text formats (JSON `meta.exportedAt` aside). The PNG has the page background and legible text.
- **Cancel.** Nothing is written and no toast shows.
- **Failure.** A 5 s error toast.
- **Expected difference.** The save panel has no extension filter (parity-gaps).

## S7: Field Lineage

Steps:
1. Open Field Lineage on `customers.id` (a primary key referenced by foreign keys and used in the view).
2. Use the filter buttons and the search box; press the open-table link on an item; copy an item.
3. Press Cancel while it loads, then Analyze Again.
4. Delete the connection in another window, then open Field Lineage on a column of it.

Expected:
- **Progress.** The total shows at once; tables load in batches of six, then views, then the SQL history.
- **Items.** The same items, order, confidence labels and snippets as Tauri for each of the four kinds, both directions.
- **Open table.** The lineage dialog closes and the table opens in a new data tab.
- **Cancel.** The load stops and Analyze Again returns.
- **Missing connection.** The error box shows "Connection not found".

## Manual checks (unobservable headless)

Open the same schema in both apps with several tables, at least one layer and a few relationships.

### C1 to C5: canvas

1. **Wheel and pinch speed.** Vue's ER wheel zoom is vue-flow's d3-zoom: `zoom * 2^(-deltaY * 0.002)`, times 10 for ctrl on macOS (a trackpad pinch arrives as ctrl + wheel), with `deltaMode` lines at 0.05 per line and pages at 1. GPUI uses the same rate for the wheel (`exp(-dy * 0.002 * ln 2)`) and applies the pinch gesture scale directly. On a trackpad, pinch in and out at the same speed in both apps: the zoom must change by about the same amount per gesture, and a slow pinch at 5 % to 10 % zoom must still move (no stall from rounding). A mouse wheel notch should step the zoom by the same amount. A ctrl + mouse wheel on macOS is 10 times faster in Tauri and is not scaled in GPUI (parity gap).
2. **Pan buttons.** Drag the background with the left button, then with the middle button, then with the right one. Both apps pan with left and middle and not with the right.
3. **Space pan.** Open the diagram, hold Space and drag over a card: the view pans and the card does not move. Release Space: a card drag moves the card again. The canvas takes focus when the diagram opens, so Space works without clicking first.
4. **Zoom buttons.** The zoom-in and zoom-out buttons change the zoom by x1.2 and /1.2 around the viewport centre; the centre stays put.
5. **Card feel.** A card press selects it (primary border and ring) and takes the focus, the header shows the open-hand cursor, a drag shows the closed hand; edges follow while dragging. Compare the card height and the badge text: the edge ends sit on the card border at the same height as in Tauri.

### Other checks

- **Layout width on first open.** With no saved positions, the first automatic layout wraps its rows at the same table count per row as Tauri at 1440 x 900 (the Layers panel open).
- **PNG text.** `dominant-baseline="middle"` text alignment in the PNG, and the glyph shapes, match the SVG in a browser.
- **Minimap.** The mask, the node colours and the wheel feel (the defaults were checked against the library source, see the end-fix report).
- **Fullscreen on macOS.** The entry and exit animation, and the fit that follows.
- **Dialog footer.** The Field Lineage footer buttons keep Vue's 8 px right inset (the `-mx-4 -mb-4` quirk).
- **Toolbar width.** At 1440 x 900 every toolbar button is visible; narrower, the toolbar scrolls sideways like Tauri's.
