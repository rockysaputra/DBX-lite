# Test scenarios: P2.2 connection dialog

Run these on the single build made after P2.8. "Tauri" is the normal DBX Lite app. "GPUI" is `dbx-gpui`. Do each step in both apps, side by side, at the same window size and theme.

Automated coverage (tests written at the end of P2.2; by owner rule they first run at the P2.4 checkpoint, so these are counts of written tests, not of passing runs):
- `cargo test -p dbx-gpui`:
  - lib: 472 test attributes under `crates/dbx-gpui/src` (a grep count after the final-review fixes, while other lanes are still adding tests; 1 ignored). Recount from the real `cargo test` summary at the P2.4 checkpoint. They include 91 in `connection_dialog::tests` and 10 in `workspace::tests::connection_actions` (entry points, the one-dialog rule, Save & Connect into the sidebar, Edit after a remembered password, Edit, Duplicate, Delete confirm and cancel).
  - `connection_parity` 10, `connection_form` 21, `connection_form_fields` 8, `connection_repository` 13, `connection_service` 20.
  - `connection_servers` 9, 8 of them ignored. The ignored ones are the PostgreSQL, MySQL and SQL Server tests against the local containers; SQLite always runs.
- `node scripts/gpui/check-all.mjs`. Its drift checks compare the GPUI tables and field lists with the Vue source.

## Before you start

- **Test databases.** Use your own databases or the local test containers. The containers are bound to 127.0.0.1 only, with password `DbxTest2026`, and are deleted after P2.8:

  | Database | Address | User |
  |---|---|---|
  | PostgreSQL | `127.0.0.1:55432` | `postgres` |
  | MySQL | `127.0.0.1:53306` | `root` |
  | SQL Server | `127.0.0.1:51433` | `sa` |

- **A SQLite file.** Any `.db` file you can lose, for example a copy of a test file.
- **Data folder.** GPUI keeps its data in `~/Library/Application Support/com.dbx.lite.gpui-dev/`. Tauri's data is not touched.
- **Edit, Duplicate and Delete** are opened from the sidebar row menu. That menu is built in P2.3, so test those scenarios after P2.3.

## S1: Open the dialog

Steps:
1. Click **New Connection** in the toolbar.
2. Close the dialog with the X.
3. Click **New Connection** on the welcome screen.

Expected:
- **Same dialog both times.** Title "New Connection", 880 × 720.
- **Default selection.** MySQL is selected and the Relational category is active.
- **No outside close.** Clicking outside the dialog does not close it.

## S2: Database picker

Steps:
1. Look at the category list and the tiles.
2. Switch to list view (the second toggle button). Close the dialog and open it again.
3. Type `postgre` in the search box. Then type `xyz`.
4. Click each category.

Expected:
- **Categories.** Relational, Analytics, Lightweight, Docs/Cache/Search and Time series, in this order.
- **Same types and order as Tauri.** 26 types in total. Relational has 16, starting MySQL, PostgreSQL, SQL Server, Oracle.
- **Logos.** Each tile shows the same logo as Tauri.
- **View remembered.** List view stays after reopening, as in Tauri.
- **Search.** `postgre` shows PostgreSQL and Custom (PostgreSQL) under a "Search results" caption. `xyz` shows "No matching databases" and **Next** is disabled.
- **Category switch.** The selection stays if it belongs to the new category; otherwise the first type of that category is selected.

## S3: Moving between the steps

Steps:
1. Double-click PostgreSQL.
2. Press Esc.
3. Select MySQL and click **Next**.
4. Click the Type field (with the pencil icon).
5. Press Esc on the picker.
6. Drag the dialog by its title, then close and reopen it.

Expected:
- **Double-click** goes straight to the form.
- **Esc on the form** goes back to the picker. The dialog stays open.
- **The Type field** goes back to the picker.
- **Esc on the picker** closes the dialog.
- **Dragging** moves the dialog. Reopening puts it back in the centre.

## S4: MySQL form layout

Steps: open a new MySQL form and compare it with Tauri.

