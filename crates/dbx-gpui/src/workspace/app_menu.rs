//! The native app menu (macOS menu bar). Mirrors Tauri's `build_app_menu`
//! (`src-tauri/src/lib.rs:205-279`): the same submenus, items, order,
//! separators and shortcuts. Only "Copy Support Info" and "Quit DBX Lite"
//! follow the app locale (`dbx_app::locale_labels`, the tables Tauri uses);
//! every other label is muda's English text, as in Tauri.
//!
//! Behavior: About opens the standard panel with Tauri's metadata; Copy
//! Support Info writes `format_support_info_for_clipboard`; Hide, Hide Others,
//! Minimize, Zoom and the Edit items do what muda's predefined items do; the
//! View item is AppKit's own `toggleFullScreen:` item. Close Window follows
//! `quit_on_close` like Tauri's `request_app_close("settings")` +
//! `complete_app_close`. Quit and Close Window go through `app_close.rs`
//! (unsaved tabs, the drafts rule, the open-tabs write); the first-time
//! close-action and AI-runs prompts are not built yet. See
//! `docs/gpui/parity-gaps.md`.

use std::time::Duration;

use dbx_app::locale_labels::{app_menu_copy_support_info_label, app_menu_quit_label};
use dbx_app::support_info::{format_support_info_for_clipboard, format_support_info_for_native_about};
use gpui_kit::component::input::{Copy, Cut, Paste, Redo, SelectAll, Undo};
use gpui_kit::{actions, App, ClipboardItem, Global, KeyBinding, Menu, MenuItem, OsAction, SystemMenuType, Window};

use crate::app_paths::APP_VERSION;
use crate::i18n::{I18n, Locale};
use crate::platform;
use crate::services::{self, Services};
use crate::settings::keys::LOCALE;
use crate::settings::SettingsStore;

/// `productName` of `src-tauri/tauri.lite.conf.json` (Tauri's `package_info().name`).
pub const APP_NAME: &str = "DBX Lite";

/// Position of View > Enter Full Screen in [`app_menus`].
const FULLSCREEN_ITEM: (usize, usize) = (3, 0);
/// Position of the Window menu in [`app_menus`].
const WINDOW_MENU: usize = 4;

actions!(dbx_app, [About, CopySupportInfo, Hide, HideOthers, Quit, CloseWindow, Minimize, Zoom, ToggleFullScreen]);

/// `build_app_menu` (`src-tauri/src/lib.rs:205-279`). Item texts are muda
/// 0.19.3's macOS texts with mnemonics stripped; the Fullscreen item is
/// titled by AppKit ("Enter Full Screen" / "Exit Full Screen").
pub fn app_menus(locale: Locale) -> Vec<Menu> {
    let code = locale.code();
    vec![
        Menu::new(APP_NAME).items([
            MenuItem::action(format!("About {APP_NAME}"), About),
            MenuItem::action(app_menu_copy_support_info_label(code), CopySupportInfo),
            MenuItem::separator(),
            MenuItem::os_submenu("Services", SystemMenuType::Services),
            MenuItem::separator(),
            MenuItem::action(format!("Hide {APP_NAME}"), Hide),
            MenuItem::action("Hide Others", HideOthers),
            MenuItem::separator(),
            MenuItem::action(app_menu_quit_label(code, APP_NAME), Quit),
        ]),
        Menu::new("File").items([MenuItem::action("Close Window", CloseWindow)]),
        Menu::new("Edit").items([
            MenuItem::os_action("Undo", Undo, OsAction::Undo),
            MenuItem::os_action("Redo", Redo, OsAction::Redo),
            MenuItem::separator(),
            MenuItem::os_action("Cut", Cut, OsAction::Cut),
            MenuItem::os_action("Copy", Copy, OsAction::Copy),
            MenuItem::os_action("Paste", Paste, OsAction::Paste),
            MenuItem::os_action("Select All", SelectAll, OsAction::SelectAll),
        ]),
        Menu::new("View").items([MenuItem::action("Enter Full Screen", ToggleFullScreen)]),
        Menu::new("Window").items([
            MenuItem::action("Minimize", Minimize),
            MenuItem::action("Zoom", Zoom),
            MenuItem::separator(),
            MenuItem::action("Close Window", CloseWindow),
        ]),
        Menu::new("Help"),
    ]
}

