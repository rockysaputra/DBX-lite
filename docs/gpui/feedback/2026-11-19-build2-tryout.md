# Owner feedback: Build 2 try-out (2026-11-19)

The owner compared the GPUI Build 2 with the Tauri app. Screenshots are in `/Users/rockysaputra/.local/share/ghostex/i/`; the file names are listed per item.

## FB9: grid cell text colours by data type
- **Screenshots:** GPUI `1795098434242.png`, Tauri `1795098469021.png`. Tauri shows type colours (strings green, numbers blue, dates purple) and a monospace grid font.
- **Finding:** GPUI already supports both, as Vue does:
  - the "Colorize data types" switch in the result wrench (`colorizeDataGridCellTypes`);
  - Settings → Appearance → data grid font.

  Vue's default is off (`settingsStore.ts:1043`). The owner's Tauri app has them turned on. No code change; the owner turns them on, or runs the importer, which carries the Tauri settings over.

## FB10: database icons look broken
- **Screenshots:** GPUI picker `1795098494234.png`, GPUI sidebar `1795098513898.png`, Tauri sidebar `1795098526991.png`.
- **In GPUI:** the SQL Server logo is jagged, and MySQL is faint.
- **Cause:** `database_icon.rs:79` draws the colour SVGs with `img(path)`. GPUI's `ImageAssetLoader` rasterises an SVG once at its intrinsic size times 2: the asset files say `width="200"`, so it rasterises at 400 px. It then samples that down to about 20 px with no mipmaps, and the thin strokes alias.
- **Fix:** rasterise each SVG at the size it is drawn, in device pixels.

## FB11: completion row layout
- **Screenshots:** Tauri `1795098608095.png`, GPUI `1795098625627.png`.
- **Tauri:** the snippet row shows the label and its detail (`SELECT TOP 100 * FROM table;`) on one line, with the detail truncated.
- **GPUI:** the detail wraps onto several lines that spill above and below the row.

## FB12: SQL Server completion after FROM lists only the current database's schemas
- **Screenshots:** GPUI `1795098713021.png`, Tauri `1795098732462.png` and `1795098833085.png`.
- **Tauri:** on a SQL Server tab on `master`, `select * from ` lists every database (shown as "schema"). `select * from amplio_encrypt_dev.dbo.` lists that database's tables.
- **GPUI:** lists only `dbo`.

## FB13: the selected cell's outline has no bottom edge
- **Screenshot:** GPUI `1795098867461.png`.
- **Problem:** the selected cell (row 3, `config_name`) shows the top, left and right borders of its focus outline, but not the bottom one.
- **Likely cause:** the next row paints over it, or the outline is clipped by the row bounds.
