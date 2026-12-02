//! The density listbox and metrics (Task 2, `TSE:604-800`, `:4301-4333`).
//!
//! The editor keeps its own `localStructureDensity` (`TSE:693`), seeded from the
//! `structureEditorDensity` setting. A change writes the setting back (`persistStructureDensity`,
//! `TSE:792`) and reloads both grids' widths and metrics (`applyStructureDensityWidths`); a setting
//! changed elsewhere moves the local value (`TSE:816-824`).

use gpui_kit::component::h_flex;
use gpui_kit::{
    deferred, div, prelude::*, svg, AnyElement, Context, FocusHandle, KeyDownEvent, MouseButton, SharedString,
};
use serde_json::json;

use super::surface::StructureEditor;
use super::tab_strip::icon;
use crate::grid::settings::update_grid_setting;
use crate::i18n::t;
use crate::icons::IconName;
use crate::settings::editor::EditorSettingsView;
use crate::structure::grid_layout::{structure_density_metrics, StructureDensity, StructureDensityMetrics};
use crate::theme::{with_opacity, DbxTheme};
use crate::widgets::searchable_select::shadow_md;
use crate::workspace::metrics::ds;

/// The editor setting the density is persisted in (`settingsStore.ts:833`).
pub const STRUCTURE_DENSITY_SETTING: &str = "structureEditorDensity";

/// `structureEditorDensity` of the settings, Vue's default (`compact`, `settingsStore.ts:1071`) when
/// the value is missing or not one of the three (`normalizeStructureEditorDensity`, `:1169`).
pub fn density_from_settings(view: Option<&EditorSettingsView>) -> StructureDensity {
    view.and_then(|view| view.get(STRUCTURE_DENSITY_SETTING))
        .and_then(|value| value.as_str())
        .and_then(StructureDensity::parse)
        .unwrap_or_default()
}

/// What a key does to the density listbox (`onStructureDensityKeydown`, `TSE:756-783`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DensityKey {
    /// Not a listbox key.
    Ignored,
    /// Escape: the menu closes (no `preventDefault`).
    Close,
    /// Enter and Space: the menu toggles.
    Toggle,
    /// ArrowDown or ArrowUp on a closed menu: it opens.
    Open,
    /// ArrowDown or ArrowUp on an open menu: the neighbour is selected at once, with wrap, and the
    /// menu closes (`focusStructureDensityOption` calls `selectStructureDensity`).
    Select(StructureDensity),
}

/// The key name in GPUI's spelling (`down`, `escape`, ...) or the DOM's (`ArrowDown`, ...).
fn key_name(key: &str) -> String {
    match key.to_lowercase().as_str() {
        "arrowdown" => "down".to_string(),
        "arrowup" => "up".to_string(),
        "esc" => "escape".to_string(),
        " " => "space".to_string(),
        other => other.to_string(),
    }
}

/// `onStructureDensityKeydown` for a menu that is `open`. Vue handles no Home and End: they stay with
/// the button (the plan's tests list them, Vue wins).
pub fn density_key(open: bool, current: StructureDensity, key: &str) -> DensityKey {
    let step = |offset: isize| {
        let all = StructureDensity::ALL;
        let at = all.iter().position(|density| *density == current).unwrap_or(0) as isize;
        all[(at + offset).rem_euclid(all.len() as isize) as usize]
    };
    match key_name(key).as_str() {
        "escape" => DensityKey::Close,
        "down" if open => DensityKey::Select(step(1)),
        "up" if open => DensityKey::Select(step(-1)),
        "down" | "up" => DensityKey::Open,
        "enter" | "space" => DensityKey::Toggle,
        _ => DensityKey::Ignored,
    }
}

/// The density an arrow key selects on an open menu (`focusStructureDensityOption`, `TSE:750-754`);
/// `None` for every other key.
pub fn density_menu_key(current: StructureDensity, key: &str) -> Option<StructureDensity> {
    match density_key(true, current, key) {
        DensityKey::Select(density) => Some(density),
        _ => None,
    }
}

