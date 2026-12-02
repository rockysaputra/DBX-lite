//! The argument grammar of one command (`RCP:288-435`): the documented `arguments` compiled into a small state
//! machine over `block`, `oneof`, `pure-token`, `optional`, `multiple`, `multiple_token`, enum values and tokens,
//! and the walk that lists the keywords valid after the arguments already typed. The command example
//! (`commandExample`, `RCP:144-181`) lives here too: it reads the same documented arguments.
//!
//! A token that is an empty string is no token (JS falsy), so an empty enum value becomes a plain value transition.

use std::collections::HashMap;

use super::{matches_prefix, ItemType, RedisCompletionItem};
use crate::query::rules::js_trim;
use crate::redis::docs::CommandArgument;

/// What a transition reports of its argument (`argument?.name/type/summary/since`).
#[derive(Clone, Debug)]
struct ArgMeta {
    name: String,
    ty: Option<String>,
    summary: Option<String>,
    since: Option<String>,
}

impl ArgMeta {
    fn of(argument: &CommandArgument) -> Self {
        ArgMeta {
            name: argument.name.clone(),
            ty: argument.ty.clone(),
            summary: argument.summary.clone(),
            since: argument.since.clone(),
        }
    }
}

#[derive(Clone, Debug)]
struct Transition {
    to: usize,
    token: Option<String>,
    /// Set on a token transition and on a plain value transition; an epsilon has neither.
    argument: Option<ArgMeta>,
}

#[derive(Debug, Default)]
pub struct ArgumentGrammar {
    start: usize,
    transitions: HashMap<usize, Vec<Transition>>,
}

struct Compiler {
    next_state: usize,
    transitions: HashMap<usize, Vec<Transition>>,
}

fn non_empty_upper(text: &str) -> Option<String> {
    let upper = text.to_uppercase();
    (!upper.is_empty()).then_some(upper)
}

impl Compiler {
    fn state(&mut self) -> usize {
        let state = self.next_state;
        self.next_state += 1;
        state
    }

    fn add(&mut self, from: usize, transition: Transition) {
        self.transitions.entry(from).or_default().push(transition);
    }

    fn epsilon(&mut self, from: usize, to: usize) {
        self.add(from, Transition { to, token: None, argument: None });
    }

    fn compile_sequence(&mut self, arguments: &[CommandArgument], start: usize, end: usize) {
        let mut from = start;
        for (index, argument) in arguments.iter().enumerate() {
            let to = if index == arguments.len() - 1 { end } else { self.state() };
            self.compile_argument(argument, from, to);
            from = to;
        }
        if arguments.is_empty() {
            self.epsilon(start, end);
        }
    }

    fn compile_content(&mut self, argument: &CommandArgument, start: usize, end: usize) {
        let ty = argument.ty.as_deref();
        if ty == Some("pure-token") {
            self.epsilon(start, end);
        } else if ty == Some("block") {
            self.compile_sequence(&argument.arguments, start, end);
        } else if ty == Some("oneof") {
            for child in &argument.arguments {
                self.compile_argument(child, start, end);
            }
        } else if !argument.enum_values.is_empty() {
            for value in &argument.enum_values {
                self.add(
                    start,
                    Transition { to: end, token: non_empty_upper(value), argument: Some(ArgMeta::of(argument)) },
                );
            }
        } else {
            self.add(start, Transition { to: end, token: None, argument: Some(ArgMeta::of(argument)) });
        }
    }

    fn token_of(argument: &CommandArgument) -> Option<String> {
        argument.token.as_deref().and_then(|token| (!token.is_empty()).then(|| token.to_uppercase()))
    }

    fn compile_core(&mut self, argument: &CommandArgument, start: usize, end: usize) {
        let Some(token) = Self::token_of(argument) else { return self.compile_content(argument, start, end) };
        let content_start = self.state();
        self.add(start, Transition { to: content_start, token: Some(token), argument: Some(ArgMeta::of(argument)) });
        self.compile_content(argument, content_start, end);
    }

    fn compile_argument(&mut self, argument: &CommandArgument, start: usize, end: usize) {
        if argument.optional {
            self.epsilon(start, end);
        }
        if !argument.multiple {
            self.compile_core(argument, start, end);
            return;
        }
        if let Some(token) = Self::token_of(argument) {
            if !argument.multiple_token && argument.ty.as_deref() != Some("pure-token") {
                let content_start = self.state();
                let repeated = self.state();
                self.add(
                    start,
                    Transition { to: content_start, token: Some(token), argument: Some(ArgMeta::of(argument)) },
                );
                self.compile_content(argument, content_start, repeated);
                self.epsilon(repeated, end);
                self.epsilon(repeated, content_start);
                return;
            }
        }
        let repeated = self.state();
        self.compile_core(argument, start, repeated);
        self.epsilon(repeated, end);
        self.epsilon(repeated, start);
    }
}

impl ArgumentGrammar {
    /// `argumentGrammar`.
    pub fn compile(arguments: &[CommandArgument]) -> Self {
        let mut compiler = Compiler { next_state: 0, transitions: HashMap::new() };
        let start = compiler.state();
        let end = compiler.state();
        compiler.compile_sequence(arguments, start, end);
        ArgumentGrammar { start, transitions: compiler.transitions }
    }

    fn outgoing(&self, state: usize) -> &[Transition] {
        self.transitions.get(&state).map_or(&[], Vec::as_slice)
    }

