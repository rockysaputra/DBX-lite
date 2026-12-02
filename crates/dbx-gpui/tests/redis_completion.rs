//! P5.4 Task 3: the Redis completion engine and the tokenizer. The corpus tests replay
//! `fixtures/redis-console-parity.json` (`scripts/gpui/redis-console-completion-cases.mjs`: `tokenizer`, and
//! `completion.cases / takesKey / autoOpen`), which holds what `redisCommandTokenizer.ts` and `redisCompletion.ts` answer;
//! the rest are the behaviours the brief names, written over documents of the server's shape.
//!
//! Vue: `lib/redis/redisCommandTokenizer.ts`, `lib/redis/redisCompletion.ts`, `RedisKeyBrowser.expiry.spec.ts:993-1198`.

use dbx_gpui::redis::completion::tokenizer::{tokenize_redis_line, ArgvResult};
use dbx_gpui::redis::completion::{
    build_items, build_items_from_context, byte_to_char, char_to_byte, completion_context, redis_argument_apply,
    should_auto_open, takes_key_argument, CompletionContext, CompletionIndex, RedisCompletionItem, MENU_LIMIT,
    RESULT_VALID_FOR,
};
use dbx_gpui::redis::docs::{parse_command_documentation, CommandDoc};
use serde_json::{json, Map, Value};

const FIXTURE: &str = include_str!("fixtures/redis-console-parity.json");

fn fixture() -> Value {
    serde_json::from_str(FIXTURE).expect("redis-console-parity.json")
}

fn cases<'a>(section: &'a Value, key: &str) -> &'a Vec<Value> {
    section[key].as_array().unwrap_or_else(|| panic!("fixture section {key}"))
}

fn docs_of(raw: &Value) -> Vec<CommandDoc> {
    parse_command_documentation(raw)
}

fn index_of(raw: &Value) -> CompletionIndex {
    CompletionIndex::new(&docs_of(raw))
}

fn strings(value: &Value) -> Vec<String> {
    value.as_array().map(|list| list.iter().map(|v| v.as_str().unwrap().to_string()).collect()).unwrap_or_default()
}

// ---- the fixture shapes ----

fn argv_json(result: &ArgvResult) -> Value {
    let mut out = Map::new();
    out.insert(
        "argv".into(),
        Value::Array(
            result
                .argv
                .iter()
                .map(|t| json!({"value": t.value, "startColumn": t.start_column, "endColumn": t.end_column}))
                .collect(),
        ),
    );
    out.insert("unclosedQuote".into(), json!(result.unclosed_quote));
    if let Some(start) = result.unclosed_quote_start {
        out.insert("unclosedQuoteStart".into(), json!(start));
    }
    Value::Object(out)
}

fn context_json(ctx: &CompletionContext) -> Value {
    let mut out = Map::new();
    out.insert("mode".into(), json!(ctx.mode.as_str()));
    out.insert("prefix".into(), json!(ctx.prefix));
    out.insert("from".into(), json!(ctx.from));
    if let Some(value) = &ctx.main_command {
        out.insert("mainCommand".into(), json!(value));
    }
    if let Some(value) = &ctx.command_name {
        out.insert("commandName".into(), json!(value));
    }
    if let Some(value) = ctx.argument_index {
        out.insert("argumentIndex".into(), json!(value));
    }
    if let Some(value) = &ctx.argument_values {
        out.insert("argumentValues".into(), json!(value));
    }
    Value::Object(out)
}

fn item_json(item: &RedisCompletionItem) -> Value {
    let mut out = Map::new();
    out.insert("label".into(), json!(item.label));
    out.insert("type".into(), json!(item.ty.as_str()));
    for (key, value) in [
        ("detail", &item.detail),
        ("info", &item.info),
        ("summary", &item.summary),
        ("since", &item.since),
        ("apply", &item.apply),
    ] {
        if let Some(value) = value {
            out.insert(key.into(), json!(value));
        }
    }
    if item.append_space {
        out.insert("appendSpace".into(), json!(true));
    }
    out.insert("boost".into(), json!(item.boost));
    Value::Object(out)
}

