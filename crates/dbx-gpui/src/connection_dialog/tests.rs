//! `connection_dialog::tests`: the dialog shell and the picker step against
//! `ConnectionDialog.vue` (CD:788-844, 3444-3450, 3531-3542, 5864-5988) and the layer order
//! of the dialog, gpui-component's `Root` dialogs and the prompts.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use dbx_core::models::connection::ConnectionConfig;
use gpui_kit::component::WindowExt as _;
use gpui_kit::{
    div, point, prelude::*, px, size, Bounds, Entity, Modifiers, MouseButton, MouseDownEvent, MouseUpEvent, Pixels,
    TestAppContext, VisualTestContext,
};
use serde_json::json;

use super::dialog::{ConnectionDialog, ConnectionDialogEvent, DialogStep, CONFIG_WIDE_WIDTH, CONFIG_WIDTH};
use super::modal_queue::test_support::click;
use super::overlay;
use super::password_prompt::{self, PasswordPromptQueue};
use super::picker::{PickerView, CATEGORY_NAV_WIDTH, PICKER_VIEW_KEY, SEARCH_WIDTH, TILE_MIN_HEIGHT};
use crate::connections::connect_flow::PasswordPrompter as _;
use crate::connections::form_rows::ConfigTab;
use crate::connections::profiles::{self, PickerCategory};
use crate::i18n::t;
use crate::settings::SettingsStore;
use crate::theme::DbxTheme;
use crate::workspace::tests::setup;

const FRAME: &str = "connection-dialog";

/// A workspace (1280 x 800) with the dialog key bindings installed.
fn workspace(cx: &mut TestAppContext) -> (tempfile::TempDir, VisualTestContext) {
    let dir = tempfile::tempdir().expect("tempdir");
    let (_, mut cx) = setup(cx, &dir, |_| {});
    cx.update(|_, cx| {
        super::dialog::init(cx);
        super::config::init(cx);
        // Root dialogs a test opens itself (default slide entrance) leave the tree at once
        // when closed; the clock does not advance in tests.
        cx.set_reduce_motion(true);
    });
    (dir, cx)
}

fn open_new(cx: &mut VisualTestContext) -> Entity<ConnectionDialog> {
    let dialog = cx.update(|window, cx| ConnectionDialog::open_new(None, window, cx));
    cx.run_until_parked();
    dialog
}

fn sqlite_config(db_type: &str) -> ConnectionConfig {
    serde_json::from_value(json!({
        "id": "saved-1",
        "name": "Saved",
        "db_type": db_type,
        "host": "/tmp/saved.db",
        "port": 0,
        "username": "",
        "password": "",
    }))
    .expect("config")
}

fn open_edit(cx: &mut VisualTestContext, config: ConnectionConfig) -> Entity<ConnectionDialog> {
    let dialog = cx.update(|window, cx| ConnectionDialog::open_edit(config, None, window, cx));
    cx.run_until_parked();
    dialog
}

fn bounds(cx: &mut VisualTestContext, selector: &'static str) -> Bounds<Pixels> {
    cx.debug_bounds(selector).unwrap_or_else(|| panic!("{selector} is not rendered"))
}

fn is_open(cx: &mut VisualTestContext) -> bool {
    cx.debug_bounds(FRAME).is_some()
}

fn press(cx: &mut VisualTestContext, keys: &str) {
    cx.simulate_keystrokes(keys);
    cx.run_until_parked();
}

fn typed(cx: &mut VisualTestContext, text: &str) {
    cx.simulate_input(text);
    cx.run_until_parked();
}

/// Scrolls the config step's form body by `dy` pixels (a negative value scrolls down).
fn scroll_form_body(cx: &mut VisualTestContext, dy: f32) {
    let at = bounds(cx, "connection-form-body").center();
    cx.simulate_event(gpui_kit::ScrollEvent {
        position: at,
        delta: gpui_kit::ScrollDelta::Pixels(point(px(0.), px(dy))),
        modifiers: Modifiers::none(),
        touch_phase: gpui_kit::TouchPhase::Moved,
        source: Default::default(),
    });
    cx.run_until_parked();
}

fn double_click(cx: &mut VisualTestContext, selector: &'static str) {
    let position = bounds(cx, selector).center();
    for click_count in 1..=2 {
        cx.simulate_event(MouseDownEvent {
            position,
            modifiers: Modifiers::none(),
            button: MouseButton::Left,
            click_count,
            first_mouse: false,
        });
        cx.simulate_event(MouseUpEvent {
            position,
            modifiers: Modifiers::none(),
            button: MouseButton::Left,
            click_count,
        });
    }
    cx.run_until_parked();
}

fn read<R>(
    cx: &mut VisualTestContext,
    dialog: &Entity<ConnectionDialog>,
    f: impl FnOnce(&ConnectionDialog, &gpui_kit::App) -> R,
) -> R {
    dialog.read_with(cx, f)
}

fn events(cx: &mut VisualTestContext, dialog: &Entity<ConnectionDialog>) -> Rc<RefCell<Vec<ConnectionDialogEvent>>> {
    let seen = Rc::new(RefCell::new(Vec::new()));
    let sink = seen.clone();
    cx.update(|_, cx| {
        cx.subscribe(dialog, move |_, event: &ConnectionDialogEvent, _| sink.borrow_mut().push(event.clone())).detach()
    });
    seen
}

