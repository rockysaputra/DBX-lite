//! Column and row-number widths, mirrored from `lib/dataGrid/dataGridColumnWidth.ts` (CW),
//! `composables/useDataGridColumnResize.ts` (UR) and the in-memory width cache
//! `lib/dataGrid/dataGridColumnWidthState.ts`.
//!
//! Text widths go through a `measure` seam: `Some(px)` is a measured width (in GPUI,
//! [`measure_text`]; in Vue, a canvas `measureText` rounded up), `None` falls back to Vue's
//! estimate (`chars * charWidth`, code points above U+007E count twice).

use std::collections::{BTreeSet, HashMap, VecDeque};

use gpui_kit::{px, Font, FontWeight, Global, TextRun, Window};
use serde_json::Value;

use super::cell_text::js_text_len;
use super::settings::Density;

/// `DATA_GRID_COL_MIN_WIDTH`
pub const COL_MIN_WIDTH: f32 = 60.;
/// `DATA_GRID_COL_AUTO_FIT_MAX_WIDTH`
pub const COL_AUTO_FIT_MAX_WIDTH: f32 = 1200.;
/// `DATA_GRID_HEADER_MAX_WIDTH`
pub const HEADER_MAX_WIDTH: f32 = 500.;
/// `DATA_GRID_HEADER_INDEX_INDICATOR_WIDTH`: 12 px icon + 4 px gap.
pub const HEADER_INDEX_INDICATOR_WIDTH: f32 = 16.;
/// `DATA_GRID_AUTO_FIT_VALUE_TEXT_LIMIT`
pub const AUTO_FIT_VALUE_TEXT_LIMIT: usize = 160;
/// `DATA_GRID_VALUE_WIDTH_SLACK`
pub const VALUE_WIDTH_SLACK: f32 = 12.;
/// `DATA_GRID_ROW_NUM_WIDTH`: the minimum row-number gutter.
pub const ROW_NUM_WIDTH: f32 = 48.;
/// `DATA_GRID_COLUMN_WIDTH_STATE_LIMIT`
pub const WIDTH_STATE_LIMIT: usize = 128;

/// One `COLUMN_WIDTH_DENSITY_PRESETS` entry (CW:32-68) with the header control width
/// already chosen for `compactColumnHeaderActions`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DensityPreset {
    pub char_width: f32,
    pub header_control: f32,
    pub cell_padding: f32,
    pub value_text_limit: usize,
    pub max_width: f32,
    pub sample_rows: usize,
    /// `valueWidthPercentile` (0-100).
    pub percentile: f32,
    /// `density === "compact" && !includeValues` (CW:121): the name and its controls only.
    /// Not in the brief's field list; Vue needs it and the preset is the only density input.
    pub header_only: bool,
}

pub fn preset(d: &Density, compact_header_actions: bool) -> DensityPreset {
    let (char_width, control, control_compact, value_text_limit, max_width, sample_rows, percentile) = match d {
        Density::Compact => (7., 45., 45., 20, 480., 30, 100.),
        Density::Standard => (8., 83., 59., 40, 360., 50, 90.),
        Density::Comfortable => (8., 83., 59., 120, 600., 50, 95.),
    };
    DensityPreset {
        char_width,
        header_control: if compact_header_actions { control_compact } else { control },
        cell_padding: 24.,
        value_text_limit,
        max_width,
        sample_rows,
        percentile,
        header_only: *d == Density::Compact,
    }
}

/// `Math.round` (halves toward +infinity).
fn js_round(x: f32) -> f32 {
    (x + 0.5).floor()
}

/// `estimateTextWidth(text, 0, charWidth)` (CW:71-77).
pub fn estimate_text_width(text: &str, char_width: f32) -> f32 {
    text.chars().map(|ch| if ch as u32 > 0x7e { char_width * 2. } else { char_width }).sum()
}

/// `percentileValue` (CW:85-97).
pub fn percentile_value(values: &[f32], percentile: f32) -> f32 {
    if values.is_empty() {
        return 0.;
    }
    if percentile >= 100. {
        return values.iter().copied().fold(values[0], f32::max);
    }
    if values.len() == 1 {
        return values[0];
    }
    let mut sorted = values.to_vec();
    sorted.sort_by(f32::total_cmp);
    let index = ((percentile / 100. * sorted.len() as f32).floor() as usize).min(sorted.len() - 1);
    sorted[index]
}

