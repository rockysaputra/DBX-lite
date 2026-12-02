# Test scenarios: P5.3 Redis value viewer

Run these on the build made after P5.3 ("Build 5"). "Tauri" is the normal DBX Lite app. "GPUI" is `dbx-gpui`. Do each step in both apps, side by side, at the same window size (start at 1440 x 900), theme and sidebar width. The Redis server is a throwaway container in OrbStack bound to 127.0.0.1 (for example `127.0.0.1:6379`); remove it with its volume afterwards.

Steps marked **(live Redis)** need that server reachable through `DBX_GPUI_TEST_REDIS_URL` (for the automated live file) or the same connection created in both apps (for the manual steps). In practice every manual step S1 to S7 needs it; the marker names the ones that also need a special server setup.

Automated coverage (written during P5.3, run at Build 5):
- `cargo test -p dbx-gpui` runs these integration files:
  - `redis_codec`: the full replay of every record in `tests/fixtures/redis-value-parity.json` (base64, gzip/zlib/deflate decompression, `parseFloat`, msgpack, the recorded divergences), and the memory bound for a 64 MiB decompression bomb in gzip, zlib and deflate;
  - `redis_value_shell`: the viewer shell (badges, TTL countdown with an injected clock, Refresh, auto-refresh and its stop on error, pause and resume through the detail pane, the TTL editor, rename, delete, copy value and insert statement, `Loaded`, `Toast`, `Renamed` and `Deleted` events through the real `detail_factory`);
  - `redis_value_string`: the nine string views, Raw/Decoded JSON, ReJSON, edit, Save and Discard, truncated strings, binary strings, the codec buttons, Retry as DEFLATE, the 50 MiB limit, the find bar and its key handling, late results dropped by `decode_gen`;
  - `redis_value_collection`: the collection frame (paging, server-side search, count label, member selection, member dialog, copy member, large-member background builds, windowed rows);
  - `redis_value_hash_list_set`: hash, list and set bodies (sort toggles, add bars, delete with its confirm, the member dialog edit and Save, field TTL dialog, binary and empty members, copy menus). Hash, list and set have no inline edit: they edit through the member dialog;
  - `redis_value_zset`: the zset body (Score sort, `ZADD` add, the only inline edit (score and member in the row), the ACL fallback warning, `ZREM`, member dialog Save, a reload that drops the edited row, score helpers, copy menu);
  - `redis_value_stream`: the stream body (entry blocks at their content height, the default selected field, load more, the field dialog, copy field, tooltips, the disabled Consumer Groups tab, windowed rows);
  - `redis_value_live` (`#[ignore]`, run with `cargo test -p dbx-gpui --test redis_value_live -- --ignored`): three live tests against a real server, **(live Redis)** with `DBX_GPUI_TEST_REDIS_URL=redis://127.0.0.1:6379`.
- Lib tests: `cargo test -p dbx-gpui --lib redis::value` (including `redis::value::codec`, and the pure helpers in `hash.rs`, `zset.rs`), and `no_raw_design_px`.
- `node --test scripts/gpui/redis-value-parity.test.mjs`, and `node scripts/gpui/check-all.mjs`. Its "redis value parity drift" step runs `scripts/gpui/redis-value-parity.mjs --check` against the fixture.

## Before you start

- **Server.** Redis on 127.0.0.1 in OrbStack, with the ReJSON module when available (otherwise skip the ReJSON parts). For S5 also create an ACL user that may not run `EVAL` (the atomic zset update is one `EVAL`): `redis-cli ACL SETUSER lowuser on '>pw' '~*' '+@all' '-eval'`, and a connection that logs in as `lowuser`.
- **Same connection in both apps.** Create it in Tauri first, then use the GPUI importer.
- **Seed commands** (zsh or bash, from a shell where `redis-cli` reaches the server; delete the keys afterwards, or remove the container). Database 0 is the one both apps open:
  ```sh
  R="redis-cli -n 0"
  # strings
  $R SET s:small "$(head -c 1000 /dev/zero | tr '\0' x)"
  head -c 10485760 /dev/zero | tr '\0' x | $R -x SET s:10mib
  printf '\xff\xfe\x00\x01\x80' | $R -x SET s:binary
  $R SET s:json-dup '{"a":1,"a":2,"k":"é"}'
  $R SET s:b64 'aGVsbG8gd29ybGQ='; $R SET s:b64-bad 'ab='
  node -e 'const z=require("zlib");const b="hello ".repeat(200);require("fs").writeFileSync("/tmp/g",z.gzipSync(b));require("fs").writeFileSync("/tmp/z",z.deflateSync(b));require("fs").writeFileSync("/tmp/d",z.deflateRawSync(b));require("fs").writeFileSync("/tmp/big",z.gzipSync(Buffer.alloc(80*1024*1024,97)))'
  $R -x SET s:gzip < /tmp/g; $R -x SET s:zlib < /tmp/z; $R -x SET s:deflate < /tmp/d; $R -x SET s:gzip-80mib < /tmp/big
  printf '\xcf\x00\x20\x00\x00\x00\x00\x00\x01' | $R -x SET s:msgpack-bigint      # 2^53 + 1
  printf '\x81\xc4\x01\x61\x01' | $R -x SET s:msgpack-binkey                       # {bin "a": 1}
  $R JSON.SET j:esc '$' '{"name":"é","n":12345678901234567890}'              # ReJSON only
  # hash: 10,000 fields, a few non-UTF-8 and one empty field name
  for i in $(seq 1 10000); do echo "HSET h:big f$i v$i"; done | $R --pipe
  $R HSET h:big $'\xff\xfe' binary-field "" empty-field
  # list and set, with a binary member and an empty set member
  $R RPUSH l:small a b c $'\xff' && $R SADD st:small a b c $'\xff' ""
  # zset with 5,000 members
  for i in $(seq 1 5000); do echo "ZADD z:big $i m$i"; done | $R --pipe
  # stream with 1,000 entries
  for i in $(seq 1 1000); do echo "XADD x:big $i-1 name user$i n $i"; done | $R --pipe
  # TTLs
  $R SET t:ttl v EX 3600; $R SET t:none v
  ```