Expected:
- **Width:** 660 px, as in Tauri: MySQL can choose visible databases, so it gets the wide dialog. DynamoDB and Elasticsearch use 560 px.
- **Tabs:** Connection, TLS/SSL, Tunnel / Proxy, Advanced.
- **Rows, in this order:** Connection URL (optional), Name, Type, Color, Host and Port, User, Password, Save password, Database, URL Params (with the LOCAL INFILE hint), Database information ("Current configuration"), Notes (with the "Show" switch).
- **Grid:** in the 660 px dialog the form is at most 576 px wide and centred; the label column is 0.7 of one input column (at least 88 px). In the 560 px dialog labels take one quarter. Inputs are 32 px tall; the URL link button is 36 px.
- **Footer:** Previous, then the disabled "Select Visible Databases" button (its picker comes in P2.8), Test and **Save & Connect**. There is no Cancel button.
- **Focus:** the cursor starts in Name.
- **Color:** clicking a swatch rings it. The pipette opens a small popover with a colour picker and a hex field; typing `#123456` fills the trigger. Esc closes only the popover.
- **Notes "Show":** toggling the switch changes nothing until **Save**; after Save the sidebar note setting follows it.

## S5: Connection URL

Steps:
1. Paste `postgresql://postgres:DbxTest2026@127.0.0.1:55432/postgres` into Connection URL. Press Enter.
2. Paste `snowflake://x` and click the link button.

Expected:
- **Valid URL.** The type switches to PostgreSQL, and host, port, user, password and database are filled. The toast "Connection URL applied" shows for 2 seconds.
- **Unsupported URL.** "Failed to parse connection URL: Unsupported connection URL scheme: snowflake".

## S6: Test Connection

Steps:
1. With the PostgreSQL values from S5, click **Test**.
2. Change the password to `wrong` and click **Test** again.
3. In the error window, click **Copy error**, then **Close**.
4. Repeat with MySQL (`127.0.0.1:53306`, `root`) and SQL Server (`127.0.0.1:51433`, `sa`).
5. Repeat with a SQLite file.

Expected:
- **Success.** The green line "Connection successful" appears in the footer. The Database information row switches from "Current configuration" to "Tested"; clicking it opens a 360 px popover above it with product, version and database, and a copy button.
- **Failure.**
  - A red line in the footer with a small copy button.
  - The "Connection failed" window, 680 px wide, with the full error.
  - The error text reads like Tauri's. It never contains the password.
- **Copy error** puts the error on the clipboard. Esc (or Close) closes only the error window; a second Esc then acts on the dialog.
- **Type switch.** Changing the type after a test clears the green or red line. Typing in Host does not, as in Tauri.

## S7: Save & Connect

Steps:
1. Create a PostgreSQL connection named `p22-pg` with the correct password. Click **Save & Connect**.
2. Look at the sidebar and at Keychain Access (search `com.dbx.lite.gpui-dev`).
3. Optional, in Terminal:
   ```bash
   sqlite3 ~/Library/Application\ Support/com.dbx.lite.gpui-dev/dbx.db "select count(*) from connection_secrets"
   ```
4. Create a connection with an empty name.

Expected:
- **Dialog and toasts.** The dialog closes. A toast says "Connecting to p22-pg...", then "Connected to p22-pg".
- **Sidebar.** `p22-pg` appears in the sidebar at once.
- **Keychain.** Still one item, account `vault`.
- **No secrets on disk.** The `sqlite3` command prints `0`.
- **Generated name.** An empty name becomes something like `MySQL_k3x9`.

## S8: "Save password" off and the password prompt

Steps:
1. Create a MySQL connection (`127.0.0.1:53306`, `root`). Leave **Password empty** and untick "Save password". Click **Save & Connect**. (A typed password is used for this connect, so no prompt would open.)
2. In the "Enter password" window, press Esc and click outside the window. Then type the password, tick **Remember password** and click **Connect**.
3. Create a second MySQL connection the same way (empty password, "Save password" unticked) and click **Save & Connect**. In the "Enter password" window click **Cancel**.