/// Submenu titles with their item labels; separators are `"-"`.
pub fn menu_outline(locale: Locale) -> Vec<(String, Vec<String>)> {
    app_menus(locale)
        .into_iter()
        .map(|menu| {
            let items = menu
                .items
                .iter()
                .map(|item| match item {
                    MenuItem::Separator => "-".to_string(),
                    MenuItem::Submenu(submenu) => submenu.name.to_string(),
                    MenuItem::SystemMenu(os_menu) => os_menu.name.to_string(),
                    MenuItem::Action { name, .. } => name.to_string(),
                })
                .collect();
            (menu.name.to_string(), items)
        })
        .collect()
}

/// muda's macOS accelerators (`items/predefined.rs`) and Tauri's `Cmd+Q`.
/// GPUI shows a menu item's shortcut from the keymap, so these also label the
/// menu. The Edit items take gpui-component's `Input` bindings (the same keys).
fn key_bindings() -> Vec<KeyBinding> {
    vec![
        KeyBinding::new("cmd-h", Hide, None),
        KeyBinding::new("alt-cmd-h", HideOthers, None),
        KeyBinding::new("cmd-q", Quit, None),
        KeyBinding::new("cmd-w", CloseWindow, None),
        KeyBinding::new("ctrl-cmd-f", ToggleFullScreen, None),
        KeyBinding::new("cmd-m", Minimize, None),
    ]
}

fn with_active_window(cx: &mut App, f: impl FnOnce(&mut Window)) {
    if let Some(handle) = cx.active_window() {
        handle.update(cx, |_, window, _| f(window)).ok();
    }
}

/// The locale the menu bar was last built for.
struct MenuLocale(Locale);

impl Global for MenuLocale {}

/// The committed locale (`dbx-locale`, which Vue persists in `setLocale`
/// right before `set_app_locale`).
fn persisted_locale(cx: &App) -> Option<Locale> {
    cx.try_global::<SettingsStore>().and_then(|store| store.get(LOCALE)).as_deref().and_then(Locale::from_code)
}

/// Tauri's `current_app_locale` at startup: the persisted locale, else the one
/// the app started with (`loadSavedLocale` syncs `initialLocale`).
fn menu_locale(cx: &App) -> Locale {
    persisted_locale(cx).or_else(|| cx.try_global::<I18n>().map(I18n::locale)).unwrap_or(Locale::DEFAULT)
}

/// Sets the menu bar for `locale` (Tauri rebuilds it in `set_app_locale`).
/// Settings calls it when a locale is committed; previews never do.
pub fn rebuild(locale: Locale, cx: &mut App) {
    if !cfg!(target_os = "macos") {
        return;
    }
    cx.set_global(MenuLocale(locale));
    cx.set_menus(app_menus(locale));
    native_fixups();
}

#[cfg(test)]
thread_local! {
    /// How often [`native_fixups`] ran on this thread (tests cannot reach AppKit).
    static NATIVE_FIXUPS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// What `muda` sets up natively and GPUI does not (or does differently),
/// re-applied after every `set_menus`.
fn native_fixups() {
    platform::use_native_fullscreen_item(FULLSCREEN_ITEM.0, FULLSCREEN_ITEM.1);
    platform::clear_windows_menu(WINDOW_MENU);
    #[cfg(test)]
    NATIVE_FIXUPS.with(|count| count.set(count.get() + 1));
}

/// `useCloseActionPrompt.actionForRequest("settings")`: what Close Window
/// (`performClose:` → `request_app_close("settings")`) does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CloseAction {
    Quit,
    Hide,
}

/// `desktopSettings.quit_on_close ? "quit" : "hide"`, read from storage
/// (`load_desktop_settings`, the store Vue's `desktopSettings` mirrors).
pub fn close_action(cx: &App) -> CloseAction {
    let quit_on_close = cx
        .try_global::<Services>()
        .and_then(|services| {
            let runtime = services::runtime().ok()?;
            runtime
                .block_on(services.storage.load_desktop_settings())
                .map_err(|error| eprintln!("DBX_GPUI desktop-settings-error {error}"))
                .ok()
        })
        .is_some_and(|settings| settings.quit_on_close);
    if quit_on_close {
        CloseAction::Quit
    } else {
        CloseAction::Hide
    }
}

