//! Key events and shortcut strings: `lib/editor/keyboardShortcuts.ts` (`matchesShortcut` :142,
//! `eventToShortcut` :94, `eventToModifierOnlyShortcut` :119, `matchesModifierOnlyShortcut` :128,
//! the zoom aliases :227-247, `isBrowserReloadShortcut` :368).
//!
//! [`KeyEventLike`] is a `KeyboardEvent` as those helpers read it. A GPUI keystroke becomes one
//! through [`KeyEventLike::from_keystroke`]; the recorder rows of the Shortcuts page use that.

use serde_json::{Map, Value};

use super::display::parse_shortcut_parts;
use crate::settings::editor::Platform;

/// `ShortcutLikeEvent`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct KeyEventLike<'a> {
    pub key: &'a str,
    pub code: &'a str,
    pub meta: bool,
    pub ctrl: bool,
    pub alt: bool,
    pub shift: bool,
    pub composing: bool,
}

/// An owned [`KeyEventLike`] (a converted GPUI keystroke).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct KeyEvent {
    pub key: String,
    pub code: String,
    pub meta: bool,
    pub ctrl: bool,
    pub alt: bool,
    pub shift: bool,
}

impl KeyEvent {
    pub fn as_like(&self) -> KeyEventLike<'_> {
        KeyEventLike {
            key: &self.key,
            code: &self.code,
            meta: self.meta,
            ctrl: self.ctrl,
            alt: self.alt,
            shift: self.shift,
            composing: false,
        }
    }
}

/// `KeyboardEvent.code` of a US-layout key, from GPUI's key name (the unmodified key).
fn code_for_key(key: &str) -> String {
    let mut chars = key.chars();
    if let (Some(c), None) = (chars.next(), chars.next()) {
        if c.is_ascii_alphabetic() {
            return format!("Key{}", c.to_ascii_uppercase());
        }
        if c.is_ascii_digit() {
            return format!("Digit{c}");
        }
        if let Some((code, _)) = BASE_KEY_BY_CODE.iter().find(|(_, base)| base.starts_with(c)) {
            return (*code).to_string();
        }
    }
    String::new()
}

/// The unshifted US-layout key of a shifted character (`!` -> `1`).
fn unshifted(c: char) -> Option<char> {
    const PAIRS: [(char, char); 21] = [
        ('~', '`'),
        ('!', '1'),
        ('@', '2'),
        ('#', '3'),
        ('$', '4'),
        ('%', '5'),
        ('^', '6'),
        ('&', '7'),
        ('*', '8'),
        ('(', '9'),
        (')', '0'),
        ('_', '-'),
        ('+', '='),
        ('{', '['),
        ('}', ']'),
        ('|', '\\'),
        (':', ';'),
        ('"', '\''),
        ('<', ','),
        ('>', '.'),
        ('?', '/'),
    ];
    PAIRS.iter().find(|(shifted, _)| *shifted == c).map(|(_, base)| *base)
}

impl KeyEvent {
    /// A GPUI keystroke as the browser would report it (US layout). Named keys get their
    /// `KeyboardEvent.key` name; a character key is the typed character, except that Cmd / Ctrl /
    /// Alt report the key itself (GPUI's key is the unmodified key; the browser's would be the
    /// composed character, which the `code` fallback covers). macOS folds Shift into shifted
    /// punctuation (`cmd-{`): the shift flag comes back and `code` names the physical key.
    pub fn from_keystroke(keystroke: &gpui_kit::Keystroke) -> KeyEvent {
        let m = &keystroke.modifiers;
        let named = match keystroke.key.as_str() {
            "backspace" => Some("Backspace"),
            "delete" => Some("Delete"),
            "insert" => Some("Insert"),
            "up" => Some("ArrowUp"),
            "down" => Some("ArrowDown"),
            "left" => Some("ArrowLeft"),
            "right" => Some("ArrowRight"),
            "escape" => Some("Escape"),
            "enter" => Some("Enter"),
            "tab" => Some("Tab"),
            "space" => Some(" "),
            "home" => Some("Home"),
            "end" => Some("End"),
            "pageup" => Some("PageUp"),
            "pagedown" => Some("PageDown"),
            "shift" => Some("Shift"),
            "control" => Some("Control"),
            "alt" => Some("Alt"),
            "platform" => Some("Meta"),
            _ => None,
        };
        let mut shift = m.shift;
        let (key, code) = if let Some(name) = named {
            let code = match name {
                " " => "Space".to_string(),
                "Shift" => "ShiftLeft".to_string(),
                "Control" => "ControlLeft".to_string(),
                "Alt" => "AltLeft".to_string(),
                "Meta" => "MetaLeft".to_string(),
                other => other.to_string(),
            };
            (name.to_string(), code)
        } else if keystroke.key.len() >= 2
            && keystroke.key.starts_with('f')
            && keystroke.key[1..].bytes().all(|b| b.is_ascii_digit())
        {
            let name = keystroke.key.to_uppercase();
            (name.clone(), name)
        } else {
            let base = keystroke.key.as_str();
            let mut chars = base.chars();
            let single = match (chars.next(), chars.next()) {
                (Some(c), None) => Some(c),
                _ => None,
            };
            // `cmd-{` (macOS): the shifted character with Shift folded in.
            if let Some(base_char) = single.and_then(unshifted) {
                shift = true;
                let code = code_for_key(&base_char.to_string());
                (base.to_string(), code)
            } else {
                let code = code_for_key(base);
                let combined = m.control || m.platform || m.alt;
                let key = match keystroke.key_char.as_deref() {
                    Some(typed) if !combined && !typed.is_empty() => typed.to_string(),
                    _ if shift && single.is_some_and(|c| c.is_ascii_alphabetic()) => base.to_uppercase(),
                    _ => base.to_string(),
                };
                (key, code)
            }
        };
        KeyEvent { key, code, meta: m.platform, ctrl: m.control, alt: m.alt, shift }
    }
}

