//! The Mapping step (`TableImportDialog.vue:1371-1470`): the three stat boxes, the mapping rows beside
//! the preview table, the validation banner and the required-unmapped warning.
//!
//! Owner ruling R6 (P3.3 review I7): this is a plain form, not `FormGrid`. Vue draws one CSS grid per
//! row (`TID:1396-1433`) of bordered `h-7` controls: the source name as a mono label, then, for an
//! existing target, a select of `skipColumn` and the target columns; for a create target, a mono text
//! input and a data-type combobox. Vue's header row (`TID:1386-1391`, `text-[11px]` muted over a
//! `border-b`) is drawn too, and an existing target has two columns, not three (`grid-cols-[1fr_1fr]`).
//!
//! The row controls are entities, made once for each combination of active task, mode, columns and
//! target options ([`MappingKey`]) and kept until that changes; a draw only copies the model's values
//! into them.

use std::rc::Rc;

use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::{h_flex, v_flex, ActiveTheme as _};
use gpui_kit::{
    div, prelude::*, AnyElement, Context, Entity, FontWeight, IntoElement, SharedString, Subscription, Window,
};

use super::dialog::TableImportDialog;
use super::model::{ImportWizard, TargetMode, SKIP_VALUE};
use super::steps::{lucide, preview_card, preview_rows_label, xs};
use crate::i18n::{t, t_args};
use crate::icons::IconName;
use crate::theme::{tailwind, with_opacity, DbxTheme};
use crate::widgets::searchable_select::{SearchableSelect, SearchableSelectEvent, TriggerStyle};
use crate::workspace::metrics::ds;

/// The debug selector prefix of a mapping row: `import-map-{index}`, with `-target` and `-type` on its
/// controls.
pub const IMPORT_MAPPING_GRID_ROW_PREFIX: &str = "import-map-";

/// `h-7`.
const CONTROL_HEIGHT: f32 = 28.;
/// `max-h-[320px]`.
const SCROLL_MAX_HEIGHT: f32 = 320.;
/// `minmax(92px,120px)`.
const TYPE_COLUMN: (f32, f32) = (92., 120.);

/// The options of the existing-target select, in order: `skipColumn`'s value, then the target columns.
pub fn existing_mapping_options(wizard: &ImportWizard) -> Vec<String> {
    wizard.mapping_options()
}

/// The text a create-mode target input shows: `columnMapping[source] ?? source` (`TID:1408`).
pub fn create_target_text(wizard: &ImportWizard, source: &str) -> String {
    wizard.column_mapping.get(source).cloned().unwrap_or_else(|| source.to_string())
}

/// The value of an existing-target select: `columnMapping[source] || SKIP_VALUE` (`TID:1413`).
pub fn existing_target_value(wizard: &ImportWizard, source: &str) -> String {
    wizard
        .column_mapping
        .get(source)
        .filter(|target| !target.is_empty())
        .cloned()
        .unwrap_or_else(|| SKIP_VALUE.to_string())
}

/// `mappedCount` (`TID:1383`): how many source columns have a target.
pub fn mapped_count(wizard: &ImportWizard) -> usize {
    wizard.mapped_columns().len()
}

/// What the rows were built for; a different key rebuilds them.
#[derive(Clone, PartialEq)]
struct MappingKey {
    task: usize,
    mode: TargetMode,
    file: String,
    columns: Vec<String>,
    targets: Vec<String>,
}

struct MappingRow {
    source: String,
    /// Create mode: the target name input.
    target_input: Option<Entity<InputState>>,
    /// Existing mode: the target select.
    target_select: Option<Entity<SearchableSelect>>,
    /// Create mode: the data-type combobox.
    type_select: Option<Entity<SearchableSelect>>,
}

/// The mapping step's row controls.
#[derive(Default)]
pub(super) struct MappingRows {
    key: Option<MappingKey>,
    rows: Vec<MappingRow>,
    /// The options last given to every type select, so a draw with no change sets none (`TID:1406`).
    type_options: Vec<String>,
    /// How many times the type selects were given options (a test counts it).
    pub(super) type_option_sets: usize,
    _subscriptions: Vec<Subscription>,
}

impl MappingRows {
    #[cfg(test)]
    pub(super) fn len(&self) -> usize {
        self.rows.len()
    }

    /// Per row: whether it has a target select, whether it has a type select.
    #[cfg(test)]
    pub(super) fn shape_for_test(&self) -> Vec<(bool, bool)> {
        self.rows.iter().map(|row| (row.target_select.is_some(), row.type_select.is_some())).collect()
    }

