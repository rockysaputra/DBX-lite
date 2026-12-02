//! `toggleLineComment` (`Mod+/`) and `toggleBlockComment` (`Shift+Alt+A`): `@codemirror/commands`
//! `changeLineComment` / `changeBlockComment` with the comment tokens of `queryEditorLineComment.ts`
//! (QE:6189-6190).

use super::{floor_boundary, leading_space_len, trailing_space_len, CommandResult, Edit, Lines, Selection};

const BLOCK_OPEN: &str = "/*";
const BLOCK_CLOSE: &str = "*/";
/// CodeMirror's `SearchMargin`.
const SEARCH_MARGIN: usize = 50;

/// `queryEditorLineCommentToken`: `//` for MongoDB, `--` otherwise.
pub fn line_comment_token(db: Option<&str>) -> &'static str {
    match db {
        Some("mongodb") => "//",
        _ => "--",
    }
}

/// Database types without SQL file execution (`supportsSqlFileExecution` is false), whose editors
/// do not bind the block-comment shortcut.
const NO_SQL_EXECUTION: &[&str] = &[
    "redis",
    "mongodb",
    "dynamodb",
    "elasticsearch",
    "easysearch",
    "meilisearch",
    "hbase",
    "qdrant",
    "chromadb",
    "milvus",
    "weaviate",
    "etcd",
    "zookeeper",
    "nacos",
    "consul",
    "mq",
    "mqtt",
];

/// `supportsQueryEditorBlockComments` (`databaseFeatureSupport.ts:188`).
pub fn supports_block_comments(db: Option<&str>) -> bool {
    db.is_none_or(|db| !NO_SQL_EXECUTION.contains(&db))
}

