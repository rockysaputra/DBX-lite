//! Shortcut text: `lib/editor/shortcutDisplay.ts` (`parseShortcutStrokes` :16,
//! `canonicalShortcutKey` :49, `shortcutKeyLabel` :66, `shortcutDisplayKeys` :88,
//! `formatShortcutDisplay` :93) and `shortcutRegistry.ts` (`formatShortcut` :696,
//! `shortcutToCodeMirrorKey` :685).

use crate::settings::editor::Platform;

pub use crate::settings::editor::{format_shortcut, parse_shortcut_parts, shortcut_display_parts};

/// `parseShortcutStrokes`: a chord is strokes separated by whitespace.
pub fn parse_shortcut_strokes(shortcut: &str) -> Vec<Vec<String>> {
    if shortcut.is_empty() {
        return Vec::new();
    }
    shortcut.split_whitespace().map(parse_shortcut_parts).collect()
}

/// `shortcutDisplayOrder` applied to already parsed parts.
fn display_order(parts: Vec<String>, platform: Platform) -> Vec<String> {
    // `shortcut_display_parts` parses again; joining with "+" round-trips every part except a
    // trailing "Plus", which `parseShortcutParts` keeps as is.
    shortcut_display_parts(&parts.join("+"), platform)
}

/// `shortcutDisplayStrokes`.
pub fn shortcut_display_strokes(shortcut: &str, platform: Platform) -> Vec<Vec<String>> {
    parse_shortcut_strokes(shortcut).into_iter().map(|parts| display_order(parts, platform)).collect()
}

/// `canonicalShortcutKey`: the Windows display order with Mod as Ctrl, lower case.
pub fn canonical_shortcut_key(shortcut: &str) -> String {
    shortcut_display_parts(shortcut, Platform::Other)
        .into_iter()
        .map(|part| match part.as_str() {
            "Mod" => "Ctrl".to_string(),
            "Plus" => "+".to_string(),
            _ => part,
        })
        .collect::<Vec<_>>()
        .join("+")
        .to_lowercase()
}

/// `shortcutKeyLabel`.
pub fn shortcut_key_label(part: &str, platform: Platform) -> String {
    let mac = platform.is_mac();
    let label = match part {
        "Mod" => {
            if mac {
                "⌘"
            } else {
                "Ctrl"
            }
        }
        "Cmd" => {
            if mac {
                "⌘"
            } else {
                "Cmd"
            }
        }
        "Meta" => {
            if mac {
                "⌘"
            } else {
                "Meta"
            }
        }
        "Alt" => {
            if mac {
                "⌥"
            } else {
                "Alt"
            }
        }
        "Shift" => {
            if mac {
                "⇧"
            } else {
                "Shift"
            }
        }
        "Control" | "Ctrl" => {
            if mac {
                "⌃"
            } else {
                "Ctrl"
            }
        }
        "Delete" => {
            if mac {
                "⌦"
            } else {
                "Del"
            }
        }
        "Backspace" => "⌫",
        "Enter" => "↵",
        "Escape" => "Esc",
        "ArrowUp" => "↑",
        "ArrowDown" => "↓",
        "ArrowLeft" => "←",
        "ArrowRight" => "→",
        " " => "Space",
        "Plus" => "+",
        _ if part.encode_utf16().count() == 1 => return part.to_uppercase(),
        _ => part,
    };
    label.to_string()
}

/// `shortcutDisplayKeys`: every key label of every stroke, flattened.
pub fn shortcut_display_keys(shortcut: &str, platform: Platform) -> Vec<String> {
    shortcut_display_strokes(shortcut, platform)
        .into_iter()
        .flatten()
        .map(|part| shortcut_key_label(&part, platform))
        .collect()
}

/// `formatShortcutDisplay`: `⌘ ⇧ F` on macOS, `Ctrl + Shift + F` elsewhere, strokes joined by
/// ", ", and "—" for an unbound action.
pub fn format_display(shortcut: &str, platform: Platform) -> String {
    if shortcut.is_empty() {
        return "—".to_string();
    }
    let separator = if platform.is_mac() { " " } else { " + " };
    shortcut_display_strokes(shortcut, platform)
        .into_iter()
        .map(|parts| parts.iter().map(|part| shortcut_key_label(part, platform)).collect::<Vec<_>>().join(separator))
        .collect::<Vec<_>>()
        .join(", ")
}

/// `shortcutToCodeMirrorKey`.
pub fn code_mirror_key(shortcut: &str) -> String {
    parse_shortcut_strokes(shortcut)
        .into_iter()
        .map(|parts| {
            parts
                .into_iter()
                .map(|part| if part.encode_utf16().count() == 1 { part.to_lowercase() } else { part })
                .map(|part| if part == "Plus" { "+".to_string() } else { part })
                .collect::<Vec<_>>()
                .join("-")
        })
        .collect::<Vec<_>>()
        .join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn display_matches_the_vue_samples() {
        assert_eq!(format_display("Mod+Enter", Platform::Mac), "⌘ ↵");
        assert_eq!(format_display("Mod+Enter", Platform::Other), "Ctrl + ↵");
        assert_eq!(format_display("Shift+Mod+F", Platform::Other), "Ctrl + Shift + F");
        assert_eq!(format_display("", Platform::Other), "—");
        assert_eq!(format_display("Mod+K Mod+S", Platform::Mac), "⌘ K, ⌘ S");
        assert_eq!(format_display("Mod++", Platform::Mac), "⌘ +");
        assert_eq!(canonical_shortcut_key("Mod+Shift+X"), "ctrl+shift+x");
        assert_eq!(code_mirror_key("Mod+Enter"), "Mod-Enter");
    }
}