Expected:
- **Prompt.** The "Enter password" window opens. It is 420 px wide, without an X.
- **No dismissal.** Esc and outside clicks do nothing. Only Cancel or Connect close it.
- **Remember.** With "Remember password", the connection connects.
- **Cancel.** The connect fails with "Password is required for this connection".
- **After P2.3** (needs reconnect and Edit from the sidebar): reconnecting the first connection does not ask again, and Edit shows "Save password" ticked.

## S9: Edit a connection (after P2.3)

Steps:
1. Open **Edit** on `p22-pg` from the sidebar menu.
2. Change the type to MySQL, then back to PostgreSQL.
3. Change only the name. Click **Save**.

Expected:
- **Opens on the form.** Title "Edit Connection". There is no Previous button and no Group selector.
- **Esc** closes the dialog.
- **Type change keeps values.** Host, user and password stay as they were.
- **Save.** The button says **Save**. After saving, the password still works without asking.

## S10: Duplicate and Delete (after P2.3)

Steps:
1. **Duplicate** `p22-pg`.
2. **Delete** the copy. Click Cancel first, then Delete again and confirm.

Expected:
- **Duplicate.** A copy named `p22-pg (Copy)` appears at the end of the same group. The toast says "Connection duplicated". With two connections selected, it says "2 connections duplicated".
- **Delete confirm.** The confirm window is 400 px wide and titled "Delete Connection". The message is `Are you sure you want to delete "p22-pg (Copy)"? This cannot be undone.` Below it, a grey footer holds **Cancel** and a red **Delete Connection** button, with an X at the top right.
- **Cancel** keeps the copy. So do the X, Esc and a click outside the window, as in Tauri.
- **Confirm** removes it from the sidebar and its password from the Keychain vault, then the toast says "Connection deleted".
- **Non-Lite types.** Edit does nothing for a saved connection of a type the Lite picker does not offer (see Known gaps).

## S11: SQLite

Steps:
1. New SQLite connection. Use **Browse** (folder button) to pick your file.
2. Click "Create SQLite database" (file-plus button) and choose a new file name without an extension.
3. Type two extension paths on separate lines, then use the Extensions folder button to add one more.
4. Enter an encryption key on a non-encrypted file and click **Test**.
5. On the Tunnel / Proxy tab add an SSH layer, then go back to the Connection tab.

Expected:
- **Rows.** File Path (input, folder button, file-plus button), the `:memory:` hint, SQLite Encryption Key, SQLite Extensions (textarea, folder button, hint), as in Tauri. There is no Init Script row: Tauri shows it for DuckDB only.
- **Create.** The path gets `.db` and an empty file is created there.
- **Extensions.** One path per line; the picked file is added at the end.
- **Wrong key.** A clean failure with the same message as Tauri.
- **Over SSH.** The path placeholder becomes `/var/lib/app/data.db`, both file buttons are disabled, the remote path hint and the amber "SQLCipher not supported" note show. The key and Extensions rows give way to SQLite worker: Session (Default badge) / Persist / Pre-placed, each with a tooltip; Persist and Pre-placed show a worker path input. The Driver Manager link under it is inert.

## S12: Tunnel / Proxy tab

Steps:
1. Add an SSH layer, a Proxy layer and an HTTP tunnel. Move them up and down with the arrows and by dragging a row, duplicate one, delete one, untick one.
2. Type an alias from your `~/.ssh/config` as the SSH host and press Tab.
3. Enter a reachable SSH host and click **Test SSH tunnel**. Then try a host with nothing listening.
4. On first contact, answer the host-key window with "Remember" ticked.
5. Connect again.
6. With a saved tunnel profile (after P2.8), pick it in "Tunnel profile". Open a SQLite connection's tab.

