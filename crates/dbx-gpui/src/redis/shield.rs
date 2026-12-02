//! `blockDangerousRedisCommands` (`App.vue:783`, R5): one window-wide switch, default on, memory only. The toolbar
//! button, the console and the query-tab guard read the same value.

use gpui_kit::{App, Global};

pub struct RedisShield(bool);

impl Global for RedisShield {}

/// The shield is on when nobody has set it.
pub fn shield_on(cx: &App) -> bool {
    cx.try_global::<RedisShield>().is_none_or(|shield| shield.0)
}

pub fn set_shield(on: bool, cx: &mut App) {
    cx.set_global(RedisShield(on));
    cx.refresh_windows();
}

/// Flips the shield and returns the new state.
pub fn toggle_shield(cx: &mut App) -> bool {
    let next = !shield_on(cx);
    set_shield(next, cx);
    next
}
