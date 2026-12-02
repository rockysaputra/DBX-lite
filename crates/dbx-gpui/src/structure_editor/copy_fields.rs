//! Copy Fields from another table (Task 5, `TSE:2430-2570`, `:5233-5330`) and the preset-fields
//! buttons (`TSE:4362-4378`, R12).
//!
//! [`CopyFieldsDialog`] is an overlay dialog (`DialogContent class="max-w-xl"`): a debounced source
//! table search, a paged table list, the source columns with an "Already exists" badge and select
//! all, and Apply, which reports the chosen columns. The editor turns them into new column drafts
//! (`createCopiedColumnDrafts`) after the selected row (`applyCopiedColumns`, `TSE:2559-2568`).

use std::collections::HashSet;
use std::rc::Rc;
use std::time::Duration;

use dbx_core::models::connection::DatabaseType;
use dbx_core::types::{ColumnInfo, TableInfo};
use gpui_kit::base::FocusTrapElement as _;
use gpui_kit::component::input::{InputEvent, InputState};
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::{h_flex, v_flex, ActiveTheme as _};
use gpui_kit::{
    div, prelude::*, AnyElement, Context, Entity, EventEmitter, FocusHandle, FontWeight, IntoElement, KeyDownEvent,
    Render, SharedString, Subscription, Task, WeakFocusHandle, Window,
};

use super::surface::{StructureEditor, StructureEditorEvent};
use super::tab_strip::{icon, tool_button, ToolKind};
use crate::connection_dialog::modal_queue::{button, footer, ButtonKind};
use crate::connection_dialog::overlay;
use crate::connection_dialog::widgets::{icon_button, native_checkbox, text_input, ButtonVariant};
use crate::i18n::{t, t_args};
use crate::icons::IconName;
use crate::query::rules::js_trim;
use crate::structure::capabilities::{
    can_add_table_structure_column, supports_local_table_column_reorder, TableInfoTab,
};
use crate::structure::draft::{
    create_copied_column_drafts, table_structure_identifier_comparison_key, ColumnDraft, IdentifierCaseInfo,
};
use crate::structure::metadata::{Sequencer, StructureMetadataBackend, StructureTarget};
use crate::structure::templates::{create_table_column_template_drafts, PRESET_FIELDS_TEMPLATE_ID};
use crate::theme::{with_opacity, DbxTheme};
use crate::workspace::metrics::ds;

/// `COPY_SOURCE_TABLE_PAGE_SIZE` (`TSE:373`).
pub const COPY_SOURCE_TABLE_PAGE_SIZE: usize = 100;
/// `COPY_SOURCE_TABLE_PAGE_PROBE_SIZE` (`TSE:374`): two more rows tell whether a next page exists even
/// when the current table sits right after a full page.
pub const COPY_SOURCE_TABLE_PAGE_PROBE_SIZE: usize = COPY_SOURCE_TABLE_PAGE_SIZE + 2;
/// `COPY_SOURCE_TABLE_SEARCH_DEBOUNCE_MS` (`TSE:375`).
pub const COPY_SOURCE_TABLE_SEARCH_DEBOUNCE_MS: u64 = 250;

// ---------------------------------------------------------------------------------------------
// Pure rules
// ---------------------------------------------------------------------------------------------

/// `isCopySourceTable` (`TSE:2459`): in create mode every table; otherwise every table but this one
/// (the identifier comparison key of the dialect).
pub fn is_copy_source_table(table: &TableInfo, current: &str, db: Option<DatabaseType>, create_mode: bool) -> bool {
    is_copy_source_table_with(table, current, db, None, create_mode)
}

/// [`is_copy_source_table`] with the connection's identifier-case info (`database_info`).
pub fn is_copy_source_table_with(
    table: &TableInfo,
    current: &str,
    db: Option<DatabaseType>,
    info: Option<&IdentifierCaseInfo>,
    create_mode: bool,
) -> bool {
    create_mode
        || table_structure_identifier_comparison_key(&table.name, db, info)
            != table_structure_identifier_comparison_key(current, db, info)
}

/// `copyableSourceColumns` (`TSE:2430`): each source column with whether the table already has a
/// column of that name (rows marked for drop do not count).
pub fn copyable_columns(
    source: &[ColumnInfo],
    existing: &[ColumnDraft],
    db: Option<DatabaseType>,
) -> Vec<(ColumnInfo, bool)> {
    copyable_columns_with(source, existing, db, None)
}

/// [`copyable_columns`] with the connection's identifier-case info.
pub fn copyable_columns_with(
    source: &[ColumnInfo],
    existing: &[ColumnDraft],
    db: Option<DatabaseType>,
    info: Option<&IdentifierCaseInfo>,
) -> Vec<(ColumnInfo, bool)> {
    let names: HashSet<String> = existing
        .iter()
        .filter(|column| !column.marked_for_drop)
        .map(|column| table_structure_identifier_comparison_key(&column.name, db, info))
        .collect();
    source
        .iter()
        .map(|column| {
            let exists = names.contains(&table_structure_identifier_comparison_key(&column.name, db, info));
            (column.clone(), exists)
        })
        .collect()
}

/// A keyboard press of Enter: a native checkbox toggles on Space only.
fn is_enter_press(event: &gpui_kit::ClickEvent) -> bool {
    matches!(
        event,
        gpui_kit::ClickEvent::Keyboard(gpui_kit::KeyboardClickEvent { button: gpui_kit::KeyboardButton::Enter, .. })
    )
}

