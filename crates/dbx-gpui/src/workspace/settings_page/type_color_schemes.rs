//! The data-grid type-colour scheme dialog, `components/grid/DataGridTypeColorSchemeDialog.vue`
//! (opened by the Data tab's "Configure" button, `SD:6893`).
//!
//! Everything edits a buffer ([`SchemeModel`]); nothing reaches the settings draft until Done
//! (`handleDone`), and Cancel drops it. A scheme holds one palette of the nine type kinds
//! ([`TYPE_COLOR_KEYS`]); the built-in light or dark palette (`defaultDataGridTypeColors(isDark)`)
//! previews the auto entry and seeds new schemes. P2.5's resolver (`grid::settings`) paints the
//! grid from the stored `dataGridTypeColorSchemes` and `activeDataGridTypeColorSchemeId`.
//!
//! The colour picker is the theme customizer's basic-colour palette plus the hex field, not
//! `ColorSpectrumPicker`'s spectrum (parity-gaps, "Settings page").

use crate::workspace::metrics::{ds, ds_px_cx, rem_px};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::{h_flex, v_flex};
use gpui_kit::{Entity, Subscription};
use serde_json::{json, Map, Value};

use super::theme_customizer::BASIC_COLORS;
use super::*;
use crate::editor::themes::parse_css_color;
use crate::settings::normalize::{
    is_hex_color, type_color_schemes, DEFAULT_TYPE_COLORS_DARK, DEFAULT_TYPE_COLORS_LIGHT, TYPE_COLOR_KEYS,
    TYPE_COLOR_SCHEME_AUTO_ID,
};
use crate::workspace::text_xs;

/// `typeColorItems`: the kind, its label key and the sample text, in the dialog's order.
pub const TYPE_COLOR_ITEMS: [(&str, &str, &str); 9] = [
    ("integer", "settings.dataGridTypeColorInteger", "42"),
    ("numeric", "settings.dataGridTypeColorNumeric", "3.14"),
    ("string", "settings.dataGridTypeColorString", "'text'"),
    ("boolean", "settings.dataGridTypeColorBoolean", "true"),
    ("temporal", "settings.dataGridTypeColorTemporal", "2026-08-17"),
    ("structured", "settings.dataGridTypeColorStructured", "{\"a\": 1}"),
    ("identifier", "settings.dataGridTypeColorIdentifier", "9f8e-4c1a"),
    ("binary", "settings.dataGridTypeColorBinary", "0x1F8B"),
    ("spatial", "settings.dataGridTypeColorSpatial", "POINT(0 0)"),
];

/// `defaultDataGridTypeColors(isDark)`.
pub fn default_colors(dark: bool) -> [String; 9] {
    let source = if dark { DEFAULT_TYPE_COLORS_DARK } else { DEFAULT_TYPE_COLORS_LIGHT };
    source.map(str::to_string)
}

/// One scheme of the buffer (`DataGridTypeColorScheme`).
#[derive(Clone, Debug, PartialEq)]
pub struct Scheme {
    pub id: String,
    pub name: String,
    pub colors: [String; 9],
}

impl Scheme {
    fn from_value(value: &Value) -> Option<Scheme> {
        let object = value.as_object()?;
        let colors = object.get("colors").and_then(Value::as_object)?;
        let mut out: [String; 9] = default_colors(false);
        for (slot, key) in out.iter_mut().zip(TYPE_COLOR_KEYS) {
            if let Some(color) = colors.get(key).and_then(Value::as_str) {
                *slot = color.to_string();
            }
        }
        Some(Scheme {
            id: object.get("id")?.as_str()?.to_string(),
            name: object.get("name")?.as_str()?.to_string(),
            colors: out,
        })
    }

    /// The scheme as stored, colours through `normalizeDataGridTypeColors` (`handleDone`).
    pub fn to_value(&self) -> Value {
        let mut colors = Map::new();
        for (key, color) in TYPE_COLOR_KEYS.iter().zip(&self.colors) {
            let color =
                if is_hex_color(color) { color.clone() } else { DEFAULT_TYPE_COLORS_LIGHT[colors.len()].to_string() };
            colors.insert(key.to_string(), Value::from(color));
        }
        json!({ "id": self.id, "name": self.name, "colors": colors })
    }
}

