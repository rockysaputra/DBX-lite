//! P5.4 Task 3: the Redis syntax diagnostics. The corpus tests replay `fixtures/redis-console-parity.json`
//! (`scripts/gpui/redis-console-completion-cases.mjs`, section `diagnostics`: `buildRedisSyntaxDiagnostics` over 60+ sources,
//! the offsets `sqlTextSpanToOffsetRange` gives their spans, and `shouldRunRedisDiagnostics`); the rest are the behaviours the
//! brief names.
//!
//! Vue: `lib/redis/redisSyntaxDiagnostics.ts`, `lib/sql/semantic/diagnostics.ts:361-376`.

use dbx_gpui::redis::completion::byte_to_char;
use dbx_gpui::redis::diagnostics::{
    build_syntax_diagnostics, diagnostic_byte_range, should_run_diagnostics, DiagSeverity, LineTable, RedisDiagnostic,
};
use serde_json::Value;

const FIXTURE: &str = include_str!("fixtures/redis-console-parity.json");

fn fixture() -> Value {
    serde_json::from_str(FIXTURE).expect("redis-console-parity.json")
}

fn severity(d: &RedisDiagnostic) -> &'static str {
    match d.severity {
        DiagSeverity::Error => "error",
        DiagSeverity::Warning => "warning",
    }
}

fn one(source: &str) -> Vec<RedisDiagnostic> {
    build_syntax_diagnostics(source)
}

fn messages(source: &str) -> Vec<String> {
    one(source).into_iter().map(|d| d.message).collect()
}

#[test]
fn diagnostics_cases_replay_fixture() {
    let f = fixture();
    let all = f["diagnostics"]["cases"].as_array().expect("diagnostics.cases");
    assert!(all.len() >= 60, "{}", all.len());
    let mut marks = 0;
    let mut ranges = 0;
    for case in all {
        let source = case["source"].as_str().unwrap();
        let want = case["marks"].as_array().unwrap();
        let got = build_syntax_diagnostics(source);
        assert_eq!(got.len(), want.len(), "{source:?}");
        for (mark, want) in got.iter().zip(want) {
            assert_eq!(
                (
                    mark.line as u64,
                    mark.start_column as u64,
                    mark.end_column as u64,
                    mark.message.as_str(),
                    severity(mark)
                ),
                (
                    want["line"].as_u64().unwrap(),
                    want["startColumn"].as_u64().unwrap(),
                    want["endColumn"].as_u64().unwrap(),
                    want["message"].as_str().unwrap(),
                    want["severity"].as_str().unwrap()
                ),
                "{source:?}"
            );
            marks += 1;
            // The offsets Vue turns the span into (UTF-16 units; the same as characters for these BMP texts). A `\r`
            // source has none: Vue drifts there and a CodeMirror document never contains one.
            if let Some(range) = want.get("range") {
                let got = diagnostic_byte_range(source, mark)
                    .map(|r| (byte_to_char(source, r.start), byte_to_char(source, r.end)));
                let expected = (!range.is_null())
                    .then(|| (range["from"].as_u64().unwrap() as usize, range["to"].as_u64().unwrap() as usize));
                assert_eq!(got, expected, "range of {source:?} {mark:?}");
                ranges += 1;
            }
        }
    }
    assert!(marks >= 40 && ranges >= 35, "{marks} marks, {ranges} ranges");
    for kind in
        ["Unclosed quote", "Unknown command", "Wrong number of arguments", "Blocked command", "Dangerous command"]
    {
        assert!(
            all.iter().any(|c| c["marks"]
                .as_array()
                .unwrap()
                .iter()
                .any(|m| m["message"].as_str().unwrap().starts_with(kind))),
            "{kind}"
        );
    }
}

#[test]
fn should_run_cases_replay_fixture() {
    let f = fixture();
    let all = f["diagnostics"]["shouldRun"].as_array().expect("diagnostics.shouldRun");
    assert!(all.len() >= 20 && all.iter().any(|c| c["result"] == true) && all.iter().any(|c| c["result"] == false));
    for case in all {
        let (source, cursor) = (case["source"].as_str().unwrap(), case["cursor"].as_u64().unwrap() as usize);
        assert_eq!(should_run_diagnostics(source, cursor), case["result"].as_bool().unwrap(), "{case}");
    }
}

