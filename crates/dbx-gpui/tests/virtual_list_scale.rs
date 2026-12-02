//! P5.1 Task 2 scale tests. Their own binary: it installs a counting `#[global_allocator]` that tracks
//! the allocation count (per thread) and the live bytes (process wide). The tests share one lock so
//! a neighbour's allocations never land in a measurement.

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::rc::Rc;
use std::sync::atomic::{AtomicIsize, Ordering};
use std::sync::{Arc, Mutex};

use dbx_gpui::theme::DbxTheme;
use dbx_gpui::widgets::virtual_list::{
    anchor_row, buffered_range, clamp_scroll, content_height, visible_range, CheckResolver, CheckSet, CheckState,
    RowBuilder, RowContent, RowId, RowKind, RowMeta, RowSource, VirtualList,
};
use gpui_kit::{div, prelude::*, px, size, Context, Entity, Render, TestAppContext, VisualTestContext, Window};

struct Counting;

static LIVE: AtomicIsize = AtomicIsize::new(0);

thread_local! {
    static ALLOCS: Cell<usize> = const { Cell::new(0) };
    static NET: Cell<isize> = const { Cell::new(0) };
}

unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        LIVE.fetch_add(layout.size() as isize, Ordering::Relaxed);
        let _ = NET.try_with(|net| net.set(net.get() + layout.size() as isize));
        let _ = ALLOCS.try_with(|count| count.set(count.get() + 1));
        unsafe { System.alloc(layout) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        LIVE.fetch_sub(layout.size() as isize, Ordering::Relaxed);
        let _ = NET.try_with(|net| net.set(net.get() - layout.size() as isize));
        unsafe { System.dealloc(ptr, layout) }
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        LIVE.fetch_add(new_size as isize - layout.size() as isize, Ordering::Relaxed);
        let _ = NET.try_with(|net| net.set(net.get() + new_size as isize - layout.size() as isize));
        let _ = ALLOCS.try_with(|count| count.set(count.get() + 1));
        unsafe { System.realloc(ptr, layout, new_size) }
    }
}

#[global_allocator]
static ALLOCATOR: Counting = Counting;

static LOCK: Mutex<()> = Mutex::new(());

fn allocs() -> usize {
    ALLOCS.with(Cell::get)
}

/// Net bytes this thread holds: immune to other threads (test harness, gpui setup) allocating meanwhile.
fn live_here() -> isize {
    NET.with(Cell::get)
}

fn live() -> isize {
    LIVE.load(Ordering::Relaxed)
}

const TOTAL: usize = 200_000;

#[test]
fn window_math_does_not_allocate() {
    let _guard = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let before = allocs();
    let mut sink = 0usize;
    for i in 0..10_000usize {
        let top = (i * 600) as f32;
        let range = visible_range(top, 600.0, TOTAL);
        sink += range.start + range.end;
        let range = buffered_range(top, 600.0, TOTAL);
        sink += range.start + range.end;
        sink += clamp_scroll(top, 600.0, TOTAL) as usize;
        sink += anchor_row(top, 0.0);
        sink += content_height(TOTAL) as usize;
    }
    assert!(sink > 0);
    assert_eq!(allocs() - before, 0, "window math allocated");
}

#[test]
fn check_set_select_all_inverted_200k_is_constant() {
    let _guard = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let ids: Vec<RowId> = (0..1_000).map(|n| Arc::from(format!("k{n}"))).collect();
    let before = live_here();
    let mut set = CheckSet::new();
    set.select_all_inverted();
    for id in &ids {
        set.toggle(id);
    }
    assert_eq!(set.stored(), 1_000);
    assert_eq!(set.count(TOTAL), TOTAL - 1_000);
    let grown = live_here() - before;
    assert!(grown < 128 * 1024, "{grown} bytes live");
}

/// 200,000 rows as a bare `Vec<u32>`; ids are built per read.
struct VecSource(Vec<u32>);

impl RowSource for VecSource {
    fn len(&self) -> usize {
        self.0.len()
    }

    fn row(&self, ix: usize) -> Option<RowMeta> {
        let value = *self.0.get(ix)?;
        let kind = if value % 50 == 0 { RowKind::Group { expanded: false } } else { RowKind::Leaf };
        Some(RowMeta { id: Arc::from(format!("k{value}")), depth: (value % 3) as u16, kind })
    }

    fn index_of(&self, id: &RowId) -> Option<usize> {
        let value = id.strip_prefix('k')?.parse::<usize>().ok()?;
        (value < self.0.len()).then_some(value)
    }
}

struct Host {
    list: Entity<VirtualList>,
}

impl Render for Host {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div().size_full().child(self.list.clone())
    }
}

/// The host's source: built before any baseline.
fn build_source(len: usize) -> Rc<dyn RowSource> {
    Rc::new(VecSource((0..len as u32).collect()))
}

fn mount(cx: &mut TestAppContext, len: usize) -> (Entity<VirtualList>, VisualTestContext) {
    mount_source(cx, build_source(len))
}

