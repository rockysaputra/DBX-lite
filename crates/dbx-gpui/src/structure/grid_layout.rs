//! Structure grid column widths and density metrics (`TableStructureEditor.vue:519-700`): the three
//! densities, their size tables, the width normalizers and the width persistence of the Columns and
//! Indexes grids (P3.3 Task 8, Step 5).

use serde_json::Value;

use crate::query::rules::js_number;
use crate::widgets::form_grid::model::{FormGridMetrics, WidthPersistence};

/// `StructureEditorDensity` (`structureDensityValues`, `TSE:519`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum StructureDensity {
    #[default]
    Compact,
    Standard,
    Comfortable,
}

impl StructureDensity {
    pub const ALL: [StructureDensity; 3] =
        [StructureDensity::Compact, StructureDensity::Standard, StructureDensity::Comfortable];

    /// `isStructureEditorDensity` (`TSE:604-606`): the exact value, else `None`.
    pub fn parse(v: &str) -> Option<Self> {
        match v {
            "compact" => Some(StructureDensity::Compact),
            "standard" => Some(StructureDensity::Standard),
            "comfortable" => Some(StructureDensity::Comfortable),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            StructureDensity::Compact => "compact",
            StructureDensity::Standard => "standard",
            StructureDensity::Comfortable => "comfortable",
        }
    }
}

/// One row of `structureDensityMetrics` (`TSE:527-602`), design px (`line_height` is a multiple).
#[derive(Clone, Debug, PartialEq)]
pub struct StructureDensityMetrics {
    pub columns: [f32; 12],
    pub indexes: [f32; 9],
    pub min_column_width: f32,
    pub min_length_column_width: f32,
    pub min_index_column_width: f32,
    pub action_button_width: f32,
    pub font_size: f32,
    pub shell_padding: f32,
    pub cell_padding_x: f32,
    pub cell_padding_y: f32,
    pub header_padding_y: f32,
    pub control_height: f32,
    pub control_padding_x: f32,
    pub icon_size: f32,
    pub checkbox_size: f32,
    pub line_height: f32,
}

static COMPACT: StructureDensityMetrics = StructureDensityMetrics {
    columns: [28., 168., 136., 82., 60., 52., 108., 220., 80., 120., 144., 108.],
    indexes: [120., 180., 60., 88., 124., 144., 120., 84., 70.],
    min_column_width: 24.,
    min_length_column_width: 140.,
    min_index_column_width: 48.,
    action_button_width: 24.,
    font_size: 11.,
    shell_padding: 10.,
    cell_padding_x: 6.,
    cell_padding_y: 4.,
    header_padding_y: 5.,
    control_height: 24.,
    control_padding_x: 8.,
    icon_size: 14.,
    checkbox_size: 13.,
    line_height: 1.35,
};

static STANDARD: StructureDensityMetrics = StructureDensityMetrics {
    columns: [32., 200., 160., 104., 72., 64., 128., 260., 90., 140., 160., 136.],
    indexes: [148., 224., 72., 108., 148., 180., 148., 100., 84.],
    min_column_width: 28.,
    min_length_column_width: 156.,
    min_index_column_width: 60.,
    action_button_width: 28.,
    font_size: 12.,
    shell_padding: 12.,
    cell_padding_x: 8.,
    cell_padding_y: 5.,
    header_padding_y: 7.,
    control_height: 28.,
    control_padding_x: 10.,
    icon_size: 15.,
    checkbox_size: 14.,
    line_height: 1.4,
};

static COMFORTABLE: StructureDensityMetrics = StructureDensityMetrics {
    columns: [36., 232., 188., 116., 84., 76., 152., 300., 100., 160., 188., 148.],
    indexes: [176., 260., 84., 124., 176., 216., 176., 116., 104.],
    min_column_width: 32.,
    min_length_column_width: 176.,
    min_index_column_width: 64.,
    action_button_width: 32.,
    font_size: 13.,
    shell_padding: 16.,
    cell_padding_x: 10.,
    cell_padding_y: 7.,
    header_padding_y: 9.,
    control_height: 32.,
    control_padding_x: 12.,
    icon_size: 16.,
    checkbox_size: 16.,
    line_height: 1.5,
};

