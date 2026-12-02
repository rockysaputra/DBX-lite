//! The font family select of the Appearance page and the grid wrench popover (P2.8 Task 3): a
//! `SearchableSelect` (`components/ui/searchable-select/SearchableSelect.vue`) whose options come
//! from `buildFontFamilyOptions` ([`crate::fonts`]).
//!
//! - Appearance (`EditorSettingsDialog.vue:5946-6035`): `allow-custom` (a typed family becomes an
//!   option, `normalizeCustomFontFamilyInput`, labelled `settings.useCustomFont`), the system fonts
//!   load on the first open (`loadSystemFontOptions`), the trigger draws the selected value in its
//!   own face (`#trigger-label`), and an option draws in its own face when it is a preset, one of
//!   the two UI stacks, or the selected value (`fontOptionStyle`). The UI font select reports the
//!   hovered or highlighted option (`@option-hover`, `@option-highlight`, `@option-leave`) for the
//!   live preview.
//! - Wrench popover (`DataGridFontFamilyControl.vue`): compact `h-6 w-48` trigger, no custom entry,
//!   every option in its own face.
//!
//! The system listing is loaded through [`SystemFonts`] on `services::runtime()`; a result that
//! arrives after the select was opened again is dropped (Ruling R4, a generation per open).

use std::cell::RefCell;
use std::collections::HashSet;
use std::rc::Rc;
use std::sync::Arc;

use gpui_kit::{prelude::*, Context, Entity, EventEmitter, Render, SharedString, Subscription, Window};

use crate::fonts::{
    display_font_family, font_stack_to_family, normalize_custom_font_family_input, option_draws_own_face,
    readable_font_family, table_font_options, ui_font_label_key, ui_font_options, SystemFonts,
};
use crate::i18n::{t, t_args};
use crate::widgets::searchable_select::{SearchableSelect, SearchableSelectEvent};

/// Which option list and style the select has.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FontKind {
    /// `uiFontOptions`: the system UI stack and the app default lead; custom entry; hover preview.
    Ui,
    /// `tableFontOptions` in the settings dialog: the grid default leads; custom entry.
    Table,
    /// `DataGridFontFamilyControl`: the grid default leads, compact trigger, no custom entry.
    Wrench,
}

/// What the select tells its owner.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FontSelectEvent {
    /// `update:modelValue`: the chosen CSS family list.
    Changed(String),
    /// `option-hover` / `option-highlight` (`Some`) and `option-leave` (`None`).
    Hover(Option<String>),
    /// `update:open` false.
    Closed,
}

pub struct FontSelect {
    kind: FontKind,
    select: Entity<SearchableSelect>,
    stored: String,
    system: Arc<Vec<String>>,
    /// Bumped by every open: an older listing result is dropped.
    generation: u64,
    /// The values in the list (`options`), for the custom row's face.
    values: Rc<RefCell<Vec<String>>>,
    /// The selected value, for `fontOptionStyle`.
    selected: Rc<RefCell<String>>,
    /// The two translated UI stack names, refreshed at render.
    ui_labels: Rc<RefCell<(String, String)>>,
    /// The translated `settings.useCustomFont` with a marker for `{font}`.
    custom_template: Rc<RefCell<String>>,
    _subscription: Subscription,
}

impl EventEmitter<FontSelectEvent> for FontSelect {}