/// The window's close button takes the same path as Close Window (Tauri's
/// `CloseRequested` handler calls `request_app_close("settings")` on macOS):
/// the window is never destroyed by it. Deferred so the window is not
/// mid-update when the close is carried out.
pub fn route_close_button(window: &Window, cx: &App) {
    if !cfg!(target_os = "macos") {
        return;
    }
    window.on_window_should_close(cx, |_, cx| {
        cx.defer(|cx| super::app_close::request_close(close_action(cx), cx));
        false
    });
}

/// `RunEvent::Reopen` → `show_main_window`: brings back a window hidden by
/// Close Window (activating a visible one is what a Dock click does anyway).
pub fn reopen(cx: &mut App) {
    for handle in cx.windows() {
        handle.update(cx, |_, window, _| window.activate_window()).ok();
    }
    refresh_connections(cx);
}

/// How many times `reopen` asked dbx-core to health-check the open connections.
pub static REOPEN_REFRESHES: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

/// `src-tauri/src/lib.rs:2544-2558`: after a Dock reopen, `state.refresh_connections()` runs on the
/// runtime (it drops pools that went stale while the app was hidden).
fn refresh_connections(cx: &App) {
    REOPEN_REFRESHES.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    let Some(state) = cx.try_global::<crate::services::Services>().map(|services| services.state.clone()) else {
        return;
    };
    if let Ok(runtime) = crate::services::runtime() {
        runtime.spawn(async move { state.refresh_connections().await });
    }
}

/// `complete_app_close(action)`.
pub(super) fn complete_close(action: CloseAction, cx: &mut App) {
    match action {
        CloseAction::Quit => cx.quit(),
        CloseAction::Hide => hide_for_close(cx),
    }
}

/// `hide_main_window_for_close`: hides the window; from full screen it first
/// leaves full screen (polling every 50 ms, up to 40 times, then 600 ms for
/// the animation) and then hides the window and the app.
fn hide_for_close(cx: &mut App) {
    let Some(handle) = cx.active_window() else {
        platform::hide_key_window();
        return;
    };
    let fullscreen = handle.update(cx, |_, window, _| window.is_fullscreen()).unwrap_or(false);
    if !fullscreen {
        platform::hide_key_window();
        return;
    }
    handle.update(cx, |_, window, _| window.toggle_fullscreen()).ok();
    cx.spawn(async move |cx| {
        let executor = cx.background_executor().clone();
        for _ in 0..40 {
            executor.timer(Duration::from_millis(50)).await;
            let still = cx.update(|cx| handle.update(cx, |_, window, _| window.is_fullscreen()).unwrap_or(false));
            if !still {
                executor.timer(Duration::from_millis(600)).await;
                break;
            }
        }
        cx.update(|cx| {
            platform::hide_key_window();
            cx.hide();
        });
    })
    .detach();
}

/// Follows a committed locale change; transient previews (`previewLocale`,
/// which neither persist nor sync to the backend) never reach the menu.
fn sync_locale(cx: &mut App) {
    let Some(locale) = persisted_locale(cx) else {
        return;
    };
    if cx.try_global::<MenuLocale>().is_none_or(|built| built.0 != locale) {
        rebuild(locale, cx);
    }
}

