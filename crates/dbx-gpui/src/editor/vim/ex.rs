//! Ex commands (`exCommandDispatcher` and `exCommands` of codemirror-vim 6.3.0): line ranges,
//! `:s` (with the `c` confirmation), `:g` / `:v`, `:sort`, `:normal`, `:d`, `:j`, `:y`, `:set`,
//! `:map` and friends, `:marks`, `:registers`, `:noh`, `:w` (DBX's `saveSql`, QE:2530).

use super::dispatch::Cm;
use super::doc::{Pos, INF};
use super::search::{self, Query, SearchCursor};
use super::state::*;

/// The default ex command map (`defaultExCommandMap`): `(name, shortName)`.
const EX_COMMANDS: [(&str, Option<&str>); 37] = [
    ("colorscheme", Some("colo")),
    ("map", None),
    ("imap", Some("im")),
    ("nmap", Some("nm")),
    ("vmap", Some("vm")),
    ("omap", Some("om")),
    ("noremap", Some("no")),
    ("nnoremap", Some("nn")),
    ("vnoremap", Some("vn")),
    ("inoremap", Some("ino")),
    ("onoremap", Some("ono")),
    ("unmap", None),
    ("mapclear", Some("mapc")),
    ("nmapclear", Some("nmapc")),
    ("vmapclear", Some("vmapc")),
    ("imapclear", Some("imapc")),
    ("omapclear", Some("omapc")),
    ("write", Some("w")),
    ("undo", Some("u")),
    ("redo", Some("red")),
    ("set", Some("se")),
    ("setlocal", Some("setl")),
    ("setglobal", Some("setg")),
    ("sort", Some("sor")),
    ("substitute", Some("s")),
    ("startinsert", Some("start")),
    ("nohlsearch", Some("noh")),
    ("yank", Some("y")),
    ("delmarks", Some("delm")),
    ("marks", None),
    ("registers", Some("reg")),
    ("vglobal", Some("v")),
    ("delete", Some("d")),
    ("join", Some("j")),
    ("normal", Some("norm")),
    ("global", Some("g")),
    ("version", Some("ve")),
];

/// A matched ex command.
#[derive(Debug, Clone, PartialEq)]
enum ExCommand {
    Builtin(&'static str),
    User(UserExCommand),
}

impl ExCommand {
    fn name(&self) -> &str {
        match self {
            ExCommand::Builtin(n) => n,
            ExCommand::User(u) => &u.name,
        }
    }
}

/// `matchCommand_(commandName)`.
fn match_command(g: &VimGlobal, name: &str) -> Option<ExCommand> {
    let chars: Vec<char> = name.chars().collect();
    for i in (1..=chars.len()).rev() {
        let prefix: String = chars[..i].iter().collect();
        let found = if let Some(u) = g.user_ex_commands.iter().find(|u| u.name == prefix) {
            Some(ExCommand::User(u.clone()))
        } else if g.removed_ex_commands.iter().any(|r| r == &prefix) {
            None
        } else {
            EX_COMMANDS.iter().find(|(n, short)| short.unwrap_or(n) == prefix).map(|(n, _)| ExCommand::Builtin(n))
        };
        if let Some(command) = found {
            if command.name().starts_with(name) {
                return Some(command);
            }
        }
    }
    None
}

/// `CodeMirror.StringStream` over the command line.
struct Stream {
    chars: Vec<char>,
    pos: i64,
}

impl Stream {
    fn new(s: &str) -> Self {
        Stream { chars: s.chars().collect(), pos: 0 }
    }

    fn eol(&self) -> bool {
        self.pos >= self.chars.len() as i64
    }

    fn rest(&self) -> String {
        let len = self.chars.len() as i64;
        let start = if self.pos < 0 { (len + self.pos).max(0) } else { self.pos.min(len) };
        self.chars[start as usize..].iter().collect()
    }

    fn peek(&self) -> Option<char> {
        if self.pos < 0 {
            return None;
        }
        self.chars.get(self.pos as usize).copied()
    }

    fn next(&mut self) -> Option<char> {
        let c = self.peek()?;
        self.pos += 1;
        Some(c)
    }

    fn eat(&mut self, c: char) -> bool {
        if self.peek() == Some(c) {
            self.pos += 1;
            true
        } else {
            false
        }
    }

    fn eat_while(&mut self, c: char) {
        while self.eat(c) {}
    }

    fn back_up(&mut self, n: i64) {
        self.pos -= n;
    }

    /// `match(/^(\d+)/)`.
    fn match_digits(&mut self) -> Option<String> {
        let rest = self.rest();
        let digits: String = rest.chars().take_while(|c| c.is_ascii_digit()).collect();
        if digits.is_empty() {
            return None;
        }
        self.pos += digits.chars().count() as i64;
        Some(digits)
    }