impl FontSelect {
    /// `id` is the debug selector of the trigger.
    pub fn new(
        id: impl Into<SharedString>,
        kind: FontKind,
        stored: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let installed: Rc<HashSet<String>> = Rc::new(cx.text_system().all_font_names().into_iter().collect());
        let values: Rc<RefCell<Vec<String>>> = Rc::default();
        let selected = Rc::new(RefCell::new(stored.to_string()));
        let ui_labels = Rc::new(RefCell::new((
            t(cx, "settings.uiFontSystemDefault").to_string(),
            t(cx, "settings.uiFontAppDefault").to_string(),
        )));
        let custom_template = Rc::new(RefCell::new(Self::custom_template(cx)));
        let select = cx.new(|cx| {
            let mut select = SearchableSelect::new(
                id,
                t(cx, "settings.selectFont"),
                t(cx, "settings.searchFont"),
                t(cx, "settings.noFontsFound"),
                t(cx, "settings.loadingFonts"),
                window,
                cx,
            );
            select.set_outline(true);
            select.set_compact(kind == FontKind::Wrench);
            let labels = ui_labels.clone();
            select.set_display_name(
                Rc::new(move |value| match (kind, ui_font_label_key(value)) {
                    (FontKind::Ui, Some("settings.uiFontSystemDefault")) => labels.borrow().0.clone(),
                    (FontKind::Ui, Some(_)) => labels.borrow().1.clone(),
                    _ => display_font_family(value),
                }),
                cx,
            );
            if kind != FontKind::Wrench {
                let template = custom_template.clone();
                select.set_allow_custom(
                    Rc::new(normalize_custom_font_family_input),
                    // `t("settings.useCustomFont", { font: readableFontFamily(value) })`
                    Rc::new(move |value| template.borrow().replace(FONT_MARKER, &readable_font_family(value))),
                );
            }
            let (face_installed, face_values, face_selected) = (installed.clone(), values.clone(), selected.clone());
            select.set_face(Rc::new(move |value| {
                face_for(kind, value, &face_selected.borrow(), &face_values.borrow(), &|name| {
                    face_installed.contains(name)
                })
                .map(SharedString::from)
            }));
            select
        });
        let subscription =
            cx.subscribe_in(&select, window, |this: &mut Self, _, event: &SearchableSelectEvent, _, cx| match event {
                SearchableSelectEvent::Opened => this.on_opened(cx),
                SearchableSelectEvent::Selected(value) => {
                    this.stored = value.clone();
                    *this.selected.borrow_mut() = value.clone();
                    this.refresh_options(cx);
                    cx.emit(FontSelectEvent::Changed(value.clone()));
                }
                SearchableSelectEvent::Closed => cx.emit(FontSelectEvent::Closed),
            });
        if kind == FontKind::Ui {
            let weak = cx.weak_entity();
            select.update(cx, |select, _| {
                select.set_on_option_hover(Rc::new(move |option, cx| {
                    let _ = weak.update(cx, |_, cx| cx.emit(FontSelectEvent::Hover(option)));
                }));
            });
        }
        let mut this = Self {
            kind,
            select,
            stored: stored.to_string(),
            system: Arc::new(Vec::new()),
            generation: 0,
            values,
            selected,
            ui_labels,
            custom_template,
            _subscription: subscription,
        };
        this.refresh_options(cx);
        this
    }

    /// The inner select (tests drive it).
    pub fn select(&self) -> &Entity<SearchableSelect> {
        &self.select
    }

    /// The selected CSS family list.
    pub fn value(&self) -> &str {
        &self.stored
    }

    /// The options for the stored value and the system listing loaded so far.
    pub fn options(&self) -> Vec<String> {
        let options = match self.kind {
            FontKind::Ui => ui_font_options(&self.stored, &self.system),
            FontKind::Table | FontKind::Wrench => table_font_options(&self.stored, &self.system),
        };
        options.into_iter().map(|option| option.value).collect()
    }

    /// `:model-value` changed outside (Reset Defaults, Apply, another view).
    pub fn set_value(&mut self, stored: &str, cx: &mut Context<Self>) {
        if self.stored == stored {
            return;
        }
        self.stored = stored.to_string();
        *self.selected.borrow_mut() = stored.to_string();
        self.refresh_options(cx);
    }

    fn refresh_options(&mut self, cx: &mut Context<Self>) {
        let options = self.options();
        *self.values.borrow_mut() = options.clone();
        let stored = self.stored.clone();
        self.select.update(cx, |select, cx| {
            select.set_options(options, cx);
            select.set_value(stored, cx);
        });
        cx.notify();
    }