/// The dialog's edit buffer: `localSchemes`, `activeEditId` and the rename state.
#[derive(Clone, Debug)]
pub struct SchemeModel {
    pub schemes: Vec<Scheme>,
    pub active_id: String,
    /// `renamingId` and `renamingName`.
    pub renaming: Option<(String, String)>,
    /// `isDark`.
    pub dark: bool,
}

impl SchemeModel {
    /// The buffer for the stored schemes and the active id (`cloneDataGridTypeColorSchemes`).
    pub fn new(schemes: &Value, active_id: &str, dark: bool) -> Self {
        let schemes = type_color_schemes(Some(schemes)).iter().filter_map(Scheme::from_value).collect();
        SchemeModel { schemes, active_id: active_id.to_string(), renaming: None, dark }
    }

    /// `isFollowingTheme`: the auto entry is a sentinel with no editable colours.
    pub fn following_theme(&self) -> bool {
        self.active_id == TYPE_COLOR_SCHEME_AUTO_ID
    }

    pub fn active(&self) -> Option<&Scheme> {
        self.schemes.iter().find(|s| s.id == self.active_id)
    }

    fn active_mut(&mut self) -> Option<&mut Scheme> {
        let id = self.active_id.clone();
        self.schemes.iter_mut().find(|s| s.id == id)
    }

    /// `displayedColors`: the active scheme's, else the built-in palette.
    pub fn displayed_colors(&self) -> [String; 9] {
        self.active().map_or_else(|| default_colors(self.dark), |s| s.colors.clone())
    }

    /// `activeDataGridTypeColorSchemeName`'s source: the name of the active entry.
    pub fn select_label(&self, auto_label: &str) -> String {
        self.active().map_or_else(|| auto_label.to_string(), |s| s.name.clone())
    }

    /// `type-colors-<ms>`, bumped while taken.
    fn new_id(&self, now_ms: u128) -> String {
        let mut ms = now_ms;
        loop {
            let id = format!("type-colors-{ms}");
            if self.schemes.iter().all(|s| s.id != id) {
                return id;
            }
            ms += 1;
        }
    }

    /// `updateColor`: only `#rrggbb` is taken, stored lower case. Returns whether the colour changed.
    pub fn update_color(&mut self, index: usize, value: &str) -> bool {
        let trimmed = crate::query::rules::js_trim(value);
        if !is_hex_color(trimmed) || index >= 9 {
            return false;
        }
        match self.active_mut() {
            Some(scheme) => {
                scheme.colors[index] = trimmed.to_lowercase();
                true
            }
            None => false,
        }
    }

    /// `selectScheme`.
    pub fn select(&mut self, id: &str) {
        self.active_id = id.to_string();
    }

    /// `addScheme`: a new scheme seeded from what is on screen, named `<default name> <count + 1>`.
    pub fn add(&mut self, default_name: &str, now_ms: u128) {
        let id = self.new_id(now_ms);
        let scheme = Scheme {
            id: id.clone(),
            name: format!("{default_name} {}", self.schemes.len() + 1),
            colors: self.displayed_colors(),
        };
        self.schemes.push(scheme);
        self.active_id = id;
    }

    /// `duplicateScheme`.
    pub fn duplicate(&mut self, copy_suffix: &str, now_ms: u128) {
        let Some(scheme) = self.active().cloned() else { return };
        let id = self.new_id(now_ms);
        self.schemes.push(Scheme {
            id: id.clone(),
            name: format!("{}{copy_suffix}", scheme.name),
            colors: scheme.colors,
        });
        self.active_id = id;
    }

    /// `deleteScheme`: back to the auto entry.
    pub fn delete(&mut self) {
        let Some(id) = self.active().map(|s| s.id.clone()) else { return };
        self.schemes.retain(|s| s.id != id);
        self.active_id = TYPE_COLOR_SCHEME_AUTO_ID.to_string();
    }

    /// `resetScheme`.
    pub fn reset(&mut self) {
        let colors = default_colors(self.dark);
        if let Some(scheme) = self.active_mut() {
            scheme.colors = colors;
        }
    }

