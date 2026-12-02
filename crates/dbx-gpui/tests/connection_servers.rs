//! Test Connection and Save & Connect against real servers (P2.2 Task 7, Step 5).
//!
//! The config is built the way the dialog builds it: `ConnectionForm::apply_url` (the
//! Connection URL row) and `connection_config_for_submit`, then `service::test_connection`.
//! SQLite runs always, on a temp file. PostgreSQL, MySQL and SQL Server are `#[ignore]`: they
//! read `DBX_GPUI_TEST_PG_URL`, `DBX_GPUI_TEST_MYSQL_URL` and `DBX_GPUI_TEST_MSSQL_URL`, which
//! point at throwaway local containers bound to 127.0.0.1 only, and skip when the variable is
//! unset. Secrets go to a `MemorySecretStore`, never the Keychain.

use std::sync::{Arc, Mutex};

use dbx_core::models::connection::ConnectionConfig;
use dbx_gpui::app_paths::AppPaths;
use dbx_gpui::connections::connect_flow::{connect_with_prompt, PasswordAnswer, PasswordPrompter};
use dbx_gpui::connections::form::{ConnectionForm, GlobalTimeouts};
use dbx_gpui::connections::rules::append_connection_error_hints;
use dbx_gpui::connections::service::{self, SaveMode};
use dbx_gpui::connections::submit::{connection_config_for_submit, SubmitConfig};
use dbx_gpui::i18n::backend_errors::translate_backend_error;
use dbx_gpui::i18n::{I18n, Locale};
use dbx_gpui::secrets::{MemorySecretStore, SecretStore};
use dbx_gpui::services::{self, Services};
use dbx_gpui::settings::editor::EditorSettingsView;
use futures::future::BoxFuture;
use rusqlite::{Connection, OpenFlags};
use tempfile::TempDir;

const GLOBAL: GlobalTimeouts = GlobalTimeouts { connect_secs: 10, query_secs: 60 };
const WRONG_PASSWORD: &str = "WrongPw-7f3k9";

struct Fixture {
    dir: TempDir,
    services: Services,
    store: Arc<Mutex<MemorySecretStore>>,
}

fn fixture() -> Fixture {
    let dir = tempfile::tempdir().expect("temp data dir");
    let store = Arc::new(Mutex::new(MemorySecretStore::default()));
    let dyn_store: Arc<Mutex<dyn SecretStore>> = store.clone();
    let services = services::open_with_secrets(AppPaths::at(dir.path().join("data")), dyn_store).expect("services");
    Fixture { dir, services, store }
}