    fn take_rest(&mut self) -> String {
        let rest = self.rest();
        self.pos = self.chars.len() as i64;
        rest
    }
}

/// The parsed command line (`params`).
#[derive(Debug, Clone, Default)]
struct Params {
    input: String,
    line: Option<i64>,
    line_end: Option<i64>,
    selection_line: Option<i64>,
    selection_line_end: Option<i64>,
    command_name: String,
    arg_string: Option<String>,
    args: Option<Vec<String>>,
    /// Run from `:g`: messages of `:s` are left out (`params.callback`).
    in_global: bool,
}

/// `exCommandDispatcher.processCommand(cm, input)`.
pub fn process_command(cm: &mut Cm, input: &str) {
    process_command_with(cm, input, false);
}

fn process_command_with(cm: &mut Cm, input: &str, in_global: bool) {
    let previous = cm.g.registers.get_register(Some(":")).text();
    cm.g.registers.get_register(Some(":")).set_text(input, false, false);
    let mut stream = Stream::new(input);
    let mut params = Params { input: input.to_string(), in_global, ..Default::default() };
    if let Err(e) = parse_input(cm, &mut stream, &mut params) {
        cm.show_confirm(format!("Error: {e}"), false);
        return;
    }
    if cm.vim.visual_mode {
        cm.exit_visual_mode(None);
    }
    let mut command_name: Option<String> = None;
    let mut command = None;
    if params.command_name.is_empty() {
        if params.line.is_some() {
            command_name = Some("move".into());
        }
    } else if let Some(c) = match_command(cm.g, &params.command_name) {
        command_name = Some(c.name().to_string());
        if matches!(c, ExCommand::Builtin("marks" | "registers")) {
            cm.g.registers.get_register(Some(":")).set_text(&previous, false, false);
        }
        parse_command_args(&mut stream, &mut params);
        if let ExCommand::User(u) = &c {
            if let Some(keys) = &u.to_keys {
                let name = format!(":{}", u.name);
                cm.do_key_to_key(keys, Some((&name, false)));
                return;
            }
            if let Some(to) = &u.to_input {
                let to = to.clone();
                process_command_with(cm, &to, in_global);
                return;
            }
        }
        command = Some(c);
    }
    let Some(name) = command_name else {
        cm.show_confirm(format!("Not an editor command \":{input}\""), false);
        return;
    };
    let _ = command;
    run(cm, &name, &mut params);
}

/// `parseInput_`.
fn parse_input(cm: &mut Cm, stream: &mut Stream, params: &mut Params) -> Result<(), String> {
    stream.eat_while(':');
    if stream.eat('%') {
        params.line = Some(cm.first_line());
        params.line_end = Some(cm.last_line());
    } else {
        params.line = parse_line_spec(cm, stream)?;
        if params.line.is_some() && stream.eat(',') {
            params.line_end = parse_line_spec(cm, stream)?;
        }
    }
    if params.line.is_none() {
        if cm.vim.visual_mode {
            params.selection_line = cm.get_mark_pos("<").map(|p| p.line);
            params.selection_line_end = cm.get_mark_pos(">").map(|p| p.line);
        } else {
            params.selection_line = Some(cm.doc.head().line);
        }
    } else {
        params.selection_line = params.line;
        params.selection_line_end = params.line_end;
    }
    let rest = stream.rest();
    // `/^(\w+|!!|@@|[!#&*<=>@~])/`
    let word: String = rest.chars().take_while(|c| c.is_ascii_alphanumeric() || *c == '_').collect();
    let name = if !word.is_empty() {
        word
    } else if rest.starts_with("!!") || rest.starts_with("@@") {
        rest[..2].to_string()
    } else if rest.chars().next().is_some_and(|c| "!#&*<=>@~".contains(c)) {
        rest.chars().next().map(String::from).unwrap_or_default()
    } else {
        rest.clone()
    };
    stream.pos += name.chars().count() as i64;
    params.command_name = name;
    Ok(())
}

/// `parseLineSpec_`.
fn parse_line_spec(cm: &mut Cm, stream: &mut Stream) -> Result<Option<i64>, String> {
    if let Some(digits) = stream.match_digits() {
        return Ok(Some(digits.parse::<i64>().unwrap_or(1) - 1));
    }
    match stream.next() {
        Some('.') => Ok(Some(parse_line_spec_offset(stream, cm.doc.head().line))),
        Some('$') => Ok(Some(parse_line_spec_offset(stream, cm.last_line()))),
        Some('\'') => {
            let name = stream.next().map(String::from).unwrap_or_default();
            let pos = cm.get_mark_pos(&name).ok_or_else(|| "Mark not set".to_string())?;
            Ok(Some(parse_line_spec_offset(stream, pos.line)))
        }
        Some('-' | '+') => {
            stream.back_up(1);
            Ok(Some(parse_line_spec_offset(stream, cm.doc.head().line)))
        }
        _ => {
            stream.back_up(1);
            Ok(None)
        }
    }
}

/// `parseLineSpecOffset_`.
fn parse_line_spec_offset(stream: &mut Stream, line: i64) -> i64 {
    let save = stream.pos;
    let sign = match stream.peek() {
        Some(c @ ('+' | '-')) => {
            stream.next();
            Some(c)
        }
        _ => None,
    };
    match stream.match_digits() {
        Some(digits) => {
            let n: i64 = digits.parse().unwrap_or(0);
            if sign == Some('-') {
                line - n
            } else {
                line + n
            }
        }
        None => {
            stream.pos = save;
            line
        }
    }
}

/// `parseCommandArgs_`.
fn parse_command_args(stream: &mut Stream, params: &mut Params) {
    if stream.eol() {
        return;
    }
    let arg = stream.take_rest();
    let args: Vec<String> = arg.trim().split_whitespace().map(String::from).collect();
    params.arg_string = Some(arg);
    if args.first().is_some_and(|a| !a.is_empty()) {
        params.args = Some(args);
    }
}

fn run(cm: &mut Cm, name: &str, params: &mut Params) {
    match name {
        "colorscheme" => {
            if params.args.is_none() {
                cm.show_confirm("", false);
            }
        }
        "map" => map(cm, params, None, false),
        "imap" => map(cm, params, Some(Context::Insert), false),
        "nmap" => map(cm, params, Some(Context::Normal), false),
        "vmap" => map(cm, params, Some(Context::Visual), false),
        "omap" => map(cm, params, Some(Context::OperatorPending), false),
        "noremap" => map(cm, params, None, true),
        "inoremap" => map(cm, params, Some(Context::Insert), true),
        "nnoremap" => map(cm, params, Some(Context::Normal), true),
        "vnoremap" => map(cm, params, Some(Context::Visual), true),
        "onoremap" => map(cm, params, Some(Context::OperatorPending), true),
        "unmap" => {
            let ok = params.args.as_ref().and_then(|a| a.first()).is_some_and(|lhs| unmap(cm.g, lhs, None));
            if !ok {
                cm.show_confirm(format!("No such mapping: {}", params.input), false);
            }
        }
        "mapclear" => mapclear(cm.g, None),
        "nmapclear" => mapclear(cm.g, Some(Context::Normal)),
        "vmapclear" => mapclear(cm.g, Some(Context::Visual)),
        "imapclear" => mapclear(cm.g, Some(Context::Insert)),
        "omapclear" => mapclear(cm.g, Some(Context::OperatorPending)),
        "move" => {
            let line = params.line.unwrap_or(0);
            let mut command = Command::motion(
                "",
                "moveToLineOrEdgeOfDocument",
                MotionArgs { explicit_repeat: true, linewise: true, ..Default::default() },
            );
            command.repeat_override = Some(line + 1);
            cm.process_command(command);
        }
        "set" => set(cm, params, None),
        "setlocal" => set(cm, params, Some("local")),
        "setglobal" => set(cm, params, Some("global")),
        "registers" => registers(cm, params),
        "marks" => marks(cm, params),
        "sort" => sort(cm, params),
        "vglobal" | "global" => global(cm, params),
        "normal" => normal(cm, params),
        "substitute" => substitute(cm, params),
        "startinsert" => {
            let keys = if params.arg_string.as_deref() == Some("!") { "A" } else { "i" };
            cm.do_key_to_key(keys, Some(("startinsert", true)));
        }
        "undo" => {
            cm.history(false);
        }
        "redo" => {
            cm.history(true);
        }
        "write" => cm.host.save(),
        "nohlsearch" => cm.vim.highlight = None,
        "yank" => {
            let line = cm.doc.head().line;
            let text = cm.get_line(line);
            cm.g.registers.push_text(Some("0"), "yank", &text, true, true);
        }
        "delete" => {
            let Some(line) = params.selection_line else { return };
            let line_end = params.selection_line_end.unwrap_or(line);
            let mut args = OperatorArgs { linewise: true, ..Default::default() };
            super::operators::operator(
                cm,
                "delete",
                &mut args,
                &[(Pos::new(line, 0), Pos::new(line_end + 1, 0))],
                Pos::new(line, 0),
                None,
            );
        }
        "join" => {
            let Some(line) = params.selection_line else { return };
            let line_end = params.selection_line_end.unwrap_or(line);
            cm.set_cursor(Pos::new(line, 0));
            let mut args = ActionArgs { repeat: line_end - line, ..Default::default() };
            super::operators::action(cm, "joinLines", &mut args);
        }
        "delmarks" => delmarks(cm, params),
        "version" => cm.show_confirm("Codemirror-vim version: 6.3.0", false),
        _ => {}
    }
}

fn map(cm: &mut Cm, params: &Params, ctx: Option<Context>, noremap: bool) {
    let Some(args) = params.args.as_ref().filter(|a| a.len() >= 2) else {
        cm.show_confirm(format!("Invalid mapping: {}", params.input), false);
        return;
    };
    define_map(cm.g, &args[0], &args[1], ctx, noremap);
}

/// `exCommandDispatcher.map(lhs, rhs, ctx, noremap)`.
pub fn define_map(g: &mut VimGlobal, lhs: &str, rhs: &str, ctx: Option<Context>, noremap: bool) {
    if lhs != ":" && lhs.starts_with(':') {
        let name = lhs[1..].to_string();
        g.user_ex_commands.retain(|u| u.name != name);
        if rhs != ":" && rhs.starts_with(':') {
            g.user_ex_commands.push(UserExCommand { name, to_input: Some(rhs[1..].to_string()), to_keys: None });
        } else {
            g.user_ex_commands.push(UserExCommand { name, to_input: None, to_keys: Some(rhs.to_string()) });
        }
        return;
    }
    let mut command = Command::key_to_key(lhs, rhs, ctx);
    command.noremap = noremap;
    g.keymap.insert(0, command);
}

/// `exCommandDispatcher.unmap(lhs, ctx)`.
fn unmap(g: &mut VimGlobal, lhs: &str, ctx: Option<Context>) -> bool {
    if lhs != ":" && lhs.starts_with(':') {
        let name = &lhs[1..];
        let before = g.user_ex_commands.len();
        g.user_ex_commands.retain(|u| u.name != name);
        return g.user_ex_commands.len() != before;
    }
    if let Some(i) = g.keymap.iter().position(|c| c.keys == lhs && c.context == ctx) {
        let user = g.keymap.len() - g.default_keymap_len;
        g.keymap.remove(i);
        if i >= user {
            g.default_keymap_len -= 1;
        }
        return true;
    }
    false
}

/// `vimApi.mapclear(ctx)`.
fn mapclear(g: &mut VimGlobal, ctx: Option<Context>) {
    let user_len = g.keymap.len() - g.default_keymap_len;
    let user: Vec<Command> = g.keymap.drain(..user_len).collect();
    let Some(ctx) = ctx else { return };
    for mapping in user.into_iter().rev() {
        if Some(ctx) == mapping.context {
            continue;
        }
        if mapping.context.is_some() {
            g.keymap.insert(0, mapping);
        } else {
            for other in [Context::Normal, Context::Insert, Context::Visual] {
                if other != ctx {
                    let mut m = mapping.clone();
                    m.context = Some(other);
                    g.keymap.insert(0, m);
                }
            }
        }
    }
}

/// `:set`.
fn set(cm: &mut Cm, params: &Params, scope: Option<&str>) {
    let Some(arg) = params.args.as_ref().and_then(|a| a.first()).cloned() else {
        cm.show_confirm(format!("Invalid mapping: {}", params.input), false);
        return;
    };
    let mut parts = arg.splitn(2, '=');
    let mut name = parts.next().unwrap_or("").to_string();
    let mut value: Option<String> = parts.next().map(String::from);
    let mut force_get = false;
    let mut force_toggle = false;
    if name.ends_with('?') {
        if value.is_some() {
            cm.show_confirm(
                format!("Error: Trailing characters: {}", params.arg_string.clone().unwrap_or_default()),
                false,
            );
            return;
        }
        name.pop();
        force_get = true;
    } else if name.ends_with('!') {
        name.pop();
        force_toggle = true;
    }
    let mut bool_value: Option<bool> = None;
    if value.is_none() && name.starts_with("no") && is_option(&name[2..]) {
        name = name[2..].to_string();
        bool_value = Some(false);
    }
    let canonical = match name.as_str() {
        "tw" => "textwidth".to_string(),
        "ft" => "filetype".to_string(),
        "lmap" => "langmap".to_string(),
        other => other.to_string(),
    };
    if !is_option(&canonical) {
        cm.show_confirm(format!("Unknown option: {name}"), false);
        return;
    }
    let is_boolean = canonical == "pcre";
    if is_boolean {
        if force_toggle {
            bool_value = Some(!cm.g.options.pcre);
        } else if bool_value.is_none() && value.is_none() {
            bool_value = Some(true);
        }
    }
    if (!is_boolean && value.is_none() && bool_value.is_none()) || force_get {
        let shown = match canonical.as_str() {
            "pcre" => format!(" {}pcre", if cm.g.options.pcre { "" } else { "no" }),
            "insertModeEscKeysTimeout" => format!("  {name}={}", cm.g.options.insert_mode_esc_keys_timeout),
            "textwidth" => format!("  {name}={}", cm.vim.textwidth.map_or("undefined".to_string(), |w| w.to_string())),
            _ => format!("  {name}=undefined"),
        };
        cm.show_confirm(shown, false);
        return;
    }
    match canonical.as_str() {
        "pcre" => {
            if let Some(v) = value.take() {
                cm.show_confirm(format!("Invalid argument: {name}={v}"), false);
                return;
            }
            if scope != Some("local") {
                cm.g.options.pcre = bool_value.unwrap_or(true);
            }
        }
        "insertModeEscKeysTimeout" => {
            if let Some(v) = value.and_then(|v| v.parse::<i64>().ok()) {
                cm.g.options.insert_mode_esc_keys_timeout = v;
            }
        }
        "textwidth" => {
            if let Some(v) = value.and_then(|v| v.parse::<f64>().ok()) {
                let column = v.round() as i64;
                if column > 1 && scope != Some("global") {
                    cm.vim.textwidth = Some(column);
                }
            }
        }
        _ => {}
    }
}

fn is_option(name: &str) -> bool {
    matches!(name, "pcre" | "insertModeEscKeysTimeout" | "textwidth" | "tw" | "filetype" | "ft" | "langmap" | "lmap")
}

fn registers(cm: &mut Cm, params: &Params) {
    let mut info = "----------Registers----------\n\n".to_string();
    match params.args.as_ref() {
        None => {
            let mut names: Vec<String> = cm.g.registers.registers.keys().cloned().collect();
            names.sort();
            for name in names {
                let text = cm.g.registers.registers[&name].text();
                if !text.is_empty() {
                    info.push_str(&format!("\"{name}    {text}\n"));
                }
            }
        }
        Some(args) => {
            for c in args.concat().chars() {
                let name = c.to_string();
                if !cm.g.registers.is_valid_register(Some(&name)) {
                    continue;
                }
                let text = cm.g.registers.registers.get(&name).map(Register::text).unwrap_or_default();
                info.push_str(&format!("\"{name}    {text}\n"));
            }
        }
    }
    cm.show_confirm(info, true);
}

fn marks(cm: &mut Cm, params: &Params) {
    let mut info = "-----------Marks-----------\nmark\tline\tcol\n\n".to_string();
    let mut names: Vec<String> = match params.args.as_ref() {
        None => cm.vim.marks.keys().cloned().collect(),
        Some(args) => args.concat().chars().map(String::from).collect(),
    };
    if params.args.is_none() {
        names.sort();
    }
    for name in names {
        if let Some(pos) = cm.vim.marks.get(&name).and_then(|id| cm.find_bookmark(*id)) {
            info.push_str(&format!("{name}\t{}\t{}\n", pos.line, pos.ch));
        }
    }
    cm.show_confirm(info, true);
}

fn delmarks(cm: &mut Cm, params: &Params) {
    let Some(arg) = params.arg_string.as_ref().map(|a| a.trim().to_string()).filter(|a| !a.is_empty()) else {
        cm.show_confirm("Argument required", false);
        return;
    };
    let chars: Vec<char> = arg.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        while i < chars.len() && chars[i].is_whitespace() {
            i += 1;
        }
        if i >= chars.len() {
            break;
        }
        let count = i;
        if !chars[i].is_ascii_alphabetic() {
            cm.show_confirm(format!("Invalid argument: {}", chars[count..].iter().collect::<String>()), false);
            return;
        }
        let sym = chars[i];
        i += 1;
        if i < chars.len() && chars[i] == '-' {
            i += 1;
            if i >= chars.len() || !chars[i].is_ascii_alphabetic() {
                cm.show_confirm(format!("Invalid argument: {}", chars[count..].iter().collect::<String>()), false);
                return;
            }
            let finish = chars[i];
            i += 1;
            if sym.is_ascii_lowercase() == finish.is_ascii_lowercase() {
                if sym as u32 >= finish as u32 {
                    cm.show_confirm(format!("Invalid argument: {}", chars[count..].iter().collect::<String>()), false);
                    return;
                }
                for c in sym as u32..=finish as u32 {
                    if let Some(id) = char::from_u32(c).and_then(|c| cm.vim.marks.remove(&c.to_string())) {
                        cm.vim.bookmarks.clear(id);
                    }
                }
            } else {
                cm.show_confirm(format!("Invalid argument: {sym}-"), false);
                return;
            }
        } else if let Some(id) = cm.vim.marks.remove(&sym.to_string()) {
            cm.vim.bookmarks.clear(id);
        }
    }
}