#[test]
fn unclosed_quote_skips_further_checks() {
    // `RSD:56-64`: nothing else is reported on the line (no unknown command, no arity), and the span runs to the line end.
    let marks = one("NOPE \"abc");
    assert_eq!(marks.len(), 1);
    assert_eq!((marks[0].message.as_str(), marks[0].start_column, marks[0].end_column), ("Unclosed quote", 6, 9));
    // The next line is still checked.
    assert_eq!(messages("GET \"k\nNOPE"), ["Unclosed quote", "Unknown command 'NOPE'"]);
    // A quote closed late on the line is no error; the start column is the opening quote's.
    assert!(one("SET k \"a b\"").is_empty());
}

#[test]
fn arity_error_suppresses_the_safety_mark() {
    // `RSD:87`: a blocked or confirm command with the wrong arity reports the arity only.
    let marks = one("DEL");
    assert_eq!(marks.len(), 1, "{marks:?}");
    assert!(marks[0].message.starts_with("Wrong number of arguments for 'DEL'"), "{}", marks[0].message);
    assert_eq!(marks[0].severity, DiagSeverity::Error);
    // With the right arity the confirm mark returns, as a warning with Vue's em dash.
    let marks = one("DEL a");
    assert_eq!(marks.len(), 1);
    assert_eq!(marks[0].message, "Dangerous command 'DEL' \u{2014} confirmation recommended");
    assert_eq!(marks[0].severity, DiagSeverity::Warning);
}

#[test]
fn messages_are_vues() {
    assert_eq!(messages("NOPE x"), ["Unknown command 'NOPE'"]);
    assert_eq!(messages("get"), ["Wrong number of arguments for 'get': expected exactly 1 argument, got 0"]);
    assert_eq!(messages("GET a b"), ["Wrong number of arguments for 'GET': expected exactly 1 argument, got 2"]);
    assert_eq!(messages("SET k"), ["Wrong number of arguments for 'SET': expected at least 2 arguments, got 1"]);
    // A blocked command and a confirm command (the rest of the table is in the fixture).
    assert_eq!(messages("FLUSHALL"), ["Blocked command 'FLUSHALL'"]);
    assert_eq!(messages("flushdb"), ["Dangerous command 'flushdb' \u{2014} confirmation recommended"]);
    assert_eq!(one("flushdb")[0].severity, DiagSeverity::Warning);
    assert_eq!(one("FLUSHALL")[0].severity, DiagSeverity::Error);
    assert_eq!(messages("DEL a"), ["Dangerous command 'DEL' \u{2014} confirmation recommended"]);
}

#[test]
fn comments_blank_lines_and_crlf() {
    // `#` and `--` lines and blank lines are skipped; CRLF and a lone `\r` at the end of the last line.
    assert!(one("# note\n-- note\n   \n\n  # indented").is_empty());
    let marks = one("GET k\r\nNOPE\r\n\r\nNOPE2");
    assert_eq!(
        marks.iter().map(|m| (m.line, m.message.as_str())).collect::<Vec<_>>(),
        [(2, "Unknown command 'NOPE'"), (4, "Unknown command 'NOPE2'")]
    );
    // A mark is `Unknown command` on the command token only (columns of that token and one past it).
    assert_eq!((marks[0].start_column, marks[0].end_column), (1, 5));
}

#[test]
fn diagnostic_span_reaches_one_char_past_the_token() {
    // `diagnostics.ts:361-376`: `to = line start + max(end column, start column)`; the token's end column is already
    // one past it, so the range takes the character after the token as well.
    let source = "NOPE x";
    let mark = &one(source)[0];
    assert_eq!((mark.start_column, mark.end_column), (1, 5));
    assert_eq!(diagnostic_byte_range(source, mark), Some(0..5), "the token and the space after it");
    // The second line starts after the first's break.
    let source = "GET k\nNOPE x";
    let mark = &one(source)[0];
    assert_eq!(diagnostic_byte_range(source, mark), Some(6..11));
}