/// Registers the menu's actions and key bindings and sets the menu bar,
/// rebuilt when the persisted locale changes. Tauri builds this menu on
/// macOS only.
pub fn init(cx: &mut App) {
    if !cfg!(target_os = "macos") {
        return;
    }
    cx.on_action(|_: &About, _| {
        platform::show_about_panel(APP_NAME, APP_VERSION, &format_support_info_for_native_about(APP_VERSION));
    });
    cx.on_action(|_: &CopySupportInfo, cx| {
        cx.write_to_clipboard(ClipboardItem::new_string(format_support_info_for_clipboard(APP_VERSION)));
    });
    cx.on_action(|_: &Hide, cx| cx.hide());
    cx.on_action(|_: &HideOthers, cx| cx.hide_other_apps());
    cx.on_action(|_: &Quit, cx| super::app_close::request_close(CloseAction::Quit, cx));
    cx.on_action(|_: &CloseWindow, cx| super::app_close::request_close(close_action(cx), cx));
    cx.on_action(|_: &Minimize, cx| with_active_window(cx, |window| window.minimize_window()));
    cx.on_action(|_: &Zoom, cx| with_active_window(cx, |window| window.zoom_window()));
    cx.on_action(|_: &ToggleFullScreen, cx| with_active_window(cx, |window| window.toggle_fullscreen()));
    cx.bind_keys(key_bindings());
    rebuild(menu_locale(cx), cx);
    cx.observe_global::<SettingsStore>(sync_locale).detach();
}

#[cfg(test)]
mod tests {
    use gpui_kit::{KeyBinding, TestAppContext};

    use super::*;

    const CRATE: &str = env!("CARGO_MANIFEST_DIR");

    fn outline(menus: &[(&str, &[&str])]) -> Vec<(String, Vec<String>)> {
        menus
            .iter()
            .map(|(name, items)| (name.to_string(), items.iter().map(|item| item.to_string()).collect()))
            .collect()
    }

    /// `src-tauri/src/lib.rs:205-279` (`build_app_menu`) with muda 0.19.3's
    /// macOS item texts: `About {app}` / `Hide {app}` (platform_impl/macos),
    /// `Services`, `Hide Others`, `C&lose Window`, `Undo`, `Redo`, `Cu&t`,
    /// `&Copy`, `&Paste`, `Select &All`, `&Minimize`, `Zoom` (mnemonics stripped);
    /// the Fullscreen item (`toggleFullScreen:`) is shown by AppKit as
    /// "Enter Full Screen".
    #[test]
    fn app_menu_matches_tauri() {
        let expected = outline(&[
            (
                "DBX Lite",
                &[
                    "About DBX Lite",
                    "Copy Support Info",
                    "-",
                    "Services",
                    "-",
                    "Hide DBX Lite",
                    "Hide Others",
                    "-",
                    "Quit DBX Lite",
                ],
            ),
            ("File", &["Close Window"]),
            ("Edit", &["Undo", "Redo", "-", "Cut", "Copy", "Paste", "Select All"]),
            ("View", &["Enter Full Screen"]),
            ("Window", &["Minimize", "Zoom", "-", "Close Window"]),
            ("Help", &[]),
        ]);
        assert_eq!(menu_outline(Locale::En), expected);
    }

    #[test]
    fn app_menu_localizes_like_tauri() {
        let ja = menu_outline(Locale::Ja);
        assert!(ja[0].1.contains(&"サポート情報をコピー".to_string()));
        assert!(ja[0].1.contains(&"DBX Liteを終了".to_string()));
    }

    /// `app_menu_copy_support_info_label` / `app_menu_quit_label` per locale
    /// (`crates/dbx-app/src/locale_labels.rs`, moved byte-identical from
    /// `src-tauri/src/lib.rs`). Every other label stays English, as in Tauri.
    #[test]
    fn app_menu_labels_in_all_locales() {
        let table = [
            (Locale::Az, "Dəstək məlumatlarını kopyala", "DBX Lite-dən çıx"),
            (Locale::En, "Copy Support Info", "Quit DBX Lite"),
            (Locale::Es, "Copiar información", "Salir de DBX Lite"),
            (Locale::It, "Copia informazioni", "Esci da DBX Lite"),
            (Locale::Ja, "サポート情報をコピー", "DBX Liteを終了"),
            (Locale::Ko, "지원 정보 복사", "DBX Lite 종료"),
            (Locale::PtBr, "Copiar informações", "Sair do DBX Lite"),
            (Locale::Tr, "Destek bilgilerini kopyala", "DBX Lite Uygulamasından Çık"),
            (Locale::ZhCn, "复制支持信息", "退出 DBX Lite"),
            (Locale::ZhTw, "複製支援資訊", "退出 DBX Lite"),
        ];
        assert_eq!(table.len(), Locale::ALL.len());
        let english = menu_outline(Locale::En);
        for (locale, copy, quit) in table {
            let mut expected = english.clone();
            expected[0].1[1] = copy.to_string();
            expected[0].1[8] = quit.to_string();
            assert_eq!(menu_outline(locale), expected, "{locale:?}");
        }
    }