/// The option tiles of `selectors` in reading order (top to bottom, then left to right).
fn reading_order(cx: &mut VisualTestContext, values: &[&'static str]) -> Vec<&'static str> {
    let mut placed: Vec<(Pixels, Pixels, &'static str)> = values
        .iter()
        .map(|value| {
            let selector: &'static str = Box::leak(format!("picker-option-{value}").into_boxed_str());
            let b = bounds(cx, selector);
            (b.origin.y, b.origin.x, *value)
        })
        .collect();
    placed.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap().then(a.1.partial_cmp(&b.1).unwrap()));
    placed.into_iter().map(|(_, _, value)| value).collect()
}

#[gpui_kit::test]
fn picker_frame_is_880_by_720(cx: &mut TestAppContext) {
    let (_dir, mut cx) = workspace(cx);
    open_new(&mut cx);
    let frame = bounds(&mut cx, FRAME);
    // `sm:h-[720px] sm:max-w-[880px]`, centred by the `grid place-items-center p-4` positioner.
    assert_eq!(frame.size, size(px(880.), px(720.)));
    assert_eq!(frame.origin, point(px(200.), px(40.)));
    // `rounded-lg` = `--dbx-radius-lg` (10 px in the default "large" corner style); `p-4` inside the 1 px border.
    assert_eq!(cx.update(|_, cx| DbxTheme::get(cx).radius_lg), px(10.));
    let title = bounds(&mut cx, "connection-dialog-title");
    assert_eq!(title.origin - frame.origin, point(px(17.), px(17.)));
    assert_eq!(title.size.height, px(16.), "text-base leading-none");
    // The close button: `absolute top-2 right-2`, `icon-sm` (28 px).
    let close = bounds(&mut cx, "connection-dialog-close");
    assert_eq!(close.size, size(px(28.), px(28.)));
    assert_eq!(close.origin, point(frame.right() - px(1. + 8. + 28.), frame.top() + px(1. + 8.)));
    // The footer spans the frame (`-mx-4 -mb-4`) at its bottom.
    let footer = bounds(&mut cx, "connection-dialog-footer");
    assert_eq!(footer.size.width, frame.size.width - px(2.));
    assert_eq!(footer.bottom(), frame.bottom() - px(1.));
    // Category nav 160 px, search 256 x 36, tiles at least 96 px tall.
    assert_eq!(bounds(&mut cx, "picker-category-nav").size.width, px(CATEGORY_NAV_WIDTH));
    assert_eq!(bounds(&mut cx, "picker-search").size, size(px(SEARCH_WIDTH), px(36.)));
    // `min-h-24` holds `p-3` (12 + 12) + plate 40 + `gap-2` 8 + label `min-h-8` 32 + border 2 = 106 px.
    assert_eq!(bounds(&mut cx, "picker-option-mysql").size.height, px(106.));
}

#[gpui_kit::test]
fn picker_lists_lite_catalogue_by_category(cx: &mut TestAppContext) {
    let (_dir, mut cx) = workspace(cx);
    let dialog = open_new(&mut cx);
    // The nav: the 5 Lite categories in `dbCategoryMetadata` order, with their titles.
    let nav = [
        ("picker-category-sql", PickerCategory::Sql, "Relational"),
        ("picker-category-analytics", PickerCategory::Analytics, "Analytics"),
        ("picker-category-lightweight", PickerCategory::Lightweight, "Lightweight"),
        ("picker-category-document", PickerCategory::Document, "Docs/Cache/Search"),
        ("picker-category-timeseries", PickerCategory::Timeseries, "Time series"),
    ];
    let mut last_y = px(f32::MIN);
    for (selector, category, title) in nav {
        let b = bounds(&mut cx, selector);
        assert!(b.origin.y > last_y, "{selector} below the previous one");
        last_y = b.origin.y;
        assert_eq!(cx.update(|_, cx| t(cx, category.title_key())), title);
    }
    // Relational: 16 tiles in catalogue order, 5 per row.
    let sql: Vec<&'static str> = profiles::lite_categories()[0].1.iter().map(|option| option.value).collect();
    assert_eq!(sql.len(), 16);
    assert_eq!(reading_order(&mut cx, &sql), sql);
    let first = bounds(&mut cx, "picker-option-mysql");
    assert_eq!(bounds(&mut cx, "picker-option-mariadb").origin.y, first.origin.y, "5th tile on row 1");
    assert!(bounds(&mut cx, "picker-option-firebird").origin.y > first.origin.y, "6th tile wraps");
    assert!(cx.debug_bounds("picker-option-redis").is_none(), "other categories are hidden");
    // MySQL is selected, Relational is the current category.
    assert_eq!(read(&mut cx, &dialog, |d, _| d.form.picker_value.clone()), "mysql");
    assert_eq!(read(&mut cx, &dialog, |d, cx| d.nav_selection(cx)), Some(PickerCategory::Sql));
}

#[gpui_kit::test]
fn view_toggle_persists(cx: &mut TestAppContext) {
    let (_dir, mut cx) = workspace(cx);
    let dialog = open_new(&mut cx);
    assert_eq!(read(&mut cx, &dialog, |d, _| d.picker.view), PickerView::Icon, "default icon");
    click(&mut cx, "picker-view-list");
    assert_eq!(read(&mut cx, &dialog, |d, _| d.picker.view), PickerView::List);
    assert_eq!(cx.update(|_, cx| cx.global::<SettingsStore>().get(PICKER_VIEW_KEY)), "list");
    // List rows (`px-3 py-2`, 20 px icon) are shorter than the 96 px tiles.
    assert!(bounds(&mut cx, "picker-option-mysql").size.height < px(TILE_MIN_HEIGHT));

    press(&mut cx, "escape");
    assert!(!is_open(&mut cx));
    let dialog = open_new(&mut cx);
    assert_eq!(read(&mut cx, &dialog, |d, _| d.picker.view), PickerView::List, "restored on the next open");
    click(&mut cx, "picker-view-icon");
    assert_eq!(cx.update(|_, cx| cx.global::<SettingsStore>().get(PICKER_VIEW_KEY)), "icon");
}

#[gpui_kit::test]
fn search_groups_results_and_clears_category_selection(cx: &mut TestAppContext) {
    let (_dir, mut cx) = workspace(cx);
    let dialog = open_new(&mut cx);
    // The search box has the focus on open.
    typed(&mut cx, "postgre");
    assert_eq!(read(&mut cx, &dialog, |d, cx| d.nav_selection(cx)), None, "no category selected while searching");
    assert!(cx.debug_bounds("picker-search-results").is_some());
    assert!(cx.debug_bounds("picker-section-heading-sql").is_some());
    for value in ["picker-option-postgres", "picker-option-cockroachdb", "picker-option-custom_postgres"] {
        assert!(cx.debug_bounds(value).is_some(), "{value}");
    }
    assert!(cx.debug_bounds("picker-option-mysql").is_none());

    // A category-title match groups by category: "Docs/Cache/Search" holds Redis.
    press(&mut cx, "cmd-a backspace");
    typed(&mut cx, "redis");
    assert!(cx.debug_bounds("picker-section-heading-document").is_some());
    assert!(cx.debug_bounds("picker-option-redis").is_some());
    assert!(!read(&mut cx, &dialog, |d, cx| d.can_advance(cx)), "MySQL is not among the results");

    // Picking a category clears the search and selects the category's first option.
    click(&mut cx, "picker-category-analytics");
    assert_eq!(read(&mut cx, &dialog, |d, cx| d.search_query(cx)), "");
    assert_eq!(read(&mut cx, &dialog, |d, cx| d.nav_selection(cx)), Some(PickerCategory::Analytics));
    assert_eq!(read(&mut cx, &dialog, |d, _| d.form.picker_value.clone()), "clickhouse");
    assert!(cx.debug_bounds("picker-search-results").is_none());
}

#[gpui_kit::test]
fn empty_search_shows_no_matches_and_disables_next(cx: &mut TestAppContext) {
    let (_dir, mut cx) = workspace(cx);
    let dialog = open_new(&mut cx);
    assert!(cx.debug_bounds("picker-empty").is_none());
    typed(&mut cx, "no-such-database");
    assert!(cx.debug_bounds("picker-empty").is_some());
    assert!(!read(&mut cx, &dialog, |d, cx| d.can_advance(cx)));
    click(&mut cx, "picker-next");
    assert_eq!(read(&mut cx, &dialog, |d, _| d.step()), DialogStep::Select, "Next is disabled");
}

#[gpui_kit::test]
fn single_click_selects_double_click_advances(cx: &mut TestAppContext) {
    let (_dir, mut cx) = workspace(cx);
    let dialog = open_new(&mut cx);
    click(&mut cx, "picker-option-postgres");
    assert_eq!(read(&mut cx, &dialog, |d, _| d.form.picker_value.clone()), "postgres");
    assert_eq!(read(&mut cx, &dialog, |d, _| d.step()), DialogStep::Select);
    assert_eq!(read(&mut cx, &dialog, |d, _| d.form.config.port), 5432, "the profile applied");

    double_click(&mut cx, "picker-option-oracle");
    assert_eq!(read(&mut cx, &dialog, |d, _| d.step()), DialogStep::Config);
    assert_eq!(read(&mut cx, &dialog, |d, _| d.form.picker_value.clone()), "oracle");
    assert_eq!(read(&mut cx, &dialog, |d, _| d.config_tab), ConfigTab::Connection);
}

#[gpui_kit::test]
fn jdbc_button_goes_to_jdbc_config(cx: &mut TestAppContext) {
    let (_dir, mut cx) = workspace(cx);
    let dialog = open_new(&mut cx);
    click(&mut cx, "picker-jdbc");
    assert_eq!(read(&mut cx, &dialog, |d, _| d.step()), DialogStep::Config);
    assert_eq!(read(&mut cx, &dialog, |d, _| d.form.picker_value.clone()), "jdbc");
    assert_eq!(read(&mut cx, &dialog, |d, _| d.form.config.db_type.as_str()), "jdbc");
}

#[gpui_kit::test]
fn footer_shows_selected_label_and_next(cx: &mut TestAppContext) {
    let (_dir, mut cx) = workspace(cx);
    let dialog = open_new(&mut cx);
    assert_eq!(read(&mut cx, &dialog, |d, cx| d.selected_caption(cx)), "Selected: MySQL");
    let footer = bounds(&mut cx, "connection-dialog-footer");
    let caption = bounds(&mut cx, "picker-selected");
    let next = bounds(&mut cx, "picker-next");
    assert!(footer.contains(&caption.center()) && footer.contains(&next.center()));
    assert!(caption.right() <= next.left(), "caption left (`mr-auto`), Next right");
    assert_eq!(next.size.height, px(32.));
    assert_eq!(next.right(), footer.right() - px(16.), "`p-4`");

    click(&mut cx, "picker-option-cockroachdb");
    assert_eq!(read(&mut cx, &dialog, |d, cx| d.selected_caption(cx)), "Selected: CockroachDB");
    click(&mut cx, "picker-next");
    assert_eq!(read(&mut cx, &dialog, |d, _| d.step()), DialogStep::Config);
    assert_eq!(read(&mut cx, &dialog, |d, _| d.form.picker_value.clone()), "cockroachdb");
}

#[gpui_kit::test]
fn esc_on_picker_closes(cx: &mut TestAppContext) {
    let (_dir, mut cx) = workspace(cx);
    let dialog = open_new(&mut cx);
    let seen = events(&mut cx, &dialog);
    press(&mut cx, "escape");
    assert!(!is_open(&mut cx));
    assert!(read(&mut cx, &dialog, |d, _| d.is_closed()));
    assert!(matches!(seen.borrow().as_slice(), [ConnectionDialogEvent::Closed]));
    assert!(cx.update(|window, cx| overlay::host(window, cx).unwrap().read(cx).dialog().is_none()));
}

#[gpui_kit::test]
fn esc_on_new_config_returns_to_picker(cx: &mut TestAppContext) {
    let (_dir, mut cx) = workspace(cx);
    let dialog = open_new(&mut cx);
    let seen = events(&mut cx, &dialog);
    cx.update(|window, cx| dialog.update(cx, |d, cx| d.go_to_config("redis", window, cx)));
    cx.run_until_parked();
    assert_eq!(read(&mut cx, &dialog, |d, _| d.step()), DialogStep::Config);
    let run_id = read(&mut cx, &dialog, |d, _| d.form.test_run_id);

    press(&mut cx, "escape");
    assert!(is_open(&mut cx), "the dialog stays open");
    assert_eq!(read(&mut cx, &dialog, |d, _| d.step()), DialogStep::Select);
    assert_eq!(read(&mut cx, &dialog, |d, _| d.picker.category), PickerCategory::Document, "the selection's category");
    assert!(read(&mut cx, &dialog, |d, _| d.form.test_run_id) > run_id, "test state reset");
    assert!(seen.borrow().is_empty());
    // Back on the picker the search box has the focus again (Esc from it closes).
    press(&mut cx, "escape");
    assert!(!is_open(&mut cx));
}

#[gpui_kit::test]
fn esc_on_edit_config_closes(cx: &mut TestAppContext) {
    let (_dir, mut cx) = workspace(cx);
    let dialog = open_edit(&mut cx, sqlite_config("sqlite"));
    assert_eq!(read(&mut cx, &dialog, |d, _| d.step()), DialogStep::Config);
    assert_eq!(read(&mut cx, &dialog, |d, _| d.form.picker_value.clone()), "sqlite");
    assert_eq!(read(&mut cx, &dialog, |d, _| d.picker.category), PickerCategory::Lightweight);
    press(&mut cx, "escape");
    assert!(!is_open(&mut cx));
}

#[gpui_kit::test]
fn header_drag_moves_dialog_and_resets_on_reopen(cx: &mut TestAppContext) {
    let (_dir, mut cx) = workspace(cx);
    open_new(&mut cx);
    let start = bounds(&mut cx, FRAME).origin;
    let grab = bounds(&mut cx, "connection-dialog-title").center();
    cx.simulate_mouse_down(grab, MouseButton::Left, Modifiers::none());
    cx.simulate_mouse_move(grab + point(px(40.), px(20.)), MouseButton::Left, Modifiers::none());
    cx.simulate_mouse_move(grab + point(px(100.), px(50.)), MouseButton::Left, Modifiers::none());
    cx.simulate_mouse_up(grab + point(px(100.), px(50.)), MouseButton::Left, Modifiers::none());
    cx.run_until_parked();
    assert_eq!(bounds(&mut cx, FRAME).origin, start + point(px(100.), px(50.)));
    // Moving after the release does nothing.
    cx.simulate_mouse_move(grab + point(px(300.), px(90.)), None, Modifiers::none());
    cx.run_until_parked();
    assert_eq!(bounds(&mut cx, FRAME).origin, start + point(px(100.), px(50.)));

    click(&mut cx, "connection-dialog-close");
    assert!(!is_open(&mut cx));
    open_new(&mut cx);
    assert_eq!(bounds(&mut cx, FRAME).origin, start, "reset on open");
}

#[gpui_kit::test]
fn outside_click_does_not_close(cx: &mut TestAppContext) {
    let (_dir, mut cx) = workspace(cx);
    let dialog = open_new(&mut cx);
    for position in [point(px(20.), px(780.)), point(px(1270.), px(400.)), point(px(640.), px(10.))] {
        cx.simulate_click(position, Modifiers::none());
        cx.run_until_parked();
    }
    assert!(is_open(&mut cx));
    assert_eq!(read(&mut cx, &dialog, |d, _| d.step()), DialogStep::Select);
}

#[gpui_kit::test]
fn cmd_a_outside_inputs_is_swallowed(cx: &mut TestAppContext) {
    let (_dir, mut cx) = workspace(cx);
    let dialog = open_new(&mut cx);
    // In the search box Cmd+A selects its text (typing replaces it).
    typed(&mut cx, "abc");
    press(&mut cx, "cmd-a");
    typed(&mut cx, "x");
    assert_eq!(read(&mut cx, &dialog, |d, cx| d.search_query(cx)), "x");
    assert_eq!(read(&mut cx, &dialog, |d, _| d.swallowed_select_all), 0);

    // Outside the inputs it does nothing.
    cx.update(|window, cx| dialog.update(cx, |d, cx| d.focus.focus(window, cx)));
    press(&mut cx, "cmd-a");
    assert_eq!(read(&mut cx, &dialog, |d, _| d.swallowed_select_all), 1);
    assert_eq!(read(&mut cx, &dialog, |d, cx| d.search_query(cx)), "x");
}

#[gpui_kit::test]
fn title_new_vs_edit(cx: &mut TestAppContext) {
    let (_dir, mut cx) = workspace(cx);
    let dialog = open_new(&mut cx);
    assert_eq!(read(&mut cx, &dialog, |d, cx| d.title(cx)), "New Connection");
    click(&mut cx, "picker-next");
    assert_eq!(read(&mut cx, &dialog, |d, cx| d.title(cx)), "New Connection", "same title on both steps");
    press(&mut cx, "escape");
    press(&mut cx, "escape");

    let dialog = open_edit(&mut cx, sqlite_config("sqlite"));
    assert_eq!(read(&mut cx, &dialog, |d, cx| d.title(cx)), "Edit Connection");
    assert!(cx.debug_bounds("connection-dialog-title").is_some());
}

#[gpui_kit::test]
fn config_step_width_560_or_660(cx: &mut TestAppContext) {
    let (_dir, mut cx) = workspace(cx);
    let dialog = open_new(&mut cx);
    let width_for = |cx: &mut VisualTestContext, value: &'static str| {
        cx.update(|window, cx| dialog.update(cx, |d, cx| d.go_to_config(value, window, cx)));
        cx.run_until_parked();
        let width = bounds(cx, FRAME).size.width;
        cx.update(|window, cx| dialog.update(cx, |d, cx| d.back_to_picker(window, cx)));
        cx.run_until_parked();
        width
    };
    // Wide when the visible-databases button applies (`canChooseVisibleDatabases`).
    for value in ["mysql", "postgres", "sqlite", "redis", "mongodb", "oracle", "clickhouse"] {
        assert_eq!(width_for(&mut cx, value), px(CONFIG_WIDE_WIDTH), "{value}");
    }
    // `UNSUPPORTED_VISIBLE_DATABASE_TYPES`.
    for value in ["dynamodb", "elasticsearch"] {
        assert_eq!(width_for(&mut cx, value), px(CONFIG_WIDTH), "{value}");
    }
    assert_eq!(bounds(&mut cx, FRAME).size.width, px(880.), "back on the picker");
    press(&mut cx, "escape");

    open_edit(&mut cx, sqlite_config("dynamodb"));
    assert_eq!(bounds(&mut cx, FRAME).size.width, px(CONFIG_WIDTH));
    press(&mut cx, "escape");

    // At a viewport of 720 px or less the config step fills the height (CD:9323-9328).
    cx.simulate_resize(size(px(1280.), px(700.)));
    cx.run_until_parked();
    open_edit(&mut cx, sqlite_config("sqlite"));
    assert_eq!(bounds(&mut cx, FRAME).size.height, px(700. - 32.));
}

#[gpui_kit::test]
fn error_modal_renders_above_dialog(cx: &mut TestAppContext) {
    let (_dir, mut cx) = workspace(cx);
    let dialog = open_new(&mut cx);
    // A modal the dialog opens through gpui-component (Task 7's "Connection failed").
    let clicks = Rc::new(Cell::new(0));
    let counter = clicks.clone();
    cx.update(|window, cx| {
        window.open_dialog(cx, move |modal, _, _| {
            let counter = counter.clone();
            modal.child(
                div()
                    .id("probe")
                    .debug_selector(|| "probe".into())
                    .size(px(120.))
                    .on_click(move |_, _, _| counter.set(counter.get() + 1)),
            )
        })
    });
    cx.run_until_parked();
    // The modal takes clicks over the dialog; the dialog under its backdrop gets none.
    click(&mut cx, "probe");
    assert_eq!(clicks.get(), 1);
    click(&mut cx, "picker-option-postgres");
    assert_eq!(read(&mut cx, &dialog, |d, _| d.form.picker_value.clone()), "mysql", "covered by the modal");
    // Escape closes the modal (the topmost `Root` dialog); the dialog under it is still open and usable.
    press(&mut cx, "escape");
    assert!(cx.debug_bounds("probe").is_none(), "the modal is closed");
    assert!(is_open(&mut cx));
    click(&mut cx, "picker-option-postgres");
    assert_eq!(read(&mut cx, &dialog, |d, _| d.form.picker_value.clone()), "postgres");
}

#[gpui_kit::test]
fn prompts_render_above_dialogs_and_close_only_themselves(cx: &mut TestAppContext) {
    let (_dir, mut cx) = workspace(cx);
    cx.update(|_, cx| password_prompt::init(cx));
    open_new(&mut cx);
    cx.update(|window, cx| {
        window.open_dialog(cx, |modal, _, _| {
            modal.overlay_closable(false).child(div().debug_selector(|| "probe".into()).size(px(120.)))
        })
    });
    cx.run_until_parked();
    let queue = cx.update(|_, cx| PasswordPromptQueue::global(cx).expect("installed"));
    let answer = queue.request("c1".into(), "One".into());
    cx.run_until_parked();
    assert!(cx.debug_bounds("prompt-surface").is_some());

    // Esc in the prompt reaches neither the modal nor the dialog under it.
    press(&mut cx, "escape");
    assert!(cx.debug_bounds("prompt-surface").is_some());
    assert!(cx.debug_bounds("probe").is_some() && is_open(&mut cx));

    // Answering closes the prompt only: the gpui-component modal and the dialog stay.
    click(&mut cx, "password-prompt-cancel");
    assert_eq!(futures::FutureExt::now_or_never(answer), Some(None));
    assert!(cx.debug_bounds("prompt-surface").is_none());
    assert!(cx.debug_bounds("probe").is_some(), "the top Root dialog was not closed");
    assert!(is_open(&mut cx));
}

#[gpui_kit::test]
fn closing_dialog_under_a_prompt_keeps_the_prompt(cx: &mut TestAppContext) {
    let (_dir, mut cx) = workspace(cx);
    cx.update(|_, cx| password_prompt::init(cx));
    let dialog = open_new(&mut cx);
    let queue = cx.update(|_, cx| PasswordPromptQueue::global(cx).expect("installed"));
    let mut answer = queue.request("c1".into(), "One".into());
    cx.run_until_parked();
    assert!(cx.debug_bounds("prompt-surface").is_some());

    // The dialog closes itself (e.g. after an async Save) while the prompt is up.
    cx.update(|window, cx| dialog.update(cx, |d, cx| d.close(window, cx)));
    cx.run_until_parked();
    assert!(!is_open(&mut cx));
    assert!(cx.debug_bounds("prompt-surface").is_some(), "the prompt stays");
    assert!(futures::FutureExt::now_or_never(&mut answer).is_none(), "still waiting for an answer");

    // The focus stayed in the prompt input: typing and Enter answer it.
    typed(&mut cx, "typed-secret");
    press(&mut cx, "enter");
    let answer = futures::FutureExt::now_or_never(answer).flatten().expect("answered");
    assert_eq!(answer.password, "typed-secret");
    assert!(cx.debug_bounds("prompt-surface").is_none());
}

// ---------------------------------------------------------------------------------------------
// Task 7: the config step (tabs, Connection tab), the footer, Test and Save
// (CD:5993-6120, 7411-7915, 8929-8965, 9015-9039, 3550-3592, 5408-5468).
// ---------------------------------------------------------------------------------------------

use std::time::Duration;

use super::config::Field;
use super::dialog::TestState;
use super::footer::{ERROR_MODAL_WIDTH, SHOW_NOTES_KEY};
use crate::connections::form_rows::{form_rows, DATABASE_ROW, HOST_ROW, PASSWORD_ROW};
use crate::services::{self, Services};
use crate::settings::editor::EditorSettingsView;
use crate::workspace::title_bar::Toast;

/// A workspace whose services were seeded by `seed` before the window opened.
fn workspace_with(cx: &mut TestAppContext, seed: impl FnOnce(&Services)) -> (tempfile::TempDir, VisualTestContext) {
    let dir = tempfile::tempdir().expect("tempdir");
    let (_, mut cx) = setup(cx, &dir, seed);
    cx.update(|_, cx| {
        super::dialog::init(cx);
        super::config::init(cx);
        // See `workspace`.
        cx.set_reduce_motion(true);
    });
    (dir, cx)
}

/// A new dialog on the config step of `value`.
fn open_config(cx: &mut VisualTestContext, value: &str) -> Entity<ConnectionDialog> {
    let dialog = open_new(cx);
    let value = value.to_string();
    cx.update(|window, cx| dialog.update(cx, |d, cx| d.go_to_config(&value, window, cx)));
    cx.run_until_parked();
    dialog
}

fn edit<R>(
    cx: &mut VisualTestContext,
    dialog: &Entity<ConnectionDialog>,
    f: impl FnOnce(&mut ConnectionDialog, &mut gpui_kit::Window, &mut gpui_kit::Context<ConnectionDialog>) -> R,
) -> R {
    let result = cx.update(|window, cx| dialog.update(cx, |d, cx| f(d, window, cx)));
    cx.run_until_parked();
    result
}

fn focus_input(cx: &mut VisualTestContext, dialog: &Entity<ConnectionDialog>, field: Field) {
    edit(cx, dialog, |d, window, cx| {
        let input = d.inputs.input(field).clone();
        input.update(cx, |input, cx| input.focus(window, cx));
    });
}

fn block<T>(future: impl std::future::Future<Output = T>) -> T {
    services::runtime().expect("runtime").block_on(future)
}

/// Waits (on real time: dbx-core runs on its own threads) until the test finished.
fn wait_test_done(cx: &mut VisualTestContext, dialog: &Entity<ConnectionDialog>) {
    crate::query::query_surface::tests::wait_until(cx, |cx| {
        read(cx, dialog, |d, _| matches!(d.current_test_state(), TestState::Done { .. }))
    });
}

fn sqlite_file(dir: &tempfile::TempDir, name: &str) -> String {
    let path = dir.path().join(name);
    let db = rusqlite::Connection::open(&path).expect("sqlite file");
    db.execute_batch("CREATE TABLE t (id INTEGER PRIMARY KEY);").expect("table");
    path.to_string_lossy().into_owned()
}

fn set_sqlite_path(cx: &mut VisualTestContext, dialog: &Entity<ConnectionDialog>, path: &str) {
    let path = path.to_string();
    edit(cx, dialog, move |d, _, cx| {
        d.form.config.host = path;
        cx.notify();
    });
}

fn secret_rows(cx: &mut VisualTestContext) -> i64 {
    let path = cx.update(|_, cx| cx.global::<Services>().paths.db_path.clone());
    let db = rusqlite::Connection::open_with_flags(path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();
    db.query_row("SELECT COUNT(*) FROM connection_secrets", [], |row| row.get(0)).unwrap()
}

fn toast_message(cx: &mut VisualTestContext) -> Option<String> {
    cx.update(|_, cx| Toast::message(cx).map(|message| message.to_string()))
}

fn english(cx: &mut VisualTestContext, key: &str) -> String {
    cx.update(|_, cx| t(cx, key).to_string())
}

fn assert_rows_render_in_order(cx: &mut VisualTestContext, rows: &[&'static str]) {
    let mut last = px(f32::MIN);
    for row in rows {
        let b = bounds(cx, row);
        assert!(b.origin.y > last, "{row} renders below the previous row");
        last = b.origin.y;
    }
}

#[gpui_kit::test]
fn mysql_connection_tab_rows_in_order(cx: &mut TestAppContext) {
    let (_dir, mut cx) = workspace(cx);
    let dialog = open_config(&mut cx, "mysql");
    // CD:6005-7916 for MySQL, as `form_rows` lists it.
    let expected = vec![
        "connection.connectionUrlOptional",
        "connection.name",
        "connection.type",
        "connection.color",
        HOST_ROW,
        "connection.user",
        PASSWORD_ROW,
        "hint:connection.savePassword",
        DATABASE_ROW,
        "connection.urlParams",
        "connection.databaseInfo.title",
        "connection.note",
    ];
    let rows = read(&mut cx, &dialog, |d, _| {
        let rows = d.config_rows();
        assert_eq!(rows, form_rows(&d.form, ConfigTab::Connection, &d.row_context()));
        rows
    });
    assert_eq!(rows, expected);
    assert_rows_render_in_order(&mut cx, &rows);
    // The tab strip: Connection, TLS/SSL, Tunnel / Proxy, Advanced.
    let mut last = px(f32::MIN);
    for (selector, key, label) in [
        ("connection-tab-connection", "connection.basicTab", "Connection"),
        ("connection-tab-tls", "connection.tlsTab", "TLS/SSL"),
        ("connection-tab-transport", "connection.sshTunnel", "Tunnel / Proxy"),
        ("connection-tab-advanced", "connection.advancedTab", "Advanced"),
    ] {
        let b = bounds(&mut cx, selector);
        assert!(b.origin.x > last, "{selector} after the previous tab");
        last = b.origin.x;
        assert_eq!(english(&mut cx, key), label);
    }
    assert_eq!(bounds(&mut cx, "connection-tab-list").size.height, px(32.), "TabsList h-8");
    // The Name input has the focus (`v-connection-dialog-auto-focus`).
    typed(&mut cx, "typed-name");
    assert_eq!(read(&mut cx, &dialog, |d, _| d.form.config.name.clone()), "typed-name");
}

#[gpui_kit::test]
fn rows_are_one_to_three_grid_with_32px_inputs(cx: &mut TestAppContext) {
    let (_dir, mut cx) = workspace(cx);
    // MySQL opens the wide dialog: `minmax(5.5rem, 0.7fr) repeat(3, minmax(0, 1fr))`, the body
    // `min(100%, 36rem)` (CD:9377-9384).
    open_config(&mut cx, "mysql");
    let body = bounds(&mut cx, "connection-form-body");
    assert_eq!(body.size.width, px(576.));
    let label = bounds(&mut cx, "connection.name:label");
    let control = bounds(&mut cx, "connection.name:control");
    let fr = (control.size.width - px(32.)) / 3.;
    assert!((label.size.width - fr * 0.7).abs() < px(0.5), "label {:?} = 0.7fr ({fr:?})", label.size.width);
    assert_eq!(control.left() - label.right(), px(16.), "gap-4");
    assert_eq!(control.size.height, px(32.), "h-8 input");
    // Host and Port: `col-span-2` + `col-span-1`.
    let host_control = bounds(&mut cx, &*Box::leak(format!("{HOST_ROW}:control").into_boxed_str()));
    assert_eq!(host_control.size.width, control.size.width);
    // Rows are 16 px apart (`gap-4`); the URL parse button is 36 x 36 (`h-9 w-9`).
    let url = bounds(&mut cx, "connection.connectionUrlOptional");
    let name = bounds(&mut cx, "connection.name");
    assert_eq!(name.top() - url.bottom(), px(16.));
    assert_eq!(bounds(&mut cx, "connection-url-parse").size, size(px(36.), px(36.)));
    press(&mut cx, "escape");
    press(&mut cx, "escape");

    // DynamoDB keeps the 560 px dialog and the plain 1 : 3 grid.
    open_config(&mut cx, "dynamodb");
    let label = bounds(&mut cx, "connection.name:label");
    let control = bounds(&mut cx, "connection.name:control");
    let fr = (control.size.width - px(32.)) / 3.;
    assert!((label.size.width - fr).abs() < px(0.5), "label {:?} = 1fr ({fr:?})", label.size.width);
    assert_eq!(control.size.height, px(32.));
}

#[gpui_kit::test]
fn type_button_returns_to_picker(cx: &mut TestAppContext) {
    let (_dir, mut cx) = workspace(cx);
    let dialog = open_config(&mut cx, "postgres");
    assert_eq!(bounds(&mut cx, "connection-type-button").size.height, px(38.), "py-2 + text-sm + border");
    click(&mut cx, "connection-type-button");
    assert_eq!(read(&mut cx, &dialog, |d, _| d.step()), DialogStep::Select);
    assert_eq!(read(&mut cx, &dialog, |d, _| d.picker.category), PickerCategory::Sql);
    assert_eq!(read(&mut cx, &dialog, |d, _| d.form.picker_value.clone()), "postgres");
}

#[gpui_kit::test]
fn url_enter_applies_and_toasts(cx: &mut TestAppContext) {
    let (_dir, mut cx) = workspace(cx);
    let dialog = open_config(&mut cx, "mysql");
    focus_input(&mut cx, &dialog, Field::Url);
    typed(&mut cx, "postgresql://pg-user:pg-pass@db.local:5433/app");
    let run_id = read(&mut cx, &dialog, |d, _| d.form.test_run_id);
    press(&mut cx, "enter");
    read(&mut cx, &dialog, |d, cx| {
        assert_eq!(d.form.picker_value, "postgres");
        assert_eq!(d.form.config.host, "db.local");
        assert_eq!(d.form.config.port, 5433);
        assert_eq!(d.form.config.username, "pg-user");
        assert_eq!(d.form.config.database.as_deref(), Some("app"));
        // The inputs show the applied values.
        assert_eq!(d.inputs.input(Field::Host).read(cx).value(), "db.local");
        assert_eq!(d.inputs.input(Field::Port).read(cx).value(), "5433");
        assert_eq!(d.inputs.input(Field::Name).read(cx).value(), "app", "an empty name takes the database");
        assert!(d.form.test_run_id > run_id, "resetTestState");
    });
    assert_eq!(toast_message(&mut cx).as_deref(), Some("Connection URL applied"));
    cx.executor().advance_clock(Duration::from_millis(1990));
    cx.run_until_parked();
    assert!(toast_message(&mut cx).is_some(), "still showing before 2000 ms");
    cx.executor().advance_clock(Duration::from_millis(20));
    cx.run_until_parked();
    assert_eq!(toast_message(&mut cx), None, "gone after 2000 ms");
}

#[gpui_kit::test]
fn url_failure_shows_message(cx: &mut TestAppContext) {
    let (_dir, mut cx) = workspace(cx);
    let dialog = open_config(&mut cx, "mysql");
    focus_input(&mut cx, &dialog, Field::Url);
    typed(&mut cx, "snowflake://x");
    click(&mut cx, "connection-url-parse");
    let expected = cx.update(|_, cx| {
        crate::i18n::t_args(
            cx,
            "connection.parseConnectionUrlFailed",
            &[("message", "Unsupported connection URL scheme: snowflake")],
        )
        .to_string()
    });
    assert_eq!(toast_message(&mut cx), Some(expected));
    assert_eq!(read(&mut cx, &dialog, |d, _| d.form.picker_value.clone()), "mysql", "the form is unchanged");
    cx.executor().advance_clock(Duration::from_millis(5010));
    cx.run_until_parked();
    assert_eq!(toast_message(&mut cx), None, "5000 ms");
}

#[gpui_kit::test]
fn group_select_only_when_creating_with_groups(cx: &mut TestAppContext) {
    let (_dir, mut cx) = workspace_with(cx, |services| {
        let layout = json!({
            "groups": [{ "id": "g1", "name": "Work" }, { "id": "g2", "name": "Prod" }],
            "order": [{ "type": "group", "id": "g1", "children": [{ "type": "group", "id": "g2", "children": [] }] }],
        });
        block(services.connections().save_layout(&layout)).expect("layout");
    });
    let dialog = cx.update(|window, cx| ConnectionDialog::open_new(Some("g2".into()), window, cx));
    crate::query::query_surface::tests::wait_until(&mut cx, |cx| read(cx, &dialog, |d, _| d.shows_group_select()));
    edit(&mut cx, &dialog, |d, window, cx| d.go_to_config("mysql", window, cx));
    assert!(cx.debug_bounds("connection-group-select").is_some());
    // The first option is "Default" (`connectionGroup.ungroupedLabel`), then the group paths.
    let labels = read(&mut cx, &dialog, |d, cx| d.group_select_labels(cx));
    assert_eq!(labels, ["Default", "Work", "Work / Prod"]);
    assert_eq!(english(&mut cx, "connectionGroup.ungroupedLabel"), "Default");
    // `initialConnectionGroupId`: the target group.
    assert_eq!(read(&mut cx, &dialog, |d, _| d.group.selected.clone()), Some("g2".into()));
    // The select sits in the Color row, after the swatches.
    let color = bounds(&mut cx, "connection.color");
    assert!(color.contains(&bounds(&mut cx, "connection-group-select").center()));
    press(&mut cx, "escape");
    press(&mut cx, "escape");

    // Editing never shows it.
    let dialog = open_edit(&mut cx, sqlite_config("sqlite"));
    cx.run_until_parked();
    assert!(!read(&mut cx, &dialog, |d, _| d.shows_group_select()));
    assert!(cx.debug_bounds("connection-group-select").is_none());
}

#[gpui_kit::test]
fn group_select_hidden_without_groups(cx: &mut TestAppContext) {
    let (_dir, mut cx) = workspace(cx);
    let dialog = open_config(&mut cx, "mysql");
    cx.run_until_parked();
    assert!(!read(&mut cx, &dialog, |d, _| d.shows_group_select()));
    assert!(cx.debug_bounds("connection-group").is_none());
}

#[gpui_kit::test]
fn color_swatches_and_custom_popover(cx: &mut TestAppContext) {
    let (_dir, mut cx) = workspace(cx);
    let dialog = open_config(&mut cx, "mysql");
    // Seven 24 px swatches ("none" first) and the custom trigger.
    for ix in 0..7 {
        let selector: &'static str = Box::leak(format!("connection-color-{ix}").into_boxed_str());
        assert_eq!(bounds(&mut cx, selector).size, size(px(24.), px(24.)));
    }
    assert_eq!(bounds(&mut cx, "connection-color-custom").size, size(px(24.), px(24.)));
    click(&mut cx, "connection-color-1");
    assert_eq!(read(&mut cx, &dialog, |d, _| d.form.config.color.clone()), Some("#22c55e".into()));
    click(&mut cx, "connection-color-0");
    assert_eq!(read(&mut cx, &dialog, |d, _| d.form.config.color.clone()), Some(String::new()));

    // The custom popover: the picker and the text input (`w-28 h-7`), below the trigger.
    click(&mut cx, "connection-color-custom");
    let trigger = bounds(&mut cx, "connection-color-custom");
    let popover = bounds(&mut cx, "connection-popover");
    assert!((popover.top() - (trigger.bottom() + px(4.))).abs() <= px(1.), "sideOffset 4");
    assert!((popover.center().x - trigger.center().x).abs() < px(1.), "align center");
    assert_eq!(bounds(&mut cx, "connection-custom-color-input").size, size(px(112.), px(28.)));
    focus_input(&mut cx, &dialog, Field::CustomColor);
    typed(&mut cx, "#123456");
    read(&mut cx, &dialog, |d, _| {
        assert_eq!(d.form.config.color.as_deref(), Some("#123456"));
        assert_eq!(d.form.custom_color_input, "#123456");
    });
    // The picker reports `#rrggbb`, as `<input type="color">` does.
    edit(&mut cx, &dialog, |d, window, cx| {
        let picker = d.color_picker.clone();
        let color = gpui_kit::Hsla::from(gpui_kit::rgb(0xabcdef));
        picker.update(cx, |picker, cx| picker.select_color(color, window, cx));
    });
    assert_eq!(read(&mut cx, &dialog, |d, _| d.form.config.color.clone()), Some("#abcdef".into()));
    // Esc closes the popover only; the dialog stays on the config step.
    press(&mut cx, "escape");
    assert!(cx.debug_bounds("connection-popover").is_none());
    assert!(is_open(&mut cx));
    assert_eq!(read(&mut cx, &dialog, |d, _| d.step()), DialogStep::Config);
    // A preset clears the custom input (`handlePresetClick`).
    click(&mut cx, "connection-color-5");
    read(&mut cx, &dialog, |d, _| {
        assert_eq!(d.form.config.color.as_deref(), Some("#3b82f6"));
        assert!(d.form.custom_color_input.is_empty());
    });
}

#[gpui_kit::test]
fn save_password_toggle_hint_switches(cx: &mut TestAppContext) {
    let (_dir, mut cx) = workspace(cx);
    let dialog = open_config(&mut cx, "mysql");
    assert!(read(&mut cx, &dialog, |d, _| d.form.config.save_password), "on by default");
    let checkbox = bounds(&mut cx, "connection-save-password");
    let password = bounds(&mut cx, &*Box::leak(format!("{PASSWORD_ROW}:control").into_boxed_str()));
    assert_eq!(checkbox.left(), password.left(), "in the control columns");
    assert_eq!(read(&mut cx, &dialog, |d, _| d.save_password_hint_key()), "connection.savePasswordHint");
    click(&mut cx, "connection-save-password");
    assert!(!read(&mut cx, &dialog, |d, _| d.form.config.save_password));
    assert_eq!(read(&mut cx, &dialog, |d, _| d.save_password_hint_key()), "connection.savePasswordSessionHint");
    assert!(cx.debug_bounds("connection-save-password-help").is_some());
}

#[gpui_kit::test]
fn footer_new_has_previous_test_save_and_connect_no_cancel(cx: &mut TestAppContext) {
    let (_dir, mut cx) = workspace(cx);
    let dialog = open_config(&mut cx, "mysql");
    let frame = bounds(&mut cx, FRAME);
    let footer = bounds(&mut cx, "connection-dialog-footer");
    assert_eq!(footer.bottom(), frame.bottom() - px(1.), "at the frame bottom");
    let back = bounds(&mut cx, "connection-footer-back");
    let visible = bounds(&mut cx, "connection-footer-visible-databases");
    let test = bounds(&mut cx, "connection-footer-test");
    let save = bounds(&mut cx, "connection-footer-save");
    assert!(back.right() < visible.left() && visible.right() < test.left() && test.right() < save.left());
    assert_eq!(save.right(), footer.right() - px(16.), "p-4");
    for b in [back, test, save] {
        assert_eq!(b.size.height, px(32.));
    }
    assert_eq!(english(&mut cx, "connection.back"), "Previous");
    assert_eq!(read(&mut cx, &dialog, |d, _| d.save_label_key()), "connection.saveAndConnect");
    assert_eq!(english(&mut cx, "connection.saveAndConnect"), "Save & Connect");
    assert!(cx.debug_bounds("connection-footer-cancel").is_none(), "no Cancel button");
    // The visible-databases picker (P2.8 Task 10a) is enabled with a connection target; its dialog
    // is covered by `visible_databases_button_loads_and_writes_the_form`.
    assert!(!read(&mut cx, &dialog, |d, _| d.is_loading_visible_databases()));
    // Previous goes back to the picker.
    click(&mut cx, "connection-footer-back");
    assert_eq!(read(&mut cx, &dialog, |d, _| d.step()), DialogStep::Select);

    // JDBC saves without connecting: "Save".
    let dialog2 = dialog.clone();
    edit(&mut cx, &dialog2, |d, window, cx| d.go_to_config("jdbc", window, cx));
    assert_eq!(read(&mut cx, &dialog, |d, _| d.save_label_key()), "connection.save");
}

#[gpui_kit::test]
fn footer_edit_has_test_save_only(cx: &mut TestAppContext) {
    let (_dir, mut cx) = workspace(cx);
    let dialog = open_edit(&mut cx, sqlite_config("sqlite"));
    assert!(cx.debug_bounds("connection-footer-back").is_none(), "no Previous while editing");
    assert!(cx.debug_bounds("connection-footer-test").is_some());
    assert!(cx.debug_bounds("connection-footer-save").is_some());
    assert_eq!(read(&mut cx, &dialog, |d, _| d.save_label_key()), "connection.save");
}

#[gpui_kit::test]
fn save_disabled_without_required_target(cx: &mut TestAppContext) {
    let (_dir, mut cx) = workspace(cx);
    let dialog = open_config(&mut cx, "mysql");
    assert!(read(&mut cx, &dialog, |d, _| d.can_save()));
    focus_input(&mut cx, &dialog, Field::Host);
    press(&mut cx, "cmd-a backspace");
    assert_eq!(read(&mut cx, &dialog, |d, _| d.form.config.host.clone()), "");
    assert!(!read(&mut cx, &dialog, |d, _| d.can_save()));
    click(&mut cx, "connection-footer-save");
    assert!(is_open(&mut cx));
    assert!(!read(&mut cx, &dialog, |d, _| d.is_saving()));
    // A typed URL is a target too (`connectionUrlInput.trim()`).
    focus_input(&mut cx, &dialog, Field::Url);
    typed(&mut cx, "mysql://root@127.0.0.1:3306/db");
    assert!(read(&mut cx, &dialog, |d, _| d.can_save()));
}

#[gpui_kit::test]
fn test_success_shows_green_status(cx: &mut TestAppContext) {
    let (dir, mut cx) = workspace(cx);
    let dialog = open_config(&mut cx, "sqlite");
    set_sqlite_path(&mut cx, &dialog, &sqlite_file(&dir, "ok.db"));
    click(&mut cx, "connection-footer-test");
    wait_test_done(&mut cx, &dialog);
    let (ok, message) = read(&mut cx, &dialog, |d, cx| d.test_result_message(cx)).expect("a result");
    assert!(ok);
    assert_eq!(message, "Connection successful");
    let status = bounds(&mut cx, "connection-test-status");
    assert!(bounds(&mut cx, "connection-dialog-footer").contains(&status.center()));
    assert!(cx.debug_bounds("connection-test-copy").is_none(), "Copy only on failure");
    assert!(cx.debug_bounds("connection-error-modal").is_none());
    // Tailwind v4.3.0 `green-600`, oklch(62.7% 0.194 149.214).
    assert_eq!(super::footer::TEST_SUCCESS_COLOR, 0x00a63e);
}

#[gpui_kit::test]
fn test_failure_shows_red_status_and_modal(cx: &mut TestAppContext) {
    let (dir, mut cx) = workspace(cx);
    let dialog = open_config(&mut cx, "sqlite");
    let missing = dir.path().join("missing").join("nope.db").to_string_lossy().into_owned();
    set_sqlite_path(&mut cx, &dialog, &missing);
    click(&mut cx, "connection-footer-test");
    wait_test_done(&mut cx, &dialog);
    let (ok, message) = read(&mut cx, &dialog, |d, cx| d.test_result_message(cx)).expect("a result");
    assert!(!ok);
    assert!(!message.is_empty());
    assert!(cx.debug_bounds("connection-test-copy").is_some());
    // Tailwind v4.3.0 `red-600`, oklch(57.7% 0.245 27.325).
    assert_eq!(super::footer::TEST_FAILURE_COLOR, 0xe7000b);
    // The "Connection failed" modal: 680 px, the full error, Copy error / Close.
    let modal = bounds(&mut cx, "connection-error-modal");
    assert!((modal.size.width - px(ERROR_MODAL_WIDTH)).abs() <= px(2.), "680 px wide: {:?}", modal.size.width);
    let detail = bounds(&mut cx, "connection-error-detail");
    assert!(detail.size.height <= px(288.));
    let shown = read(&mut cx, &dialog, |d, cx| {
        d.error_modal.as_ref().and_then(|(m, _)| m.upgrade()).map(|m| m.read(cx).detail.clone())
    })
    .expect("modal state");
    assert_eq!(shown, message, "the modal and the status line show the same translated error");
    // `DialogFooter sm:justify-end gap-2` (CD:9026-9037): compact Copy error and Close at the right.
    let footer = bounds(&mut cx, "connection-error-footer");
    let copy = bounds(&mut cx, "connection-error-copy");
    let close = bounds(&mut cx, "connection-error-close");
    assert!(close.size.width < footer.size.width / 3., "compact Close: {:?}", close.size.width);
    assert!((footer.right() - px(16.) - close.right()).abs() <= px(1.), "right-aligned");
    assert!((close.left() - copy.right() - px(8.)).abs() <= px(1.), "gap-2");
    click(&mut cx, "connection-error-copy");
    assert_eq!(cx.read_from_clipboard().and_then(|item| item.text()), Some(shown));
    assert_eq!(toast_message(&mut cx).as_deref(), Some("Copied"));
    click(&mut cx, "connection-error-close");
    assert!(cx.debug_bounds("connection-error-modal").is_none());
    assert!(is_open(&mut cx), "the dialog stays");
    // The status Copy button copies the status line.
    click(&mut cx, "connection-test-copy");
    assert_eq!(cx.read_from_clipboard().and_then(|item| item.text()), Some(message));
}

#[gpui_kit::test]
fn esc_after_error_modal_returns_focus_to_dialog(cx: &mut TestAppContext) {
    let (dir, mut cx) = workspace(cx);
    let mut config = sqlite_config("sqlite");
    config.host = dir.path().join("missing").join("x.db").to_string_lossy().into_owned();
    let dialog = open_edit(&mut cx, config);
    click(&mut cx, "connection-footer-test");
    wait_test_done(&mut cx, &dialog);
    assert!(cx.debug_bounds("connection-error-modal").is_some());
    // Esc closes the Root modal only, and the focus returns into the dialog.
    press(&mut cx, "escape");
    assert!(cx.debug_bounds("connection-error-modal").is_none());
    assert!(is_open(&mut cx));
    // The next Esc reaches the dialog: editing, so it closes.
    press(&mut cx, "escape");
    assert!(!is_open(&mut cx));
}

#[gpui_kit::test]
fn stale_test_result_is_ignored(cx: &mut TestAppContext) {
    let (dir, mut cx) = workspace(cx);
    let dialog = open_config(&mut cx, "sqlite");
    let missing = dir.path().join("missing").join("a.db").to_string_lossy().into_owned();
    set_sqlite_path(&mut cx, &dialog, &missing);
    // Test A, then a type switch (resetTestState), then test B.
    let config_a = read(&mut cx, &dialog, |d, _| d.submit_config("draft", "").unwrap().config);
    // A is still running when the type switch resets the test state (no frame in between), so its
    // real failure arrives afterwards and must be dropped.
    let run_a = edit(&mut cx, &dialog, |d, window, cx| {
        d.test(window, cx);
        let run_a = d.form.test_run_id;
        d.back_to_picker(window, cx);
        d.go_to_config("sqlite", window, cx);
        run_a
    });
    assert_eq!(read(&mut cx, &dialog, |d, _| d.current_test_state().clone()), TestState::Idle, "reset");
    set_sqlite_path(&mut cx, &dialog, &sqlite_file(&dir, "b.db"));
    let run_b = edit(&mut cx, &dialog, |d, window, cx| {
        d.test(window, cx);
        d.form.test_run_id
    });
    assert!(run_b > run_a);
    wait_test_done(&mut cx, &dialog);
    let after_b = read(&mut cx, &dialog, |d, _| d.current_test_state().clone());
    assert!(matches!(after_b, TestState::Done { run_id, ok: true, .. } if run_id == run_b));
    // A's result arriving late changes nothing (and no modal opens).
    edit(&mut cx, &dialog, move |d, window, cx| {
        d.finish_test(run_a, config_a, String::new(), Err("late failure".into()), window, cx)
    });
    assert_eq!(read(&mut cx, &dialog, |d, _| d.current_test_state().clone()), after_b);
    assert!(cx.debug_bounds("connection-error-modal").is_none());
}

#[gpui_kit::test]
fn test_state_resets_on_type_mode_and_url_apply(cx: &mut TestAppContext) {
    let (dir, mut cx) = workspace(cx);
    let dialog = open_config(&mut cx, "sqlite");
    let ok_file = sqlite_file(&dir, "r.db");
    let tested = |cx: &mut VisualTestContext| read(cx, &dialog, |d, cx| d.test_result_message(cx)).is_some();
    let run_test = |cx: &mut VisualTestContext| {
        click(cx, "connection-footer-test");
        wait_test_done(cx, &dialog);
    };
    set_sqlite_path(&mut cx, &dialog, &ok_file);
    run_test(&mut cx);
    assert!(tested(&mut cx));
    // A host keystroke keeps the result (Vue: no reset on input).
    focus_input(&mut cx, &dialog, Field::Name);
    typed(&mut cx, "renamed");
    assert!(tested(&mut cx), "typing keeps the result");

    // A type switch resets it.
    edit(&mut cx, &dialog, |d, window, cx| {
        d.back_to_picker(window, cx);
    });
    assert!(!tested(&mut cx), "back to the picker resets");
    edit(&mut cx, &dialog, |d, window, cx| d.go_to_config("sqlite", window, cx));
    set_sqlite_path(&mut cx, &dialog, &ok_file);
    run_test(&mut cx);
    edit(&mut cx, &dialog, |d, _, cx| d.select_type("duckdb", cx));
    assert!(!tested(&mut cx), "type switch resets");

    // A mode switch in the form (Elasticsearch Direct / Kibana) resets it.
    edit(&mut cx, &dialog, |d, _, cx| d.select_type("sqlite", cx));
    set_sqlite_path(&mut cx, &dialog, &ok_file);
    run_test(&mut cx);
    assert!(tested(&mut cx));
    edit(&mut cx, &dialog, |d, _, _| {
        d.form.config.db_type = dbx_core::models::connection::DatabaseType::Elasticsearch;
        d.form.set_elasticsearch_mode(crate::connections::form::ElasticsearchMode::Kibana);
    });
    assert!(!tested(&mut cx), "mode switch resets");

    // A URL apply resets it; a host keystroke does not.
    edit(&mut cx, &dialog, |d, _, cx| d.select_type("mysql", cx));
    edit(&mut cx, &dialog, |d, _, cx| d.select_type("sqlite", cx));
    set_sqlite_path(&mut cx, &dialog, &ok_file);
    run_test(&mut cx);
    edit(&mut cx, &dialog, |d, window, cx| {
        d.select_type("mysql", cx);
        d.go_to_config("mysql", window, cx);
    });
    edit(&mut cx, &dialog, |d, _, _| {
        // Pretend a MySQL test succeeded for the current identity.
        let run_id = d.form.test_run_id;
        d.test_state =
            TestState::Done { run_id, ok: true, message: "ok".into(), scope: super::dialog::TestScope::Connection };
    });
    focus_input(&mut cx, &dialog, Field::Host);
    typed(&mut cx, "x");
    assert!(tested(&mut cx), "a host keystroke keeps the result");
    focus_input(&mut cx, &dialog, Field::Url);
    typed(&mut cx, "mysql://root@127.0.0.1:3307/db");
    press(&mut cx, "enter");
    assert!(!tested(&mut cx), "URL apply resets");
}

#[gpui_kit::test]
fn save_new_sqlite_closes_and_emits_connect_events(cx: &mut TestAppContext) {
    let (dir, mut cx) = workspace(cx);
    let dialog = open_config(&mut cx, "sqlite");
    let seen = events(&mut cx, &dialog);
    set_sqlite_path(&mut cx, &dialog, &sqlite_file(&dir, "save.db"));
    focus_input(&mut cx, &dialog, Field::Name);
    typed(&mut cx, "Lite One");
    click(&mut cx, "connection-footer-save");
    crate::query::query_surface::tests::wait_until(&mut cx, |_| seen.borrow().len() >= 4);
    let seen = seen.borrow();
    match seen.as_slice() {
        [ConnectionDialogEvent::Saved { config, created: true }, ConnectionDialogEvent::Closed, ConnectionDialogEvent::ConnectStarted(started), ConnectionDialogEvent::ConnectSucceeded(succeeded)] =>
        {
            assert_eq!(config.name, "Lite One");
            assert_eq!(started, "Lite One");
            assert_eq!(succeeded, "Lite One");
        }
        _ => panic!("unexpected events ({} of them)", seen.len()),
    }
    drop(seen);
    assert!(!is_open(&mut cx));
    assert_eq!(secret_rows(&mut cx), 0);
    let saved = cx.update(|_, cx| cx.global::<Services>().clone());
    let configs = block(saved.connections().load_all()).expect("saved");
    assert_eq!(configs.len(), 1);
    assert_eq!(configs[0].name, "Lite One");
}

#[gpui_kit::test]
fn save_edit_keeps_id_and_closes(cx: &mut TestAppContext) {
    let (dir, mut cx) = workspace(cx);
    let file = sqlite_file(&dir, "edit.db");
    let mut config = sqlite_config("sqlite");
    config.host = file;
    let services = cx.update(|_, cx| cx.global::<Services>().clone());
    block(services.connections().upsert(config.clone())).expect("seed");
    let dialog = open_edit(&mut cx, config);
    let seen = events(&mut cx, &dialog);
    focus_input(&mut cx, &dialog, Field::Name);
    press(&mut cx, "cmd-a backspace");
    typed(&mut cx, "Renamed");
    click(&mut cx, "connection-footer-save");
    crate::query::query_surface::tests::wait_until(&mut cx, |_| seen.borrow().len() >= 2);
    assert!(matches!(
        seen.borrow().as_slice(),
        [ConnectionDialogEvent::Saved { created: false, .. }, ConnectionDialogEvent::Closed]
    ));
    assert!(!is_open(&mut cx));
    let saved = block(services.connections().get("saved-1")).unwrap().expect("same id");
    assert_eq!(saved.name, "Renamed");
    assert_eq!(block(services.connections().load_all()).unwrap().len(), 1);
    assert_eq!(secret_rows(&mut cx), 0);
}

#[gpui_kit::test]
fn database_info_row_after_test_and_popover_rows(cx: &mut TestAppContext) {
    let (dir, mut cx) = workspace(cx);
    let dialog = open_config(&mut cx, "sqlite");
    set_sqlite_path(&mut cx, &dialog, &sqlite_file(&dir, "info.db"));
    // Before a test: "Current configuration" and the configured product.
    assert_eq!(read(&mut cx, &dialog, |d, cx| d.database_info_status(cx)), "Current configuration");
    assert_eq!(bounds(&mut cx, "connection-database-info").size.height, px(36.), "h-9");
    click(&mut cx, "connection-footer-test");
    wait_test_done(&mut cx, &dialog);
    assert_eq!(read(&mut cx, &dialog, |d, cx| d.database_info_status(cx)), "Tested");
    let rows = read(&mut cx, &dialog, |d, cx| d.database_info_display_rows(cx));
    assert!(rows.iter().any(|(key, _, _)| *key == "productName"), "{rows:?}");
    // The popover opens above the row (side top, align start) with one line per field.
    click(&mut cx, "connection-database-info");
    let row = bounds(&mut cx, "connection-database-info");
    let popover = bounds(&mut cx, "connection-popover");
    assert!((popover.bottom() - (row.top() - px(4.))).abs() <= px(1.), "sideOffset 4");
    assert!((popover.left() - row.left()).abs() <= px(1.), "align start");
    assert_eq!(bounds(&mut cx, "connection-database-info-popover").size.width, px(360.));
    for (key, _, _) in &rows {
        let selector: &'static str = Box::leak(format!("connection-database-info-value-{key}").into_boxed_str());
        assert!(cx.debug_bounds(selector).is_some(), "{selector}");
    }
    // A change of the identity makes the info "Current configuration" again.
    press(&mut cx, "escape");
    set_sqlite_path(&mut cx, &dialog, &sqlite_file(&dir, "other.db"));
    assert_eq!(read(&mut cx, &dialog, |d, cx| d.database_info_status(cx)), "Current configuration");
}

#[gpui_kit::test]
fn notes_show_switch_persists_on_save(cx: &mut TestAppContext) {
    let (dir, mut cx) = workspace(cx);
    let stored = |cx: &mut VisualTestContext| {
        cx.update(|_, cx| cx.global::<EditorSettingsView>().get(SHOW_NOTES_KEY).and_then(serde_json::Value::as_bool))
    };
    let before = stored(&mut cx);
    assert_ne!(before, Some(true));
    let dialog = open_config(&mut cx, "sqlite");
    set_sqlite_path(&mut cx, &dialog, &sqlite_file(&dir, "notes.db"));
    focus_input(&mut cx, &dialog, Field::Name);
    typed(&mut cx, "Noted");
    edit(&mut cx, &dialog, |d, window, cx| {
        let note = d.inputs.note.clone();
        note.update(cx, |note, cx| note.focus(window, cx));
    });
    typed(&mut cx, "a note");
    assert_eq!(read(&mut cx, &dialog, |d, _| d.form.config.note.clone()), "a note");
    click(&mut cx, "connection-note-show");
    assert!(read(&mut cx, &dialog, |d, _| d.form.show_note_in_sidebar));
    assert_eq!(stored(&mut cx), before, "not written before Save");
    let seen = events(&mut cx, &dialog);
    click(&mut cx, "connection-footer-save");
    crate::query::query_surface::tests::wait_until(&mut cx, |_| !seen.borrow().is_empty());
    assert_eq!(stored(&mut cx), Some(true), "written on Save");
    let services = cx.update(|_, cx| cx.global::<Services>().clone());
    let reloaded = EditorSettingsView::load(&services.storage, services::runtime().unwrap());
    assert_eq!(reloaded.get(SHOW_NOTES_KEY).and_then(serde_json::Value::as_bool), Some(true));
}

#[gpui_kit::test]
fn reset_closes_error_modal(cx: &mut TestAppContext) {
    let (dir, mut cx) = workspace(cx);
    let dialog = open_config(&mut cx, "sqlite");
    let missing = dir.path().join("missing").join("r.db").to_string_lossy().into_owned();
    set_sqlite_path(&mut cx, &dialog, &missing);
    click(&mut cx, "connection-footer-test");
    wait_test_done(&mut cx, &dialog);
    assert!(cx.debug_bounds("connection-error-modal").is_some());
    // `resetTestState` sets `showConnectionErrorDialog = false` (CD:4471).
    edit(&mut cx, &dialog, |d, _, cx| d.select_type("duckdb", cx));
    cx.run_until_parked();
    assert!(cx.debug_bounds("connection-error-modal").is_none());
    assert!(is_open(&mut cx), "only the modal closes");
}

/// `onDbTypeChange` on a new connection runs `resetForm({ preservePickerState: true })`
/// (CD:2782-2786, CD:4998-5003): the Group choice returns to `initialConnectionGroupId` and the
/// note-visibility draft is dropped.
#[gpui_kit::test]
fn type_switch_on_new_resets_group_and_note_draft(cx: &mut TestAppContext) {
    let (_dir, mut cx) = workspace(cx);
    let dialog = open_config(&mut cx, "mysql");
    edit(&mut cx, &dialog, |d, window, cx| {
        let options = vec![("g1".to_string(), "Work".to_string()), ("g2".to_string(), "Home".to_string())];
        d.set_group_options(options, None, window, cx);
        d.group.selected = Some("g2".into());
        d.note_draft_dirty = true;
        d.form.show_note_in_sidebar = true;
        cx.notify();
    });
    cx.run_until_parked();
    let shown_group = |cx: &mut VisualTestContext| {
        read(cx, &dialog, |d, cx| d.group.select.as_ref().and_then(|s| s.read(cx).selected_value().cloned()))
    };
    assert_eq!(shown_group(&mut cx).as_deref(), Some("g2"));

    edit(&mut cx, &dialog, |d, _, cx| d.select_type("postgres", cx));
    cx.run_until_parked();
    assert_eq!(read(&mut cx, &dialog, |d, _| d.group.selected.clone()), None, "back to the initial group");
    assert!(!read(&mut cx, &dialog, |d, _| d.note_draft_dirty), "the note draft is dropped");
    assert!(!read(&mut cx, &dialog, |d, _| d.form.show_note_in_sidebar));
    assert_eq!(
        shown_group(&mut cx).as_deref(),
        Some(super::config::connection_tab::UNGROUPED_CONNECTION_GROUP),
        "the Select follows"
    );
}

/// The stale modal's self-cancel closes `Root`'s topmost dialog, so it waits while a newer
/// `Root` dialog sits above it and closes once it is on top again.
#[gpui_kit::test]
fn stale_error_modal_waits_under_a_newer_root_dialog(cx: &mut TestAppContext) {
    let (dir, mut cx) = workspace(cx);
    let dialog = open_config(&mut cx, "sqlite");
    let missing = dir.path().join("missing").join("w.db").to_string_lossy().into_owned();
    set_sqlite_path(&mut cx, &dialog, &missing);
    click(&mut cx, "connection-footer-test");
    wait_test_done(&mut cx, &dialog);
    assert!(cx.debug_bounds("connection-error-modal").is_some());
    cx.update(|window, cx| {
        window.open_dialog(cx, |modal, _, _| {
            modal
                .entrance(gpui_kit::component::dialog::DialogEntrance::None)
                .child(div().debug_selector(|| "probe".into()).size(px(120.)))
        })
    });
    cx.run_until_parked();
    edit(&mut cx, &dialog, |d, _, cx| d.select_type("duckdb", cx));
    cx.run_until_parked();
    assert!(cx.debug_bounds("probe").is_some(), "the newer dialog is not closed by the stale modal");
    assert!(cx.debug_bounds("connection-error-modal").is_some(), "the stale modal waits");

    cx.update(|window, cx| window.close_dialog(cx));
    cx.run_until_parked();
    edit(&mut cx, &dialog, |_, _, cx| cx.notify());
    cx.run_until_parked();
    assert!(cx.debug_bounds("probe").is_none());
    assert!(cx.debug_bounds("connection-error-modal").is_none(), "closed once on top");
    assert!(is_open(&mut cx), "only the modal closes");
}

// ---------------------------------------------------------------------------------------------
// Task 8: the Advanced (CD:8279-8675), TLS/SSL (CD:7919-8277) and Tunnel / Proxy (CD:8676-8924)
// tabs, the file pickers (CD:5481-5607) and Test SSH tunnel (CD:3594-3614).
// ---------------------------------------------------------------------------------------------

use dbx_core::models::connection::TransportLayerConfig;

use super::config::tls_tab::{MYSQL_TLS_MODES, POSTGRES_SSL_MODES};
use super::config::SelectField;
use crate::i18n::t_args;

/// A new dialog on `tab` of `value`.
fn open_tab(cx: &mut VisualTestContext, value: &str, tab: ConfigTab) -> Entity<ConnectionDialog> {
    let dialog = open_config(cx, value);
    edit(cx, &dialog, |d, _, cx| d.set_config_tab(tab, cx));
    dialog
}

/// Replaces the text of `field` with `text`, as a user would.
fn retype(cx: &mut VisualTestContext, dialog: &Entity<ConnectionDialog>, field: Field, text: &str) {
    focus_input(cx, dialog, field);
    press(cx, "cmd-a backspace");
    if !text.is_empty() {
        typed(cx, text);
    }
}

/// Replaces the field's text with a paste (a typed `/` is not accepted by the structured fields).
fn repaste(cx: &mut VisualTestContext, dialog: &Entity<ConnectionDialog>, field: Field, text: &str) {
    focus_input(cx, dialog, field);
    press(cx, "cmd-a");
    cx.update(|_, cx| cx.write_to_clipboard(gpui_kit::ClipboardItem::new_string(text.to_string())));
    press(cx, "cmd-v");
}

fn shown(cx: &mut VisualTestContext, dialog: &Entity<ConnectionDialog>, field: Field) -> String {
    read(cx, dialog, |d, cx| d.inputs.input(field).read(cx).value().to_string())
}

fn submitted(cx: &mut VisualTestContext, dialog: &Entity<ConnectionDialog>) -> ConnectionConfig {
    read(cx, dialog, |d, _| d.submit_config("draft", "").map(|s| s.config).expect("submits"))
}

fn url_params(cx: &mut VisualTestContext, dialog: &Entity<ConnectionDialog>) -> String {
    read(cx, dialog, |d, _| d.form.config.url_params.clone().unwrap_or_default())
}

fn select_value(cx: &mut VisualTestContext, dialog: &Entity<ConnectionDialog>, field: SelectField) -> Option<String> {
    read(cx, dialog, |d, cx| d.select_value(field, cx))
}

fn choose(cx: &mut VisualTestContext, dialog: &Entity<ConnectionDialog>, field: SelectField, value: &str) {
    let value = value.to_string();
    edit(cx, dialog, move |d, window, cx| d.on_select(field, &value, window, cx));
}

fn close(cx: &mut VisualTestContext, dialog: &Entity<ConnectionDialog>) {
    edit(cx, dialog, |d, window, cx| d.close(window, cx));
}

fn rows_rendered(cx: &mut VisualTestContext, dialog: &Entity<ConnectionDialog>, tab: ConfigTab) -> Vec<&'static str> {
    let rows = read(cx, dialog, |d, _| {
        let rows = d.config_rows();
        assert_eq!(rows, form_rows(&d.form, tab, &d.row_context()));
        rows
    });
    assert_rows_render_in_order(cx, &rows);
    rows
}

#[gpui_kit::test]
fn advanced_rows_match_manifest_for_mysql_mongodb_redis_dolt(cx: &mut TestAppContext) {
    let (_dir, mut cx) = workspace(cx);
    let common = ["connection.connectTimeout", "connection.queryTimeout"];
    let cases: [(&str, Vec<&str>); 4] = [
        ("mysql", [&common[..], &["connection.keepaliveInterval", "connection.readOnly", "text:PROD"]].concat()),
        (
            "mongodb",
            [
                &common[..],
                &["connection.idleTimeout", "connection.keepaliveInterval", "connection.readOnly", "text:PROD"],
            ]
            .concat(),
        ),
        (
            "redis",
            [
                &common[..],
                &["connection.keepaliveInterval", "connection.readOnly", "text:PROD", "settings.redisScanPageSize"],
            ]
            .concat(),
        ),
        (
            "dolt",
            [
                &common[..],
                &[
                    "connection.keepaliveInterval",
                    "connection.doltShowSystemTables",
                    "connection.readOnly",
                    "text:PROD",
                ],
            ]
            .concat(),
        ),
    ];
    for (value, expected) in cases {
        let dialog = open_tab(&mut cx, value, ConfigTab::Advanced);
        assert_eq!(rows_rendered(&mut cx, &dialog, ConfigTab::Advanced), expected, "{value}");
        close(&mut cx, &dialog);
    }
    // PostgreSQL is schema-aware: Show System Schemas and the notes path follow Read Only.
    let dialog = open_tab(&mut cx, "postgres", ConfigTab::Advanced);
    let rows = rows_rendered(&mut cx, &dialog, ConfigTab::Advanced);
    assert_eq!(
        rows[3..],
        ["connection.readOnly", "connection.showSystemSchemas", "connection.docsNotesPath", "text:PROD"]
    );
    // The switch and the boxes write their fields.
    click(&mut cx, "connection-keepalive-enabled");
    assert_eq!(read(&mut cx, &dialog, |d, _| d.form.config.keepalive_interval_secs), 0, "off sets 0");
    click(&mut cx, "connection-keepalive-enabled");
    assert_eq!(read(&mut cx, &dialog, |d, _| d.form.config.keepalive_interval_secs), 30, "on restores 30");
    click(&mut cx, "connection-read-only");
    click(&mut cx, "connection-show-system-schemas");
    let config = read(&mut cx, &dialog, |d, _| d.form.config.clone());
    assert!(config.read_only && config.show_system_schemas);
    retype(&mut cx, &dialog, Field::DocsNotesPath, "/notes");
    assert_eq!(read(&mut cx, &dialog, |d, _| d.form.config.docs_notes_path.clone()).as_deref(), Some("/notes"));
    close(&mut cx, &dialog);

    // Dolt's system-table box lives in `external_config` and survives the submit.
    let dialog = open_tab(&mut cx, "dolt", ConfigTab::Advanced);
    click(&mut cx, "connection-dolt-system-tables");
    assert_eq!(submitted(&mut cx, &dialog).external_config, Some(json!({ "doltShowSystemTables": true })));
    close(&mut cx, &dialog);
    // Redis: the SCAN page size select (`REDIS_SCAN_PAGE_SIZE_OPTIONS`).
    let dialog = open_tab(&mut cx, "redis", ConfigTab::Advanced);
    assert_eq!(select_value(&mut cx, &dialog, SelectField::RedisScanPageSize).as_deref(), Some("1000"));
    let labels = read(&mut cx, &dialog, |d, cx| d.select_labels(SelectField::RedisScanPageSize, cx));
    assert_eq!(labels.len(), 5);
    choose(&mut cx, &dialog, SelectField::RedisScanPageSize, "5000");
    assert_eq!(read(&mut cx, &dialog, |d, _| d.form.config.redis_scan_page_size), Some(5000));
}

#[gpui_kit::test]
fn global_timeout_card_edits_draft_and_save_persists_global(cx: &mut TestAppContext) {
    let (dir, mut cx) = workspace(cx);
    let stored = |cx: &mut VisualTestContext| {
        cx.update(|_, cx| {
            cx.global::<EditorSettingsView>().get("globalConnectTimeoutSecs").and_then(serde_json::Value::as_u64)
        })
    };
    let before = stored(&mut cx);
    assert_ne!(before, Some(25));
    // Editing the Global value changes only the draft; closing drops it.
    let dialog = open_tab(&mut cx, "sqlite", ConfigTab::Advanced);
    retype(&mut cx, &dialog, Field::GlobalConnectTimeout, "25");
    assert_eq!(read(&mut cx, &dialog, |d, _| d.form.global_drafts.connect_secs), 25);
    close(&mut cx, &dialog);
    assert_eq!(stored(&mut cx), before, "close does not persist");
    let dialog = open_tab(&mut cx, "sqlite", ConfigTab::Advanced);
    assert_ne!(shown(&mut cx, &dialog, Field::GlobalConnectTimeout), "25", "a reopened dialog starts from settings");

    // Save writes `globalConnectTimeoutSecs` (`persistGlobalTimeoutDrafts`).
    set_sqlite_path(&mut cx, &dialog, &sqlite_file(&dir, "global.db"));
    retype(&mut cx, &dialog, Field::GlobalConnectTimeout, "25");
    let seen = events(&mut cx, &dialog);
    click(&mut cx, "connection-footer-save");
    crate::query::query_surface::tests::wait_until(&mut cx, |_| !seen.borrow().is_empty());
    assert_eq!(stored(&mut cx), Some(25));
}

#[gpui_kit::test]
fn connection_timeout_card_clamps(cx: &mut TestAppContext) {
    let (_dir, mut cx) = workspace(cx);
    let dialog = open_tab(&mut cx, "mysql", ConfigTab::Advanced);
    assert!(read(&mut cx, &dialog, |d, _| d.form.inherit.connect), "a new form uses Global");
    click(&mut cx, "connection-connect-timeout-connection");
    assert!(!read(&mut cx, &dialog, |d, _| d.form.inherit.connect));
    // 0 stays in the input and submits as 1; 301 is clamped to 300 at once
    // (`clampConnectTimeoutInput`, `normalizeConnectTimeoutSecs`).
    retype(&mut cx, &dialog, Field::ConnectTimeout, "0");
    assert_eq!(shown(&mut cx, &dialog, Field::ConnectTimeout), "0");
    assert_eq!(submitted(&mut cx, &dialog).connect_timeout_secs, 1);
    retype(&mut cx, &dialog, Field::ConnectTimeout, "301");
    assert_eq!(shown(&mut cx, &dialog, Field::ConnectTimeout), "300");
    assert_eq!(submitted(&mut cx, &dialog).connect_timeout_secs, 300);
    // The query timeout allows 0 (no limit) and clamps above 3600.
    click(&mut cx, "connection-query-timeout-connection");
    retype(&mut cx, &dialog, Field::QueryTimeout, "3601");
    assert_eq!(shown(&mut cx, &dialog, Field::QueryTimeout), "3600");
    retype(&mut cx, &dialog, Field::QueryTimeout, "0");
    assert_eq!(submitted(&mut cx, &dialog).query_timeout_secs, 0);
    // The Global card's input clamps the same way and is what a Global card submits.
    click(&mut cx, "connection-connect-timeout-global");
    retype(&mut cx, &dialog, Field::GlobalConnectTimeout, "999");
    assert_eq!(shown(&mut cx, &dialog, Field::GlobalConnectTimeout), "300");
    assert_eq!(submitted(&mut cx, &dialog).connect_timeout_secs, 300);
}

#[gpui_kit::test]
fn production_block_toggle_and_scope(cx: &mut TestAppContext) {
    let (_dir, mut cx) = workspace(cx);
    let dialog = open_tab(&mut cx, "mysql", ConfigTab::Advanced);
    assert!(cx.debug_bounds("connection-production-scope").is_none(), "off: only the description");
    click(&mut cx, "connection-production-enable");
    assert!(read(&mut cx, &dialog, |d, _| d.form.production_protection_enabled));
    assert!(read(&mut cx, &dialog, |d, _| d.form.config.is_production), "starts with the whole connection");
    assert!(cx.debug_bounds("connection-production-scope").is_some());
    assert!(cx.debug_bounds("connection-production-databases-picker").is_none());
    // "Selected databases": the picker button shows (the dialog is covered by
    // `production_picker_counts_selected`).
    click(&mut cx, "connection-production-scope-databases");
    assert!(!read(&mut cx, &dialog, |d, _| d.form.config.is_production));
    assert!(cx.debug_bounds("connection-production-databases-picker").is_some());
    assert!(read(&mut cx, &dialog, |d, _| d.production_picker_enabled()));
    click(&mut cx, "connection-production-scope-connection");
    assert!(read(&mut cx, &dialog, |d, _| d.form.config.is_production));
    // Off clears both.
    click(&mut cx, "connection-production-enable");
    let config = read(&mut cx, &dialog, |d, _| d.form.config.clone());
    assert!(!config.is_production && config.production_databases.is_empty());
    close(&mut cx, &dialog);

    // A single-database type cannot choose databases (`canSelectProductionDatabases`).
    let dialog = open_tab(&mut cx, "oracle", ConfigTab::Advanced);
    click(&mut cx, "connection-production-enable");
    click(&mut cx, "connection-production-scope-databases");
    assert!(read(&mut cx, &dialog, |d, _| d.form.config.is_production), "the trigger is disabled");
}

#[gpui_kit::test]
fn mysql_tls_mode_select_values(cx: &mut TestAppContext) {
    let (_dir, mut cx) = workspace(cx);
    let dialog = open_tab(&mut cx, "mysql", ConfigTab::Tls);
    assert_eq!(
        rows_rendered(&mut cx, &dialog, ConfigTab::Tls),
        [
            "connection.mysqlCleartextPasswordAuth",
            "connection.mysqlTlsMode",
            "connection.caCertPath",
            "connection.mysqlClientCert"
        ]
    );
    // CD:8098-8104, in order.
    let values: Vec<&str> = MYSQL_TLS_MODES.iter().map(|(value, _)| *value).collect();
    assert_eq!(values, ["disabled", "preferred", "required", "verify_ca", "verify_identity"]);
    let labels = read(&mut cx, &dialog, |d, cx| d.select_labels(SelectField::MysqlTlsMode, cx));
    let expected: Vec<String> = MYSQL_TLS_MODES.iter().map(|(_, key)| english(&mut cx, key)).collect();
    assert_eq!(labels, expected);
    // A new MySQL form reads "disabled" (`mysqlTlsModeFromParams`, no params, ssl off).
    assert_eq!(select_value(&mut cx, &dialog, SelectField::MysqlTlsMode).as_deref(), Some("disabled"));
    assert!(read(&mut cx, &dialog, |d, _| d.mysql_tls_paths_disabled()));
    // verify_ca: ssl on, the CA / client rows enabled (`applyMysqlTlsMode`).
    choose(&mut cx, &dialog, SelectField::MysqlTlsMode, "verify_ca");
    assert!(read(&mut cx, &dialog, |d, _| d.form.config.ssl));
    assert_eq!(url_params(&mut cx, &dialog), "require_ssl=true&verify_ca=true&verify_identity=false");
    assert!(!read(&mut cx, &dialog, |d, _| d.mysql_tls_paths_disabled()));
    assert_eq!(select_value(&mut cx, &dialog, SelectField::MysqlTlsMode).as_deref(), Some("verify_ca"));
    // The client certificate goes to `ssl-cert`.
    retype(&mut cx, &dialog, Field::MysqlClientCert, "/c.pem");
    assert!(url_params(&mut cx, &dialog).ends_with("&ssl-cert=%2Fc.pem"), "{}", url_params(&mut cx, &dialog));
    choose(&mut cx, &dialog, SelectField::MysqlTlsMode, "preferred");
    assert!(!read(&mut cx, &dialog, |d, _| d.form.config.ssl));
    assert_eq!(url_params(&mut cx, &dialog), "ssl-cert=%2Fc.pem&ssl-mode=preferred");
    assert!(read(&mut cx, &dialog, |d, _| d.mysql_tls_paths_disabled()));
    // The cleartext password switch.
    click(&mut cx, "connection-mysql-cleartext");
    assert!(url_params(&mut cx, &dialog).ends_with("&enable_cleartext_plugin=true"));
}

#[gpui_kit::test]
fn postgres_tls_mode_and_legacy_toggle(cx: &mut TestAppContext) {
    let (_dir, mut cx) = workspace(cx);
    let dialog = open_tab(&mut cx, "postgres", ConfigTab::Tls);
    assert_eq!(
        rows_rendered(&mut cx, &dialog, ConfigTab::Tls),
        [
            "connection.postgresSslMode",
            "connection.postgresLegacyTls",
            "connection.postgresServerCert",
            "connection.postgresClientCert"
        ]
    );
    let values: Vec<&str> = POSTGRES_SSL_MODES.iter().map(|(value, _)| *value).collect();
    assert_eq!(values, ["disable", "prefer", "require", "verify-ca", "verify-full"]);
    assert_eq!(select_value(&mut cx, &dialog, SelectField::PostgresSslMode).as_deref(), Some("prefer"));
    choose(&mut cx, &dialog, SelectField::PostgresSslMode, "require");
    assert!(read(&mut cx, &dialog, |d, _| d.form.config.ssl));
    assert_eq!(url_params(&mut cx, &dialog), "sslmode=require");
    click(&mut cx, "connection-postgres-legacy-tls");
    assert_eq!(url_params(&mut cx, &dialog), "sslmode=require&legacy_tls=true");
    click(&mut cx, "connection-postgres-legacy-tls");
    assert_eq!(url_params(&mut cx, &dialog), "sslmode=require");
    retype(&mut cx, &dialog, Field::PostgresRootCert, "/ca.pem");
    assert_eq!(url_params(&mut cx, &dialog), "sslmode=require&sslrootcert=%2Fca.pem");
    // `disable` turns ssl off and disables the switch and the paths.
    choose(&mut cx, &dialog, SelectField::PostgresSslMode, "disable");
    assert!(!read(&mut cx, &dialog, |d, _| d.form.config.ssl));
    click(&mut cx, "connection-postgres-legacy-tls");
    assert!(!url_params(&mut cx, &dialog).contains("legacy_tls"), "disabled switch");
}

/// The certificate and key paths live in `url_params` through a trimming setter; typing a path
/// with a space key by key keeps the space (Vue's DOM keeps the typed text while the trimmed
/// value is unchanged).
#[gpui_kit::test]
fn tls_paths_keep_typed_spaces(cx: &mut TestAppContext) {
    let (_dir, mut cx) = workspace(cx);
    let dialog = open_tab(&mut cx, "postgres", ConfigTab::Tls);
    choose(&mut cx, &dialog, SelectField::PostgresSslMode, "require");
    focus_input(&mut cx, &dialog, Field::PostgresRootCert);
    for key in "/a b.pem".chars() {
        typed(&mut cx, &key.to_string());
    }
    assert_eq!(shown(&mut cx, &dialog, Field::PostgresRootCert), "/a b.pem");
    assert_eq!(url_params(&mut cx, &dialog), "sslmode=require&sslrootcert=%2Fa+b.pem");

    edit(&mut cx, &dialog, |d, window, cx| {
        d.back_to_picker(window, cx);
        d.go_to_config("mysql", window, cx);
        d.set_config_tab(ConfigTab::Tls, cx);
    });
    choose(&mut cx, &dialog, SelectField::MysqlTlsMode, "required");
    focus_input(&mut cx, &dialog, Field::MysqlClientCert);
    for key in "/my cert.pem".chars() {
        typed(&mut cx, &key.to_string());
    }
    assert_eq!(shown(&mut cx, &dialog, Field::MysqlClientCert), "/my cert.pem");
    assert!(url_params(&mut cx, &dialog).contains("ssl-cert=%2Fmy+cert.pem"), "{}", url_params(&mut cx, &dialog));
}

#[gpui_kit::test]
fn cassandra_store_password_requires_path(cx: &mut TestAppContext) {
    let (_dir, mut cx) = workspace(cx);
    let dialog = open_tab(&mut cx, "cassandra", ConfigTab::Tls);
    assert_eq!(
        rows_rendered(&mut cx, &dialog, ConfigTab::Tls),
        ["text:SSL/TLS", "connection.cassandraTruststore", "connection.cassandraKeystore"]
    );
    click(&mut cx, "connection-tls-enabled");
    assert!(read(&mut cx, &dialog, |d, _| d.form.config.ssl));
    retype(&mut cx, &dialog, Field::CassandraTruststorePassword, "store-secret");
    assert_eq!(read(&mut cx, &dialog, |d, _| d.form.cassandra_tls.truststore_password.clone()), "store-secret");
    let error = read(&mut cx, &dialog, |d, cx| {
        d.submit_config("draft", "").map(|_| ()).map_err(|e| e.render(&|key, args| t_args(cx, key, args).to_string()))
    });
    assert_eq!(error, Err(english(&mut cx, "connection.cassandraTruststorePasswordRequiresPath")));
    // Save shows it as the red status line.
    click(&mut cx, "connection-footer-save");
    let (ok, message) = read(&mut cx, &dialog, |d, cx| d.test_result_message(cx)).expect("a result");
    assert!(!ok);
    assert_eq!(message, english(&mut cx, "connection.cassandraTruststorePasswordRequiresPath"));
    press(&mut cx, "escape");
    // A path makes it valid.
    retype(&mut cx, &dialog, Field::CassandraTruststorePath, "/trust.jks");
    let external = submitted(&mut cx, &dialog).external_config.expect("cassandra tls config");
    assert_eq!(external["tls"]["truststore_path"], json!("/trust.jks"));
}

#[gpui_kit::test]
fn browse_button_fills_path(cx: &mut TestAppContext) {
    let (_dir, mut cx) = workspace(cx);
    let dialog = open_tab(&mut cx, "clickhouse", ConfigTab::Tls);
    assert_eq!(rows_rendered(&mut cx, &dialog, ConfigTab::Tls), ["text:SSL/TLS", "connection.caCertPath"]);
    // Disabled while SSL/TLS is off (CD:8266): no prompt opens.
    click(&mut cx, "connection-browse-ca-cert");
    assert!(!cx.did_prompt_for_paths());
    click(&mut cx, "connection-tls-enabled");
    click(&mut cx, "connection-browse-ca-cert");
    assert!(cx.did_prompt_for_paths());
    cx.simulate_path_prompt_response(|options| {
        assert!(options.files && !options.directories && !options.multiple);
        Some(vec![std::path::PathBuf::from("/certs/ca.pem")])
    });
    cx.run_until_parked();
    assert_eq!(read(&mut cx, &dialog, |d, _| d.form.config.ca_cert_path.clone()), "/certs/ca.pem");
    assert_eq!(shown(&mut cx, &dialog, Field::CaCertPath), "/certs/ca.pem");
    // A cancelled prompt leaves the path.
    click(&mut cx, "connection-browse-ca-cert");
    cx.simulate_path_prompt_response(|_| None);
    cx.run_until_parked();
    assert_eq!(read(&mut cx, &dialog, |d, _| d.form.config.ca_cert_path.clone()), "/certs/ca.pem");
}

fn layer_names(cx: &mut VisualTestContext, dialog: &Entity<ConnectionDialog>) -> Vec<String> {
    read(cx, dialog, |d, _| d.form.config.transport_layers.iter().map(|l| l.name().to_string()).collect())
}

fn path_segments(cx: &mut VisualTestContext, dialog: &Entity<ConnectionDialog>) -> Vec<String> {
    read(cx, dialog, |d, cx| d.transport_path_segments(cx))
}

#[gpui_kit::test]
fn tunnel_add_ssh_proxy_http_and_reorder(cx: &mut TestAppContext) {
    let (_dir, mut cx) = workspace(cx);
    let dialog = open_tab(&mut cx, "mysql", ConfigTab::Transport);
    assert_eq!(rows_rendered(&mut cx, &dialog, ConfigTab::Transport), ["connection.sshHops"]);
    assert!(cx.debug_bounds("connection-hop-duplicate").is_none(), "no layer selected");
    click(&mut cx, "connection-hop-add-ssh");
    click(&mut cx, "connection-hop-add-proxy");
    click(&mut cx, "connection-hop-add-http");
    assert_eq!(layer_names(&mut cx, &dialog), ["HTTP Tunnel 1", "Layer 1", "Proxy 2"]);
    // The HTTP tunnel is selected: its form.
    assert_eq!(
        rows_rendered(&mut cx, &dialog, ConfigTab::Transport),
        [
            "connection.sshHops",
            "connection.sshHopName",
            "text:Type",
            "connection.httpTunnelUrl",
            "connection.httpTunnelToken",
            "connection.httpTunnelConnectTimeout",
            "hint:connection.sshTunnelTesting",
        ]
    );
    // The path strip: DBX > layers > host.
    let segments = path_segments(&mut cx, &dialog);
    assert_eq!(segments, ["DBX", "HTTP Tunnel 1", "Layer 1", "Proxy 2", "127.0.0.1"]);
    for ix in 0..segments.len() {
        let selector: &'static str = Box::leak(format!("connection-hop-path-{ix}").into_boxed_str());
        assert!(cx.debug_bounds(selector).is_some(), "{selector}");
    }
    // Move down / up; the ends are disabled.
    click(&mut cx, "connection-hop-0-down");
    assert_eq!(layer_names(&mut cx, &dialog), ["Layer 1", "HTTP Tunnel 1", "Proxy 2"]);
    click(&mut cx, "connection-hop-0-up");
    click(&mut cx, "connection-hop-2-down");
    assert_eq!(layer_names(&mut cx, &dialog), ["Layer 1", "HTTP Tunnel 1", "Proxy 2"]);
    // Selecting a row shows its form: SSH.
    click(&mut cx, "connection-hop-0");
    let rows = rows_rendered(&mut cx, &dialog, ConfigTab::Transport);
    assert_eq!(rows[1..4], ["connection.sshHopName", "text:Type", "connection.sshHost"]);
    choose(&mut cx, &dialog, SelectField::SshAuthMethod, "key");
    let rows = rows_rendered(&mut cx, &dialog, ConfigTab::Transport);
    assert!(rows.contains(&"connection.sshKeyPath") && !rows.contains(&"connection.sshPassword"), "{rows:?}");
    retype(&mut cx, &dialog, Field::SshHost, "bastion.example");
    assert_eq!(path_segments(&mut cx, &dialog)[1], "Layer 1", "the name wins over the host");
    // Duplicate and delete the selected layer.
    click(&mut cx, "connection-hop-duplicate");
    assert_eq!(layer_names(&mut cx, &dialog), ["Layer 1", "HTTP Tunnel 1", "Proxy 2", "Layer 1 copy"]);
    click(&mut cx, "connection-hop-delete");
    assert_eq!(layer_names(&mut cx, &dialog), ["Layer 1", "HTTP Tunnel 1", "Proxy 2"]);
    // Unticking a layer leaves it out of the path.
    click(&mut cx, "connection-hop-1-enabled");
    assert_eq!(path_segments(&mut cx, &dialog), ["DBX", "Layer 1", "Proxy 2", "127.0.0.1"]);
}

#[gpui_kit::test]
fn sqlite_remote_hides_proxy_and_http(cx: &mut TestAppContext) {
    let (_dir, mut cx) = workspace(cx);
    let dialog = open_tab(&mut cx, "sqlite", ConfigTab::Transport);
    assert!(cx.debug_bounds("connection-hop-add-ssh").is_some());
    assert!(cx.debug_bounds("connection-hop-add-proxy").is_none());
    assert!(cx.debug_bounds("connection-hop-add-http").is_none());
    click(&mut cx, "connection-hop-add-ssh");
    let rows = rows_rendered(&mut cx, &dialog, ConfigTab::Transport);
    assert!(!rows.contains(&"text:Type"), "SQLite hops are SSH only");
    assert_eq!(rows[1..3], ["connection.sshHopName", "connection.sshHost"]);
    assert!(read(&mut cx, &dialog, |d, _| d.form.sqlite_uses_ssh()));
}

#[gpui_kit::test]
fn profile_linked_hop_shows_managed_or_missing(cx: &mut TestAppContext) {
    let (_dir, mut cx) = workspace(cx);
    let dialog = open_tab(&mut cx, "mysql", ConfigTab::Transport);
    click(&mut cx, "connection-hop-add-ssh");
    assert!(cx.debug_bounds("connection.tunnelProfile").is_none(), "no saved profiles");
    let mut profile = crate::connections::type_options::create_tunnel_profile("ssh");
    if let TransportLayerConfig::Ssh(ssh) = &mut profile {
        ssh.name = "Shared bastion".into();
        ssh.host = "jump.example".into();
    }
    let profile_id = profile.id().to_string();
    edit(&mut cx, &dialog, |d, window, cx| d.set_tunnel_profiles(vec![profile], window, cx));
    assert!(cx.debug_bounds("connection.tunnelProfile").is_some());
    let labels = read(&mut cx, &dialog, |d, cx| d.select_labels(SelectField::TunnelProfile, cx));
    assert_eq!(
        labels,
        [english(&mut cx, "connection.tunnelProfileCustom"), "Shared bastion (root@jump.example:22)".into()]
    );
    assert_eq!(select_value(&mut cx, &dialog, SelectField::TunnelProfile).as_deref(), Some("custom"));
    // The Manage button opens Settings → Tunnels (`manage_opens_tunnels_settings`).
    assert!(cx.debug_bounds("connection-tunnel-profile-manage").is_some());
    choose(&mut cx, &dialog, SelectField::TunnelProfile, &profile_id);
    assert_eq!(
        rows_rendered(&mut cx, &dialog, ConfigTab::Transport),
        [
            "connection.sshHops",
            "connection.sshHopName",
            "connection.tunnelProfile",
            "hint:connection.tunnelProfileManaged",
            "hint:connection.sshTunnelTesting",
        ]
    );
    assert!(cx.debug_bounds("connection-tunnel-profile-managed").is_some());
    assert_eq!(path_segments(&mut cx, &dialog)[1], "Shared bastion");
    // The profile is gone: the red "missing" line. The stub kept the profile's name, which the
    // path still shows (CD:2755: `layer.name || tunnelProfileMissingName`).
    edit(&mut cx, &dialog, |d, window, cx| d.set_tunnel_profiles(Vec::new(), window, cx));
    assert!(cx.debug_bounds("connection-tunnel-profile-managed").is_none());
    assert!(cx.debug_bounds("connection-tunnel-profile-missing").is_some());
    assert_eq!(path_segments(&mut cx, &dialog)[1], "Shared bastion");
    edit(&mut cx, &dialog, |d, _, cx| {
        let TransportLayerConfig::Ssh(ssh) = &mut d.form.config.transport_layers[0] else { panic!("ssh stub") };
        ssh.name.clear();
        cx.notify();
    });
    assert_eq!(path_segments(&mut cx, &dialog)[1], "Missing tunnel profile");
}

#[gpui_kit::test]
fn test_ssh_tunnel_button_only_with_enabled_ssh_layer(cx: &mut TestAppContext) {
    let (_dir, mut cx) = workspace(cx);
    let dialog = open_tab(&mut cx, "mysql", ConfigTab::Transport);
    assert!(cx.debug_bounds("connection-ssh-tunnel-test").is_none());
    click(&mut cx, "connection-hop-add-proxy");
    assert!(cx.debug_bounds("connection-ssh-tunnel-test").is_none(), "a proxy layer is not SSH");
    click(&mut cx, "connection-hop-add-ssh");
    assert!(cx.debug_bounds("connection-ssh-tunnel-test").is_some());
    click(&mut cx, "connection-hop-1-enabled");
    assert!(cx.debug_bounds("connection-ssh-tunnel-test").is_none(), "only an enabled SSH layer");
    assert!(read(&mut cx, &dialog, |d, _| !d.form.config.transport_layers[1].enabled()));
}

#[gpui_kit::test]
fn ssh_tunnel_test_failure_status(cx: &mut TestAppContext) {
    let (_dir, mut cx) = workspace(cx);
    // A local port nothing listens on: bind, read the port, close.
    let port = std::net::TcpListener::bind("127.0.0.1:0").expect("bind").local_addr().expect("addr").port();
    let dialog = open_tab(&mut cx, "mysql", ConfigTab::Transport);
    click(&mut cx, "connection-hop-add-ssh");
    edit(&mut cx, &dialog, move |d, _, cx| {
        if let TransportLayerConfig::Ssh(ssh) = &mut d.form.config.transport_layers[0] {
            ssh.host = "127.0.0.1".into();
            ssh.port = port;
            ssh.connect_timeout_secs = 2;
        }
        cx.notify();
    });
    // The button sits below the fold of the scrolling form body: scroll it into view first.
    scroll_form_body(&mut cx, -400.);
    click(&mut cx, "connection-ssh-tunnel-test");
    crate::query::query_surface::tests::wait_until(&mut cx, |cx| {
        read(cx, &dialog, |d, _| !d.testing_ssh_tunnel() && matches!(d.current_test_state(), TestState::Done { .. }))
    });
    let state = read(&mut cx, &dialog, |d, _| d.current_test_state().clone());
    assert!(
        matches!(state, TestState::Done { ok: false, scope: super::dialog::TestScope::SshTunnel, .. }),
        "{state:?}"
    );
    let (ok, message) = read(&mut cx, &dialog, |d, cx| d.test_result_message(cx)).expect("a result");
    assert!(!ok && !message.is_empty());
    assert!(cx.debug_bounds("connection-test-status").is_some(), "the red status line");
    assert!(cx.debug_bounds("connection-error-modal").is_some());
    // An invalid layer fails before any network call, with Vue's validation message.
    press(&mut cx, "escape");
    edit(&mut cx, &dialog, |d, _, cx| {
        if let TransportLayerConfig::Ssh(ssh) = &mut d.form.config.transport_layers[0] {
            ssh.host.clear();
        }
        cx.notify();
    });
    click(&mut cx, "connection-ssh-tunnel-test");
    let (ok, message) = read(&mut cx, &dialog, |d, cx| d.test_result_message(cx)).expect("a result");
    assert!(!ok);
    assert!(message.contains("Layer 1"), "{message}");
}

/// A layer edit while Test SSH tunnel runs is a form-level `resetTestState`: Vue sets
/// `isTestingSshTunnel = false` at once (CD:4468), so Test, Save, Previous and the SSH test
/// button work again, and the superseded run's result is dropped (CD:3604-3612).
#[gpui_kit::test]
fn layer_edit_during_ssh_test_ends_the_busy_state(cx: &mut TestAppContext) {
    let (_dir, mut cx) = workspace(cx);
    // A live listener that never speaks SSH keeps the run busy until it is superseded (a dropped one
    // refuses the connection and the run ends at once).
    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind");
    let port = listener.local_addr().expect("addr").port();
    let dialog = open_tab(&mut cx, "mysql", ConfigTab::Transport);
    click(&mut cx, "connection-hop-add-ssh");
    edit(&mut cx, &dialog, move |d, _, cx| {
        d.form.config.host = "127.0.0.1".into();
        if let TransportLayerConfig::Ssh(ssh) = &mut d.form.config.transport_layers[0] {
            ssh.host = "127.0.0.1".into();
            ssh.port = port;
            ssh.connect_timeout_secs = 2;
        }
        cx.notify();
    });
    edit(&mut cx, &dialog, |d, window, cx| d.test_ssh_tunnel(window, cx));
    assert!(read(&mut cx, &dialog, |d, _| d.testing_ssh_tunnel()));
    assert!(!read(&mut cx, &dialog, |d, _| d.can_save()), "busy while the SSH test runs");

    click(&mut cx, "connection-hop-add-proxy");
    assert!(read(&mut cx, &dialog, |d, _| !d.testing_ssh_tunnel()), "the layer edit ends the busy state");
    assert!(read(&mut cx, &dialog, |d, _| d.can_save()));

    // The superseded run finishes (connection refused) and changes nothing.
    std::thread::sleep(std::time::Duration::from_millis(500));
    cx.run_until_parked();
    assert!(read(&mut cx, &dialog, |d, _| d.can_save()));
    assert_eq!(read(&mut cx, &dialog, |d, _| d.current_test_state().clone()), TestState::Idle);
    assert!(cx.debug_bounds("connection-error-modal").is_none());
}

// ---------------------------------------------------------------------------------------------
// Task 9: the special forms A (SQLite CD:6309-6405, Oracle CD:7598-7735, SQL Server
// CD:7453-7467 + 716, Spanner CD:7590 + SpannerConnectionFields.vue, JDBC / JDBCX CD:6181-6307).
// ---------------------------------------------------------------------------------------------

use super::config::forms::jdbc::{JDBCX_HIGH_PRIVILEGE_EXTENSIONS_JAVA_OPTION, JDBC_DOCS_URL};
use super::config::forms::sqlite::ensure_sqlite_file_extension;
use super::config::forms::{sqlite_extension_paths_from_params, FormTextarea};
use crate::connections::form::{OracleMode, SpannerMode, JDBCX_DEFAULT_URL, JDBCX_JDBC_DRIVER_CLASS};
use crate::connections::type_options::sql_server_uses_legacy_compatibility;

/// The Connection-tab rows every special form but JDBC starts with (CD:6005-6064).
const HEAD: [&str; 4] = ["connection.connectionUrlOptional", "connection.name", "connection.type", "connection.color"];
/// ... and every one ends with (CD:7849, 7887).
const TAIL: [&str; 2] = ["connection.databaseInfo.title", "connection.note"];

fn with_head_and_tail(middle: &[&'static str]) -> Vec<&'static str> {
    HEAD.iter().chain(middle).chain(TAIL.iter()).copied().collect()
}

fn focus_textarea(cx: &mut VisualTestContext, dialog: &Entity<ConnectionDialog>, kind: FormTextarea) {
    edit(cx, dialog, move |d, window, cx| {
        let area = d.inputs.forms.textarea(kind).clone();
        area.update(cx, |area, cx| area.focus(window, cx));
    });
}

fn textarea_text(cx: &mut VisualTestContext, dialog: &Entity<ConnectionDialog>, kind: FormTextarea) -> String {
    read(cx, dialog, |d, cx| d.inputs.forms.textarea(kind).read(cx).value().to_string())
}

fn placeholder_of(cx: &mut VisualTestContext, dialog: &Entity<ConnectionDialog>, field: Field) -> String {
    read(cx, dialog, |d, cx| d.inputs.input(field).read(cx).presentation().placeholder().to_string())
}

#[gpui_kit::test]
fn sqlite_local_rows_render_in_manifest_order(cx: &mut TestAppContext) {
    let (_dir, mut cx) = workspace(cx);
    let dialog = open_config(&mut cx, "sqlite");
    let rows = rows_rendered(&mut cx, &dialog, ConfigTab::Connection);
    assert_eq!(
        rows,
        with_head_and_tail(&["connection.filePath", "connection.sqliteCipherKey", "connection.sqliteExtensions"])
    );
    // File path: `form.host`, `filePathPlaceholder`, Browse + Create, the `:memory:` hint.
    assert_eq!(placeholder_of(&mut cx, &dialog, Field::FilePath), "/path/to/database.db or :memory:");
    retype(&mut cx, &dialog, Field::FilePath, ":memory:");
    assert_eq!(read(&mut cx, &dialog, |d, _| d.form.config.host.clone()), ":memory:");
    assert!(cx.debug_bounds("connection-sqlite-memory-hint").is_some());
    assert!(cx.debug_bounds("connection-sqlite-ssh-cipher-hint").is_none());
    let browse = bounds(&mut cx, "connection-sqlite-browse");
    let create = bounds(&mut cx, "connection-sqlite-create-file");
    assert_eq!(browse.size, size(px(36.), px(36.)), "h-9 w-9");
    assert!(browse.right() < create.left(), "Browse, then Create");
    click(&mut cx, "connection-sqlite-browse");
    assert!(cx.did_prompt_for_paths());
    cx.simulate_path_prompt_response(|options| {
        assert!(options.files && !options.directories && !options.multiple);
        Some(vec![std::path::PathBuf::from("/data/app.db")])
    });
    cx.run_until_parked();
    assert_eq!(read(&mut cx, &dialog, |d, _| d.form.config.host.clone()), "/data/app.db");
    assert_eq!(shown(&mut cx, &dialog, Field::FilePath), "/data/app.db");
    // The cipher key is `form.password`, masked, with its placeholder.
    let cipher_placeholder = english(&mut cx, "connection.sqliteCipherKeyPlaceholder");
    assert_eq!(placeholder_of(&mut cx, &dialog, Field::SqliteCipherKey), cipher_placeholder);
    assert!(read(&mut cx, &dialog, |d, cx| d.inputs.input(Field::SqliteCipherKey).read(cx).presentation().is_masked()));
    retype(&mut cx, &dialog, Field::SqliteCipherKey, "k3y");
    assert_eq!(read(&mut cx, &dialog, |d, _| d.form.config.password.clone()), "k3y");
    // Extensions: one `sqlite_extension` URL param per line; a typed line break stays.
    focus_textarea(&mut cx, &dialog, FormTextarea::SqliteExtensions);
    typed(&mut cx, "/ext/a.dylib");
    press(&mut cx, "enter");
    assert_eq!(textarea_text(&mut cx, &dialog, FormTextarea::SqliteExtensions), "/ext/a.dylib\n");
    typed(&mut cx, "/ext/b.dylib|init_b");
    let params = url_params(&mut cx, &dialog);
    assert_eq!(sqlite_extension_paths_from_params(Some(&params)), "/ext/a.dylib\n/ext/b.dylib|init_b");
    assert_eq!(params, "sqlite_extension=%2Fext%2Fa.dylib&sqlite_extension=%2Fext%2Fb.dylib%7Cinit_b");
    // Browse appends the chosen files.
    click(&mut cx, "connection-sqlite-extension-browse");
    cx.simulate_path_prompt_response(|options| {
        assert!(options.multiple);
        Some(vec![std::path::PathBuf::from("/ext/c.so")])
    });
    cx.run_until_parked();
    assert_eq!(
        textarea_text(&mut cx, &dialog, FormTextarea::SqliteExtensions),
        "/ext/a.dylib\n/ext/b.dylib|init_b\n/ext/c.so"
    );
    // Vue has no init script row for SQLite (DuckDB only, CD:6407).
    assert!(cx.debug_bounds("connection.initScript").is_none());
}

#[gpui_kit::test]
fn sqlite_ssh_rows_render_in_manifest_order(cx: &mut TestAppContext) {
    let (_dir, mut cx) = workspace(cx);
    let dialog = open_config(&mut cx, "sqlite");
    edit(&mut cx, &dialog, |d, _, cx| {
        d.form.set_sqlite_uses_ssh(true);
        cx.notify();
    });
    let rows = rows_rendered(&mut cx, &dialog, ConfigTab::Connection);
    assert_eq!(rows, with_head_and_tail(&["connection.filePath", "connection.sqliteWorkerPlacement"]));
    assert_eq!(placeholder_of(&mut cx, &dialog, Field::FilePath), "/var/lib/app/data.db");
    assert!(cx.debug_bounds("connection-sqlite-memory-hint").is_none());
    assert!(cx.debug_bounds("connection-sqlite-ssh-cipher-hint").is_some());
    // Browse and Create are disabled over SSH: no panel opens.
    click(&mut cx, "connection-sqlite-browse");
    click(&mut cx, "connection-sqlite-create-file");
    assert!(!cx.did_prompt_for_paths());
    assert!(!cx.did_prompt_for_new_path());
    // Worker placement: Session (default badge), Persist, Pre-placed; the path input only off
    // Session.
    let session = bounds(&mut cx, "connection-sqlite-worker-session");
    let persist = bounds(&mut cx, "connection-sqlite-worker-persist");
    let preplaced = bounds(&mut cx, "connection-sqlite-worker-preplaced");
    assert!(session.right() < persist.left() && persist.right() < preplaced.left());
    assert!(cx.debug_bounds("connection-sqlite-worker-install-hint").is_some());
    click(&mut cx, "connection-sqlite-worker-persist");
    assert_eq!(url_params(&mut cx, &dialog), "dbx_sqlite_worker=persist");
    let persist_placeholder = english(&mut cx, "connection.sqliteWorkerPersistPathPlaceholder");
    assert_eq!(placeholder_of(&mut cx, &dialog, Field::SqliteWorkerPath), persist_placeholder);
    click(&mut cx, "connection-sqlite-worker-preplaced");
    retype(&mut cx, &dialog, Field::SqliteWorkerPath, "/opt/dbx/worker");
    assert_eq!(
        url_params(&mut cx, &dialog),
        "dbx_sqlite_worker=preplaced&dbx_sqlite_worker_path=%2Fopt%2Fdbx%2Fworker"
    );
    // Session drops both params (`sqliteWorkerPlacement` setter CD:3186-3195).
    click(&mut cx, "connection-sqlite-worker-session");
    assert_eq!(url_params(&mut cx, &dialog), "");
}

#[gpui_kit::test]
fn sqlite_create_file_creates_and_fills_path(cx: &mut TestAppContext) {
    let (dir, mut cx) = workspace(cx);
    let dialog = open_config(&mut cx, "sqlite");
    click(&mut cx, "connection-sqlite-create-file");
    assert!(cx.did_prompt_for_new_path());
    let chosen = dir.path().join("fresh");
    cx.simulate_new_path_selection(move |_| Some(chosen));
    cx.run_until_parked();
    // `ensureSqliteFileExtension` adds `.db`, then an empty file is written there.
    let created = dir.path().join("fresh.db");
    let created_text = created.to_string_lossy().into_owned();
    assert_eq!(read(&mut cx, &dialog, |d, _| d.form.config.host.clone()), created_text);
    assert_eq!(shown(&mut cx, &dialog, Field::FilePath), created_text);
    assert_eq!(std::fs::metadata(&created).expect("created").len(), 0);
    // A known SQLite extension is kept.
    click(&mut cx, "connection-sqlite-create-file");
    let chosen = dir.path().join("other.SQLite3");
    cx.simulate_new_path_selection(move |_| Some(chosen));
    cx.run_until_parked();
    assert!(dir.path().join("other.SQLite3").exists());
    // A cancelled panel leaves the path.
    click(&mut cx, "connection-sqlite-create-file");
    cx.simulate_new_path_selection(|_| None);
    cx.run_until_parked();
    assert!(read(&mut cx, &dialog, |d, _| d.form.config.host.ends_with("other.SQLite3")));
    assert_eq!(ensure_sqlite_file_extension("/a/b"), "/a/b.db");
    assert_eq!(ensure_sqlite_file_extension("/a/b.db3"), "/a/b.db3");
    assert_eq!(ensure_sqlite_file_extension("/a/b.txt"), "/a/b.txt.db");
}

/// Vue shows no init script row for SQLite and dbx-core's SQLite driver runs none (only DuckDB
/// reads `init_script`): a saved SQLite connection carrying one still tests and keeps it, and
/// the script does not run.
#[gpui_kit::test]
fn sqlite_saved_init_script_is_kept_and_not_shown(cx: &mut TestAppContext) {
    let (dir, mut cx) = workspace(cx);
    let mut config = sqlite_config("sqlite");
    config.host = sqlite_file(&dir, "init.db");
    config.init_script = Some("CREATE TABLE IF NOT EXISTS from_init (id INTEGER);".into());
    let dialog = open_edit(&mut cx, config);
    let rows = rows_rendered(&mut cx, &dialog, ConfigTab::Connection);
    assert!(!rows.contains(&"connection.initScript"));
    click(&mut cx, "connection-footer-test");
    wait_test_done(&mut cx, &dialog);
    let (ok, message) = read(&mut cx, &dialog, |d, cx| d.test_result_message(cx)).expect("a result");
    assert!(ok, "{message}");
    assert_eq!(
        submitted(&mut cx, &dialog).init_script.as_deref(),
        Some("CREATE TABLE IF NOT EXISTS from_init (id INTEGER);")
    );
    let file = rusqlite::Connection::open(dir.path().join("init.db")).expect("open the test file");
    let tables: i64 = file
        .query_row("SELECT COUNT(*) FROM sqlite_master WHERE name = 'from_init'", [], |row| row.get(0))
        .expect("query sqlite_master");
    assert_eq!(tables, 0, "dbx-core's SQLite driver does not run init_script");
}

/// Oracle's generic rows plus its own (CD:7512-7736). Oracle has driver management and no
/// agent driver is known installed, so the install hint shows.
fn oracle_rows(tns: bool) -> Vec<&'static str> {
    let mut middle = Vec::new();
    if !tns {
        middle.push(HOST_ROW);
    }
    middle.extend(["connection.user", PASSWORD_ROW, "hint:connection.savePassword", DATABASE_ROW]);
    if tns {
        middle.extend(["text:TNS_ADMIN", "hint:connection.oracleTnsPathHint"]);
    }
    middle.extend([
        "connection.mode",
        "hint:connection.driverInstallHintPrefix",
        "text:SYSDBA",
        "connection.urlParams",
    ]);
    with_head_and_tail(&middle)
}

#[gpui_kit::test]
fn oracle_service_name_rows_render_in_manifest_order(cx: &mut TestAppContext) {
    let (_dir, mut cx) = workspace(cx);
    let dialog = open_config(&mut cx, "oracle");
    assert_eq!(read(&mut cx, &dialog, |d, _| d.form.oracle_mode()), OracleMode::ServiceName);
    assert_eq!(rows_rendered(&mut cx, &dialog, ConfigTab::Connection), oracle_rows(false));
    // The segmented control: Service Name / SID / TNS, `h-8`.
    assert_eq!(bounds(&mut cx, "connection-oracle-mode").size.height, px(32.));
    let service = bounds(&mut cx, "connection-oracle-mode-0");
    let sid = bounds(&mut cx, "connection-oracle-mode-1");
    let tns = bounds(&mut cx, "connection-oracle-mode-2");
    assert!(service.right() <= sid.left() && sid.right() <= tns.left());
    assert_eq!(english(&mut cx, "connection.serviceNameOnly"), "Service Name");
}

#[gpui_kit::test]
fn oracle_sid_rows_render_in_manifest_order(cx: &mut TestAppContext) {
    let (_dir, mut cx) = workspace(cx);
    let dialog = open_config(&mut cx, "oracle");
    click(&mut cx, "connection-oracle-mode-1");
    let mode = read(&mut cx, &dialog, |d, _| d.form.config.oracle_connection_type.clone());
    assert_eq!(mode.as_deref(), Some("sid"));
    assert_eq!(rows_rendered(&mut cx, &dialog, ConfigTab::Connection), oracle_rows(false));
}

#[gpui_kit::test]
fn oracle_tns_rows_render_in_manifest_order(cx: &mut TestAppContext) {
    let (_dir, mut cx) = workspace(cx);
    let dialog = open_config(&mut cx, "oracle");
    click(&mut cx, "connection-oracle-mode-2");
    assert_eq!(read(&mut cx, &dialog, |d, _| d.form.oracle_mode()), OracleMode::Tns);
    assert_eq!(rows_rendered(&mut cx, &dialog, ConfigTab::Connection), oracle_rows(true));
    let tns_placeholder = english(&mut cx, "connection.oracleTnsAdminPlaceholder");
    assert_eq!(placeholder_of(&mut cx, &dialog, Field::OracleTnsAdmin), tns_placeholder);
    retype(&mut cx, &dialog, Field::OracleTnsAdmin, "/opt/tns");
    assert_eq!(read(&mut cx, &dialog, |d, _| d.form.oracle_tns_admin.clone()), "/opt/tns");
    // The file button: a chosen `tnsnames.ora` becomes its directory.
    click(&mut cx, "connection-oracle-tns-browse");
    cx.simulate_path_prompt_response(|_| {
        Some(vec![std::path::PathBuf::from("/opt/oracle/network/admin/tnsnames.ora")])
    });
    cx.run_until_parked();
    assert_eq!(read(&mut cx, &dialog, |d, _| d.form.oracle_tns_admin.clone()), "/opt/oracle/network/admin");
    assert_eq!(shown(&mut cx, &dialog, Field::OracleTnsAdmin), "/opt/oracle/network/admin");
}

#[gpui_kit::test]
fn oracle_tns_hides_host_and_tunnel_tab(cx: &mut TestAppContext) {
    let (_dir, mut cx) = workspace(cx);
    let dialog = open_config(&mut cx, "oracle");
    assert!(cx.debug_bounds(HOST_ROW).is_some());
    assert!(cx.debug_bounds("connection-tab-transport").is_some());
    click(&mut cx, "connection-oracle-mode-2");
    assert!(cx.debug_bounds(HOST_ROW).is_none());
    assert!(cx.debug_bounds("connection-tab-transport").is_none());
    assert!(!read(&mut cx, &dialog, |d, _| d.config_rows().contains(&HOST_ROW)));
    // SID brings both back.
    click(&mut cx, "connection-oracle-mode-1");
    assert!(cx.debug_bounds(HOST_ROW).is_some());
    assert!(cx.debug_bounds("connection-tab-transport").is_some());
}

#[gpui_kit::test]
fn oracle_sys_user_turns_on_sysdba(cx: &mut TestAppContext) {
    let (_dir, mut cx) = workspace(cx);
    let dialog = open_config(&mut cx, "oracle");
    let sysdba = |cx: &mut VisualTestContext| read(cx, &dialog, |d, _| d.form.config.sysdba);
    assert!(!sysdba(&mut cx));
    // "as SYSDBA" toggles for another user.
    click(&mut cx, "connection-oracle-sysdba");
    assert!(sysdba(&mut cx));
    click(&mut cx, "connection-oracle-sysdba");
    assert!(!sysdba(&mut cx));
    // User SYS (any case, trimmed) turns it on and locks the box.
    retype(&mut cx, &dialog, Field::User, " Sys ");
    assert!(sysdba(&mut cx));
    click(&mut cx, "connection-oracle-sysdba");
    assert!(sysdba(&mut cx), "disabled for SYS");
}

#[gpui_kit::test]
fn sqlserver_rows_render_in_manifest_order(cx: &mut TestAppContext) {
    let (_dir, mut cx) = workspace(cx);
    let dialog = open_config(&mut cx, "sqlserver");
    assert_eq!(
        rows_rendered(&mut cx, &dialog, ConfigTab::Connection),
        with_head_and_tail(&[
            "connection.driverMode",
            HOST_ROW,
            "connection.user",
            PASSWORD_ROW,
            "hint:connection.savePassword",
            DATABASE_ROW,
            "connection.urlParams",
        ])
    );
    // Auto / Legacy (`Button size="sm"`), then the hint icon.
    let auto = bounds(&mut cx, "connection-sqlserver-driver-mode-0");
    let legacy = bounds(&mut cx, "connection-sqlserver-driver-mode-1");
    let help = bounds(&mut cx, "connection-sqlserver-legacy-help");
    assert!(auto.right() < legacy.left() && legacy.right() < help.left());
    assert_eq!(auto.size.height, px(28.));
    assert_eq!(english(&mut cx, "connection.mongoDriverAuto"), "Auto");
    let uses_legacy =
        |cx: &mut VisualTestContext| read(cx, &dialog, |d, _| sql_server_uses_legacy_compatibility(&d.form.config));
    assert!(!uses_legacy(&mut cx));
    click(&mut cx, "connection-sqlserver-driver-mode-1");
    assert!(uses_legacy(&mut cx));
    click(&mut cx, "connection-sqlserver-driver-mode-0");
    assert!(!uses_legacy(&mut cx));
}

#[gpui_kit::test]
fn sqlserver_port_typed_sets_explicit(cx: &mut TestAppContext) {
    let (_dir, mut cx) = workspace(cx);
    let dialog = open_config(&mut cx, "sqlserver");
    assert!(!read(&mut cx, &dialog, |d, _| d.form.sqlserver_port_explicit()));
    assert_eq!(shown(&mut cx, &dialog, Field::Port), "1433");
    retype(&mut cx, &dialog, Field::Host, "db.example");
    assert!(!read(&mut cx, &dialog, |d, _| d.form.sqlserver_port_explicit()), "the host does not");
    retype(&mut cx, &dialog, Field::Port, "14330");
    assert_eq!(read(&mut cx, &dialog, |d, _| d.form.config.port), 14330);
    assert!(read(&mut cx, &dialog, |d, _| d.form.sqlserver_port_explicit()));
}

fn spanner_rows(structured: bool) -> Vec<&'static str> {
    let mut middle = vec![HOST_ROW, "hint:connection.spannerHostHint", "connection.mode"];
    if structured {
        middle.extend(["connection.spannerProject", "connection.spannerInstance", "connection.spannerDatabase"]);
    } else {
        middle.push("connection.spannerResourcePathMode");
    }
    // Spanner has driver management: the install hint shows (no agent driver known installed).
    middle.extend([
        "hint:connection.spannerCredentialsHint",
        "hint:connection.driverInstallHintPrefix",
        "connection.urlParams",
    ]);
    with_head_and_tail(&middle)
}

#[gpui_kit::test]
fn spanner_structured_rows_render_in_manifest_order(cx: &mut TestAppContext) {
    let (_dir, mut cx) = workspace(cx);
    let dialog = open_config(&mut cx, "spanner");
    assert_eq!(read(&mut cx, &dialog, |d, _| d.form.spanner_mode), SpannerMode::Structured);
    assert_eq!(rows_rendered(&mut cx, &dialog, ConfigTab::Connection), spanner_rows(true));
    for (field, placeholder) in [
        (Field::SpannerProject, "my-project"),
        (Field::SpannerInstance, "my-instance"),
        (Field::SpannerDatabase, "my-database"),
    ] {
        assert_eq!(placeholder_of(&mut cx, &dialog, field), placeholder);
    }
    assert_eq!(bounds(&mut cx, "connection-spanner-mode").size.height, px(32.));
}

#[gpui_kit::test]
fn spanner_path_rows_render_in_manifest_order(cx: &mut TestAppContext) {
    let (_dir, mut cx) = workspace(cx);
    let dialog = open_config(&mut cx, "spanner");
    click(&mut cx, "connection-spanner-mode-1");
    assert_eq!(read(&mut cx, &dialog, |d, _| d.form.spanner_mode), SpannerMode::ResourcePath);
    assert_eq!(rows_rendered(&mut cx, &dialog, ConfigTab::Connection), spanner_rows(false));
    assert_eq!(
        placeholder_of(&mut cx, &dialog, Field::SpannerResourcePath),
        "projects/my-project/instances/my-instance/databases/my-database"
    );
}

#[gpui_kit::test]
fn spanner_structured_and_path_round_trip(cx: &mut TestAppContext) {
    let (_dir, mut cx) = workspace(cx);
    let dialog = open_config(&mut cx, "spanner");
    assert!(!read(&mut cx, &dialog, |d, _| d.can_save()), "no resource path yet");
    retype(&mut cx, &dialog, Field::SpannerProject, "p");
    retype(&mut cx, &dialog, Field::SpannerInstance, "i");
    retype(&mut cx, &dialog, Field::SpannerDatabase, "d");
    let database = |cx: &mut VisualTestContext| read(cx, &dialog, |d, _| d.form.config.database.clone());
    assert_eq!(database(&mut cx).as_deref(), Some("projects/p/instances/i/databases/d"));
    assert!(read(&mut cx, &dialog, |d, _| d.can_save()));
    assert_eq!(submitted(&mut cx, &dialog).database.as_deref(), Some("projects/p/instances/i/databases/d"));
    // The resource path shows the same value; editing it is seen by the structured fields.
    click(&mut cx, "connection-spanner-mode-1");
    assert_eq!(shown(&mut cx, &dialog, Field::SpannerResourcePath), "projects/p/instances/i/databases/d");
    retype(&mut cx, &dialog, Field::SpannerResourcePath, "projects/q/instances/j/databases/e");
    click(&mut cx, "connection-spanner-mode-0");
    assert_eq!(shown(&mut cx, &dialog, Field::SpannerProject), "q");
    assert_eq!(shown(&mut cx, &dialog, Field::SpannerInstance), "j");
    assert_eq!(shown(&mut cx, &dialog, Field::SpannerDatabase), "e");
    // A full path typed into one ID replaces all three (`withSpannerResourcePart`).
    repaste(&mut cx, &dialog, Field::SpannerProject, "projects/x/instances/y/databases/z");
    assert_eq!(database(&mut cx).as_deref(), Some("projects/x/instances/y/databases/z"));
    assert_eq!(shown(&mut cx, &dialog, Field::SpannerInstance), "y");
    // Clearing every part clears `form.database` (`|| undefined`).
    for field in [Field::SpannerProject, Field::SpannerInstance, Field::SpannerDatabase] {
        retype(&mut cx, &dialog, field, "");
    }
    assert_eq!(database(&mut cx), None);
}

fn jdbc_rows(jdbcx: bool) -> Vec<&'static str> {
    let mut rows = vec!["connection.name", "connection.type", "connection.color", "connection.jdbcUrl"];
    if jdbcx {
        rows.push("connection.jdbcxExtensions");
    }
    rows.extend([
        "connection.user",
        "connection.password",
        "hint:connection.savePassword",
        "connection.jdbcDriverPaths",
        "connection.jdbcDriverClass",
        "hint:connection.jdbcPluginHint",
    ]);
    rows.extend(TAIL);
    rows
}

#[gpui_kit::test]
fn jdbc_rows_render_in_manifest_order(cx: &mut TestAppContext) {
    let (_dir, mut cx) = workspace(cx);
    let dialog = open_config(&mut cx, "jdbc");
    assert_eq!(rows_rendered(&mut cx, &dialog, ConfigTab::Connection), jdbc_rows(false));
    assert!(cx.debug_bounds("connection.connectionUrlOptional").is_none(), "no Connection URL row");
    let url_placeholder = english(&mut cx, "connection.jdbcUrlPlaceholder");
    assert_eq!(placeholder_of(&mut cx, &dialog, Field::JdbcUrl), url_placeholder);
    assert_eq!(placeholder_of(&mut cx, &dialog, Field::JdbcUser), "sa");
    retype(&mut cx, &dialog, Field::JdbcUrl, "jdbc:h2:mem:test");
    let url = read(&mut cx, &dialog, |d, _| d.form.config.connection_string.clone());
    assert_eq!(url.as_deref(), Some("jdbc:h2:mem:test"));
    retype(&mut cx, &dialog, Field::JdbcUser, "sa");
    assert_eq!(read(&mut cx, &dialog, |d, _| d.form.config.username.clone()), "sa");
    retype(&mut cx, &dialog, Field::JdbcDriverClass, "org.h2.Driver");
    // Driver JARs: the imported-driver select (disabled, no plugin store yet), the manual
    // classpath box (closed for a new connection), the paths once opened.
    assert!(cx.debug_bounds("connection-jdbc-driver-select").is_some());
    assert!(cx.debug_bounds("connection-jdbc-driver-paths-input").is_none());
    click(&mut cx, "connection-jdbc-manual-classpath");
    assert!(read(&mut cx, &dialog, |d, _| d.jdbc_manual_classpath_open()));
    assert!(cx.debug_bounds("connection-jdbc-driver-paths-input").is_some());
    focus_textarea(&mut cx, &dialog, FormTextarea::JdbcDriverPaths);
    typed(&mut cx, "/jars/h2.jar");
    assert_eq!(read(&mut cx, &dialog, |d, _| d.jdbc_manual_classpath_count()), 1);
    click(&mut cx, "connection-jdbc-driver-browse");
    cx.simulate_path_prompt_response(|options| {
        assert!(options.multiple);
        Some(vec![std::path::PathBuf::from("/jars/h2.jar"), std::path::PathBuf::from("/jars/dep.jar")])
    });
    cx.run_until_parked();
    assert_eq!(textarea_text(&mut cx, &dialog, FormTextarea::JdbcDriverPaths), "/jars/h2.jar\n/jars/dep.jar");
    let config = submitted(&mut cx, &dialog);
    assert_eq!(config.jdbc_driver_paths, ["/jars/h2.jar", "/jars/dep.jar"]);
    assert_eq!(config.jdbc_driver_class.as_deref(), Some("org.h2.Driver"));
    assert_eq!(JDBC_DOCS_URL, "https://dbxio.com");
    assert!(cx.debug_bounds("connection-jdbc-driver-manager").is_some());
    assert!(cx.debug_bounds("connection-jdbc-docs").is_some());
}

#[gpui_kit::test]
fn jdbcx_rows_render_in_manifest_order(cx: &mut TestAppContext) {
    let (_dir, mut cx) = workspace(cx);
    let dialog = open_config(&mut cx, "jdbcx");
    assert_eq!(rows_rendered(&mut cx, &dialog, ConfigTab::Connection), jdbc_rows(true));
    // `applyProfile`: the JDBCX default URL and wrapped driver class.
    assert_eq!(shown(&mut cx, &dialog, Field::JdbcUrl), JDBCX_DEFAULT_URL);
    assert_eq!(shown(&mut cx, &dialog, Field::JdbcDriverClass), JDBCX_JDBC_DRIVER_CLASS);
    // The high-privilege switch writes the agent option and resets the test state.
    let run = read(&mut cx, &dialog, |d, _| d.form.test_run_id);
    click(&mut cx, "connection-jdbcx-high-privilege");
    let options = read(&mut cx, &dialog, |d, _| d.form.config.agent_java_options.clone());
    assert_eq!(options, [JDBCX_HIGH_PRIVILEGE_EXTENSIONS_JAVA_OPTION]);
    assert!(read(&mut cx, &dialog, |d, _| d.form.test_run_id) > run);
    assert_eq!(submitted(&mut cx, &dialog).agent_java_options, [JDBCX_HIGH_PRIVILEGE_EXTENSIONS_JAVA_OPTION]);
    click(&mut cx, "connection-jdbcx-high-privilege");
    assert!(read(&mut cx, &dialog, |d, _| d.form.config.agent_java_options.is_empty()));
}

#[gpui_kit::test]
fn jdbcx_save_is_save_not_save_and_connect(cx: &mut TestAppContext) {
    let (_dir, mut cx) = workspace(cx);
    let dialog = open_config(&mut cx, "jdbcx");
    let seen = events(&mut cx, &dialog);
    assert_eq!(read(&mut cx, &dialog, |d, _| d.save_label_key()), "connection.save");
    assert_eq!(english(&mut cx, "connection.save"), "Save");
    // The default `jdbcx:` URL is a connection target.
    assert!(read(&mut cx, &dialog, |d, _| d.can_save()));
    focus_input(&mut cx, &dialog, Field::Name);
    typed(&mut cx, "Wrapped");
    click(&mut cx, "connection-footer-save");
    crate::query::query_surface::tests::wait_until(&mut cx, |_| seen.borrow().len() >= 2);
    let seen = seen.borrow();
    match seen.as_slice() {
        [ConnectionDialogEvent::Saved { config, created: true }, ConnectionDialogEvent::Closed] => {
            assert_eq!(config.name, "Wrapped");
            assert_eq!(config.connection_string.as_deref(), Some(JDBCX_DEFAULT_URL));
        }
        _ => panic!("Save only: Saved then Closed, no connect events ({} events)", seen.len()),
    }
}

// ---------------------------------------------------------------------------------------------
// Task 10: special forms B, Redis (CD:6769-6856), MongoDB (CD:7049-7175), DynamoDB
// (CD:7017-7048), Elasticsearch (CD:7429-7554), Cassandra (the generic branch) and
// VictoriaMetrics (CD:7270-7307).
// ---------------------------------------------------------------------------------------------

use super::config::forms::mongodb::{mongo_url_param, MONGO_URL_PARAMS_PLACEHOLDER};
use crate::connections::form::{ElasticsearchMode, RedisMode};
use crate::connections::form_rows::REDIS_HOST_ROW;

/// A saved connection of `db_type` (id `saved-1`) built from `fields`, seeded into the
/// repository so an edit save updates it.
fn seed_saved(cx: &mut VisualTestContext, db_type: &str, fields: serde_json::Value) -> ConnectionConfig {
    let mut value = json!({
        "id": "saved-1",
        "name": "Saved",
        "db_type": db_type,
        "host": "127.0.0.1",
        "port": 1,
        "username": "",
        "password": "",
    });
    for (key, field) in fields.as_object().expect("an object") {
        value[key] = field.clone();
    }
    let config: ConnectionConfig = serde_json::from_value(value).expect("config");
    let services = cx.update(|_, cx| cx.global::<Services>().clone());
    block(services.connections().upsert(config.clone())).expect("seed");
    config
}

/// Clicks Save in an edit dialog and waits for `Saved` + `Closed`.
fn save_edit(cx: &mut VisualTestContext, dialog: &Entity<ConnectionDialog>) {
    let seen = events(cx, dialog);
    click(cx, "connection-footer-save");
    crate::query::query_surface::tests::wait_until(cx, |_| seen.borrow().len() >= 2);
    assert!(matches!(
        seen.borrow().as_slice(),
        [ConnectionDialogEvent::Saved { created: false, .. }, ConnectionDialogEvent::Closed]
    ));
}

/// The Keychain item `connection:saved-1:<key>`.
fn saved_secret(cx: &mut VisualTestContext, key: &str) -> Option<String> {
    let account = crate::secrets::connection_account("saved-1", key);
    let services = cx.update(|_, cx| cx.global::<Services>().clone());
    let store = services.secrets().lock().expect("secret store");
    store.load(&account).expect("load")
}

fn submit_error(cx: &mut VisualTestContext, dialog: &Entity<ConnectionDialog>) -> Result<(), String> {
    read(cx, dialog, |d, cx| {
        d.submit_config("draft", "").map(|_| ()).map_err(|e| e.render(&|key, args| t_args(cx, key, args).to_string()))
    })
}

fn is_masked(cx: &mut VisualTestContext, dialog: &Entity<ConnectionDialog>, field: Field) -> bool {
    read(cx, dialog, |d, cx| d.inputs.input(field).read(cx).presentation().is_masked())
}

fn redis_rows(mode: RedisMode) -> Vec<&'static str> {
    let mut middle = vec!["connection.mode", REDIS_HOST_ROW];
    match mode {
        RedisMode::Sentinel => middle.extend([
            "connection.redisSentinelNodes",
            "connection.redisSentinelMaster",
            "connection.redisSentinelUser",
            "connection.redisSentinelPassword",
            "connection.redisSentinelTls",
        ]),
        RedisMode::Cluster => middle.push("connection.redisClusterNodes"),
        RedisMode::Standalone => {}
    }
    middle.extend([
        "connection.user",
        "connection.password",
        "connection.redisKeySeparator",
        "connection.redisKeyTemplates",
    ]);
    with_head_and_tail(&middle)
}

