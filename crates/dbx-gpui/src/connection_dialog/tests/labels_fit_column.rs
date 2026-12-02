//! FB6: no row label sticks out of its label column.
//!
//! The grid is `grid-cols-4 gap-4`, in the 660 px dialog `minmax(5.5rem, 0.7fr)
//! repeat(3, minmax(0, 1fr))` inside a 36rem body with `pr-2` (`ConnectionDialog.vue`
//! CD:9377-9385), so the label column is about 98 px wide there and 118 px in the 560 px
//! dialog. Vue's `Label` is a `fit-content` grid item: it never gets wider than its track, and a
//! longer text wraps inside it ("Database information" on two lines). A gpui text that is a flex
//! item cannot shrink under its own width (its min-content width is the unwrapped line), which
//! made the label run into the Database information box.
//!
//! Every `form_label` records the box it was painted in and the width of its longest word
//! (`widgets::label_fit`), for every row of every special form and tab, in each mode.

use gpui_kit::{Bounds, Entity, Pixels, TestAppContext, VisualTestContext};

use super::{close, english, open_tab, workspace};
use crate::connection_dialog::dialog::ConnectionDialog;
use crate::connection_dialog::widgets::{label_fit, ROW_GAP};
use crate::connections::form::{ConnectionForm, ElasticsearchMode, OracleMode, RedisMode, SpannerMode};
use crate::connections::form_rows::{visible_tabs, ConfigTab};
use crate::connections::profiles::lite_picker_options;

/// Layout rounding.
const SLACK: f32 = 0.5;

/// A single word wider than the label track overflows into the 16 px column gap in Vue too: the
/// `Label` (`Label.vue:13`, no `break-words`, `truncate` or `overflow-hidden`) is a `justify-self-start`
/// grid item, so its width is `fit-content` = `min(max-content, max(min-content, track))`, and
/// min-content is the longest word. Examples at the 98 px column: "INFORMIXSERVER" (`text-xs`) and
/// the word "verification" of "Disable TLS certificate verification" (`text-sm`, MongoDB TLS,
/// CD:7100, 100.8 px). The word may do the same here, never reaching the control.
const WORD_OVERFLOW: f32 = ROW_GAP;

type Mutate = fn(&mut ConnectionForm);

fn keep(_: &mut ConnectionForm) {}

fn ssl_on(form: &mut ConnectionForm) {
    form.config.ssl = true;
}

/// The form states that change which rows show, per type value: every Lite picker option as it
/// opens, the JDBC forms, and each mode switch of the special forms.
fn cases() -> Vec<(&'static str, &'static str, Mutate)> {
    let mut cases: Vec<(&'static str, &'static str, Mutate)> =
        lite_picker_options().iter().map(|option| (option.value, "as opened", keep as Mutate)).collect();
    for value in ["jdbc", "jdbcx"] {
        if !cases.iter().any(|(known, _, _)| *known == value) {
            cases.push((value, "as opened", keep));
        }
    }
    let modes: [(&'static str, &'static str, Mutate); 13] = [
        ("oracle", "service name", |form| form.set_oracle_mode(OracleMode::ServiceName)),
        ("oracle", "SID", |form| form.set_oracle_mode(OracleMode::Sid)),
        ("oracle", "TNS", |form| form.set_oracle_mode(OracleMode::Tns)),
        ("redis", "sentinel", |form| form.set_redis_mode(RedisMode::Sentinel)),
        ("redis", "cluster", |form| form.set_redis_mode(RedisMode::Cluster)),
        ("elasticsearch", "kibana", |form| form.set_elasticsearch_mode(ElasticsearchMode::Kibana)),
        ("spanner", "resource path", |form| form.set_spanner_mode(SpannerMode::ResourcePath)),
        ("sqlite", "remote", |form| form.set_sqlite_uses_ssh(true)),
        ("sqlserver", "legacy driver", |form| form.set_sqlserver_driver_mode(true)),
        ("mongodb", "url", |form| form.set_mongo_use_url(true)),
        ("mongodb", "tls", ssl_on),
        ("mongodb", "oidc", |form| form.config.url_params = Some("authMechanism=MONGODB-OIDC".into())),
        ("mongodb", "legacy driver", |form| form.set_mongo_driver_mode(true)),
    ];
    cases.extend(modes);
    for value in ["mysql", "postgres", "clickhouse", "redis", "elasticsearch", "victoriametrics", "cassandra"] {
        cases.push((value, "tls on", ssl_on));
    }
    cases
}