/// `supportsSqlInListPaste` (`databaseFeatureSupport.ts:183`): SQL execution, and not Neo4j.
pub fn supports_in_list_paste(db: Option<&str>) -> bool {
    supports_block_comments(db) && db != Some("neo4j")
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Mode {
    Toggle,
    Comment,
    Uncomment,
}

struct LineEntry {
    from: usize,
    len: usize,
    /// Offset of the token in the line, or `None`.
    comment: Option<usize>,
    indent: usize,
    empty: bool,
    single: bool,
}

/// `toggleLineComment`.
pub fn toggle_line_comment(doc: &str, selection: &Selection, db: Option<&str>) -> Option<CommandResult> {
    change_line_comment(Mode::Toggle, doc, selection, db)
}

fn change_line_comment(option: Mode, doc: &str, selection: &Selection, db: Option<&str>) -> Option<CommandResult> {
    let token = line_comment_token(db);
    let ix = Lines::new(doc);
    let mut lines: Vec<LineEntry> = Vec::new();
    let mut prev_line: isize = -1;
    for range in &selection.ranges {
        let (from, to) = (range.from(), range.to());
        let start_i = lines.len();
        let mut min_indent = usize::MAX;
        let mut pos = from;
        while pos <= to {
            let line = ix.line_at(pos);
            let (line_from, line_to) = (ix.start(line), ix.end(line));
            if line_from as isize > prev_line && (from == to || to > line_from) {
                prev_line = line_from as isize;
                let text = &doc[line_from..line_to];
                let indent = leading_space_len(text);
                let empty = indent == text.len();
                let comment = (text.get(indent..).is_some_and(|rest| rest.starts_with(token))).then_some(indent);
                if indent < text.len() && indent < min_indent {
                    min_indent = indent;
                }
                lines.push(LineEntry { from: line_from, len: text.len(), comment, indent, empty, single: false });
            }
            pos = ix.after(line);
        }
        if min_indent != usize::MAX {
            for entry in &mut lines[start_i..] {
                if entry.indent < entry.len {
                    entry.indent = min_indent;
                }
            }
        }
        if lines.len() == start_i + 1 {
            lines[start_i].single = true;
        }
    }

    if option != Mode::Uncomment && lines.iter().any(|l| l.comment.is_none() && (!l.empty || l.single)) {
        let edits: Vec<Edit> = lines
            .iter()
            .filter(|l| l.single || !l.empty)
            .map(|l| Edit::insert(l.from + l.indent, format!("{token} ")))
            .collect();
        return Some(CommandResult::mapped(edits, selection, 1));
    }
    if option != Mode::Comment && lines.iter().any(|l| l.comment.is_some()) {
        let mut edits = Vec::new();
        for l in lines.iter().filter(|l| l.comment.is_some()) {
            let from = l.from + l.comment.unwrap_or(0);
            let mut to = from + token.len();
            if doc.as_bytes().get(to) == Some(&b' ') {
                to += 1;
            }
            edits.push(Edit::delete(from..to));
        }
        return Some(CommandResult::mapped(edits, selection, -1));
    }
    None
}

struct BlockComment {
    open_pos: usize,
    open_margin: usize,
    close_pos: usize,
    close_margin: usize,
}

/// `findBlockComment`: whether `from..to` is block-commented, around it or inside it.
fn find_block_comment(doc: &str, from: usize, to: usize) -> Option<BlockComment> {
    let (open, close) = (BLOCK_OPEN, BLOCK_CLOSE);
    let before_from = floor_boundary(doc, from.saturating_sub(SEARCH_MARGIN));
    let text_before = &doc[before_from..floor_boundary(doc, from)];
    let after_to = floor_boundary(doc, to);
    let text_after = &doc[after_to..floor_boundary(doc, to + SEARCH_MARGIN)];
    let space_before = trailing_space_len(text_before);
    let space_after = leading_space_len(text_after);
    let before_off = text_before.len() - space_before;
    if text_before[..before_off].ends_with(open) && text_after[space_after..].starts_with(close) {
        return Some(BlockComment {
            open_pos: from - space_before,
            open_margin: usize::from(space_before > 0),
            close_pos: to + space_after,
            close_margin: usize::from(space_after > 0),
        });
    }

    let (start_text, end_text) = if to - from <= 2 * SEARCH_MARGIN {
        let all = &doc[floor_boundary(doc, from)..floor_boundary(doc, to)];
        (all, all)
    } else {
        let s = floor_boundary(doc, from);
        let e = floor_boundary(doc, to);
        (&doc[s..floor_boundary(doc, s + SEARCH_MARGIN)], &doc[floor_boundary(doc, e - SEARCH_MARGIN)..e])
    };
    let start_space = leading_space_len(start_text);
    let end_space = trailing_space_len(end_text);
    let end_off = (end_text.len() as isize) - end_space as isize - close.len() as isize;
    let starts = start_text[start_space..].starts_with(open);
    let ends = end_off >= 0 && end_text[end_off as usize..].starts_with(close);
    if starts && ends {
        let is_space = |text: &str, at: isize| {
            at >= 0
                && text.get(at as usize..).and_then(|r| r.chars().next()).is_some_and(crate::sql::tokens::is_js_space)
        };
        return Some(BlockComment {
            open_pos: from + start_space + open.len(),
            open_margin: usize::from(is_space(start_text, (start_space + open.len()) as isize)),
            close_pos: to - end_space - close.len(),
            close_margin: usize::from(is_space(end_text, end_off - 1)),
        });
    }
    None
}

/// `toggleBlockComment`; `None` for a database type that does not bind the shortcut
/// (`supportsQueryEditorBlockComments`, QE:2326-2329).
pub fn toggle_block_comment(doc: &str, selection: &Selection, db: Option<&str>) -> Option<CommandResult> {
    if !supports_block_comments(db) {
        return None;
    }
    let comments: Vec<Option<BlockComment>> =
        selection.ranges.iter().map(|r| find_block_comment(doc, r.from(), r.to())).collect();
    if !comments.iter().all(Option::is_some) {
        let mut edits = Vec::new();
        for (range, comment) in selection.ranges.iter().zip(&comments) {
            if comment.is_some() {
                continue;
            }
            edits.push(Edit::insert(range.from(), format!("{BLOCK_OPEN} ")));
            edits.push(Edit::insert(range.to(), format!(" {BLOCK_CLOSE}")));
        }
        return Some(CommandResult::mapped(edits, selection, -1));
    }
    let mut edits = Vec::new();
    for comment in comments.iter().flatten() {
        edits.push(Edit::delete(comment.open_pos - BLOCK_OPEN.len()..comment.open_pos + comment.open_margin));
        edits.push(Edit::delete(comment.close_pos - comment.close_margin..comment.close_pos + BLOCK_CLOSE.len()));
    }
    Some(CommandResult::mapped(edits, selection, -1))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(doc: &str, sel: Selection, db: Option<&str>) -> (String, Vec<(usize, usize)>) {
        let r = toggle_line_comment(doc, &sel, db).expect("handled");
        (r.apply(doc), r.selection.pairs())
    }

    #[test]
    fn comments_a_line_and_moves_the_caret() {
        assert_eq!(run("SELECT 1", Selection::cursor(0), None), ("-- SELECT 1".to_string(), vec![(3, 3)]));
    }

    #[test]
    fn uncomments_with_the_space() {
        assert_eq!(run("-- SELECT 1", Selection::cursor(5), None).0, "SELECT 1");
    }

    #[test]
    fn mongodb_uses_slashes() {
        assert_eq!(run("db.a.find()", Selection::cursor(0), Some("mongodb")).0, "// db.a.find()");
    }

    #[test]
    fn block_comment_wraps_the_selection_and_unwraps_it() {
        let wrapped = toggle_block_comment("SELECT 1", &Selection::single(0, 6), None).expect("handled");
        assert_eq!(wrapped.apply("SELECT 1"), "/* SELECT */ 1");
        let back = toggle_block_comment("/* SELECT */ 1", &Selection::single(0, 12), None).expect("handled");
        assert_eq!(back.apply("/* SELECT */ 1"), "SELECT 1");
    }

    #[test]
    fn block_comment_is_not_bound_for_redis() {
        assert!(toggle_block_comment("x", &Selection::cursor(0), Some("redis")).is_none());
        assert!(supports_in_list_paste(None));
        assert!(!supports_in_list_paste(Some("neo4j")));
        assert!(supports_block_comments(Some("neo4j")));
    }
}
