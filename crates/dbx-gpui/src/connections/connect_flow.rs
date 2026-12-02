//! Connect with the password prompt: Vue `connectionStore.connect` (`stores/connectionStore.ts`
//! :3897-3971) without the tree / health bookkeeping (P2.3), with `ensureConnectionPassword`
//! :3855-3864, `persistRememberedConnectionPassword` :3866-3880 and `connectDbWithPasswordRetry`
//! :3882-3895.
//!
//! A prompted password is used for this connect only; dbx-core keeps it in its in-memory session
//! credentials. Only "Remember password" saves it, through the repository (the Keychain), with
//! `save_password` turned on.

use std::fmt;

use dbx_core::models::connection::ConnectionConfig;
use futures::future::BoxFuture;

use super::rules::{
    self, connection_needs_password_prompt, is_mysql_missing_password_failure,
    is_sqlite_missing_encryption_password_failure,
};
use crate::services::Services;

/// `CONNECTION_PASSWORD_REQUIRED_MESSAGE` (connectionStore.ts:394): the prompt was cancelled.
pub const CONNECTION_PASSWORD_REQUIRED_MESSAGE: &str = "Password is required for this connection";

/// `ConnectionPasswordPromptResult`.
#[derive(Clone, PartialEq, Eq)]
pub struct PasswordAnswer {
    pub password: String,
    pub remember: bool,
}

impl fmt::Debug for PasswordAnswer {
    /// Never prints the password.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PasswordAnswer").field("password", &"<redacted>").field("remember", &self.remember).finish()
    }
}

/// `connectionPasswordPromptStore.requestPassword`: resolves to `None` when the user cancels
/// (or no prompt can be shown).
pub trait PasswordPrompter: Send + Sync {
    fn request(&self, connection_id: String, connection_name: String) -> BoxFuture<'static, Option<PasswordAnswer>>;
}

/// Connects `config` and returns the connection id. Run it on [`crate::services::runtime`]; the
/// prompt is answered on the UI thread while this future waits.
///
/// - Prompts first only when `connectionNeedsPasswordPrompt` holds and dbx-core has no session
///   credential for the id. A cancelled prompt fails with
///   [`CONNECTION_PASSWORD_REQUIRED_MESSAGE`].
/// - A MySQL "using password: NO" or SQLite "not a valid SQLite database file" failure with an
///   empty password prompts again and retries once.
/// - After success with "Remember password", the saved connection (if it is unchanged since the
///   connect began) gets `save_password = true` and the password, saved through the repository.
///   A failure there is logged and does not fail the connect (Vue records it as the
///   connection's error, `connection.rememberPasswordSaveFailed`).
/// - An error is scrubbed of the connection's secrets, a typed password included, before it returns.
pub async fn connect_with_prompt(
    services: &Services,
    config: ConnectionConfig,
    prompter: &dyn PasswordPrompter,
) -> Result<String, String> {
    let mut config = config;
    match connect_prompted(services, &mut config, prompter).await {
        Ok(id) => Ok(id),
        // `config` now holds any password typed into the prompt: it is in no other copy, and a driver
        // can echo it. This one scrub covers every caller (sidebar, dialog, loader, executor).
        Err(message) => Err(scrub_error(services, &config, message).await),
    }
}

/// `message` with the secrets of `config` (the prompted password included), of the live connection and of the
/// saved one (hydrated from the vault), and any URL password the text carries, replaced.
async fn scrub_error(services: &Services, config: &ConnectionConfig, message: String) -> String {
    let mut configs = vec![config.clone()];
    configs.extend(crate::secrets::secret_configs(services, &config.id).await);
    crate::query::executor::scrub_secrets(&message, &configs)
}