/// `structureDensityOptions` labels (`TSE:695-699`).
pub fn density_label_key(density: StructureDensity) -> &'static str {
    match density {
        StructureDensity::Compact => "structureEditor.densityCompact",
        StructureDensity::Standard => "structureEditor.densityStandard",
        StructureDensity::Comfortable => "structureEditor.densityComfortable",
    }
}

/// The density menu state.
pub struct DensityState {
    /// `localStructureDensity`.
    pub current: StructureDensity,
    /// The setting as last seen, so a setting that changed elsewhere is told from one this editor wrote.
    seen_setting: StructureDensity,
    /// `structureDensityMenuOpen`.
    pub menu_open: bool,
    /// The listbox button's focus (the keys of `onStructureDensityKeydown`).
    pub(super) focus: FocusHandle,
    /// How many times the metrics were pushed to the grids (`applyStructureDensityWidths`).
    pub(super) pushes: usize,
}

impl DensityState {
    pub(super) fn new(view: Option<&EditorSettingsView>, cx: &mut Context<StructureEditor>) -> Self {
        let setting = density_from_settings(view);
        // The listbox `<button>` is a Tab stop (`TSE:4305`).
        let focus = cx.focus_handle().tab_stop(true);
        Self { current: setting, seen_setting: setting, menu_open: false, focus, pushes: 0 }
    }
}

impl StructureEditor {
    /// `localStructureDensity`.
    pub fn density(&self) -> StructureDensity {
        self.density.current
    }