    /// `startRename`.
    pub fn start_rename(&mut self) {
        if let Some(scheme) = self.active() {
            self.renaming = Some((scheme.id.clone(), scheme.name.clone()));
        }
    }

    /// `confirmRename`: a blank name keeps the old one.
    pub fn confirm_rename(&mut self, name: &str) {
        let Some((id, _)) = self.renaming.take() else { return };
        let name = crate::query::rules::js_trim(name);
        if name.is_empty() {
            return;
        }
        if let Some(scheme) = self.schemes.iter_mut().find(|s| s.id == id) {
            scheme.name = name.to_string();
        }
    }

    /// `handleDone`'s payload: the normalized schemes and the active id.
    pub fn done(&self) -> (Value, String) {
        (Value::Array(self.schemes.iter().map(Scheme::to_value).collect()), self.active_id.clone())
    }
}

/// What the dialog tells the Data tab.
pub enum TypeColorSchemeEvent {
    /// `emit("change", schemes, activeId)` and `update:open(false)`.
    Done(Value, String),
    /// `update:open(false)`.
    Close,
}

pub struct TypeColorSchemeDialog {
    pub model: SchemeModel,
    select_open: bool,
    select_bounds: Rc<Cell<Bounds<Pixels>>>,
    /// The colour row whose palette is open.
    palette: Option<usize>,
    rename_input: Entity<InputState>,
    hex_inputs: Vec<Entity<InputState>>,
    focus: FocusHandle,
    _subscriptions: Vec<Subscription>,
}

impl EventEmitter<TypeColorSchemeEvent> for TypeColorSchemeDialog {}

fn now_ms() -> u128 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis())
}

impl TypeColorSchemeDialog {
    pub fn new(schemes: &Value, active_id: &str, dark: bool, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let model = SchemeModel::new(schemes, active_id, dark);
        let rename_input = cx.new(|cx| InputState::new(window, cx));
        let mut subscriptions =
            vec![cx.subscribe_in(&rename_input, window, |this, input, event: &InputEvent, window, cx| {
                if matches!(event, InputEvent::PressEnter { .. }) {
                    let name = input.read(cx).value().to_string();
                    this.model.confirm_rename(&name);
                    this.sync_inputs(window, cx);
                }
            })];
        let colors = model.displayed_colors();
        let mut hex_inputs = Vec::new();
        for (index, color) in colors.into_iter().enumerate() {
            let input = cx.new(|cx| InputState::new(window, cx).default_value(color));
            // `@change`: the text is taken on blur or Enter; anything but `#rrggbb` goes back.
            subscriptions.push(cx.subscribe_in(&input, window, move |this, input, event: &InputEvent, window, cx| {
                if matches!(event, InputEvent::Blur | InputEvent::PressEnter { .. }) {
                    let text = input.read(cx).value().to_string();
                    this.model.update_color(index, &text);
                    this.sync_inputs(window, cx);
                }
            }));
            hex_inputs.push(input);
        }
        let focus = cx.focus_handle();
        window.focus(&focus, cx);
        TypeColorSchemeDialog {
            model,
            select_open: false,
            select_bounds: Rc::new(Cell::new(Bounds::default())),
            palette: None,
            rename_input,
            hex_inputs,
            focus,
            _subscriptions: subscriptions,
        }
    }

    /// Puts the model's colours and rename text into the inputs.
    fn sync_inputs(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let colors = self.model.displayed_colors();
        for (input, color) in self.hex_inputs.iter().zip(colors) {
            if input.read(cx).value().as_ref() != color {
                input.update(cx, |input, cx| input.set_value(color, window, cx));
            }
        }
        cx.notify();
    }

    fn done(&mut self, cx: &mut Context<Self>) {
        let (schemes, active) = self.model.done();
        cx.emit(TypeColorSchemeEvent::Done(schemes, active));
    }

    fn start_rename(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.model.start_rename();
        let name = self.model.renaming.as_ref().map(|(_, n)| n.clone()).unwrap_or_default();
        self.rename_input.update(cx, |input, cx| {
            input.set_value(name, window, cx);
            input.focus(window, cx);
        });
        cx.notify();
    }