// ---- the corpus ----

#[test]
fn tokenizer_cases_replay_fixture() {
    let f = fixture();
    let all = f["tokenizer"].as_array().expect("tokenizer section");
    assert!(all.len() >= 60, "{}", all.len());
    assert!(
        all.iter().any(|c| c["result"]["unclosedQuote"] == true)
            && all.iter().any(|c| c["result"]["argv"].as_array().is_some_and(Vec::is_empty))
    );
    for case in all {
        let text = case["text"].as_str().unwrap();
        assert_eq!(argv_json(&tokenize_redis_line(text)), case["result"], "{text:?}");
    }
}

#[test]
fn completion_cases_replay_fixture() {
    let f = fixture();
    let completion = &f["completion"];
    let all = cases(completion, "cases");
    assert!(all.len() >= 80, "{}", all.len());
    let keys = strings(&completion["keys"]);
    let sets = completion["docSets"].as_object().expect("docSets");
    let indexes: std::collections::HashMap<&String, CompletionIndex> =
        sets.iter().map(|(name, raw)| (name, index_of(raw))).collect();
    let mut with_items = 0;
    for case in all {
        let (name, text) = (case["docs"].as_str().unwrap(), case["text"].as_str().unwrap());
        let index = &indexes[&name.to_string()];
        let cursor = case["cursor"].as_u64().unwrap() as usize;
        let context = completion_context(text, cursor, index);
        assert_eq!(context_json(&context), case["context"], "context of {name} {text:?}@{cursor}");
        let items = build_items(text, cursor, index, &keys);
        let got: Vec<Value> = items.iter().map(item_json).collect();
        assert_eq!(Value::Array(got), case["items"], "items of {name} {text:?}@{cursor}");
        with_items += usize::from(!items.is_empty());
    }
    assert!(with_items >= 40, "the corpus reaches commands, subcommands, keys and argument keywords");
}

#[test]
fn takes_key_cases_replay_fixture() {
    let f = fixture();
    let completion = &f["completion"];
    let all = cases(completion, "takesKey");
    assert!(all.len() >= 50, "{}", all.len());
    let sets = completion["docSets"].as_object().unwrap();
    let indexes: std::collections::HashMap<&String, CompletionIndex> =
        sets.iter().map(|(name, raw)| (name, index_of(raw))).collect();
    assert!(all.iter().any(|c| c["result"] == true) && all.iter().any(|c| c["result"] == false));
    for case in all {
        let index = &indexes[&case["docs"].as_str().unwrap().to_string()];
        let name = case["commandName"].as_str();
        let before = strings(&case["argsBefore"]);
        let got = takes_key_argument(name, index, case["argumentIndex"].as_u64().unwrap() as usize, &before);
        assert_eq!(got, case["result"].as_bool().unwrap(), "{case}");
    }
}

#[test]
fn should_auto_open_cases() {
    let f = fixture();
    let all = cases(&f["completion"], "autoOpen");
    assert!(all.len() >= 20 && all.iter().any(|c| c["result"] == true) && all.iter().any(|c| c["result"] == false));
    for case in all {
        let (text, cursor) = (case["text"].as_str().unwrap(), case["cursor"].as_u64().unwrap() as usize);
        assert_eq!(should_auto_open(text, cursor), case["result"].as_bool().unwrap(), "{case}");
    }
    assert_eq!(f["completion"]["validFor"], RESULT_VALID_FOR);
}

// ---- behaviours ----

fn module_docs() -> Value {
    let key1 = json!([{"begin_search": {"type": "index", "spec": {"index": 1}}, "find_keys": {"type": "range", "spec": {"lastkey": 0, "keystep": 1, "limit": 0}}}]);
    json!({
        "get": {"group": "string", "arity": 2, "key_specs": key1},
        "getex": {"group": "string", "arity": -2, "key_specs": key1},
        "getset": {"group": "string", "arity": 3, "key_specs": key1},
        "ping": {"group": "connection", "arity": -1, "key_specs": []},
        "set": {"group": "string", "arity": -3, "key_specs": key1},
        "vget": {"group": "string", "arity": 2, "summary": "Reads a vendor key.", "key_specs": key1},
    })
}