    /// A menu item as compared with the Tauri source: label, shortcut (GPUI
    /// keystroke), enabled.
    type SourceItem = (String, Option<String>, bool);

    /// The arguments of the call whose `(` is at the start of `text`, split at
    /// top-level commas, and the text after the closing `)`.
    fn call_args(text: &str) -> (Vec<String>, &str) {
        assert!(text.starts_with('('), "expected a call: {}", &text[..text.len().min(40)]);
        let (mut depth, mut args, mut current) = (0usize, Vec::new(), String::new());
        for (at, c) in text.char_indices() {
            match c {
                '(' | '[' | '{' => {
                    depth += 1;
                    if depth == 1 {
                        continue;
                    }
                }
                ')' | ']' | '}' => {
                    depth -= 1;
                    if depth == 0 {
                        if !current.trim().is_empty() {
                            args.push(current.trim().to_string());
                        }
                        return (args, &text[at + 1..]);
                    }
                }
                ',' if depth == 1 => {
                    args.push(current.trim().to_string());
                    current.clear();
                    continue;
                }
                _ => {}
            }
            current.push(c);
        }
        panic!("unclosed call");
    }

    /// `Some("Cmd+Q")` → `cmd-q`; `None` / `None::<&str>` → `None`.
    fn source_accelerator(arg: &str) -> Option<String> {
        let text = arg.strip_prefix("Some(\"")?.strip_suffix("\")")?;
        Some(text.to_lowercase().replace('+', "-"))
    }

    /// muda 0.19.3 macOS item texts (`About {app}` / `Hide {app}` from
    /// platform_impl/macos, mnemonics stripped; the Fullscreen item is shown
    /// by AppKit as "Enter Full Screen") and accelerators
    /// (`items/predefined.rs`), in GPUI keystroke spelling.
    fn muda_predefined(kind: &str) -> (&'static str, Option<&'static str>) {
        match kind {
            "about" => ("About DBX Lite", None),
            "separator" => ("-", None),
            "services" => ("Services", None),
            "hide" => ("Hide DBX Lite", Some("cmd-h")),
            "hide_others" => ("Hide Others", Some("alt-cmd-h")),
            "close_window" => ("Close Window", Some("cmd-w")),
            "undo" => ("Undo", Some("cmd-z")),
            "redo" => ("Redo", Some("cmd-shift-z")),
            "cut" => ("Cut", Some("cmd-x")),
            "copy" => ("Copy", Some("cmd-c")),
            "paste" => ("Paste", Some("cmd-v")),
            "select_all" => ("Select All", Some("cmd-a")),
            "fullscreen" => ("Enter Full Screen", Some("ctrl-cmd-f")),
            "minimize" => ("Minimize", Some("cmd-m")),
            "maximize" => ("Zoom", None),
            other => panic!("PredefinedMenuItem::{other} is not mapped; port it to app_menus"),
        }
    }

    /// `build_app_menu` read from the Tauri source: every submenu (title,
    /// enabled) and item (label, accelerator, enabled). Predefined items take
    /// muda's text unless the source overrides it with `Some("text")`; custom
    /// `MenuItem::with_id` items take their label expression (mapped below),
    /// enabled flag and accelerator from their definition. Any other `&item`
    /// fails, so a new Tauri menu item cannot go unnoticed.
    fn tauri_source_menus() -> Vec<((String, bool), Vec<SourceItem>)> {
        source_menus(&tauri_lib_source())
    }

    fn tauri_lib_source() -> String {
        std::fs::read_to_string(format!("{CRATE}/../../src-tauri/src/lib.rs")).unwrap()
    }

    #[test]
    #[should_panic(expected = "unrecognised menu item &check_updates_item")]
    fn unknown_tauri_menu_item_fails_the_parity_check() {
        let source =
            tauri_lib_source().replacen("&quit_item,", "&quit_item,\n                    &check_updates_item,", 1);
        source_menus(&source);
    }