/// `calculateDataGridColumnWidth` (CW:99-137) with the preset's own `maxWidth` and
/// `valueTextLimit`. `values` are the sampled cells ([`sample_rows`]); NULLs are skipped.
/// An empty column name gets the minimum, as `neededColumnWidth` does (UR:76-78); for
/// auto-fit Vue leaves such a column unchanged (UR:188-189).
pub fn column_width<'a>(
    header: &str,
    values: impl Iterator<Item = &'a Value>,
    p: &DensityPreset,
    has_index_icon: bool,
    measure: &dyn Fn(&str) -> Option<f32>,
) -> f32 {
    if header.is_empty() {
        return COL_MIN_WIDTH;
    }
    let header_text = measure(header).unwrap_or_else(|| estimate_text_width(header, p.char_width));
    let index_icon = if has_index_icon { HEADER_INDEX_INDICATOR_WIDTH } else { 0. };
    let header_width = HEADER_MAX_WIDTH.min(header_text + p.header_control + index_icon);
    if p.header_only {
        return COL_MIN_WIDTH.max(js_round(header_width));
    }
    let value_widths: Vec<f32> = values
        .take(p.sample_rows)
        .filter_map(|value| js_text_len(value, p.value_text_limit))
        .map(|len| len as f32 * p.char_width + p.cell_padding + VALUE_WIDTH_SLACK)
        .collect();
    let value_width = percentile_value(&value_widths, p.percentile);
    let content = header_width.max(p.max_width.min(value_width));
    COL_MIN_WIDTH.max(js_round(content))
}

/// `autoFitColumn` (UR:187-205): values always count, up to 160 chars and 1200 px.
pub fn auto_fit_width<'a>(
    header: &str,
    values: impl Iterator<Item = &'a Value>,
    p: &DensityPreset,
    has_index_icon: bool,
    measure: &dyn Fn(&str) -> Option<f32>,
) -> f32 {
    let fit = DensityPreset {
        max_width: COL_AUTO_FIT_MAX_WIDTH,
        value_text_limit: AUTO_FIT_VALUE_TEXT_LIMIT,
        header_only: false,
        ..*p
    };
    column_width(header, values, &fit, has_index_icon, measure)
}

/// `resizeDataGridColumnWidth` (UR:29-31).
pub fn resize_width(start: f32, dx: f32) -> f32 {
    COL_MIN_WIDTH.max(start + dx)
}

/// `sampleDataGridColumnValues` (CW:140-155) as row indexes: every row when they fit,
/// else the first `ceil(n / 2)` and the last `floor(n / 2)`.
pub fn sample_rows(row_count: usize, sample: usize) -> impl Iterator<Item = usize> {
    let limit = sample.max(1);
    let (head, tail) = if row_count <= limit { (row_count, 0) } else { (limit.div_ceil(2), limit / 2) };
    (0..head).chain(row_count - tail..row_count)
}

/// `dataGridRowNumberColumnWidth` (UR:21-27): the widest row number, measured at weight 400
/// (`DG:3081-3089`), or `digits * max(8, ceil(fontSize * 0.65))`, plus 16 px; at least 48.
pub fn row_number_width(max_row_number: usize, font_size: f32, measure: &dyn Fn(&str) -> Option<f32>) -> f32 {
    let text = max_row_number.max(1).to_string();
    let content = match measure(&text) {
        Some(width) if width.is_finite() && width > 0. => width,
        _ => text.len() as f32 * 8f32.max((font_size * 0.65).ceil()),
    };
    ROW_NUM_WIDTH.max(content.ceil() + 16.)
}

/// `resolveDataGridMaxRowNumber` (UR:12-18). `page` is 1-based.
pub fn max_row_number(infinite: bool, all_loaded: bool, page: usize, page_size: usize, rows: usize) -> usize {
    if infinite || all_loaded {
        return rows.max(1);
    }
    (page.saturating_sub(1) * page_size.max(1) + rows.max(1)).max(1)
}

/// The width of `text` set in `font` at `size`, rounded up like Vue's
/// `Math.ceil(ctx.measureText(text).width)` (`DG:2216-2224`). For the header name pass
/// `FontWeight::SEMIBOLD` (600); for row numbers the regular weight (400).
pub fn measure_text(window: &Window, text: &str, font: Font, size: f32) -> Option<f32> {
    if text.is_empty() {
        return Some(0.);
    }
    let run = TextRun {
        len: text.len(),
        font,
        color: Default::default(),
        background_color: None,
        underline: None,
        strikethrough: None,
    };
    let layout = window.text_system().layout_line(text, px(size), &[run], None);
    let width = f32::from(layout.width);
    width.is_finite().then(|| width.ceil())
}