    #[cfg(test)]
    pub(super) fn first_type_select_for_test(&self) -> Option<Entity<SearchableSelect>> {
        self.rows.iter().find_map(|row| row.type_select.clone())
    }
}

fn row_select(
    id: String,
    searchable: bool,
    window: &mut Window,
    cx: &mut Context<TableImportDialog>,
) -> Entity<SearchableSelect> {
    let search_placeholder = if searchable { t(cx, "tableImport.targetDataType") } else { SharedString::default() };
    // Vue's type popover has no empty text (`TID:1590-1606`); only the target select keeps it.
    let empty = if searchable { SharedString::default() } else { t(cx, "tableImport.noTables") };
    let loading = t(cx, "common.loading");
    let placeholder = if searchable { t(cx, "tableImport.targetDataType") } else { SharedString::default() };
    cx.new(|cx| {
        let mut select = SearchableSelect::new(id, placeholder, search_placeholder, empty, loading, window, cx);
        select.set_searchable(searchable);
        select.set_outline(true);
        select.set_trigger_style(Some(TriggerStyle {
            height: CONTROL_HEIGHT,
            width: 0.,
            padding_x: 8.,
            text_size: 12.,
            radius: 6.,
            mono: true,
        }));
        select
    })
}

impl TableImportDialog {
    fn mapping_key(&self) -> Option<MappingKey> {
        let preview = self.wizard.preview.as_ref()?;
        Some(MappingKey {
            task: self.wizard.active_task_index,
            mode: self.wizard.target_mode,
            file: preview.file_path.clone(),
            columns: preview.columns.clone(),
            targets: if self.wizard.target_mode == TargetMode::Existing {
                existing_mapping_options(&self.wizard)
            } else {
                Vec::new()
            },
        })
    }

    /// Builds the row controls when the key changed (a new preview, mode, batch chip or target).
    fn ensure_mapping_rows(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let key = self.mapping_key();
        if self.mapping.key == key {
            return;
        }
        self.mapping = MappingRows::default();
        let Some(key) = key else { return };
        let create = key.mode == TargetMode::Create;
        let mut subscriptions = Vec::new();
        let mut rows = Vec::with_capacity(key.columns.len());
        for (index, source) in key.columns.iter().enumerate() {
            let mut row =
                MappingRow { source: source.clone(), target_input: None, target_select: None, type_select: None };
            if create {
                let input = cx.new(|cx| InputState::new(window, cx));
                let column = source.clone();
                subscriptions.push(cx.subscribe(&input, move |this, input, event: &InputEvent, cx| {
                    if matches!(event, InputEvent::Change) {
                        let text = input.read(cx).value().to_string();
                        if create_target_text(&this.wizard, &column) != text {
                            this.wizard.update_mapping(&column, &text);
                            cx.notify();
                        }
                    }
                }));
                row.target_input = Some(input);
                let select = row_select(format!("{IMPORT_MAPPING_GRID_ROW_PREFIX}{index}-type"), true, window, cx);
                select.update(cx, |select, _| {
                    select.set_allow_custom(
                        Rc::new(|value| value.trim().to_string()),
                        Rc::new(|value| value.to_string()),
                    );
                    // `@input` (`TID:1433`): each keystroke is the value, not only Enter or a click.
                    select.set_commit_typed(true);
                });
                let column = source.clone();
                subscriptions.push(cx.subscribe(&select, move |this, _, event: &SearchableSelectEvent, cx| {
                    if let SearchableSelectEvent::Selected(value) = event {
                        this.wizard.update_data_type(&column, value);
                        cx.notify();
                    }
                }));
                row.type_select = Some(select);
            } else {
                let select = row_select(format!("{IMPORT_MAPPING_GRID_ROW_PREFIX}{index}-target"), false, window, cx);
                let skip = t(cx, "tableImport.skipColumn").to_string();
                select.update(cx, |select, cx| {
                    select.set_options(key.targets.clone(), cx);
                    select.set_display_name(
                        Rc::new(move |value| if value == SKIP_VALUE { skip.clone() } else { value.to_string() }),
                        cx,
                    );
                });
                let column = source.clone();
                subscriptions.push(cx.subscribe(&select, move |this, _, event: &SearchableSelectEvent, cx| {
                    if let SearchableSelectEvent::Selected(value) = event {
                        this.wizard.update_mapping(&column, value);
                        cx.notify();
                    }
                }));
                row.target_select = Some(select);
            }
            rows.push(row);
        }
        self.mapping = MappingRows { key: Some(key), rows, _subscriptions: subscriptions, ..Default::default() };
    }