#[gpui_kit::test]
fn redis_standalone_rows_render_in_manifest_order(cx: &mut TestAppContext) {
    let (_dir, mut cx) = workspace(cx);
    let dialog = open_config(&mut cx, "redis");
    assert_eq!(read(&mut cx, &dialog, |d, _| d.form.redis_mode()), RedisMode::Standalone);
    assert_eq!(rows_rendered(&mut cx, &dialog, ConfigTab::Connection), redis_rows(RedisMode::Standalone));
    // Standalone / Sentinel / Cluster: `Button size="sm"` in a row.
    let standalone = bounds(&mut cx, "connection-redis-mode-0");
    let sentinel = bounds(&mut cx, "connection-redis-mode-1");
    let cluster = bounds(&mut cx, "connection-redis-mode-2");
    assert!(standalone.right() < sentinel.left() && sentinel.right() < cluster.left());
    assert_eq!(standalone.size.height, px(28.));
    assert_eq!(shown(&mut cx, &dialog, Field::Port), "6379");
    // User `placeholder="default"`, Password `connection.databasePlaceholder`, separator `:`.
    assert_eq!(placeholder_of(&mut cx, &dialog, Field::RedisUser), "default");
    let password_placeholder = english(&mut cx, "connection.databasePlaceholder");
    assert_eq!(placeholder_of(&mut cx, &dialog, Field::RedisPassword), password_placeholder);
    assert!(is_masked(&mut cx, &dialog, Field::RedisPassword));
    assert_eq!(placeholder_of(&mut cx, &dialog, Field::RedisKeySeparator), ":");
    retype(&mut cx, &dialog, Field::RedisUser, "alice");
    retype(&mut cx, &dialog, Field::RedisPassword, "pw");
    retype(&mut cx, &dialog, Field::RedisKeySeparator, "/");
    let c = read(&mut cx, &dialog, |d, _| d.form.config.clone());
    assert_eq!((c.username.as_str(), c.password.as_str(), c.redis_key_separator.as_str()), ("alice", "pw", "/"));
    // Key templates: `redisKeyTemplatesText`, one per line, trimmed and de-duplicated on submit.
    focus_textarea(&mut cx, &dialog, FormTextarea::RedisKeyTemplates);
    typed(&mut cx, "user:{id}");
    press(&mut cx, "enter");
    typed(&mut cx, " user:{id} ");
    assert_eq!(read(&mut cx, &dialog, |d, _| d.form.redis_key_templates_text.clone()), "user:{id}\n user:{id} ");
    assert_eq!(submitted(&mut cx, &dialog).redis_key_templates, ["user:{id}"]);
}