#[test]
fn diagnostic_range_clamps_to_the_line() {
    // At the end of the text (or line) the range stops at the line end, never into the next line.
    let source = "NOPE\nGET k";
    let mark = &one(source)[0];
    assert_eq!((mark.start_column, mark.end_column), (1, 5));
    assert_eq!(diagnostic_byte_range(source, mark), Some(0..4));
    let d = |line, start, end| RedisDiagnostic {
        line,
        start_column: start,
        end_column: end,
        message: String::new(),
        severity: DiagSeverity::Error,
    };
    assert_eq!(diagnostic_byte_range("abc\ndef", &d(1, 2, 99)), Some(1..3));
    assert_eq!(diagnostic_byte_range("abc\ndef", &d(2, 1, 99)), Some(4..7));
    // An empty range, a start past the line, a missing line and column 0 give none.
    assert_eq!(diagnostic_byte_range("abc", &d(1, 4, 4)), None);
    assert_eq!(diagnostic_byte_range("abc", &d(1, 9, 9)), None);
    assert_eq!(diagnostic_byte_range("abc", &d(2, 1, 2)), None);
    assert_eq!(diagnostic_byte_range("abc", &d(0, 1, 2)), None);
    assert_eq!(diagnostic_byte_range("abc", &d(1, 0, 2)), None);
    // The end never precedes the start: `max(end, start)`.
    assert_eq!(diagnostic_byte_range("abcdef", &d(1, 3, 1)), Some(2..3));
}

#[test]
fn ranges_convert_columns_to_bytes_after_a_wide_character() {
    // Columns are characters; the range is bytes: `é` is two bytes, an emoji four.
    let source = "SET é ü\nNOPE";
    let mark = &one(source)[0];
    assert_eq!(mark.line, 2);
    assert_eq!(diagnostic_byte_range(source, mark), Some(10..14));
    let source = "NOPÉ x";
    let mark = &one(source)[0];
    assert_eq!((mark.start_column, mark.end_column), (1, 5));
    assert_eq!(
        diagnostic_byte_range(source, mark),
        Some(0..6),
        "NOPÉ is five bytes, and the space after it one more column: one char"
    );
    let source = "SET \u{1F600} v\nNOPE";
    let mark = &one(source)[0];
    assert_eq!(mark.line, 2);
    assert_eq!(diagnostic_byte_range(source, mark), Some(11..15));
    // CRLF: real line starts (Vue's `length + 1` per line drifts, but a CodeMirror document has no `\r`).
    let source = "GET k\r\nNOPE x";
    let mark = &one(source)[0];
    assert_eq!(diagnostic_byte_range(source, mark), Some(7..12));
}

#[test]
fn line_table_serves_many_marks() {
    let source = (0..2000).map(|n| format!("NOPE{n} x")).collect::<Vec<_>>().join("\n");
    let marks = one(&source);
    assert_eq!(marks.len(), 2000);
    let table = LineTable::new(&source);
    let last = table.range(&marks[1999]).unwrap();
    assert_eq!(&source[last.start..last.end - 1], "NOPE1999");
}

#[test]
fn should_run_waits_for_the_command_name() {
    assert!(!should_run_diagnostics("", 0));
    assert!(!should_run_diagnostics("   \n", 2));
    assert!(!should_run_diagnostics("GET", 3), "typing the command name");
    assert!(!should_run_diagnostics("  GE", 4));
    assert!(should_run_diagnostics("GET ", 4));
    assert!(should_run_diagnostics("GET k", 5));
    assert!(!should_run_diagnostics("GET k\nSE", 8), "the cursor line decides");
    assert!(should_run_diagnostics("GET k\nSE", 5), "a cursor on a finished line runs");
    assert!(should_run_diagnostics("GET k\n", 6), "an empty cursor line runs");
}
