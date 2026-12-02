//! The vim status line (`statusPanel` / `updateStatus` of `@replit/codemirror-vim`): the mode
//! (`--NORMAL--`, `--INSERT--`, `--VISUAL--`, `--VISUAL BLOCK--`, `--REPLACE--`, `(C-O)` after
//! `<C-o>`), the keys typed so far on the right, and in its place a message, a `/` `?` `:` prompt
//! or "recording @q".
//!
//! As in codemirror-vim, `V` and `<C-v>` both read `--VISUAL BLOCK--` (its mode-change handler
//! appends " block" for any sub-mode).

use gpui_kit::{div, prelude::*, AnyElement, App, FontWeight, SharedString};

use super::state::{PromptKind, VimGlobal, VimState};
use crate::editor::themes::{EditorChrome, EditorLook};
use crate::workspace::metrics::ds;

/// What the panel shows.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct StatusLine {
    /// `--NORMAL--` and the like.
    pub mode: String,
    /// `vim.status`: the keys of the command being typed.
    pub pending: String,
    /// A `showConfirm` message, shown instead of the mode.
    pub message: Option<String>,
    /// The message waits for a key ("Press ENTER or type command to continue").
    pub long_message: bool,
    /// An open prompt: prefix, text typed, description.
    pub prompt: Option<(String, String, Option<String>)>,
    /// `recording @q`.
    pub recording: Option<String>,
}

pub const PRESS_ENTER: &str = "Press ENTER or type command to continue";

impl StatusLine {
    /// The panel's `textContent` (what the fixture records).
    pub fn text(&self) -> String {
        if let Some(m) = &self.message {
            let mut s = m.clone();
            if self.long_message {
                s.push_str(PRESS_ENTER);
            }
            s.push_str(&self.pending);
            return s;
        }
        if let Some((prefix, _, desc)) = &self.prompt {
            return format!("{prefix}{}{}", desc.clone().unwrap_or_default(), self.pending);
        }
        if let Some(r) = &self.recording {
            return format!("{r}{}", self.pending);
        }
        format!("{}{}", self.mode, self.pending)
    }
}

/// The status line for `state`.
pub fn status_line(state: &VimState, g: &VimGlobal) -> StatusLine {
    let mut mode = state.mode_label.to_uppercase();
    if state.insert_mode_return {
        mode.push_str("(C-O)");
    }
    let prompt = state.prompt.as_ref().map(|p| {
        let desc = match p.kind {
            PromptKind::ReplaceConfirm => None,
            _ => p.desc.clone(),
        };
        (p.prefix.clone(), p.value.clone(), desc)
    });
    let recording = (g.macro_state.is_recording)
        .then(|| format!("recording @{}", g.macro_state.latest_register.clone().unwrap_or_default()));
    StatusLine {
        mode: format!("--{mode}--"),
        pending: state.status.clone(),
        message: state.notification.as_ref().map(|n| n.text.clone()),
        long_message: state.notification.as_ref().is_some_and(|n| n.long),
        prompt,
        recording,
    }
}

/// CodeMirror's `.cm-panels` colours (`@codemirror/view` base theme): `#f5f5f5` / black with a
/// `#ddd` top border in light themes, `#333338` / white with `#111` in dark ones.
fn panel_colors(dark: bool) -> (gpui_kit::Hsla, gpui_kit::Hsla, gpui_kit::Hsla) {
    let hex = |v: u32| gpui_kit::Hsla::from(gpui_kit::rgb(v));
    if dark {
        (hex(0x333338), hex(0xffffff), hex(0x111111))
    } else {
        (hex(0xf5f5f5), hex(0x000000), hex(0xdddddd))
    }
}

/// The panel (`.cm-vim-panel`: `padding: 0 10px`, monospace, `min-height: 1.3em`, flex).
pub fn render(line: &StatusLine, look: &EditorLook, chrome: Option<EditorChrome>, cx: &App) -> AnyElement {
    let dark = crate::theme::DbxTheme::get(cx).dark;
    let (bg, fg, border) = panel_colors(dark);
    let _ = chrome;
    let size = look.font_size;
    let mono: SharedString = "monospace".into();
    let row = div()
        .id("vim-status")
        .flex()
        .flex_row()
        .items_center()
        .w_full()
        .flex_shrink_0()
        .min_h(ds(size * 1.3))
        .px(ds(10.))
        .border_t_1()
        .border_color(border)
        .bg(bg)
        .text_color(fg)
        .font_family(mono)
        .text_size(ds(size));
    let pending = div().child(SharedString::from(line.pending.clone()));
    let body: AnyElement = if let Some(message) = &line.message {
        // `showConfirm`: red, `white-space: pre`.
        let red = gpui_kit::Hsla::from(gpui_kit::rgb(0xff0000));
        let mut col = div().flex().flex_col().flex_1().text_color(red);
        for l in message.split('\n') {
            col = col.child(div().child(SharedString::from(l.to_string())));
        }
        if line.long_message {
            col = col.child(div().text_color(fg).child(PRESS_ENTER));
        }
        col.into_any_element()
    } else if let Some((prefix, value, desc)) = &line.prompt {
        let muted = gpui_kit::Hsla::from(gpui_kit::rgb(0x888888));
        let caret = div().w(ds(1.)).h(ds(size)).bg(fg);
        let mut field = div()
            .flex()
            .flex_row()
            .items_center()
            .flex_1()
            .child(SharedString::from(prefix.clone()))
            .child(SharedString::from(value.clone()))
            .child(caret);
        if let Some(desc) = desc {
            field = field.child(div().flex_1()).child(div().text_color(muted).child(SharedString::from(desc.clone())));
        }
        field.into_any_element()
    } else if let Some(r) = &line.recording {
        div().flex_1().child(SharedString::from(r.clone())).into_any_element()
    } else {
        div().flex_1().font_weight(FontWeight::NORMAL).child(SharedString::from(line.mode.clone())).into_any_element()
    };
    row.child(body).child(pending).into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mode_text_follows_codemirror_vim() {
        let mut state = VimState::default();
        let g = VimGlobal::default();
        assert_eq!(status_line(&state, &g).text(), "--NORMAL--");
        state.mode_label = "visual block".into();
        assert_eq!(status_line(&state, &g).text(), "--VISUAL BLOCK--");
        state.mode_label = "normal".into();
        state.insert_mode_return = true;
        assert_eq!(status_line(&state, &g).text(), "--NORMAL(C-O)--");
        state.status = "2d".into();
        assert_eq!(status_line(&state, &g).text(), "--NORMAL(C-O)--2d");
    }
}
