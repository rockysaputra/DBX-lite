//! P5.3 Task 2: the Redis value codecs (`redis::value::codec`). Replays `tests/fixtures/redis-value-parity.json`
//! (recorded by `scripts/gpui/redis-value-parity.mjs` from the Vue codecs, pako and `@msgpack/msgpack`) and states
//! the spec cases directly. Its own binary: it installs a counting `#[global_allocator]` (peak live bytes), so
//! every test takes one lock and a neighbour's allocations never land in a measurement.

use std::alloc::{GlobalAlloc, Layout, System};
use std::io::{self, Read};
use std::sync::atomic::{AtomicIsize, Ordering};
use std::sync::{Mutex, MutexGuard};

use base64::Engine;
use dbx_gpui::grid::edit::coercion::js_number_string;
use dbx_gpui::redis::value::codec::{
    decode_base64_redis_value, decode_msgpack, decompress, is_gzip_magic, js_object_key_order, js_parse_float,
    Algorithm, Codec, DecompressFail, DecompressOptions, CODEC_ORDER, DECOMPRESS_MAX_OUTPUT_BYTES,
};
use flate2::write::{DeflateEncoder, GzEncoder, ZlibEncoder};
use flate2::Compression;
use serde_json::Value;
use sha2::{Digest, Sha256};

struct Counting;

static LIVE: AtomicIsize = AtomicIsize::new(0);
static PEAK: AtomicIsize = AtomicIsize::new(0);

unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let now = LIVE.fetch_add(layout.size() as isize, Ordering::Relaxed) + layout.size() as isize;
        PEAK.fetch_max(now, Ordering::Relaxed);
        unsafe { System.alloc(layout) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        LIVE.fetch_sub(layout.size() as isize, Ordering::Relaxed);
        unsafe { System.dealloc(ptr, layout) }
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        let now = LIVE.fetch_add(new_size as isize - layout.size() as isize, Ordering::Relaxed) + new_size as isize
            - layout.size() as isize;
        PEAK.fetch_max(now, Ordering::Relaxed);
        unsafe { System.realloc(ptr, layout, new_size) }
    }
}

#[global_allocator]
static ALLOCATOR: Counting = Counting;

static LOCK: Mutex<()> = Mutex::new(());

fn guard() -> MutexGuard<'static, ()> {
    LOCK.lock().unwrap_or_else(|e| e.into_inner())
}

const FIXTURE: &str = include_str!("fixtures/redis-value-parity.json");

fn fixture() -> Value {
    serde_json::from_str(FIXTURE).expect("fixture is JSON")
}

fn bytes_of(value: &Value) -> Vec<u8> {
    let text = value["$bytes"].as_str().expect("a $bytes value");
    base64::engine::general_purpose::STANDARD.decode(text).expect("fixture base64")
}

fn gzip(data: &[u8]) -> Vec<u8> {
    use std::io::Write;
    let mut encoder = GzEncoder::new(Vec::new(), Compression::default());
    encoder.write_all(data).unwrap();
    encoder.finish().unwrap()
}

fn zlib(data: &[u8]) -> Vec<u8> {
    use std::io::Write;
    let mut encoder = ZlibEncoder::new(Vec::new(), Compression::default());
    encoder.write_all(data).unwrap();
    encoder.finish().unwrap()
}

fn raw_deflate(data: &[u8]) -> Vec<u8> {
    use std::io::Write;
    let mut encoder = DeflateEncoder::new(Vec::new(), Compression::default());
    encoder.write_all(data).unwrap();
    encoder.finish().unwrap()
}

fn algorithm(name: &str) -> Algorithm {
    match name {
        "gzip" => Algorithm::Gzip,
        "zlib" => Algorithm::Zlib,
        "deflate" => Algorithm::Deflate,
        other => panic!("unknown algorithm {other}"),
    }
}

fn opts(max: usize, forced: Option<Algorithm>) -> DecompressOptions {
    DecompressOptions { max_output_bytes: max, algorithm: forced }
}