#[gpui_kit::test]
fn redis_sentinel_rows_render_in_manifest_order(cx: &mut TestAppContext) {
    let (_dir, mut cx) = workspace(cx);
    let dialog = open_config(&mut cx, "redis");
    click(&mut cx, "connection-redis-mode-1");
    assert_eq!(read(&mut cx, &dialog, |d, _| d.form.redis_mode()), RedisMode::Sentinel);
    assert_eq!(rows_rendered(&mut cx, &dialog, ConfigTab::Connection), redis_rows(RedisMode::Sentinel));
    assert_eq!(english(&mut cx, "connection.redisFirstSentinel"), "First Sentinel");
    focus_textarea(&mut cx, &dialog, FormTextarea::RedisSentinelNodes);
    typed(&mut cx, "s1:26380");
    press(&mut cx, "enter");
    typed(&mut cx, "s2:26381");
    assert_eq!(read(&mut cx, &dialog, |d, _| d.form.config.redis_sentinel_nodes.clone()), "s1:26380\ns2:26381");
    assert_eq!(placeholder_of(&mut cx, &dialog, Field::RedisSentinelMaster), "mymaster");
    retype(&mut cx, &dialog, Field::RedisSentinelMaster, "primary");
    retype(&mut cx, &dialog, Field::RedisSentinelUser, "watcher");
    assert!(is_masked(&mut cx, &dialog, Field::RedisSentinelPassword));
    click(&mut cx, "connection-redis-sentinel-tls");
    assert!(read(&mut cx, &dialog, |d, _| d.form.config.redis_sentinel_tls));
    // The first sentinel becomes the host and port (CD:4074-4083).
    let c = submitted(&mut cx, &dialog);
    assert_eq!((c.host.as_str(), c.port), ("s1", 26380));
    assert_eq!(c.redis_connection_mode.as_deref(), Some("sentinel"));
    assert_eq!((c.redis_sentinel_master.as_str(), c.redis_sentinel_username.as_str()), ("primary", "watcher"));
    assert!(c.redis_sentinel_tls);
    // Standalone only sets the mode: the node list is kept in the form.
    click(&mut cx, "connection-redis-mode-0");
    assert_eq!(rows_rendered(&mut cx, &dialog, ConfigTab::Connection), redis_rows(RedisMode::Standalone));
    assert_eq!(read(&mut cx, &dialog, |d, _| d.form.config.redis_sentinel_nodes.clone()), "s1:26380\ns2:26381");
}