    #[test]
    fn tauri_text_override_and_accelerator_are_read() {
        let source = tauri_lib_source()
            .replacen(
                "PredefinedMenuItem::hide_others(app_handle, None)",
                "PredefinedMenuItem::hide_others(app_handle, Some(\"Hide Everything\"))",
                1,
            )
            .replacen("Some(\"Cmd+Q\")", "Some(\"Cmd+Shift+Q\")", 1);
        let menus = source_menus(&source);
        assert!(menus[0].1.contains(&("Hide Everything".to_string(), Some("alt-cmd-h".to_string()), true)));
        assert!(menus[0].1.contains(&("Quit DBX Lite".to_string(), Some("cmd-shift-q".to_string()), true)));
    }

    fn source_menus(source: &str) -> Vec<((String, bool), Vec<SourceItem>)> {
        let start = source.find("fn build_app_menu").expect("build_app_menu");
        let body = &source[start..];
        let body = &body[..body.find("\n}\n").expect("end of build_app_menu")];

        // `let name = MenuItem::with_id(app_handle, ID, label, enabled, accelerator)?;`
        let mut custom = std::collections::HashMap::new();
        let mut rest = body;
        while let Some(at) = rest.find("let ") {
            let after = &rest[at + 4..];
            let name = after[..after.find(char::is_whitespace).unwrap()].to_string();
            let Some(call) = after.find("MenuItem::with_id").filter(|&call| call < after.find(';').unwrap()) else {
                rest = after;
                continue;
            };
            let (args, tail) = call_args(&after[call + "MenuItem::with_id".len()..]);
            assert_eq!(args.len(), 5, "MenuItem::with_id arity for {name}");
            let label = match args[2].as_str() {
                "app_menu_copy_support_info_label(&current_app_locale(app_handle))" => "Copy Support Info",
                "app_menu_quit_label(&current_app_locale(app_handle), &app_name)" => "Quit DBX Lite",
                other => panic!("unmapped label expression for {name}: {other}"),
            };
            custom.insert(name, (label.to_string(), source_accelerator(&args[4]), args[3] == "true"));
            rest = tail;
        }

        let items_start = body.find("Menu::with_items(").expect("menu items") + "Menu::with_items".len();
        let (top, _) = call_args(&body[items_start..]);
        let list = top[1].trim_start_matches('&');
        let (submenus, _) = call_args(&format!("({})", &list[1..list.len() - 1]));
        submenus
            .iter()
            .map(|submenu| {
                let call = submenu.strip_prefix("&Submenu::with_items").expect("a submenu");
                let (args, _) = call_args(call.trim_end_matches('?'));
                let title = if args[1] == "app_name" { APP_NAME.to_string() } else { args[1].trim_matches('"').into() };
                let entries = args[3].trim_start_matches('&');
                let (entries, _) = call_args(&format!("({})", &entries[1..entries.len() - 1]));
                let items = entries
                    .iter()
                    .map(|entry| {
                        let entry = entry.trim_start_matches('&').trim_end_matches('?');
                        if let Some(predefined) = entry.strip_prefix("PredefinedMenuItem::") {
                            let paren = predefined.find('(').unwrap();
                            let (label, shortcut) = muda_predefined(&predefined[..paren]);
                            let (args, _) = call_args(&predefined[paren..]);
                            let label = match args.get(1).map(String::as_str) {
                                None | Some("None") => label.to_string(),
                                Some(text) => text
                                    .strip_prefix("Some(\"")
                                    .and_then(|t| t.strip_suffix("\")"))
                                    .expect("text override")
                                    .into(),
                            };
                            (label, shortcut.map(str::to_string), true)
                        } else {
                            custom.get(entry).cloned().unwrap_or_else(|| panic!("unrecognised menu item &{entry}"))
                        }
                    })
                    .collect();
                ((title, args[2] == "true"), items)
            })
            .collect()
    }