/// `metricsForDensity` (`TSE:547-602`).
pub fn structure_density_metrics(d: StructureDensity) -> &'static StructureDensityMetrics {
    match d {
        StructureDensity::Compact => &COMPACT,
        StructureDensity::Standard => &STANDARD,
        StructureDensity::Comfortable => &COMFORTABLE,
    }
}

pub const STRUCTURE_COLUMN_WIDTHS_KEY: &str = "dbx-structure-editor-column-widths";
pub const STRUCTURE_INDEX_COLUMN_WIDTHS_KEY: &str = "dbx-structure-editor-index-column-widths";
pub const STRUCTURE_SQL_PREVIEW_COLLAPSED_KEY: &str = "dbx-structure-editor-sql-preview-collapsed";
/// `STRUCTURE_COLUMN_WIDTH_COUNT` / `STRUCTURE_INDEX_COLUMN_WIDTH_COUNT`.
pub const STRUCTURE_COLUMN_WIDTH_COUNT: usize = 12;
pub const STRUCTURE_INDEX_COLUMN_WIDTH_COUNT: usize = 9;
pub const PERSISTED_STRUCTURE_INDEX_COLUMN_WIDTHS: [usize; 3] = [0, 1, 6];

/// The density a stored width row names; an unknown name reads as the default (compact).
fn metrics_named(density: &str) -> &'static StructureDensityMetrics {
    structure_density_metrics(StructureDensity::parse(density).unwrap_or_default())
}

/// `value.map((item) => Number(item))`, `None` when one is not finite.
fn finite_numbers(value: &Value) -> Option<Vec<f32>> {
    let list = value.as_array()?;
    list.iter().map(|item| js_number(item).filter(|n| n.is_finite()).map(|n| n as f32)).collect()
}

/// `normalizeStructureColumnWidths` (`TSE:611-621`): 12 finite numbers (an 11-wide legacy list gets
/// the density's collation width inserted at index 9), each at least `minColumnWidth`.
pub fn normalize_structure_column_widths(v: &Value, density: &str) -> Option<Vec<f32>> {
    let mut widths = finite_numbers(v)?;
    let metrics = metrics_named(density);
    if widths.len() == STRUCTURE_COLUMN_WIDTH_COUNT - 1 {
        widths.insert(9, metrics.columns[9]);
    }
    if widths.len() != STRUCTURE_COLUMN_WIDTH_COUNT {
        return None;
    }
    Some(widths.into_iter().map(|width| width.max(metrics.min_column_width)).collect())
}

/// `normalizeStructureIndexColumnWidths` (`TSE:623-629`): 9 finite numbers, each at least
/// `minIndexColumnWidth`.
pub fn normalize_structure_index_column_widths(v: &Value, density: &str) -> Option<Vec<f32>> {
    if v.as_array().is_none_or(|list| list.len() != STRUCTURE_INDEX_COLUMN_WIDTH_COUNT) {
        return None;
    }
    let min = metrics_named(density).min_index_column_width;
    Some(finite_numbers(v)?.into_iter().map(|width| width.max(min)).collect())
}

/// The Columns grid widths (`loadStructureColumnWidths` / `saveStructureColumnWidths`): all 12 stored.
pub fn structure_column_persistence(d: StructureDensity) -> WidthPersistence {
    WidthPersistence {
        storage_key: STRUCTURE_COLUMN_WIDTHS_KEY,
        density: d.as_str(),
        persisted: None,
        normalize: normalize_structure_column_widths,
        fallback: &structure_density_metrics(d).columns,
    }
}