#[gpui_kit::test]
fn redis_cluster_rows_render_in_manifest_order(cx: &mut TestAppContext) {
    let (_dir, mut cx) = workspace(cx);
    let dialog = open_config(&mut cx, "redis");
    click(&mut cx, "connection-redis-mode-2");
    assert_eq!(read(&mut cx, &dialog, |d, _| d.form.redis_mode()), RedisMode::Cluster);
    assert_eq!(rows_rendered(&mut cx, &dialog, ConfigTab::Connection), redis_rows(RedisMode::Cluster));
    focus_textarea(&mut cx, &dialog, FormTextarea::RedisClusterNodes);
    typed(&mut cx, "r1:7000");
    press(&mut cx, "enter");
    typed(&mut cx, "r2:7001");
    let c = submitted(&mut cx, &dialog);
    assert_eq!((c.host.as_str(), c.port), ("r1", 7000));
    assert_eq!(c.redis_cluster_nodes, "r1:7000\nr2:7001");
    assert_eq!(c.redis_connection_mode.as_deref(), Some("cluster"));
}

#[gpui_kit::test]
fn redis_sentinel_password_is_a_secret(cx: &mut TestAppContext) {
    let (_dir, mut cx) = workspace(cx);
    let config = seed_saved(
        &mut cx,
        "redis",
        json!({
            "port": 6379,
            "redis_connection_mode": "sentinel",
            "redis_sentinel_nodes": "127.0.0.1:26379",
            "redis_sentinel_master": "mymaster",
        }),
    );
    let dialog = open_edit(&mut cx, config);
    assert!(read(&mut cx, &dialog, |d, _| d.config_rows().contains(&"connection.redisSentinelPassword")));
    retype(&mut cx, &dialog, Field::RedisSentinelPassword, "sentinel-secret");
    assert_eq!(read(&mut cx, &dialog, |d, _| d.form.config.redis_sentinel_password.clone()), "sentinel-secret");
    save_edit(&mut cx, &dialog);
    assert_eq!(saved_secret(&mut cx, "redis_sentinel_password").as_deref(), Some("sentinel-secret"));
    assert_eq!(secret_rows(&mut cx), 0);
}