/// `:sort`.
fn sort(cm: &mut Cm, params: &Params) {
    let mut reverse = false;
    let mut ignore_case = false;
    let mut unique = false;
    let mut number: Option<&str> = None;
    let mut pattern: Option<Query> = None;
    if let Some(arg) = params.arg_string.as_ref() {
        let mut rest = arg.as_str();
        if let Some(r) = rest.strip_prefix('!') {
            reverse = true;
            rest = r;
        }
        if !rest.is_empty() {
            if !rest.starts_with(char::is_whitespace) {
                cm.show_confirm(format!("Invalid arguments: {arg}"), false);
                return;
            }
            let rest = rest.trim_start();
            let opts: String = rest.chars().take_while(|c| "dinuox".contains(*c)).collect();
            let after = rest[opts.len()..].trim_start();
            let (pat, tail) = if after.starts_with('/') {
                match after[1..].rfind('/') {
                    Some(end) => (Some(after[1..end + 1].to_string()), after[end + 2..].trim_start()),
                    None => (None, after),
                }
            } else {
                (None, after)
            };
            if !tail.is_empty() {
                cm.show_confirm(format!("Invalid arguments: {arg}"), false);
                return;
            }
            ignore_case = opts.contains('i');
            unique = opts.contains('u');
            let decimal = opts.contains('d') || opts.contains('n');
            let hex = opts.contains('x');
            let octal = opts.contains('o');
            if i32::from(decimal) + i32::from(hex) + i32::from(octal) > 1 {
                cm.show_confirm(format!("Invalid arguments: {arg}"), false);
                return;
            }
            number = if decimal {
                Some("decimal")
            } else if hex {
                Some("hex")
            } else if octal {
                Some("octal")
            } else {
                None
            };
            if let Some(p) = pat {
                match Query::new(&p, ignore_case) {
                    Ok(q) => pattern = Some(q),
                    Err(_) => return,
                }
            }
        }
    }
    let line_start = params.line.filter(|&l| l != 0).unwrap_or(cm.first_line());
    let line_end = params.line_end.filter(|&l| l != 0).or(params.line.filter(|&l| l != 0)).unwrap_or(cm.last_line());
    if line_start == line_end {
        return;
    }
    let cur_start = Pos::new(line_start, 0);
    let cur_end = Pos::new(line_end, cm.line_len(line_end));
    let text: Vec<String> = cm.doc.get_range(cur_start, cur_end).split('\n').map(String::from).collect();
    let number_re = match number {
        Some("decimal") => Some(regex::Regex::new(r"(-?)([\d]+)").expect("re")),
        Some("hex") => Some(regex::Regex::new(r"(?i)(-?)(?:0x)?([0-9a-f]+)").expect("re")),
        Some("octal") => Some(regex::Regex::new(r"([0-7]+)").expect("re")),
        _ => None,
    };
    let radix = match number {
        Some("hex") => 16,
        Some("octal") => 8,
        _ => 10,
    };
    let mut num_part: Vec<(String, String)> = Vec::new();
    let mut text_part: Vec<String> = Vec::new();
    if number.is_some() || pattern.is_some() {
        for line in &text {
            let matched = pattern.as_ref().and_then(|p| p.regex().find(line)).map(|m| m.as_str().to_string());
            if let Some(m) = matched.filter(|m| !m.is_empty()) {
                num_part.push((m, line.clone()));
            } else if number_re.as_ref().is_some_and(|re| re.is_match(line)) {
                num_part.push((line.clone(), line.clone()));
            } else {
                text_part.push(line.clone());
            }
        }
    } else {
        text_part = text.clone();
    }
    let number_of = |s: &str| -> Option<i64> {
        let re = number_re.as_ref()?;
        let caps = re.captures(s)?;
        let digits = if radix == 8 && number == Some("octal") {
            caps.get(1).map_or("", |m| m.as_str()).to_string()
        } else {
            format!("{}{}", caps.get(1).map_or("", |m| m.as_str()), caps.get(2).map_or("", |m| m.as_str()))
        };
        i64::from_str_radix(&digits.to_lowercase(), radix).ok()
    };
    let compare = |a: &str, b: &str| -> std::cmp::Ordering {
        let (a, b) = if reverse { (b, a) } else { (a, b) };
        let (a, b) = if ignore_case { (a.to_lowercase(), b.to_lowercase()) } else { (a.to_string(), b.to_string()) };
        match (number_of(&a), number_of(&b)) {
            (Some(x), Some(y)) => x.cmp(&y),
            _ => utf16_cmp(&a, &b),
        }
    };
    if pattern.is_some() {
        num_part.sort_by(|a, b| {
            let (x, y) = if reverse { (&b.0, &a.0) } else { (&a.0, &b.0) };
            let (x, y) = if ignore_case { (x.to_lowercase(), y.to_lowercase()) } else { (x.clone(), y.clone()) };
            utf16_cmp(&x, &y)
        });
    } else {
        num_part.sort_by(|a, b| compare(&a.0, &b.0));
    }
    if number.is_none() {
        text_part.sort_by(|a, b| compare(a, b));
    }
    let nums: Vec<String> = num_part.into_iter().map(|(_, line)| line).collect();
    let mut out: Vec<String> = if !reverse {
        text_part.into_iter().chain(nums).collect()
    } else {
        nums.into_iter().chain(text_part).collect()
    };
    if unique {
        out.dedup();
    }
    cm.replace_range(&out.join("\n"), cur_start, cur_end);
}