fn labels(items: &[RedisCompletionItem]) -> Vec<&str> {
    items.iter().map(|item| item.label.as_str()).collect()
}

#[test]
fn no_docs_means_no_command_items() {
    // `expiry.spec.ts:1042`: metadata unavailable, so no guessed candidates, not even for `GE`.
    let empty = CompletionIndex::new(&[]);
    assert!(empty.is_empty());
    for text in ["", "GE", "GET ", "CONFIG ", "XREAD C"] {
        assert!(build_items(text, text.chars().count(), &empty, &["k".to_string()]).is_empty(), "{text}");
    }
}

#[test]
fn commands_sorted_by_group_boost_stable() {
    // string 110, generic 108, connection 100, server 96, anything else 90; equal boosts keep the docs' order.
    // (A JSON object does not keep its order here, so the docs are parsed one by one, in the server's order.)
    let docs: Vec<CommandDoc> = [
        ("zeta", json!({"group": "stream", "arity": 1})),
        ("ping", json!({"group": "connection", "arity": 1})),
        ("mget", json!({"group": "string", "arity": -2})),
        ("keys", json!({"group": "generic", "arity": 2})),
        ("info", json!({"group": "server", "arity": -1})),
        ("alpha", json!({"group": "stream", "arity": 1})),
        ("get", json!({"group": "string", "arity": 2})),
        ("nogroup", json!({"arity": 1})),
    ]
    .into_iter()
    .map(|(name, doc)| parse_command_documentation(&json!({ name: doc })).remove(0))
    .collect();
    let items = build_items("", 0, &CompletionIndex::new(&docs), &[]);
    assert_eq!(labels(&items), ["MGET", "GET", "KEYS", "PING", "INFO", "ZETA", "ALPHA", "NOGROUP"]);
    assert_eq!(items.iter().map(|i| i.boost).collect::<Vec<_>>(), [110, 110, 108, 100, 96, 90, 90, 90]);
}

#[test]
fn argument_keyword_apply_and_append_space() {
    // `expiry.spec.ts:1094`: `XREAD C` offers COUNT, whose accept appends a space and advances to its value.
    let mut docs = module_docs();
    docs["xread"] = json!({"group": "stream", "arity": -4, "key_specs": [], "arguments": [
        {"name": "count", "token": "COUNT", "type": "integer", "flags": ["optional"]},
        {"name": "streams", "token": "STREAMS", "type": "block", "arguments": [{"name": "key", "type": "key", "flags": ["multiple"]}]},
    ]});
    let index = index_of(&docs);
    let items = build_items("XREAD C", 7, &index, &[]);
    assert_eq!(labels(&items), ["COUNT"]);
    assert!(items[0].append_space);
    assert_eq!(items[0].apply.as_deref(), Some("COUNT"));
    assert_eq!(items[0].detail.as_deref(), Some("count · integer"));
    // After the value the next keyword is STREAMS only.
    assert_eq!(labels(&build_items("XREAD COUNT 5 ", 14, &index, &[])), ["STREAMS"]);
    // After COUNT itself the value is free: no keyword.
    assert!(build_items("XREAD COUNT ", 12, &index, &[]).is_empty());
}

