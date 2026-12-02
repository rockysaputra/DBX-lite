//! The SQL Library (P2.7 Task 9): the store ([`store`], `stores/savedSqlStore.ts`), the pure rules
//! ([`rules`], `lib/savedSql/*.ts`) and the remembered editor positions ([`positions`],
//! `lib/app/savedSqlEditorPosition.ts`). The panel is `panels::sql_library`; the save dialog and the
//! open / save flows are `workspace::saved_sql`.
//!
//! Library export and import are [`library_io`] (P3.8 Tasks 3 and 4); the local sync directory is
//! [`sync`] (the queue and the Choose and Disable flows) plus the store's sync hook. Library files and
//! rows never contain secrets (a connection id, names and SQL text).

pub mod library_io;
pub mod positions;
pub mod rules;
pub mod store;
pub mod sync;

pub use store::{SaveFileRequest, SavedSqlError, SavedSqlStore, SavedSqlStoreEvent};

use dbx_core::saved_sql::SavedSqlFile;

use crate::tabs::model::TabRecord;

/// The welcome list size (`rankSavedSqlHistory(files, { limit: 6 })`, `App.vue:1126`).
pub const WELCOME_LIMIT: usize = 6;

/// `hydrateSavedSqlTabs` (`QS:4397-4413`): a restored tab linked to a library file that has no SQL
/// and no `originalSql` takes the file's name (unless renamed), its SQL as both `sql` and
/// `originalSql`. Tab restore (Task 6) calls this once the file's content is loaded.
pub fn needs_hydration(tab: &TabRecord) -> bool {
    tab.saved_sql_id.is_some() && tab.sql.is_empty() && tab.original_sql.is_none()
}

/// Applies a loaded file to a tab for which [`needs_hydration`] holds.
pub fn hydrate_tab(tab: &mut TabRecord, file: &SavedSqlFile) {
    if !tab.custom_title {
        tab.title = file.name.clone();
    }
    tab.sql = file.sql.clone();
    tab.original_sql = Some(file.sql.clone());
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tabs::model::TabMode;

    fn file() -> SavedSqlFile {
        SavedSqlFile {
            id: "s1".into(),
            connection_id: "c".into(),
            folder_id: None,
            name: "report.sql".into(),
            database: "d".into(),
            catalog: None,
            schema: None,
            sql: "select 1".into(),
            sql_loaded: true,
            order_index: 0,
            open_count: 0,
            opened_at: None,
            created_at: String::new(),
            updated_at: String::new(),
        }
    }

    #[test]
    fn restored_saved_tab_hydrates_from_library() {
        let mut tab = TabRecord::blank("t".into(), 0, "c", "d", TabMode::Query);
        tab.saved_sql_id = Some("s1".into());
        tab.title = "old".into();
        assert!(needs_hydration(&tab));
        hydrate_tab(&mut tab, &file());
        assert_eq!(
            (tab.title.as_str(), tab.sql.as_str(), tab.original_sql.as_deref()),
            ("report.sql", "select 1", Some("select 1"))
        );
        assert!(!needs_hydration(&tab));
        let mut renamed = TabRecord::blank("u".into(), 0, "c", "d", TabMode::Query);
        renamed.saved_sql_id = Some("s1".into());
        renamed.title = "mine".into();
        renamed.custom_title = true;
        hydrate_tab(&mut renamed, &file());
        assert_eq!(renamed.title, "mine");
    }
}