#[test]
fn codec_cases_replay_fixture() {
    let _guard = guard();
    let fixture = fixture();

    for case in fixture["base64"].as_array().unwrap() {
        let name = case["name"].as_str().unwrap();
        let actual = decode_base64_redis_value(&bytes_of(&case["input"]));
        // `atob` throws on `"ab="`: Vue has no catch (a render error), GPUI answers None (R8).
        let expected =
            if case["throws"].as_bool() == Some(true) { None } else { case["result"].as_str().map(str::to_owned) };
        assert_eq!(actual, expected, "base64: {name}");
    }

    for case in fixture["gzipMagic"].as_array().unwrap() {
        assert_eq!(
            is_gzip_magic(&bytes_of(&case["input"])),
            case["result"].as_bool().unwrap(),
            "gzipMagic: {}",
            case["name"]
        );
    }

    let inputs = &fixture["compressionInputs"];
    let mut compared = 0;
    let mut mismatches: Vec<String> = Vec::new();
    for case in fixture["compression"].as_array().unwrap() {
        let name = case["name"].as_str().unwrap();
        let data = bytes_of(&inputs[case["input"].as_str().unwrap()]);
        let options = &case["options"];
        let forced = options["algorithm"].as_str().map(algorithm);
        let max = options["maxOutputBytes"].as_u64().map_or(DECOMPRESS_MAX_OUTPUT_BYTES, |n| n as usize);
        let actual = decompress(&data, opts(max, forced));
        let digest = |text: &str| format!("{}:{:x}", text.len(), Sha256::digest(text.as_bytes()));
        let expected = if case["ok"].as_bool() == Some(true) {
            let shown = match case["text"].as_str() {
                Some(text) => digest(text),
                None => format!("{}:{}", case["textBytes"], case["textSha256"].as_str().unwrap()),
            };
            format!("ok {} {shown}", case["algorithm"].as_str().unwrap())
        } else {
            format!("err {}", case["reason"].as_str().unwrap())
        };
        let got = match actual {
            Ok(done) => format!("ok {} {}", format!("{:?}", done.algorithm).to_lowercase(), digest(&done.text)),
            Err(reason) => format!("err {}", format!("{reason:?}").to_lowercase()),
        };
        if expected != got {
            mismatches.push(format!("{name}: expected {expected}, got {got}"));
        }
        compared += 1;
    }
    assert!(mismatches.is_empty(), "{} compression mismatches:\n{}", mismatches.len(), mismatches.join("\n"));
    assert!(compared > 800, "{compared} compression cases");
    assert_eq!(fixture["compressionDefaultMax"].as_u64(), Some(DECOMPRESS_MAX_OUTPUT_BYTES as u64));

    let mut mismatches: Vec<String> = Vec::new();
    for case in fixture["msgpack"].as_array().unwrap() {
        let name = case["name"].as_str().unwrap();
        let clip = |text: &str| text.chars().take(80).collect::<String>();
        let actual = decode_msgpack(&bytes_of(&case["input"]));
        match (&case["result"], actual) {
            (Value::Null, None) => {}
            (Value::Null, Some(detail)) => {
                mismatches.push(format!("{name}: expected None, got {}", clip(&detail.formatted_text)))
            }
            (expected, Some(detail)) => {
                if detail.formatted_text != expected["formattedText"].as_str().unwrap() {
                    mismatches.push(format!(
                        "{name}: text {} != {}",
                        clip(&detail.formatted_text),
                        clip(expected["formattedText"].as_str().unwrap())
                    ));
                }
                let json = serde_json::to_string(&detail.value).unwrap();
                if json != expected["valueJson"].as_str().unwrap() {
                    mismatches.push(format!(
                        "{name}: value {} != {}",
                        clip(&json),
                        clip(expected["valueJson"].as_str().unwrap())
                    ));
                }
            }
            (expected, None) => mismatches.push(format!("{name}: expected {}, got None", clip(&expected.to_string()))),
        }
    }
    assert!(mismatches.is_empty(), "{} msgpack mismatches:\n{}", mismatches.len(), mismatches.join("\n"));

    // A lone surrogate cannot be a Rust String (R9): the replay skips these, the decode still answers with U+FFFD.
    for case in fixture["knownDivergences"].as_array().unwrap() {
        let detail =
            decode_msgpack(&bytes_of(&case["input"])).unwrap_or_else(|| panic!("divergence {} decodes", case["name"]));
        assert!(detail.value.to_string().contains('\u{fffd}'), "{}", case["name"]);
    }

    for case in fixture["parseFloat"].as_array().unwrap() {
        let input = case["input"].as_str().unwrap();
        let parsed = js_parse_float(input);
        let text = if parsed == 0.0 && parsed.is_sign_negative() { "-0".to_owned() } else { js_number_string(parsed) };
        assert_eq!(text, case["result"].as_str().unwrap(), "parseFloat({input:?})");
    }
}