fn utf16_len(s: &str) -> usize {
    s.encode_utf16().count()
}

/// `normalizeKey`.
fn normalize_key(key: &str) -> String {
    match key {
        " " => "Space".to_string(),
        "+" | "Plus" => "Plus".to_string(),
        _ if utf16_len(key) == 1 => key.to_lowercase(),
        _ => key.to_string(),
    }
}

/// `BASE_KEY_BY_CODE`.
const BASE_KEY_BY_CODE: [(&str, &str); 21] = [
    ("Digit0", "0"),
    ("Digit1", "1"),
    ("Digit2", "2"),
    ("Digit3", "3"),
    ("Digit4", "4"),
    ("Digit5", "5"),
    ("Digit6", "6"),
    ("Digit7", "7"),
    ("Digit8", "8"),
    ("Digit9", "9"),
    ("Backquote", "`"),
    ("Minus", "-"),
    ("Equal", "="),
    ("BracketLeft", "["),
    ("BracketRight", "]"),
    ("Backslash", "\\"),
    ("Semicolon", ";"),
    ("Quote", "'"),
    ("Comma", ","),
    ("Period", "."),
    ("Slash", "/"),
];

/// `baseKeyForShiftedEvent`.
fn base_key_for_shifted_event(event: &KeyEventLike) -> Option<&'static str> {
    if !event.shift || utf16_len(event.key) != 1 {
        return None;
    }
    let base = BASE_KEY_BY_CODE.iter().find(|(code, _)| *code == event.code).map(|(_, base)| *base)?;
    (base != event.key).then_some(base)
}

/// `/^Key[A-Z]$/`.
fn letter_code(code: &str) -> Option<char> {
    let rest = code.strip_prefix("Key")?;
    let mut chars = rest.chars();
    match (chars.next(), chars.next()) {
        (Some(c), None) if c.is_ascii_uppercase() => Some(c),
        _ => None,
    }
}

/// `matchesShortcutKey`.
fn matches_shortcut_key(event: &KeyEventLike, key: &str, platform: Platform) -> bool {
    if normalize_key(event.key) == normalize_key(key) {
        return true;
    }
    if base_key_for_shifted_event(event).is_some_and(|base| base == normalize_key(key)) {
        return true;
    }
    // The `code` fallback for Alt combinations (macOS Option+letter, non-Latin layouts).
    let Some(letter) = letter_code(event.code) else { return false };
    let mut key_chars = key.chars();
    let key_letter = match (key_chars.next(), key_chars.next()) {
        (Some(c), None) if c.is_ascii_alphabetic() => c,
        _ => return false,
    };
    if !event.alt {
        return false;
    }
    // Ctrl+Alt off macOS is AltGr: the user is typing a character.
    if !platform.is_mac() && event.ctrl {
        return false;
    }
    letter.to_ascii_lowercase() == key_letter.to_ascii_lowercase()
}

/// `shortcutKeyName`.
fn shortcut_key_name(key: &str) -> Option<String> {
    match key {
        " " => Some("Space".to_string()),
        "+" => Some("Plus".to_string()),
        "Control" | "Meta" | "Shift" | "Alt" => None,
        _ if utf16_len(key) == 1 => Some(key.to_uppercase()),
        _ => Some(key.to_string()),
    }
}

