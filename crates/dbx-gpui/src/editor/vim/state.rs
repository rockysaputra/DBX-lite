//! codemirror-vim's state: the per-editor `vim` object (`maybeInitVimState`), the input state of
//! the command being typed, registers, marks (bookmarks), the jump list, macro state, options and
//! the default keymap (`defaultKeymap`).

use std::collections::HashMap;

use super::doc::{map_pos, Change, Pos};
use super::search::Query;

// ---------------------------------------------------------------- commands

/// `command.type`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CmdKind {
    KeyToKey,
    Motion,
    Operator,
    OperatorMotion,
    Action,
    Search,
    Ex,
    Idle,
}

/// `command.context`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Context {
    Normal,
    Visual,
    Insert,
    OperatorPending,
}

impl Context {
    pub fn parse(name: &str) -> Option<Context> {
        match name {
            "normal" => Some(Context::Normal),
            "visual" => Some(Context::Visual),
            "insert" => Some(Context::Insert),
            "operatorPending" => Some(Context::OperatorPending),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct MotionArgs {
    pub forward: bool,
    pub linewise: bool,
    pub to_jumplist: bool,
    pub inclusive: bool,
    pub word_end: bool,
    pub big_word: bool,
    pub to_first_char: bool,
    pub repeat_offset: i64,
    pub explicit_repeat: bool,
    pub same_line: bool,
    pub text_object_inner: bool,
    pub no_repeat: bool,
    pub selected_character: Option<String>,
    pub repeat: i64,
    pub repeat_is_explicit: bool,
}

/// `operatorArgs.lastSel`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LastSel {
    pub anchor: Pos,
    pub head: Pos,
    pub visual_block: bool,
    pub visual_line: bool,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct OperatorArgs {
    pub indent_right: bool,
    /// `toLower`: `Some(true)` lower, `Some(false)` upper, `None` swap.
    pub to_lower: Option<bool>,
    pub linewise: bool,
    pub full_line: bool,
    pub should_move_cursor: bool,
    pub keep_cursor: bool,
    pub selected_character: Option<String>,
    pub repeat: i64,
    pub register_name: Option<String>,
    pub last_sel: Option<LastSel>,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct ActionArgs {
    pub forward: bool,
    pub linewise: bool,
    pub blockwise: bool,
    pub insert_at: Option<&'static str>,
    pub after: bool,
    pub is_edit: bool,
    pub match_indent: bool,
    pub keep_spaces: bool,
    pub replace: bool,
    pub position: Option<&'static str>,
    pub increase: bool,
    pub backtrack: bool,
    pub indent_right: bool,
    pub repeat: i64,
    pub repeat_is_explicit: bool,
    pub register_name: Option<String>,
    pub selected_character: Option<String>,
    pub head: Option<Pos>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QuerySrc {
    Prompt,
    WordUnderCursor,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SearchArgs {
    pub forward: bool,
    pub query_src: QuerySrc,
    pub whole_word_only: bool,
    pub to_jumplist: bool,
}

/// One keymap entry.
#[derive(Debug, Clone, PartialEq)]
pub struct Command {
    pub keys: String,
    pub kind: CmdKind,
    pub to_keys: String,
    pub motion: Option<&'static str>,
    pub motion_args: Option<MotionArgs>,
    pub operator: Option<&'static str>,
    pub operator_args: Option<OperatorArgs>,
    /// `operatorMotionArgs.visualLine`.
    pub operator_motion_visual_line: bool,
    pub action: Option<&'static str>,
    pub action_args: Option<ActionArgs>,
    pub search_args: Option<SearchArgs>,
    pub context: Option<Context>,
    pub is_edit: bool,
    pub interlace_insert_repeat: bool,
    pub exit_visual_block: bool,
    pub noremap: bool,
    pub repeat_override: Option<i64>,
}

impl Command {
    fn new(keys: &str, kind: CmdKind) -> Self {
        Command {
            keys: keys.to_string(),
            kind,
            to_keys: String::new(),
            motion: None,
            motion_args: None,
            operator: None,
            operator_args: None,
            operator_motion_visual_line: false,
            action: None,
            action_args: None,
            search_args: None,
            context: None,
            is_edit: false,
            interlace_insert_repeat: false,
            exit_visual_block: false,
            noremap: false,
            repeat_override: None,
        }
    }

    pub fn key_to_key(keys: &str, to: &str, context: Option<Context>) -> Self {
        let mut c = Command::new(keys, CmdKind::KeyToKey);
        c.to_keys = to.to_string();
        c.context = context;
        c
    }

    pub fn motion(keys: &str, motion: &'static str, args: MotionArgs) -> Self {
        let mut c = Command::new(keys, CmdKind::Motion);
        c.motion = Some(motion);
        c.motion_args = Some(args);
        c
    }

    fn operator(keys: &str, op: &'static str, args: Option<OperatorArgs>) -> Self {
        let mut c = Command::new(keys, CmdKind::Operator);
        c.operator = Some(op);
        c.operator_args = args;
        c
    }

    fn op_motion(keys: &str, op: &'static str, motion: &'static str, args: MotionArgs) -> Self {
        let mut c = Command::new(keys, CmdKind::OperatorMotion);
        c.operator = Some(op);
        c.motion = Some(motion);
        c.motion_args = Some(args);
        c
    }

    fn action(keys: &str, action: &'static str, args: Option<ActionArgs>) -> Self {
        let mut c = Command::new(keys, CmdKind::Action);
        c.action = Some(action);
        c.action_args = args;
        c
    }

    fn search(keys: &str, args: SearchArgs) -> Self {
        let mut c = Command::new(keys, CmdKind::Search);
        c.search_args = Some(args);
        c
    }

    fn ctx(mut self, context: Context) -> Self {
        self.context = Some(context);
        self
    }

    fn edit(mut self) -> Self {
        self.is_edit = true;
        self
    }
}

fn m(f: impl FnOnce(&mut MotionArgs)) -> MotionArgs {
    let mut a = MotionArgs::default();
    f(&mut a);
    a
}

fn o(f: impl FnOnce(&mut OperatorArgs)) -> Option<OperatorArgs> {
    let mut a = OperatorArgs::default();
    f(&mut a);
    Some(a)
}

fn a(f: impl FnOnce(&mut ActionArgs)) -> Option<ActionArgs> {
    let mut a = ActionArgs::default();
    f(&mut a);
    Some(a)
}

/// `defaultKeymap` (codemirror-vim 6.3.0, in its order).
pub fn default_keymap() -> Vec<Command> {
    use CmdKind::*;
    use Context::*;
    let k = Command::key_to_key;
    let mut v = vec![
        k("<Left>", "h", None),
        k("<Right>", "l", None),
        k("<Up>", "k", None),
        k("<Down>", "j", None),
        k("g<Up>", "gk", None),
        k("g<Down>", "gj", None),
        k("<Space>", "l", None),
        k("<BS>", "h", None),
        k("<Del>", "x", None),
        k("<C-Space>", "W", None),
        k("<C-BS>", "B", None),
        k("<S-Space>", "w", None),
        k("<S-BS>", "b", None),
        k("<C-n>", "j", None),
        k("<C-p>", "k", None),
        k("<C-[>", "<Esc>", None),
        k("<C-c>", "<Esc>", None),
        k("<C-[>", "<Esc>", Some(Insert)),
        k("<C-c>", "<Esc>", Some(Insert)),
        k("<C-Esc>", "<Esc>", None),
        k("<C-Esc>", "<Esc>", Some(Insert)),
        k("s", "cl", Some(Normal)),
        k("s", "c", Some(Visual)),
        k("S", "cc", Some(Normal)),
        k("S", "VdO", Some(Visual)),
        k("<Home>", "0", None),
        k("<End>", "$", None),
        k("<PageUp>", "<C-b>", None),
        k("<PageDown>", "<C-f>", None),
        k("<CR>", "j^", Some(Normal)),
        k("<Ins>", "i", Some(Normal)),
        Command::action("<Ins>", "toggleOverwrite", None).ctx(Insert),
        Command::motion(
            "H",
            "moveToTopLine",
            m(|a| {
                a.linewise = true;
                a.to_jumplist = true
            }),
        ),
        Command::motion(
            "M",
            "moveToMiddleLine",
            m(|a| {
                a.linewise = true;
                a.to_jumplist = true
            }),
        ),
        Command::motion(
            "L",
            "moveToBottomLine",
            m(|a| {
                a.linewise = true;
                a.to_jumplist = true
            }),
        ),
        Command::motion("h", "moveByCharacters", m(|a| a.forward = false)),
        Command::motion("l", "moveByCharacters", m(|a| a.forward = true)),
        Command::motion(
            "j",
            "moveByLines",
            m(|a| {
                a.forward = true;
                a.linewise = true
            }),
        ),
        Command::motion(
            "k",
            "moveByLines",
            m(|a| {
                a.forward = false;
                a.linewise = true
            }),
        ),
        Command::motion("gj", "moveByDisplayLines", m(|a| a.forward = true)),
        Command::motion("gk", "moveByDisplayLines", m(|a| a.forward = false)),
        Command::motion("w", "moveByWords", m(|a| a.forward = true)),
        Command::motion(
            "W",
            "moveByWords",
            m(|a| {
                a.forward = true;
                a.big_word = true
            }),
        ),
        Command::motion(
            "e",
            "moveByWords",
            m(|a| {
                a.forward = true;
                a.word_end = true;
                a.inclusive = true
            }),
        ),
        Command::motion(
            "E",
            "moveByWords",
            m(|a| {
                a.forward = true;
                a.word_end = true;
                a.big_word = true;
                a.inclusive = true
            }),
        ),
        Command::motion("b", "moveByWords", m(|a| a.forward = false)),
        Command::motion(
            "B",
            "moveByWords",
            m(|a| {
                a.forward = false;
                a.big_word = true
            }),
        ),
        Command::motion(
            "ge",
            "moveByWords",
            m(|a| {
                a.word_end = true;
                a.inclusive = true
            }),
        ),
        Command::motion(
            "gE",
            "moveByWords",
            m(|a| {
                a.word_end = true;
                a.big_word = true;
                a.inclusive = true
            }),
        ),
        Command::motion("{", "moveByParagraph", m(|a| a.to_jumplist = true)),
        Command::motion(
            "}",
            "moveByParagraph",
            m(|a| {
                a.forward = true;
                a.to_jumplist = true
            }),
        ),
        Command::motion("(", "moveBySentence", m(|_| {})),
        Command::motion(")", "moveBySentence", m(|a| a.forward = true)),
        Command::motion("<C-f>", "moveByPage", m(|a| a.forward = true)),
        Command::motion("<C-b>", "moveByPage", m(|_| {})),
        Command::motion(
            "<C-d>",
            "moveByScroll",
            m(|a| {
                a.forward = true;
                a.explicit_repeat = true
            }),
        ),
        Command::motion("<C-u>", "moveByScroll", m(|a| a.explicit_repeat = true)),
        Command::motion(
            "gg",
            "moveToLineOrEdgeOfDocument",
            m(|a| {
                a.explicit_repeat = true;
                a.linewise = true;
                a.to_jumplist = true
            }),
        ),
        Command::motion(
            "G",
            "moveToLineOrEdgeOfDocument",
            m(|a| {
                a.forward = true;
                a.explicit_repeat = true;
                a.linewise = true;
                a.to_jumplist = true
            }),
        ),
        Command::motion("g$", "moveToEndOfDisplayLine", m(|_| {})),
        Command::motion("g^", "moveToStartOfDisplayLine", m(|_| {})),
        Command::motion("g0", "moveToStartOfDisplayLine", m(|_| {})),
        Command::motion("0", "moveToStartOfLine", m(|_| {})),
        Command::motion("^", "moveToFirstNonWhiteSpaceCharacter", m(|_| {})),
        Command::motion(
            "+",
            "moveByLines",
            m(|a| {
                a.forward = true;
                a.to_first_char = true
            }),
        ),
        Command::motion("-", "moveByLines", m(|a| a.to_first_char = true)),
        Command::motion(
            "_",
            "moveByLines",
            m(|a| {
                a.forward = true;
                a.to_first_char = true;
                a.repeat_offset = -1
            }),
        ),
        Command::motion("$", "moveToEol", m(|a| a.inclusive = true)),
        Command::motion(
            "%",
            "moveToMatchedSymbol",
            m(|a| {
                a.inclusive = true;
                a.to_jumplist = true
            }),
        ),
        Command::motion(
            "f<character>",
            "moveToCharacter",
            m(|a| {
                a.forward = true;
                a.inclusive = true
            }),
        ),
        Command::motion("F<character>", "moveToCharacter", m(|_| {})),
        Command::motion(
            "t<character>",
            "moveTillCharacter",
            m(|a| {
                a.forward = true;
                a.inclusive = true
            }),
        ),
        Command::motion("T<character>", "moveTillCharacter", m(|_| {})),
        Command::motion(";", "repeatLastCharacterSearch", m(|a| a.forward = true)),
        Command::motion(",", "repeatLastCharacterSearch", m(|_| {})),
        Command::motion(
            "'<register>",
            "goToMark",
            m(|a| {
                a.to_jumplist = true;
                a.linewise = true
            }),
        ),
        Command::motion("`<register>", "goToMark", m(|a| a.to_jumplist = true)),
        Command::motion("]`", "jumpToMark", m(|a| a.forward = true)),
        Command::motion("[`", "jumpToMark", m(|_| {})),
        Command::motion(
            "]'",
            "jumpToMark",
            m(|a| {
                a.forward = true;
                a.linewise = true
            }),
        ),
        Command::motion("['", "jumpToMark", m(|a| a.linewise = true)),
        Command::action(
            "]p",
            "paste",
            a(|a| {
                a.after = true;
                a.is_edit = true;
                a.match_indent = true
            }),
        )
        .edit(),
        Command::action(
            "[p",
            "paste",
            a(|a| {
                a.is_edit = true;
                a.match_indent = true
            }),
        )
        .edit(),
        Command::motion(
            "]<character>",
            "moveToSymbol",
            m(|a| {
                a.forward = true;
                a.to_jumplist = true
            }),
        ),
        Command::motion("[<character>", "moveToSymbol", m(|a| a.to_jumplist = true)),
        Command::motion("|", "moveToColumn", m(|_| {})),
        Command::motion("o", "moveToOtherHighlightedEnd", m(|_| {})).ctx(Visual),
        Command::motion("O", "moveToOtherHighlightedEnd", m(|a| a.same_line = true)).ctx(Visual),
        Command::operator("d", "delete", None),
        Command::operator("y", "yank", None),
        Command::operator("c", "change", None),
        Command::operator("=", "indentAuto", None),
        Command::operator(">", "indent", o(|a| a.indent_right = true)),
        Command::operator("<", "indent", o(|a| a.indent_right = false)),
        Command::operator("g~", "changeCase", None),
        Command::operator("gu", "changeCase", o(|a| a.to_lower = Some(true))).edit(),
        Command::operator("gU", "changeCase", o(|a| a.to_lower = Some(false))).edit(),
        Command::motion(
            "n",
            "findNext",
            m(|a| {
                a.forward = true;
                a.to_jumplist = true
            }),
        ),
        Command::motion("N", "findNext", m(|a| a.to_jumplist = true)),
        Command::motion("gn", "findAndSelectNextInclusive", m(|a| a.forward = true)),
        Command::motion("gN", "findAndSelectNextInclusive", m(|_| {})),
        Command::operator("gq", "hardWrap", None),
        Command::operator("gw", "hardWrap", o(|a| a.keep_cursor = true)),
        Command::operator("g?", "rot13", None),
    ];
    let mut x = Command::op_motion("x", "delete", "moveByCharacters", m(|a| a.forward = true));
    x.operator_motion_visual_line = false;
    v.push(x);
    let mut big_x = Command::op_motion("X", "delete", "moveByCharacters", m(|_| {}));
    big_x.operator_motion_visual_line = true;
    v.push(big_x);
    v.extend([
        Command::op_motion("D", "delete", "moveToEol", m(|a| a.inclusive = true)).ctx(Normal),
        Command::operator("D", "delete", o(|a| a.linewise = true)).ctx(Visual),
        Command::op_motion("Y", "yank", "expandToLine", m(|a| a.linewise = true)).ctx(Normal),
        Command::operator("Y", "yank", o(|a| a.linewise = true)).ctx(Visual),
        Command::op_motion("C", "change", "moveToEol", m(|a| a.inclusive = true)).ctx(Normal),
        Command::operator("C", "change", o(|a| a.linewise = true)).ctx(Visual),
    ]);
    let mut tilde = Command::op_motion("~", "changeCase", "moveByCharacters", m(|a| a.forward = true)).ctx(Normal);
    tilde.operator_args = o(|a| a.should_move_cursor = true);
    v.push(tilde);
    v.extend([
        Command::operator("~", "changeCase", None).ctx(Visual),
        Command::op_motion("<C-u>", "delete", "moveToStartOfLine", m(|_| {})).ctx(Insert),
        Command::op_motion("<C-w>", "delete", "moveByWords", m(|_| {})).ctx(Insert),
        Command::new("<C-w>", Idle).ctx(Normal),
        Command::action("<C-i>", "jumpListWalk", a(|a| a.forward = true)),
        Command::action("<C-o>", "jumpListWalk", a(|a| a.forward = false)),
        Command::action(
            "<C-e>",
            "scroll",
            a(|a| {
                a.forward = true;
                a.linewise = true
            }),
        ),
        Command::action("<C-y>", "scroll", a(|a| a.linewise = true)),
        Command::action("a", "enterInsertMode", a(|a| a.insert_at = Some("charAfter"))).edit().ctx(Normal),
        Command::action("A", "enterInsertMode", a(|a| a.insert_at = Some("eol"))).edit().ctx(Normal),
        Command::action("A", "enterInsertMode", a(|a| a.insert_at = Some("endOfSelectedArea"))).edit().ctx(Visual),
        Command::action("i", "enterInsertMode", a(|a| a.insert_at = Some("inplace"))).edit().ctx(Normal),
        Command::action("gi", "enterInsertMode", a(|a| a.insert_at = Some("lastEdit"))).edit().ctx(Normal),
        Command::action("I", "enterInsertMode", a(|a| a.insert_at = Some("firstNonBlank"))).edit().ctx(Normal),
        Command::action("gI", "enterInsertMode", a(|a| a.insert_at = Some("bol"))).edit().ctx(Normal),
        Command::action("I", "enterInsertMode", a(|a| a.insert_at = Some("startOfSelectedArea"))).edit().ctx(Visual),
    ]);
    let mut open_after = Command::action("o", "newLineAndEnterInsertMode", a(|a| a.after = true)).edit().ctx(Normal);
    open_after.interlace_insert_repeat = true;
    let mut open_before = Command::action("O", "newLineAndEnterInsertMode", a(|a| a.after = false)).edit().ctx(Normal);
    open_before.interlace_insert_repeat = true;
    v.push(open_after);
    v.push(open_before);
    v.extend([
        Command::action("v", "toggleVisualMode", None),
        Command::action("V", "toggleVisualMode", a(|a| a.linewise = true)),
        Command::action("<C-v>", "toggleVisualMode", a(|a| a.blockwise = true)),
        Command::action("<C-q>", "toggleVisualMode", a(|a| a.blockwise = true)),
        Command::action("gv", "reselectLastSelection", None),
        Command::action("J", "joinLines", None).edit(),
        Command::action("gJ", "joinLines", a(|a| a.keep_spaces = true)).edit(),
        Command::action(
            "p",
            "paste",
            a(|a| {
                a.after = true;
                a.is_edit = true
            }),
        )
        .edit(),
        Command::action(
            "P",
            "paste",
            a(|a| {
                a.after = false;
                a.is_edit = true
            }),
        )
        .edit(),
        Command::action("r<character>", "replace", None).edit(),
        Command::action("@<register>", "replayMacro", None),
        Command::action("q<register>", "enterMacroRecordMode", None),
        Command::action("R", "enterInsertMode", a(|a| a.replace = true)).edit().ctx(Normal),
    ]);
    let mut visual_r = Command::operator(
        "R",
        "change",
        o(|a| {
            a.linewise = true;
            a.full_line = true
        }),
    )
    .ctx(Visual);
    visual_r.exit_visual_block = true;
    v.push(visual_r);
    v.extend([
        Command::action("u", "undo", None).ctx(Normal),
        Command::operator("u", "changeCase", o(|a| a.to_lower = Some(true))).ctx(Visual).edit(),
        Command::operator("U", "changeCase", o(|a| a.to_lower = Some(false))).ctx(Visual).edit(),
        Command::action("<C-r>", "redo", None),
        Command::action("m<register>", "setMark", None),
        Command::action("\"<register>", "setRegister", None),
        Command::action("<C-r><register>", "insertRegister", None).ctx(Insert).edit(),
        Command::action("<C-o>", "oneNormalCommand", None).ctx(Insert),
        Command::action("zz", "scrollToCursor", a(|a| a.position = Some("center"))),
    ]);
    let mut zdot = Command::action("z.", "scrollToCursor", a(|a| a.position = Some("center")));
    zdot.motion = Some("moveToFirstNonWhiteSpaceCharacter");
    v.push(zdot);
    v.push(Command::action("zt", "scrollToCursor", a(|a| a.position = Some("top"))));
    let mut zcr = Command::action("z<CR>", "scrollToCursor", a(|a| a.position = Some("top")));
    zcr.motion = Some("moveToFirstNonWhiteSpaceCharacter");
    v.push(zcr);
    v.push(Command::action("zb", "scrollToCursor", a(|a| a.position = Some("bottom"))));
    let mut zminus = Command::action("z-", "scrollToCursor", a(|a| a.position = Some("bottom")));
    zminus.motion = Some("moveToFirstNonWhiteSpaceCharacter");
    v.push(zminus);
    v.extend([
        Command::action(".", "repeatLastEdit", None),
        Command::action(
            "<C-a>",
            "incrementNumberToken",
            a(|a| {
                a.increase = true;
                a.backtrack = false
            }),
        )
        .edit(),
        Command::action(
            "<C-x>",
            "incrementNumberToken",
            a(|a| {
                a.increase = false;
                a.backtrack = false
            }),
        )
        .edit(),
        Command::action("<C-t>", "indent", a(|a| a.indent_right = true)).ctx(Insert),
        Command::action("<C-d>", "indent", a(|a| a.indent_right = false)).ctx(Insert),
        Command::motion("a<register>", "textObjectManipulation", m(|_| {})),
        Command::motion("i<register>", "textObjectManipulation", m(|a| a.text_object_inner = true)),
        Command::search(
            "/",
            SearchArgs { forward: true, query_src: QuerySrc::Prompt, whole_word_only: false, to_jumplist: true },
        ),
        Command::search(
            "?",
            SearchArgs { forward: false, query_src: QuerySrc::Prompt, whole_word_only: false, to_jumplist: true },
        ),
        Command::search(
            "*",
            SearchArgs {
                forward: true,
                query_src: QuerySrc::WordUnderCursor,
                whole_word_only: true,
                to_jumplist: true,
            },
        ),
        Command::search(
            "#",
            SearchArgs {
                forward: false,
                query_src: QuerySrc::WordUnderCursor,
                whole_word_only: true,
                to_jumplist: true,
            },
        ),
        Command::search(
            "g*",
            SearchArgs {
                forward: true,
                query_src: QuerySrc::WordUnderCursor,
                whole_word_only: false,
                to_jumplist: true,
            },
        ),
        Command::search(
            "g#",
            SearchArgs {
                forward: false,
                query_src: QuerySrc::WordUnderCursor,
                whole_word_only: false,
                to_jumplist: true,
            },
        ),
        Command::new(":", Ex),
    ]);
    // `motionArgs` default to `{}`; `actionArgs` stay unset where the keymap leaves them.
    let _ = (Motion, Operator, OperatorMotion, Action, Search, KeyToKey);
    v
}

// ---------------------------------------------------------------- input state

/// `ChangeQueue`: what insert-mode keys of a pending multi-key mapping replaced.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ChangeQueue {
    pub removed: Vec<String>,
    pub inserted: String,
}

/// `InputState`.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct InputState {
    pub prefix_repeat: Vec<String>,
    pub motion_repeat: Vec<String>,
    pub operator: Option<&'static str>,
    pub operator_args: Option<OperatorArgs>,
    pub motion: Option<&'static str>,
    pub motion_args: Option<MotionArgs>,
    pub key_buffer: Vec<String>,
    pub register_name: Option<String>,
    pub change_queue: Option<ChangeQueue>,
    pub operator_shortcut: Option<String>,
    pub selected_character: Option<String>,
    pub repeat_override: Option<i64>,
}

impl InputState {
    pub fn push_repeat_digit(&mut self, n: &str) {
        if self.operator.is_none() {
            self.prefix_repeat.push(n.to_string());
        } else {
            self.motion_repeat.push(n.to_string());
        }
    }

    pub fn get_repeat(&self) -> i64 {
        let mut repeat = 0;
        if !self.prefix_repeat.is_empty() || !self.motion_repeat.is_empty() {
            repeat = 1;
            if !self.prefix_repeat.is_empty() {
                repeat *= self.prefix_repeat.concat().parse::<i64>().unwrap_or(1);
            }
            if !self.motion_repeat.is_empty() {
                repeat *= self.motion_repeat.concat().parse::<i64>().unwrap_or(1);
            }
        }
        repeat
    }
}

// ---------------------------------------------------------------- registers

/// One recorded insert-mode change (`lastInsertModeChanges.changes`).
#[derive(Debug, Clone, PartialEq)]
pub enum InsertChange {
    /// Typed text.
    Text(String),
    /// `[text]`: text typed over existing text in replace mode.
    Overwrite(String),
    /// `[text, offset]`: an insertion that ended `offset` characters before the cursor.
    Offset(String, i64),
    /// `InsertModeKey`: a Backspace or Delete key.
    Key(String),
}

impl InsertChange {
    /// What `Array.prototype.join` makes of it (the `.` register text).
    fn join_text(&self) -> String {
        match self {
            InsertChange::Text(s) | InsertChange::Overwrite(s) => s.clone(),
            InsertChange::Offset(s, o) => format!("{s},{o}"),
            InsertChange::Key(_) => "[object Object]".into(),
        }
    }
}

/// `macroModeState.lastInsertModeChanges`.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct InsertModeChanges {
    pub changes: Vec<InsertChange>,
    pub expect_cursor_activity_for_change: bool,
    pub visual_block: i64,
    pub ignore_count: i64,
    pub maybe_reset: bool,
}

impl InsertModeChanges {
    pub fn joined(&self) -> String {
        self.changes.iter().map(InsertChange::join_text).collect()
    }
}

/// `Register`.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Register {
    pub key_buffer: Vec<String>,
    pub insert_mode_changes: Vec<Vec<InsertChange>>,
    pub search_queries: Vec<String>,
    pub linewise: bool,
    pub blockwise: bool,
}

impl Register {
    pub fn with_text(text: &str, linewise: bool, blockwise: bool) -> Self {
        Register { key_buffer: vec![text.to_string()], linewise, blockwise, ..Default::default() }
    }

    pub fn set_text(&mut self, text: &str, linewise: bool, blockwise: bool) {
        self.key_buffer = vec![text.to_string()];
        self.linewise = linewise;
        self.blockwise = blockwise;
    }

    pub fn push_text(&mut self, text: &str, linewise: bool) {
        if linewise {
            if !self.linewise {
                self.key_buffer.push("\n".into());
            }
            self.linewise = true;
        }
        self.key_buffer.push(text.to_string());
    }

    pub fn clear(&mut self) {
        self.key_buffer.clear();
        self.insert_mode_changes.clear();
        self.search_queries.clear();
        self.linewise = false;
    }

    pub fn text(&self) -> String {
        self.key_buffer.concat()
    }
}

/// `validRegisters`.
const VALID_REGISTERS: [&str; 7] = ["-", "\"", ".", ":", "_", "/", "+"];

/// `RegisterController`.
#[derive(Debug, Clone)]
pub struct RegisterController {
    pub registers: HashMap<String, Register>,
    /// Text the `"+` register received, for the host to put on the clipboard.
    pub clipboard_out: Option<String>,
}

impl Default for RegisterController {
    fn default() -> Self {
        let mut registers = HashMap::new();
        for name in ["\"", ".", ":", "/", "+"] {
            registers.insert(name.to_string(), Register::with_text("", false, false));
        }
        RegisterController { registers, clipboard_out: None }
    }
}

pub fn is_upper_case(k: &str) -> bool {
    let mut chars = k.chars();
    matches!((chars.next(), chars.next()), (Some(c), None) if c.is_uppercase())
}

pub fn is_lower_case(k: &str) -> bool {
    let mut chars = k.chars();
    matches!((chars.next(), chars.next()), (Some(c), None) if c.is_ascii_lowercase())
}

/// `latinCharRegex` (`/^\w$/`).
pub fn is_latin_char(k: &str) -> bool {
    let mut chars = k.chars();
    matches!((chars.next(), chars.next()), (Some(c), None) if c.is_ascii_alphanumeric() || c == '_')
}

impl RegisterController {
    pub fn is_valid_register(&self, name: Option<&str>) -> bool {
        match name {
            Some(n) if !n.is_empty() => VALID_REGISTERS.contains(&n) || is_latin_char(n),
            _ => false,
        }
    }

    /// `getRegister(name)`: the unnamed register for an invalid name.
    pub fn get_register(&mut self, name: Option<&str>) -> &mut Register {
        let key = match name {
            Some(n) if self.is_valid_register(Some(n)) => n.to_lowercase(),
            _ => "\"".to_string(),
        };
        self.registers.entry(key).or_default()
    }

    pub fn unnamed(&mut self) -> &mut Register {
        self.registers.entry("\"".into()).or_default()
    }

    fn shift_numeric_registers(&mut self) {
        for i in (2..=9).rev() {
            let prev = self.get_register(Some(&(i - 1).to_string())).clone();
            self.registers.insert(i.to_string(), prev);
        }
    }

    /// `pushText(registerName, operator, text, linewise, blockwise)`.
    pub fn push_text(&mut self, name: Option<&str>, operator: &str, text: &str, linewise: bool, blockwise: bool) {
        if name == Some("_") {
            return;
        }
        let mut text = text.to_string();
        if linewise && !text.ends_with('\n') {
            text.push('\n');
        }
        let valid = self.is_valid_register(name);
        if !valid || name.is_none() {
            match operator {
                "yank" => {
                    self.registers.insert("0".into(), Register::with_text(&text, linewise, blockwise));
                }
                "delete" | "change" => {
                    if !text.contains('\n') {
                        self.registers.insert("-".into(), Register::with_text(&text, linewise, false));
                    } else {
                        self.shift_numeric_registers();
                        self.registers.insert("1".into(), Register::with_text(&text, linewise, false));
                    }
                }
                _ => {}
            }
            self.unnamed().set_text(&text, linewise, blockwise);
            return;
        }
        let name = name.expect("valid register");
        let append = is_upper_case(name);
        let register = self.get_register(Some(name));
        if append {
            register.push_text(&text, linewise);
        } else {
            register.set_text(&text, linewise, blockwise);
        }
        let joined = register.text();
        if name == "+" {
            self.clipboard_out = Some(text.clone());
        }
        self.unnamed().set_text(&joined, linewise, false);
    }
}

/// `HistoryController`.
#[derive(Debug, Clone, Default)]
pub struct HistoryController {
    pub buffer: Vec<String>,
    pub iterator: usize,
    pub initial_prefix: Option<String>,
}

impl HistoryController {
    pub fn next_match(&mut self, input: &str, up: bool) -> String {
        let len = self.buffer.len() as i64;
        if self.initial_prefix.is_none() {
            self.initial_prefix = Some(input.to_string());
        }
        let prefix = self.initial_prefix.clone().unwrap_or_default();
        let dir: i64 = if up { -1 } else { 1 };
        let mut i = self.iterator as i64 + dir;
        while if up { i >= 0 } else { i < len } {
            let element = &self.buffer[i as usize];
            let chars: Vec<char> = element.chars().collect();
            for j in 0..=chars.len() {
                if prefix == chars[..j].iter().collect::<String>() {
                    self.iterator = i as usize;
                    return element.clone();
                }
            }
            i += dir;
        }
        if i >= len {
            self.iterator = len as usize;
            return prefix;
        }
        input.to_string()
    }

    pub fn push_input(&mut self, input: &str) {
        if let Some(i) = self.buffer.iter().position(|e| e == input) {
            self.buffer.remove(i);
        }
        if !input.is_empty() {
            self.buffer.push(input.to_string());
        }
    }

    pub fn reset(&mut self) {
        self.initial_prefix = None;
        self.iterator = self.buffer.len();
    }
}

/// `MacroModeState`.
#[derive(Debug, Clone, Default)]
pub struct MacroModeState {
    pub latest_register: Option<String>,
    pub is_playing: bool,
    pub is_recording: bool,
    pub replay_search_queries: Vec<String>,
    pub last_insert_mode_changes: InsertModeChanges,
}

/// `vimGlobalState.lastCharacterSearch`.
#[derive(Debug, Clone, Default)]
pub struct LastCharacterSearch {
    pub increment: i64,
    pub forward: bool,
    pub selected_character: Option<String>,
}

/// The options codemirror-vim defines (`defineOption`), global values.
#[derive(Debug, Clone)]
pub struct Options {
    pub pcre: bool,
    pub insert_mode_esc_keys_timeout: i64,
}

impl Default for Options {
    fn default() -> Self {
        Options { pcre: true, insert_mode_esc_keys_timeout: 200 }
    }
}

/// A user ex mapping (`:map :x :y` / `:map :x keys`).
#[derive(Debug, Clone, PartialEq)]
pub struct UserExCommand {
    pub name: String,
    pub to_input: Option<String>,
    pub to_keys: Option<String>,
}

/// `vimGlobalState` plus the keymap: shared by every editor, as codemirror-vim's module state is.
#[derive(Debug, Clone)]
pub struct VimGlobal {
    pub query: Option<Query>,
    pub is_reversed: bool,
    pub last_substitute_replace_part: Option<String>,
    pub macro_state: MacroModeState,
    pub last_character_search: LastCharacterSearch,
    pub registers: RegisterController,
    pub search_history: HistoryController,
    pub ex_history: HistoryController,
    pub options: Options,
    pub keymap: Vec<Command>,
    pub default_keymap_len: usize,
    pub user_ex_commands: Vec<UserExCommand>,
    pub removed_ex_commands: Vec<String>,
    /// `noremap` while a mapping runs.
    pub noremap: bool,
    /// `keyToKeyStack`: the mappings running.
    pub key_to_key_stack: Vec<String>,
}

impl Default for VimGlobal {
    fn default() -> Self {
        let keymap = default_keymap();
        let len = keymap.len();
        VimGlobal {
            query: None,
            is_reversed: false,
            last_substitute_replace_part: None,
            macro_state: MacroModeState::default(),
            last_character_search: LastCharacterSearch {
                increment: 0,
                forward: true,
                selected_character: Some(String::new()),
            },
            registers: RegisterController::default(),
            search_history: HistoryController::default(),
            ex_history: HistoryController::default(),
            options: Options::default(),
            keymap,
            default_keymap_len: len,
            user_ex_commands: Vec::new(),
            removed_ex_commands: Vec::new(),
            noremap: false,
            key_to_key_stack: Vec::new(),
        }
    }
}

impl VimGlobal {
    /// `resetVimGlobalState()`: registers, search, history and options; the keymap stays.
    pub fn reset(&mut self) {
        let keymap = std::mem::take(&mut self.keymap);
        let len = self.default_keymap_len;
        let user = std::mem::take(&mut self.user_ex_commands);
        let removed = std::mem::take(&mut self.removed_ex_commands);
        *self = VimGlobal::default();
        self.keymap = keymap;
        self.default_keymap_len = len;
        self.user_ex_commands = user;
        self.removed_ex_commands = removed;
    }
}

// ---------------------------------------------------------------- bookmarks

pub type BookmarkId = usize;

/// `MapMode` of a bookmark.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Track {
    /// `TrackDel`: gone when the text around it is deleted.
    Del,
    /// `TrackAfter`: gone when the text after it is deleted (line handles).
    After,
}

/// `setBookmark` markers: offsets mapped through every change.
#[derive(Debug, Clone, Default)]
pub struct Bookmarks {
    slots: Vec<Option<(Option<usize>, i8, Track)>>,
    free: Vec<usize>,
}

impl Bookmarks {
    pub fn set(&mut self, offset: usize, assoc: i8) -> BookmarkId {
        self.set_tracked(offset, assoc, Track::Del)
    }