    /// Copies the model's values into the row controls.
    fn sync_mapping_rows(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // Vue renders one popover for the 200+ column case (`TID:1406`): the options go to the selects
        // only when they changed, not on every frame.
        let options = self.wizard.data_type_options();
        let options_changed = self.mapping.type_options != options;
        if options_changed {
            self.mapping.type_options = options.clone();
            self.mapping.type_option_sets += 1;
        }
        for index in 0..self.mapping.rows.len() {
            let source = self.mapping.rows[index].source.clone();
            if let Some(input) = self.mapping.rows[index].target_input.clone() {
                let text = create_target_text(&self.wizard, &source);
                input.update(cx, |input, cx| {
                    if input.value().as_ref() != text.as_str() {
                        input.set_value(text, window, cx);
                    }
                });
            }
            if let Some(select) = self.mapping.rows[index].target_select.clone() {
                let value = existing_target_value(&self.wizard, &source);
                select.update(cx, |select, cx| select.set_value(value, cx));
            }
            if let Some(select) = self.mapping.rows[index].type_select.clone() {
                let value = self.wizard.column_data_types.get(&source).cloned().unwrap_or_default();
                let options = options_changed.then(|| options.clone());
                select.update(cx, |select, cx| {
                    if let Some(options) = options {
                        select.set_options(options, cx);
                    }
                    select.set_value(value, cx);
                });
            }
        }
    }

    /// `wizardStep === 'mapping'` (`TID:1371-1470`).
    pub(super) fn render_mapping_step(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let theme = DbxTheme::get(cx);
        let Some(preview) = self.wizard.preview.clone() else { return div().into_any_element() };
        self.ensure_mapping_rows(window, cx);
        self.sync_mapping_rows(window, cx);
        let create = self.wizard.target_mode == TargetMode::Create;

        let stat = |label: SharedString, value: SharedString, truncate: bool| {
            let value = div().font_weight(FontWeight::MEDIUM).when(truncate, |value| value.truncate()).child(value);
            xs(v_flex())
                .min_w_0()
                .px(ds(12.))
                .py(ds(8.))
                .rounded(theme.radius_md)
                .border_1()
                .border_color(theme.border)
                .child(div().text_color(theme.muted_foreground).child(label))
                .child(value)
        };
        let mapped = format!("{} / {}", mapped_count(&self.wizard), preview.columns.len());
        let stats = div()
            .grid()
            .grid_cols(3)
            .gap(ds(8.))
            .child(stat(t(cx, "tableImport.file"), preview.file_name.clone().into(), true))
            .child(stat(t(cx, "tableImport.rows"), preview_rows_label(cx, Some(&preview)).into(), false))
            .child(stat(t(cx, "tableImport.mapped"), mapped.into(), false));

        let mono = cx.theme().mono_font_family.clone();
        let mapping_card = self.render_mapping_card(create, &theme, cx);
        let preview_card = preview_card(t(cx, "tableImport.preview"), &preview, &self.preview_scroll, mono, &theme);
        // `grid-cols-[minmax(360px,460px)_1fr]` / `grid-cols-[minmax(240px,300px)_1fr]`.
        let (min, max) = if create { (360., 460.) } else { (240., 300.) };
        let body = h_flex()
            .items_start()
            .gap(ds(12.))
            .child(div().w(ds(max)).min_w(ds(min)).flex_shrink(1.).child(mapping_card))
            .child(div().flex_1().min_w_0().child(preview_card));

        let validation = self.wizard.mapping_validation();
        let required = self.wizard.required_unmapped();
        let banner: Option<AnyElement> = if !validation.errors.is_empty() {
            Some(
                xs(div())
                    .debug_selector(|| "table-import-validation".into())
                    .px(ds(12.))
                    .py(ds(8.))
                    .rounded(theme.radius_md)
                    .border_1()
                    .border_color(with_opacity(theme.destructive, 0.3))
                    .bg(with_opacity(theme.destructive, 0.1))
                    .text_color(theme.destructive)
                    .child(validation.errors.join("; "))
                    .into_any_element(),
            )
        } else if !required.is_empty() {
            let (bg, text) = if theme.dark {
                (with_opacity(tailwind("amber-950"), 0.2), tailwind("amber-300"))
            } else {
                (tailwind("amber-50"), tailwind("amber-800"))
            };
            Some(
                xs(h_flex())
                    .debug_selector(|| "table-import-required-unmapped".into())
                    .items_start()
                    .gap(ds(8.))
                    .px(ds(12.))
                    .py(ds(8.))
                    .rounded(theme.radius_md)
                    .border_1()
                    .border_color(tailwind("amber-300"))
                    .bg(bg)
                    .text_color(text)
                    .child(lucide(IconName::TriangleAlert, 14., text).mt(ds(2.)))
                    .child(div().child(t_args(
                        cx,
                        "tableImport.requiredUnmapped",
                        &[("columns", &required.join(", "))],
                    )))
                    .into_any_element(),
            )
        } else {
            None
        };
        v_flex().gap(ds(12.)).child(stats).child(body).children(banner).into_any_element()
    }