impl Fixture {
    fn secret_rows(&self) -> i64 {
        let db = Connection::open_with_flags(&self.services.paths.db_path, OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();
        db.query_row("SELECT COUNT(*) FROM connection_secrets", [], |row| row.get(0)).unwrap()
    }

    fn pools_registered(&self) -> usize {
        block(self.services.state.connection_pools_snapshot()).len()
    }
}

fn block<T>(future: impl std::future::Future<Output = T>) -> T {
    services::runtime().expect("runtime").block_on(future)
}

/// The English `t` the dialog renders errors with.
fn translate(key: &str, args: &[(&str, &str)]) -> String {
    I18n::new(Locale::En).translate(key, args)
}

/// What the dialog shows for a failed test: `translateBackendError` over
/// `appendConnectionErrorHints`.
fn shown_error(config: &ConnectionConfig, raw: &str) -> String {
    translate_backend_error(&translate, &append_connection_error_hints(Some(config), raw, &translate))
}

/// The dialog's form after pasting `url` into the Connection URL row (Enter).
fn form_from_url(url: &str) -> ConnectionForm {
    let mut form = ConnectionForm::new_default(GLOBAL, false);
    form.url_input = url.to_string();
    form.apply_url().unwrap_or_else(|error| panic!("the URL does not parse: {error}"));
    form
}

fn submit(form: &ConnectionForm, id: &str) -> SubmitConfig {
    let mut random = || 7u32;
    connection_config_for_submit(form, id, &mut random).unwrap_or_else(|error| panic!("submit: {error:?}"))
}

/// The server URL from `var`, or `None` (the test then skips with a message).
fn server_url(var: &str) -> Option<String> {
    match std::env::var(var) {
        Ok(url) if !url.trim().is_empty() => Some(url),
        _ => {
            eprintln!("skipped: {var} is not set (see docs/gpui/test-scenarios/p2-2-connection-dialog.md)");
            None
        }
    }
}

fn sqlite_form(path: &str) -> ConnectionForm {
    let mut form = ConnectionForm::new_default(GLOBAL, false);
    // SQLite has no URL scheme in the dialog (the row only shows a placeholder): the file path
    // is the File path row's value.
    form.select_profile("sqlite", false);
    form.config.host = path.to_string();
    form
}

fn assert_succeeds(fixture: &Fixture, form: &ConnectionForm, id: &str) {
    let config = submit(form, id).config;
    let result = block(service::test_connection(&fixture.services, config))
        .unwrap_or_else(|error| panic!("test connection failed: {error}"));
    assert!(!result.message.is_empty());
    assert_eq!(fixture.pools_registered(), 0, "a test registers no pool");
}

/// "Fails cleanly": `Err`, a non-empty translated message without the wrong password, and no
/// pool left registered.
fn assert_fails_cleanly(fixture: &Fixture, form: &ConnectionForm, id: &str, secret: Option<&str>) {
    let config = submit(form, id).config;
    let error = match block(service::test_connection(&fixture.services, config.clone())) {
        Ok(result) => panic!("expected a failure, got {:?}", result.message),
        Err(error) => error,
    };
    let shown = shown_error(&config, &error);
    assert!(!shown.trim().is_empty(), "a translated message");
    if let Some(secret) = secret {
        assert!(!error.contains(secret), "the raw error leaks the password");
        assert!(!shown.contains(secret), "the shown error leaks the password");
    }
    assert_eq!(fixture.pools_registered(), 0, "no pool stays registered");
}

fn with_wrong_password(url: &str) -> ConnectionForm {
    let mut form = form_from_url(url);
    form.config.password = WRONG_PASSWORD.to_string();
    form
}

#[test]
fn sqlite_test_connection_succeeds() {
    let f = fixture();
    let path = f.dir.path().join("ok.db");
    Connection::open(&path).unwrap().execute_batch("CREATE TABLE t (id INTEGER);").unwrap();
    assert_succeeds(&f, &sqlite_form(&path.to_string_lossy()), "sqlite-ok");
}

#[test]
fn sqlite_missing_file_fails_cleanly() {
    let f = fixture();
    let path = f.dir.path().join("missing").join("nope.db");
    assert_fails_cleanly(&f, &sqlite_form(&path.to_string_lossy()), "sqlite-missing", None);
}

#[test]
#[ignore = "needs DBX_GPUI_TEST_PG_URL (local PostgreSQL container)"]
fn pg_test_connection_succeeds() {
    let Some(url) = server_url("DBX_GPUI_TEST_PG_URL") else { return };
    let f = fixture();
    let form = form_from_url(&url);
    assert_eq!(form.picker_value, "postgres");
    assert_succeeds(&f, &form, "pg-ok");
}

#[test]
#[ignore = "needs DBX_GPUI_TEST_PG_URL (local PostgreSQL container)"]
fn pg_wrong_password_fails_cleanly() {
    let Some(url) = server_url("DBX_GPUI_TEST_PG_URL") else { return };
    let f = fixture();
    assert_fails_cleanly(&f, &with_wrong_password(&url), "pg-wrong", Some(WRONG_PASSWORD));
}

#[test]
#[ignore = "needs DBX_GPUI_TEST_MYSQL_URL (local MySQL container)"]
fn mysql_test_connection_succeeds() {
    let Some(url) = server_url("DBX_GPUI_TEST_MYSQL_URL") else { return };
    let f = fixture();
    let form = form_from_url(&url);
    assert_eq!(form.picker_value, "mysql");
    assert_succeeds(&f, &form, "mysql-ok");
}

#[test]
#[ignore = "needs DBX_GPUI_TEST_MYSQL_URL (local MySQL container)"]
fn mysql_wrong_password_fails_cleanly() {
    let Some(url) = server_url("DBX_GPUI_TEST_MYSQL_URL") else { return };
    let f = fixture();
    assert_fails_cleanly(&f, &with_wrong_password(&url), "mysql-wrong", Some(WRONG_PASSWORD));
}

#[test]
#[ignore = "needs DBX_GPUI_TEST_MSSQL_URL (local SQL Server container)"]
fn mssql_test_connection_succeeds() {
    let Some(url) = server_url("DBX_GPUI_TEST_MSSQL_URL") else { return };
    let f = fixture();
    let form = form_from_url(&url);
    assert_eq!(form.picker_value, "sqlserver");
    assert_succeeds(&f, &form, "mssql-ok");
}

#[test]
#[ignore = "needs DBX_GPUI_TEST_MSSQL_URL (local SQL Server container)"]
fn mssql_wrong_password_fails_cleanly() {
    let Some(url) = server_url("DBX_GPUI_TEST_MSSQL_URL") else { return };
    let f = fixture();
    assert_fails_cleanly(&f, &with_wrong_password(&url), "mssql-wrong", Some(WRONG_PASSWORD));
}

/// Answers nothing: a connect that needs a prompt fails.
struct NoPrompt;

impl PasswordPrompter for NoPrompt {
    fn request(&self, _: String, _: String) -> BoxFuture<'static, Option<PasswordAnswer>> {
        Box::pin(async { None })
    }
}

#[test]
#[ignore = "needs DBX_GPUI_TEST_PG_URL (local PostgreSQL container)"]
fn pg_save_and_connect_keeps_connection_secrets_empty() {
    let Some(url) = server_url("DBX_GPUI_TEST_PG_URL") else { return };
    let f = fixture();
    let form = form_from_url(&url);
    let password = form.config.password.clone();
    assert!(!password.is_empty(), "the URL carries the password");
    // Save & Connect: save through the repository, then connect with the full config.
    let submit = submit(&form, "pg-saved");
    let mut settings = EditorSettingsView::load(&f.services.storage, services::runtime().unwrap());
    let saved = block(service::save_connection(&f.services, &submit, SaveMode::New { group_id: None }, &mut settings))
        .expect("save");
    let id = block(connect_with_prompt(&f.services, submit.config.clone(), &NoPrompt)).expect("connect");
    assert_eq!(id, saved.id);
    assert_eq!(f.secret_rows(), 0, "no secret in dbx.db");
    let account = f.store.lock().unwrap().items.get("connection:pg-saved:password").cloned();
    assert_eq!(account.as_deref(), Some(password.as_str()), "the password went to the secret store");
    let db = Connection::open_with_flags(&f.services.paths.db_path, OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();
    let json: String = db.query_row("SELECT config_json FROM connections", [], |row| row.get(0)).unwrap();
    assert!(!json.contains(&password), "config_json holds no password");
    block(dbx_app::connect::disconnect(&f.services.state, &id, None)).expect("disconnect");
}