/// `normalizedColumnSearch` (`TSE:2425`).
fn normalized_search(value: &str) -> String {
    js_trim(value).to_lowercase()
}

/// `filteredCopyableSourceColumns` (`TSE:2441`): the search matches the name, the type or the comment.
pub fn filter_copyable<'a>(copyable: &'a [(ColumnInfo, bool)], search: &str) -> Vec<&'a (ColumnInfo, bool)> {
    let search = normalized_search(search);
    copyable
        .iter()
        .filter(|(column, _)| {
            search.is_empty()
                || [column.name.as_str(), column.data_type.as_str(), column.comment.as_deref().unwrap_or("")]
                    .iter()
                    .any(|value| normalized_search(value).contains(&search))
        })
        .collect()
}

// ---------------------------------------------------------------------------------------------
// The dialog
// ---------------------------------------------------------------------------------------------

/// What the dialog is opened with: the editor's context at `openCopyColumnsDialog`.
pub struct CopyFieldsSpec {
    pub target: StructureTarget,
    pub db: Option<DatabaseType>,
    pub info: Option<IdentifierCaseInfo>,
    pub create_mode: bool,
    /// The table's columns now (a modal dialog: they do not change meanwhile).
    pub existing: Vec<ColumnDraft>,
}

/// What the dialog reports.
#[derive(Clone, Debug)]
pub enum CopyFieldsEvent {
    /// Apply with the selected source columns (the dialog is already closed).
    Apply(Vec<ColumnInfo>),
    /// Cancel, Escape, the X button or an outside press (the dialog is closed).
    Cancel,
}

pub struct CopyFieldsDialog {
    spec: CopyFieldsSpec,
    backend: Rc<dyn StructureMetadataBackend>,
    table_search: Entity<InputState>,
    column_search: Entity<InputState>,
    /// `copySourceTables` of the current page.
    tables: Vec<TableInfo>,
    /// `copySourceTableName`: the chosen source ("" = none).
    table_name: String,
    tables_loading: bool,
    offset: usize,
    has_more: bool,
    /// `copySourceColumns` and `copySourceColumnsLoading`.
    source_columns: Vec<ColumnInfo>,
    columns_loading: bool,
    /// `selectedCopySourceColumnNames`.
    selected: Vec<String>,
    /// The field search is emptied at the next draw (`copySourceColumnSearch = ""`; clearing an input needs a window).
    reset_column_search: bool,
    /// `copySourceError`.
    error: String,
    tables_seq: Sequencer,
    columns_seq: Sequencer,
    /// `copySourceTableSearchTimer`.
    search_timer: Option<Task<()>>,
    closed: bool,
    focus: FocusHandle,
    restore_focus: Option<WeakFocusHandle>,
    _subscriptions: Vec<Subscription>,
}

impl EventEmitter<CopyFieldsEvent> for CopyFieldsDialog {}

impl CopyFieldsDialog {
    pub fn new(
        spec: CopyFieldsSpec,
        backend: Rc<dyn StructureMetadataBackend>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let table_placeholder = t(cx, "structureEditor.copyColumnsSearchSourceTables");
        let table_search = cx.new(|cx| InputState::new(window, cx).placeholder(table_placeholder));
        let column_placeholder = t(cx, "structureEditor.copyColumnsSearchFields");
        let column_search = cx.new(|cx| InputState::new(window, cx).placeholder(column_placeholder));
        let subscriptions = vec![
            cx.subscribe_in(&table_search, window, |this, _, event: &InputEvent, _, cx| {
                if matches!(event, InputEvent::Change) {
                    this.table_search_changed(cx);
                }
            }),
            cx.observe(&column_search, |_, _, cx| cx.notify()),
        ];
        Self {
            spec,
            backend,
            table_search,
            column_search,
            tables: Vec::new(),
            table_name: String::new(),
            tables_loading: false,
            offset: 0,
            has_more: false,
            source_columns: Vec::new(),
            columns_loading: false,
            selected: Vec::new(),
            reset_column_search: false,
            error: String::new(),
            tables_seq: Sequencer::default(),
            columns_seq: Sequencer::default(),
            search_timer: None,
            closed: false,
            focus: cx.focus_handle(),
            restore_focus: None,
            _subscriptions: subscriptions,
        }
    }

    // ------------------------------------------------------------------ readers

    pub fn tables(&self) -> &[TableInfo] {
        &self.tables
    }

    pub fn table_name(&self) -> &str {
        &self.table_name
    }

    pub fn tables_loading(&self) -> bool {
        self.tables_loading
    }

    pub fn columns_loading(&self) -> bool {
        self.columns_loading
    }

    pub fn offset(&self) -> usize {
        self.offset
    }

    pub fn has_more(&self) -> bool {
        self.has_more
    }

    pub fn error(&self) -> &str {
        &self.error
    }

    pub fn is_closed(&self) -> bool {
        self.closed
    }

    pub fn table_search_input(&self) -> &Entity<InputState> {
        &self.table_search
    }

    /// `copyableSourceColumns`.
    pub fn copyable(&self) -> Vec<(ColumnInfo, bool)> {
        copyable_columns_with(&self.source_columns, &self.spec.existing, self.spec.db, self.spec.info.as_ref())
    }