/// JavaScript string order as a total order (equal strings compare equal).
fn utf16_cmp(a: &str, b: &str) -> std::cmp::Ordering {
    a.encode_utf16().cmp(b.encode_utf16())
}

/// `:normal`.
fn normal(cm: &mut Cm, params: &Params) {
    let mut arg = params.arg_string.clone().unwrap_or_default();
    let mut noremap = false;
    if let Some(rest) = arg.strip_prefix('!') {
        arg = rest.to_string();
        noremap = true;
    }
    let arg = arg.trim_start().to_string();
    if arg.is_empty() {
        cm.show_confirm("Argument is required.", false);
        return;
    }
    if let Some(line) = params.line {
        let line_end = params.line_end.unwrap_or(line);
        for i in line..=line_end {
            cm.set_cursor(Pos::new(i, 0));
            cm.do_key_to_key(&arg, Some(("normal", noremap)));
            if cm.vim.insert_mode {
                cm.exit_insert_mode(true);
            }
        }
    } else {
        cm.do_key_to_key(&arg, Some(("normal", noremap)));
        if cm.vim.insert_mode {
            cm.exit_insert_mode(true);
        }
    }
}

/// `:global` / `:vglobal`.
fn global(cm: &mut Cm, params: &Params) {
    let Some(mut arg) = params.arg_string.clone().filter(|a| !a.is_empty()) else {
        cm.show_confirm("Regular Expression missing from global", false);
        return;
    };
    let mut inverted = params.command_name.starts_with('v');
    if arg.starts_with('!') && params.command_name.starts_with('g') {
        inverted = true;
        arg = arg[1..].to_string();
    }
    let line_start = params.line.unwrap_or(cm.first_line());
    let line_end = params.line_end.filter(|&l| l != 0).or(params.line.filter(|&l| l != 0)).unwrap_or(cm.last_line());
    let tokens = search::split_by_separator(&arg, '/');
    let mut regex_part = arg.clone();
    let mut cmd = String::new();
    if let Some(tokens) = tokens.filter(|t| !t.is_empty()) {
        regex_part = tokens[0].clone();
        cmd = tokens[1..].join("/");
    }
    if !regex_part.is_empty() && cm.update_search_query(&regex_part, true, true).is_err() {
        cm.show_confirm(format!("Invalid regex: {regex_part}"), false);
        return;
    }
    let Some(query) = cm.g.query.clone() else { return };
    let mut matched_lines = Vec::new();
    let mut matched_text = Vec::new();
    for i in line_start..=line_end {
        let line = cm.get_line(i);
        if query.test(&line) != inverted {
            if cmd.is_empty() {
                matched_text.push(line);
            } else {
                let at = cm.doc.line_start(i);
                matched_lines.push(cm.vim.bookmarks.set_tracked(at, 1, Track::After));
            }
        }
    }
    if cmd.is_empty() {
        cm.show_confirm(matched_text.join("\n"), false);
        return;
    }
    for id in matched_lines {
        let line = cm.vim.bookmarks.find(id).map(|o| cm.doc.pos_from_index(o));
        cm.vim.bookmarks.clear(id);
        let Some(pos) = line.filter(|p| p.ch == 0) else { continue };
        process_command_with(cm, &format!("{}{}", pos.line + 1, cmd), true);
    }
}