fn mongodb_form_rows(ssl: bool, oidc: bool) -> Vec<&'static str> {
    let mut middle = vec!["connection.driverMode", "connection.mode", "connection.host", "hint:connection.sslEnable"];
    if ssl {
        middle.extend([
            "connection.mongoTlsAllowInvalidCertificates",
            "connection.mongoRetryWrites",
            "connection.caCertPath",
        ]);
    }
    middle.push("connection.user");
    if !oidc {
        middle.push("connection.password");
    }
    middle.extend(["connection.defaultDatabase", "connection.authDatabase", "connection.authMechanism"]);
    if oidc {
        middle.push("hint:connection.oidcBrowserAuthHint");
    }
    middle.push("connection.urlParams");
    with_head_and_tail(&middle)
}

#[gpui_kit::test]
fn mongodb_form_rows_render_in_manifest_order(cx: &mut TestAppContext) {
    let (_dir, mut cx) = workspace(cx);
    let dialog = open_config(&mut cx, "mongodb");
    assert!(!read(&mut cx, &dialog, |d, _| d.form.mongo_use_url));
    assert_eq!(rows_rendered(&mut cx, &dialog, ConfigTab::Connection), mongodb_form_rows(false, false));
    assert_eq!(placeholder_of(&mut cx, &dialog, Field::UrlParams), MONGO_URL_PARAMS_PLACEHOLDER);
    let auth_placeholder = english(&mut cx, "connection.authDatabasePlaceholder");
    assert_eq!(placeholder_of(&mut cx, &dialog, Field::MongoAuthDatabase), auth_placeholder);
    assert_eq!(select_value(&mut cx, &dialog, SelectField::MongoAuthMechanism).as_deref(), Some("default"));
    let labels = read(&mut cx, &dialog, |d, cx| d.select_labels(SelectField::MongoAuthMechanism, cx));
    let default_label = english(&mut cx, "connection.authMechanismDefault");
    assert_eq!(labels, [default_label.as_str(), "SCRAM-SHA-1", "SCRAM-SHA-256", "MONGODB-OIDC"]);
    // SSL on adds the TLS options and the CA file (CD:7097-7131).
    click(&mut cx, "connection-ssl-enable");
    assert!(read(&mut cx, &dialog, |d, _| d.form.config.ssl));
    assert_eq!(rows_rendered(&mut cx, &dialog, ConfigTab::Connection), mongodb_form_rows(true, false));
    let ca_placeholder = english(&mut cx, "connection.caCertPathPlaceholder");
    assert_eq!(placeholder_of(&mut cx, &dialog, Field::CaCertPath), ca_placeholder);
    assert_eq!(bounds(&mut cx, "connection-mongo-browse-ca-cert").size, size(px(36.), px(36.)), "h-9 w-9");
    click(&mut cx, "connection-mongo-browse-ca-cert");
    cx.simulate_path_prompt_response(|_| Some(vec![std::path::PathBuf::from("/certs/mongo-ca.pem")]));
    cx.run_until_parked();
    assert_eq!(read(&mut cx, &dialog, |d, _| d.form.config.ca_cert_path.clone()), "/certs/mongo-ca.pem");
    // The TLS options are URL params; retryWrites on is the default (no param).
    click(&mut cx, "connection-mongo-tls-allow-invalid");
    assert_eq!(url_params(&mut cx, &dialog), "tlsAllowInvalidCertificates=true");
    click(&mut cx, "connection-mongo-retry-writes");
    assert_eq!(url_params(&mut cx, &dialog), "tlsAllowInvalidCertificates=true&retryWrites=false");
    click(&mut cx, "connection-mongo-retry-writes");
    assert_eq!(url_params(&mut cx, &dialog), "tlsAllowInvalidCertificates=true");
    // The auth database is `authSource`.
    retype(&mut cx, &dialog, Field::MongoAuthDatabase, "admin");
    assert_eq!(mongo_url_param(Some(&url_params(&mut cx, &dialog)), "authSource"), "admin");
    // Legacy, then OIDC: the password is cleared, the driver goes back to Auto, authSource
    // becomes `$external` and the password row gives way to the OIDC hint.
    click(&mut cx, "connection-mongo-driver-mode-1");
    assert_eq!(read(&mut cx, &dialog, |d, _| d.form.config.driver_profile.clone()).as_deref(), Some("mongodb-legacy"));
    retype(&mut cx, &dialog, Field::Password, "pw");
    choose(&mut cx, &dialog, SelectField::MongoAuthMechanism, "MONGODB-OIDC");
    let c = read(&mut cx, &dialog, |d, _| d.form.config.clone());
    assert_eq!(c.password, "");
    assert_eq!(c.driver_profile.as_deref(), Some("mongodb"));
    assert_eq!(mongo_url_param(c.url_params.as_deref(), "authMechanism"), "MONGODB-OIDC");
    assert_eq!(mongo_url_param(c.url_params.as_deref(), "authSource"), "$external");
    assert_eq!(rows_rendered(&mut cx, &dialog, ConfigTab::Connection), mongodb_form_rows(true, true));
    assert_eq!(placeholder_of(&mut cx, &dialog, Field::MongoAuthDatabase), "$external");
    assert_eq!(shown(&mut cx, &dialog, Field::MongoAuthDatabase), "$external");
    // Legacy is disabled while OIDC is on.
    click(&mut cx, "connection-mongo-driver-mode-1");
    assert_eq!(read(&mut cx, &dialog, |d, _| d.form.config.driver_profile.clone()).as_deref(), Some("mongodb"));
    // Leaving OIDC drops the `$external` it set.
    choose(&mut cx, &dialog, SelectField::MongoAuthMechanism, "default");
    let params = url_params(&mut cx, &dialog);
    assert_eq!(mongo_url_param(Some(&params), "authMechanism"), "");
    assert_eq!(mongo_url_param(Some(&params), "authSource"), "");
    assert_eq!(rows_rendered(&mut cx, &dialog, ConfigTab::Connection), mongodb_form_rows(true, false));
}