async fn connect_prompted(
    services: &Services,
    config: &mut ConnectionConfig,
    prompter: &dyn PasswordPrompter,
) -> Result<String, String> {
    let state = &services.state;
    let repo = services.connections();
    // Only for "Remember password"; a failed read must not fail the connect.
    let expected = repo.get(&config.id).await.ok().flatten();
    let mut remember = false;

    if connection_needs_password_prompt(config) && !dbx_app::connect::session_credential_status(state, &config.id).await
    {
        let answer = ask(prompter, config).await?;
        config.password = answer.password;
        remember = answer.remember;
    }

    let id = match dbx_app::connect::connect(state, config.clone(), None).await {
        Ok(id) => id,
        Err(message) => {
            if !is_mysql_missing_password_failure(config, &message)
                && !is_sqlite_missing_encryption_password_failure(config, &message)
            {
                return Err(message);
            }
            let answer = ask(prompter, config).await?;
            config.password = answer.password;
            remember |= answer.remember;
            dbx_app::connect::connect(state, config.clone(), None).await?
        }
    };

    if remember {
        if let Err(error) = persist_remembered_password(services, config, expected.as_ref()).await {
            eprintln!("DBX_GPUI remember-password-save-failed {}: {error}", config.id);
        }
    }
    Ok(id)
}

async fn ask(prompter: &dyn PasswordPrompter, config: &ConnectionConfig) -> Result<PasswordAnswer, String> {
    prompter
        .request(config.id.clone(), config.name.clone())
        .await
        .ok_or_else(|| CONNECTION_PASSWORD_REQUIRED_MESSAGE.to_string())
}

/// `persistRememberedConnectionPassword`: only a saved connection that has not changed since the
/// connect began (Vue compares `connectionConfigFingerprint`).
async fn persist_remembered_password(
    services: &Services,
    config: &ConnectionConfig,
    expected: Option<&ConnectionConfig>,
) -> Result<(), String> {
    let repo = services.connections();
    let Some(current) = repo.get(&config.id).await? else { return Ok(()) };
    // `connectionConfigFingerprint` leaves out database_info, default_schema and note, so a
    // database-info refresh during the connect does not drop the remembered password.
    let fingerprint = |config: &ConnectionConfig| rules::connection_config_fingerprint(config, "");
    match expected {
        Some(expected) if fingerprint(expected) == fingerprint(&current) => {}
        _ => return Ok(()),
    }
    repo.upsert(ConnectionConfig { password: config.password.clone(), save_password: true, ..current }).await
}

#[cfg(test)]
mod scrub_tests {
    use super::*;
    use crate::app_paths::AppPaths;

    /// Answers every prompt with a fixed password.
    struct Typing(&'static str);

    impl PasswordPrompter for Typing {
        fn request(&self, _: String, _: String) -> BoxFuture<'static, Option<PasswordAnswer>> {
            let password = self.0.to_string();
            Box::pin(async move { Some(PasswordAnswer { password, remember: false }) })
        }
    }

    /// P2 polish review M2: a password typed into the prompt is in no saved or live config, yet a driver
    /// can echo it. The connect fails at a host named after it, so the error text carries the password
    /// outside any URL or `password=` form; the returned error must not.
    #[test]
    fn a_failed_prompted_connect_is_scrubbed_of_the_typed_password() {
        let dir = tempfile::tempdir().expect("temp dir");
        let services = crate::services::open(AppPaths::at(dir.path().join("data"))).expect("services");
        let config: ConnectionConfig = serde_json::from_value(serde_json::json!({
            "id": "c1", "name": "c1", "db_type": "mysql", "host": "Typed-Pw-1.invalid", "port": 3306,
            "username": "root", "password": "", "save_password": false,
        }))
        .expect("config");
        let error = crate::services::runtime()
            .expect("runtime")
            .block_on(connect_with_prompt(&services, config, &Typing("Typed-Pw-1")))
            .expect_err("the host does not resolve");
        assert!(!error.is_empty());
        assert!(!error.contains("Typed-Pw-1"), "the typed password leaked: {error}");
    }
}