    /// `selectedCopySourceColumns`: the selected, not-yet-existing columns, in source order.
    pub fn selected_columns(&self) -> Vec<ColumnInfo> {
        self.copyable()
            .into_iter()
            .filter(|(column, exists)| !exists && self.selected.contains(&column.name))
            .map(|(column, _)| column)
            .collect()
    }

    /// `copyableSourceColumnNames`.
    fn copyable_names(&self) -> Vec<String> {
        self.copyable().into_iter().filter(|(_, exists)| !exists).map(|(column, _)| column.name).collect()
    }

    /// `allCopyableSourceColumnsSelected`.
    pub fn all_selected(&self) -> bool {
        let names = self.copyable_names();
        !names.is_empty() && names.iter().all(|name| self.selected.contains(name))
    }

    /// `:disabled="copySourceColumnsLoading || selectedCopySourceColumns.length === 0"`.
    pub fn apply_disabled(&self) -> bool {
        self.columns_loading || self.selected_columns().is_empty()
    }

    // ------------------------------------------------------------------ loading

    fn is_source(&self, table: &TableInfo) -> bool {
        is_copy_source_table_with(
            table,
            &self.spec.target.table_name,
            self.spec.db,
            self.spec.info.as_ref(),
            self.spec.create_mode,
        )
    }

    /// `clearCopySourceTableSelection` (`TSE:2467`).
    fn clear_table_selection(&mut self) {
        self.table_name.clear();
        self.source_columns.clear();
        self.selected.clear();
        self.columns_seq.bump();
        self.columns_loading = false;
        self.reset_column_search = true;
    }

    /// `loadCopySourceTables` (`TSE:2476`).
    pub fn load_tables(&mut self, offset: usize, cx: &mut Context<Self>) {
        let target = &self.spec.target;
        if target.connection_id.is_empty() || target.database.is_empty() {
            return;
        }
        self.clear_table_selection();
        let request = self.tables_seq.begin();
        self.tables_loading = true;
        self.error.clear();
        cx.notify();
        let search = js_trim(self.table_search.read(cx).value().as_ref()).to_string();
        let filter = (!search.is_empty()).then_some(search);
        let backend = self.backend.clone();
        let target = self.spec.target.clone();
        cx.spawn(async move |this, cx| {
            let result = match backend.ensure_connected(&target.connection_id).await {
                Ok(()) => backend.list_source_tables(&target, filter, COPY_SOURCE_TABLE_PAGE_PROBE_SIZE, offset).await,
                Err(error) => Err(error),
            };
            let _ = this.update(cx, |this, cx| {
                if !this.tables_seq.is_current(request) {
                    return;
                }
                match result {
                    Ok(tables) => {
                        let page = tables.len().min(COPY_SOURCE_TABLE_PAGE_SIZE);
                        this.has_more = tables[page..].iter().any(|table| this.is_source(table));
                        this.tables = tables[..page].iter().filter(|table| this.is_source(table)).cloned().collect();
                        this.offset = offset;
                    }
                    Err(error) => {
                        this.tables.clear();
                        this.has_more = false;
                        this.error = error;
                    }
                }
                this.tables_loading = false;
                cx.notify();
            });
        })
        .detach();
    }

    /// `updateCopySourceTableSearch` (`TSE:2498`): clear the choice, then reload after 250 ms.
    fn table_search_changed(&mut self, cx: &mut Context<Self>) {
        self.clear_table_selection();
        self.search_timer = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(Duration::from_millis(COPY_SOURCE_TABLE_SEARCH_DEBOUNCE_MS)).await;
            let _ = this.update(cx, |this, cx| {
                this.search_timer = None;
                this.load_tables(0, cx);
            });
        }));
        cx.notify();
    }

    /// `loadCopySourceColumns` (`TSE:2533`): the source's columns, all selectable ones selected.
    pub fn load_columns(&mut self, table_name: &str, cx: &mut Context<Self>) {
        self.table_name = table_name.to_string();
        self.source_columns.clear();
        self.selected.clear();
        self.error.clear();
        self.reset_column_search = true;
        if table_name.is_empty() || self.spec.target.connection_id.is_empty() || self.spec.target.database.is_empty() {
            cx.notify();
            return;
        }
        let request = self.columns_seq.begin();
        self.columns_loading = true;
        cx.notify();
        let backend = self.backend.clone();
        let source = StructureTarget { table_name: table_name.to_string(), ..self.spec.target.clone() };
        cx.spawn(async move |this, cx| {
            let result = backend.columns(&source).await;
            let _ = this.update(cx, |this, cx| {
                if !this.columns_seq.is_current(request) {
                    return;
                }
                match result {
                    Ok(columns) => {
                        this.source_columns = columns;
                        this.selected = this.copyable_names();
                    }
                    Err(error) => this.error = error,
                }
                this.columns_loading = false;
                cx.notify();
            });
        })
        .detach();
    }

    /// `toggleCopySourceColumns` (`TSE:2555`).
    pub fn toggle_all(&mut self, cx: &mut Context<Self>) {
        self.selected = if self.all_selected() { Vec::new() } else { self.copyable_names() };
        cx.notify();
    }

    /// The checkbox of one column (`v-model` on the array).
    pub fn toggle_column(&mut self, name: &str, cx: &mut Context<Self>) {
        if let Some(index) = self.selected.iter().position(|selected| selected == name) {
            self.selected.remove(index);
        } else {
            self.selected.push(name.to_string());
        }
        cx.notify();
    }

    // ------------------------------------------------------------------ closing

    /// `applyCopiedColumns` (the dialog's half): nothing selected does nothing.
    pub fn confirm(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let columns = self.selected_columns();
        if self.closed || self.columns_loading || columns.is_empty() {
            return;
        }
        self.close(window, cx);
        cx.emit(CopyFieldsEvent::Apply(columns));
    }

    /// `copyColumnsDialogOpen = false`.
    pub fn cancel(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.closed {
            return;
        }
        self.close(window, cx);
        cx.emit(CopyFieldsEvent::Cancel);
    }

    fn close(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.closed = true;
        // `watch(copyColumnsDialogOpen)` (`TSE:2503`): drop the timer and every pending answer.
        self.search_timer = None;
        self.tables_seq.bump();
        self.columns_seq.bump();
        overlay::close_dialog(cx.entity_id(), window, cx);
        overlay::restore_focus(&self.focus, self.restore_focus.take(), window, cx);
        cx.notify();
    }
}