/// `shortcutKeyNameFromEvent`.
fn shortcut_key_name_from_event(event: &KeyEventLike, platform: Platform) -> Option<String> {
    if event.alt && platform.is_mac() {
        if let Some(letter) = letter_code(event.code) {
            return Some(letter.to_string());
        }
    }
    if let Some(base) = base_key_for_shifted_event(event) {
        return shortcut_key_name(base);
    }
    shortcut_key_name(event.key)
}

/// `eventToShortcut`: the recorded shortcut for a key press, `None` for a press that is not one
/// (composition, a modifier alone, a plain character).
pub fn event_to_shortcut(event: &KeyEventLike, platform: Platform) -> Option<String> {
    if event.composing {
        return None;
    }
    let key = shortcut_key_name_from_event(event, platform)?;
    let has_modifier = event.meta || event.ctrl || event.alt || event.shift;
    if !has_modifier && utf16_len(event.key) == 1 && event.key != " " {
        return None;
    }
    let mut parts: Vec<&str> = Vec::new();
    if event.shift {
        parts.push("Shift");
    }
    if platform.is_mac() {
        if event.ctrl {
            parts.push("Ctrl");
        }
        if event.meta {
            parts.push("Mod");
        }
    } else if event.ctrl && event.meta {
        parts.extend(["Mod", "Meta"]);
    } else if event.ctrl || event.meta {
        parts.push("Mod");
    }
    if event.alt {
        parts.push("Alt");
    }
    let mut shortcut = parts.join("+");
    if !shortcut.is_empty() {
        shortcut.push('+');
    }
    shortcut.push_str(&key);
    Some(shortcut)
}

/// `eventToModifierOnlyShortcut` (the platform defaults to the running one in Vue).
pub fn event_to_modifier_only_shortcut_for(event: &KeyEventLike, platform: Platform) -> Option<String> {
    if event.composing {
        return None;
    }
    let mac = platform.is_mac();
    let value = match event.key {
        "Alt" => "Alt",
        "Shift" => "Shift",
        "Meta" => {
            if mac {
                "Mod"
            } else {
                "Meta"
            }
        }
        "Control" => {
            if mac {
                "Ctrl"
            } else {
                "Mod"
            }
        }
        _ => return None,
    };
    Some(value.to_string())
}

/// `eventToModifierOnlyShortcut` for the running platform.
pub fn event_to_modifier_only_shortcut(event: &KeyEventLike) -> Option<String> {
    event_to_modifier_only_shortcut_for(event, Platform::current())
}

/// `matchesModifierOnlyShortcut`.
pub fn matches_modifier_only_shortcut(event: &KeyEventLike, shortcut: &str) -> bool {
    if event.composing || shortcut.is_empty() {
        return false;
    }
    let (meta, ctrl, alt, shift) = (event.meta, event.ctrl, event.alt, event.shift);
    match shortcut {
        "Mod" => meta != ctrl && !alt && !shift,
        "Meta" => meta && !ctrl && !alt && !shift,
        "Ctrl" => ctrl && !meta && !alt && !shift,
        "Alt" => alt && !meta && !ctrl && !shift,
        "Shift" => shift && !meta && !ctrl && !alt,
        _ => false,
    }
}

/// `matchesShortcut`.
pub fn matches_shortcut(event: &KeyEventLike, shortcut: &str, platform: Platform) -> bool {
    if event.composing || shortcut.is_empty() {
        return false;
    }
    let parts = parse_shortcut_parts(shortcut);
    let key = parts.last().map(String::as_str).unwrap_or("");
    let modifiers = &parts[..parts.len().saturating_sub(1)];
    let has = |name: &str| modifiers.iter().any(|m| m == name);
    let (uses_mod, uses_meta, uses_ctrl) = (has("Mod"), has("Meta"), has("Ctrl"));
    if uses_mod {
        if platform.is_mac() {
            if !event.meta || event.ctrl != uses_ctrl {
                return false;
            }
        } else {
            if !event.meta && !event.ctrl {
                return false;
            }
            if uses_ctrl && (!event.ctrl || !event.meta) {
                return false;
            }
            if uses_meta && (!event.meta || !event.ctrl) {
                return false;
            }
        }
    } else {
        if event.meta != uses_meta {
            return false;
        }
        if event.ctrl != uses_ctrl {
            return false;
        }
    }
    if event.alt != has("Alt") || event.shift != has("Shift") {
        return false;
    }
    matches_shortcut_key(event, key, platform)
}

/// `actionShortcut(id, shortcuts)`: the normalized shortcut of `id` for `shortcuts`.
fn action_shortcut(id: &str, shortcuts: Option<&Value>, platform: Platform) -> String {
    crate::settings::editor::normalize_shortcuts(shortcuts, platform)
        .get(id)
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string()
}