- **Window.** 1440 x 900.

## S1: shell **(live Redis)**

Steps:
1. Open a key of each type. Look at the badges and the TTL countdown.
2. Press Refresh. Turn auto-refresh on at 1 s, then stop the server and watch.
3. Copy value, and copy insert statement for each type.
4. Rename to a new name, then to an existing key. Delete (cancel, then confirm).

Expected:
- **Badges and countdown.** The type, size and TTL badges match Tauri and the countdown ticks live.
- **Auto-refresh.** Refreshes each second and stops on the first error.
- **Copy.** The clipboard text and the toast match for every type.
- **Rename.** An existing target shows the error and changes nothing; a new name re-selects the row. Delete removes the row and the pane.

## S2: TTL **(live Redis)**

Steps:
1. Set no TTL, a TTL in seconds, and a date. Try a past date.
2. Run `PERSIST` from redis-cli between two polls.
3. Open the TTL editor with a draft open in the body.

Expected:
- **Modes.** None, TTL and date save the same expiry as Tauri; a past date behaves as in Tauri.
- **External PERSIST.** The next poll shows no TTL.
- **Draft open.** The editor opens, and Refresh and the poll stay blocked while the draft exists.

## S3: strings **(live Redis)**

Steps:
1. Cycle through the nine views on a text string, a JSON string and the ReJSON key.
2. Switch Raw and Decoded JSON on the `é` body with duplicate members, and back.
3. Edit and Save, then edit and Discard.
4. Open the 10 MiB string. Open the binary string.
5. Press Mod+F in each surface (editor, read-only, hex, decoded).

Expected:
- **Round trip.** The `é` escapes and duplicate members survive Raw to Decoded to Raw.
- **Edit.** Save writes and reloads; Discard restores the loaded value.
- **10 MiB.** Shows the preview, read-only, with the hint.
- **Binary.** Shows hex, no edit.
- **Find.** Opens in every surface, steps with Enter, closes with Escape.

## S4: codecs **(live Redis)**

Steps:
1. Open the gzip, zlib and deflate values. Open a raw deflate value and press Retry as DEFLATE.
2. Open a clean base64 value and one that is not clean.
3. Open a msgpack value with integers beyond 2^53 and binary keys.
4. Open the oversized compressed value.
5. Look at the cut codecs (Pickle, PHP, Java, Protobuf). Switch codec with a draft open.

Expected:
- **Decompress.** The text matches Tauri; a raw deflate value fails first, then Retry as DEFLATE decodes it.
- **Base64.** A clean value decodes; an unclean one shows the mismatch panel (a known gap, `"ab="`).
- **Msgpack.** Large integers and binary keys match Tauri.
- **Limit.** The 50 MiB message appears.
- **Disabled buttons.** The cut codec buttons are drawn disabled.
- **Draft.** Switching the codec in the member dialog with a draft open keeps the draft (it is not re-encoded); Save still writes the raw text of the draft, not the decoded view, as Tauri does.

## S5: collections **(live Redis)**