impl Render for CopyFieldsDialog {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if std::mem::take(&mut self.reset_column_search) {
            self.column_search.update(cx, |input, cx| input.set_value("", window, cx));
        }
        let theme = DbxTheme::get(cx);
        // `font-mono`: the theme's mono family (the editor font setting), not a fixed face.
        let mono = cx.theme().mono_font_family.clone();
        let entity = cx.entity().downgrade();
        let outside = cx.entity().downgrade();
        let (cancel, cancel_x, confirm) = (cx.entity().downgrade(), cx.entity().downgrade(), cx.entity().downgrade());

        let header = v_flex().px_4().child(
            div()
                .debug_selector(|| "copy-fields-title".into())
                .text_size(ds(16.))
                .line_height(ds(16.))
                .font_weight(FontWeight::MEDIUM)
                .child(t(cx, "structureEditor.copyColumnsTitle")),
        );

        let search_search = self.table_search.read(cx).value().to_string();
        let mut body = v_flex().px_4().gap(ds(12.)).min_w_0().overflow_hidden().text_size(ds(14.)).line_height(ds(20.));
        body = body.child(
            v_flex()
                .gap(ds(6.))
                .child(div().font_weight(FontWeight::MEDIUM).child(t(cx, "structureEditor.copyColumnsSourceTable")))
                .child(
                    div().debug_selector(|| "copy-fields-table-search".into()).child(text_input(&self.table_search)),
                ),
        );
        let dashed = |id: &'static str, text: SharedString| {
            div()
                .debug_selector(move || id.to_string())
                .rounded(theme.radius_md)
                .border_1()
                .border_dashed()
                .border_color(theme.border)
                .px(ds(12.))
                .py(ds(20.))
                .flex()
                .justify_center()
                .text_color(theme.muted_foreground)
                .child(text)
        };
        let loading_row = |id: &'static str| {
            h_flex()
                .debug_selector(move || id.to_string())
                .gap_2()
                .py(ds(20.))
                .text_color(theme.muted_foreground)
                .child(super::tab_strip::spinner(id, 16., theme.muted_foreground))
                .child(t(cx, "common.loading"))
        };
        let error_box = |text: String| {
            div()
                .debug_selector(|| "copy-fields-error".into())
                .rounded(theme.radius_md)
                .border_1()
                .border_color(with_opacity(theme.destructive, 0.3))
                .bg(with_opacity(theme.destructive, 0.1))
                .px(ds(12.))
                .py(ds(8.))
                .text_color(theme.destructive)
                .child(text)
        };
        // `v-else-if="copySourceError"` (`TSE:5249-5251`): one error, a table list or a column load
        // failure, shown in place of the table list.
        if self.tables_loading {
            body = body.child(loading_row("copy-fields-tables-loading"));
        } else if !self.error.is_empty() {
            body = body.child(error_box(self.error.clone()));
        } else if self.tables.is_empty() {
            let key = if search_search.is_empty() {
                "structureEditor.copyColumnsNoSourceTables"
            } else {
                "structureEditor.copyColumnsNoMatchingSourceTables"
            };
            body = body.child(dashed("copy-fields-no-tables", t(cx, key)));
        } else {
            let mut list = v_flex()
                .id("copy-fields-tables")
                .debug_selector(|| "copy-fields-tables".into())
                .max_h(ds(208.))
                .overflow_y_scroll()
                .rounded(theme.radius_md)
                .border_1()
                .border_color(theme.border);
            for (index, table) in self.tables.iter().enumerate() {
                let name = table.name.clone();
                let selected = name == self.table_name;
                let hover = with_opacity(theme.muted, 0.5);
                let entity = cx.entity().downgrade();
                let pick = name.clone();
                let title = SharedString::from(name.clone());
                let focus_bg = theme.muted;
                // A `<button>` (`TSE:5256-5264`): a Tab stop that Enter and Space press;
                // `focus-visible:bg-muted`.
                list = list.child(
                    h_flex()
                        .id(("copy-fields-table", index))
                        .debug_selector({
                            let name = name.clone();
                            move || format!("copy-fields-table-{name}")
                        })
                        .tab_index(0)
                        .h(ds(36.))
                        .w_full()
                        .px(ds(12.))
                        .items_center()
                        .font_family(mono.clone())
                        .cursor_pointer()
                        .when(selected, |row| row.bg(theme.muted))
                        .hover(move |style| style.bg(hover))
                        .focus(move |style| style.bg(focus_bg))
                        .on_click(move |_, _, cx| {
                            let _ = entity.update(cx, |dialog, cx| dialog.load_columns(&pick, cx));
                        })
                        // `<span class="truncate" :title="table.name">`.
                        .child(
                            div()
                                .id(("copy-fields-table-name", index))
                                .debug_selector({
                                    let name = name.clone();
                                    move || format!("copy-fields-table-name-{name}")
                                })
                                .min_w_0()
                                .truncate()
                                .tooltip(move |window, cx| {
                                    let title = title.clone();
                                    Tooltip::element(move |_, _| {
                                        let selector = format!("copy-fields-table-title-{title}");
                                        div().debug_selector(move || selector.clone()).child(title.clone())
                                    })
                                    .build(window, cx)
                                })
                                .child(name),
                        ),
                );
            }
            body = body.child(list);
            if self.offset > 0 || self.has_more {
                let (prev, next) = (cx.entity().downgrade(), cx.entity().downgrade());
                let previous_offset = self.offset.saturating_sub(COPY_SOURCE_TABLE_PAGE_SIZE);
                let next_offset = self.offset + COPY_SOURCE_TABLE_PAGE_SIZE;
                let (prev_disabled, next_disabled) =
                    (self.tables_loading || self.offset == 0, self.tables_loading || !self.has_more);
                body = body.child(
                    h_flex()
                        .justify_end()
                        .gap_1()
                        .child(
                            icon_button(
                                "copy-fields-prev-page",
                                IconName::ChevronLeft,
                                28.,
                                16.,
                                ButtonVariant::Ghost,
                                prev_disabled,
                                &theme,
                            )
                            .when(!prev_disabled, |button| {
                                button.tab_index(0).on_click(move |_, _, cx| {
                                    let _ = prev.update(cx, |dialog, cx| dialog.load_tables(previous_offset, cx));
                                })
                            }),
                        )
                        .child(
                            icon_button(
                                "copy-fields-next-page",
                                IconName::ChevronRight,
                                28.,
                                16.,
                                ButtonVariant::Ghost,
                                next_disabled,
                                &theme,
                            )
                            .when(!next_disabled, |button| {
                                button.tab_index(0).on_click(move |_, _, cx| {
                                    let _ = next.update(cx, |dialog, cx| dialog.load_tables(next_offset, cx));
                                })
                            }),
                        ),
                );
            }
        }

        if !self.table_name.is_empty() {
            let toggle = cx.entity().downgrade();
            let toggle_disabled = self.columns_loading || self.copyable_names().is_empty();
            let toggle_key = if self.all_selected() {
                "structureEditor.copyColumnsClearSelection"
            } else {
                "structureEditor.copyColumnsSelectAll"
            };
            let hover = if theme.dark { with_opacity(theme.muted, 0.5) } else { theme.muted };
            body = body.child(
                h_flex()
                    .justify_between()
                    .gap_2()
                    .child(
                        div().font_weight(FontWeight::MEDIUM).child(t(cx, "structureEditor.copyColumnsSelectFields")),
                    )
                    .child(
                        div()
                            .id("copy-fields-toggle-all")
                            .debug_selector(|| "copy-fields-toggle-all".into())
                            .h(ds(28.))
                            .px(ds(8.))
                            .flex()
                            .items_center()
                            .rounded(theme.radius_md)
                            .text_size(ds(12.))
                            .font_weight(FontWeight::MEDIUM)
                            .map(|button| {
                                if toggle_disabled {
                                    button.opacity(0.5)
                                } else {
                                    button.tab_index(0).cursor_pointer().hover(move |style| style.bg(hover)).on_click(
                                        move |_, _, cx| {
                                            let _ = toggle.update(cx, |dialog, cx| dialog.toggle_all(cx));
                                        },
                                    )
                                }
                            })
                            .child(t(cx, toggle_key)),
                    ),
            );
            body = body.child(
                div().debug_selector(|| "copy-fields-column-search".into()).child(text_input(&self.column_search)),
            );
            let copyable = self.copyable();
            let search = self.column_search.read(cx).value().to_string();
            let filtered = filter_copyable(&copyable, &search);
            // No error branch here (`TSE:5295-5303`): a failed column load leaves no columns, so
            // "No fields" shows under the error that replaced the table list.
            if self.columns_loading {
                body = body.child(loading_row("copy-fields-columns-loading"));
            } else if copyable.is_empty() {
                body = body.child(dashed("copy-fields-no-fields", t(cx, "structureEditor.copyColumnsNoFields")));
            } else if filtered.is_empty() {
                body = body.child(dashed(
                    "copy-fields-no-matching-fields",
                    t(cx, "structureEditor.copyColumnsNoMatchingFields"),
                ));
            } else {
                let mut list = v_flex()
                    .id("copy-fields-columns")
                    .debug_selector(|| "copy-fields-columns".into())
                    .max_h(ds(288.))
                    .overflow_y_scroll()
                    .rounded(theme.radius_md)
                    .border_1()
                    .border_color(theme.border);
                let count = filtered.len();
                for (index, (column, exists)) in filtered.into_iter().enumerate() {
                    let checked = self.selected.contains(&column.name) && !exists;
                    let name = column.name.clone();
                    let entity = cx.entity().downgrade();
                    let pick = name.clone();
                    let hover = with_opacity(theme.muted, 0.5);
                    let exists = *exists;
                    list = list.child(
                        h_flex()
                            .id(("copy-fields-column", index))
                            .debug_selector({
                                let name = name.clone();
                                move || format!("copy-fields-column-{name}")
                            })
                            .gap_2()
                            .px(ds(12.))
                            .py(ds(8.))
                            .items_center()
                            .when(index + 1 < count, |row| row.border_b_1().border_color(theme.border))
                            .map(|row| {
                                if exists {
                                    row.opacity(0.6)
                                } else {
                                    // The `<input type="checkbox">` is a Tab stop that Space toggles
                                    // (Enter does not toggle a checkbox).
                                    row.tab_index(0)
                                        .cursor_pointer()
                                        .hover(move |style| style.bg(hover))
                                        .focus(move |style| style.bg(hover))
                                        .on_click(move |event, _, cx| {
                                            if is_enter_press(event) {
                                                return;
                                            }
                                            let _ = entity.update(cx, |dialog, cx| dialog.toggle_column(&pick, cx));
                                        })
                                }
                            })
                            .child(native_checkbox(checked, exists, &theme))
                            .child(div().min_w_0().flex_1().truncate().font_family(mono.clone()).child(name))
                            .child(
                                div()
                                    .flex_shrink_0()
                                    .text_size(ds(12.))
                                    .text_color(theme.muted_foreground)
                                    .child(column.data_type.clone()),
                            )
                            .when(exists, |row| {
                                row.child(
                                    div()
                                        .flex_shrink_0()
                                        .debug_selector({
                                            let name = column.name.clone();
                                            move || format!("copy-fields-exists-{name}")
                                        })
                                        .rounded(theme.radius_md)
                                        .px(ds(8.))
                                        .bg(theme.secondary)
                                        .text_color(theme.secondary_foreground)
                                        .text_size(ds(10.))
                                        .child(t(cx, "structureEditor.copyColumnsAlreadyExists")),
                                )
                            }),
                    );
                }
                body = body.child(list);
            }
        }

        let selected_count = self.selected_columns().len().to_string();
        let apply_disabled = self.apply_disabled();
        let footer_row = footer(&theme)
            .child(
                button(
                    "copy-fields-cancel",
                    t(cx, "structureEditor.copyColumnsCancel"),
                    ButtonKind::Outline,
                    false,
                    &theme,
                    move |_, window, cx| {
                        let _ = cancel.update(cx, |dialog, cx| dialog.cancel(window, cx));
                    },
                )
                .tab_index(0),
            )
            .child(
                button(
                    "copy-fields-apply",
                    t_args(cx, "structureEditor.copyColumnsApply", &[("count", selected_count.as_str())]),
                    ButtonKind::Primary,
                    apply_disabled,
                    &theme,
                    move |_, window, cx| {
                        let _ = confirm.update(cx, |dialog, cx| dialog.confirm(window, cx));
                    },
                )
                .when(!apply_disabled, |button| button.tab_index(0)),
            );

        let content = v_flex()
            .id("copy-fields-dialog")
            .debug_selector(|| "copy-fields-dialog".into())
            .track_focus(&self.focus)
            .relative()
            .w_full()
            .pt_4()
            .gap_4()
            .text_size(ds(14.))
            .line_height(ds(20.))
            .text_color(theme.popover_foreground)
            .on_key_down(move |event: &KeyDownEvent, window, cx| {
                if event.keystroke.key == "escape" {
                    let _ = entity.update(cx, |dialog, cx| dialog.cancel(window, cx));
                    cx.stop_propagation();
                }
            })
            .on_mouse_down_out(move |_, window, cx| {
                let covered = overlay::host(window, cx).is_some_and(|host| host.read(cx).prompt().is_some());
                if !covered {
                    let _ = outside.update(cx, |dialog, cx| dialog.cancel(window, cx));
                }
            })
            .child(header)
            .child(body)
            .child(footer_row)
            .child(
                div().absolute().top_2().right_2().child(
                    icon_button("copy-fields-close", IconName::X, 28., 16., ButtonVariant::Ghost, false, &theme)
                        .tab_index(0)
                        .on_click(move |_, window, cx| {
                            let _ = cancel_x.update(cx, |dialog, cx| dialog.cancel(window, cx));
                        }),
                ),
            );

        // `DialogContent class="max-w-xl"` (576 px).
        div().size_full().p(ds(overlay::VIEWPORT_MARGIN)).flex().items_center().justify_center().child(
            v_flex()
                .id("copy-fields-surface")
                .debug_selector(|| "copy-fields-surface".into())
                .w(ds(576.))
                .max_w_full()
                .max_h_full()
                .overflow_hidden()
                .bg(theme.popover)
                .text_color(theme.popover_foreground)
                .border_1()
                .border_color(theme.border)
                .rounded(theme.radius_lg)
                .shadow_lg()
                .child(content)
                .focus_trap("copy-fields-trap", &self.focus),
        )
    }
}

