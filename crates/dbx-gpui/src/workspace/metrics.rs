//! Shell sizes in px, from the Vue classic layout.
//!
//! Ruling R1: design sizes go through [`ds`] so the window rem (16 px ×
//! `uiScale`) scales them, as Vue's CSS zoom does.

use gpui_kit::{rems, App, Pixels, Rems, Window};

/// A design size in CSS px at UI scale 1, as rems of the 16 px base rem.
/// It follows `window.rem_size()`, so UI scale resizes it.
pub const fn ds(n: f32) -> Rems {
    rems(n / 16.)
}

/// [`ds`] resolved against the window rem: for paint code and hit-tests
/// that do arithmetic in `Pixels`.
pub fn ds_px(n: f32, window: &Window) -> Pixels {
    ds(n).to_pixels(window.rem_size())
}

/// [`ds`] in px at the current rem, where no `Window` is at hand. gpui-component's `Root`
/// copies `Theme::font_size` into the window rem every frame, so this equals [`ds_px`].
pub fn ds_px_cx(n: f32, cx: &App) -> Pixels {
    ds(n).to_pixels(rem_px(cx))
}

/// The window rem as gpui-component's `Root` sets it (`Theme::font_size`; 16 px before the
/// theme exists, as in unit tests without one).
pub fn rem_px(cx: &App) -> Pixels {
    cx.try_global::<gpui_kit::component::Theme>().map_or(gpui_kit::px(16.), |theme| theme.font_size)
}

/// The UI scale the rem carries (`rem / 16`): screen px per design px. Hit-tests divide window
/// coordinates by it to work in design px, as Vue's zoomed webview reports CSS px.
pub fn rem_scale(cx: &App) -> f32 {
    f32::from(rem_px(cx)) / 16.
}

/// `AppToolbar.vue` `h-10`.
pub const TOOLBAR_HEIGHT: f32 = 40.;
/// `useWindowControls.ts` `MAC_TRAFFIC_LIGHT_RESERVED_INSET`: the toolbar's
/// macOS `padding-left` until the first measurement
/// (`macTrafficLightInsetPaddingForScale`, scale 1).
pub const TRAFFIC_LIGHT_INSET_FALLBACK: f32 = 70.;
/// `useWindowControls.ts` `MAC_TRAFFIC_LIGHT_X`: x of the close button.
pub const TRAFFIC_LIGHT_X: f32 = 16.;
/// `useWindowControls.ts` `MAC_TRAFFIC_LIGHT_BASE_Y` (`tauri.lite.conf.json`
/// `trafficLightPosition.y`): the y the window opens with, before the sync.
pub const TRAFFIC_LIGHT_BASE_Y: f32 = 18.;
/// Toolbar text labels (text buttons and the "More" trigger):
/// `AppToolbar.vue` `toolbarTextLabelClass` `text-xs` (12 px at rem 16).
/// FB2's "too small" was the 13 px rem rendering this at 9.75 px.
pub const TOOLBAR_LABEL_SIZE: f32 = 12.;

/// `AppToolbar.vue` `measuredTrafficLightInset`:
/// `Math.ceil(reserved_inset / uiScale)`, where `window_controls.rs:76`
/// reserves the zoom button's right edge plus 8.
pub fn traffic_light_inset(zoom_button_max_x: f32, ui_scale: f32) -> f32 {
    ((zoom_button_max_x + 8.) / ui_scale).ceil()
}

/// Gap above the traffic lights that centres them on `target_center_y`
/// (`window_controls.rs:33` `target_y`, clamped at 0).
pub fn traffic_light_top(target_center_y: f32, button_height: f32) -> f32 {
    (target_center_y - button_height / 2.).max(0.)
}
/// `AppToolbar.vue` `h-8` / `h-8 w-8` buttons.
pub const TOOLBAR_BUTTON: f32 = 32.;
/// `AppSidebar.vue` `.app-sidebar-toolbar` `h-9` (classic layout).
pub const SIDEBAR_HEADER_HEIGHT: f32 = 36.;
/// `EditorGroupTabBar.vue` strip `h-9` (classic layout, placement top).
pub const TAB_BAR_HEIGHT: f32 = 36.;
/// `usePanelResize.ts` `PANEL_MIN_WIDTH`.
pub const PANEL_MIN_WIDTH: f32 = 180.;
/// `usePanelResize.ts` `DEFAULT_PANEL_MAX_WIDTH`.
pub const PANEL_DEFAULT_MAX_WIDTH: f32 = 800.;
/// `tauri.lite.conf.json` window `minWidth` / `minHeight`.
pub const WINDOW_MIN: (f32, f32) = (900., 600.);
/// `globals.css` `.app-layout-classic .panel-resize-handle` width.
pub const RESIZE_HANDLE_WIDTH: f32 = 3.;

