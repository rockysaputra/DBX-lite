//! App identity and data directory resolution.
//!
//! The GPUI build never shares a data dir with the Tauri builds: it defaults to
//! its own identifier and refuses an override that points at a Tauri one.

use std::ffi::OsString;
use std::path::{Component, Path, PathBuf};

pub const APP_IDENTIFIER: &str = "com.dbx.lite.gpui-dev";
pub const DATA_DIR_ENV: &str = "DBX_GPUI_DATA_DIR";
pub const TAURI_IDENTIFIERS: [&str; 2] = ["com.dbx.lite", "com.dbx.app"];
pub const APP_VERSION: &str = env!("CARGO_PKG_VERSION");

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AppPaths {
    pub data_dir: PathBuf,
    pub db_path: PathBuf,
}

impl AppPaths {
    /// Resolves from `DBX_GPUI_DATA_DIR` or the platform data dir.
    pub fn resolve() -> Result<AppPaths, String> {
        resolve_data_dir(std::env::var_os(DATA_DIR_ENV), dirs::data_dir()).map(AppPaths::at)
    }

    pub fn at(data_dir: PathBuf) -> AppPaths {
        let db_path = data_dir.join("dbx.db");
        AppPaths { data_dir, db_path }
    }
}

/// `env_value` wins over `<platform_data_dir>/com.dbx.lite.gpui-dev`. A result
/// whose final component is a Tauri identifier is refused.
pub fn resolve_data_dir(env_value: Option<OsString>, platform_data_dir: Option<PathBuf>) -> Result<PathBuf, String> {
    let dir = match env_value.filter(|value| !value.is_empty()) {
        Some(value) => PathBuf::from(value),
        None => platform_data_dir.ok_or("Cannot determine the platform data directory")?.join(APP_IDENTIFIER),
    };
    // Lexical normalization (no filesystem access): trailing slashes, `.` and
    // `..` segments do not hide the final component.
    let mut normal: Vec<String> = Vec::new();
    for component in dir.components() {
        match component {
            Component::Normal(name) => normal.push(name.to_string_lossy().into_owned()),
            Component::ParentDir => {
                normal.pop();
            }
            _ => {}
        }
    }
    let last = normal.last().cloned();
    if let Some(name) = last {
        if TAURI_IDENTIFIERS.contains(&name.as_str()) {
            return Err(format!(
                "Refusing to use {}: it is a Tauri DBX data directory. Choose another path for {DATA_DIR_ENV}.",
                dir.display()
            ));
        }
    }
    Ok(dir)
}

pub fn tauri_lite_data_dir(platform_data_dir: &Path) -> PathBuf {
    platform_data_dir.join(TAURI_IDENTIFIERS[0])
}

pub fn tauri_lite_webkit_root(home: &Path) -> PathBuf {
    home.join("Library/WebKit").join(TAURI_IDENTIFIERS[0]).join("WebsiteData")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_data_dir_uses_dev_identifier() {
        assert_eq!(resolve_data_dir(None, Some("/x".into())), Ok(PathBuf::from("/x/com.dbx.lite.gpui-dev")));
    }

    #[test]
    fn env_override_wins() {
        assert_eq!(resolve_data_dir(Some("/tmp/a".into()), Some("/x".into())), Ok(PathBuf::from("/tmp/a")));
    }

    #[test]
    fn refuses_tauri_data_dirs() {
        for value in [
            "/x/com.dbx.lite",
            "/x/com.dbx.app",
            "/x/com.dbx.lite/",
            "/x/./com.dbx.app//",
            "/x/com.dbx.lite/sub/..",
            "/x/y/../com.dbx.app",
        ] {
            let error = resolve_data_dir(Some(value.into()), None).expect_err(value);
            assert!(error.contains("Tauri"), "{error}");
        }
    }

    #[test]
    fn refusal_does_not_create_the_dir() {
        let root = tempfile::tempdir().unwrap();
        let target = root.path().join("com.dbx.lite");
        assert!(resolve_data_dir(Some(target.clone().into_os_string()), None).is_err());
        assert!(!target.exists());
    }

    #[test]
    fn tauri_helpers() {
        assert_eq!(tauri_lite_data_dir(Path::new("/d")), PathBuf::from("/d/com.dbx.lite"));
        assert_eq!(
            tauri_lite_webkit_root(Path::new("/h")),
            PathBuf::from("/h/Library/WebKit/com.dbx.lite/WebsiteData")
        );
    }

    #[test]
    fn version_matches_tauri() {
        let manifest = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/../../src-tauri/Cargo.toml"))
            .expect("read src-tauri/Cargo.toml");
        let version = manifest
            .lines()
            .find_map(|line| line.strip_prefix("version = \"")?.strip_suffix('"'))
            .expect("version line");
        assert_eq!(APP_VERSION, version);
    }
}
