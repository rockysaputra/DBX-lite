//! AppKit side of [`super`].
//!
//! `gpui-pre-macos` 0.3.11 `MacWindowState::move_traffic_light` reads
//! `traffic_light_position` as (x, y) = the close button's origin with y the
//! gap above the buttons: the title-bar container becomes `button_height + 2y`
//! tall and the buttons sit at `y` inside it, so their centre is `y + h / 2`.

use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2::{sel, AllocAnyThread, MainThreadMarker};
use objc2_app_kit::{
    NSAboutPanelOptionApplicationIcon, NSAboutPanelOptionApplicationName, NSAboutPanelOptionApplicationVersion,
    NSApplication, NSImage, NSView, NSWindow, NSWindowButton,
};
use objc2_foundation::{ns_string, NSData, NSDictionary, NSString};
use raw_window_handle::{HasWindowHandle, RawWindowHandle};

/// Tauri's `ABOUT_APP_ICON` (`tauri::include_image!("icons/icon.png")`).
const APP_ICON_PNG: &[u8] = include_bytes!("../../../../src-tauri/icons/icon.png");

fn object(string: &str) -> Retained<AnyObject> {
    Retained::into_super(Retained::into_super(NSString::from_str(string)))
}

pub(super) fn show_about_panel(name: &str, version: &str, copyright: &str) {
    let Some(mtm) = MainThreadMarker::new() else {
        return;
    };
    // SAFETY: AppKit's exported option keys are immutable NSString constants.
    let (name_key, version_key, icon_key) = unsafe {
        (NSAboutPanelOptionApplicationName, NSAboutPanelOptionApplicationVersion, NSAboutPanelOptionApplicationIcon)
    };
    let mut keys: Vec<&NSString> = vec![name_key, version_key, ns_string!("Copyright")];
    let mut objects = vec![object(name), object(version), object(copyright)];
    let icon = NSImage::initWithData(NSImage::alloc(), &NSData::with_bytes(APP_ICON_PNG));
    if let Some(icon) = icon {
        keys.push(icon_key);
        objects.push(Retained::into_super(Retained::into_super(icon)));
    }
    let options = NSDictionary::from_retained_objects(&keys, &objects);
    // SAFETY: every value has the type its key documents (NSString, NSImage).
    unsafe { NSApplication::sharedApplication(mtm).orderFrontStandardAboutPanelWithOptions(&options) };
}

pub(super) fn clear_windows_menu(window_menu: usize) {
    let Some(mtm) = MainThreadMarker::new() else {
        return;
    };
    let app = NSApplication::sharedApplication(mtm);
    app.setWindowsMenu(None);
    let Some(menu) =
        app.mainMenu().and_then(|main| main.itemAtIndex(window_menu as isize)).and_then(|top| top.submenu())
    else {
        return;
    };
    let gpui_item = sel!(handleGPUIMenuItem:);
    for index in (0..menu.numberOfItems()).rev() {
        if let Some(item) = menu.itemAtIndex(index) {
            if !item.isSeparatorItem() && item.action() != Some(gpui_item) {
                menu.removeItemAtIndex(index);
            }
        }
    }
    // Separators left first, last or doubled by the removals.
    let mut index = menu.numberOfItems() - 1;
    while index >= 0 {
        let separator = |i: isize| menu.itemAtIndex(i).is_some_and(|item| item.isSeparatorItem());
        let last = menu.numberOfItems() - 1;
        if separator(index) && (index == 0 || index == last || separator(index - 1)) {
            menu.removeItemAtIndex(index);
        }
        index -= 1;
    }
}

pub(super) fn hide_key_window() {
    let Some(mtm) = MainThreadMarker::new() else {
        return;
    };
    let app = NSApplication::sharedApplication(mtm);
    if let Some(window) = app.keyWindow().or_else(|| app.mainWindow()) {
        window.orderOut(None);
    }
}

pub(super) fn use_native_fullscreen_item(menu: usize, item: usize) {
    let Some(mtm) = MainThreadMarker::new() else {
        return;
    };
    let Some(main_menu) = NSApplication::sharedApplication(mtm).mainMenu() else {
        return;
    };
    let entry = main_menu
        .itemAtIndex(menu as isize)
        .and_then(|top| top.submenu())
        .and_then(|submenu| submenu.itemAtIndex(item as isize));
    if let Some(entry) = entry {
        // SAFETY: `toggleFullScreen:` is NSWindow's action; a nil target sends it
        // along the responder chain to the key window.
        unsafe {
            entry.setTarget(None);
            entry.setAction(Some(sel!(toggleFullScreen:)));
        }
    }
}

/// The NSWindow behind `window`: GPUI's AppKit handle is its content NSView
/// (`gpui-pre-macos` `MacWindow::window_handle`).
fn ns_window(window: &gpui_kit::Window) -> Option<Retained<NSWindow>> {
    MainThreadMarker::new()?;
    let handle = HasWindowHandle::window_handle(window).ok()?;
    let RawWindowHandle::AppKit(handle) = handle.as_raw() else {
        return None;
    };
    // SAFETY: the handle points at the window's live content NSView, borrowed
    // for the duration of `window`'s borrow.
    let view = unsafe { handle.ns_view.cast::<NSView>().as_ref() };
    view.window()
}

pub(super) fn zoom_button_max_x(window: &gpui_kit::Window) -> Option<f32> {
    let zoom = ns_window(window)?.standardWindowButton(NSWindowButton::ZoomButton)?;
    // SAFETY: AppKit's standard button sits in its title-bar view; objc2 retains the result.
    let superview = unsafe { zoom.superview() }?;
    let frame = superview.convertRect_toView(zoom.frame(), None);
    Some((frame.origin.x + frame.size.width) as f32)
}

pub(super) fn traffic_light_button_height(window: &gpui_kit::Window) -> Option<f32> {
    let close = ns_window(window)?.standardWindowButton(NSWindowButton::CloseButton)?;
    Some(close.frame().size.height as f32)
}

/// `new Date(...).getTimezoneOffset()` negated: the local UTC offset in seconds at `unix_secs`.
pub(super) fn local_utc_offset_secs(unix_secs: i64) -> i32 {
    let date = objc2_foundation::NSDate::dateWithTimeIntervalSince1970(unix_secs as f64);
    objc2_foundation::NSTimeZone::localTimeZone().secondsFromGMTForDate(&date) as i32
}

/// `matchMedia("(prefers-reduced-motion: reduce)")`: System Settings > Accessibility > Display.
pub(super) fn reduce_motion() -> bool {
    objc2_app_kit::NSWorkspace::sharedWorkspace().accessibilityDisplayShouldReduceMotion()
}