Expected:
- **Layer strip** reads "DBX > layer > … > target"; an unticked layer drops out of it. The HTTP tunnel is added first, the others last; the arrows are disabled at the ends.
- **Fields per layer type** match Tauri, disabled while the layer is unticked.
- **Alias prefill.** User, port and key file fill in from `~/.ssh/config` (no suggestion list yet, see the known gaps).
- **Failure line.** A red status line and the "Connection failed" window.
- **Profile.** The SSH fields give way to the "Managed by a shared tunnel profile" box; "Manage" is disabled (P2.8).
- **SQLite.** Only "Add SSH layer"; no Type select.
- **Host-key window.** It shows the key type and fingerprint. "Remember" is ticked by default.
- **Remembered key.** The second connect does not ask.
- **Changed key.** A changed server key shows the red "host key changed" window.
- **Success line.** "SSH tunnel connection successful" in the footer.
- **Edit during the SSH test.** Click **Test SSH tunnel** against the host with nothing listening, then at once add a layer or change a layer's auth method. The status line clears and Test, Save, Previous and **Test SSH tunnel** are enabled again straight away, as in Tauri.

## S13: Advanced tab

Steps:
1. Switch the connect timeout between **Global** and **Connection**. Type 0 and 999.
2. Change the Global value, then close the dialog without saving. Open it again.
3. Change the Global value and click Save.
4. Tick Read Only. Turn on the Production block.

Expected:
- **Clamping.** 999 becomes 300 as you type; 0 stays in the box and is saved as 1 (query timeout: 3601 becomes 3600, 0 means no limit). The unchecked card's input is disabled.
- **Global drafts.** The Global value changes only on Save, not on close.
- **Order and texts.** Read Only, Show System Schemas, Notes file path and the red Production block appear in Tauri's order with the same texts.
- **Production block.** On starts with "All databases"; "Selected databases" is disabled for Oracle. Off clears both.
- **Database picker.** The production database picker button is disabled (P2.8).

## S14: TLS/SSL tab

Steps: open the TLS tab for MySQL, PostgreSQL, Redis, ClickHouse and Cassandra.

Expected:
- **MySQL:** cleartext password switch, TLS Mode, CA certificate and client certificate rows. The certificate paths are disabled in "Disabled" and "Preferred".
- **PostgreSQL:** SSL mode, Legacy TLS, server and client certificate rows, all disabled in "disable".
- **Redis:** "Skip certificate verification", disabled until SSL/TLS is on.
- **ClickHouse:** CA certificate path, disabled until SSL/TLS is ticked. Browse fills the path.
- **Cassandra:** truststore and keystore. Entering a password without a file gives Tauri's error.
- **No tab** for SQL Server, Oracle, SQLite, MongoDB or DynamoDB.

## S15: Other database types

Steps: for each type below, open the form, compare its rows with Tauri, and test where you have a server.

Expected, per type:
- **Oracle:** Service Name / SID / TNS switch. TNS hides host and port and the Tunnel tab, and shows TNS_ADMIN with a folder button (picking a `tnsnames.ora` fills its folder) and the path hint. User `SYS` ticks SYSDBA and greys the box out.
- **SQL Server:** Driver mode Auto / Legacy with the help icon. Legacy switches at once: Tauri first offers to install the legacy compatibility component if it is missing. A port you typed is kept.
- **Redis:** Standalone / Sentinel / Cluster, with different rows each.
  - The Host label becomes "First Sentinel" or "First Seed Node".
  - Sentinel adds the sentinel nodes box, master (placeholder `mymaster`), sentinel user, sentinel password and the sentinel TLS box. Cluster adds the cluster nodes box.
  - User (placeholder `default`), Password, Key Namespace Separator (small text, placeholder `:`) and the Key Templates box (monospace) with its hint.
  - Switching mode keeps the node lists you typed.
  - A saved sentinel password goes to the Keychain, like the main password.
- **MongoDB:** Driver mode Auto / Legacy with the help icon, then Form / URL.
  - **URL mode:** one URL box. An OIDC URL (`authMechanism=MONGODB-OIDC`) shows the browser sign-in hint and greys out Legacy.
  - **Form mode:** Host + Port and the SSL box. SSL on adds "Disable TLS certificate verification", retryWrites and the CA file with its folder button.
  - Then User, Password, Default database, Auth database, Auth mechanism (Default, SCRAM-SHA-1, SCRAM-SHA-256, MONGODB-OIDC) and URL params (placeholder `replicaSet=rs0&authSource=admin`).
  - Picking MONGODB-OIDC hides Password, clears it, switches the driver to Auto, sets and greys out the auth database as `$external`, and shows the OIDC hint.
  - The URL is saved to the Keychain.