    /// `loadSystemFontOptions`: the listing loads once; the select shows "Loading fonts" meanwhile.
    fn on_opened(&mut self, cx: &mut Context<Self>) {
        self.generation += 1;
        let generation = self.generation;
        if SystemFonts::loaded(cx).is_none() {
            self.select.update(cx, |select, cx| select.set_loading(true, cx));
        }
        let listing = SystemFonts::get_or_load(cx);
        cx.spawn(async move |this, cx| {
            let list = listing.await;
            let _ = this.update(cx, |this, cx| {
                // A result of an older open is dropped (Ruling R4).
                if this.generation != generation {
                    return;
                }
                this.system = list;
                this.refresh_options(cx);
                this.select.update(cx, |select, cx| select.set_loading(false, cx));
            });
        })
        .detach();
    }

    /// `t("settings.useCustomFont", { font })`: the template is read once per render with a marker
    /// for `{font}`, so the select's label closure needs no `App`.
    fn custom_template(cx: &gpui_kit::App) -> String {
        t_args(cx, "settings.useCustomFont", &[("font", FONT_MARKER)]).to_string()
    }
}

/// The family an option, the trigger or the custom row is drawn in (`fontOptionStyle`,
/// `#option-label`, `#custom-option-label`), `None` for the default face. `options` is the list
/// the select shows: a value outside it is the custom row, which always draws in its own face.
pub fn face_for(
    kind: FontKind,
    value: &str,
    selected: &str,
    options: &[String],
    installed: &dyn Fn(&str) -> bool,
) -> Option<String> {
    let own = match kind {
        // `fontFamily: option` for every option.
        FontKind::Wrench => true,
        _ => option_draws_own_face(value, selected) || !options.iter().any(|option| option == value),
    };
    if !own || value.is_empty() {
        return None;
    }
    font_stack_to_family(value, installed)
}

/// Stands for `{font}` in the translated custom-entry label.
const FONT_MARKER: &str = "\u{1}font\u{1}";