/// `:s`, `:substitute`.
fn substitute(cm: &mut Cm, params: &Params) {
    let arg = params.arg_string.clone().unwrap_or_default();
    let tokens = arg.chars().next().and_then(|sep| search::split_by_separator(&arg, sep)).unwrap_or_default();
    let mut regex_part = String::new();
    let mut replace_part: Option<String> = None;
    let mut trailing: Vec<String> = Vec::new();
    let tokens_ok = arg.chars().next().map_or(true, |sep| search::split_by_separator(&arg, sep).is_some());
    if !tokens.is_empty() && tokens_ok {
        regex_part = tokens[0].clone();
        if cm.g.options.pcre && !regex_part.is_empty() {
            if let Err(e) = Query::new(&regex_part, false) {
                cm.show_confirm(format!("SyntaxError: Invalid regular expression: /{regex_part}/: {e}"), false);
                return;
            }
            regex_part = search::regexp_source(&regex_part);
        }
        if let Some(part) = tokens.get(1) {
            let part = if cm.g.options.pcre { search::pcre_replace_part(part) } else { part.clone() };
            cm.g.last_substitute_replace_part = Some(part.clone());
            replace_part = Some(part);
        }
        trailing = tokens.get(2).map(|t| t.split(' ').map(String::from).collect()).unwrap_or_default();
    } else if !arg.is_empty() {
        cm.show_confirm("Substitutions should be of the form :s/pattern/replace/", false);
        return;
    }
    let mut confirm = false;
    let mut global = false;
    let mut count: Option<i64> = None;
    if let Some(flags) = trailing.first() {
        count = trailing.get(1).and_then(|c| c.parse::<i64>().ok()).filter(|&c| c != 0);
        if !flags.is_empty() {
            confirm = flags.contains('c');
            global = flags.contains('g');
            regex_part = format!("{regex_part}/{flags}");
        }
    }
    if !regex_part.is_empty() && cm.update_search_query(&regex_part, true, true).is_err() {
        cm.show_confirm(format!("Invalid regex: {regex_part}"), false);
        return;
    }
    let replace_part = replace_part.filter(|p| !p.is_empty()).or_else(|| cm.g.last_substitute_replace_part.clone());
    let Some(replace_with) = replace_part else {
        cm.show_confirm("No previous substitute regular expression", false);
        return;
    };
    let Some(query) = cm.g.query.clone() else { return };
    let mut line_start = params.line.unwrap_or_else(|| cm.doc.head().line);
    let mut line_end = params.line_end.filter(|&l| l != 0).unwrap_or(line_start);
    if line_start == cm.first_line() && line_end == cm.last_line() {
        line_end = INF;
    }
    if let Some(count) = count {
        line_start = line_end;
        line_end = line_start + count - 1;
    }
    let start = cm.clip_cursor_to_content(Pos::new(line_start, 0));
    let cursor = SearchCursor::new(cm.doc, &query, start);
    let mut session = ReplaceSession {
        cursor,
        query,
        global,
        line_start,
        line_end,
        replace_with,
        matches: 0,
        last_pos: None,
        modified_line: None,
        joined: false,
        done: false,
        quiet: params.in_global,
    };
    do_replace(cm, &mut session, confirm);
}