// Separated layout (`EditorSettings.appLayout !== "classic"`).

/// `App.vue:3555` `app-panel-gutter gap-1 p-1`.
pub const PANEL_GUTTER: f32 = 4.;
/// `AppSidebar.vue:202` header `h-10`.
pub const SEPARATED_SIDEBAR_HEADER_HEIGHT: f32 = 40.;
/// `EditorGroupTabBar.vue:1447` strip row `h-10 px-2` (plus the bar's `border-b`).
pub const SEPARATED_TAB_BAR_HEIGHT: f32 = 40.;
/// `EditorGroupTabBar.vue:1553` separated pills `h-7 rounded-md`.
pub const SEPARATED_TAB_PILL_HEIGHT: f32 = 28.;
/// `globals.css` `.panel-resize-handle` (separated): 7 px wide at `right: -4px`, invisible.
pub const SEPARATED_RESIZE_HANDLE_WIDTH: f32 = 7.;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn traffic_light_inset_is_zoom_edge_plus_gap_over_scale() {
        assert_eq!(traffic_light_inset(70.0, 1.0), 78.0);
        assert_eq!(traffic_light_inset(70.0, 1.25), 63.0);
    }

    #[test]
    fn traffic_light_top_centres_buttons_on_target() {
        assert_eq!(traffic_light_top(20.5, 14.0), 13.5);
        // `window_controls.rs:33` clamps the gap at 0.
        assert_eq!(traffic_light_top(4.0, 14.0), 0.0);
    }

    #[test]
    fn ds_is_design_px_over_the_base_rem() {
        assert_eq!(ds(24.), gpui_kit::rems(1.5));
        assert_eq!(ds(13.).to_pixels(gpui_kit::px(20.)), gpui_kit::px(16.25));
    }

    /// Ruling R1 exemptions: files (relative to `src/`) that may write `px(<literal>)`, and single
    /// sites, `(file, code)`, that may. Zero (`px(0.)`) is scale-free and always allowed.
    const PX_EXEMPT_DIRS: &[&str] = &["platform/"];
    const PX_EXEMPT_FILES: &[&str] = &[
        // The window's initial size, its minimum size and the traffic-light position (OS geometry).
        "main.rs",
        // The base rem `ds` resolves against.
        "workspace/metrics.rs",
    ];
    const PX_EXEMPT_SITES: &[(&str, &str)] = &[
        // The wrench probe reaches over `border_1()`, a 1 px border that UI scale does not change.
        ("query/result_pane/view_options.rs", "px(-1.)"),
    ];

    /// Ruling R1: a design size is `ds(..)`, never a raw `px(<literal>)`, so UI scale reaches it.
    /// Test code (test files and `#[cfg(test)]` items) is not scanned.
    #[test]
    fn no_raw_design_px() {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        let mut files = Vec::new();
        collect_rs(&root, &mut files);
        assert!(files.len() > 100, "scanned {} files", files.len());
        let mut found = Vec::new();
        for path in files {
            let rel = path.strip_prefix(&root).unwrap().to_string_lossy().replace('\\', "/");
            if PX_EXEMPT_DIRS.iter().any(|dir| rel.starts_with(dir))
                || PX_EXEMPT_FILES.contains(&rel.as_str())
                || is_test_file(&rel)
            {
                continue;
            }
            let src = std::fs::read_to_string(&path).unwrap();
            let code = code_only(&src);
            let skip = cfg_test_spans(&code);
            for (at, _) in code.match_indices("px(") {
                let before = code[..at].chars().next_back();
                if before.is_some_and(|c| c.is_alphanumeric() || c == '_' || c == '.')
                    || skip.iter().any(|span| span.contains(&at))
                {
                    continue;
                }
                let arg = code[at + 3..].trim_start();
                let arg = arg.strip_prefix('-').unwrap_or(arg).trim_start();
                if !arg.starts_with(|c: char| c.is_ascii_digit()) || is_zero_literal(arg) {
                    continue;
                }
                let line_start = src[..at].rfind('\n').map_or(0, |i| i + 1);
                let line_end = src[at..].find('\n').map_or(src.len(), |i| at + i);
                let line = src[line_start..line_end].trim();
                if PX_EXEMPT_SITES.iter().any(|(file, site)| *file == rel && line.contains(site)) {
                    continue;
                }
                found.push(format!("{rel}:{}: {line}", src[..at].matches('\n').count() + 1));
            }
        }
        assert!(found.is_empty(), "raw design px (use metrics::ds):\n{}", found.join("\n"));
    }

    fn collect_rs(dir: &std::path::Path, out: &mut Vec<std::path::PathBuf>) {
        for entry in std::fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                collect_rs(&path, out);
            } else if path.extension().is_some_and(|ext| ext == "rs") {
                out.push(path);
            }
        }
    }

    /// `tests.rs`, `tests_*.rs`, `*_tests.rs`, and anything under a `tests/` directory.
    fn is_test_file(rel: &str) -> bool {
        let name = rel.rsplit('/').next().unwrap_or(rel).trim_end_matches(".rs");
        name == "tests" || name.starts_with("tests_") || name.ends_with("_tests") || rel.contains("/tests/")
    }

    /// `0`, `0.`, `0.0`, `0f32` followed by the closing parenthesis.
    fn is_zero_literal(arg: &str) -> bool {
        let digits = arg.trim_start_matches(['0', '.']);
        let digits = digits.strip_prefix("f32").unwrap_or(digits);
        arg.starts_with('0') && digits.trim_start().starts_with(')')
    }

    /// `src` with comments, string and char literals blanked to spaces (byte offsets kept).
    fn code_only(src: &str) -> String {
        let b = src.as_bytes();
        let mut out = b.to_vec();
        let blank = |out: &mut Vec<u8>, from: usize, to: usize| {
            for byte in &mut out[from..to] {
                if *byte != b'\n' {
                    *byte = b' ';
                }
            }
        };
        let mut i = 0;
        while i < b.len() {
            let ident_before = i > 0 && (b[i - 1].is_ascii_alphanumeric() || b[i - 1] == b'_');
            if b[i..].starts_with(b"//") {
                let end = src[i..].find('\n').map_or(b.len(), |n| i + n);
                blank(&mut out, i, end);
                i = end;
            } else if b[i..].starts_with(b"/*") {
                let (mut depth, mut j) = (1, i + 2);
                while j < b.len() && depth > 0 {
                    if b[j..].starts_with(b"/*") {
                        depth += 1;
                        j += 2;
                    } else if b[j..].starts_with(b"*/") {
                        depth -= 1;
                        j += 2;
                    } else {
                        j += 1;
                    }
                }
                blank(&mut out, i, j);
                i = j;
            } else if b[i] == b'r' && !ident_before && matches!(b.get(i + 1), Some(b'"' | b'#')) {
                let hashes = b[i + 1..].iter().take_while(|c| **c == b'#').count();
                if b.get(i + 1 + hashes) != Some(&b'"') {
                    i += 1;
                    continue;
                }
                let close = format!("\"{}", "#".repeat(hashes));
                let body = i + 2 + hashes;
                let end = src[body..].find(&close).map_or(b.len(), |n| body + n + close.len());
                blank(&mut out, i, end);
                i = end;
            } else if b[i] == b'"' {
                let mut j = i + 1;
                while j < b.len() && b[j] != b'"' {
                    j += if b[j] == b'\\' { 2 } else { 1 };
                }
                let end = (j + 1).min(b.len());
                blank(&mut out, i, end);
                i = end;
            } else if b[i] == b'\'' {
                // A char literal ('x', '\n', '\u{..}'); otherwise a lifetime.
                let rest = &src[i + 1..];
                let len = if rest.starts_with('\\') {
                    rest.find('\'').map(|n| n + 2)
                } else {
                    rest.chars().next().filter(|_| rest.chars().nth(1) == Some('\'')).map(|c| c.len_utf8() + 2)
                };
                match len {
                    Some(len) => {
                        blank(&mut out, i, i + len);
                        i += len;
                    }
                    None => i += 1,
                }
            } else {
                i += 1;
            }
        }
        String::from_utf8(out).unwrap()
    }

    /// Byte ranges of `#[cfg(test)]` items (to the matching `}` or the `;` of `mod x;`).
    fn cfg_test_spans(code: &str) -> Vec<std::ops::Range<usize>> {
        let b = code.as_bytes();
        let mut spans = Vec::new();
        for (at, _) in code.match_indices("#[cfg(test)]") {
            let Some(open) = code[at..].find(['{', ';']).map(|n| at + n) else { continue };
            if b[open] == b';' {
                spans.push(at..open + 1);
                continue;
            }
            let mut depth = 0;
            let mut end = b.len();
            for (j, c) in b.iter().enumerate().skip(open) {
                match c {
                    b'{' => depth += 1,
                    b'}' => {
                        depth -= 1;
                        if depth == 0 {
                            end = j + 1;
                            break;
                        }
                    }
                    _ => {}
                }
            }
            spans.push(at..end);
        }
        spans
    }
}