    /// The epsilon closure. A JS `Set` iterates in insertion order, so this keeps one.
    fn closure(&self, states: &[usize]) -> Vec<usize> {
        let mut result: Vec<usize> = states.to_vec();
        let mut pending: Vec<usize> = states.to_vec();
        while let Some(state) = pending.pop() {
            for transition in self.outgoing(state) {
                if transition.token.is_some() || transition.argument.is_some() || result.contains(&transition.to) {
                    continue;
                }
                result.push(transition.to);
                pending.push(transition.to);
            }
        }
        result
    }
}

/// `argumentTokenItems`: the keywords the grammar allows after `values`, matching `prefix`.
pub fn argument_token_items(
    grammar: &ArgumentGrammar,
    command_summary: Option<&str>,
    values: &[String],
    prefix: &str,
) -> Vec<RedisCompletionItem> {
    let mut active = grammar.closure(&[grammar.start]);
    for value in values {
        let upper = value.to_uppercase();
        let mut next: Vec<usize> = Vec::new();
        for &current in &active {
            for transition in grammar.outgoing(current) {
                let consumes = match &transition.token {
                    Some(token) => *token == upper,
                    None => transition.argument.is_some(),
                };
                if consumes && !next.contains(&transition.to) {
                    next.push(transition.to);
                }
            }
        }
        active = grammar.closure(&next);
        if active.is_empty() {
            return Vec::new();
        }
    }

    // A JS `Map`: a repeated token keeps its first position and takes the last value.
    let mut items: Vec<RedisCompletionItem> = Vec::new();
    for &current in &active {
        for transition in grammar.outgoing(current) {
            let Some(token) = &transition.token else { continue };
            if !matches_prefix(token, prefix) {
                continue;
            }
            let argument = transition.argument.as_ref();
            let since =
                argument.and_then(|a| a.since.as_deref()).filter(|s| !s.is_empty()).map(|s| format!("Since: {s}"));
            let info: Vec<String> = [
                argument.and_then(|a| a.summary.clone()).filter(|s| !s.is_empty()),
                command_summary.map(str::to_string).filter(|s| !s.is_empty()),
                since,
            ]
            .into_iter()
            .flatten()
            .collect();
            let detail: Vec<&str> = [argument.map(|a| a.name.as_str()), argument.and_then(|a| a.ty.as_deref())]
                .into_iter()
                .flatten()
                .filter(|part| !part.is_empty())
                .collect();
            let item = RedisCompletionItem {
                label: token.clone(),
                ty: ItemType::Keyword,
                detail: Some(detail.join(" · ")),
                info: (!info.is_empty()).then(|| info.join("\n")),
                summary: None,
                since: None,
                apply: Some(token.clone()),
                append_space: true,
                boost: 80,
            };
            match items.iter_mut().find(|existing| existing.label == *token) {
                Some(slot) => *slot = item,
                None => items.push(item),
            }
        }
    }
    items
}

// ---- command example ----

/// `argumentPlaceholder`: the name with each run of characters outside `[a-zA-Z0-9_-]` replaced by one `_`.
fn argument_placeholder(argument: &CommandArgument) -> String {
    let mut name = String::new();
    let mut in_run = false;
    for ch in js_trim(&argument.name).chars() {
        if ch.is_ascii_alphanumeric() || ch == '_' || ch == '-' {
            name.push(ch);
            in_run = false;
        } else if !in_run {
            name.push('_');
            in_run = true;
        }
    }
    if name.is_empty() {
        "value".to_string()
    } else {
        name
    }
}

fn example_arguments(arguments: &[CommandArgument]) -> Vec<String> {
    let mut result = Vec::new();
    for argument in arguments {
        if argument.optional {
            continue;
        }
        if argument.ty.as_deref() == Some("oneof") {
            if let Some(first) = argument.arguments.iter().find(|candidate| !candidate.optional) {
                result.extend(example_argument(first));
            }
            continue;
        }
        result.extend(example_argument(argument));
    }
    result
}

fn example_argument(argument: &CommandArgument) -> Vec<String> {
    if let Some(first) = argument.enum_values.first() {
        return vec![first.clone()];
    }
    let nested = if argument.arguments.is_empty() { Vec::new() } else { example_arguments(&argument.arguments) };
    let token = argument.token.as_deref().and_then(|token| non_empty_upper(js_trim(token)));
    if argument.ty.as_deref() == Some("pure-token") {
        return token.into_iter().collect();
    }
    match (token, nested.is_empty()) {
        (Some(token), false) => std::iter::once(token).chain(nested).collect(),
        (None, false) => nested,
        (Some(token), true) => vec![token, argument_placeholder(argument)],
        (None, true) => vec![argument_placeholder(argument)],
    }
}

/// `commandExample`: the command name and its required documented arguments, else `arg1..argN` (at most 8) from
/// the arity.
pub fn command_example(name: &str, arity: i64, arguments: &[CommandArgument]) -> String {
    let mut args = if arguments.is_empty() { Vec::new() } else { example_arguments(arguments) };
    if args.is_empty() && arity != 0 {
        let count = if arity > 0 { arity - 1 } else { -arity - 1 };
        args = (1..=count.clamp(0, 8)).map(|index| format!("arg{index}")).collect();
    }
    std::iter::once(name.to_string()).chain(args).collect::<Vec<_>>().join(" ")
}