/// The Indexes grid widths: only columns 0, 1 and 6 are read and written
/// (`PERSISTED_STRUCTURE_INDEX_COLUMN_WIDTHS`, `TSE:645-680`).
pub fn structure_index_persistence(d: StructureDensity) -> WidthPersistence {
    WidthPersistence {
        storage_key: STRUCTURE_INDEX_COLUMN_WIDTHS_KEY,
        density: d.as_str(),
        persisted: Some(&PERSISTED_STRUCTURE_INDEX_COLUMN_WIDTHS),
        normalize: normalize_structure_index_column_widths,
        fallback: &structure_density_metrics(d).indexes,
    }
}

/// `structureDensityStyle` (`TSE:700-713`): the CSS variables the grid sizes come from.
impl From<&StructureDensityMetrics> for FormGridMetrics {
    fn from(m: &StructureDensityMetrics) -> Self {
        FormGridMetrics {
            font_size: m.font_size,
            cell_px: m.cell_padding_x,
            cell_py: m.cell_padding_y,
            header_py: m.header_padding_y,
            control_height: m.control_height,
            control_px: m.control_padding_x,
            icon_size: m.icon_size,
            checkbox_size: m.checkbox_size,
            line_height: m.line_height,
        }
    }
}

#[cfg(test)]
mod tests {
    use serde_json::{json, Value};

    use super::*;
    use crate::widgets::form_grid::model::{load_widths, save_widths_payload};

    fn fixture() -> Value {
        serde_json::from_str(include_str!("../../tests/fixtures/structure-parity.json")).expect("fixture")
    }

    fn floats(value: &Value) -> Option<Vec<f32>> {
        value.as_array().map(|list| list.iter().map(|n| n.as_f64().expect("number") as f32).collect())
    }

    /// The recorded `normalizeStructureColumnWidths` / `normalizeStructureIndexColumnWidths` cases
    /// (`sfc.widths`: valid, below min, legacy 11-wide padded at index 9, string numbers, wrong
    /// length, NaN and null entries, non-arrays) and the density tables (`sfc.structureDensityMetrics`).
    #[test]
    fn structure_widths_match_vue() {
        let sfc = fixture()["sfc"].clone();
        let cases = sfc["widths"].as_array().expect("widths");
        assert!(cases.len() >= 40, "{} cases", cases.len());
        for case in cases {
            let (name, density, value) = (&case["name"], case["density"].as_str().unwrap(), &case["value"]);
            assert_eq!(
                normalize_structure_column_widths(value, density),
                floats(&case["columns"]),
                "columns {name} {density}"
            );
            assert_eq!(
                normalize_structure_index_column_widths(value, density),
                floats(&case["indexes"]),
                "indexes {name} {density}"
            );
        }
        assert_eq!(sfc["columnWidthCount"], json!(STRUCTURE_COLUMN_WIDTH_COUNT));
        assert_eq!(sfc["indexColumnWidthCount"], json!(STRUCTURE_INDEX_COLUMN_WIDTH_COUNT));
        let densities: Vec<&str> = StructureDensity::ALL.iter().map(|d| d.as_str()).collect();
        assert_eq!(sfc["densities"], json!(densities));
        for d in StructureDensity::ALL {
            let want = &sfc["structureDensityMetrics"][d.as_str()];
            let m = structure_density_metrics(d);
            let got = json!({
                "columns": m.columns, "indexes": m.indexes, "minColumnWidth": m.min_column_width,
                "minLengthColumnWidth": m.min_length_column_width, "minIndexColumnWidth": m.min_index_column_width,
                "actionButtonWidth": m.action_button_width, "fontSize": m.font_size, "shellPadding": m.shell_padding,
                "cellPaddingX": m.cell_padding_x, "cellPaddingY": m.cell_padding_y, "headerPaddingY": m.header_padding_y,
                "controlHeight": m.control_height, "controlPaddingX": m.control_padding_x, "iconSize": m.icon_size,
                "checkboxSize": m.checkbox_size, "lineHeight": m.line_height,
            });
            let as_f32 = |v: &Value| -> Vec<(String, Vec<f32>)> {
                let mut fields: Vec<(String, Vec<f32>)> = v
                    .as_object()
                    .expect("metrics object")
                    .iter()
                    .map(|(key, value)| {
                        let list = match value {
                            Value::Array(items) => items.iter().map(|n| n.as_f64().unwrap() as f32).collect(),
                            n => vec![n.as_f64().unwrap() as f32],
                        };
                        (key.clone(), list)
                    })
                    .collect();
                fields.sort_by(|a, b| a.0.cmp(&b.0));
                fields
            };
            assert_eq!(as_f32(&got), as_f32(want), "metrics {}", d.as_str());
        }
        // The grid sizes come from the same table.
        let grid = FormGridMetrics::from(structure_density_metrics(StructureDensity::Standard));
        assert_eq!((grid.cell_px, grid.cell_py, grid.header_py, grid.control_height), (8., 5., 7., 28.));
        assert_eq!((grid.font_size, grid.line_height, grid.checkbox_size, grid.icon_size), (12., 1.4, 14., 15.));
    }

