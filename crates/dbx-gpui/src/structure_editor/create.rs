//! Create-table mode and the SQLite specifics (Task 8), mirroring `TableStructureEditor.vue` ("TSE").
//!
//! - Create mode is `!props.tableName` (`TSE:1119`, `EditorContext::create_mode`). It starts empty
//!   (`resetState`, `TSE:1811`) and the mount only marks the draft hydrated (`TSE:3913`): no metadata
//!   load, no owner, no auto-increment counter, no DDL tab. The table name comes from the name input
//!   (`TSE:1669`), and Apply needs it (`TSE:1788`). A save clears the draft, emits `saved` and `close`
//!   (`TSE:3759-3763`); the workspace then refreshes the tree only (`NT:370-375`). Those branches live
//!   where Vue has them: `surface.rs` (mount, apply), `header.rs` (name row), `preview_bar.rs` (route).
//! - A native SQLite connection rebuilds the table to change a column type (`usesSqliteRebuildStrategy`,
//!   `hasSqliteTypeChange`, `TSE:1120-1121`): the preview comes from the revision-checked rebuild plan
//!   (`TSE:1734`), keeps its quotes (`TSE:1758`), shows `sqliteRebuildNotice` (`TSE:5200-5203`), and
//!   Apply needs the revision (`TSE:1786`) and sends it (`TSE:3739`). Any other SQLite-family connection
//!   (rqlite, Turso, D1) takes the alter route.

use std::rc::Rc;

use super::state::{EditorContext, EditorState};
use super::surface::StructureEditor;
use crate::query::rules::js_trim;
use crate::structure::capabilities::AlterStrategy;
use crate::structure::draft::has_existing_column_type_change;
use crate::structure::preview::StructurePreviewBackend;

/// Create mode starts empty (`TSE:1811`, `:3913`); no metadata facet is loaded.
pub fn create_mode_state() -> EditorState {
    EditorState::new(true)
}

/// `usesSqliteRebuildStrategy` (`TSE:1120`): an existing table on a connection whose capability row
/// rebuilds (native SQLite only, `nativeSqliteCapabilities`).
pub fn uses_sqlite_rebuild_strategy(ctx: &EditorContext, create_mode: bool) -> bool {
    !create_mode && ctx.caps.caps.alter_strategy == AlterStrategy::SqliteRebuild
}

/// `hasSqliteTypeChange` (`TSE:1121`), which also draws the `sqliteRebuildNotice` row (`TSE:5200`): the
/// rebuild strategy and a persisted, not dropped column whose type changed.
pub fn shows_sqlite_rebuild_notice(state: &EditorState, ctx: &EditorContext, create_mode: bool) -> bool {
    uses_sqlite_rebuild_strategy(ctx, create_mode) && has_existing_column_type_change(&state.draft.columns)
}

/// The history row's target of a create-mode save (`TSE:3635`): the JS-trimmed new table name.
pub fn create_history_target(new_table_name: &str) -> String {
    js_trim(new_table_name).to_string()
}

impl StructureEditor {
    /// `hasSqliteTypeChange` for this editor (`TSE:1121`).
    pub fn shows_sqlite_rebuild_notice(&self) -> bool {
        shows_sqlite_rebuild_notice(&self.state, &self.ctx, self.ctx.create_mode())
    }

    /// Test seam: the preview backend (`new_for_test` answers the SQLite rebuild preview with an error).
    #[doc(hidden)]
    pub fn set_preview_backend(&mut self, backend: Rc<dyn StructurePreviewBackend>) {
        self.preview_backend = backend;
    }
}

#[cfg(test)]
mod tests {
    use dbx_core::models::connection::ConnectionConfig;
    use serde_json::json;

    use super::*;
    use crate::structure::capabilities::TableInfoTab;
    use crate::structure::draft::{create_column_drafts, ColumnInfo};
    use crate::structure::metadata::StructureTarget;