    /// The bordered mapping card: title, header row and one row per source column.
    fn render_mapping_card(&mut self, create: bool, theme: &DbxTheme, cx: &mut Context<Self>) -> AnyElement {
        let mono = cx.theme().mono_font_family.clone();
        let cells = |first: AnyElement, second: AnyElement, third: Option<AnyElement>| {
            let row = h_flex()
                .items_center()
                .gap(ds(8.))
                .child(div().flex_1().min_w_0().child(first))
                .child(div().flex_1().min_w_0().child(second));
            match third {
                Some(third) => {
                    row.child(div().w(ds(TYPE_COLUMN.1)).min_w(ds(TYPE_COLUMN.0)).flex_shrink(1.).child(third))
                }
                None => row,
            }
        };
        let header_text = |text: SharedString| div().truncate().child(text).into_any_element();
        let header = cells(
            header_text(t(cx, "tableImport.sourceColumn")),
            header_text(t(cx, "tableImport.targetColumn")),
            create.then(|| header_text(t(cx, "tableImport.targetDataType"))),
        )
        .px(ds(4.))
        .pb(ds(4.))
        .border_b_1()
        .border_color(theme.border)
        .text_size(ds(11.))
        .line_height(ds(16.))
        .font_weight(FontWeight::MEDIUM)
        .text_color(theme.muted_foreground);

        let control = |input: &Entity<InputState>| {
            Input::new(input)
                .h(ds(CONTROL_HEIGHT))
                .px(ds(8.))
                .text_size(ds(12.))
                .font_family(mono.clone())
                .rounded(theme.radius_md)
                .into_any_element()
        };
        let rows: Vec<AnyElement> = self
            .mapping
            .rows
            .iter()
            .enumerate()
            .map(|(index, row)| {
                let source = div()
                    .truncate()
                    .font_family(mono.clone())
                    .text_size(ds(12.))
                    .line_height(ds(16.))
                    .child(SharedString::from(row.source.clone()))
                    .into_any_element();
                let target: AnyElement = match (&row.target_input, &row.target_select) {
                    (Some(input), _) => control(input),
                    (None, Some(select)) => select.clone().into_any_element(),
                    (None, None) => div().into_any_element(),
                };
                let kind = row.type_select.clone().map(IntoElement::into_any_element);
                let id = format!("{IMPORT_MAPPING_GRID_ROW_PREFIX}{index}");
                cells(source, target, kind).py(ds(4.)).debug_selector(move || id.clone()).into_any_element()
            })
            .collect();
        v_flex()
            .rounded(theme.radius_md)
            .border_1()
            .border_color(theme.border)
            .child(
                xs(div())
                    .px(ds(12.))
                    .py(ds(8.))
                    .border_b_1()
                    .border_color(theme.border)
                    .font_weight(FontWeight::MEDIUM)
                    .child(t(cx, "tableImport.mapping")),
            )
            .child(
                v_flex()
                    .id("table-import-mapping-scroll")
                    .debug_selector(|| "table-import-mapping-scroll".into())
                    .max_h(ds(SCROLL_MAX_HEIGHT))
                    .overflow_y_scroll()
                    .p(ds(8.))
                    .child(header)
                    .children(rows),
            )
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use dbx_app::table_import::TableImportPreview;

    use super::super::model::TableImportPrefill;
    use super::*;

    fn wizard(columns: &[&str], targets: &[(&str, bool)], mode: TargetMode) -> ImportWizard {
        let prefill =
            TableImportPrefill { connection_id: "c1".into(), database: "main".into(), schema: None, table: None };
        let mut wizard = ImportWizard::new(prefill, None);
        wizard.target_mode = mode;
        wizard.target_columns = targets
            .iter()
            .map(|(name, required)| {
                serde_json::from_value(serde_json::json!({
                    "name": name, "data_type": "TEXT", "is_nullable": !*required, "column_default": null,
                    "is_primary_key": false, "extra": null, "comment": null,
                    "numeric_precision": null, "numeric_scale": null, "character_maximum_length": null
                }))
                .unwrap()
            })
            .collect();
        wizard.preview = Some(preview(columns));
        wizard
    }

    fn preview(columns: &[&str]) -> TableImportPreview {
        TableImportPreview {
            file_name: "a.csv".into(),
            file_path: "/tmp/a.csv".into(),
            source_ref: None,
            file_type: "csv".into(),
            size_bytes: 1,
            columns: columns.iter().map(|column| column.to_string()).collect(),
            rows: Vec::new(),
            total_rows: 0,
            total_rows_exact: true,
            source_fingerprint: "fp".into(),
            effective_encoding: None,
            sheets: Vec::new(),
        }
    }

    #[test]
    fn existing_mapping_select_lists_skip_then_columns() {
        let wizard = wizard(&["id"], &[("id", false), ("name", false)], TargetMode::Existing);
        assert_eq!(existing_mapping_options(&wizard), vec![SKIP_VALUE, "id", "name"]);
        // An unmapped column shows the skip value (`columnMapping[c] || SKIP_VALUE`).
        assert_eq!(existing_target_value(&wizard, "id"), SKIP_VALUE);
    }

    #[test]
    fn choosing_skip_unmaps_the_column() {
        let mut wizard = wizard(&["id", "name"], &[("id", false), ("name", false)], TargetMode::Existing);
        wizard.update_mapping("id", "id");
        wizard.update_mapping("name", "name");
        assert_eq!(mapped_count(&wizard), 2);
        wizard.update_mapping("id", SKIP_VALUE);
        assert_eq!(mapped_count(&wizard), 1);
        assert_eq!(existing_target_value(&wizard, "id"), SKIP_VALUE);
        assert_eq!(wizard.column_mapping.get("id").map(String::as_str), Some(""));
    }

    #[test]
    fn create_mapping_defaults_target_to_source_and_blank_skips() {
        let mut wizard = wizard(&["a", "b"], &[], TargetMode::Create);
        // Nothing mapped yet: the input shows the source name (`columnMapping[c] ?? c`).
        assert_eq!(create_target_text(&wizard, "a"), "a");
        wizard.update_mapping("a", "a");
        wizard.update_mapping("b", "");
        assert_eq!(create_target_text(&wizard, "b"), "", "a blank is kept, not replaced by the source");
        let mapped = wizard.mapped_columns();
        assert_eq!(mapped.len(), 1, "a blank target skips the column");
        assert_eq!(mapped[0].source_column, "a");
    }

    #[test]
    fn type_cell_allows_custom_text() {
        let mut wizard = wizard(&["a"], &[], TargetMode::Create);
        wizard.update_mapping("a", "a");
        wizard.update_data_type("a", "VARCHAR(7)");
        assert_eq!(wizard.mapped_columns()[0].target_data_type.as_deref(), Some("VARCHAR(7)"));
        assert!(
            wizard.data_type_options().iter().any(|option| option == "VARCHAR(7)"),
            "the value in use joins the options"
        );
    }

    #[test]
    fn duplicate_target_shows_validation_and_blocks_next() {
        let mut wizard = wizard(&["a", "b"], &[], TargetMode::Create);
        wizard.update_mapping("a", "x");
        wizard.update_mapping("b", "X");
        let validation = wizard.mapping_validation();
        assert!(!validation.valid);
        assert!(!validation.errors.is_empty());
        wizard.step = super::super::model::WizardStep::Mapping;
        assert!(!wizard.can_go_next(), "Next is disabled");
    }

    #[test]
    fn required_unmapped_warning_lists_names() {
        let mut wizard = wizard(&["id"], &[("id", false), ("name", true), ("email", true)], TargetMode::Existing);
        wizard.loaded_target_table_name = "t".into();
        wizard.selected_existing_table = "t".into();
        wizard.update_mapping("id", "id");
        assert!(wizard.mapping_validation().errors.is_empty());
        assert_eq!(wizard.required_unmapped(), vec!["name".to_string(), "email".to_string()]);
    }
}

#[cfg(test)]
impl TableImportDialog {
    /// Builds the row controls the way a draw does (the tests do not draw the dialog).
    pub(super) fn ensure_mapping_rows_for_test(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.ensure_mapping_rows(window, cx);
    }

    /// One draw's worth of syncing, without the rest of the render.
    pub(super) fn sync_mapping_rows_for_test(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.ensure_mapping_rows(window, cx);
        self.sync_mapping_rows(window, cx);
    }
}