#[test]
fn command_example_uses_documented_arguments() {
    // `expiry.spec.ts:1135`: the documented key and offset, not `arg1 arg2`.
    let docs = json!({"getbit": {"group": "bitmap", "arity": 3,
        "key_specs": [{"begin_search": {"type": "index", "spec": {"index": 1}}, "find_keys": {"type": "range", "spec": {"lastkey": 0, "keystep": 1, "limit": 0}}}],
        "arguments": [{"name": "key", "type": "key"}, {"name": "offset", "type": "integer"}]}});
    let items = build_items("GETB", 4, &index_of(&docs), &[]);
    assert_eq!(items[0].apply.as_deref(), Some("GETBIT key offset"));
    assert!(items[0].info.as_deref().unwrap().contains("Example: GETBIT key offset"));
    // Without documented arguments the arity gives `arg1..argN`, at most 8.
    let plain = build_items("SE", 2, &index_of(&module_docs()), &[]);
    assert_eq!(plain[0].apply.as_deref(), Some("SET arg1 arg2"));
    let wide = json!({"many": {"group": "x", "arity": 20}, "ping": {"group": "connection", "arity": -1}});
    let many = build_items("MA", 2, &index_of(&wide), &[]);
    assert_eq!(many[0].apply.as_deref(), Some("MANY arg1 arg2 arg3 arg4 arg5 arg6 arg7 arg8"));
    assert_eq!(build_items("PI", 2, &index_of(&wide), &[])[0].apply.as_deref(), Some("PING"));
}

#[test]
fn key_items_only_at_a_documented_key_argument() {
    let index = index_of(&module_docs());
    let keys = vec!["user:1".to_string(), "order:2".to_string()];
    let at_key = build_items("VGET ", 5, &index, &keys);
    assert_eq!(labels(&at_key), ["user:1", "order:2"]);
    assert_eq!(at_key[0].detail.as_deref(), Some("key"));
    // A second argument of a one-key command, a command without key specs and an unknown one offer no key.
    assert!(build_items("VGET user:1 ", 12, &index, &keys).is_empty());
    assert!(build_items("PING ", 5, &index, &keys).is_empty());
    assert!(build_items("NOPE ", 5, &index, &keys).is_empty());
    // A prefix filters (contains), prefix matches rank above inner matches.
    let ranked = build_items("VGET rd", 7, &index, &keys);
    assert_eq!(labels(&ranked), ["order:2"]);
    assert_eq!(ranked[0].boost, 55);
    assert_eq!(build_items("VGET us", 7, &index, &keys)[0].boost, 70);
    // No prefix: a bounded sample of 100.
    let many: Vec<String> = (0..250).map(|n| format!("k{n}")).collect();
    assert_eq!(build_items("VGET ", 5, &index, &many).len(), 100);
}

#[test]
fn key_apply_quotes_a_key_with_space_or_quote() {
    // `expiry.spec.ts:1028`: an incomplete quoted key completes to the executable text.
    assert_eq!(redis_argument_apply("user:1"), "user:1");
    assert_eq!(redis_argument_apply("user name"), "\"user name\"");
    assert_eq!(redis_argument_apply("q\"uote"), "\"q\\\"uote\"");
    assert_eq!(redis_argument_apply("it's"), "\"it's\"");
    assert_eq!(redis_argument_apply("a\tb"), "\"a\\tb\"");
    assert_eq!(redis_argument_apply("a\nb\rc"), "\"a\\nb\\rc\"");
    assert_eq!(redis_argument_apply("cache;"), "\"cache;\"");
    assert_eq!(redis_argument_apply(""), "\"\"");
    // A backslash is not escaped (as Vue).
    assert_eq!(redis_argument_apply("a\\b c"), "\"a\\b c\"");
    let index = index_of(&module_docs());
    let items = build_items("VGET \"user", 10, &index, &["user name".to_string()]);
    assert_eq!(items[0].apply.as_deref(), Some("\"user name\""));
    // The context starts at the opening quote, so the accept replaces it too.
    assert_eq!(completion_context("VGET \"user", 10, &index).from, 5);
}