Steps:
1. Open `h:big` (10,000 fields). Press Load more until the end. Search on the server side. Toggle each sort. Press Load more once, then start a search while it loads.
2. Add a member to each type with the add bar: type, press Enter, and again with the button. Push a binary-looking item to a list (`\xff` typed as text stays text). Edit a zset score inline on a row from the second page, then add a member while it is open. Repeat the inline edit as `lowuser`.
3. Delete one row of each type (list, set, hash, zset): read the confirm text, Cancel, then confirm. Delete the empty-named field and the empty set member: nothing is sent.
4. Set a field TTL on a hash field. Stop the server before the reload that follows the save.
5. Select a binary member (`l:small` item `\xff`, `st:small` member, `h:big` field `\xff\xfe`).
6. Open a member in the dialog, edit and Save (the dialog is how a list, set and hash member edits; only a zset row edits inline). Use each copy menu, and hover the hash row's chevron menu, then move the pointer into the menu.

Expected:
- **Paging.** 200 per page; the count label follows the search; Load more is blocked while searching.
- **Add bar.** Enter and the button both write, reload and clear the inputs; a blank value toasts the required message and writes nothing.
- **Zset edit.** The inline edit saves. A reload that no longer holds the edited row (the add while a second-page row is edited) closes the edit; the pencils, Refresh and auto-refresh work again. As `lowuser` the update fails with the "Atomic ZSet updates require the Redis EVAL and ZSCORE permissions" error toast and the edit stays open; the ACL warning toast (`redis.zsetAclCompatibilityWarning`) is only reachable in the automated test, because `zset_update` never reports the fallback today.
- **Delete.** The confirm names the key and the field, member, index or member of the row; Cancel sends nothing; Confirm sends the one command and reloads.
- **Field TTL.** Saving writes, closes the dialog and reloads with the search kept; when the reload fails the error toasts for 3 s and the old TTL label stays.
- **Binary members.** Edit and delete controls are disabled; the row can be viewed in hex and copied as escaped bytes.
- **Dialog.** Save writes, reloads and restores the selection; a failure keeps the draft. While a member over 256 KiB is still loading, Edit is disabled.
- **Copy menus.** The same text and toast as Tauri. The hash row's copy button stays drawn while its menu is open.
- **Known differences (gap rows, do not log them as new):** the Load more button is a fixed footer, not the last row; a row shows at most 256 characters of its member; a failed search or write toasts the backend message where Tauri shows nothing; the hash value sort runs on the UI thread; a double click on the blank padding of the dialog starts the edit; Escape also cancels a zset inline edit; the Score and Field resize handles are 6 px, not 8.

## S6: stream **(live Redis)**

Steps:
1. Open the 1,000-entry stream `x:big`, press Load more until the end. Note the height of one entry and the highlighted first field.
2. Hover a field row: view and copy tooltips. Open a field in the dialog, copy a field.
3. Click the Consumer Groups tab.

Expected:
- **Entries.** Loads in pages as Tauri; each entry is as tall as its content (about 60 px with one field, about 84 px with two; Tauri does not pad short entries to 96, and GPUI no longer does); the first field of the first entry is highlighted on load and after a refresh; the field dialog is read only.
- **Tooltips.** The eye shows `redis.viewMember`, the copy button `redis.copyMember`.
- **Consumer Groups.** The tab is drawn disabled (cut by the owner).
- **Known differences (gap rows, do not log them as new):** the Load more button is a fixed footer; a field cell shows at most 256 characters of its value.

## S7: drafts and lifecycle **(live Redis)**

Steps:
1. Start a draft, then select another key.
2. Turn auto-refresh on, then hide the Redis tab.
3. Flush the database from redis-cli with a value open, then Refresh.
4. Open the 10,000-field hash and watch the process memory.

Expected:
- **Key switch.** The draft is dropped without a prompt (as Vue).
- **Hidden tab.** Auto-refresh pauses while hidden and resumes on return.
- **Flush.** Refresh shows the key gone, with the same message as Tauri.
- **Memory.** Stays near the Build 5 guard numbers.

## Build 5 watch items

- **`select_range` cost.** On a 10 MiB string with the find bar open, each query change, Enter, Previous, Next and edit calls `JsonEditor::select_range`; P5.1 measured about 26 MB allocated for a 4 MiB document in one call. Not measured again for P5.3.
- **Whole-document compare per keystroke.** On a 20 MiB ReJSON document, each keystroke compares the whole rope with the baseline, and an open find copies the text per edit. Editing may be slow; nothing caps it.
- **Huge member text copied on the UI thread.** The view text of a big member (a 50 MiB decoded result, a large hash or list member) is built in the background, but `set_text` into the editor runs on the UI thread as one memcpy-sized copy. Also the Raw/Decoded toggle on a huge JSON member recomputes the baseline on the UI thread, and a value sort of a hash with very large members builds its keys there.
- **Selected member decode.** Opening a set or zset page whose first member is 10 MiB decodes that one member on the UI thread once (the default selection fills the dialog's member text); rows never decode (flags and identities come with the previews). Look for a stall on open and on Load more of such a page. Also check by eye that the delete icons are red and that the hash copy button stays drawn while its menu is open (no pixel test).