    /// `loadStructureIndexColumnWidths` / `saveStructureIndexColumnWidths`: only 0, 1 and 6 come from
    /// the row; the rest stay the density defaults, and the other densities are kept on save.
    #[test]
    fn index_widths_persist_only_columns_0_1_6() {
        assert_eq!(fixture()["sfc"]["persistedIndexColumnWidths"], json!(PERSISTED_STRUCTURE_INDEX_COLUMN_WIDTHS));
        let p = structure_index_persistence(StructureDensity::Compact);
        let fallback = COMPACT.indexes;
        let row =
            json!({ "compact": [200, 300, 99, 99, 99, 99, 250, 99, 99], "standard": [1, 2, 3, 4, 5, 6, 7, 8, 9] });
        assert_eq!(load_widths(&row, &p, p.fallback), vec![200., 300., 60., 88., 124., 144., 250., 84., 70.]);
        let widths = [210., 310., 70., 70., 70., 70., 260., 70., 70.];
        let saved = save_widths_payload(&row, &p, &widths, &fallback).unwrap();
        assert_eq!(saved["compact"], json!([210, 310, 60, 88, 124, 144, 260, 84, 70]));
        assert_eq!(saved["standard"], row["standard"], "other densities are kept");
        // Below the min clamps on save (`normalizeStructureIndexColumnWidths` first).
        let saved = save_widths_payload(&Value::Null, &p, &[1.; 9], &fallback).unwrap();
        assert_eq!(saved["compact"], json!([48, 48, 60, 88, 124, 144, 48, 84, 70]));
        // The Columns grid persists all 12, padding a legacy 11-wide row.
        let p = structure_column_persistence(StructureDensity::Standard);
        let legacy = json!({ "standard": [32, 200, 160, 104, 72, 64, 128, 260, 90, 160, 136] });
        assert_eq!(
            load_widths(&legacy, &p, p.fallback),
            vec![32., 200., 160., 104., 72., 64., 128., 260., 90., 140., 160., 136.]
        );
        assert_eq!((p.storage_key, p.density, p.persisted), (STRUCTURE_COLUMN_WIDTHS_KEY, "standard", None));
        assert_eq!(structure_index_persistence(StructureDensity::Comfortable).fallback, &COMFORTABLE.indexes);
    }

    /// `structureDensityValues` / `isStructureEditorDensity`: exact names only.
    #[test]
    fn density_parse_matches_vue_values() {
        for d in StructureDensity::ALL {
            assert_eq!(StructureDensity::parse(d.as_str()), Some(d));
        }
        for bad in ["", "Compact", " standard", "dense", "comfortable "] {
            assert_eq!(StructureDensity::parse(bad), None, "{bad:?}");
        }
        assert_eq!(StructureDensity::default(), StructureDensity::Compact);
        assert_eq!(
            [STRUCTURE_COLUMN_WIDTHS_KEY, STRUCTURE_INDEX_COLUMN_WIDTHS_KEY, STRUCTURE_SQL_PREVIEW_COLLAPSED_KEY],
            [
                "dbx-structure-editor-column-widths",
                "dbx-structure-editor-index-column-widths",
                "dbx-structure-editor-sql-preview-collapsed"
            ]
        );
    }
}
