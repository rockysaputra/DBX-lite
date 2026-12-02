//! The lossless JSON-source helpers (`lib/common/safeJsonFormat.ts`), replayed from
//! `tests/fixtures/widgets-parity.json` (`scripts/gpui/widgets-parity.mjs`, section `jsonSource`):
//! P5.1 Task 1.

use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Mutex;

use dbx_gpui::widgets::json_editor::source::{decode_json_unicode_escapes, format_json_source, map_display_to_raw};
use serde_json::Value;

/// Counts live and peak heap bytes. The tests share it, so they take [`SERIAL`] first.
struct Counting;

static LIVE: AtomicUsize = AtomicUsize::new(0);
static PEAK: AtomicUsize = AtomicUsize::new(0);
static SERIAL: Mutex<()> = Mutex::new(());

unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let ptr = System.alloc(layout);
        if !ptr.is_null() {
            let live = LIVE.fetch_add(layout.size(), Ordering::Relaxed) + layout.size();
            PEAK.fetch_max(live, Ordering::Relaxed);
        }
        ptr
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        System.dealloc(ptr, layout);
        LIVE.fetch_sub(layout.size(), Ordering::Relaxed);
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        let new = System.realloc(ptr, layout, new_size);
        if !new.is_null() {
            if new_size >= layout.size() {
                let live = LIVE.fetch_add(new_size - layout.size(), Ordering::Relaxed) + (new_size - layout.size());
                PEAK.fetch_max(live, Ordering::Relaxed);
            } else {
                LIVE.fetch_sub(layout.size() - new_size, Ordering::Relaxed);
            }
        }
        new
    }
}

#[global_allocator]
static ALLOCATOR: Counting = Counting;

fn fixture() -> Value {
    let text = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/widgets-parity.json"))
        .expect("widgets-parity.json");
    serde_json::from_str(&text).expect("fixture parses")
}

fn str_arg(record: &Value, index: usize) -> &str {
    record["args"][index].as_str().unwrap_or_else(|| panic!("args[{index}] of {record} is not a string"))
}

fn expect_string(record: &Value, got: Result<String, String>, label: &str) {
    if record.get("error") == Some(&Value::Bool(true)) {
        assert!(got.is_err(), "{label}: Vue throws, Rust returned {got:?} for {}", record["args"]);
    } else {
        let want = record["result"].as_str().unwrap_or_else(|| panic!("{label}: no result in {record}"));
        assert_eq!(got.as_deref(), Ok(want), "{label}: args {}", record["args"]);
    }
}

fn replay(record: &Value) {
    let fn_name = record["fn"].as_str().expect("fn");
    match fn_name {
        "formatJsonSource" => {
            let indent = record["args"][1].as_u64().map(|n| n as usize);
            let got = format_json_source(str_arg(record, 0), indent).map_err(|e| e.message);
            expect_string(record, got, fn_name);
        }
        "decodeJsonUnicodeEscapes" => {
            expect_string(record, Ok(decode_json_unicode_escapes(str_arg(record, 0))), fn_name);
        }
        "mapDisplayToRaw" => {
            expect_string(record, Ok(map_display_to_raw(str_arg(record, 0), str_arg(record, 1))), fn_name);
        }
        other => panic!("unknown fn {other}"),
    }
}

#[test]
fn source_cases_replay_fixture() {
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let fixture = fixture();
    let source = &fixture["jsonSource"];
    let mut count = 0;
    for section in ["harvest", "format", "decode", "mapDisplayToRaw"] {
        let records = source[section].as_array().unwrap_or_else(|| panic!("jsonSource.{section}"));
        assert!(!records.is_empty(), "jsonSource.{section} is empty");
        for record in records {
            replay(record);
            count += 1;
        }
    }
    assert!(count > 150, "replayed {count} records");
}

#[test]
fn format_never_builds_a_value_tree() {
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    // About 5 MB: 100,000 small objects.
    let mut input = String::with_capacity(6_000_000);
    input.push('[');
    for i in 0..100_000 {
        if i > 0 {
            input.push(',');
        }
        input.push_str(&format!("{{\"id\":{i},\"n\":\"v{i}\",\"t\":true,\"note\":\"abcdefghijklmnop\"}}"));
    }
    input.push(']');
    assert!(input.len() > 5_000_000, "{} bytes", input.len());

    let base = LIVE.load(Ordering::Relaxed);
    PEAK.store(base, Ordering::Relaxed);
    let output = format_json_source(&input, Some(2)).expect("valid");
    let extra_peak = PEAK.load(Ordering::Relaxed).saturating_sub(base);
    // A `serde_json::Value` tree of this input is several times its text; the scanner holds the output
    // and a few bytes of state: one `String` that grows from 1.25x the input, a peak of about 1.5x the
    // output. A `preserve_order` + `arbitrary_precision` `Value` of this input is 50 MB or more, so 2.5x
    // (about 22 MB) fails the route it guards against (review M2).
    assert!(extra_peak < output.len() * 5 / 2, "peak extra heap {extra_peak} for {} output bytes", output.len());
    assert!(output.starts_with("[\n  {\n    \"id\": 0,"));
    assert_eq!(format_json_source(&output, None).expect("valid"), format_json_source(&input, None).unwrap());
}

#[test]
fn format_is_idempotent() {
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let fixture = fixture();
    let mut checked = 0;
    for record in fixture["jsonSource"]["format"].as_array().expect("format") {
        let Some(result) = record["result"].as_str() else { continue };
        let indent = record["args"][1].as_u64().map(|n| n as usize);
        let again = format_json_source(result, indent).expect("a formatted text is valid");
        assert_eq!(again, result, "format of format differs for {}", record["args"]);
        checked += 1;
    }
    assert!(checked >= 40, "{checked} successful inputs");
}