// ---------------------------------------------------------------------------------------------
// The editor's side
// ---------------------------------------------------------------------------------------------

/// The buttons `render_copy_and_preset_tools` draws, by debug selector (`TSE:4353-4378`): Copy Fields
/// always, Insert Preset Fields and the configure gear only in create mode.
pub fn copy_and_preset_buttons(create_mode: bool) -> &'static [&'static str] {
    if create_mode {
        &["structure-copy-fields", "structure-preset-fields", "structure-configure-presets"]
    } else {
        &["structure-copy-fields"]
    }
}

/// The Copy Fields dialog of an editor, kept so its subscription lives as long as it is open.
#[derive(Default)]
pub struct CopyFieldsState {
    dialog: Option<(Entity<CopyFieldsDialog>, Subscription)>,
}

impl CopyFieldsState {
    /// The open or last dialog.
    pub fn dialog(&self) -> Option<&Entity<CopyFieldsDialog>> {
        self.dialog.as_ref().map(|(dialog, _)| dialog)
    }
}

impl StructureEditor {
    /// `canAddColumn` for these buttons (`TSE:1122`).
    fn can_add_columns(&self) -> bool {
        can_add_table_structure_column(self.ctx.db(), self.ctx.create_mode())
    }

    /// `openCopyColumnsDialog` (`TSE:2515`). `None` when columns cannot be added, there is no
    /// connection or database, the window has no dialog layer or a dialog is already open.
    pub fn open_copy_fields(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<Entity<CopyFieldsDialog>> {
        let target = self.ctx.target.clone();
        if !self.can_add_columns() || target.connection_id.is_empty() || target.database.is_empty() {
            return None;
        }
        let host = overlay::host(window, cx)?;
        if host.read(cx).dialog().is_some() {
            return None;
        }
        let spec = CopyFieldsSpec {
            db: self.ctx.db(),
            info: self.ctx.config.database_info.as_ref().map(IdentifierCaseInfo::from),
            create_mode: self.ctx.create_mode(),
            existing: self.state.draft.columns.clone(),
            target,
        };
        let backend = self.backend.clone();
        let dialog = cx.new(|cx| CopyFieldsDialog::new(spec, backend, window, cx));
        let subscription = cx.subscribe_in(&dialog, window, |this, _, event: &CopyFieldsEvent, window, cx| {
            if let CopyFieldsEvent::Apply(columns) = event {
                this.apply_copied_columns(columns, window, cx);
            }
        });
        let restore = window.focused(cx).map(|focus| focus.downgrade());
        dialog.update(cx, |dialog, _| dialog.restore_focus = restore);
        overlay::show_dialog(dialog.clone().into(), window, cx);
        let input = dialog.read(cx).table_search.clone();
        input.update(cx, |input, cx| input.focus(window, cx));
        dialog.update(cx, |dialog, cx| dialog.load_tables(0, cx));
        self.copy_fields.dialog = Some((dialog.clone(), subscription));
        Some(dialog)
    }

    /// `applyCopiedColumns` (`TSE:2559`): the copies become new columns after the selected row.
    pub fn apply_copied_columns(&mut self, source: &[ColumnInfo], window: &mut Window, cx: &mut Context<Self>) {
        let copies = create_copied_column_drafts(source, self.ctx.db(), &mut new_id);
        self.insert_columns(copies, window, cx);
    }

    /// `applyColumnTemplate(PRESET_FIELDS_TEMPLATE_ID)` (`TSE:2607`): the configured preset fields
    /// not yet in the table, after the selected row.
    pub fn apply_preset_fields(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.can_add_columns() {
            return;
        }
        if self.state.active_tab != TableInfoTab::Columns {
            self.set_active_tab(TableInfoTab::Columns, window, cx);
        }
        let names = cx
            .try_global::<crate::settings::editor::EditorSettingsView>()
            .map(|view| view.table_column_template_fields())
            .unwrap_or_else(|| crate::settings::editor::EditorSettingsView::defaults().table_column_template_fields());
        let existing: Vec<String> = self.state.draft.columns.iter().map(|column| column.name.clone()).collect();
        let drafts = create_table_column_template_drafts(
            PRESET_FIELDS_TEMPLATE_ID,
            self.ctx.db(),
            &names,
            &existing,
            &mut new_id,
        );
        self.insert_columns(drafts, window, cx);
    }

    /// `emit('openSettings', 'data', 'tableColumnTemplates')` (`TSE:4373`).
    pub fn open_column_template_settings(&mut self, cx: &mut Context<Self>) {
        cx.emit(StructureEditorEvent::OpenSettings { section: super::surface::COLUMN_TEMPLATES_SECTION });
    }

    /// The shared tail of `applyCopiedColumns` and `applyColumnTemplate`: splice after the selected
    /// row, select the last new column, keep the local order (`TSE:2554-2560`, `:2615-2621`).
    fn insert_columns(&mut self, columns: Vec<ColumnDraft>, window: &mut Window, cx: &mut Context<Self>) {
        if !self.state.insert_columns_after_selected(columns) {
            return;
        }
        let local_order = !self.ctx.create_mode()
            && supports_local_table_column_reorder(self.ctx.db(), self.ctx.target.connection_db_type);
        if local_order {
            self.persist_local_column_order(false, cx);
        }
        self.draft_changed(window, cx);
    }

    /// The Copy Fields and preset buttons of the Columns tool group (`TSE:4353-4378`): Copy Fields
    /// (outline), Insert Preset Fields (outline, create mode) and the configure gear (ghost, create
    /// mode). Task 3's `render_columns_tools` appends them after Add Column.
    pub(super) fn render_copy_and_preset_tools(&mut self, theme: &DbxTheme, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let m = self.density_metrics();
        let disabled = !self.can_add_columns();
        let buttons = copy_and_preset_buttons(self.ctx.create_mode());
        let mut tools = vec![tool_button(
            "structure-copy-fields",
            ToolKind::Outline,
            disabled,
            m,
            theme,
            cx.listener(|this, _, window, cx| {
                this.open_copy_fields(window, cx);
            }),
        )
        .child(icon(IconName::Copy, m.icon_size, theme.foreground))
        .child(t(cx, "structureEditor.copyColumns"))
        .into_any_element()];
        if buttons.contains(&"structure-preset-fields") {
            tools.push(
                tool_button(
                    "structure-preset-fields",
                    ToolKind::Outline,
                    disabled,
                    m,
                    theme,
                    cx.listener(|this, _, window, cx| this.apply_preset_fields(window, cx)),
                )
                .child(icon(IconName::Copy, m.icon_size, theme.foreground))
                .child(t(cx, "structureEditor.columnTemplates"))
                .into_any_element(),
            );
            let label = t(cx, "structureEditor.configureColumnTemplates");
            tools.push(
                tool_button(
                    "structure-configure-presets",
                    ToolKind::Ghost,
                    disabled,
                    m,
                    theme,
                    cx.listener(|this, _, _, cx| this.open_column_template_settings(cx)),
                )
                .tooltip(move |window, cx| Tooltip::new(label.clone()).build(window, cx))
                .child(icon(IconName::Settings, m.icon_size, theme.foreground))
                .into_any_element(),
            );
        }
        tools
    }

    /// The `dialogs` slot of the shell: Copy Fields lives in the overlay dialog layer, so nothing is
    /// drawn here.
    pub(super) fn render_copy_fields_dialog(
        &mut self,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        None
    }
}

/// `uuid()`.
fn new_id() -> String {
    uuid::Uuid::new_v4().to_string()
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::structure::draft::create_column_drafts;

    fn info(name: &str, data_type: &str, comment: Option<&str>) -> ColumnInfo {
        serde_json::from_value(json!({
            "name": name, "data_type": data_type, "is_nullable": true, "column_default": null,
            "is_primary_key": false, "extra": null, "comment": comment, "numeric_precision": null,
            "numeric_scale": null, "character_maximum_length": null,
        }))
        .expect("column")
    }

    fn table(name: &str) -> TableInfo {
        serde_json::from_value(json!({ "name": name, "table_type": "TABLE", "comment": null })).expect("table")
    }

    /// `isCopySourceTable` (`TSE:2459`): the current table is excluded in edit mode, by the dialect's
    /// identifier key (MySQL folds both unquoted and quoted names to lower case; PostgreSQL keeps a
    /// differently-cased name as a quoted identifier of its own).
    #[test]
    fn current_table_is_excluded_in_edit_mode_only() {
        let pg = Some(DatabaseType::Postgres);
        assert!(!is_copy_source_table(&table("users"), "users", pg, false));
        assert!(is_copy_source_table(&table("USERS"), "users", pg, false), "`USERS` is another table in PostgreSQL");
        assert!(is_copy_source_table(&table("orders"), "users", pg, false));
        assert!(is_copy_source_table(&table("users"), "users", pg, true), "create mode lists every table");
        let mysql = Some(DatabaseType::Mysql);
        assert!(!is_copy_source_table(&table("Users"), "users", mysql, false), "MySQL folds the case");
    }

    /// `copyableSourceColumns` (`TSE:2430`): a name already in the table (not dropped) is flagged.
    #[test]
    fn already_existing_columns_are_flagged() {
        let mysql = Some(DatabaseType::Mysql);
        let existing = create_column_drafts(&[info("id", "int", None), info("gone", "int", None)], mysql);
        let mut existing = existing;
        existing[1].marked_for_drop = true;
        let source = [info("id", "bigint", None), info("gone", "int", None), info("name", "varchar(20)", None)];
        let copyable = copyable_columns(&source, &existing, mysql);
        let flags: Vec<(&str, bool)> =
            copyable.iter().map(|(column, exists)| (column.name.as_str(), *exists)).collect();
        assert_eq!(flags, [("id", true), ("gone", false), ("name", false)]);
    }

    /// `filteredCopyableSourceColumns` (`TSE:2441`): name, type and comment, trimmed and case-folded.
    #[test]
    fn field_search_matches_name_type_and_comment() {
        let source =
            [info("id", "int", None), info("title", "varchar(20)", Some("Display Name")), info("n", "text", None)];
        let copyable = copyable_columns(&source, &[], Some(DatabaseType::Mysql));
        let names = |search: &str| -> Vec<String> {
            filter_copyable(&copyable, search).iter().map(|(column, _)| column.name.clone()).collect()
        };
        assert_eq!(names(""), ["id", "title", "n"]);
        assert_eq!(names("  ID "), ["id"]);
        assert_eq!(names("varchar"), ["title"]);
        assert_eq!(names("display"), ["title"]);
        assert!(names("zzz").is_empty());
    }

    /// `v-if="isCreateMode && activeTab === 'columns'"` (`TSE:4367`, `:4372`).
    #[test]
    fn preset_buttons_only_in_create_mode() {
        assert_eq!(copy_and_preset_buttons(false), ["structure-copy-fields"]);
        assert_eq!(
            copy_and_preset_buttons(true),
            ["structure-copy-fields", "structure-preset-fields", "structure-configure-presets"]
        );
    }

    #[test]
    fn page_constants_match_vue() {
        assert_eq!(COPY_SOURCE_TABLE_PAGE_SIZE, 100);
        assert_eq!(COPY_SOURCE_TABLE_PAGE_PROBE_SIZE, 102);
        assert_eq!(COPY_SOURCE_TABLE_SEARCH_DEBOUNCE_MS, 250);
    }
}
