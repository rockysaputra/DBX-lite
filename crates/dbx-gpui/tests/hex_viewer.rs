//! P5.1 Task 4: the lazy hex viewer (`widgets::hex_viewer`) against `buildBinaryHexViewRows`
//! (`lib/dataGrid/binaryHexViewer.ts`, fixture section `valueView.hex`) and in a sized window.

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::sync::Arc;

use base64::Engine as _;
use dbx_gpui::grid::cell_detail::hex_rows;
use dbx_gpui::i18n::{I18n, Locale};
use dbx_gpui::theme::DbxTheme;
use dbx_gpui::widgets::hex_viewer::{hex_row, hex_row_count, HexRow, HexViewer, BYTES_PER_ROW};
use dbx_gpui::workspace::metrics::{ds_px_cx, rem_scale};
use gpui_kit::{div, prelude::*, px, size, Context, Entity, Render, TestAppContext, VisualTestContext, Window};
use serde_json::Value;

/// Counts the bytes the current thread allocates, so a test can bound one call.
struct Counting;

thread_local! {
    static ALLOCATED: Cell<usize> = const { Cell::new(0) };
}

fn allocated() -> usize {
    ALLOCATED.with(Cell::get)
}

fn count(bytes: usize) {
    // `try_with`: the allocator also runs while a thread is being torn down.
    let _ = ALLOCATED.try_with(|total| total.set(total.get() + bytes));
}

unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        count(layout.size());
        System.alloc(layout)
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        System.dealloc(ptr, layout);
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        count(new_size);
        System.realloc(ptr, layout, new_size)
    }
}

#[global_allocator]
static ALLOCATOR: Counting = Counting;

const FIXTURE: &str = include_str!("fixtures/widgets-parity.json");
const MIB50: usize = 50 * 1024 * 1024;

fn fixture_hex() -> Vec<(Vec<u8>, Vec<HexRow>)> {
    let fixture: Value = serde_json::from_str(FIXTURE).expect("fixture");
    fixture["valueView"]["hex"]
        .as_array()
        .expect("valueView.hex")
        .iter()
        .map(|case| {
            let bytes =
                base64::engine::general_purpose::STANDARD.decode(case["bytesBase64"].as_str().unwrap()).unwrap();
            let rows = case["rows"]
                .as_array()
                .unwrap()
                .iter()
                .map(|row| HexRow {
                    offset: row["offset"].as_str().unwrap().to_owned(),
                    hex: row["hex"].as_str().unwrap().to_owned(),
                    ascii: row["ascii"].as_str().unwrap().to_owned(),
                })
                .collect();
            (bytes, rows)
        })
        .collect()
}

#[test]
fn hex_rows_match_fixture() {
    let cases = fixture_hex();
    assert_eq!(cases.iter().map(|(bytes, _)| bytes.len()).collect::<Vec<_>>(), [0, 1, 15, 16, 17, 300]);
    for (bytes, want) in &cases {
        assert_eq!(hex_row_count(bytes.len()), want.len(), "{} bytes", bytes.len());
        let got: Vec<HexRow> = (0..hex_row_count(bytes.len())).filter_map(|ix| hex_row(bytes, ix)).collect();
        assert_eq!(&got, want, "{} bytes", bytes.len());
    }
    assert_eq!(BYTES_PER_ROW, 16);
}

#[test]
fn hex_row_is_lazy_for_50_mib() {
    let bytes: Vec<u8> = (0..MIB50).map(|i| (i * 37 + 5) as u8).collect();
    assert_eq!(hex_row_count(bytes.len()), 3_276_800);
    let before = allocated();
    let last = hex_row(&bytes, 3_276_799);
    let used = allocated() - before;
    assert!(used < 1024, "one row allocated {used} bytes");
    let last = last.expect("the last row");
    let chunk = &bytes[3_276_799 * 16..];
    assert_eq!(chunk.len(), 16);
    assert_eq!(last.offset, "031FFFF0");
    assert_eq!(last.hex, chunk.iter().map(|b| format!("{b:02X}")).collect::<Vec<_>>().join(" "));
    assert_eq!(
        last.ascii,
        chunk.iter().map(|b| if (0x20..0x7f).contains(b) { *b as char } else { '.' }).collect::<String>()
    );
    assert_eq!(hex_row(&bytes, 3_276_800), None);
}

#[test]
fn hex_row_past_end_is_none() {
    let bytes = [0u8; 17];
    assert!(hex_row(&bytes, 1).is_some());
    assert_eq!(hex_row(&bytes, 2), None);
    assert_eq!(hex_row(&[], 0), None);
    assert_eq!(hex_row(&bytes, usize::MAX), None);
    assert_eq!(hex_row(&bytes, usize::MAX / 16 + 1), None);
}

#[test]
fn cell_detail_hex_rows_delegates() {
    for (bytes, want) in fixture_hex() {
        let collected: Vec<HexRow> = (0..hex_row_count(bytes.len())).filter_map(|ix| hex_row(&bytes, ix)).collect();
        assert_eq!(hex_rows(&bytes), collected);
        assert_eq!(hex_rows(&bytes), want, "{} bytes", bytes.len());
    }
}

struct Host {
    viewer: Entity<HexViewer>,
}

impl Render for Host {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div().size_full().child(self.viewer.clone())
    }
}

struct Harness {
    viewer: Entity<HexViewer>,
    cx: VisualTestContext,
}

