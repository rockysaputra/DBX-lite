//! Owner CLI: seed the GPUI data dir from the Tauri Lite build, read-only on
//! the Tauri stores. Run it with `--dry-run` first to see which localStorage
//! file it found and what it would import.

use std::path::PathBuf;
use std::process::ExitCode;

use dbx_gpui::app_paths::{
    resolve_data_dir, tauri_lite_data_dir, tauri_lite_webkit_root, AppPaths, APP_IDENTIFIER, DATA_DIR_ENV,
    TAURI_IDENTIFIERS,
};
use dbx_gpui::import::convert::{import_from_tauri, previous_import, ImportOptions, ImportSources};
use dbx_gpui::import::secrets::{MemorySecretSink, SecretSink};

/// The help text; `{APP}`, `{TAURI}` and `{ENV}` come from `app_paths`.
fn usage() -> String {
    USAGE_TEMPLATE
        .replace("{APP}", APP_IDENTIFIER)
        .replace("{TAURI}", TAURI_IDENTIFIERS[0])
        .replace("{ENV}", DATA_DIR_ENV)
}

const USAGE_TEMPLATE: &str = "\
Usage: cargo run -p dbx-gpui --bin dbx-gpui-import -- [OPTIONS]

Imports the Tauri DBX Lite state (dbx.db and WebKit localStorage) into the
DBX GPUI data dir. Quit DBX Lite (Tauri) and DBX GPUI first.

The Tauri stores are only read, never written: each is read together with
its -wal file in memory, so changes the Tauri app has not checkpointed are
imported too, and nothing is written to disk (no temp copy). Saved passwords, tokens and API
keys are moved to the macOS Keychain (service {APP}); the
imported dbx.db holds no secrets.

A real run overwrites the GPUI ui: settings (theme, panel sizes, ...) with the
Tauri values, including settings changed in GPUI since the last import.

Options:
  --webkit-root DIR      WebKit website-data dir
                         (default: ~/Library/WebKit/{TAURI}/WebsiteData)
  --local-storage FILE   read this localStorage database instead of the located one
  --tauri-data-dir DIR   Tauri data dir holding dbx.db
                         (default: <platform data dir>/{TAURI})
  --target-data-dir DIR  GPUI data dir to seed
                         (default: ${ENV} or <platform data dir>/{APP})
  --dry-run              print what would be imported (secret counts only); write
                         nothing and never touch the Keychain
  --reseed               move the target dbx.db* aside and seed it again; the old
                         files stay as dbx.db*.bak-<unix ms> (delete them yourself)
  --yes                  proceed although a previous import exists
  -h, --help             print this help
";

struct Args {
    webkit_root: Option<PathBuf>,
    local_storage: Option<PathBuf>,
    tauri_data_dir: Option<PathBuf>,
    target_data_dir: Option<PathBuf>,
    options: ImportOptions,
    yes: bool,
    help: bool,
}

fn parse(mut args: impl Iterator<Item = String>) -> Result<Args, String> {
    let mut parsed = Args {
        webkit_root: None,
        local_storage: None,
        tauri_data_dir: None,
        target_data_dir: None,
        options: ImportOptions::default(),
        yes: false,
        help: false,
    };
    while let Some(arg) = args.next() {
        let mut value = |name: &str| args.next().map(PathBuf::from).ok_or_else(|| format!("{name} needs a value"));
        match arg.as_str() {
            "--webkit-root" => parsed.webkit_root = Some(value("--webkit-root")?),
            "--local-storage" => parsed.local_storage = Some(value("--local-storage")?),
            "--tauri-data-dir" => parsed.tauri_data_dir = Some(value("--tauri-data-dir")?),
            "--target-data-dir" => parsed.target_data_dir = Some(value("--target-data-dir")?),
            "--dry-run" => parsed.options.dry_run = true,
            "--reseed" => parsed.options.reseed = true,
            "--yes" => parsed.yes = true,
            "-h" | "--help" => parsed.help = true,
            other => return Err(format!("unknown argument: {other}")),
        }
    }
    Ok(parsed)
}