#[test]
fn context_modes_and_subcommands() {
    let docs = json!({
        "config": {"group": "server", "arity": -2, "subcommands": {
            "config|get": {"group": "server", "arity": -3, "arguments": [{"name": "parameter", "type": "string", "flags": ["multiple"]}]},
            "config|set": {"group": "server", "arity": -4},
        }},
        "client": {"group": "connection", "arity": -2, "subcommands": {"client|list": {"group": "connection", "arity": -2}}},
        "get": {"group": "string", "arity": 2},
    });
    let index = index_of(&docs);
    let ctx = completion_context("CONFIG ", 7, &index);
    assert_eq!(
        (ctx.mode.as_str(), ctx.prefix.as_str(), ctx.from, ctx.command_name.as_deref()),
        ("subcommand", "", 7, Some("CONFIG"))
    );
    let items = build_items("config s", 8, &index, &[]);
    assert_eq!(labels(&items), ["SET"]);
    assert_eq!(items[0].apply.as_deref(), Some("SET arg1 arg2 arg3"));
    let ctx = completion_context("CONFIG GET maxm", 15, &index);
    assert_eq!(ctx.mode.as_str(), "argument");
    assert_eq!(ctx.command_name.as_deref(), Some("CONFIG GET"));
    assert_eq!((ctx.argument_index, ctx.argument_values.as_deref()), (Some(0), Some(&[][..])));
    // Case: the typed head is upper-cased, the prefix keeps its case.
    assert_eq!(labels(&build_items("cl", 2, &index, &[])), ["CLIENT"]);
    // Only the first line's tokens up to the cursor count: the cursor on line two starts a new command.
    let ctx = completion_context("GET a\nCL", 8, &index);
    assert_eq!((ctx.mode.as_str(), ctx.prefix.as_str(), ctx.from), ("command", "CL", 6));
}

#[test]
fn menu_limit_and_valid_for() {
    assert_eq!(MENU_LIMIT, 12);
    assert_eq!(RESULT_VALID_FOR, r"[\w:*.-]*$");
    // The engine keeps every item; the console slices.
    let raw: Map<String, Value> =
        (0..30).map(|n| (format!("cmd{n:02}"), json!({"group": "string", "arity": 1}))).collect();
    assert_eq!(build_items("CMD", 3, &index_of(&Value::Object(raw)), &[]).len(), 30);
}

#[test]
fn astral_character_is_one_column_in_rust() {
    // R10 (Rust only): the engine counts characters, so an emoji is one column where Vue counts two.
    let tokens = tokenize_redis_line("SET \u{1F600} v");
    assert_eq!((tokens.argv[1].start_column, tokens.argv[1].end_column), (5, 6));
    assert_eq!(tokens.argv[2].start_column, 7);
    let index = index_of(&module_docs());
    let ctx = completion_context("SET \u{1F600} VG", 8, &index);
    assert_eq!(ctx.from, 6);
    // The byte helpers convert at the boundary.
    let text = "SET \u{1F600} VG";
    assert_eq!(char_to_byte(text, 6), 9);
    assert_eq!(byte_to_char(text, 9), 6);
    assert_eq!(byte_to_char(text, 5), 4, "inside a character rounds down");
    assert_eq!(char_to_byte(text, 99), text.len());
}

#[test]
fn context_at_cursor_zero_with_a_leading_newline() {
    // `lastIndexOf("\n", -1)` finds a newline at 0 and the line starts past the cursor: an empty line, no panic.
    let index = index_of(&module_docs());
    let ctx = completion_context("\nGET k", 0, &index);
    assert_eq!((ctx.mode.as_str(), ctx.prefix.as_str(), ctx.from), ("command", "", 0));
    assert!(!build_items_from_context(&ctx, &index, &[]).is_empty());
}

#[test]
fn duplicate_names_keep_the_first_position_and_the_last_value() {
    let docs = vec![
        parse_command_documentation(&json!({"get": {"group": "string", "arity": 2, "summary": "first"}})).remove(0),
        parse_command_documentation(&json!({"mget": {"group": "string", "arity": -2}})).remove(0),
        parse_command_documentation(&json!({"GET": {"group": "string", "arity": 2, "summary": "second"}})).remove(0),
    ];
    let items = build_items("", 0, &CompletionIndex::new(&docs), &[]);
    assert_eq!(labels(&items), ["GET", "MGET"]);
    assert_eq!(items[0].summary.as_deref(), Some("second"));
}