    pub fn set_tracked(&mut self, offset: usize, assoc: i8, track: Track) -> BookmarkId {
        let entry = Some((Some(offset), assoc, track));
        if let Some(id) = self.free.pop() {
            self.slots[id] = entry;
            id
        } else {
            self.slots.push(entry);
            self.slots.len() - 1
        }
    }

    pub fn find(&self, id: BookmarkId) -> Option<usize> {
        self.slots.get(id).copied().flatten().and_then(|(o, _, _)| o)
    }

    pub fn clear(&mut self, id: BookmarkId) {
        if let Some(slot) = self.slots.get_mut(id) {
            if slot.is_some() {
                *slot = None;
                self.free.push(id);
            }
        }
    }

    pub fn map(&mut self, changes: &[Change]) {
        for (offset, assoc, track) in self.slots.iter_mut().flatten() {
            if let Some(o) = *offset {
                *offset = match track {
                    Track::Del => map_pos(changes, o, *assoc, true),
                    Track::After => {
                        if changes.iter().any(|c| c.to > c.from && c.from <= o && o < c.to) {
                            None
                        } else {
                            map_pos(changes, o, *assoc, false)
                        }
                    }
                };
            }
        }
    }
}

/// `createCircularJumpList()`.
#[derive(Debug, Clone)]
pub struct JumpList {
    pub size: i64,
    pub pointer: i64,
    pub head: i64,
    pub tail: i64,
    pub buffer: Vec<Option<BookmarkId>>,
    /// `cachedCursor`, for `*` and `#`.
    pub cached_cursor: Option<Pos>,
}

impl Default for JumpList {
    fn default() -> Self {
        JumpList { size: 100, pointer: -1, head: 0, tail: 0, buffer: vec![None; 100], cached_cursor: None }
    }
}

/// `lastSelection`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LastSelection {
    pub anchor_mark: BookmarkId,
    pub head_mark: BookmarkId,
    pub anchor: Pos,
    pub head: Pos,
    pub visual_mode: bool,
    pub visual_line: bool,
    pub visual_block: bool,
}