/// The state of one `doReplace` run.
#[derive(Debug, Clone)]
pub struct ReplaceSession {
    cursor: SearchCursor,
    query: Query,
    global: bool,
    line_start: i64,
    line_end: i64,
    replace_with: String,
    matches: i64,
    last_pos: Option<Pos>,
    modified_line: Option<i64>,
    joined: bool,
    done: bool,
    /// Run from `:g`: the final message is left out.
    quiet: bool,
}

impl ReplaceSession {
    fn replace(&mut self, cm: &mut Cm) {
        let Some(m) = self.cursor.current().cloned() else { return };
        let new_text = search::expand_replacement(&self.replace_with, &m.groups);
        let unmodified = self.cursor.to(cm.doc).map_or(0, |p| p.line);
        let from = cm.doc.pos_from_index(m.from);
        let to = cm.doc.pos_from_index(m.to);
        cm.replace_range(&new_text, from, to);
        let new_len = new_text.replace('\n', super::super::commands::line_break_for(cm.doc.text())).len();
        self.cursor.replaced(new_len);
        let modified = self.cursor.to(cm.doc).map_or(0, |p| p.line);
        self.modified_line = Some(modified);
        if self.line_end < INF {
            self.line_end += modified - unmodified;
        }
        self.joined = modified < unmodified;
    }

