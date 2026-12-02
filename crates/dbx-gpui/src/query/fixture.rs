//! Default launch fixture: a fresh data dir and a small SQLite database under
//! the system temp dir. Never touches `DBX_DATA_DIR` or the owner's DBX data.

use std::path::Path;

use tempfile::TempDir;

use crate::core_session::CoreSession;

pub const FIXTURE_FILE: &str = "fixture.sqlite";
pub const DEFAULT_SQL: &str = "SELECT * FROM users;";

const SEED: &[&str] = &[
    "CREATE TABLE users(id INTEGER PRIMARY KEY, name TEXT)",
    "INSERT INTO users(id, name) VALUES (1, 'Ada'), (2, 'Grace'), (3, 'Linus')",
    "CREATE TABLE orders(id INTEGER PRIMARY KEY, user_id INTEGER)",
    "INSERT INTO orders(id, user_id) VALUES (1, 1), (2, 1), (3, 2), (4, 3)",
];

/// A fresh temp directory `<temp>/dbx-gpui-fixture-*` that is removed when
/// this value drops.
pub struct FixtureRoot(TempDir);

impl FixtureRoot {
    pub fn create() -> Result<Self, String> {
        tempfile::Builder::new()
            .prefix("dbx-gpui-fixture-")
            .tempdir()
            .map(Self)
            .map_err(|error| format!("Failed to create fixture dir: {error}"))
    }

    /// Test helper: a fixture root inside `parent`, which owns the cleanup.
    #[cfg(test)]
    pub(crate) fn create_in(parent: &Path) -> Result<Self, String> {
        tempfile::Builder::new()
            .prefix("dbx-gpui-fixture-")
            .tempdir_in(parent)
            .map(Self)
            .map_err(|error| format!("Failed to create fixture dir: {error}"))
    }

    pub fn path(&self) -> &Path {
        self.0.path()
    }
}

/// The fixture launch's query surface (`main`'s builder): the session's own connection as its
/// target. A fixture launch runs [`DEFAULT_SQL`] (`run_default`); a scenario starts from an empty
/// result set.
pub fn open_fixture_surface(
    session: &CoreSession,
    run_default: bool,
    window: &mut gpui_kit::Window,
    cx: &mut gpui_kit::App,
) -> gpui_kit::Entity<crate::query::QuerySurface> {
    use gpui_kit::AppContext as _;
    let surface = cx.new(|cx| crate::query::QuerySurface::for_fixture(session, DEFAULT_SQL, window, cx));
    if run_default {
        surface
            .update(cx, |surface, cx| surface.run_sql(DEFAULT_SQL.into(), super::RunOptions::default(), cx).detach());
    }
    surface
}

/// Seeds `root/fixture.sqlite` with `users(id,name)` and `orders(id,user_id)`,
/// and opens a session with its data dir at `root/data`. Blocking; must not be
/// called inside a tokio runtime. Fails on a root that was already seeded.
pub fn open_fixture_session(root: &FixtureRoot) -> Result<CoreSession, String> {
    let root = root.path();
    let session = CoreSession::open_sqlite(&root.join("data"), &root.join(FIXTURE_FILE))?;
    for sql in SEED {
        session.runtime.block_on(session.execute(sql, 1))?;
    }
    Ok(session)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fixture_has_users_and_orders() {
        let root = FixtureRoot::create().unwrap();
        let session = open_fixture_session(&root).unwrap();

        let tables = session.runtime.block_on(session.tables()).unwrap();
        assert!(tables.contains(&"users".to_string()) && tables.contains(&"orders".to_string()), "{tables:?}");
        let users = session.runtime.block_on(session.execute(DEFAULT_SQL, 100)).unwrap();
        assert_eq!((users.rows.len(), users.columns.len()), (3, 2));
        assert!(root.path().join(FIXTURE_FILE).exists() && root.path().join("data/dbx.db").exists());
        // A second launch must not reuse an already seeded root.
        assert!(open_fixture_session(&root).is_err());
    }

    #[test]
    fn fixture_root_is_under_temp_and_fresh() {
        let root = FixtureRoot::create().unwrap();
        assert!(root.path().starts_with(std::env::temp_dir()));
        assert!(std::fs::read_dir(root.path()).unwrap().next().is_none());
    }

    #[test]
    fn fixture_root_is_removed_on_drop() {
        let root = FixtureRoot::create().unwrap();
        let path = root.path().to_path_buf();
        let session = open_fixture_session(&root).unwrap();
        assert!(path.exists());

        drop(session);
        drop(root);

        assert!(!path.exists());
    }
}