fn harness(cx: &mut TestAppContext, bytes: Arc<[u8]>) -> Harness {
    cx.update(|cx| {
        gpui_kit::component::init(cx);
        cx.set_global(DbxTheme::light());
        cx.set_global(I18n::new(Locale::En));
    });
    let slot = std::rc::Rc::new(std::cell::RefCell::new(None));
    let out = slot.clone();
    let window = cx.add_window(move |_, cx| {
        let viewer = cx.new(|cx| HexViewer::new(bytes, cx));
        *out.borrow_mut() = Some(viewer.clone());
        Host { viewer }
    });
    let viewer = slot.borrow_mut().take().expect("viewer");
    let cx = VisualTestContext::from_window(window.into(), cx);
    cx.simulate_resize(size(px(800.), px(400.)));
    let mut harness = Harness { viewer, cx };
    harness.settle();
    harness
}

impl Harness {
    fn settle(&mut self) {
        for _ in 0..3 {
            self.cx.run_until_parked();
        }
    }
}

#[gpui_kit::test]
fn viewer_builds_only_visible_rows(cx: &mut TestAppContext) {
    // A 50 MiB buffer: only the rows in view are formatted. Non-zero view test (Build 4 lesson): the
    // viewer and its header have a size, and more than zero rows are built.
    let bytes: Arc<[u8]> = vec![0xab_u8; MIB50].into();
    let mut h = harness(cx, bytes);
    let viewer = h.cx.debug_bounds("hex-viewer").expect("viewer");
    assert!(viewer.size.width > px(0.) && viewer.size.height > px(0.), "{viewer:?}");
    assert!(h.cx.debug_bounds("hex-viewer-header").expect("header").size.height > px(0.));
    let built = h.viewer.read_with(&h.cx, |viewer, _| viewer.rows_built());
    let scale = h.cx.update(|_, cx| rem_scale(cx));
    // Every row is at least a 16 design px line tall.
    let visible = (viewer.size.height / (px(16.) * scale)).ceil() as usize;
    assert!(built > 0, "no row was built");
    assert!(built <= visible + 2, "{built} rows built for about {visible} visible ones");
    assert_eq!(h.viewer.read_with(&h.cx, |viewer, _| viewer.row_count()), 3_276_800);
}

#[gpui_kit::test]
fn empty_bytes_show_empty_message(cx: &mut TestAppContext) {
    let mut h = harness(cx, Arc::from(Vec::<u8>::new()));
    let empty = h.cx.debug_bounds("hex-viewer-empty").expect("empty message");
    assert!(empty.size.height > px(0.));
    assert_eq!(h.viewer.read_with(&h.cx, |viewer, _| viewer.rows_built()), 0);
    // Giving it bytes replaces the message with rows.
    h.viewer.update(&mut h.cx, |viewer, cx| viewer.set_bytes(Arc::from(vec![1u8, 2, 3]), cx));
    h.settle();
    assert_eq!(h.cx.debug_bounds("hex-viewer-empty"), None);
    // One row of data; `rows_built` adds up the calls of the frames since the last render (the list
    // measures row 0 apart from the visible range), so it counts a handful, never more.
    let built = h.viewer.read_with(&h.cx, |viewer, _| viewer.rows_built());
    assert!((1..=4).contains(&built), "{built} rows built for a single row");
}

#[gpui_kit::test]
fn header_columns_have_vue_widths(cx: &mut TestAppContext) {
    // `grid-cols-[5.5rem_minmax(24rem,1fr)_8rem]`: 88 and 128 design px.
    let mut h = harness(cx, Arc::from(vec![0u8; 64]));
    let offset = h.cx.debug_bounds("hex-viewer-header-offset").expect("offset column");
    let ascii = h.cx.debug_bounds("hex-viewer-header-ascii").expect("ascii column");
    let (want_offset, want_ascii) = h.cx.update(|_, cx| (ds_px_cx(88., cx), ds_px_cx(128., cx)));
    assert_eq!(offset.size.width, want_offset);
    assert_eq!(ascii.size.width, want_ascii);
}

struct CaptionHost;

impl Render for CaptionHost {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // A host whose body text is larger than the caption's 12 px (Vue's `TabsContent text-xs`).
        div()
            .size_full()
            .text_size(dbx_gpui::workspace::metrics::ds(20.))
            .child(dbx_gpui::widgets::hex_viewer::hex_caption(1234, cx))
    }
}

#[gpui_kit::test]
fn empty_state_and_caption_sizes(cx: &mut TestAppContext) {
    // M4: the caption is two 16 design px lines whatever the host's font (the empty message's
    // selector is asserted in `empty_bytes_show_empty_message`).
    cx.update(|cx| {
        cx.set_global(DbxTheme::light());
        cx.set_global(I18n::new(Locale::En));
    });
    let window = cx.add_window(|_, _| CaptionHost);
    let mut caption_cx = VisualTestContext::from_window(window.into(), cx);
    caption_cx.simulate_resize(size(px(800.), px(400.)));
    for _ in 0..3 {
        caption_cx.run_until_parked();
    }
    let caption = caption_cx.debug_bounds("hex-caption").expect("caption");
    let want = caption_cx.update(|_, cx| ds_px_cx(32., cx));
    assert_eq!(caption.size.height, want, "{caption:?}");
}

#[gpui_kit::test]
fn scrolled_frame_builds_only_visible_rows(cx: &mut TestAppContext) {
    // M3: `rows_built` adds up every processor call of a frame, so over-building shows.
    let bytes: Arc<[u8]> = vec![0xab_u8; MIB50].into();
    let mut h = harness(cx, bytes);
    let viewer = h.cx.debug_bounds("hex-viewer").expect("viewer");
    let scale = h.cx.update(|_, cx| rem_scale(cx));
    let visible = (viewer.size.height / (px(16.) * scale)).ceil() as usize;
    h.cx.simulate_resize(size(px(801.), px(400.)));
    h.settle();
    let built = h.viewer.read_with(&h.cx, |viewer, _| viewer.rows_built());
    assert!(built > 0 && built <= visible + 3, "{built} rows built for about {visible} visible ones");
}