/// `YYYY-MM-DD HH:MM:SS UTC` for unix milliseconds (civil-from-days).
fn utc(ms: u64) -> String {
    let secs = ms / 1000;
    let (days, rem) = ((secs / 86_400) as i64, secs % 86_400);
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    format!("{year:04}-{month:02}-{day:02} {:02}:{:02}:{:02} UTC", rem / 3600, rem % 3600 / 60, rem % 60)
}

#[cfg(target_os = "macos")]
fn keychain() -> Result<Box<dyn SecretSink>, String> {
    Ok(Box::new(dbx_gpui::import::secrets::KeychainSecretSink::new(APP_IDENTIFIER)))
}

#[cfg(not(target_os = "macos"))]
fn keychain() -> Result<Box<dyn SecretSink>, String> {
    Err("Moving secrets needs the macOS Keychain; only --dry-run is available on this platform.".into())
}

fn run(args: Args) -> Result<(), String> {
    let webkit_website_data = match args.webkit_root {
        Some(dir) => dir,
        None => tauri_lite_webkit_root(&dirs::home_dir().ok_or("Cannot determine the home directory")?),
    };
    let tauri_data_dir = match args.tauri_data_dir {
        Some(dir) => dir,
        None => tauri_lite_data_dir(&dirs::data_dir().ok_or("Cannot determine the platform data directory")?),
    };
    let target = match args.target_data_dir {
        Some(dir) => AppPaths::at(resolve_data_dir(Some(dir.into_os_string()), None)?),
        None => AppPaths::resolve()?,
    };
    let sources = ImportSources { webkit_website_data, local_storage_override: args.local_storage, tauri_data_dir };

    println!("Quit DBX Lite (Tauri) and DBX GPUI before importing.");
    if args.options.dry_run {
        println!("DRY RUN: nothing is written and the Keychain is not touched; outcomes are what a real run would do.");
    }
    println!("WebKit root:      {}", sources.webkit_website_data.display());
    if let Some(file) = &sources.local_storage_override {
        println!("localStorage:     {} (override)", file.display());
    }
    println!("Tauri data dir:   {}", sources.tauri_data_dir.display());
    println!("Target data dir:  {}", target.data_dir.display());
    println!("Keychain service: {APP_IDENTIFIER}");

    if let Some(record) = previous_import(&target)? {
        let when = record["importedAt"].as_u64().map_or_else(|| "unknown time".to_string(), utc);
        println!("Previous import:  {when}");
        if !args.options.dry_run && !args.yes {
            return Err("A previous import exists; a new run overwrites the ui: settings changed in GPUI since then. \
                        Re-run with --yes to proceed."
                .into());
        }
    }
    println!();

    let mut sink: Box<dyn SecretSink> =
        if args.options.dry_run { Box::new(MemorySecretSink::default()) } else { keychain()? };
    let report = import_from_tauri(&sources, &target, &args.options, sink.as_mut())?;
    print!("{report}");
    Ok(())
}

fn main() -> ExitCode {
    let args = match parse(std::env::args().skip(1)) {
        Ok(args) => args,
        Err(error) => {
            eprintln!("{error}\n\n{}", usage());
            return ExitCode::from(2);
        }
    };
    if args.help {
        print!("{}", usage());
        return ExitCode::SUCCESS;
    }
    match run(args) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("dbx-gpui-import: {error}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{usage, utc, APP_IDENTIFIER};

    #[test]
    fn usage_names_the_app_identity() {
        let text = usage();
        assert!(text.contains(&format!("service {APP_IDENTIFIER}")), "{text}");
        assert!(!text.contains('{'), "{text}");
    }

    #[test]
    fn formats_utc() {
        assert_eq!(utc(0), "1970-01-01 00:00:00 UTC");
        assert_eq!(utc(1_793_923_200_000), "2026-11-06 00:00:00 UTC");
    }
}
