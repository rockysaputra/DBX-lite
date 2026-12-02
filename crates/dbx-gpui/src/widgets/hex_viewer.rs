//! The hex table of `DataGridCellDetailHexViewer.vue` (HEX:24-38) over a byte buffer, built lazily: a
//! 50 MiB buffer is 3,276,800 rows, and only the rows gpui asks for are formatted (`hex_row`). The row
//! builder is the one `grid::cell_detail::hex_rows` delegates to (R6), so both tabs print alike.
//!
//! Hosts place [`hex_caption`] (the title and the byte count, HEX:18-23) above the table.

use std::cell::Cell;
use std::ops::Range;
use std::rc::Rc;
use std::sync::Arc;

use gpui_kit::component::{h_flex, v_flex, ActiveTheme as _};
use gpui_kit::{
    div, prelude::*, uniform_list, AnyElement, App, Context, FontWeight, IntoElement, Render, UniformListScrollHandle,
    Window,
};

use crate::i18n::{t, t_args};
use crate::theme::{with_opacity, DbxTheme};
use crate::workspace::metrics::ds;

/// `BYTES_PER_ROW` (BHV:7).
pub const BYTES_PER_ROW: usize = 16;

/// `BinaryHexViewRow` (BHV:1-5).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HexRow {
    pub offset: String,
    pub hex: String,
    pub ascii: String,
}

/// The number of rows of `len` bytes.
pub fn hex_row_count(len: usize) -> usize {
    len.div_ceil(BYTES_PER_ROW)
}

/// Row `ix` of `buildBinaryHexViewRows` (BHV:15-27) and nothing else: offset as 8 upper-case hex digits,
/// bytes as `{:02X}` joined by a space, `.` outside 0x20..=0x7e. `None` past the end.
pub fn hex_row(bytes: &[u8], ix: usize) -> Option<HexRow> {
    let start = ix.checked_mul(BYTES_PER_ROW).filter(|start| *start < bytes.len())?;
    let chunk = &bytes[start..bytes.len().min(start + BYTES_PER_ROW)];
    let mut hex = String::with_capacity(chunk.len() * 3);
    let mut ascii = String::with_capacity(chunk.len());
    for (i, &byte) in chunk.iter().enumerate() {
        if i > 0 {
            hex.push(' ');
        }
        hex.push_str(&format!("{byte:02X}"));
        ascii.push(if (0x20..=0x7e).contains(&byte) { byte as char } else { '.' });
    }
    Some(HexRow { offset: format!("{start:08X}"), hex, ascii })
}

/// Design widths of the three columns (`grid-cols-[5.5rem_minmax(24rem,1fr)_8rem]`).
const OFFSET_WIDTH: f32 = 88.;
const HEX_MIN_WIDTH: f32 = 384.;
const ASCII_WIDTH: f32 = 128.;

/// One grid line: the header and every row share it.
fn columns(
    offset: AnyElement,
    hex: AnyElement,
    ascii: AnyElement,
    offset_id: Option<&'static str>,
    ascii_id: Option<&'static str>,
) -> gpui_kit::Div {
    let mut offset_cell = div().w(ds(OFFSET_WIDTH)).flex_shrink_0().child(offset);
    if let Some(id) = offset_id {
        offset_cell = offset_cell.debug_selector(move || id.into());
    }
    let mut ascii_cell = div().w(ds(ASCII_WIDTH)).flex_shrink_0().child(ascii);
    if let Some(id) = ascii_id {
        ascii_cell = ascii_cell.debug_selector(move || id.into());
    }
    h_flex()
        .gap_3()
        .px_2()
        .py_1()
        .child(offset_cell)
        .child(div().min_w(ds(HEX_MIN_WIDTH)).flex_1().child(hex))
        .child(ascii_cell)
}

fn cell(value: impl Into<gpui_kit::SharedString>) -> AnyElement {
    div().whitespace_nowrap().child(value.into()).into_any_element()
}

/// HEX:18-23: the title and "{count} bytes". The 12 px text is the `TabsContent text-xs` the host
/// inherits in Vue (HEX:17), set here so a host with a larger body font draws the same caption.
pub fn hex_caption(byte_count: usize, cx: &App) -> impl IntoElement {
    let theme = DbxTheme::get(cx);
    v_flex()
        .debug_selector(|| "hex-caption".into())
        .mb_2()
        .flex_shrink_0()
        .text_size(ds(12.))
        .line_height(ds(16.))
        .child(div().font_weight(FontWeight::MEDIUM).child(t(cx, "grid.hexViewer")))
        .child(div().text_size(ds(11.)).line_height(ds(16.)).text_color(theme.muted_foreground).child(t_args(
            cx,
            "grid.hexViewerByteCount",
            &[("count", &byte_count.to_string())],
        )))
}