    fn find_next_valid_match(&mut self, cm: &Cm) -> bool {
        let last_match_to = self.last_pos.and(self.cursor.to(cm.doc));
        let mut found = self.cursor.find_next(cm.doc);
        if let Some(m) = &found {
            if m.from == m.to && last_match_to.is_some() && self.cursor.from(cm.doc) == last_match_to {
                found = self.cursor.find_next(cm.doc);
            }
        }
        if found.is_some() {
            self.matches += 1;
        }
        found.is_some()
    }

    fn next(&mut self, cm: &mut Cm) {
        while self.find_next_valid_match(cm) {
            let from = self.cursor.from(cm.doc).expect("match");
            if !(from.line >= self.line_start && from.line <= self.line_end) {
                break;
            }
            if !self.global && Some(from.line) == self.modified_line && !self.joined {
                continue;
            }
            let to = self.cursor.to(cm.doc).expect("match");
            cm.set_selection(from, to);
            self.last_pos = Some(from);
            self.done = false;
            return;
        }
        self.done = true;
    }

    fn stop(&mut self, cm: &mut Cm) {
        cm.vim.prompt = None;
        cm.vim.replace_session = None;
        if let Some(p) = self.last_pos {
            cm.set_cursor(p);
            cm.vim.ex_mode = false;
            cm.vim.last_h_pos = p.ch;
        }
        if !self.quiet && self.done {
            let suffix = if cm.g.options.pcre { " (set nopcre to use Vim regexps)" } else { "" };
            let found =
                if self.matches > 0 { format!("Found {} matches", self.matches) } else { "No matches found".into() };
            cm.show_confirm(format!("{found} for pattern: {}{suffix}", self.query), false);
        }
    }