    fn edit(&mut self, window: &mut Window, cx: &mut Context<Self>, f: impl FnOnce(&mut SchemeModel)) {
        f(&mut self.model);
        self.palette = None;
        self.sync_inputs(window, cx);
    }
}

/// `Button variant="outline" size="sm" class="h-9"` with an icon.
fn icon_button(
    id: &'static str,
    icon: IconName,
    enabled: bool,
    title: SharedString,
    theme: &DbxTheme,
) -> Stateful<Div> {
    let (border, background, hover) = outline_colors(theme);
    h_flex()
        .id(id)
        .debug_selector(move || id.into())
        .flex_shrink_0()
        .h(ds(36.))
        .px(ds(10.))
        .justify_center()
        .rounded(theme.radius_md)
        .border_1()
        .border_color(border)
        .bg(background)
        .tooltip(move |window, cx| gpui_kit::component::tooltip::Tooltip::new(title.clone()).build(window, cx))
        .when(enabled, |b| b.hover(move |s| s.bg(hover)))
        .when(!enabled, |b| b.opacity(0.5))
        .child(svg().path(icon.path()).size(ds(16.)).text_color(theme.foreground))
}

impl TypeColorSchemeDialog {
    fn render_select_menu(
        &self,
        viewport: Size<Pixels>,
        theme: &DbxTheme,
        cx: &mut Context<Self>,
    ) -> Option<impl IntoElement> {
        if !self.select_open {
            return None;
        }
        let anchor = self.select_bounds.get();
        let (surface, border, shadow) = menu_chrome(theme);
        let (hover_bg, hover_fg) = if theme.dark {
            (gpui_kit::rgba(0xffffff1f), gpui_kit::rgb(0xf5f5f5))
        } else {
            (gpui_kit::rgba(0x17171714), gpui_kit::rgb(0x171717))
        };
        let foreground = theme.popover_foreground;
        let mut entries: Vec<(String, String)> =
            vec![(TYPE_COLOR_SCHEME_AUTO_ID.to_string(), t(cx, "settings.dataGridTypeColorSchemeAuto").to_string())];
        entries.extend(self.model.schemes.iter().map(|s| (s.id.clone(), s.name.clone())));
        let rows = entries.into_iter().enumerate().map(|(index, (id, name))| {
            let selected = id == self.model.active_id;
            let selector = format!("settings-type-color-option-{id}");
            text_sm(h_flex())
                .id(("settings-type-color-option", index))
                .debug_selector(move || selector.clone())
                .relative()
                .w_full()
                .py(ds(6.))
                .pl_2()
                .pr(ds(32.))
                .rounded(theme.radius_md)
                .text_color(foreground)
                .hover(move |s| s.bg(hover_bg).text_color(hover_fg))
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.select_open = false;
                    this.edit(window, cx, |m| m.select(&id));
                }))
                .child(div().min_w_0().truncate().child(name))
                .when(selected, |row| {
                    row.child(
                        svg()
                            .path(IconName::Check.path())
                            .absolute()
                            .right(ds(8.))
                            .size(ds(16.))
                            .text_color(foreground),
                    )
                })
        });
        Some(
            deferred(
                anchored().position(point(px(0.), px(0.))).child(
                    div()
                        .id("settings-type-color-select-backdrop")
                        .w(viewport.width)
                        .h(viewport.height)
                        .occlude()
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(|this, _, _, cx| {
                                this.select_open = false;
                                cx.notify();
                            }),
                        )
                        .child(
                            v_flex()
                                .id("settings-type-color-select-menu")
                                .debug_selector(|| "settings-type-color-select-menu".into())
                                .absolute()
                                .left(anchor.origin.x)
                                .top(anchor.bottom() + ds_px_cx(4., cx))
                                .min_w(anchor.size.width)
                                .max_h(ds(384.))
                                .overflow_y_scroll()
                                .p_1()
                                .rounded(theme.radius_md)
                                .border_1()
                                .border_color(border)
                                .bg(surface)
                                .shadow(vec![BoxShadow {
                                    color: hsla(shadow),
                                    offset: point(px(0.), ds_px_cx(12., cx)),
                                    blur_radius: ds_px_cx(32., cx),
                                    spread_radius: px(0.),
                                    inset: false,
                                }])
                                .occlude()
                                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                                .children(rows),
                        ),
                ),
            )
            .with_priority(5),
        )
    }

    fn render_palette(&self, index: usize, theme: &DbxTheme, cx: &mut Context<Self>) -> impl IntoElement {
        let rows = BASIC_COLORS.iter().map(|row| {
            h_flex().gap_1().children(row.iter().map(|color| {
                let color: &'static str = color;
                div()
                    .id(SharedString::from(format!("settings-type-color-basic-{index}-{color}")))
                    .debug_selector(move || format!("settings-type-color-basic-{index}-{color}"))
                    .size(ds(20.))
                    .rounded(ds(2.))
                    .border_1()
                    .border_color(with_opacity(theme.border, 0.5))
                    .bg(parse_css_color(color).unwrap_or(gpui_kit::rgb(0)))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.edit(window, cx, |m| {
                            m.update_color(index, color);
                        });
                    }))
            }))
        });
        v_flex()
            .absolute()
            .right_0()
            .top_full()
            .mt_1()
            .p_2()
            .rounded(theme.radius_lg)
            .border_1()
            .border_color(theme.border)
            .bg(theme.popover)
            .occlude()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(v_flex().gap_1().children(rows))
    }

    fn render_dialog(&mut self, viewport: Size<Pixels>, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = DbxTheme::get(cx);
        let overlay = if theme.dark { with_opacity(theme.background, 0.7) } else { gpui_kit::rgba(0x00000040) };
        let rem = rem_px(cx);
        let shadow = |y: f32, blur: f32, spread: f32| BoxShadow {
            color: gpui_kit::rgba(0x0000001a).into(),
            offset: point(px(0.), ds(y).to_pixels(rem)),
            blur_radius: ds(blur).to_pixels(rem),
            spread_radius: ds(spread).to_pixels(rem),
            inset: false,
        };
        let following = self.model.following_theme();
        let colors = self.model.displayed_colors();
        let (border, background, hover) = outline_colors(&theme);
        let auto_label = t(cx, "settings.dataGridTypeColorSchemeAuto").to_string();

        // Scheme selector + management (`flex items-end gap-2`).
        let anchor = self.select_bounds.clone();
        let trigger = div()
            .id("settings-type-color-select")
            .debug_selector(|| "settings-type-color-select".into())
            .relative()
            .w_full()
            .on_click(cx.listener(|this, _, _, cx| {
                this.select_open = !this.select_open;
                cx.notify();
            }))
            .child(super::appearance::select_trigger(
                div().min_w_0().truncate().child(self.model.select_label(&auto_label)),
                6.,
                &theme,
            ))
            .child(
                canvas(move |bounds, _, _| anchor.set(bounds), |_, _, _, _| {}).absolute().top_0().left_0().size_full(),
            );
        let manage = h_flex()
            .items_end()
            .gap_2()
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .gap_2()
                    .child(label(t(cx, "settings.dataGridTypeColorScheme")))
                    .child(trigger),
            )
            .child(
                icon_button(
                    "settings-type-color-add",
                    IconName::Plus,
                    true,
                    t(cx, "settings.dataGridTypeColorSchemeAdd"),
                    &theme,
                )
                .on_click(cx.listener(|this, _, window, cx| {
                    let name = t(cx, "settings.dataGridTypeColorSchemeDefaultName").to_string();
                    this.edit(window, cx, |m| m.add(&name, now_ms()));
                })),
            )
            .child(
                icon_button(
                    "settings-type-color-duplicate",
                    IconName::Copy,
                    !following,
                    t(cx, "settings.dataGridTypeColorSchemeDuplicate"),
                    &theme,
                )
                .when(!following, |b| {
                    b.on_click(cx.listener(|this, _, window, cx| {
                        let suffix = t(cx, "settings.dataGridTypeColorSchemeCopySuffix").to_string();
                        this.edit(window, cx, |m| m.duplicate(&suffix, now_ms()));
                    }))
                }),
            )
            .child(
                icon_button(
                    "settings-type-color-rename",
                    IconName::Pencil,
                    !following,
                    t(cx, "settings.dataGridTypeColorSchemeRename"),
                    &theme,
                )
                .when(!following, |b| b.on_click(cx.listener(|this, _, window, cx| this.start_rename(window, cx)))),
            )
            .child(
                icon_button(
                    "settings-type-color-delete",
                    IconName::Trash2,
                    !following,
                    t(cx, "settings.dataGridTypeColorSchemeDelete"),
                    &theme,
                )
                .when(!following, |b| {
                    b.on_click(cx.listener(|this, _, window, cx| this.edit(window, cx, |m| m.delete())))
                }),
            );

        let rename = self.model.renaming.is_some().then(|| {
            let (primary_bg, primary_fg) = (theme.primary, theme.primary_foreground);
            h_flex()
                .items_center()
                .gap_2()
                .child(div().flex_1().child(Input::new(&self.rename_input).h(ds(32.)).text_size(ds(14.))))
                .child(
                    text_sm(h_flex())
                        .id("settings-type-color-rename-confirm")
                        .debug_selector(|| "settings-type-color-rename-confirm".into())
                        .h(ds(28.))
                        .px(ds(10.))
                        .rounded(theme.radius_md)
                        .bg(primary_bg)
                        .text_color(primary_fg)
                        .font_weight(FontWeight::MEDIUM)
                        .child(t(cx, "settings.dataGridTypeColorSchemeRenameConfirm"))
                        .on_click(cx.listener(|this, _, window, cx| {
                            let name = this.rename_input.read(cx).value().to_string();
                            this.edit(window, cx, |m| m.confirm_rename(&name));
                        })),
                )
        });

        let auto_hint = following.then(|| {
            h_flex()
                .justify_between()
                .gap_4()
                .rounded(theme.radius_md)
                .border_1()
                .border_color(theme.border)
                .bg(with_opacity(theme.muted, 0.2))
                .px_3()
                .py_2()
                // `<p>` shrinks and wraps beside the `shrink-0` button.
                .child(
                    super::appearance::hint(t(cx, "settings.dataGridTypeColorSchemeAutoHint"), &theme)
                        .flex_1()
                        .min_w_0(),
                )
                .child(
                    text_xs(h_flex())
                        .id("settings-type-color-create-from-current")
                        .debug_selector(|| "settings-type-color-create-from-current".into())
                        .flex_shrink_0()
                        .h(ds(28.))
                        .px(ds(10.))
                        .rounded(theme.radius_md)
                        .border_1()
                        .border_color(border)
                        .bg(background)
                        .hover(move |s| s.bg(hover))
                        .font_weight(FontWeight::MEDIUM)
                        .child(t(cx, "settings.dataGridTypeColorSchemeCreateFromCurrent"))
                        .on_click(cx.listener(|this, _, window, cx| {
                            let name = t(cx, "settings.dataGridTypeColorSchemeDefaultName").to_string();
                            this.edit(window, cx, |m| m.add(&name, now_ms()));
                        })),
                )
        });

        // Colour rows (`grid gap-2 sm:grid-cols-2`, 60 % opacity while following the theme).
        let mono = crate::theme::grid_font(cx).family;
        let two_columns = viewport.width >= ds_px_cx(super::navigation::SM_BREAKPOINT, cx);
        let cells: Vec<Div> = TYPE_COLOR_ITEMS
            .iter()
            .enumerate()
            .map(|(index, (_, label_key, sample))| {
                let color = parse_css_color(&colors[index]).unwrap_or(gpui_kit::rgb(0));
                let palette_open = self.palette == Some(index) && !following;
                let swatch = div()
                    .id(("settings-type-color-swatch", index))
                    .debug_selector(move || format!("settings-type-color-swatch-{index}"))
                    .relative()
                    .size(ds(24.))
                    .flex_shrink_0()
                    .rounded(ds(4.))
                    .border_1()
                    .border_color(theme.border)
                    .bg(color)
                    .when(!following, |s| {
                        s.on_click(cx.listener(move |this, _, _, cx| {
                            this.palette = if this.palette == Some(index) { None } else { Some(index) };
                            cx.notify();
                        }))
                    })
                    .when(following, |s| s.cursor_not_allowed());
                h_flex()
                    .relative()
                    .gap_2()
                    .rounded(theme.radius_md)
                    .border_1()
                    .border_color(theme.border)
                    .px_2()
                    .py(ds(6.))
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .child(text_xs(div()).truncate().font_weight(FontWeight::MEDIUM).child(t(cx, label_key)))
                            .child(
                                text_xs(div()).truncate().font_family(mono.clone()).text_color(color).child(*sample),
                            ),
                    )
                    .child(
                        div()
                            .id(("settings-type-color-hex", index))
                            .debug_selector(move || format!("settings-type-color-hex-{index}"))
                            .w(ds(74.))
                            .flex_shrink_0()
                            .child(
                                Input::new(&self.hex_inputs[index])
                                    .h(ds(24.))
                                    .text_size(ds(12.))
                                    .font_family(mono.clone())
                                    .disabled(following),
                            ),
                    )
                    .child(swatch)
                    .children(palette_open.then(|| self.render_palette(index, &theme, cx)))
            })
            .collect();
        let mut grid = v_flex().gap_2().when(following, |g| g.opacity(0.6));
        let mut cells = cells.into_iter().peekable();
        let columns = if two_columns { 2 } else { 1 };
        while cells.peek().is_some() {
            grid = grid.child(
                h_flex().items_stretch().gap_2().children(cells.by_ref().take(columns).map(|c| c.flex_1().min_w_0())),
            );
        }

        let footer = h_flex()
            .mx(ds(-16.))
            .mb(ds(-16.))
            .p_4()
            .gap_2()
            .border_t_1()
            .border_color(theme.border)
            .bg(with_opacity(theme.muted, 0.5))
            .child(
                text_sm(h_flex())
                    .id("settings-type-color-reset")
                    .debug_selector(|| "settings-type-color-reset".into())
                    .mr_auto()
                    .h(ds(32.))
                    .px(ds(10.))
                    .gap(ds(6.))
                    .rounded(theme.radius_md)
                    .border_1()
                    .border_color(border)
                    .bg(background)
                    .font_weight(FontWeight::MEDIUM)
                    .when(following, |b| b.opacity(0.5))
                    .when(!following, |b| {
                        b.hover(move |s| s.bg(hover))
                            .on_click(cx.listener(|this, _, window, cx| this.edit(window, cx, |m| m.reset())))
                    })
                    .child(svg().path(IconName::RotateCcw.path()).size(ds(16.)).text_color(theme.foreground))
                    .child(t(cx, "settings.dataGridTypeColorSchemeReset")),
            )
            .child(
                text_sm(h_flex())
                    .id("settings-type-color-cancel")
                    .debug_selector(|| "settings-type-color-cancel".into())
                    .h(ds(32.))
                    .px(ds(10.))
                    .rounded(theme.radius_md)
                    .border_1()
                    .border_color(border)
                    .bg(background)
                    .hover(move |s| s.bg(hover))
                    .font_weight(FontWeight::MEDIUM)
                    .child(t(cx, "settings.cancel"))
                    .on_click(cx.listener(|_, _, _, cx| cx.emit(TypeColorSchemeEvent::Close))),
            )
            .child(
                text_sm(h_flex())
                    .id("settings-type-color-done")
                    .debug_selector(|| "settings-type-color-done".into())
                    .h(ds(32.))
                    .px(ds(10.))
                    .rounded(theme.radius_md)
                    .bg(theme.primary)
                    .text_color(theme.primary_foreground)
                    .font_weight(FontWeight::MEDIUM)
                    .child(t(cx, "settings.dataGridTypeColorSchemeDone"))
                    .on_click(cx.listener(|this, _, _, cx| this.done(cx))),
            );

        let select_menu = self.render_select_menu(viewport, &theme, cx);
        let content = v_flex()
            .id("settings-type-color-dialog")
            .debug_selector(|| "settings-type-color-dialog".into())
            .track_focus(&self.focus)
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, _, cx| {
                if event.keystroke.key == "escape" {
                    if this.model.renaming.is_some() {
                        this.model.renaming = None;
                        cx.notify();
                    } else {
                        cx.emit(TypeColorSchemeEvent::Close);
                    }
                }
            }))
            .relative()
            .w_full()
            .max_w(ds(672.))
            .max_h(viewport.height * 0.9)
            .overflow_hidden()
            .gap_4()
            .p_4()
            .rounded(theme.radius_lg)
            .border_1()
            .border_color(theme.border)
            .bg(theme.popover)
            .text_color(theme.popover_foreground)
            .text_size(ds(14.))
            .line_height(ds(20.))
            .shadow(vec![shadow(10., 15., -3.), shadow(4., 6., -4.)])
            .occlude()
            .child(
                div()
                    .text_size(ds(16.))
                    .line_height(ds(16.))
                    .font_weight(FontWeight::MEDIUM)
                    .child(t(cx, "settings.dataGridTypeColorSchemeTitle")),
            )
            .child(
                v_flex()
                    .gap_4()
                    .child(super::appearance::hint(t(cx, "settings.dataGridTypeColorSchemeDescription"), &theme))
                    .child(manage)
                    .children(rename)
                    .children(auto_hint)
                    .child(grid),
            )
            .child(footer);
        deferred(
            anchored().position(point(px(0.), px(0.))).child(
                h_flex()
                    .id("settings-type-color-overlay")
                    .w(viewport.width)
                    .h(viewport.height)
                    .p_4()
                    .justify_center()
                    .items_center()
                    .bg(overlay)
                    .occlude()
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .child(content)
                    .children(select_menu),
            ),
        )
        .with_priority(4)
    }
}