impl Render for FontSelect {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // The translated names follow a locale switch without rebuilding the select.
        *self.ui_labels.borrow_mut() =
            (t(cx, "settings.uiFontSystemDefault").to_string(), t(cx, "settings.uiFontAppDefault").to_string());
        *self.custom_template.borrow_mut() = Self::custom_template(cx);
        self.select.clone()
    }
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::rc::Rc;

    use gpui_kit::{div, point, px, size, Entity, Modifiers, TestAppContext, VisualTestContext};

    use super::*;
    use crate::fonts::{DEFAULT_DATA_GRID_FONT_FAMILY, DEFAULT_UI_FONT_FAMILY, FONT_FAMILIES, SYSTEM_UI_FONT_FAMILY};
    use crate::i18n::{I18n, Locale};

    struct Harness(Entity<FontSelect>);

    impl Render for Harness {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div().w(px(400.)).p(px(8.)).child(self.0.clone())
        }
    }

    fn setup(
        cx: &mut TestAppContext,
        kind: FontKind,
        stored: &'static str,
    ) -> (Entity<FontSelect>, Rc<RefCell<Vec<FontSelectEvent>>>, VisualTestContext) {
        cx.executor().allow_parking();
        cx.update(|cx| {
            gpui_kit::component::init(cx);
            cx.set_global(I18n::new(Locale::En));
        });
        let events = Rc::new(RefCell::new(Vec::new()));
        let slot = Rc::new(RefCell::new(None));
        let (out, log) = (slot.clone(), events.clone());
        let window = cx.add_window(move |window, cx| {
            let select = cx.new(|cx| FontSelect::new("font-test", kind, stored, window, cx));
            cx.subscribe(&select, move |_, _, event: &FontSelectEvent, _| log.borrow_mut().push(event.clone()))
                .detach();
            *out.borrow_mut() = Some(select.clone());
            Harness(select)
        });
        let select = slot.borrow_mut().take().unwrap();
        let cx = VisualTestContext::from_window(window.into(), cx);
        cx.simulate_resize(size(px(600.), px(500.)));
        cx.run_until_parked();
        (select, events, cx)
    }

    #[test]
    fn faces_follow_font_option_style() {
        let installed = |name: &str| matches!(name, "Menlo" | "Courier" | "Helvetica");
        let options: Vec<String> = vec![FONT_FAMILIES[4].0.into(), "'Custom', monospace".into()];
        // A preset draws in its own face; `'SF Mono', 'Menlo', monospace` reaches Menlo.
        let preset = face_for(FontKind::Table, FONT_FAMILIES[4].0, "", &options, &installed);
        assert_eq!(preset.as_deref(), Some("Menlo"));
        // A plain option that is not selected keeps the default face ...
        assert_eq!(face_for(FontKind::Table, "'Custom', monospace", "", &options, &installed), None);
        // ... the selected value draws in its own face (nothing installed: none) ...
        assert_eq!(
            face_for(FontKind::Table, "'Menlo', monospace", "'Menlo', monospace", &options, &installed).as_deref(),
            Some("Menlo")
        );
        // ... and the custom row (a value outside the list) always does.
        assert_eq!(face_for(FontKind::Table, "'Menlo'", "", &options, &installed).as_deref(), Some("Menlo"));
        // The UI stacks draw in their own face.
        assert_eq!(
            face_for(FontKind::Ui, SYSTEM_UI_FONT_FAMILY, "", &options, &|_| true).as_deref(),
            Some(".AppleSystemUIFont")
        );
        // The app stack ends in `system-ui`, the hidden system face, which resolves with nothing installed.
        assert_eq!(
            face_for(FontKind::Ui, DEFAULT_UI_FONT_FAMILY, "", &options, &|_| false).as_deref(),
            Some(".AppleSystemUIFont")
        );
        // The wrench draws every option in its own face.
        assert_eq!(
            face_for(FontKind::Wrench, "'Menlo', monospace", "", &options, &installed).as_deref(),
            Some("Menlo")
        );
        assert_eq!(face_for(FontKind::Wrench, "", "", &options, &installed), None);
    }

    #[gpui_kit::test]
    fn options_lead_per_kind_and_follow_the_stored_value(cx: &mut TestAppContext) {
        let (ui, _, mut cx) = setup(cx, FontKind::Ui, "'Mine', monospace");
        let options = cx.update(|_, cx| ui.read(cx).options());
        assert_eq!(options[0], SYSTEM_UI_FONT_FAMILY);
        assert_eq!(options[1], DEFAULT_UI_FONT_FAMILY);
        assert_eq!(options.last().unwrap(), "'Mine', monospace");
        cx.update(|_, cx| ui.update(cx, |select, cx| select.set_value(FONT_FAMILIES[0].0, cx)));
        let options = cx.update(|_, cx| ui.read(cx).options());
        assert!(!options.contains(&"'Mine', monospace".to_string()), "the old selected value is not kept");
        assert_eq!(cx.update(|_, cx| ui.read(cx).select().read(cx).value().to_string()), FONT_FAMILIES[0].0);
    }

    #[gpui_kit::test]
    fn table_and_wrench_lead_with_the_grid_default(cx: &mut TestAppContext) {
        for kind in [FontKind::Table, FontKind::Wrench] {
            let (select, _, mut cx) = setup(cx, kind, DEFAULT_DATA_GRID_FONT_FAMILY);
            let options = cx.update(|_, cx| select.read(cx).options());
            assert_eq!(options[0], DEFAULT_DATA_GRID_FONT_FAMILY);
            assert_eq!(options.len(), FONT_FAMILIES.len() + 1);
        }
    }

    #[gpui_kit::test]
    fn choosing_an_option_emits_changed(cx: &mut TestAppContext) {
        let (select, events, mut cx) = setup(cx, FontKind::Table, DEFAULT_DATA_GRID_FONT_FAMILY);
        // Choosing closes an open list; a closed one has nothing to report as closed.
        cx.update(|window, cx| {
            let inner = select.read(cx).select().clone();
            inner.update(cx, |inner, cx| inner.open(window, cx));
        });
        cx.run_until_parked();
        cx.update(|_, cx| {
            let inner = select.read(cx).select().clone();
            inner.update(cx, |inner, cx| inner.select(FONT_FAMILIES[1].0, cx));
        });
        cx.run_until_parked();
        // `SearchableSelect::select` closes, then reports the choice (Vue emits the value first).
        assert_eq!(
            events.borrow().as_slice(),
            [FontSelectEvent::Closed, FontSelectEvent::Changed(FONT_FAMILIES[1].0.to_string())]
        );
        assert_eq!(cx.update(|_, cx| select.read(cx).value().to_string()), FONT_FAMILIES[1].0);
    }

    #[gpui_kit::test]
    fn ui_select_reports_hover_and_leave(cx: &mut TestAppContext) {
        let (select, events, mut cx) = setup(cx, FontKind::Ui, DEFAULT_UI_FONT_FAMILY);
        cx.update(|window, cx| {
            let inner = select.read(cx).select().clone();
            inner.update(cx, |inner, cx| inner.open(window, cx));
        });
        // The first open lists the system fonts on the runtime: "Loading fonts" shows until it ends.
        for _ in 0..400 {
            cx.run_until_parked();
            if cx.update(|_, cx| SystemFonts::loaded(cx)).is_some() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        cx.run_until_parked();
        let row = cx.debug_bounds("font-test-option-2").expect("third option row");
        cx.simulate_mouse_move(row.center(), None, Modifiers::none());
        cx.run_until_parked();
        let options = cx.update(|_, cx| select.read(cx).options());
        assert!(events.borrow().contains(&FontSelectEvent::Hover(Some(options[2].clone()))));
        cx.simulate_mouse_move(point(px(590.), px(490.)), None, Modifiers::none());
        cx.run_until_parked();
        assert_eq!(events.borrow().last(), Some(&FontSelectEvent::Hover(None)));
    }

    #[gpui_kit::test]
    fn typed_text_becomes_a_custom_option(cx: &mut TestAppContext) {
        let (select, _, mut cx) = setup(cx, FontKind::Table, DEFAULT_DATA_GRID_FONT_FAMILY);
        let inner = cx.update(|_, cx| select.read(cx).select().clone());
        cx.update(|window, cx| inner.update(cx, |inner, cx| inner.open(window, cx)));
        cx.run_until_parked();
        let custom = cx.update(|_, cx| inner.read(cx).custom_value(cx));
        assert_eq!(custom, None, "an empty search offers nothing");
        // `normalizeCustomFontFamilyInput`: a bare name becomes a family list.
        assert_eq!(normalize_custom_font_family_input("Berkeley Mono"), "'Berkeley Mono', monospace");
    }

    #[gpui_kit::test]
    fn the_wrench_select_has_no_custom_entry(cx: &mut TestAppContext) {
        let (wrench, _, mut cx) = setup(cx, FontKind::Wrench, DEFAULT_DATA_GRID_FONT_FAMILY);
        let inner = cx.update(|_, cx| wrench.read(cx).select().clone());
        cx.update(|window, cx| {
            inner.update(cx, |inner, cx| {
                inner.open(window, cx);
            })
        });
        cx.run_until_parked();
        assert_eq!(cx.update(|_, cx| inner.read(cx).custom_value(cx)), None);
    }

    #[gpui_kit::test]
    fn opening_loads_the_system_listing_once(cx: &mut TestAppContext) {
        let (select, _, mut cx) = setup(cx, FontKind::Table, DEFAULT_DATA_GRID_FONT_FAMILY);
        for _ in 0..2 {
            cx.update(|window, cx| {
                let inner = select.read(cx).select().clone();
                inner.update(cx, |inner, cx| {
                    inner.open(window, cx);
                    inner.close(cx);
                });
            });
            cx.run_until_parked();
        }
        for _ in 0..200 {
            cx.run_until_parked();
            if cx.update(|_, cx| SystemFonts::loaded(cx)).is_some() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        assert!(cx.update(|_, cx| SystemFonts::loaded(cx)).is_some());
        assert_eq!(cx.update(|_, cx| SystemFonts::loads(cx)), 1);
    }
}