fn px_f32(value: Pixels) -> f32 {
    f32::from(value)
}

fn leak(text: String) -> &'static str {
    Box::leak(text.into_boxed_str())
}

fn right(bounds: &Bounds<Pixels>) -> f32 {
    px_f32(bounds.origin.x + bounds.size.width)
}

fn left(bounds: &Bounds<Pixels>) -> f32 {
    px_f32(bounds.origin.x)
}

/// Shows `tab` (one repaint) and reports every label of it that does not fit.
fn check_tab(
    cx: &mut VisualTestContext,
    dialog: &Entity<ConnectionDialog>,
    tab: ConfigTab,
    what: &str,
    problems: &mut Vec<String>,
    checked: &mut usize,
) {
    label_fit::clear();
    dialog.update(cx, |dialog, cx| dialog.set_config_tab(tab, cx));
    let rows = dialog.read_with(&*cx, |dialog, _| dialog.config_rows());
    let fits = label_fit::painted();
    for fit in &fits {
        let width = px_f32(fit.bounds.size.width);
        if fit.longest_word > width + WORD_OVERFLOW {
            problems.push(format!(
                "{what} / {tab:?}: the word of \"{}\" ({:.1} px at {} px) is wider than its box ({width:.1} px)",
                fit.text, fit.longest_word, fit.size
            ));
        }
    }
    for row in rows {
        let Some(column) = cx.debug_bounds(leak(format!("{row}:label"))) else { continue };
        for fit in fits.iter().filter(|fit| column.contains(&fit.bounds.origin)) {
            *checked += 1;
            if right(&fit.bounds) > right(&column) + SLACK || left(&fit.bounds) < left(&column) - SLACK {
                problems.push(format!(
                    "{what} / {tab:?} / {row}: label \"{}\" spans {:.1}..{:.1} px, its column {:.1}..{:.1} px",
                    fit.text,
                    left(&fit.bounds),
                    right(&fit.bounds),
                    left(&column),
                    right(&column)
                ));
            }
        }
    }
}

#[gpui_kit::test]
fn no_label_sticks_out_of_its_column_in_any_form_tab_or_mode(cx: &mut TestAppContext) {
    let (_dir, mut cx) = workspace(cx);
    let mut problems = Vec::new();
    let mut checked = 0;
    for (value, mode, mutate) in cases() {
        let dialog = open_tab(&mut cx, value, ConfigTab::Connection);
        dialog.update(&mut cx, |dialog, cx| {
            mutate(&mut dialog.form);
            cx.notify();
        });
        let tabs = dialog.read_with(&cx, |dialog, _| visible_tabs(&dialog.form));
        for tab in tabs {
            check_tab(&mut cx, &dialog, tab, &format!("{value} ({mode})"), &mut problems, &mut checked);
        }
        close(&mut cx, &dialog);
    }
    assert!(checked > 100, "only {checked} labels were matched to a column: the probe or the selectors are broken");
    assert!(problems.is_empty(), "{} labels do not fit:\n{}", problems.len(), problems.join("\n"));
}

/// FB6 itself: in the wide dialog "Database information" wraps in the label column and stays a
/// full gap away from its box.
#[gpui_kit::test]
fn database_information_label_wraps_clear_of_its_box(cx: &mut TestAppContext) {
    let (_dir, mut cx) = workspace(cx);
    open_tab(&mut cx, "mysql", ConfigTab::Connection);
    let title = english(&mut cx, "connection.databaseInfo.title");
    let column = cx.debug_bounds("connection.databaseInfo.title:label").expect("the Database information row");
    let control = cx.debug_bounds("connection-database-info").expect("the Database information box");
    let fit = label_fit::painted()
        .into_iter()
        .rev()
        .find(|fit| *fit.text == *title && column.contains(&fit.bounds.origin))
        .expect("the label is painted in its column");
    assert!(px_f32(column.size.width) < 100., "the wide column is about 98 px, got {:?}", column.size.width);
    assert!(right(&fit.bounds) <= right(&column) + SLACK, "the label runs out of its column");
    assert!(
        right(&fit.bounds) + ROW_GAP <= left(&control) + SLACK,
        "the label ends at {:.1} px, the box starts at {:.1} px",
        right(&fit.bounds),
        left(&control)
    );
    assert!(
        px_f32(fit.bounds.size.height) >= 2. * fit.size - SLACK,
        "\"{title}\" is wider than the column and wraps onto two lines, got {:?} high",
        fit.bounds.size.height
    );
}