/// The numpad alias of `isZoomInShortcut` / `isZoomOutShortcut` / `isResetZoomShortcut`.
fn zoom_alias(event: &KeyEventLike, key: &str, allow_shift: bool) -> bool {
    if event.composing || event.alt || (!allow_shift && event.shift) {
        return false;
    }
    if !event.meta && !event.ctrl {
        return false;
    }
    normalize_key(event.key) == key
}

/// `isZoomInShortcut`: `zoomInUi`, or Mod / Ctrl + `NumpadAdd` without Shift.
pub fn is_zoom_in(event: &KeyEventLike, shortcuts: Option<&Value>, platform: Platform) -> bool {
    matches_shortcut(event, &action_shortcut("zoomInUi", shortcuts, platform), platform)
        || (zoom_alias(event, "NumpadAdd", true) && !event.shift)
}

/// `isZoomOutShortcut`: `zoomOutUi`, or Mod / Ctrl + `NumpadSubtract` without Shift.
pub fn is_zoom_out(event: &KeyEventLike, shortcuts: Option<&Value>, platform: Platform) -> bool {
    matches_shortcut(event, &action_shortcut("zoomOutUi", shortcuts, platform), platform)
        || (zoom_alias(event, "NumpadSubtract", true) && !event.shift)
}

/// `isResetZoomShortcut`: `resetUiZoom`, or Mod / Ctrl + `Numpad0` without Shift.
pub fn is_reset_zoom(event: &KeyEventLike, shortcuts: Option<&Value>, platform: Platform) -> bool {
    matches_shortcut(event, &action_shortcut("resetUiZoom", shortcuts, platform), platform)
        || zoom_alias(event, "Numpad0", false)
}

/// `isBrowserReloadShortcut`: F5 or Mod+R (Alt and composition excluded).
pub fn is_browser_reload(event: &KeyEventLike) -> bool {
    if event.composing || event.alt {
        return false;
    }
    let key = normalize_key(event.key);
    key == "F5" || (key == "r" && (event.meta || event.ctrl))
}

/// `tabSwitcherDirectionFromShortcut`: 1 for the configured switcher combo, -1 for it plus Shift.
pub fn tab_switcher_direction(event: &KeyEventLike, shortcuts: &Map<String, Value>, platform: Platform) -> Option<i8> {
    let shortcut = shortcuts.get("tabSwitcher").and_then(Value::as_str).unwrap_or("");
    if matches_shortcut(event, shortcut, platform) {
        return Some(1);
    }
    if event.shift && matches_shortcut(&KeyEventLike { shift: false, ..*event }, shortcut, platform) {
        return Some(-1);
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ev<'a>(key: &'a str, code: &'a str) -> KeyEventLike<'a> {
        KeyEventLike { key, code, ..KeyEventLike::default() }
    }

    #[test]
    fn records_like_vue() {
        let mac = Platform::Mac;
        assert_eq!(event_to_shortcut(&KeyEventLike { meta: true, ..ev("a", "KeyA") }, mac).as_deref(), Some("Mod+A"));
        assert_eq!(event_to_shortcut(&ev("a", "KeyA"), mac), None);
        assert_eq!(
            event_to_shortcut(&KeyEventLike { meta: true, shift: true, ..ev("?", "Slash") }, mac).as_deref(),
            Some("Shift+Mod+/")
        );
        assert_eq!(event_to_shortcut(&KeyEventLike { alt: true, ..ev("∑", "KeyW") }, mac).as_deref(), Some("Alt+W"));
        assert_eq!(event_to_shortcut(&ev("F5", "F5"), mac).as_deref(), Some("F5"));
        assert_eq!(event_to_shortcut(&KeyEventLike { ctrl: true, ..ev("Control", "ControlLeft") }, mac), None);
        assert!(matches_shortcut(
            &KeyEventLike { meta: true, shift: true, ..ev("{", "BracketLeft") },
            "Shift+Mod+[",
            mac
        ));
    }

    #[test]
    fn numpad_zoom_aliases() {
        let mac = Platform::Mac;
        assert!(is_zoom_in(&KeyEventLike { meta: true, ..ev("NumpadAdd", "NumpadAdd") }, None, mac));
        assert!(is_reset_zoom(&KeyEventLike { meta: true, ..ev("0", "Numpad0") }, None, mac));
        assert!(!is_reset_zoom(&KeyEventLike { meta: true, alt: true, ..ev("Numpad0", "Numpad0") }, None, mac));
    }
}
