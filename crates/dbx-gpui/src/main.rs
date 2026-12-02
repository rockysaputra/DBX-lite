//! DBX Lite (GPUI): boot order paths → services → settings → editor settings
//! → i18n → fonts → window, with the Tauri `lite` window settings
//! (`src-tauri/tauri.lite.conf.json`).
//!
//! A normal launch opens the workspace over the app data dir. With
//! `DBX_GPUI_FIXTURE=1` or a memory scenario (`DBX_GPUI_SCENARIO`) the
//! workspace also opens the fixture query surface over a fresh temp SQLite DB.

use std::sync::{Arc, Mutex};
use std::{cell::RefCell, rc::Rc};

use dbx_gpui::app_paths::{AppPaths, DATA_DIR_ENV};
use dbx_gpui::assets::Assets;
use dbx_gpui::i18n::{detect_locale, I18n, Locale};
use dbx_gpui::query::{fixture, fixture_requested};
use dbx_gpui::scenario::{self, Plan, Recorder, Scenario};
use dbx_gpui::secrets::SecretStore;
use dbx_gpui::settings::editor::EditorSettingsView;
use dbx_gpui::settings::keys::LOCALE;
use dbx_gpui::settings::SettingsStore;
use dbx_gpui::workspace::metrics::{TRAFFIC_LIGHT_BASE_Y, TRAFFIC_LIGHT_X, WINDOW_MIN};
use dbx_gpui::workspace::Workspace;
use gpui_kit::{point, prelude::*, px, size, App, Bounds, TitlebarOptions, WindowBounds, WindowOptions};

fn window_options(cx: &App) -> WindowOptions {
    WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(Bounds::centered(None, size(px(1280.), px(800.)), cx))),
        window_min_size: Some(size(px(WINDOW_MIN.0), px(WINDOW_MIN.1))),
        // Transparent title bar hides the title on macOS (overlay title bar style).
        titlebar: Some(TitlebarOptions {
            title: Some("DBX Lite".into()),
            appears_transparent: true,
            // Tauri's opening position; the toolbar then centres the buttons on
            // the "New Connection" label (`Workspace::sync_traffic_lights`).
            traffic_light_position: Some(point(px(TRAFFIC_LIGHT_X), px(TRAFFIC_LIGHT_BASE_Y))),
        }),
        ..Default::default()
    }
}

/// App data dir of a fixture/scenario run, inside its temp `FixtureRoot`.
/// Not `data`: that is the fixture `CoreSession`'s own data dir
/// (`fixture::open_fixture_session`), and two `Storage`s should not share one `dbx.db`.
const FIXTURE_APP_DATA: &str = "app-data";

fn startup_error(error: impl std::fmt::Display) -> ! {
    eprintln!("DBX_GPUI startup-error {error}");
    std::process::exit(1);
}

/// The app's secret store: the Keychain vault of `APP_IDENTIFIER`. The only
/// place that names the Keychain; it reads nothing until first used.
#[cfg(target_os = "macos")]
fn app_secrets() -> Arc<Mutex<dyn SecretStore>> {
    Arc::new(Mutex::new(dbx_gpui::secrets::KeychainSecretStore::new(dbx_gpui::app_paths::APP_IDENTIFIER)))
}

/// No Keychain off macOS: secrets last for the session only.
#[cfg(not(target_os = "macos"))]
fn app_secrets() -> Arc<Mutex<dyn SecretStore>> {
    Arc::new(Mutex::new(dbx_gpui::secrets::MemorySecretStore::default()))
}

/// Removes the per-process fixture dir (idempotent).
fn remove_fixture(root: &RefCell<Option<fixture::FixtureRoot>>) {
    drop(root.borrow_mut().take());
}