#[gpui_kit::test]
fn mongodb_url_rows_render_in_manifest_order(cx: &mut TestAppContext) {
    let (_dir, mut cx) = workspace(cx);
    let dialog = open_config(&mut cx, "mongodb");
    click(&mut cx, "connection-mongo-mode-1");
    assert!(read(&mut cx, &dialog, |d, _| d.form.mongo_use_url));
    assert_eq!(
        rows_rendered(&mut cx, &dialog, ConfigTab::Connection),
        with_head_and_tail(&["connection.driverMode", "connection.mode", "text:URL"])
    );
    assert!(cx.debug_bounds("connection-mongo-url-oidc-hint").is_none());
    focus_textarea(&mut cx, &dialog, FormTextarea::MongoUrl);
    typed(&mut cx, "mongodb://db.example/?authMechanism=MONGODB-OIDC");
    let url = read(&mut cx, &dialog, |d, _| d.form.config.connection_string.clone());
    assert_eq!(url.as_deref(), Some("mongodb://db.example/?authMechanism=MONGODB-OIDC"));
    // An OIDC URL shows the hint under the textarea and disables Legacy.
    assert!(cx.debug_bounds("connection-mongo-url-oidc-hint").is_some());
    click(&mut cx, "connection-mongo-driver-mode-1");
    assert_eq!(read(&mut cx, &dialog, |d, _| d.form.config.driver_profile.clone()).as_deref(), Some("mongodb"));
    // Form brings the form rows back; the URL stays in the form.
    click(&mut cx, "connection-mongo-mode-0");
    assert_eq!(rows_rendered(&mut cx, &dialog, ConfigTab::Connection), mongodb_form_rows(false, false));
}

#[gpui_kit::test]
fn mongodb_url_mode_keeps_connection_string_secret(cx: &mut TestAppContext) {
    let (_dir, mut cx) = workspace(cx);
    let config = seed_saved(&mut cx, "mongodb", json!({ "port": 27017 }));
    let dialog = open_edit(&mut cx, config);
    assert!(!read(&mut cx, &dialog, |d, _| d.form.mongo_use_url), "no saved URL: Form mode");
    click(&mut cx, "connection-mongo-mode-1");
    focus_textarea(&mut cx, &dialog, FormTextarea::MongoUrl);
    typed(&mut cx, "mongodb://app:url-secret@db.example:27017/app");
    save_edit(&mut cx, &dialog);
    let stored = saved_secret(&mut cx, "connection_string").expect("a connection_string item");
    assert!(stored.contains("url-secret") && stored.contains("db.example"), "the URL is the Keychain item");
    assert_eq!(secret_rows(&mut cx), 0);
}

#[gpui_kit::test]
fn dynamodb_rows_render_in_manifest_order(cx: &mut TestAppContext) {
    let (_dir, mut cx) = workspace(cx);
    let dialog = open_config(&mut cx, "dynamodb");
    assert_eq!(
        rows_rendered(&mut cx, &dialog, ConfigTab::Connection),
        with_head_and_tail(&[
            "connection.dynamodbEndpoint",
            "hint:connection.sslEnable",
            "connection.dynamodbRegion",
            "connection.dynamodbAccessKeyId",
            "connection.dynamodbSecretAccessKey",
            "connection.dynamodbSessionToken",
        ])
    );
    assert_eq!(placeholder_of(&mut cx, &dialog, Field::DynamoEndpoint), "dynamodb.us-east-1.amazonaws.com");
    assert_eq!(placeholder_of(&mut cx, &dialog, Field::DynamoRegion), "us-east-1");
    let token_placeholder = english(&mut cx, "connection.dynamodbSessionTokenPlaceholder");
    assert_eq!(placeholder_of(&mut cx, &dialog, Field::DynamoSessionToken), token_placeholder);
    assert!(is_masked(&mut cx, &dialog, Field::DynamoSessionToken));
    assert!(is_masked(&mut cx, &dialog, Field::Password));
    retype(&mut cx, &dialog, Field::DynamoSessionToken, "session-token");
    let token = read(&mut cx, &dialog, |d, _| d.form.config.connection_string.clone());
    assert_eq!(token.as_deref(), Some("session-token"));
}

#[gpui_kit::test]
fn dynamodb_defaults_region_and_host(cx: &mut TestAppContext) {
    let (_dir, mut cx) = workspace(cx);
    let dialog = open_config(&mut cx, "dynamodb");
    // `applyProfile` CD:2364-2368: host, port 443, region `us-east-1`, SSL on.
    assert_eq!(shown(&mut cx, &dialog, Field::DynamoEndpoint), "dynamodb.us-east-1.amazonaws.com");
    assert_eq!(shown(&mut cx, &dialog, Field::Port), "443");
    assert_eq!(shown(&mut cx, &dialog, Field::DynamoRegion), "us-east-1");
    assert!(read(&mut cx, &dialog, |d, _| d.form.config.ssl));
    click(&mut cx, "connection-ssl-enable");
    assert!(!read(&mut cx, &dialog, |d, _| d.form.config.ssl));
    // Credentials are required (CD:3834-3841); an emptied region submits as `us-east-1`.
    assert_eq!(submit_error(&mut cx, &dialog), Err(english(&mut cx, "connection.dynamodbCredentialsRequired")));
    retype(&mut cx, &dialog, Field::User, "AKIAEXAMPLE");
    retype(&mut cx, &dialog, Field::Password, "secret-key");
    retype(&mut cx, &dialog, Field::DynamoRegion, "");
    assert_eq!(read(&mut cx, &dialog, |d, _| d.form.config.database.clone()).as_deref(), Some(""));
    let c = submitted(&mut cx, &dialog);
    assert_eq!(c.database.as_deref(), Some("us-east-1"));
    assert_eq!((c.username.as_str(), c.host.as_str()), ("AKIAEXAMPLE", "dynamodb.us-east-1.amazonaws.com"));
}

fn elasticsearch_rows(kibana: bool) -> Vec<&'static str> {
    let mut middle = vec!["connection.mode", HOST_ROW];
    if kibana {
        middle.push("connection.elasticsearchKibanaBasePath");
    }
    middle.extend([
        "connection.elasticsearchConnectivityCheckPath",
        "connection.elasticsearchIndexGroupingPattern",
        "connection.user",
        PASSWORD_ROW,
        "hint:connection.savePassword",
        DATABASE_ROW,
        "connection.urlParams",
    ]);
    with_head_and_tail(&middle)
}

#[gpui_kit::test]
fn elasticsearch_direct_rows_render_in_manifest_order(cx: &mut TestAppContext) {
    let (_dir, mut cx) = workspace(cx);
    let dialog = open_config(&mut cx, "elasticsearch");
    assert_eq!(read(&mut cx, &dialog, |d, _| d.form.es_mode), ElasticsearchMode::Direct);
    assert_eq!(rows_rendered(&mut cx, &dialog, ConfigTab::Connection), elasticsearch_rows(false));
    // The Direct / Kibana control is the `h-8` segmented control.
    assert_eq!(bounds(&mut cx, "connection-es-mode").size.height, px(32.));
    let check_placeholder = english(&mut cx, "connection.elasticsearchConnectivityCheckPathPlaceholder");
    assert_eq!(placeholder_of(&mut cx, &dialog, Field::EsConnectivityCheckPath), check_placeholder);
    let grouping_placeholder = english(&mut cx, "connection.elasticsearchIndexGroupingPatternPlaceholder");
    assert_eq!(placeholder_of(&mut cx, &dialog, Field::EsIndexGroupingPattern), grouping_placeholder);
    let label = bounds(&mut cx, "connection.elasticsearchIndexGroupingPattern:label");
    let help = bounds(&mut cx, "connection-es-index-grouping-help");
    assert!(label.contains(&help.center()), "the help icon sits in the label column: {label:?} {help:?}");
    // Each input resets the test state.
    for (field, text) in
        [(Field::EsConnectivityCheckPath, "/_cluster/health"), (Field::EsIndexGroupingPattern, "logs-*")]
    {
        let run = read(&mut cx, &dialog, |d, _| d.form.test_run_id);
        retype(&mut cx, &dialog, field, text);
        assert!(read(&mut cx, &dialog, |d, _| d.form.test_run_id) > run);
    }
    let form = read(&mut cx, &dialog, |d, _| {
        (d.form.es_connectivity_check_path.clone(), d.form.es_index_grouping_pattern.clone())
    });
    assert_eq!(form, ("/_cluster/health".to_string(), "logs-*".to_string()));
}

#[gpui_kit::test]
fn elasticsearch_kibana_rows_render_in_manifest_order(cx: &mut TestAppContext) {
    let (_dir, mut cx) = workspace(cx);
    let dialog = open_config(&mut cx, "elasticsearch");
    click(&mut cx, "connection-es-mode-1");
    assert_eq!(read(&mut cx, &dialog, |d, _| d.form.es_mode), ElasticsearchMode::Kibana);
    assert_eq!(rows_rendered(&mut cx, &dialog, ConfigTab::Connection), elasticsearch_rows(true));
    assert_eq!(placeholder_of(&mut cx, &dialog, Field::EsKibanaBasePath), "/kibana/s/default");
    let run = read(&mut cx, &dialog, |d, _| d.form.test_run_id);
    retype(&mut cx, &dialog, Field::EsKibanaBasePath, "/kibana");
    assert_eq!(read(&mut cx, &dialog, |d, _| d.form.es_kibana_base_path.clone()), "/kibana");
    assert!(read(&mut cx, &dialog, |d, _| d.form.test_run_id) > run);
}

#[gpui_kit::test]
fn elasticsearch_kibana_port_swap_in_ui(cx: &mut TestAppContext) {
    let (_dir, mut cx) = workspace(cx);
    let dialog = open_config(&mut cx, "elasticsearch");
    assert_eq!(shown(&mut cx, &dialog, Field::Port), "9200");
    click(&mut cx, "connection-es-mode-1");
    assert_eq!(shown(&mut cx, &dialog, Field::Port), "5601");
    // A port typed in Kibana mode stays with Kibana.
    retype(&mut cx, &dialog, Field::Port, "5602");
    click(&mut cx, "connection-es-mode-0");
    assert_eq!(shown(&mut cx, &dialog, Field::Port), "9200");
    click(&mut cx, "connection-es-mode-1");
    assert_eq!(shown(&mut cx, &dialog, Field::Port), "5602");
    assert_eq!(read(&mut cx, &dialog, |d, _| d.form.config.port), 5602);
}

#[gpui_kit::test]
fn cassandra_rows_render_in_manifest_order(cx: &mut TestAppContext) {
    let (_dir, mut cx) = workspace(cx);
    let dialog = open_config(&mut cx, "cassandra");
    // The generic branch; Cassandra has driver management, so the install hint shows.
    assert_eq!(
        rows_rendered(&mut cx, &dialog, ConfigTab::Connection),
        with_head_and_tail(&[
            HOST_ROW,
            "connection.user",
            PASSWORD_ROW,
            "hint:connection.savePassword",
            DATABASE_ROW,
            "hint:connection.driverInstallHintPrefix",
            "connection.urlParams",
        ])
    );
    assert_eq!(shown(&mut cx, &dialog, Field::Port), "9042");
    assert_eq!(shown(&mut cx, &dialog, Field::User), "cassandra");
}

#[gpui_kit::test]
fn cassandra_url_params_placeholder(cx: &mut TestAppContext) {
    let (_dir, mut cx) = workspace(cx);
    let dialog = open_config(&mut cx, "cassandra");
    assert_eq!(placeholder_of(&mut cx, &dialog, Field::UrlParams), "localdatacenter=dc1");
    // Switching to MongoDB takes the Mongo placeholder, and back again.
    edit(&mut cx, &dialog, |d, window, cx| d.go_to_config("mongodb", window, cx));
    assert_eq!(placeholder_of(&mut cx, &dialog, Field::UrlParams), MONGO_URL_PARAMS_PLACEHOLDER);
    edit(&mut cx, &dialog, |d, window, cx| d.go_to_config("cassandra", window, cx));
    assert_eq!(placeholder_of(&mut cx, &dialog, Field::UrlParams), "localdatacenter=dc1");
}