#[test]
fn base64_matches_atob_cases() {
    let _guard = guard();
    let decode = |text: &str| decode_base64_redis_value(text.as_bytes());
    // base64.spec.ts
    assert_eq!(decode("eyJpZCI6MX0=").as_deref(), Some(r#"{"id":1}"#));
    assert_eq!(decode("eyJpZCI6MX0").as_deref(), Some(r#"{"id":1}"#));
    assert_eq!(decode("eyJpZA\n==").as_deref(), Some(r#"{"id"#));
    assert_eq!(decode("hello world!"), None);
    assert_eq!(decode("{"), None);
    assert_eq!(decode(""), None);
    // atob: forgiving about missing padding and non-zero trailing bits, strict about the alphabet.
    assert_eq!(decode("YQ==").as_deref(), Some("a"));
    assert_eq!(decode("YQ").as_deref(), Some("a"));
    assert_eq!(decode("YR").as_deref(), Some("a"));
    assert_eq!(decode("-_-_"), None);
    assert_eq!(decode("abcde"), None);
    // invalid UTF-8 and BOM go through TextDecoder
    assert_eq!(decode("YfxiYw==").map(|s| s.contains('\u{fffd}')), Some(true));
    let bom = base64::engine::general_purpose::STANDARD.encode("\u{feff}hi");
    assert_eq!(decode(&bom).as_deref(), Some("hi"));
}

#[test]
fn base64_ab_equals_is_none() {
    let _guard = guard();
    assert_eq!(decode_base64_redis_value(b"ab="), None);
    assert_eq!(decode_base64_redis_value(b"ab==").as_deref().map(str::len), Some(1));
}

#[test]
fn limit_cap_exact_and_plus_one() {
    let _guard = guard();
    let zeros = vec![0u8; 1024];
    let cases: [(Vec<u8>, Option<Algorithm>); 3] =
        [(gzip(&zeros), None), (zlib(&zeros), None), (raw_deflate(&zeros), Some(Algorithm::Deflate))];
    for (data, forced) in cases {
        let at_cap = decompress(&data, opts(1024, forced)).expect("exactly the cap passes");
        assert_eq!(at_cap.text.len(), 1024);
        assert_eq!(decompress(&data, opts(1023, forced)), Err(DecompressFail::Limit));
        assert_eq!(decompress(&data, opts(0, forced)), Err(DecompressFail::Limit));
        assert_eq!(decompress(&data, opts(1025, forced)).map(|d| d.text.len()), Ok(1024));
    }
}

/// `compression.spec.ts` "enforces the output cap during decompression for high-ratio input", with the peak
/// live bytes measured: the 64 MiB bomb never materialises. The bound is the cap, one 64 KiB chunk and 1 MiB for
/// the decoder state.
#[test]
fn zip_bomb_stays_under_cap_plus_chunk() {
    let _guard = guard();
    fn bomb<W: io::Write>(mut sink: W) -> W {
        io::copy(&mut io::repeat(0).take(64 << 20), &mut sink).unwrap();
        sink
    }
    let payloads: [(Vec<u8>, Option<Algorithm>, &str); 3] = [
        (bomb(GzEncoder::new(Vec::new(), Compression::default())).finish().unwrap(), None, "gzip"),
        (bomb(ZlibEncoder::new(Vec::new(), Compression::default())).finish().unwrap(), None, "zlib"),
        (
            bomb(DeflateEncoder::new(Vec::new(), Compression::default())).finish().unwrap(),
            Some(Algorithm::Deflate),
            "deflate",
        ),
    ];
    for (data, forced, label) in &payloads {
        assert!(data.len() < 200_000, "{label}: {} compressed bytes", data.len());
        // The compressed payload exists already: measure from here.
        let baseline = LIVE.load(Ordering::Relaxed);
        PEAK.store(baseline, Ordering::Relaxed);
        let result = decompress(data, opts(1024, *forced));
        let peak = PEAK.load(Ordering::Relaxed) - baseline;
        assert_eq!(result, Err(DecompressFail::Limit), "{label}");
        assert!(peak < 1024 + (64 << 10) + (1 << 20), "{label}: peak {peak} bytes over the baseline");
    }
}

/// A success at a 4 MiB cap: the output is held once, not copied again by the text decode (the peak was 2-3x
/// the cap before the buffer was taken as the `String`).
#[test]
fn full_cap_decode_peaks_under_twice_the_cap() {
    let _guard = guard();
    const CAP: usize = 4 << 20;
    let zeros = vec![0u8; CAP];
    let cases: [(Vec<u8>, Option<Algorithm>, &str); 3] = [
        (gzip(&zeros), None, "gzip"),
        (zlib(&zeros), None, "zlib"),
        (raw_deflate(&zeros), Some(Algorithm::Deflate), "deflate"),
    ];
    for (data, forced, label) in &cases {
        let baseline = LIVE.load(Ordering::Relaxed);
        PEAK.store(baseline, Ordering::Relaxed);
        let result = decompress(data, opts(CAP, *forced));
        let peak = PEAK.load(Ordering::Relaxed) - baseline;
        assert_eq!(result.as_ref().map(|d| d.text.len()), Ok(CAP), "{label}");
        drop(result);
        assert!(peak < 2 * CAP as isize, "{label}: peak {peak} bytes over the baseline");
    }
}

/// The BOM is dropped in place and invalid UTF-8 still decodes lossily after the zero-copy path.
#[test]
fn decompressed_text_keeps_the_lossy_and_bom_rules() {
    let _guard = guard();
    let with_bom = zlib(b"\xef\xbb\xbfhi");
    assert_eq!(decompress(&with_bom, DecompressOptions::default()).unwrap().text, "hi");
    let invalid = zlib(b"a\xffb");
    assert_eq!(decompress(&invalid, DecompressOptions::default()).unwrap().text, "a\u{fffd}b");
}

#[test]
fn default_cap_is_50_mib() {
    let _guard = guard();
    assert_eq!(DECOMPRESS_MAX_OUTPUT_BYTES, 50 * 1024 * 1024);
    let defaults = DecompressOptions::default();
    assert_eq!(defaults.max_output_bytes, 50 * 1024 * 1024);
    assert_eq!(defaults.algorithm, None);
}

/// `compression.spec.ts:60-79`.
#[test]
fn raw_deflate_is_never_auto_detected() {
    let _guard = guard();
    let raw = raw_deflate(b"raw deflate payload");
    assert_eq!(decompress(&raw, DecompressOptions::default()), Err(DecompressFail::Corrupt));
    let png = [
        0x89u8, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 0, 0, 0, 0x0d, 0x49, 0x48, 0x44, 0x52, 0xff, 0, 0xff, 0, 1,
        2, 3, 0x7f, 0x80, 0xc0, 0xe0, 0xfe,
    ];
    assert!(decompress(&raw_deflate(&png), DecompressOptions::default()).is_err());
    let explicit = decompress(&raw, opts(DECOMPRESS_MAX_OUTPUT_BYTES, Some(Algorithm::Deflate))).unwrap();
    assert_eq!((explicit.text.as_str(), explicit.algorithm), ("raw deflate payload", Algorithm::Deflate));
}

/// `compression.spec.ts:89-100`.
#[test]
fn forced_algorithm_does_not_cross_guess() {
    let _guard = guard();
    let (gz, zl) = (gzip(b"gzip data"), zlib(b"zlib data"));
    let force = |data: &[u8], which| decompress(data, opts(DECOMPRESS_MAX_OUTPUT_BYTES, Some(which)));
    assert_eq!(force(&gz, Algorithm::Zlib), Err(DecompressFail::Corrupt));
    assert_eq!(force(&zl, Algorithm::Gzip), Err(DecompressFail::Corrupt));
    assert_eq!(force(&gz, Algorithm::Gzip).unwrap().text, "gzip data");
    assert_eq!(force(&zl, Algorithm::Zlib).unwrap().text, "zlib data");
    // auto-detection: gzip magic, else zlib
    assert_eq!(decompress(&gz, DecompressOptions::default()).unwrap().algorithm, Algorithm::Gzip);
    assert_eq!(decompress(&zl, DecompressOptions::default()).unwrap().algorithm, Algorithm::Zlib);
}

#[test]
fn empty_input_is_corrupt() {
    let _guard = guard();
    assert_eq!(decompress(&[], DecompressOptions::default()), Err(DecompressFail::Corrupt));
    assert_eq!(decompress(&[], opts(10, Some(Algorithm::Deflate))), Err(DecompressFail::Corrupt));
}

/// `compression.spec.ts:34-43`.
#[test]
fn gzip_magic_detection() {
    let _guard = guard();
    assert!(is_gzip_magic(&gzip(b"hello")));
    assert!(!is_gzip_magic(&[0x78, 0x9c, 0x01, 0x00]));
    assert!(!is_gzip_magic(&[]));
    assert!(!is_gzip_magic(&[0x1f]));
    assert!(is_gzip_magic(&[0x1f, 0x8b]));
}

#[test]
fn text_output_strips_bom_and_is_lossy() {
    let _guard = guard();
    let decode = |data: &[u8]| decompress(&gzip(data), DecompressOptions::default()).unwrap().text;
    assert_eq!(decode("\u{feff}bom text".as_bytes()), "bom text");
    assert_eq!(decode(b"a\xffb"), "a\u{fffd}b");
    assert_eq!(decode(b""), "");
}

#[test]
fn js_object_key_order_cases() {
    let _guard = guard();
    let keys = ["b", "2", "a", "10", "01", "1"].map(String::from).to_vec();
    assert_eq!(js_object_key_order(keys), ["1", "2", "10", "b", "a", "01"]);
}

#[test]
fn js_parse_float_cases() {
    let _guard = guard();
    let cases: [(&str, f64); 7] =
        [("1.5abc", 1.5), (".5", 0.5), ("5.", 5.0), ("0x10", 0.0), ("  7", 7.0), ("1e3", 1000.0), ("1e", 1.0)];
    for (input, expected) in cases {
        assert_eq!(js_parse_float(input), expected, "{input}");
    }
    assert_eq!(js_parse_float("Infinity"), f64::INFINITY);
    assert_eq!(js_parse_float("-Infinity"), f64::NEG_INFINITY);
    for input in ["-", ""] {
        assert!(js_parse_float(input).is_nan(), "{input:?}");
    }
}

#[test]
fn msgpack_deep_nesting_does_not_overflow_stack() {
    let _guard = guard();
    let mut deep = vec![0x91u8; 200_000];
    deep.push(0xc0);
    assert!(decode_msgpack(&deep).is_none());
    // Maps too, and an unterminated one.
    let mut maps: Vec<u8> = Vec::new();
    for _ in 0..50_000 {
        maps.extend_from_slice(&[0x81, 0xa1, b'k']);
    }
    assert!(decode_msgpack(&maps).is_none());
    // The bound itself decodes and prints inside an ordinary 2 MiB thread stack.
    let handle = std::thread::Builder::new()
        .stack_size(2 << 20)
        .spawn(|| {
            let mut arrays = vec![0x91u8; 1_999];
            arrays.push(0xc0);
            let mut maps: Vec<u8> = (0..1_999).flat_map(|_| [0x81, 0xa1, b'k']).collect();
            maps.push(0xc0);
            let mut too_deep = vec![0x91u8; 2_001];
            too_deep.push(0xc0);
            (decode_msgpack(&arrays).is_some(), decode_msgpack(&maps).is_some(), decode_msgpack(&too_deep).is_none())
        })
        .unwrap();
    assert_eq!(handle.join().expect("no stack overflow"), (true, true, true));
}

#[test]
fn codec_order_and_ids_match_vue() {
    let _guard = guard();
    // RVP:14
    let ids: Vec<&str> = CODEC_ORDER.iter().map(|c| c.id()).collect();
    assert_eq!(
        ids,
        ["none", "gzip", "zlib", "deflate", "base64", "msgpack", "pickle", "phpserialize", "javaserialize", "protobuf"]
    );
    for codec in CODEC_ORDER {
        assert_eq!(Codec::parse(codec.id()), Some(codec));
    }
    assert_eq!(Codec::parse("yaml"), None);
    assert_eq!(Codec::parse(""), None);
    // RVP:28-38
    let decompress_codecs: Vec<&str> = CODEC_ORDER.iter().filter(|c| c.is_decompress()).map(|c| c.id()).collect();
    assert_eq!(decompress_codecs, ["gzip", "zlib", "deflate"]);
    let structured: Vec<&str> = CODEC_ORDER.iter().filter(|c| c.is_structured()).map(|c| c.id()).collect();
    assert_eq!(structured, ["msgpack", "pickle", "phpserialize", "javaserialize", "protobuf"]);
    assert_eq!(Codec::Gzip.algorithm(), Some(Algorithm::Gzip));
    assert_eq!(Codec::Base64.algorithm(), None);
}

#[test]
fn cut_codecs_are_disabled() {
    let _guard = guard();
    let enabled: Vec<&str> = CODEC_ORDER.iter().filter(|c| c.is_enabled()).map(|c| c.id()).collect();
    assert_eq!(enabled, ["none", "gzip", "zlib", "deflate", "base64", "msgpack"]);
    for codec in [Codec::Pickle, Codec::PhpSerialize, Codec::JavaSerialize, Codec::Protobuf] {
        assert!(!codec.is_enabled(), "{codec:?}");
    }
}