fn mount_source(cx: &mut TestAppContext, source: Rc<dyn RowSource>) -> (Entity<VirtualList>, VisualTestContext) {
    cx.update(|cx| {
        gpui_kit::component::init(cx);
        cx.set_global(DbxTheme::light());
    });
    let builder: RowBuilder = Rc::new(|ctx, _, _| RowContent {
        body: div().child(ctx.meta.id.to_string()).into_any_element(),
        trailing: None,
    });
    let resolver: CheckResolver = Rc::new(|_| CheckState::None);
    let slot = Rc::new(std::cell::RefCell::new(None));
    let out = slot.clone();
    let window = cx.add_window(move |_, cx| {
        let list = cx.new(|cx| VirtualList::new(source, builder, resolver, cx));
        *out.borrow_mut() = Some(list.clone());
        Host { list }
    });
    let list = slot.borrow_mut().take().expect("list");
    let cx = VisualTestContext::from_window(window.into(), cx);
    cx.simulate_resize(size(px(800.), px(600.)));
    for _ in 0..3 {
        cx.run_until_parked();
    }
    (list, cx)
}

fn render_at(list: &Entity<VirtualList>, cx: &mut VisualTestContext, ix: usize) {
    list.update(cx, |list, cx| list.scroll_to_index(ix, cx));
    for _ in 0..3 {
        cx.run_until_parked();
    }
}

/// Forty positions from the top to the last row and back (the warm-up pass).
fn positions() -> Vec<usize> {
    let forward: Vec<usize> = (0..20).map(|i| i * (TOTAL - 1) / 19).collect();
    forward.iter().copied().chain(forward.iter().rev().copied()).collect()
}

/// Twenty positions from the top to the end that no warm-up position equals (7 rows off each).
fn fresh_positions() -> Vec<usize> {
    (0..20).map(|i| i * (TOTAL - 1) / 19).map(|p| if p + 7 < TOTAL { p + 7 } else { p - 7 }).collect()
}

#[gpui_kit::test]
fn heap_stays_flat_across_200k_scroll(cx: &mut TestAppContext) {
    let _guard = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let (list, mut cx) = mount(cx, TOTAL);
    // The baseline comes before the warm-up, so what the warm-up and the scroll leave behind counts:
    // caches that saturate stay small; per-row state or a copied source grows with the rows visited.
    let baseline = live();
    for ix in positions() {
        render_at(&list, &mut cx, ix);
    }
    // Positions the warm-up never rendered, shallow to deep.
    let mut per_render = Vec::new();
    for ix in fresh_positions() {
        let before = allocs();
        render_at(&list, &mut cx, ix);
        per_render.push(allocs() - before);
    }
    let grown = live() - baseline;
    assert!(grown < 4 * 1024 * 1024, "{grown} bytes grown over 60 renders");
    let shallow = per_render[..10].iter().copied().max().unwrap();
    let deep = per_render[10..].iter().copied().max().unwrap();
    assert!(deep <= 2 * shallow, "a deep render allocated {deep}, the shallow ones peaked at {shallow}");
}

/// What mounting costs in live bytes. The host's source is built before the reading.
fn mount_cost(cx: &mut TestAppContext, len: usize) -> isize {
    let source = build_source(len);
    let before = live();
    let mounted = mount_source(cx, source);
    let cost = live() - before;
    std::mem::forget(mounted);
    cost
}

#[gpui_kit::test]
fn mount_cost_is_independent_of_row_count(cx: &mut TestAppContext) {
    let _guard = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    // 40 rows fill the viewport as 200,000 do. A throwaway mount first, so the shared caches are warm for both measured ones.
    std::mem::forget(mount(cx, 40));
    let small = mount_cost(cx, 40);
    let large = mount_cost(cx, TOTAL);
    let extra = large - small;
    assert!(extra < 256 * 1024, "mounting 200,000 rows cost {extra} more live bytes than mounting 40");
}

/// Run with `--release --ignored` at Build 5.
#[gpui_kit::test]
#[ignore]
fn frame_budget_200k_release(cx: &mut TestAppContext) {
    // The frame budget is a release-build threshold; debug builds (e.g. `--include-ignored`) skip it.
    if cfg!(debug_assertions) {
        return;
    }
    let _guard = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let (list, mut cx) = mount(cx, TOTAL);
    let mut state = 0x2545_f491_4f6c_dd1d_u64;
    let mut times = Vec::with_capacity(1_000);
    for _ in 0..1_000 {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        let ix = (state % TOTAL as u64) as usize;
        let start = std::time::Instant::now();
        render_at(&list, &mut cx, ix);
        times.push(start.elapsed());
    }
    times.sort();
    let median = times[times.len() / 2];
    let p99 = times[times.len() * 99 / 100];
    println!("frame_budget_200k_release: median {median:?}, p99 {p99:?}");
    assert!(median < std::time::Duration::from_millis(2), "median {median:?}");
    assert!(p99 < std::time::Duration::from_millis(8), "p99 {p99:?}");
}