#[gpui_kit::test]
fn victoriametrics_rows_render_in_manifest_order(cx: &mut TestAppContext) {
    let (_dir, mut cx) = workspace(cx);
    let dialog = open_config(&mut cx, "victoriametrics");
    assert_eq!(
        rows_rendered(&mut cx, &dialog, ConfigTab::Connection),
        with_head_and_tail(&[
            "connection.host",
            "hint:connection.sslEnable",
            "connection.user",
            "connection.password",
            "connection.victoriametricsApiPath",
            "connection.victoriametricsLookback",
        ])
    );
    assert_eq!(shown(&mut cx, &dialog, Field::Port), "8428");
    assert_eq!(placeholder_of(&mut cx, &dialog, Field::VmApiPath), "/prometheus");
    assert_eq!(placeholder_of(&mut cx, &dialog, Field::VmLookback), "1h");
    assert_eq!(shown(&mut cx, &dialog, Field::VmApiPath), "/prometheus");
    assert_eq!(shown(&mut cx, &dialog, Field::VmLookback), "1h");
    assert_eq!(bounds(&mut cx, "connection-vm-lookback").size.width, px(112.), "w-28");
    // A bad lookback is Tauri's error.
    retype(&mut cx, &dialog, Field::VmLookback, "10x");
    assert_eq!(submit_error(&mut cx, &dialog), Err(english(&mut cx, "connection.victoriametricsInvalidLookback")));
    retype(&mut cx, &dialog, Field::VmLookback, "2h");
    retype(&mut cx, &dialog, Field::VmApiPath, "/select/0/prometheus/");
    let external = submitted(&mut cx, &dialog).external_config.expect("victoriametrics config");
    assert_eq!(external, json!({ "apiPath": "/select/0/prometheus", "lookback": "2h" }));
}

#[gpui_kit::test]
fn victoriametrics_database_forced_metrics(cx: &mut TestAppContext) {
    let (_dir, mut cx) = workspace(cx);
    let dialog = open_config(&mut cx, "victoriametrics");
    assert!(!read(&mut cx, &dialog, |d, _| d.config_rows().contains(&DATABASE_ROW)), "no Database row");
    edit(&mut cx, &dialog, |d, _, cx| {
        d.form.config.database = Some("other".into());
        cx.notify();
    });
    let c = submitted(&mut cx, &dialog);
    assert_eq!(c.database.as_deref(), Some("metrics"));
    assert_eq!(c.connection_string, None);
}

// ------------------------------------------------------------ P2.8 Task 10a: pickers, Manage, aliases

/// [`workspace`] that also hands out the workspace entity (the dialogs it opens are subscribed).
fn workspace_entity(
    cx: &mut TestAppContext,
) -> (tempfile::TempDir, Entity<crate::workspace::Workspace>, VisualTestContext) {
    let dir = tempfile::tempdir().expect("tempdir");
    let (workspace, mut cx) = setup(cx, &dir, |_| {});
    cx.update(|_, cx| {
        super::dialog::init(cx);
        super::config::init(cx);
        cx.set_reduce_motion(true);
    });
    (dir, workspace, cx)
}

/// Waits (real time: dbx-core runs on its own threads) until `done` holds.
fn wait_for(cx: &mut VisualTestContext, mut done: impl FnMut(&mut VisualTestContext) -> bool) {
    crate::query::query_surface::tests::wait_until(cx, |cx| done(cx));
}

#[gpui_kit::test]
fn manage_opens_tunnels_settings(cx: &mut TestAppContext) {
    use crate::workspace::settings_page::SettingsCategory;

    let (_dir, workspace, mut cx) = workspace_entity(cx);
    cx.update(|window, cx| workspace.update(cx, |workspace, cx| workspace.new_connection(None, window, cx)));
    cx.run_until_parked();
    let dialog = cx.update(|_, cx| workspace.read(cx).connection_dialog(cx)).expect("the dialog");
    edit(&mut cx, &dialog, |d, window, cx| d.go_to_config("mysql", window, cx));
    edit(&mut cx, &dialog, |d, _, cx| d.set_config_tab(ConfigTab::Transport, cx));
    click(&mut cx, "connection-hop-add-ssh");
    let mut profile = crate::connections::type_options::create_tunnel_profile("ssh");
    if let TransportLayerConfig::Ssh(ssh) = &mut profile {
        ssh.name = "Shared bastion".into();
        ssh.host = "jump.example.test".into();
    }
    edit(&mut cx, &dialog, |d, window, cx| d.set_tunnel_profiles(vec![profile.clone()], window, cx));
    let seen = events(&mut cx, &dialog);
    assert!(cx.debug_bounds("settings-page").is_none(), "settings is not open yet");

    click(&mut cx, "connection-tunnel-profile-manage");
    assert!(!is_open(&mut cx), "the dialog closes (`setConnectionDialogOpen(false)`)");
    assert!(
        matches!(
            seen.borrow().as_slice(),
            [ConnectionDialogEvent::OpenTunnelProfileSettings, ConnectionDialogEvent::Closed]
        ),
        "Manage reports itself, then the close"
    );
    // `openSettings('tunnels')`: the page is open on the Tunnels tab.
    let page = cx.update(|_, cx| {
        workspace.read(cx).editor_group().read(cx).settings_page().cloned().expect("the settings page")
    });
    assert_eq!(cx.update(|_, cx| page.read(cx).active_category()), SettingsCategory::Tunnels);
    assert!(cx.debug_bounds("settings-tunnels").is_some());

    // With the page already open on another tab, a second Manage switches it back.
    cx.update(|_, cx| page.update(cx, |page, cx| page.select_category(SettingsCategory::Data, cx)));
    cx.update(|window, cx| workspace.update(cx, |workspace, cx| workspace.new_connection(None, window, cx)));
    cx.run_until_parked();
    let dialog = cx.update(|_, cx| workspace.read(cx).connection_dialog(cx)).expect("the dialog");
    edit(&mut cx, &dialog, |d, window, cx| d.go_to_config("mysql", window, cx));
    edit(&mut cx, &dialog, |d, _, cx| d.set_config_tab(ConfigTab::Transport, cx));
    click(&mut cx, "connection-hop-add-ssh");
    // The profile row shows only with saved profiles (CD:8754); this dialog is a new one.
    edit(&mut cx, &dialog, |d, window, cx| d.set_tunnel_profiles(vec![profile], window, cx));
    click(&mut cx, "connection-tunnel-profile-manage");
    assert_eq!(cx.update(|_, cx| page.read(cx).active_category()), SettingsCategory::Tunnels);
}

#[gpui_kit::test]
fn ssh_alias_suggestions_list_config_hosts(cx: &mut TestAppContext) {
    let (dir, mut cx) = workspace(cx);
    // A temp config file stands for `~/.ssh/config`: tests never read the real one.
    let path = dir.path().join("ssh_config");
    std::fs::write(
        &path,
        "Host prod-db\n  HostName 10.0.0.1\n  User deploy\n  Port 2200\nHost staging\n  HostName 10.0.0.2\nHost *.wild\n  User x\n",
    )
    .unwrap();
    cx.update(|_, cx| cx.set_global(crate::connections::ssh_hosts::SshConfigPath(path.display().to_string())));
    let dialog = open_tab(&mut cx, "mysql", ConfigTab::Transport);
    wait_for(&mut cx, |cx| read(cx, &dialog, |d, _| d.ssh_config_hosts.len() == 2));
    assert_eq!(
        read(&mut cx, &dialog, |d, _| crate::connections::ssh_hosts::aliases(&d.ssh_config_hosts)),
        ["prod-db", "staging"],
        "the wildcard block is not an alias"
    );
    click(&mut cx, "connection-hop-add-ssh");
    assert!(cx.debug_bounds("connection-ssh-host-suggestions").is_none(), "only while the input has focus");

    // Focus events reach their listeners only in the active window.
    cx.update(|window, _| window.activate_window());
    focus_input(&mut cx, &dialog, Field::SshHost);
    cx.run_until_parked();
    assert!(cx.debug_bounds("connection-ssh-host-suggestions").is_some());
    assert!(cx.debug_bounds("connection-ssh-host-suggestion-1").is_some(), "both aliases for an empty box");
    typed(&mut cx, "prod");
    assert!(cx.debug_bounds("connection-ssh-host-suggestion-0").is_some());
    assert!(cx.debug_bounds("connection-ssh-host-suggestion-1").is_none(), "filtered by the typed text");

    // Choosing an alias fills the host and prefills the user and port still at their defaults.
    click(&mut cx, "connection-ssh-host-suggestion-0");
    let (host, user, port) = read(&mut cx, &dialog, |d, _| match &d.form.config.transport_layers[0] {
        TransportLayerConfig::Ssh(ssh) => (ssh.host.clone(), ssh.user.clone(), ssh.port),
        _ => panic!("ssh"),
    });
    assert_eq!((host.as_str(), user.as_str(), port), ("prod-db", "deploy", 2200));
    assert_eq!(shown(&mut cx, &dialog, Field::SshHost), "prod-db");
    assert!(cx.debug_bounds("connection-ssh-host-suggestions").is_none(), "an alias in full leaves nothing to offer");
}

#[gpui_kit::test]
fn visible_databases_dialog_saves_patterns_and_count(cx: &mut TestAppContext) {
    use super::visible_databases::{VisibleDatabasesDialog, VisibleDatabasesEvent, VisibleMode, VisibleModel};

    let mut cx = super::modal_queue::test_support::window(cx);
    let config: ConnectionConfig = serde_json::from_value(json!({
        "id": "c1", "name": "Shop", "db_type": "mysql", "host": "db.example.test", "port": 3306,
        "username": "", "password": "", "visible_database_patterns": ["tmp_%"]
    }))
    .unwrap();
    let mut model = VisibleModel::new(VisibleMode::Saved, config);
    model.finish_load(Ok(["app", "app_archive", "mysql", "shop", "sys", "tmp_1"].map(String::from).to_vec()));
    let dialog = cx.update(|window, cx| {
        let dialog = cx.new(|cx| VisibleDatabasesDialog::new(model, "Shop".into(), window, cx));
        assert!(VisibleDatabasesDialog::open(&dialog, window, cx));
        dialog
    });
    cx.run_until_parked();
    let seen = Rc::new(RefCell::new(Vec::new()));
    let sink = seen.clone();
    cx.update(|_, cx| {
        cx.subscribe(&dialog, move |_, event: &VisibleDatabasesEvent, _| sink.borrow_mut().push(event.clone())).detach()
    });

    // Everything not a system database is selected; the count reads "4 of 4" and the box shows the saved pattern.
    assert!(cx.debug_bounds("visible-databases-dialog").is_some());
    assert_eq!(read_model(&mut cx, &dialog, |m| (m.selected_count(), m.total_count())), (4, 4));
    assert!(cx.debug_bounds("visible-databases-patterns").is_some(), "a saved connection has the patterns box");
    assert!(cx.debug_bounds("visible-databases-show-system").is_some(), "mysql / sys are system databases");
    assert_eq!(read_model(&mut cx, &dialog, |m| m.patterns_input.clone()), "tmp_%");
    assert!(cx.debug_bounds("visible-databases-select-filtered").is_none(), "only while searching");

    // Search narrows the list; "select filtered" selects exactly those.
    let search = cx.update(|_, cx| dialog.read(cx).search_input().clone());
    cx.update(|window, cx| search.update(cx, |input, cx| input.set_value("APP", window, cx)));
    cx.run_until_parked();
    click(&mut cx, "visible-databases-search");
    typed(&mut cx, "_");
    assert_eq!(read_model(&mut cx, &dialog, |m| m.filtered()), ["app_archive"]);
    assert!(cx.debug_bounds("visible-databases-select-filtered").is_some());
    click(&mut cx, "visible-databases-select-filtered");
    assert_eq!(read_model(&mut cx, &dialog, |m| m.selected.clone()), ["app_archive"]);

    // The patterns box edits the pattern list and its match count.
    click(&mut cx, "visible-databases-patterns");
    press(&mut cx, "cmd-a backspace");
    typed(&mut cx, "app%, sh_p");
    assert_eq!(read_model(&mut cx, &dialog, |m| m.parsed_patterns()), ["app%", "sh_p"]);
    assert_eq!(read_model(&mut cx, &dialog, |m| m.pattern_match_count()), 3, "app, app_archive, shop");

    // Save reports the selection and the patterns, and closes.
    assert!(cx.debug_bounds("visible-databases-save").is_some());
    click(&mut cx, "visible-databases-save");
    assert!(cx.debug_bounds("visible-databases-dialog").is_none(), "closed");
    assert_eq!(
        seen.borrow().as_slice(),
        [VisibleDatabasesEvent::Save {
            selected: vec!["app_archive".into()],
            patterns: vec!["app%".into(), "sh_p".into()],
        }]
    );
}

fn read_model<R>(
    cx: &mut VisualTestContext,
    dialog: &Entity<super::visible_databases::VisibleDatabasesDialog>,
    f: impl FnOnce(&super::visible_databases::VisibleModel) -> R,
) -> R {
    cx.update(|_, cx| f(dialog.read(cx).model()))
}

#[gpui_kit::test]
fn visible_databases_dialog_clear_blocks_save_and_show_all_clears_the_filter(cx: &mut TestAppContext) {
    use super::visible_databases::{VisibleDatabasesDialog, VisibleDatabasesEvent, VisibleMode, VisibleModel};

    let mut cx = super::modal_queue::test_support::window(cx);
    let config: ConnectionConfig = serde_json::from_value(json!({
        "id": "c1", "name": "Shop", "db_type": "postgres", "host": "h", "port": 5432,
        "username": "", "password": "", "visible_databases": ["a"]
    }))
    .unwrap();
    let mut model = VisibleModel::new(VisibleMode::Saved, config);
    model.finish_load(Ok(["a", "b", "template0"].map(String::from).to_vec()));
    let dialog = cx.update(|window, cx| {
        let dialog = cx.new(|cx| VisibleDatabasesDialog::new(model, "Shop".into(), window, cx));
        assert!(VisibleDatabasesDialog::open(&dialog, window, cx));
        dialog
    });
    cx.run_until_parked();
    let seen = Rc::new(RefCell::new(Vec::new()));
    let sink = seen.clone();
    cx.update(|_, cx| {
        cx.subscribe(&dialog, move |_, event: &VisibleDatabasesEvent, _| sink.borrow_mut().push(event.clone())).detach()
    });
    click(&mut cx, "visible-databases-clear");
    assert!(cx.debug_bounds("visible-databases-empty-selection").is_some(), "an empty selection cannot be saved");
    click(&mut cx, "visible-databases-save");
    assert!(seen.borrow().is_empty() && cx.debug_bounds("visible-databases-dialog").is_some(), "Save is disabled");
    click(&mut cx, "visible-database-row-0");
    assert!(cx.debug_bounds("visible-databases-empty-selection").is_none());
    click(&mut cx, "visible-databases-show-all");
    assert_eq!(seen.borrow().as_slice(), [VisibleDatabasesEvent::ShowAll]);
}

#[gpui_kit::test]
fn visible_databases_button_label_counts_the_loaded_names(cx: &mut TestAppContext) {
    let (_dir, mut cx) = workspace(cx);
    let dialog = open_config(&mut cx, "mysql");
    let label = |cx: &mut VisualTestContext| read(cx, &dialog, |d, cx| d.visible_databases_label(cx).to_string());
    assert_eq!(label(&mut cx), english(&mut cx, "contextMenu.selectVisibleDatabases"));
    edit(&mut cx, &dialog, |d, _, cx| {
        d.form.config.visible_databases = Some(vec!["a".into(), "b".into()]);
        d.set_visible_names_for_test(&["a", "b", "c", "d"]);
        cx.notify();
    });
    let expected = cx.update(|_, cx| {
        crate::i18n::t_args(cx, "visibleDatabases.selectedCount", &[("selected", "2"), ("total", "4")]).to_string()
    });
    assert_eq!(label(&mut cx), expected);
    // Another target makes the loaded names stale: the total is back to 0.
    edit(&mut cx, &dialog, |d, _, cx| {
        super::config::apply_field(&mut d.form, Field::Host, "other.example.test");
        d.form.config.visible_databases = Some(vec!["a".into()]);
        cx.notify();
    });
    let stale = cx.update(|_, cx| {
        crate::i18n::t_args(cx, "visibleDatabases.selectedCount", &[("selected", "1"), ("total", "0")]).to_string()
    });
    assert_eq!(label(&mut cx), stale);
}

#[gpui_kit::test]
fn visible_databases_button_loads_and_writes_the_form(cx: &mut TestAppContext) {
    let (dir, mut cx) = workspace(cx);
    // A SQLite file in the temp dir: no server, nothing outside it.
    let file = dir.path().join("visible.db");
    let rusqlite_db = rusqlite::Connection::open(&file).expect("sqlite file");
    rusqlite_db.execute_batch("CREATE TABLE t (id INTEGER)").unwrap();
    drop(rusqlite_db);
    let config: ConnectionConfig = serde_json::from_value(json!({
        "id": "saved-1", "name": "Saved", "db_type": "sqlite", "host": file.display().to_string(),
        "port": 0, "username": "", "password": "",
    }))
    .unwrap();
    let dialog = open_edit(&mut cx, config);
    assert!(cx.debug_bounds("connection-footer-visible-databases").is_some());
    click(&mut cx, "connection-footer-visible-databases");
    wait_for(&mut cx, |cx| read(cx, &dialog, |d, _| d.visible.dialog().is_some()));
    assert!(!read(&mut cx, &dialog, |d, _| d.is_loading_visible_databases()));
    assert!(cx.debug_bounds("visible-databases-dialog").is_some());
    let names = read(&mut cx, &dialog, |d, cx| d.visible.dialog().unwrap().read(cx).model().names.clone());
    assert!(!names.is_empty(), "the draft connection listed its databases");
    // Save writes the form's list; the connection dialog stays open under it.
    click(&mut cx, "visible-databases-clear");
    click(&mut cx, "visible-database-row-0");
    click(&mut cx, "visible-databases-save");
    assert!(cx.debug_bounds("visible-databases-dialog").is_none());
    assert_eq!(read(&mut cx, &dialog, |d, _| d.form.config.visible_databases.clone()), Some(vec![names[0].clone()]));
    let label = read(&mut cx, &dialog, |d, cx| d.visible_databases_label(cx).to_string());
    let total = names.len().to_string();
    let expected = cx.update(|_, cx| {
        crate::i18n::t_args(cx, "visibleDatabases.selectedCount", &[("selected", "1"), ("total", &total)]).to_string()
    });
    assert_eq!(label, expected, "the footer button counts the saved selection against the loaded names");
    // The draft connection is gone again (`finally { disconnectDb(draftId) }`).
    assert!(is_open(&mut cx));
}

#[gpui_kit::test]
fn production_picker_counts_selected(cx: &mut TestAppContext) {
    use super::production_databases::{ProductionDatabasesDialog, ProductionDatabasesEvent, ProductionModel};

    let (_dir, mut cx) = workspace(cx);
    let dialog = open_tab(&mut cx, "mysql", ConfigTab::Advanced);
    click(&mut cx, "connection-production-enable");
    click(&mut cx, "connection-production-scope-databases");
    // The summary: nothing, then the configured count, then "n of m" once names are loaded.
    assert_eq!(
        read(&mut cx, &dialog, |d, cx| d.production_summary(cx).to_string()),
        english(&mut cx, "production.noDatabasesSelected")
    );
    edit(&mut cx, &dialog, |d, _, cx| {
        d.form.config.production_databases = vec!["a".into(), "b".into()];
        cx.notify();
    });
    let configured = cx
        .update(|_, cx| crate::i18n::t_args(cx, "production.databasesConfiguredCount", &[("count", "2")]).to_string());
    assert_eq!(read(&mut cx, &dialog, |d, cx| d.production_summary(cx).to_string()), configured);

    // The dialog itself, over the prompt layer: loading, then names with every one selected.
    let model = ProductionModel::new(vec!["B".into()]);
    let picker = cx.update(|window, cx| {
        let picker = cx.new(|cx| ProductionDatabasesDialog::new(model, "Shop".into(), window, cx));
        assert!(ProductionDatabasesDialog::open(&picker, window, cx));
        picker
    });
    cx.run_until_parked();
    assert!(cx.debug_bounds("production-databases-loading").is_some(), "the dialog opens in its loading state");
    let seen = Rc::new(RefCell::new(Vec::new()));
    let sink = seen.clone();
    cx.update(|_, cx| {
        cx.subscribe(&picker, move |_, event: &ProductionDatabasesEvent, _| sink.borrow_mut().push(event.clone()))
            .detach()
    });
    cx.update(|_, cx| {
        picker.update(cx, |picker, cx| picker.finish_load(Ok(vec!["a".into(), "b".into(), "c".into()]), cx))
    });
    cx.run_until_parked();
    // The configured "B" matches the loaded "b" case-insensitively.
    assert_eq!(cx.update(|_, cx| picker.read(cx).model().selected.clone()), ["b"]);
    assert_eq!(
        cx.update(|_, cx| crate::i18n::t_args(
            cx,
            "production.databasesSelectedCount",
            &[("selected", "1"), ("total", "3")]
        )
        .to_string()),
        "1/3 selected"
    );
    click(&mut cx, "production-databases-select-all");
    assert_eq!(cx.update(|_, cx| picker.read(cx).model().selected.len()), 3);
    click(&mut cx, "production-databases-clear");
    assert!(cx.debug_bounds("production-databases-selection-required").is_some());
    click(&mut cx, "production-databases-save");
    assert!(seen.borrow().is_empty(), "an empty selection cannot be saved");
    click(&mut cx, "production-database-row-2");
    click(&mut cx, "production-databases-save");
    assert_eq!(seen.borrow().as_slice(), [ProductionDatabasesEvent::Save { selected: vec!["c".into()] }]);
    assert!(cx.debug_bounds("production-databases-dialog").is_none());
}

#[gpui_kit::test]
fn production_picker_error_offers_retry(cx: &mut TestAppContext) {
    use super::production_databases::{ProductionDatabasesDialog, ProductionDatabasesEvent, ProductionModel};

    let mut cx = super::modal_queue::test_support::window(cx);
    let picker = cx.update(|window, cx| {
        let picker =
            cx.new(|cx| ProductionDatabasesDialog::new(ProductionModel::new(Vec::new()), "Shop".into(), window, cx));
        assert!(ProductionDatabasesDialog::open(&picker, window, cx));
        picker
    });
    let seen = Rc::new(RefCell::new(Vec::new()));
    let sink = seen.clone();
    cx.update(|_, cx| {
        cx.subscribe(&picker, move |_, event: &ProductionDatabasesEvent, _| sink.borrow_mut().push(event.clone()))
            .detach()
    });
    cx.update(|_, cx| picker.update(cx, |picker, cx| picker.finish_load(Err("connection refused".into()), cx)));
    cx.run_until_parked();
    assert!(cx.debug_bounds("production-databases-error").is_some());
    assert!(cx.debug_bounds("production-databases-retry").is_some());
    click(&mut cx, "production-databases-retry");
    assert_eq!(seen.borrow().as_slice(), [ProductionDatabasesEvent::Retry]);
    click(&mut cx, "production-databases-cancel");
    assert_eq!(seen.borrow().last(), Some(&ProductionDatabasesEvent::Cancel));
}

mod labels_fit_column;

/// 10a: Vue preloads the visible-database names over a draft connect when Edit opens a filtered
/// connection (`ConnectionDialog.vue:5149-5153`); the app opts in (`AllowVisiblePreconnect`), a
/// test does not, so opening Edit here makes no connect attempt.
#[gpui_kit::test]
fn edit_with_visible_filter_does_not_preconnect_in_tests(cx: &mut TestAppContext) {
    let (_dir, mut cx) = workspace(cx);
    let mut config = sqlite_config("mysql");
    config.visible_databases = Some(vec!["a".into()]);
    let dialog = open_edit(&mut cx, config);
    assert!(!cx.update(|_, cx| cx.has_global::<super::visible_databases::AllowVisiblePreconnect>()));
    assert!(!cx.update(|_, cx| dialog.read(cx).is_loading_visible_databases()), "no draft connect started");
}