/// A prompt open in the status line (`/`, `?`, `:` or the `:s///c` confirmation).
#[derive(Debug, Clone, PartialEq)]
pub struct Prompt {
    pub kind: PromptKind,
    pub prefix: String,
    pub value: String,
    pub desc: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum PromptKind {
    Search {
        forward: bool,
        original_query: Option<String>,
        to_jumplist: bool,
    },
    Ex,
    /// `:s///c`: `y`, `n`, `a`, `l`, `q`.
    ReplaceConfirm,
}

/// A message in the status line (`showConfirm`).
#[derive(Debug, Clone, PartialEq)]
pub struct Notification {
    pub text: String,
    /// `long`: stays until the next key ("Press ENTER or type command to continue").
    pub long: bool,
    /// Bumped per message so a timer closes only its own.
    pub generation: u64,
}

/// The per-editor `cm.state.vim` object, plus the adapter state codemirror-vim keeps on `cm`.
#[derive(Debug, Clone)]
pub struct VimState {
    pub input_state: InputState,
    pub last_edit_input_state: Option<InputState>,
    pub last_edit_action_command: Option<Command>,
    pub last_h_pos: i64,
    pub last_motion: Option<&'static str>,
    pub marks: HashMap<String, BookmarkId>,
    pub insert_mode: bool,
    pub insert_mode_return: bool,
    pub insert_mode_repeat: Option<i64>,
    pub visual_mode: bool,
    pub visual_line: bool,
    pub visual_block: bool,
    pub was_in_visual_block: bool,
    pub last_selection: Option<LastSelection>,
    pub last_pasted_text: Option<String>,
    pub sel_anchor: Pos,
    pub sel_head: Pos,
    pub expect_literal_next: bool,
    /// `vim.status`: the keys typed since the last command ended.
    pub status: String,
    /// `vim.mode` as the status line shows it (`"normal"`, `"visual block"`, ...).
    pub mode_label: String,
    /// `cm.state.overwrite`.
    pub overwrite: bool,
    pub insert_end: Option<BookmarkId>,
    /// `cm.on('change', onChange)` is registered (insert mode, not replaying).
    pub change_handler: bool,
    pub ex_mode: bool,
    pub bookmarks: Bookmarks,
    pub jump_list: JumpList,
    /// The query the search highlight shows (`searchState_.getOverlay()`), if any.
    pub highlight: Option<Query>,
    pub notification: Option<Notification>,
    pub notification_generation: u64,
    pub prompt: Option<Prompt>,
    /// `textwidth` set with `:set tw=`.
    pub textwidth: Option<i64>,
    /// `.` is replaying the last edit (its input state is written back).
    pub repeating: bool,
    /// `<C-o>` ran: the next finished command returns to insert mode.
    pub one_normal_pending: bool,
    /// The `:s///c` run waiting for `y`, `n`, `a`, `l` or `q`.
    pub replace_session: Option<Box<super::ex::ReplaceSession>>,
}

impl Default for VimState {
    fn default() -> Self {
        VimState {
            input_state: InputState::default(),
            last_edit_input_state: None,
            last_edit_action_command: None,
            last_h_pos: -1,
            last_motion: None,
            marks: HashMap::new(),
            insert_mode: false,
            insert_mode_return: false,
            insert_mode_repeat: None,
            visual_mode: false,
            visual_line: false,
            visual_block: false,
            was_in_visual_block: false,
            last_selection: None,
            last_pasted_text: None,
            sel_anchor: Pos::default(),
            sel_head: Pos::default(),
            expect_literal_next: false,
            status: String::new(),
            mode_label: "normal".into(),
            overwrite: false,
            insert_end: None,
            change_handler: false,
            ex_mode: false,
            bookmarks: Bookmarks::default(),
            jump_list: JumpList::default(),
            highlight: None,
            notification: None,
            notification_generation: 0,
            prompt: None,
            textwidth: None,
            repeating: false,
            one_normal_pending: false,
            replace_session: None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn delete_shifts_numbered_registers() {
        let mut r = RegisterController::default();
        r.push_text(None, "delete", "a\n", true, false);
        r.push_text(None, "delete", "b\n", true, false);
        assert_eq!(r.get_register(Some("1")).text(), "b\n");
        assert_eq!(r.get_register(Some("2")).text(), "a\n");
        r.push_text(None, "delete", "word", false, false);
        assert_eq!(r.get_register(Some("-")).text(), "word");
        assert_eq!(r.unnamed().text(), "word");
    }

    #[test]
    fn upper_case_register_appends() {
        let mut r = RegisterController::default();
        r.push_text(Some("a"), "yank", "x ", false, false);
        r.push_text(Some("A"), "yank", "y ", false, false);
        assert_eq!(r.get_register(Some("a")).text(), "x y ");
        assert_eq!(r.unnamed().text(), "x y ");
    }

    #[test]
    fn repeat_multiplies_prefix_and_motion_counts() {
        let mut s = InputState::default();
        s.push_repeat_digit("2");
        s.operator = Some("delete");
        s.push_repeat_digit("3");
        assert_eq!(s.get_repeat(), 6);
    }
}
