//! Native calls GPUI does not expose. Every function is a no-op off macOS
//! (Tauri's app menu, which these serve, is macOS-only as well).

#[cfg(target_os = "macos")]
mod macos;

/// The standard About panel, as Tauri's `PredefinedMenuItem::about` with its
/// `AboutMetadata` (`src-tauri/src/lib.rs:208-215`; muda calls
/// `orderFrontStandardAboutPanelWithOptions`): application name, application
/// version, `copyright` under muda's "Copyright" key, and the app icon
/// (`src-tauri/icons/icon.png`). Tauri passes
/// `format_support_info_for_native_about` as the copyright.
pub fn show_about_panel(name: &str, version: &str, copyright: &str) {
    #[cfg(target_os = "macos")]
    macos::show_about_panel(name, version, copyright);
    #[cfg(not(target_os = "macos"))]
    let _ = (name, version, copyright);
}

/// Points item `item` of top-level menu `menu` at AppKit's `toggleFullScreen:`
/// (nil target), like muda's predefined Fullscreen item. AppKit then titles it
/// "Enter Full Screen" / "Exit Full Screen" and toggles the key window itself.
/// Call after every `cx.set_menus`. Does nothing off the main thread (tests).
pub fn use_native_fullscreen_item(menu: usize, item: usize) {
    #[cfg(target_os = "macos")]
    macos::use_native_fullscreen_item(menu, item);
    #[cfg(not(target_os = "macos"))]
    let _ = (menu, item);
}

/// Undoes GPUI's `setWindowsMenu:` for the menu titled "Window": Tauri's
/// menu never registers one (no `set_as_windows_menu_for_nsapp`), so AppKit
/// must not add the window list, Bring All to Front or the window-tiling
/// items. Also drops anything AppKit already added to top-level menu
/// `window_menu` (items that are not GPUI's, then stray separators). Call
/// after every `cx.set_menus`. Does nothing off the main thread (tests).
pub fn clear_windows_menu(window_menu: usize) {
    #[cfg(target_os = "macos")]
    macos::clear_windows_menu(window_menu);
    #[cfg(not(target_os = "macos"))]
    let _ = window_menu;
}

/// Tauri's `window.hide()` for the key (else main) window: `orderOut:`. The
/// app stays running and active; a Dock click shows it again (see
/// `main.rs` `on_reopen`). Does nothing off the main thread (tests).
pub fn hide_key_window() {
    #[cfg(target_os = "macos")]
    macos::hide_key_window();
}

/// Right edge (`maxX`) of `window`'s zoom button in window coordinates
/// (points), as `src-tauri/src/commands/window_controls.rs:64-76` measures it
/// for the reserved toolbar inset. `None` off macOS, off the main thread
/// (tests) or without standard window buttons.
pub fn zoom_button_max_x(window: &gpui_kit::Window) -> Option<f32> {
    #[cfg(target_os = "macos")]
    return macos::zoom_button_max_x(window);
    #[cfg(not(target_os = "macos"))]
    {
        let _ = window;
        None
    }
}

/// Height of `window`'s close button in points (`window_controls.rs:30`
/// `close_rect`), to centre the traffic lights on a target. `None` as
/// [`zoom_button_max_x`].
pub fn traffic_light_button_height(window: &gpui_kit::Window) -> Option<f32> {
    #[cfg(target_os = "macos")]
    return macos::traffic_light_button_height(window);
    #[cfg(not(target_os = "macos"))]
    {
        let _ = window;
        None
    }
}

/// `window.confirm(message)` as Tauri's WKWebView shows it (Ruling Q4): a native OK / Cancel alert,
/// resolving to true on OK. It is GPUI's `window.prompt` (an `NSAlert` sheet on macOS whose answer
/// arrives on a channel), never a blocking `runModal`: a nested modal run loop inside a GPUI
/// callback would let foreground tasks re-borrow the app (P2.7 review A1/B2). Await the result in a
/// spawned task; the test platform queues it (`pending_prompt` / `simulate_prompt_answer("OK")`).
pub fn confirm(
    message: &str,
    window: &mut gpui_kit::Window,
    cx: &mut gpui_kit::App,
) -> impl std::future::Future<Output = bool> + 'static {
    let answer = window.prompt(gpui_kit::PromptLevel::Info, message, None, &["OK", "Cancel"], cx);
    async move { answer.await == Ok(0) }
}

/// The local UTC offset in seconds at `unix_secs` (`Date#getTimezoneOffset`, negated); 0 off macOS.
pub fn local_utc_offset_secs(unix_secs: i64) -> i32 {
    #[cfg(target_os = "macos")]
    return macos::local_utc_offset_secs(unix_secs);
    #[cfg(not(target_os = "macos"))]
    {
        let _ = unix_secs;
        0
    }
}

fn reduce_motion_override() -> &'static std::sync::Mutex<Option<bool>> {
    static VALUE: std::sync::OnceLock<std::sync::Mutex<Option<bool>>> = std::sync::OnceLock::new();
    VALUE.get_or_init(|| std::sync::Mutex::new(None))
}

/// Replaces [`reduce_motion`] (tests); `None` restores the system query.
pub fn set_reduce_motion_override(value: Option<bool>) {
    *reduce_motion_override().lock().unwrap_or_else(std::sync::PoisonError::into_inner) = value;
}

/// `prefers-reduced-motion: reduce` (Ruling R7: the save feedback skips its animation); false off macOS.
pub fn reduce_motion() -> bool {
    if let Some(value) = *reduce_motion_override().lock().unwrap_or_else(std::sync::PoisonError::into_inner) {
        return value;
    }
    #[cfg(target_os = "macos")]
    return macos::reduce_motion();
    #[cfg(not(target_os = "macos"))]
    false
}