pub struct HexViewer {
    bytes: Arc<[u8]>,
    scroll: UniformListScrollHandle,
    /// Rows built by the last render pass (a test seam: the list asks for the visible rows only).
    built: Rc<Cell<usize>>,
}

impl HexViewer {
    pub fn new(bytes: Arc<[u8]>, _cx: &mut Context<Self>) -> Self {
        HexViewer { bytes, scroll: UniformListScrollHandle::new(), built: Rc::new(Cell::new(0)) }
    }

    pub fn set_bytes(&mut self, bytes: Arc<[u8]>, cx: &mut Context<Self>) {
        self.bytes = bytes;
        self.scroll = UniformListScrollHandle::new();
        cx.notify();
    }

    /// How many rows the last frame formatted.
    pub fn rows_built(&self) -> usize {
        self.built.get()
    }

    pub fn row_count(&self) -> usize {
        hex_row_count(self.bytes.len())
    }

    fn render_rows(&mut self, range: Range<usize>, cx: &App) -> Vec<AnyElement> {
        let theme = DbxTheme::get(cx);
        let (muted, border) = (theme.muted_foreground, with_opacity(theme.border, 0.5));
        let row_count = self.row_count();
        let mut rows = Vec::with_capacity(range.len());
        for ix in range {
            let Some(row) = hex_row(&self.bytes, ix) else { break };
            rows.push(
                columns(
                    div().text_color(muted).child(row.offset).into_any_element(),
                    cell(row.hex),
                    cell(row.ascii),
                    None,
                    None,
                )
                .line_height(ds(16.))
                // `last:border-b-0` (HEX:30): the container's own border closes the table.
                .when(ix + 1 < row_count, |row| row.border_b_1().border_color(border))
                .into_any_element(),
            );
        }
        // Every call of the frame adds up (the list measures row 0 apart from the visible rows).
        self.built.set(self.built.get() + rows.len());
        rows
    }
}

impl Render for HexViewer {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = DbxTheme::get(cx);
        let muted = theme.muted_foreground;
        let len = hex_row_count(self.bytes.len());
        self.built.set(0);
        let header = columns(
            cell(t(cx, "grid.hexViewerOffset")),
            cell(t(cx, "grid.hexViewerHex")),
            cell(t(cx, "grid.hexViewerAscii")),
            Some("hex-viewer-header-offset"),
            Some("hex-viewer-header-ascii"),
        )
        .debug_selector(|| "hex-viewer-header".into())
        .flex_shrink_0()
        .line_height(ds(16.))
        .border_b_1()
        .border_color(theme.border)
        .bg(theme.muted)
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(muted);
        v_flex()
            .id("hex-viewer")
            .debug_selector(|| "hex-viewer".into())
            .size_full()
            .min_h_0()
            .min_w_0()
            .overflow_hidden()
            .rounded(ds(4.))
            .border_1()
            .border_color(theme.border)
            .bg(with_opacity(theme.muted, 0.2))
            .font_family("Menlo")
            .text_size(ds(11.))
            .text_color(theme.foreground)
            .child(header)
            .child(if len == 0 {
                div()
                    .debug_selector(|| "hex-viewer-empty".into())
                    .px_2()
                    .py(ds(24.))
                    .text_center()
                    .text_color(muted)
                    // `font-sans` (HEX:35): the message is not monospace.
                    .font_family(cx.theme().font_family.clone())
                    .child(t(cx, "grid.hexViewerEmpty"))
                    .into_any_element()
            } else {
                // A definite height for the list: the flex item fills what the header leaves.
                div()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .child(
                        uniform_list(
                            "hex-viewer-rows",
                            len,
                            cx.processor(|this, range: Range<usize>, _window, cx| this.render_rows(range, cx)),
                        )
                        .track_scroll(&self.scroll)
                        .size_full(),
                    )
                    .into_any_element()
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rows_are_16_bytes_with_ascii() {
        let bytes: Vec<u8> = b"Hello, world!\x00\x01ABC".to_vec();
        assert_eq!(hex_row_count(bytes.len()), 2);
        let first = hex_row(&bytes, 0).unwrap();
        assert_eq!(first.offset, "00000000");
        assert_eq!(first.hex, "48 65 6C 6C 6F 2C 20 77 6F 72 6C 64 21 00 01 41");
        assert_eq!(first.ascii, "Hello, world!..A");
        let second = hex_row(&bytes, 1).unwrap();
        assert_eq!((second.offset.as_str(), second.hex.as_str(), second.ascii.as_str()), ("00000010", "42 43", "BC"));
        assert_eq!(hex_row(&bytes, 2), None);
    }

    #[test]
    fn row_counts_at_the_boundaries() {
        for (len, rows) in [(0, 0), (1, 1), (15, 1), (16, 1), (17, 2), (300, 19)] {
            assert_eq!(hex_row_count(len), rows, "{len}");
        }
        assert_eq!(hex_row(&[], 0), None);
        assert_eq!(hex_row(&[1], usize::MAX), None);
    }
}