impl Render for TypeColorSchemeDialog {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let viewport = window.viewport_size();
        self.render_dialog(viewport, cx)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn stored() -> Value {
        json!([{ "id": "s1", "name": "Mine", "colors": { "integer": "#112233" } }])
    }

    #[test]
    fn auto_entry_has_no_editable_colours() {
        let mut model = SchemeModel::new(&stored(), "auto", false);
        assert!(model.following_theme());
        assert_eq!(model.displayed_colors(), default_colors(false));
        assert!(!model.update_color(0, "#ffffff"));
        model.reset();
        model.duplicate(" copy", 1);
        model.delete();
        assert_eq!(model.schemes.len(), 1);
        assert!(SchemeModel::new(&stored(), "auto", true).displayed_colors() == default_colors(true));
    }

    #[test]
    fn schemes_add_duplicate_rename_delete() {
        let mut model = SchemeModel::new(&stored(), "s1", false);
        assert_eq!(model.displayed_colors()[0], "#112233");
        // Missing kinds fall back to the light palette (`normalizeDataGridTypeColors`).
        assert_eq!(model.displayed_colors()[1], DEFAULT_TYPE_COLORS_LIGHT[1]);
        assert!(model.update_color(0, " #ABCDEF "));
        assert!(!model.update_color(0, "red"));
        assert_eq!(model.displayed_colors()[0], "#abcdef");
        model.duplicate(" copy", 5);
        assert_eq!(model.schemes.len(), 2);
        assert_eq!(model.active().unwrap().name, "Mine copy");
        assert_eq!(model.active().unwrap().id, "type-colors-5");
        model.start_rename();
        model.confirm_rename("  Renamed ");
        assert_eq!(model.active().unwrap().name, "Renamed");
        model.start_rename();
        model.confirm_rename("   ");
        assert_eq!(model.active().unwrap().name, "Renamed");
        model.add("Scheme", 5);
        assert_eq!(model.active().unwrap().name, "Scheme 3");
        // Ids stay unique inside one millisecond.
        assert_eq!(model.active().unwrap().id, "type-colors-6");
        model.reset();
        assert_eq!(model.displayed_colors(), default_colors(false));
        model.delete();
        assert!(model.following_theme());
        assert_eq!(model.schemes.len(), 2);
    }

    #[test]
    fn done_normalizes_every_scheme() {
        let mut model = SchemeModel::new(&stored(), "s1", false);
        model.add("Scheme", 9);
        let (schemes, active) = model.done();
        assert_eq!(active, "type-colors-9");
        let schemes = schemes.as_array().unwrap();
        assert_eq!(schemes.len(), 2);
        let colors = schemes[1]["colors"].as_object().unwrap();
        assert_eq!(colors.len(), 9);
        // The new scheme was seeded from the displayed colours.
        assert_eq!(colors["integer"], "#112233");
        assert_eq!(colors["spatial"], DEFAULT_TYPE_COLORS_LIGHT[8]);
    }
}