/// `font` at weight 600, the header name weight (`DG:2221`).
pub fn semibold(mut font: Font) -> Font {
    font.weight = FontWeight::SEMIBOLD;
    font
}

/// `createDataGridColumnStructureSignature`: `JSON.stringify([[column, type ?? ""], ...])`.
pub fn structure_signature(columns: &[String], column_types: &[String]) -> String {
    let pairs: Vec<[&str; 2]> = columns
        .iter()
        .enumerate()
        .map(|(index, column)| [column.as_str(), column_types.get(index).map_or("", String::as_str)])
        .collect();
    serde_json::to_string(&pairs).unwrap_or_default()
}

/// `createDataGridColumnMeasurementSignature(density, compact, [fontSize, fontFamily])`.
/// Vue's key also carries two font-ready ticks; GPUI fonts are loaded before the first frame.
pub fn measurement_signature(
    density: Density,
    compact_header_actions: bool,
    font_size: f32,
    font_family: &str,
) -> String {
    serde_json::to_string(&(density.as_str(), compact_header_actions, (font_size, font_family))).unwrap_or_default()
}

/// One `DataGridColumnWidthState`.
#[derive(Clone, Debug, Default, PartialEq)]
struct WidthState {
    structure: String,
    measurement: String,
    widths: HashMap<usize, f32>,
    user_sized: BTreeSet<usize>,
}

/// What [`WidthStateCache::load`] returns for the visible columns.
#[derive(Clone, Debug, PartialEq)]
pub struct WidthSnapshot {
    /// Per visible column, the cached width of its result column.
    pub widths: Vec<Option<f32>>,
    pub user_sized: BTreeSet<usize>,
}

/// The in-memory column-width cache (`dataGridColumnWidthState.ts`): at most
/// [`WIDTH_STATE_LIMIT`] states, least recently used first out, keyed by the trimmed
/// column-width cache key. Nothing is persisted.
#[derive(Debug, Default)]
pub struct WidthStateCache {
    states: HashMap<String, WidthState>,
    /// Keys from least to most recently used.
    order: VecDeque<String>,
}

impl Global for WidthStateCache {}

impl WidthStateCache {
    pub fn len(&self) -> usize {
        self.states.len()
    }

    pub fn is_empty(&self) -> bool {
        self.states.is_empty()
    }

    pub fn contains(&self, cache_key: &str) -> bool {
        self.states.contains_key(cache_key.trim())
    }

    fn touch(&mut self, key: &str) {
        self.order.retain(|k| k != key);
        self.order.push_back(key.to_string());
    }

    /// `loadDataGridColumnWidthState`: a state whose signatures differ is dropped.
    pub fn load(
        &mut self,
        cache_key: &str,
        structure: &str,
        measurement: &str,
        columns: &[usize],
    ) -> Option<WidthSnapshot> {
        let key = cache_key.trim();
        if key.is_empty() {
            return None;
        }
        let state = self.states.get(key)?;
        if state.structure != structure || state.measurement != measurement {
            self.remove(key);
            return None;
        }
        let snapshot = WidthSnapshot {
            widths: columns.iter().map(|column| state.widths.get(column).copied()).collect(),
            user_sized: state.user_sized.clone(),
        };
        self.touch(key);
        Some(snapshot)
    }

    /// `saveDataGridColumnWidthState`: merges into a state with the same signatures,
    /// replaces any other, then evicts down to the limit.
    pub fn save(
        &mut self,
        cache_key: &str,
        structure: &str,
        measurement: &str,
        columns: &[usize],
        widths: &[f32],
        user_sized: &BTreeSet<usize>,
    ) {
        let key = cache_key.trim();
        if key.is_empty() || columns.len() != widths.len() {
            return;
        }
        let mut state = match self.states.remove(key) {
            Some(existing) if existing.structure == structure && existing.measurement == measurement => existing,
            _ => WidthState {
                structure: structure.to_string(),
                measurement: measurement.to_string(),
                ..WidthState::default()
            },
        };
        for (column, width) in columns.iter().zip(widths) {
            if width.is_finite() {
                state.widths.insert(*column, *width);
            }
            if user_sized.contains(column) {
                state.user_sized.insert(*column);
            } else {
                state.user_sized.remove(column);
            }
        }
        self.states.insert(key.to_string(), state);
        self.touch(key);
        while self.states.len() > WIDTH_STATE_LIMIT {
            let Some(oldest) = self.order.pop_front() else { break };
            self.states.remove(&oldest);
        }
    }