- **DynamoDB:** Endpoint + Port, the SSL box (on), Region, Access Key ID, Secret Access Key and Session Token (masked).
  - Region defaults to `us-east-1`, the endpoint to `dynamodb.us-east-1.amazonaws.com` and the port to 443.
  - An emptied region saves as `us-east-1`. Missing credentials give Tauri's error.
- **Elasticsearch:** the Direct / Kibana control, Host + Port (the label is "Kibana Host" in Kibana mode), the Kibana base path (Kibana only), the connectivity check path, and the index grouping pattern with its help icon. Then the usual User, Password, Database and URL params.
  - The port switches 9200 ↔ 5601 only if you did not change it.
- **Cassandra:** the usual form (port 9042, user `cassandra`), the driver install hint, and URL params with the placeholder `localdatacenter=dc1`. The truststore and keystore are on the TLS tab (S14).
- **VictoriaMetrics:** Host + Port, the SSL box, User, Password, API Path (`/prometheus`) and Metadata Lookback (`1h`, a narrow box), each with its hint.
  - A bad lookback or API path gives Tauri's error.
  - The database is always saved as `metrics`.
- **Cloud Spanner:** the host hint, then Resource IDs (Project / Instance / Database) or Resource path. Both show the same `projects/p/instances/i/databases/d`; pasting a full path into one ID fills all three.
- **JDBC connection button and JDBCX:** JDBC URL (JDBCX starts at `jdbcx:`), for JDBCX the high-privilege extensions switch (amber when on), User (placeholder `sa`), Password, Driver JARs (the imported-driver select is disabled; the Manual classpath switch opens the paths box with its JAR picker and count), Driver Class, the plugin hint with Driver Manager (disabled) and View JDBC docs. The button says **Save**, not Save & Connect.

## S16: New connection into a group (after P2.3)

Steps: with at least one group in the sidebar, open New Connection. Pick a group in the Group selector next to Color. Save.

Expected:
- **Selector.** It shows "Default" first, then group paths like `Work / Prod`.
- **Placement.** The connection appears at the end of the chosen group.

## S17: Language

Steps: switch the app language to Chinese (or another one you read) and repeat S1 and S4.

Expected: every label, placeholder, hint and message is translated as in Tauri.

## Known gaps at this stage

- **Not built yet; disabled where Tauri shows them:**
  - visible databases picker;
  - production database picker;
  - driver install progress window and the Driver Manager link;
  - tunnel profile "Manage" button (Settings → Tunnels comes in P2.8);
  - JDBC Maven and local bundle pickers.
- **Not built yet; not shown:** connection import/export and deep links.
- **File pickers** show every file type. Tauri greys out files with other extensions.
- **SSH host** has no `~/.ssh/config` suggestion list; the alias prefill still works.
- **Custom colour** uses GPUI's colour picker instead of the macOS colour well. The text field is the same.
- **Connection URLs** of non-Lite types (for example `oceanbase://`) are not parsed. A `dbx://connection/new?…` link pasted into Connection URL is not applied either; it shows "Unsupported connection URL scheme: dbx" (Tauri fills the form from it).
- **Edit → Save** drops a saved connection's default schema, visible database patterns, Redis database aliases and one-time flag, as Tauri does (the form has no field for them).
- **Saved connections of non-Lite types** keep working in storage, but cannot be edited in GPUI.
- **Connected state.** After Save & Connect only the toasts tell you it connected. The sidebar status and the welcome "Connected" count come with P2.3.
- **Redis, MongoDB, DynamoDB, Elasticsearch, Cassandra and VictoriaMetrics** can be saved, edited and tested. Their browsers come in P5.
