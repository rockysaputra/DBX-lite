//! The History panel's dialogs: the details dialog (`QueryHistory.vue:643-688`, `sm:max-w-2xl`) and
//! the delete / clear confirms (`:690-714`, `sm:max-w-[400px]`).
//!
//! They are entities in the window's dialog layer and call back into the panel
//! ([`super::HistoryPanel`]) through a weak handle. The layout follows the other dialogs of the
//! app (`workspace/close_confirm.rs`): a padded body, and a footer `border-t bg-muted/50`.

use crate::workspace::metrics::{ds, rem_scale};
use dbx_core::history::HistoryEntry;
use gpui_kit::component::{h_flex, v_flex, WindowExt as _};
use gpui_kit::{div, prelude::*, Context, FontWeight, SharedString, Stateful, Subscription, Window};

use super::model::{can_rollback, details_rows, entry_title};
use super::{local_offset, PanelHandle};
use crate::connection_dialog::widgets::{button_frame, icon, text_button, ButtonVariant};
use crate::i18n::{t, t_args};
use crate::icons::IconName;
use crate::theme::{with_opacity, DbxTheme};

/// `DialogContent class="sm:max-w-2xl"`.
pub const DETAILS_WIDTH: f32 = 672.;
/// `DialogContent class="sm:max-w-[400px]"`.
pub const CONFIRM_WIDTH: f32 = 400.;

/// The row's details (`selectedEntry`).
pub struct DetailsDialog {
    entry: HistoryEntry,
    title: SharedString,
    rows: Vec<(String, String)>,
    panel: PanelHandle,
    _observe: Option<Subscription>,
}

impl DetailsDialog {
    pub fn new(entry: HistoryEntry, panel: PanelHandle, cx: &mut Context<Self>) -> Self {
        let translate = |key: &str, args: &[(&str, &str)]| t_args(cx, key, args).to_string();
        let rows = details_rows(&entry, &translate, &local_offset);
        let title: SharedString = entry_title(&entry).into();
        // The Rollback button follows `isRollingBack`.
        let observe = panel.upgrade().map(|panel| cx.observe(&panel, |_, _, cx| cx.notify()));
        DetailsDialog { entry, title, rows, panel, _observe: observe }
    }

    pub fn rows(&self) -> &[(String, String)] {
        &self.rows
    }

    fn rolling_back(&self, cx: &gpui_kit::App) -> bool {
        self.panel.upgrade().is_some_and(|panel| panel.read(cx).is_rolling_back())
    }
}

/// `pre`: `max-h-48 overflow-auto rounded border bg-muted/30 p-3 text-xs`, monospace.
fn sql_block(id: &'static str, sql: &str, max_height: f32, theme: &DbxTheme) -> Stateful<gpui_kit::Div> {
    v_flex()
        .id(id)
        .debug_selector(move || id.to_string())
        .max_h(ds(max_height))
        .overflow_scroll()
        .rounded(ds(4.))
        .border_1()
        .border_color(theme.border)
        .bg(with_opacity(theme.muted, 0.3))
        .p(ds(12.))
        .text_size(ds(12.))
        .line_height(ds(16.))
        .font_family("Menlo")
        .children(sql.split('\n').map(|line| {
            div().whitespace_nowrap().child(if line.is_empty() { " ".to_string() } else { line.to_string() })
        }))
}

/// `Button variant="ghost" size="sm" class="h-7"` with the Copy icon (14 px) and `history.copy`.
fn copy_button(id: &'static str, label: SharedString, theme: &DbxTheme) -> Stateful<gpui_kit::Div> {
    button_frame(id, ButtonVariant::Ghost, false, theme)
        .h(ds(28.))
        .px(ds(10.))
        .gap(ds(6.))
        .child(icon(IconName::Copy, 14., theme.foreground))
        .child(label)
}

impl Render for DetailsDialog {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = DbxTheme::get(cx);
        let muted = theme.muted_foreground;
        let rolling_back = self.rolling_back(cx);
        let rollback_available = can_rollback(&self.entry);
        // `max-h-[60vh]` on the scrolling body.
        let max_body = f32::from(window.viewport_size().height) / rem_scale(cx) * 0.6;

        let grid = v_flex()
            .debug_selector(|| "history-details-rows".into())
            .gap(ds(8.))
            .text_size(ds(14.))
            .line_height(ds(20.))
            .children(self.rows.iter().enumerate().map(|(index, (label, value))| {
                h_flex()
                    .debug_selector(move || format!("history-details-row-{index}"))
                    .items_start()
                    .gap(ds(12.))
                    .child(div().w(ds(120.)).flex_shrink_0().text_color(muted).child(label.clone()))
                    .child(div().min_w_0().flex_1().child(value.clone()))
            }));

        let section = |title: SharedString, copy: Stateful<gpui_kit::Div>, block: Stateful<gpui_kit::Div>| {
            v_flex()
                .child(
                    h_flex()
                        .mb(ds(4.))
                        .items_center()
                        .justify_between()
                        .child(
                            div().text_size(ds(14.)).line_height(ds(20.)).font_weight(FontWeight::MEDIUM).child(title),
                        )
                        .child(copy),
                )
                .child(block)
        };
        let sql_copy =
            copy_button("history-copy-sql", t(cx, "history.copy"), &theme).on_click(cx.listener(|this, _, _, cx| {
                let sql = this.entry.sql.clone();
                let _ = this.panel.update(cx, |panel, cx| panel.copy_text(sql, cx));
            }));
        let rollback_sql = self.entry.rollback_sql.clone().filter(|sql| !sql.is_empty());
        let rollback_section = rollback_sql.map(|sql| {
            let copy = copy_button("history-copy-rollback", t(cx, "history.copy"), &theme).on_click(cx.listener(
                |this, _, _, cx| {
                    let sql = this.entry.rollback_sql.clone().unwrap_or_default();
                    let _ = this.panel.update(cx, |panel, cx| panel.copy_text(sql, cx));
                },
            ));
            section(t(cx, "history.rollbackSql"), copy, sql_block("history-rollback-sql", &sql, 160., &theme))
        });
        let body = v_flex()
            .id("history-details-body")
            .max_h(ds(max_body))
            .overflow_y_scroll()
            .gap(ds(16.))
            .child(grid)
            .child(section(
                SharedString::from("SQL"),
                sql_copy,
                sql_block("history-details-sql", &self.entry.sql, 192., &theme),
            ))
            .children(rollback_section);