    /// `removeDataGridColumnWidthState`
    pub fn remove(&mut self, cache_key: &str) {
        let key = cache_key.trim();
        self.states.remove(key);
        self.order.retain(|k| k != key);
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    const NO_MEASURE: &dyn Fn(&str) -> Option<f32> = &|_| None;

    #[test]
    fn standard_width_uses_header_and_p90_of_values() {
        let p = preset(&Density::Standard, true);
        // "id": 2 * 8 + 59 = 75 > values.
        assert_eq!(column_width("id", [json!(1), json!(22)].iter(), &p, false, NO_MEASURE), 75.);
        // 30 chars: 30 * 8 + 24 + 12 = 276.
        let long = json!("x".repeat(30));
        assert_eq!(column_width("id", std::iter::once(&long), &p, false, NO_MEASURE), 276.);
        // Capped by valueTextLimit (40) and maxWidth (360).
        let long = json!("x".repeat(80));
        assert_eq!(column_width("id", std::iter::once(&long), &p, false, NO_MEASURE), 356.);
        // Auto-fit: 80 * 8 + 36 = 676.
        assert_eq!(auto_fit_width("id", std::iter::once(&long), &p, false, NO_MEASURE), 676.);
    }

    #[test]
    fn compact_density_ignores_values_unless_auto_fit() {
        let p = preset(&Density::Compact, false);
        let long = json!("x".repeat(80));
        assert_eq!(column_width("id", std::iter::once(&long), &p, false, NO_MEASURE), 60.);
        assert_eq!(column_width("name", std::iter::once(&long), &p, true, NO_MEASURE), 89.);
        assert_eq!(auto_fit_width("id", std::iter::once(&long), &p, false, NO_MEASURE), 596.);
    }

    #[test]
    fn measured_header_and_cjk_estimate() {
        let p = preset(&Density::Standard, false);
        assert_eq!(column_width("名前", std::iter::empty(), &p, false, NO_MEASURE), 115.);
        assert_eq!(column_width("名前", std::iter::empty(), &p, false, &|_| Some(27.)), 110.);
    }

    #[test]
    fn sample_rows_takes_head_and_tail() {
        assert_eq!(sample_rows(5, 50).collect::<Vec<_>>(), [0, 1, 2, 3, 4]);
        assert_eq!(sample_rows(10, 5).collect::<Vec<_>>(), [0, 1, 2, 8, 9]);
        // A sample of 0 reads one row (`Math.max(1, sampleRows)`).
        assert_eq!(sample_rows(10, 0).collect::<Vec<_>>(), [0]);
    }

    #[test]
    fn grow_resize_and_row_numbers() {
        assert_eq!(resize_width(100., -70.), 60.);
        assert_eq!(resize_width(100., 12.5), 112.5);
        assert_eq!(row_number_width(1, 13., NO_MEASURE), 48.);
        assert_eq!(row_number_width(1_234_567, 13., NO_MEASURE), 7. * 9. + 16.);
        assert_eq!(max_row_number(false, false, 3, 100, 100), 300);
        assert_eq!(max_row_number(true, false, 3, 100, 0), 1);
    }

    #[test]
    fn width_cache_keeps_128() {
        let mut cache = WidthStateCache::default();
        let none = BTreeSet::new();
        for i in 0..130 {
            cache.save(&format!("k{i}"), "s", "m", &[0], &[100.], &none);
            if i == 10 {
                // Using k0 makes it recent, so k1 and k2 are evicted first.
                assert!(cache.load("k0", "s", "m", &[0]).is_some());
            }
        }
        assert_eq!(cache.len(), WIDTH_STATE_LIMIT);
        assert!(cache.contains("k0"));
        assert!(!cache.contains("k1") && !cache.contains("k2"));
        assert!(cache.contains("k3") && cache.contains("k129"));
        // A signature change drops the state.
        assert_eq!(cache.load(" k129 ", "s", "other", &[0]), None);
        assert!(!cache.contains("k129"));
        let user: BTreeSet<usize> = [2].into();
        cache.save("t", "s", "m", &[2, 0], &[90., f32::NAN], &user);
        let snapshot = cache.load("t", "s", "m", &[0, 2, 5]).unwrap();
        assert_eq!(snapshot.widths, [None, Some(90.), None]);
        assert_eq!(snapshot.user_sized, user);
    }
}