    fn replace_all(&mut self, cm: &mut Cm) {
        while !self.done {
            self.replace(cm);
            self.next(cm);
        }
        self.stop(cm);
    }
}

/// `doReplace(cm, confirm, global, lineStart, lineEnd, searchCursor, query, replaceWith, callback)`.
fn do_replace(cm: &mut Cm, session: &mut ReplaceSession, confirm: bool) {
    cm.vim.ex_mode = true;
    session.next(cm);
    if session.done {
        let suffix = if cm.g.options.pcre { " (set nopcre to use vim regexps)" } else { "" };
        cm.show_confirm(format!("No matches for {}{suffix}", session.query), false);
        return;
    }
    if !confirm {
        session.replace_all(cm);
        return;
    }
    let prefix = format!("replace with {} (y/n/a/q/l)", session.replace_with);
    cm.vim.replace_session = Some(Box::new(session.clone()));
    cm.open_prompt(Prompt { kind: PromptKind::ReplaceConfirm, prefix, value: String::new(), desc: None });
}

/// A key while the `:s///c` prompt is open (`onPromptKeyDown`).
pub fn replace_confirm_key(cm: &mut Cm, key: &str) {
    let Some(mut session) = cm.vim.replace_session.take().map(|b| *b) else {
        cm.vim.prompt = None;
        return;
    };
    match key {
        "y" => {
            session.replace(cm);
            session.next(cm);
        }
        "n" => session.next(cm),
        "a" => {
            session.quiet = true;
            session.replace_all(cm);
            return;
        }
        "l" => {
            session.replace(cm);
            session.stop(cm);
            return;
        }
        "q" | "<Esc>" | "<C-c>" | "<C-[>" => {
            session.stop(cm);
            return;
        }
        _ => {}
    }
    if session.done {
        session.stop(cm);
        return;
    }
    cm.vim.replace_session = Some(Box::new(session));
}

/// The `:s` pattern being typed, for the live highlight (`onPromptKeyUp`).
pub fn substitute_preview_query(cm: &mut Cm, input: &str) -> Option<Query> {
    let mut stream = Stream::new(input);
    let mut params = Params::default();
    parse_input(cm, &mut stream, &mut params).ok()?;
    if params.command_name != "s" {
        return None;
    }
    match_command(cm.g, &params.command_name)?;
    parse_command_args(&mut stream, &mut params);
    let arg = params.arg_string?;
    let rest: String = arg.chars().skip(1).collect();
    search::parse_query(&rest, true, true).ok().flatten()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn short_names_resolve() {
        let g = VimGlobal::default();
        assert_eq!(match_command(&g, "w"), Some(ExCommand::Builtin("write")));
        assert_eq!(match_command(&g, "write"), Some(ExCommand::Builtin("write")));
        assert_eq!(match_command(&g, "noh"), Some(ExCommand::Builtin("nohlsearch")));
        assert_eq!(match_command(&g, "sort"), Some(ExCommand::Builtin("sort")));
        assert_eq!(match_command(&g, "normal"), Some(ExCommand::Builtin("normal")));
        assert_eq!(match_command(&g, "s"), Some(ExCommand::Builtin("substitute")));
        assert_eq!(match_command(&g, "xyz"), None);
    }
}