        // Footer: Analyze with AI (the AI phase, disabled), Restore to editor, Rollback.
        let analyze = button_frame("history-details-analyze", ButtonVariant::Outline, true, &theme)
            .h(ds(32.))
            .px(ds(10.))
            .gap(ds(6.))
            .child(icon(IconName::Sparkles, 16., theme.foreground))
            .child(t(cx, "history.analyzeWithAi"));
        let restore =
            text_button("history-details-restore", t(cx, "history.restore"), ButtonVariant::Outline, false, &theme)
                .on_click(cx.listener(|this, _, window, cx| {
                    let entry = this.entry.clone();
                    let _ = this.panel.update(cx, |panel, cx| panel.restore(entry, window, cx));
                }));
        let rollback = rollback_available.then(|| {
            button_frame("history-details-rollback", ButtonVariant::Default, rolling_back, &theme)
                .h(ds(32.))
                .px(ds(10.))
                .gap(ds(6.))
                .child(icon(IconName::RotateCcw, 16., theme.primary_foreground))
                .child(if rolling_back { t(cx, "common.loading") } else { t(cx, "history.rollback") })
                .when(!rolling_back, |button| {
                    button.on_click(cx.listener(|this, _, window, cx| {
                        let entry = this.entry.clone();
                        let _ = this.panel.update(cx, |panel, cx| panel.request_rollback(entry, window, cx));
                    }))
                })
        });

        v_flex()
            .debug_selector(|| "history-details".into())
            .w_full()
            .min_w_0()
            .child(
                v_flex()
                    .p(ds(16.))
                    .gap(ds(16.))
                    .child(
                        div()
                            .debug_selector(|| "history-details-title".into())
                            .text_size(ds(16.))
                            .line_height(ds(16.))
                            .font_weight(FontWeight::MEDIUM)
                            .child(self.title.clone()),
                    )
                    .child(body),
            )
            .child(
                h_flex()
                    .debug_selector(|| "history-details-footer".into())
                    .w_full()
                    .flex_wrap()
                    .justify_end()
                    .gap(ds(8.))
                    .p(ds(16.))
                    .border_t_1()
                    .border_color(theme.border)
                    .bg(with_opacity(theme.muted, 0.5))
                    .child(analyze)
                    .child(restore)
                    .children(rollback),
            )
    }
}

/// Which confirm.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ConfirmKind {
    /// `confirmDeleteEntry(id)`.
    Delete(String),
    /// `confirmClearHistory`.
    Clear,
}

/// `Dialog` with a title, `text-sm text-muted-foreground` message, Cancel and a destructive Confirm.
pub struct ConfirmDialog {
    kind: ConfirmKind,
    panel: PanelHandle,
}

impl ConfirmDialog {
    pub fn new(kind: ConfirmKind, panel: PanelHandle) -> Self {
        ConfirmDialog { kind, panel }
    }

    pub fn kind(&self) -> &ConfirmKind {
        &self.kind
    }
}

impl Render for ConfirmDialog {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = DbxTheme::get(cx);
        let (title_key, message_key) = match self.kind {
            ConfirmKind::Delete(_) => ("history.delete", "history.confirmDelete"),
            ConfirmKind::Clear => ("history.clear", "history.confirmClear"),
        };
        let cancel =
            text_button("history-confirm-cancel", t(cx, "dangerDialog.cancel"), ButtonVariant::Outline, false, &theme)
                .on_click(cx.listener(|_, _, window, cx| window.close_dialog(cx)));
        let confirm =
            text_button("history-confirm-ok", t(cx, "dangerDialog.confirm"), ButtonVariant::Destructive, false, &theme)
                .on_click(cx.listener(|this, _, window, cx| {
                    let kind = this.kind.clone();
                    let _ = this.panel.update(cx, |panel, cx| match kind {
                        ConfirmKind::Delete(id) => panel.execute_delete(id, cx),
                        ConfirmKind::Clear => panel.execute_clear(cx),
                    });
                    window.close_dialog(cx);
                }));
        v_flex()
            .debug_selector(|| "history-confirm".into())
            .w_full()
            .min_w_0()
            .child(
                v_flex()
                    .p(ds(16.))
                    .gap(ds(16.))
                    .child(
                        div()
                            .debug_selector(|| "history-confirm-title".into())
                            .text_size(ds(16.))
                            .line_height(ds(16.))
                            .font_weight(FontWeight::MEDIUM)
                            .child(t(cx, title_key)),
                    )
                    .child(
                        div()
                            .debug_selector(|| "history-confirm-message".into())
                            .text_size(ds(14.))
                            .line_height(ds(20.))
                            .text_color(theme.muted_foreground)
                            .child(t(cx, message_key)),
                    ),
            )
            .child(
                h_flex()
                    .w_full()
                    .justify_end()
                    .gap(ds(8.))
                    .p(ds(16.))
                    .border_t_1()
                    .border_color(theme.border)
                    .bg(with_opacity(theme.muted, 0.5))
                    .child(cancel)
                    .child(confirm),
            )
    }
}
