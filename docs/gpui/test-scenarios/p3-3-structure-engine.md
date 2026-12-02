# Test scenarios: P3.3 structure engine and the editable form grid

Run these on the build made after P3.5 ("Build 3"). "Tauri" is the normal DBX Lite app and "GPUI" is `dbx-gpui`.

P3.3 adds no visible entry point of its own. The structure engine and the form grid are first used by P3.4, the structure editor UI. This document therefore checks the engine through its tests and through Tauri.

## Automated coverage

The tests were written during P3.3 and run at Build 3.

**`cargo test -p dbx-gpui`, integration files:**

| File | What it checks |
|---|---|
| `structure_caps_parity` | The UI capability set equals Vue for every database type (`ui_capabilities_match_vue_for_every_database_type`, `every_database_type_has_a_fixture_case`). |
| `structure_draft_parity` | Draft builders and diffing replay the Vue cases. |
| `structure_types_parity` | Data-type lists, the alias map, type help, MySQL helpers and column templates. |
| `structure_metadata` | Metadata load: stale results are dropped, an invalidation during a load doesn't write back, and a revalidation keeps dirty columns. Also the facet cache. |
| `structure_preview` | Preview gates (stale `concurrently`, invalidated availability, DDL conflict, SQLite revision) and the order of preview results. |
| `structure_draft_persist` | Drafts written by Tauri round-trip without loss: unknown fields survive, a missing `dirty` reads as dirty, and a restored index drops `concurrently`. |

`structure_preview` also holds the six acceptance tests. Each one must produce the same SQL as the matching `dbx-core` case:
- `preview_mysql_matches_core_builds_mysql_column_and_index_changes`
- `preview_postgres_matches_core_builds_postgres_create_table_with_comments_and_index`
- `preview_sqlserver_matches_core_sqlserver_add_column_with_identity`
- `preview_oracle_matches_core_oracle_create_table_preserves_character_length_units`
- `preview_sqlite_matches_core_qualifies_attached_sqlite_table_and_index_changes`
- `preview_clickhouse_matches_core_builds_clickhouse_nullable_comment_and_reorder_statements`

**`cargo test -p dbx-gpui`, lib tests:**
- `structure/apply.rs`, `structure/runtime.rs`: a production confirm that is refused runs nothing and writes no history. The invalid-index probe runs after the confirm, a probe error doesn't block, and a leftover invalid index blocks. The concurrent timeout floor is 30 minutes, and "unlimited" stays unlimited.
- `widgets/form_grid/tests.rs`, `structure/grid_layout.rs`: selection, editing, drag to reorder rows, column resize, density and keyboard.
- `table_data/meta.rs`: invalidating a table ignores the table type.

**`cargo test -p dbx-core --lib table_structure_sql`:** the core capability values are unchanged. These tests were run during P3.3 and passed, 305 of 305.

**`node scripts/gpui/check-all.mjs`:** the "structure parity drift" step regenerates `structure-parity.json` from the Vue source.

## Steps

**S1. Preview SQL matches Tauri**
1. In Tauri, open Edit Structure on a table: SQLite, or a local test container. Make the same edits as each acceptance test above.
2. Copy the SQL preview.
3. Expected: it is the same SQL the GPUI test asserts, apart from the table names you used.

**S2. Tauri regression**

In the Tauri structure editor, run Edit Structure, preview and apply on SQLite, PostgreSQL, MySQL and SQL Server. Expected: everything behaves as before P3.3. The `dbx-core` capability change only adds fields.

**S3. Structure editor UI**

The structure editor UI has no entry point until P3.4. Its scenarios are in `p3-4-structure-editor.md`: columns, indexes, drag, resize, density, apply and the production confirm.