fn main() {
    // A fixture or scenario run is isolated: its own temp root, and, unless
    // DBX_GPUI_DATA_DIR says otherwise, its app data dir inside that root, so
    // nothing touches the real dev data dir.
    let scenario = Scenario::from_env();
    let fixture_mode = scenario.is_some() || fixture_requested();
    let root = if fixture_mode {
        match fixture::FixtureRoot::create() {
            Ok(root) => Some(root),
            Err(error) => startup_error(error),
        }
    } else {
        None
    };

    // 1-5: blocking setup, before the app (and outside any tokio runtime).
    let paths = match &root {
        Some(root) if std::env::var_os(DATA_DIR_ENV).is_none() => AppPaths::at(root.path().join(FIXTURE_APP_DATA)),
        _ => AppPaths::resolve().unwrap_or_else(|error| startup_error(error)),
    };
    eprintln!("DBX_GPUI data-dir {}", paths.data_dir.display());
    // A normal launch keeps secrets in the Keychain (read once, when the
    // workspace loads the saved connections, off the UI thread); a fixture or
    // scenario run never touches it.
    let services = if fixture_mode {
        dbx_gpui::services::open(paths)
    } else {
        dbx_gpui::services::open_with_secrets(paths, app_secrets())
    }
    .unwrap_or_else(|error| startup_error(error));
    let runtime = dbx_gpui::services::runtime().unwrap_or_else(|error| startup_error(error));
    let settings = SettingsStore::open(services.storage.clone(), runtime).unwrap_or_else(|error| startup_error(error));
    let editor_settings = EditorSettingsView::load(&services.storage, runtime);
    let locale = settings.get(LOCALE).as_deref().and_then(Locale::from_code).unwrap_or_else(|| {
        let languages: Vec<String> = sys_locale::get_locales().collect();
        detect_locale(&languages)
    });
    eprintln!("DBX_GPUI locale={}", locale.code());

    let root = Rc::new(RefCell::new(root));
    let run_root = root.clone();
    let globals = RefCell::new(Some((services, settings, editor_settings)));

    let application = gpui_kit::application().with_assets(Assets);
    // Dock click / relaunch shows a window hidden by Close Window (Tauri `RunEvent::Reopen`).
    application.on_reopen(dbx_gpui::workspace::app_menu::reopen);
    application.run(move |cx: &mut App| {
        // `cx.quit()` ends in `NSApp terminate:`, which exits the process without
        // returning from `run`, so cleanup lives in the quit observers.
        let quit_root = run_root.clone();
        cx.on_app_quit(move |cx| {
            remove_fixture(&quit_root);
            if let Err(error) = cx.global::<SettingsStore>().flush() {
                eprintln!("DBX_GPUI settings-flush-error {error}");
            }
            async {}
        })
        .detach();

        gpui_kit::init(cx);
        // After gpui_kit::init: cmd-enter must outrank Input's newline binding.
        dbx_gpui::editor::init(cx);
        let (services, settings, editor_settings) = globals.borrow_mut().take().expect("globals installed once");
        cx.set_global(services);
        // The result runtime cache: off under a memory scenario, on otherwise (plan Ruling R11).
        cx.set_global(scenario::result_cache_policy(scenario));
        // The read-only unlock windows of query runs (`readOnlyUnlockStore`), over dbx-core's gate.
        dbx_gpui::query::guards::ReadOnlyUnlocks::install(cx);
        // The background-task tracker (`useExportTracker`) the exports register with.
        dbx_gpui::tasks::install(cx);
        // The Data Transfer dialog's saved-task library (`useTransferTaskStore`), over the app storage.
        let transfer_services = cx.global::<dbx_gpui::services::Services>().clone();
        dbx_gpui::data_transfer::library_store::TransferTaskStore::install(
            std::rc::Rc::new(dbx_gpui::data_transfer::library_store::AppLibraryStorage(transfer_services)),
            cx,
        );
        // The structure editor's in-memory metadata facet cache (plan P3.3 R5), budget from the
        // desktop settings.
        dbx_gpui::structure::metadata::install_facet_cache(cx);
        // The object DDL cache (plan P3.5 R2): memory plus the persisted snapshot.
        let ddl_services = cx.global::<dbx_gpui::services::Services>().clone();
        dbx_gpui::ddl::install(&ddl_services, cx);
        cx.set_global(settings);
        cx.set_global(editor_settings);
        cx.set_global(I18n::new(locale));
        dbx_gpui::workspace::init(cx);
        // Password prompt and SSH prompt gateways, before any connect can run.
        dbx_gpui::connection_dialog::init(cx);
        // Edit with a visible-database filter preloads the names over a draft connect (Vue does).
        cx.set_global(dbx_gpui::connection_dialog::visible_databases::AllowVisiblePreconnect);
        // The SSH host suggestions read the user's `~/.ssh/config` (tests never set this).
        cx.set_global(dbx_gpui::connections::ssh_hosts::ReadUserSshConfig);
        // 6: fonts.
        match dbx_gpui::theme::load_fonts(cx) {
            Ok(family) => eprintln!("DBX_GPUI font={family}"),
            Err(error) => eprintln!("DBX_GPUI font-fallback {error}"),
        }

        let session = run_root.borrow().as_ref().map(|root| {
            eprintln!("DBX_GPUI fixture-dir {}", root.path().display());
            let session = fixture::open_fixture_session(root);
            if let Err(error) = &session {
                eprintln!("DBX_GPUI session-error {error}");
            }
            session
        });

        // 7: the window. open_window wraps the workspace in gpui-kit's Root (Input requires it).
        let opened = gpui_kit::open_window(window_options(cx), cx, |window, cx| {
            cx.new(|cx| match session {
                Some(Ok(session)) => {
                    let surface = fixture::open_fixture_surface(&session, scenario.is_none(), window, cx);
                    Workspace::with_query_surface(surface, window, cx)
                }
                // The session error was logged above; the workspace opens without the fixture tab.
                Some(Err(_)) | None => Workspace::new(window, cx),
            })
        });
        let (window, workspace) = match opened {
            Ok(opened) => opened,
            Err(error) => {
                eprintln!("DBX_GPUI window-error {error}");
                remove_fixture(&run_root);
                std::process::exit(1);
            }
        };
        eprintln!("DBX_GPUI window-open");
        cx.activate(true);

        if let Some(Scenario::FiveWideTabs) = scenario {
            let Some(surface) = workspace.read(cx).query_surface().cloned() else {
                eprintln!("DBX_GPUI scenario-error no query surface");
                cx.quit();
                return;
            };
            cx.spawn(async move |cx| {
                let mut recorder = Recorder::from_env();
                let result = scenario::five_wide_tabs(surface, window, Plan::FIVE_WIDE_TABS, &mut recorder, cx).await;
                match result {
                    Ok(()) => eprintln!("DBX_GPUI scenario-done"),
                    Err(error) => eprintln!("DBX_GPUI scenario-error {error}"),
                }
                cx.update(|cx| cx.quit());
            })
            .detach();
        }
    });
    // Reached only if `run` returns; the quit observer normally cleans up first.
    remove_fixture(&root);
}