    /// `structureDensityMetric` (`TSE:694`).
    pub fn density_metrics(&self) -> &'static StructureDensityMetrics {
        structure_density_metrics(self.density.current)
    }

    /// How many times the density was pushed to the grids (test seam).
    pub fn density_pushes(&self) -> usize {
        self.density.pushes
    }

    pub fn density_menu_open(&self) -> bool {
        self.density.menu_open
    }

    /// `setStructureDensity` (`TSE:735-739`) with the two watchers of `TSE:816-846`: the setting is
    /// written back and both grids reload their widths and metrics.
    pub fn set_density(&mut self, density: StructureDensity, cx: &mut Context<Self>) {
        if density == self.density.current {
            return;
        }
        self.density.current = density;
        // `persistStructureDensity`: only when the setting differs.
        if density_from_settings(cx.try_global::<EditorSettingsView>()) != density {
            update_grid_setting(STRUCTURE_DENSITY_SETTING, json!(density.as_str()), cx);
        }
        self.density.seen_setting = density_from_settings(cx.try_global::<EditorSettingsView>());
        self.push_density(cx);
    }

    /// `selectStructureDensity` (`TSE:741-744`).
    pub fn select_density(&mut self, density: StructureDensity, cx: &mut Context<Self>) {
        self.set_density(density, cx);
        self.density.menu_open = false;
        cx.notify();
    }

    /// `toggleStructureDensityMenu` (`TSE:746`).
    pub fn toggle_density_menu(&mut self, cx: &mut Context<Self>) {
        self.density.menu_open = !self.density.menu_open;
        cx.notify();
    }

    pub fn close_density_menu(&mut self, cx: &mut Context<Self>) {
        if self.density.menu_open {
            self.density.menu_open = false;
            cx.notify();
        }
    }

    /// `applyStructureDensityWidths`: the grids take the new metrics and the widths stored for them.
    fn push_density(&mut self, cx: &mut Context<Self>) {
        self.density.pushes += 1;
        self.columns_density_changed(cx);
        self.indexes_density_changed(cx);
        cx.notify();
    }

    /// `watch(structureDensity)` (`TSE:816-824`), run when the editor draws: a setting changed
    /// elsewhere moves the local density.
    pub(super) fn sync_density_from_settings(&mut self, cx: &mut Context<Self>) {
        let setting = density_from_settings(cx.try_global::<EditorSettingsView>());
        if setting == self.density.seen_setting {
            return;
        }
        self.density.seen_setting = setting;
        if setting != self.density.current {
            self.density.current = setting;
            self.push_density(cx);
        }
    }

    /// `onStructureDensityKeydown` on the listbox button.
    fn on_density_key(&mut self, event: &KeyDownEvent, cx: &mut Context<Self>) {
        let key = event.keystroke.key.as_str();
        match density_key(self.density.menu_open, self.density.current, key) {
            DensityKey::Ignored => {}
            DensityKey::Close => self.close_density_menu(cx),
            DensityKey::Toggle => {
                self.toggle_density_menu(cx);
                cx.stop_propagation();
            }
            DensityKey::Open => {
                self.density.menu_open = true;
                cx.notify();
                cx.stop_propagation();
            }
            DensityKey::Select(density) => {
                self.select_density(density, cx);
                cx.stop_propagation();
            }
        }
    }

    /// The density control of the strip (`TSE:4302-4334`): the icon, the listbox button and its menu.
    pub(super) fn render_density_control(&mut self, theme: &DbxTheme, cx: &mut Context<Self>) -> AnyElement {
        let m = self.density_metrics();
        let current = self.density.current;
        let open = self.density.menu_open;
        let font = ds(m.font_size);
        let label: SharedString = t(cx, density_label_key(current));
        let button = h_flex()
            .id("structure-density")
            .debug_selector(|| "structure-density".into())
            .track_focus(&self.density.focus)
            .h(ds(m.control_height))
            .min_w(ds(76.))
            .items_center()
            .rounded(ds(6.))
            .border_1()
            .border_color(theme.border)
            .bg(theme.background)
            .pl(ds(m.control_padding_x))
            .text_size(font)
            .cursor_pointer()
            .hover({
                let muted = theme.muted;
                move |style| style.bg(muted)
            })
            // `focus-visible:border-ring/50`.
            .focus_visible({
                let ring = with_opacity(theme.ring, 0.5);
                move |style| style.border_color(ring)
            })
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, _, cx| this.on_density_key(event, cx)))
            .on_click(cx.listener(|this, event: &gpui_kit::ClickEvent, window, cx| {
                // Enter and Space already toggled on key down (`onStructureDensityKeydown` prevents the
                // button's own click), so the keyboard click that follows on key up is ignored.
                if matches!(event, gpui_kit::ClickEvent::Keyboard(_)) {
                    return;
                }
                this.density.focus.focus(window, cx);
                this.toggle_density_menu(cx);
            }))
            .child(div().flex_1().min_w_0().truncate().text_center().child(label))
            .child(
                div()
                    .w(ds(m.control_height))
                    .h_full()
                    .flex()
                    .items_center()
                    .justify_center()
                    .flex_shrink_0()
                    .child(svg().path(IconName::ChevronDown.path()).size(ds(m.icon_size)).opacity(0.5)),
            );
        let menu = open.then(|| {
            let options = StructureDensity::ALL.iter().map(|&density| {
                let active = density == current;
                let id = format!("structure-density-{}", density.as_str());
                div()
                    .id(SharedString::from(id.clone()))
                    .debug_selector(move || id.clone())
                    .h(ds(28.))
                    .w_full()
                    .flex()
                    .items_center()
                    .rounded(ds(6.))
                    .px(ds(6.))
                    .text_size(font)
                    .cursor_pointer()
                    .when(active, |option| option.bg(theme.accent).text_color(theme.accent_foreground))
                    .hover({
                        let (bg, fg) = (theme.accent, theme.accent_foreground);
                        move |style| style.bg(bg).text_color(fg)
                    })
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, _, _, cx| {
                            this.select_density(density, cx);
                            cx.stop_propagation();
                        }),
                    )
                    .child(t(cx, density_label_key(density)))
            });
            deferred(
                div()
                    .id("structure-density-menu")
                    .debug_selector(|| "structure-density-menu".into())
                    .absolute()
                    .right_0()
                    .top_full()
                    .mt(ds(4.))
                    .min_w_full()
                    .p(ds(4.))
                    .rounded(ds(6.))
                    .bg(theme.popover)
                    .text_color(theme.popover_foreground)
                    .border_1()
                    .border_color(with_opacity(theme.foreground, 0.1))
                    .shadow(shadow_md(cx))
                    .occlude()
                    .children(options),
            )
            .with_priority(1)
        });
        h_flex()
            .gap(ds(6.))
            .items_center()
            .child(icon(IconName::SlidersHorizontal, m.icon_size, theme.muted_foreground))
            .child(
                div()
                    .id("structure-density-wrap")
                    .relative()
                    .on_mouse_down_out(cx.listener(|this, _, _, cx| this.close_density_menu(cx)))
                    .child(button)
                    .children(menu),
            )
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn view(value: Option<serde_json::Value>) -> EditorSettingsView {
        let mut view = EditorSettingsView::defaults();
        if let Some(value) = value {
            view.set_raw(STRUCTURE_DENSITY_SETTING, value);
        }
        view
    }

    #[test]
    fn density_defaults_to_compact_and_parses_vue_values() {
        assert_eq!(density_from_settings(None), StructureDensity::Compact);
        assert_eq!(density_from_settings(Some(&view(None))), StructureDensity::Compact);
        for (text, density) in [
            ("compact", StructureDensity::Compact),
            ("standard", StructureDensity::Standard),
            ("comfortable", StructureDensity::Comfortable),
        ] {
            assert_eq!(density_from_settings(Some(&view(Some(json!(text))))), density);
        }
        // `normalizeStructureEditorDensity`: any other value is the default.
        assert_eq!(density_from_settings(Some(&view(Some(json!("Standard"))))), StructureDensity::Compact);
        assert_eq!(density_from_settings(Some(&view(Some(json!(3))))), StructureDensity::Compact);
        assert_eq!(density_from_settings(Some(&view(Some(json!(null))))), StructureDensity::Compact);
    }

    #[test]
    fn density_keys_match_vue() {
        use StructureDensity::{Comfortable, Compact, Standard};
        // TSE:761-777: ArrowDown/ArrowUp on a closed menu open it; on an open one they select the
        // neighbour with wrap (TSE:750-754).
        assert_eq!(density_key(false, Compact, "ArrowDown"), DensityKey::Open);
        assert_eq!(density_key(false, Compact, "ArrowUp"), DensityKey::Open);
        assert_eq!(density_key(true, Compact, "ArrowDown"), DensityKey::Select(Standard));
        assert_eq!(density_key(true, Standard, "down"), DensityKey::Select(Comfortable));
        assert_eq!(density_key(true, Comfortable, "ArrowDown"), DensityKey::Select(Compact), "wraps forward");
        assert_eq!(density_key(true, Compact, "ArrowUp"), DensityKey::Select(Comfortable), "wraps back");
        assert_eq!(density_key(true, Standard, "up"), DensityKey::Select(Compact));
        // TSE:757-760, :779-782.
        assert_eq!(density_key(true, Compact, "Escape"), DensityKey::Close);
        assert_eq!(density_key(false, Compact, "escape"), DensityKey::Close);
        assert_eq!(density_key(true, Compact, "Enter"), DensityKey::Toggle);
        assert_eq!(density_key(false, Compact, " "), DensityKey::Toggle);
        assert_eq!(density_key(false, Compact, "space"), DensityKey::Toggle);
        // Vue binds no Home and End on the listbox.
        assert_eq!(density_key(true, Standard, "Home"), DensityKey::Ignored);
        assert_eq!(density_key(true, Standard, "End"), DensityKey::Ignored);
        assert_eq!(density_key(true, Standard, "a"), DensityKey::Ignored);

        assert_eq!(density_menu_key(Compact, "ArrowDown"), Some(Standard));
        assert_eq!(density_menu_key(Compact, "ArrowUp"), Some(Comfortable));
        assert_eq!(density_menu_key(Compact, "Escape"), None);
        assert_eq!(density_menu_key(Compact, "Home"), None);
    }

    #[test]
    fn density_labels_are_the_vue_keys() {
        assert_eq!(density_label_key(StructureDensity::Compact), "structureEditor.densityCompact");
        assert_eq!(density_label_key(StructureDensity::Standard), "structureEditor.densityStandard");
        assert_eq!(density_label_key(StructureDensity::Comfortable), "structureEditor.densityComfortable");
    }
}