    /// `src-tauri/src/lib.rs` `build_app_menu`, item for item: labels,
    /// shortcuts (GPUI's from the keymap) and enabled states.
    #[gpui_kit::test]
    fn app_menu_follows_tauri_source(cx: &mut TestAppContext) {
        let expected = tauri_source_menus();
        cx.update(|cx| {
            gpui_kit::component::init(cx);
            init(cx);
            let actual: Vec<((String, bool), Vec<SourceItem>)> = app_menus(Locale::En)
                .iter()
                .map(|menu| {
                    let items = menu
                        .items
                        .iter()
                        .map(|item| match item {
                            MenuItem::Separator => ("-".to_string(), None, true),
                            MenuItem::SystemMenu(os_menu) => (os_menu.name.to_string(), None, true),
                            MenuItem::Submenu(submenu) => (submenu.name.to_string(), None, !submenu.disabled),
                            MenuItem::Action { name, action, disabled, .. } => {
                                (name.to_string(), keystroke(cx, action.as_ref()), !disabled)
                            }
                        })
                        .collect();
                    ((menu.name.to_string(), !menu.disabled), items)
                })
                .collect();
            assert_eq!(actual, expected);
        });
    }

    fn installed_first_menu(cx: &App) -> Vec<String> {
        let menus = cx.get_menus().expect("menus set");
        menus[0]
            .items
            .iter()
            .map(|item| match item {
                gpui_kit::OwnedMenuItem::Action { name, .. } => name.clone(),
                gpui_kit::OwnedMenuItem::SystemMenu(menu) => menu.name.to_string(),
                gpui_kit::OwnedMenuItem::Submenu(menu) => menu.name.to_string(),
                gpui_kit::OwnedMenuItem::Separator => "-".into(),
            })
            .collect()
    }

    /// Tauri rebuilds the menu when the frontend persists a locale
    /// (`set_app_locale`); the installed bar follows `dbx-locale`.
    #[gpui_kit::test]
    fn menus_follow_the_persisted_locale(cx: &mut TestAppContext) {
        use gpui_kit::BorrowAppContext as _;
        let dir = tempfile::tempdir().unwrap();
        let services = crate::services::open(crate::app_paths::AppPaths::at(dir.path().join("data"))).unwrap();
        let store = SettingsStore::open(services.storage.clone(), crate::services::runtime().unwrap()).unwrap();
        cx.update(|cx| {
            gpui_kit::component::init(cx);
            cx.set_global(store);
            cx.set_global(I18n::new(Locale::En));
            init(cx);
            assert_eq!(installed_first_menu(cx), menu_outline(Locale::En)[0].1);
            // A transient preview (`previewLocale`: no persistence, no backend sync).
            cx.update_global::<I18n, _>(|i18n, _| i18n.set_locale(Locale::Ko));
            // An unrelated settings write while previewing.
            cx.update_global::<SettingsStore, _>(|store, _| store.set(crate::settings::keys::SIDEBAR_OPEN, false));
        });
        cx.run_until_parked();
        cx.update(|cx| {
            assert_eq!(installed_first_menu(cx), menu_outline(Locale::En)[0].1, "a preview leaves the menu");
            cx.update_global::<SettingsStore, _>(|store, _| store.set(LOCALE, Some("ja".into())));
        });
        cx.run_until_parked();
        cx.update(|cx| assert_eq!(installed_first_menu(cx), menu_outline(Locale::Ja)[0].1));
        // Settings' commit path (`set_app_locale`) rebuilds directly.
        cx.update(|cx| {
            crate::workspace::settings_page::set_app_locale(Locale::ZhTw, cx);
            assert_eq!(installed_first_menu(cx), menu_outline(Locale::ZhTw)[0].1);
        });
    }

    fn fixups() -> usize {
        NATIVE_FIXUPS.with(std::cell::Cell::get)
    }

