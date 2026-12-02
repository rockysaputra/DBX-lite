//! SQL language services shared by the editor and the grid condition inputs (P2.8 Task 6):
//! the semantic tokenizer and statement window ([`tokens`]), the semantic model ([`semantic`])
//! and completion ([`completion`]). Pure and synchronous: each call reads one statement window.

pub mod completion;
pub mod identifier_rules;
pub mod insert_hints;
pub mod intentions;
pub mod parameter_history;
pub mod parameters;
pub mod semantic;
pub mod signature;
pub mod snippets;
pub mod tokens;
pub mod variable_syntax;
pub mod variables;
