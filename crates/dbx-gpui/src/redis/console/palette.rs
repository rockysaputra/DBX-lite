//! The terminal's theme colours. Vue writes them as literal hex values (`RedisKeyBrowser.vue:3498-3528`) and they
//! stay literal here, one place for the console and its completion menu (Task 3).

use gpui_kit::{rgb, rgba, Rgba};

/// `bg-[#171b21]`.
pub fn background() -> Rgba {
    rgb(0x171b21)
}

/// `text-[#d7ba7d]`: the prompt and the caret.
pub fn prompt() -> Rgba {
    rgb(0xd7ba7d)
}

/// `text-[#ff6b6b]`: an error output.
pub fn error() -> Rgba {
    rgb(0xff6b6b)
}

/// `bg-[#20262f]`: the completion menu.
pub fn menu_background() -> Rgba {
    rgb(0x20262f)
}

/// `bg-[#2b3440]`: the selected completion.
pub fn menu_selected() -> Rgba {
    rgb(0x2b3440)
}

/// `text-white`: the selected completion.
pub fn selected_text() -> Rgba {
    rgb(0xffffff)
}

/// `text-slate-200`.
pub fn text() -> Rgba {
    rgb(0xe2e8f0)
}

/// `text-slate-300`: an output.
pub fn output() -> Rgba {
    rgb(0xcbd5e1)
}

/// `text-slate-400`.
pub fn muted() -> Rgba {
    rgb(0x94a3b8)
}

/// `text-slate-500`: the input placeholder.
pub fn placeholder() -> Rgba {
    rgb(0x64748b)
}

/// `border-white/10`.
pub fn divider() -> Rgba {
    rgba(0xffffff1a)
}

/// `border-white/15`: the completion menu border.
pub fn menu_border() -> Rgba {
    rgba(0xffffff26)
}