    /// Every menu install re-applies the native fix-ups (no `windowsMenu`,
    /// AppKit's own fullscreen item): the first install, a persisted locale
    /// change and Settings' commit path.
    #[gpui_kit::test]
    fn every_menu_install_applies_native_fixups(cx: &mut TestAppContext) {
        use gpui_kit::BorrowAppContext as _;
        let dir = tempfile::tempdir().unwrap();
        let services = crate::services::open(crate::app_paths::AppPaths::at(dir.path().join("data"))).unwrap();
        let store = SettingsStore::open(services.storage.clone(), crate::services::runtime().unwrap()).unwrap();
        let before = fixups();
        cx.update(|cx| {
            cx.set_global(store);
            cx.set_global(I18n::new(Locale::En));
            init(cx);
            assert_eq!(fixups(), before + 1);
        });
        cx.update(|cx| cx.update_global::<SettingsStore, _>(|store, _| store.set(LOCALE, Some("ko".into()))));
        cx.run_until_parked();
        assert_eq!(fixups(), before + 2);
        cx.update(|cx| crate::workspace::settings_page::set_app_locale(Locale::It, cx));
        cx.run_until_parked();
        assert!(fixups() >= before + 3);
        // The menu's titles never change, so the index the fix-up clears is the Window menu.
        assert_eq!(app_menus(Locale::En)[WINDOW_MENU].name.as_ref(), "Window");
        assert_eq!(app_menus(Locale::En)[FULLSCREEN_ITEM.0].name.as_ref(), "View");
    }

    /// `useCloseActionPrompt.actionForRequest("settings")`: Close Window quits
    /// with `quit_on_close`, else hides (`complete_app_close`).
    #[gpui_kit::test]
    fn close_window_follows_quit_on_close(cx: &mut TestAppContext) {
        cx.executor().allow_parking();
        let dir = tempfile::tempdir().unwrap();
        let services = crate::services::open(crate::app_paths::AppPaths::at(dir.path().join("data"))).unwrap();
        let storage = services.storage.clone();
        let rt = crate::services::runtime().unwrap();
        cx.update(|cx| {
            // Nothing stored: Vue's default (`quit_on_close: false`).
            assert_eq!(close_action(cx), CloseAction::Hide);
            cx.set_global(services);
            assert_eq!(close_action(cx), CloseAction::Hide);
        });
        let mut settings = rt.block_on(storage.load_desktop_settings()).unwrap();
        settings.quit_on_close = true;
        rt.block_on(storage.save_desktop_settings(&settings)).unwrap();
        cx.update(|cx| assert_eq!(close_action(cx), CloseAction::Quit));
        settings.quit_on_close = false;
        rt.block_on(storage.save_desktop_settings(&settings)).unwrap();
        cx.update(|cx| {
            assert_eq!(close_action(cx), CloseAction::Hide);
            // The hide path runs without a window (and off the main thread) without effect.
            complete_close(CloseAction::Hide, cx);
        });
    }

    fn keystroke(cx: &App, action: &dyn gpui_kit::Action) -> Option<String> {
        let keymap = cx.key_bindings();
        let keymap = keymap.borrow();
        let binding: Option<&KeyBinding> = keymap.bindings_for_action(action).next();
        binding.map(|binding| binding.keystrokes()[0].unparse(gpui_kit::OperatingSystem::Mac))
    }

    /// muda's macOS accelerators for the predefined items (`items/predefined.rs`)
    /// and Tauri's `Cmd+Q`, as the menu shows them (GPUI reads the key
    /// equivalent from the keymap). About, Copy Support Info and Zoom have none.
    #[gpui_kit::test]
    fn menu_shortcuts_match_tauri(cx: &mut TestAppContext) {
        use gpui_kit::component::input::{Copy, Cut, Paste, Redo, SelectAll, Undo};
        cx.update(|cx| {
            gpui_kit::component::init(cx);
            init(cx);
            let expected: [(&dyn gpui_kit::Action, Option<&str>); 15] = [
                (&About, None),
                (&CopySupportInfo, None),
                (&Hide, Some("cmd-h")),
                (&HideOthers, Some("alt-cmd-h")),
                (&Quit, Some("cmd-q")),
                (&CloseWindow, Some("cmd-w")),
                (&Undo, Some("cmd-z")),
                (&Redo, Some("cmd-shift-z")),
                (&Cut, Some("cmd-x")),
                (&Copy, Some("cmd-c")),
                (&Paste, Some("cmd-v")),
                (&SelectAll, Some("cmd-a")),
                (&ToggleFullScreen, Some("ctrl-cmd-f")),
                (&Minimize, Some("cmd-m")),
                (&Zoom, None),
            ];
            for (action, shortcut) in expected {
                assert_eq!(keystroke(cx, action).as_deref(), shortcut, "{}", action.name());
            }
        });
    }
}