    fn context(db_type: &str, table: &str) -> EditorContext {
        let config: ConnectionConfig = serde_json::from_value(json!({
            "id": "c1", "name": "Main", "db_type": db_type, "host": "/tmp/app.sqlite", "port": 0,
            "username": "", "password": "",
        }))
        .expect("config");
        let target = StructureTarget::from_config(&config, "main", None, None, table);
        EditorContext::new(target, config, false)
    }

    fn column(name: &str, data_type: &str) -> ColumnInfo {
        serde_json::from_value(json!({
            "name": name, "data_type": data_type, "is_nullable": true, "column_default": null,
            "is_primary_key": false, "extra": null, "comment": null, "numeric_precision": null,
            "numeric_scale": null, "character_maximum_length": null,
        }))
        .expect("column")
    }

    /// A state over a persisted `age TEXT` column (edit mode).
    fn loaded(ctx: &EditorContext) -> EditorState {
        let mut state = EditorState::new(ctx.create_mode());
        state.draft.columns = create_column_drafts(&[column("age", "TEXT")], ctx.db());
        state
    }

    /// `resetState` (`TSE:1811`) plus the create branch of `onMounted` (`TSE:3913`).
    #[test]
    fn create_mode_state_is_empty() {
        let state = create_mode_state();
        assert!(state.draft.create_mode);
        assert!(state.draft.columns.is_empty() && state.draft.indexes.is_empty());
        assert!(state.draft.foreign_keys.is_empty() && state.draft.triggers.is_empty());
        assert_eq!(state.draft.new_table_name, "");
        assert!(state.loaded.is_empty(), "no metadata facet is loaded");
        assert!(!state.loading && !state.secondary.any());
        assert_eq!(state.active_tab, TableInfoTab::Columns);
        assert!(state.preview.statements.is_empty());
    }

    /// `TSE:1120-1121`, `:5200`: only an existing table on a native SQLite connection, with a type change.
    #[test]
    fn sqlite_notice_needs_native_rebuild_and_a_type_change() {
        let native = context("sqlite", "users");
        let mut state = loaded(&native);
        assert!(uses_sqlite_rebuild_strategy(&native, false));
        assert!(!shows_sqlite_rebuild_notice(&state, &native, false), "no change yet");

        state.draft.columns[0].name = "years".into();
        assert!(!shows_sqlite_rebuild_notice(&state, &native, false), "a rename is not a type change");

        state.draft.columns[0].data_type = "INTEGER".into();
        assert!(shows_sqlite_rebuild_notice(&state, &native, false));
        assert_eq!(shows_sqlite_rebuild_notice(&state, &native, false), state.sqlite_type_change(&native));

        state.draft.columns[0].marked_for_drop = true;
        assert!(!shows_sqlite_rebuild_notice(&state, &native, false), "a dropped column is not changed");
        state.draft.columns[0].marked_for_drop = false;

        // Create mode never rebuilds (`!isCreateMode`).
        assert!(!uses_sqlite_rebuild_strategy(&native, true));
        assert!(!shows_sqlite_rebuild_notice(&state, &native, true));

        // rqlite has no rebuild strategy (`nativeSqliteCapabilities` is native SQLite only), nor has MySQL.
        for db_type in ["rqlite", "mysql"] {
            let ctx = context(db_type, "users");
            let mut other = loaded(&ctx);
            other.draft.columns[0].data_type = "INTEGER".into();
            assert!(!uses_sqlite_rebuild_strategy(&ctx, false), "{db_type}");
            assert!(!shows_sqlite_rebuild_notice(&other, &ctx, false), "{db_type}");
            assert!(!other.sqlite_type_change(&ctx), "{db_type}");
        }
    }

    /// `target: isCreateMode.value ? newTableName.value.trim() : props.tableName` (`TSE:3635`).
    #[test]
    fn history_target_is_the_trimmed_name() {
        assert_eq!(create_history_target("  orders\t\n"), "orders");
        assert_eq!(create_history_target("\u{feff}order items\u{a0}"), "order items");
        assert_eq!(create_history_target("   "), "");
    }
}
