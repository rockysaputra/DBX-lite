#!/usr/bin/env node
// Records how the Vue/CodeMirror query editor edits text, as replayable cases for the GPUI
// editor (crates/dbx-gpui/tests/editor_parity.rs). The behavior comes from the real
// CodeMirror packages and DBX's own editor modules, wired the way QueryEditor.vue wires them:
//
// - Enter: QueryEditor's high-precedence `Enter` binding (`handleEnter`) ends in
//   `insertQueryEditorNewline(view, insertNewlineKeepIndent, props.databaseType)`
//   (lib/editor/queryEditorNewline.ts). The default keymap's `insertNewlineAndIndent` never
//   runs for a plain Enter. Recorded with no database type (the editor's auto-detect mode).
// - Shift+Enter: the `insertLineBelow` shortcut (default Shift+Enter, QueryEditor.vue:1140,
//   :2308). The function is local to the SFC, so `insertLineBelow` below is a verbatim copy.
// - Typing: for `'`, the `Prec.highest` keymap `handleSqlSingleQuote` (QueryEditor.vue:1034,
//   :6504; decision from lib/sql/sqlQuoteCaret.ts `resolveSqlSingleQuoteKeyAction`, imported).
//   Then the `Prec.highest` quote-skip input handler (QueryEditor.vue:6474), then
//   `closeBrackets()` (only when `EditorSettings.autoCloseBrackets`), then plain insertion
//   with `indentOnInput()` active.
// - Folding: `foldable()` per line with `sql()` and DBX's `sqlBlockFoldService`.
//
//   TSX_TSCONFIG_PATH=apps/desktop/tsconfig.json node --import tsx scripts/gpui/editor-parity.mjs [--check]
import { existsSync, readFileSync, writeFileSync } from "node:fs";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath, pathToFileURL } from "node:url";
import { EditorSelection, EditorState } from "@codemirror/state";
import { sql } from "@codemirror/lang-sql";
import { ensureSyntaxTree, foldable, indentOnInput } from "@codemirror/language";
import { closeBrackets, insertBracket } from "@codemirror/autocomplete";
import { insertNewlineKeepIndent } from "@codemirror/commands";
import { compactJson } from "./compact-json.mjs";
import { groupSpecCalls, installSpecRecorder, runSpecs, toFixtureValue } from "./spec-recorder.mjs";
import { readCurrent } from "./check-source.mjs";

const root = resolve(dirname(fileURLToPath(import.meta.url)), "../..");
export const OUTPUT = join(root, "crates/dbx-gpui/tests/fixtures/editor-parity.json");

/** Seed documents. ASCII only, so JS (UTF-16) offsets equal Rust byte offsets. */
export const SEEDS = {
  select: "SELECT a,\n  b\nFROM t;",
  beginEnd: "BEGIN\n  SELECT 1;\nEND;",
  cte: "WITH recent AS (\n  SELECT id, name\n  FROM users\n  WHERE active = 1\n)\nSELECT *\nFROM recent;",
  nestedParens: "SELECT *\nFROM t\nWHERE id IN (\n  SELECT id\n  FROM u\n  WHERE x IN (\n    SELECT 1\n  )\n);",
  script: "SELECT 1;\nSELECT a,\n  b\nFROM t;\n\nUPDATE t\nSET a = 1\nWHERE id = 2;",
  union: "SELECT a\nFROM t\nUNION ALL\nSELECT b\nFROM u;",
  caseExpr: "SELECT\n  CASE\n    WHEN a = 1 THEN 'x'\n    ELSE 'y'\n  END AS label\nFROM t;",
  blockComment: "/* report\n   query */\nSELECT 1;",
  restLike: "DELETE FROM t\nWHERE id = 1;\nSELECT 1;",
  procedure: "CREATE PROCEDURE p()\nBEGIN\n  IF x THEN\n    SELECT 1;\n  END IF;\nEND;",
};

/** Extra Enter positions beyond "end of every seed line": `[name, doc, cursor]`. */
const ENTER_EXTRA = [
  ["trailing spaces after terminator", "  SELECT 1;   ", 14],
  ["semicolon inside string", "  SELECT ';'", 12],
  ["semicolon inside line comment", "  -- unfinished note;", 21],
  ["comment after finished statement", "SELECT 1;\n  -- trailing note;", 29],
  ["cursor inside indentation", "SELECT\n    a", 9],
  ["cursor mid line", "SELECT a FROM t", 9],
  ["between parentheses", "SELECT count(", 13],
  ["inside empty parens", "  SELECT f()", 11],
  ["lone semicolon", ";", 1],
  ["unterminated statement", "SELECT\n  *\nFROM\n  users", 23],
];

/** Typing cases: `[name, doc, cursor, op, before?, settings?]`. */
const TYPE_CASES = [
  ["paren at end", "SELECT count", 12, "type:("],
  ["paren before space", "SELECT  FROM t", 7, "type:("],
  ["paren before word", "SELECT x", 7, "type:("],
  ["paren before close paren", "SELECT f()", 9, "type:("],
  ["paren before semicolon", "SELECT ;", 7, "type:("],
  ["paren before comma", "SELECT a,b", 8, "type:("],
  ["close paren over auto-inserted", "SELECT count", 12, "type:)", ["type:("]],
  ["single quote at end", "SELECT ", 7, "type:'"],
  ["single quote after word", "SELECT a", 8, "type:'"],
  ["single quote before word", "SELECT a", 7, "type:'"],
  ["single quote before close paren", "SELECT f()", 9, "type:'"],
  ["single quote inside string", "SELECT 'ab  cd'", 11, "type:'"],
  ["single quote over auto-inserted", "SELECT ", 7, "type:'", ["type:'"]],
  ["single quote over existing quote", "SELECT 'abc'", 11, "type:'"],
  ["double quote at end", "SELECT ", 7, 'type:"'],
  ["double quote after word", "SELECT a", 8, 'type:"'],
  ["double quote over auto-inserted", "SELECT ", 7, 'type:"', ['type:"']],
  ["backtick at end", "SELECT ", 7, "type:`"],
  ["bracket at end", "SELECT ", 7, "type:["],
  ["brace at end", "SELECT ", 7, "type:{"],
  ["auto-close off: paren", "SELECT count", 12, "type:(", undefined, { autoCloseBrackets: false }],
  ["auto-close off: single quote", "SELECT ", 7, "type:'", undefined, { autoCloseBrackets: false }],
  ["single quote after closed string", "SELECT 'it'", 11, "type:'"],
  ["single quote after empty string", "SELECT ''", 9, "type:'"],
  ["single quote after quote before word", "SELECT 'x", 8, "type:'"],
  ["auto-close off: single quote after closed string", "SELECT 'it'", 11, "type:'", undefined, { autoCloseBrackets: false }],
];

/** Shift+Enter cases: `[name, doc, cursor]`. */
const SHIFT_ENTER_CASES = [
  ["shift-enter mid line", "SELECT a FROM t", 9],
  ["shift-enter keeps indent", "SELECT\n    a,\n  b", 11],
  ["shift-enter after terminator", "  SELECT 1;", 11],
  ["shift-enter at line start", "SELECT 1;\nSELECT 2;", 10],
];

function baseState(doc, cursor, { autoCloseBrackets = true } = {}) {
  const state = EditorState.create({
    doc,
    selection: { anchor: cursor },
    extensions: [sql(), indentOnInput(), autoCloseBrackets ? closeBrackets() : []],
  });
  ensureSyntaxTree(state, state.doc.length, 5000);
  return state;
}

/** QueryEditor.vue's Enter: `handleEnter` -> `insertQueryEditorNewline(view, insertNewlineKeepIndent)`. */
function pressEnter(state, insertQueryEditorNewline) {
  let next = state;
  const view = {
    get state() {
      return next;
    },
    dispatch(tr) {
      next = tr.state;
    },
  };
  if (!insertQueryEditorNewline(view, insertNewlineKeepIndent, undefined)) throw new Error("Enter not handled");
  return next;
}

/** QueryEditor.vue `insertLineBelow` (Shift+Enter), copied verbatim apart from the view shim. */
function insertLineBelow(state) {
  const line = state.doc.lineAt(state.selection.main.head);
  const indentation = line.text.match(/^\s*/)?.[0] ?? "";
  const insertion = `\n${indentation}`;
  const cursor = line.to + insertion.length;
  return state.update({
    changes: { from: line.to, to: line.to, insert: insertion },
    selection: { anchor: cursor },
    userEvent: "input.insertLineBelow",
  }).state;
}

/** QueryEditor.vue `handleSqlSingleQuote` (Prec.highest keymap for `'`); null when it passes. */
function handleSqlSingleQuote(state, autoCloseBrackets, resolveSqlSingleQuoteKeyAction) {
  const actionAt = (position) =>
    resolveSqlSingleQuoteKeyAction({
      previousChar: position > 0 ? state.doc.sliceString(position - 1, position) : "",
      nextChar: position < state.doc.length ? state.doc.sliceString(position, position + 1) : "",
      autoCloseBrackets,
    });
  if (state.selection.ranges.some((range) => !range.empty)) return null;
  if (state.selection.ranges.some((range) => actionAt(range.from) === "pass")) return null;
  const transaction = state.changeByRange((range) => {
    const nextRange = EditorSelection.cursor(range.from + 1);
    if (actionAt(range.from) !== "insertEscapedQuote") return { range: nextRange };
    return { changes: { from: range.from, insert: "'" }, range: nextRange };
  });
  return state.update(transaction, { userEvent: "input.type" }).state;
}

/** One typed character through QueryEditor's key and input handler chain. */
function typeChar(state, ch, autoCloseBrackets, deps) {
  if (ch === "'") {
    const handled = handleSqlSingleQuote(state, autoCloseBrackets, deps.resolveSqlSingleQuoteKeyAction);
    if (handled) return handled;
  }
  // Prec.highest quote-skip handler (QueryEditor.vue:6474); active whatever the setting.
  if (ch === "'" || ch === '"' || ch === "`") {
    const pos = state.selection.main.head;
    const next = state.doc.sliceString(pos, pos + 1);
    const prev = pos > 0 ? state.doc.sliceString(pos - 1, pos) : "";
    if (next === ch && prev !== ch) return state.update({ selection: { anchor: pos + 1 }, scrollIntoView: true }).state;
  }
  if (autoCloseBrackets) {
    const tr = insertBracket(state, ch);
    if (tr) return tr.state;
  }
  return state.update(state.replaceSelection(ch), { scrollIntoView: true, userEvent: "input.type" }).state;
}

function applyOp(state, op, settings, deps) {
  if (op === "enter") return pressEnter(state, deps.insertQueryEditorNewline);
  if (op === "shiftEnter") return insertLineBelow(state);
  if (op.startsWith("type:")) return typeChar(state, op.slice(5), settings.autoCloseBrackets !== false, deps);
  throw new Error(`unknown op ${op}`);
}

function foldRanges(doc, sqlBlockFoldService) {
  const state = EditorState.create({ doc, extensions: [sql(), sqlBlockFoldService] });
  ensureSyntaxTree(state, state.doc.length, 5000);
  const ranges = [];
  for (let n = 1; n <= state.doc.lines; n++) {
    const line = state.doc.line(n);
    const range = foldable(state, line.from, line.to);
    if (range) ranges.push([n, state.doc.lineAt(range.to).number]);
  }
  return ranges;
}

function assertAscii(name, doc) {
  if (!/^[\x00-\x7f]*$/.test(doc)) throw new Error(`${name}: seeds must be ASCII (offsets are compared as bytes)`);
}

export async function buildFixture() {
  // P2.8 Task 9: the spec recorder must wrap the Vue modules before their first import.
  installSpecRecorder(EDITING_RECORDED);
  const { insertQueryEditorNewline } = await import(pathToFileURL(join(root, "apps/desktop/src/lib/editor/queryEditorNewline.ts")).href);
  const { sqlBlockFoldService } = await import(pathToFileURL(join(root, "apps/desktop/src/lib/editor/codemirrorSqlBlockFolding.ts")).href);
  const { resolveSqlSingleQuoteKeyAction } = await import(pathToFileURL(join(root, "apps/desktop/src/lib/sql/sqlQuoteCaret.ts")).href);
  const deps = { insertQueryEditorNewline, resolveSqlSingleQuoteKeyAction };
  const cases = [];

  const record = (name, doc, cursor, op, before = [], settings = {}) => {
    assertAscii(name, doc);
    let state = baseState(doc, cursor, settings);
    for (const step of before) state = applyOp(state, step, settings, deps);
    const start = { doc: state.doc.toString(), cursor: state.selection.main.head };
    state = applyOp(state, op, settings, deps);
    cases.push({
      name,
      doc,
      cursor,
      ...(before.length ? { before } : {}),
      ...(Object.keys(settings).length ? { settings } : {}),
      op,
      ...(before.length ? { start } : {}),
      expectedDoc: state.doc.toString(),
      expectedCursor: state.selection.main.head,
    });
  };

  for (const [seed, doc] of Object.entries(SEEDS)) {
    const lines = doc.split("\n");
    let offset = 0;
    lines.forEach((line, index) => {
      offset += line.length;
      record(`enter ${seed} line ${index + 1} end`, doc, offset, "enter");
      offset += 1;
    });
  }
  for (const [name, doc, cursor] of ENTER_EXTRA) record(`enter ${name}`, doc, cursor, "enter");
  for (const [name, doc, cursor] of SHIFT_ENTER_CASES) record(name, doc, cursor, "shiftEnter");
  for (const [name, doc, cursor, op, before, settings] of TYPE_CASES) record(name, doc, cursor, op, before, settings);
  for (const [seed, doc] of Object.entries(SEEDS)) {
    cases.push({ name: `folds ${seed}`, doc, op: "foldRanges", foldRanges: foldRanges(doc, sqlBlockFoldService) });
  }
  const editing = await buildEditingFixtures();
  const vimFixture = await buildVimFixture();
  const { calls, summary } = await runSpecs(EDITING_SPECS);
  const { specCalls, skippedLarge, maxCallBytes } = groupSpecCalls(calls);
  return toFixtureValue({ generatedBy: "scripts/gpui/editor-parity.mjs", cases, ...editing, vim: vimFixture, specSummary: { specs: summary, maxCallBytes, skippedLarge }, specCalls });
}

// ---------------------------------------------------------------- P2.8 Task 9 (Ruling Q3, R9)
// Editing commands, search, occurrences, extend selection, line breaks and vim, recorded from the
// CodeMirror commands QueryEditor.vue binds (shortcut table QE:2287-2336) on a real `EditorState`
// built with QE's extensions (QE:6189-6190 comment tokens and word chars, QE:6454
// allowMultipleSelections, QE:2550 indentUnit from the formatter's tabWidth/useTabs, lang-sql with
// createDbxCodeMirrorSqlDialect). Selections are `[anchor, head]` pairs plus `main`.

const EDITING_RECORDED = {
  "lib/editor/queryEditorLineComment.ts": ["queryEditorLineCommentToken", "queryEditorCommentTokens", "queryEditorWordLanguageData"],
  "lib/sql/sqlSelectionCase.ts": ["convertSqlSelectionCase"],
  "lib/sql/sqlInListPaste.ts": ["buildSqlInConditionFromPasteSource", "sqlInConditionNeedsListOnly", "insertTextForSqlInCondition"],
  "lib/editor/editorSearchSelection.ts": ["isSearchAddSelectionModifier", "findSearchMatch"],
  "lib/naming/namingStyleConverter.ts": ["convertToNextNamingStyle"],
};
// queryEditorExtendSelection.spec drives views (opaque) and the selection-range helpers take
// whole-document analyses; `extendSelection` covers that path instead.
const EDITING_SPECS = [
  "lib/__tests__/editor/queryEditorLineComment.spec.ts",
  "lib/__tests__/sql/sqlSelectionCase.spec.ts",
  "lib/__tests__/sql/sqlInListPaste.spec.ts",
  "lib/__tests__/editor/editorSearchSelection.spec.ts",
  "lib/naming/__tests__/namingStyleConverter.spec.ts",
];

/** ASCII seed documents for the editing commands. */
const EDIT_DOCS = {
  select: "SELECT id,\n  name\nFROM users\nWHERE id = 1;",
  indented: "  SELECT a\n    FROM t\n\tWHERE x",
  blanks: "SELECT 1;\n\n\nSELECT 2;\n   \nSELECT 3;\n",
  comments: "-- SELECT 1;\n-- SELECT 2;\nSELECT 3;",
  mixed: "SELECT 'it''s' AS s, \"Col\" FROM t -- note\nWHERE a = 'X' /* keep */;",
  oneLine: "select a from t where b = 1",
  block: "/* SELECT 1; */\nSELECT 2;",
  joins: "SELECT a,\n       b,\n\n       c\nFROM t;",
};

/** `[name, doc, selection]` where selection is [[anchor, head], …]. */
function editSelections(docName, doc) {
  const lines = doc.split("\n");
  const lineStart = (n) => lines.slice(0, n).reduce((sum, l) => sum + l.length + 1, 0);
  const out = [
    ["cursor at start", [[0, 0]]],
    ["cursor mid first line", [[Math.min(3, doc.length), Math.min(3, doc.length)]]],
    ["cursor at end", [[doc.length, doc.length]]],
    ["whole document", [[0, doc.length]]],
  ];
  if (lines.length > 1) {
    out.push(["second line cursor", [[lineStart(1) + 1, lineStart(1) + 1]]]);
    out.push(["first two lines", [[0, lineStart(1) + 2]]]);
    out.push(["backward over lines", [[lineStart(Math.min(2, lines.length - 1)) + 1, 1]]]);
    out.push(["two cursors", [[1, 1], [lineStart(1) + 1, lineStart(1) + 1]]]);
  }
  return out.map(([name, sel]) => [`${docName}: ${name}`, doc, sel]);
}

function makeEditState(deps, doc, selection, { db, indent = "  ", main = 0 } = {}) {
  const { EditorState: State, EditorSelection: Sel, Prec } = deps.state;
  const dialectName = deps.codeMirrorSqlDialect(db);
  return State.create({
    doc,
    selection: Sel.create(
      selection.map(([a, h]) => Sel.range(a, h)),
      main,
    ),
    extensions: [
      deps.langSql.sql({ dialect: deps.createDbxCodeMirrorSqlDialect(deps.langSql, dialectName, db) }),
      Prec.highest(State.languageData.of(() => [{ commentTokens: deps.queryEditorCommentTokens(db) }])),
      Prec.highest(State.languageData.of(() => deps.queryEditorWordLanguageData(db))),
      State.allowMultipleSelections.of(true),
      deps.language.indentUnit.of(indent),
    ],
  });
}

/**
 * A `{state, dispatch}` view: dispatch takes a Transaction (state commands) or a spec (view helpers).
 * `deleteLine` asks the view for `moveVertically`; without layout this is its unwrapped monospace
 * equivalent (same visual column on the next/previous line, tabs at the state's tabSize, doc start/end
 * past the first/last line). Cases that reach it carry `layout: "unwrapped"`.
 */
let CM_STATE = null;
function fakeView(state, cmState = CM_STATE) {
  const view = {
    state,
    lineWrapping: false,
    usedLayout: false,
    dispatch(trOrSpec) {
      view.state = trOrSpec && trOrSpec.state && trOrSpec.startState ? trOrSpec.state : view.state.update(trOrSpec).state;
    },
    moveVertically(range, forward) {
      view.usedLayout = true;
      const { EditorSelection: Sel, countColumn, findColumn } = cmState;
      const st = view.state;
      const line = st.doc.lineAt(range.head);
      const goal = range.goalColumn ?? countColumn(line.text.slice(0, range.head - line.from), st.tabSize);
      const target = line.number + (forward ? 1 : -1);
      if (target < 1) return Sel.cursor(0);
      if (target > st.doc.lines) return Sel.cursor(st.doc.length);
      const next = st.doc.line(target);
      return Sel.cursor(next.from + findColumn(next.text, goal, st.tabSize), undefined, undefined, goal);
    },
  };
  return view;
}

const selectionOf = (state) => ({ ranges: state.selection.ranges.map((r) => [r.anchor, r.head]), main: state.selection.mainIndex });

async function buildEditingFixtures() {
  const state = await import("@codemirror/state");
  CM_STATE = state;
  const commands = await import("@codemirror/commands");
  const search = await import("@codemirror/search");
  const language = await import("@codemirror/language");
  const langSql = await import("@codemirror/lang-sql");
  const v = (p) => import(pathToFileURL(join(root, "apps/desktop/src", p)).href);
  const { queryEditorCommentTokens, queryEditorWordLanguageData, queryEditorLineCommentToken } = await v("lib/editor/queryEditorLineComment.ts");
  const { createDbxCodeMirrorSqlDialect } = await v("lib/editor/codemirrorSqlDialect.ts");
  const { codeMirrorSqlDialect, codeMirrorSqlDialectForConnection } = await v("lib/database/jdbcDialect.ts");
  const { joinQueryEditorLines } = await v("lib/editor/queryEditorJoinLines.ts");
  const { blankLineDeletionChanges } = await v("lib/editor/queryEditorTextEdits.ts");
  const { convertSqlSelectionCase } = await v("lib/sql/sqlSelectionCase.ts");
  const { convertToNextNamingStyle } = await v("lib/naming/namingStyleConverter.ts");
  const inList = await v("lib/sql/sqlInListPaste.ts");
  const { supportsSqlInListPaste, supportsQueryEditorBlockComments } = await v("lib/database/databaseFeatureSupport.ts");
  const searchQuery = await v("lib/editor/editorSearchQuery.ts");
  const searchSelection = await v("lib/editor/editorSearchSelection.ts");
  const occurrence = await v("lib/editor/queryEditorOccurrenceSelection.ts");
  const { extendQueryEditorSelection } = await v("lib/editor/queryEditorExtendSelection.ts");
  const { insertQueryEditorNewline } = await v("lib/editor/queryEditorNewline.ts");
  const { DATABASE_TYPES } = await v("types/generated/databaseTypes.ts");
  const { sfcScript, sfcDeclaration, evalSfcDeclaration, sha256 } = await import("./parity-harness.mjs");
  const deps = { state, language, langSql, createDbxCodeMirrorSqlDialect, codeMirrorSqlDialect, queryEditorCommentTokens, queryEditorWordLanguageData };
  const qe = sfcScript("components/editor/QueryEditor.vue");
  const behaviorDialect = (db) => {
    const syntax = codeMirrorSqlDialectForConnection(db ? { db_type: db } : undefined);
    const dialect = codeMirrorSqlDialect(db);
    return syntax === "clickhouse" ? dialect : (syntax ?? dialect);
  };
  const runCommand = (command, doc, selection, opts) => {
    const view = fakeView(makeEditState(deps, doc, selection, opts));
    const handled = command(view);
    return { handled, expectedDoc: view.state.doc.toString(), expectedSelection: selectionOf(view.state), ...(view.usedLayout ? { layout: "unwrapped" } : {}) };
  };

  // comments: toggleLineComment (Mod+/), toggleBlockComment (Shift+Alt+A, gated by supportsQueryEditorBlockComments)
  const comments = [];
  for (const [docName, doc] of Object.entries(EDIT_DOCS)) {
    for (const [name, d, sel] of editSelections(docName, doc)) {
      for (const db of [undefined, "mongodb"]) {
        comments.push({ name: `line ${name}${db ? ` (${db})` : ""}`, command: "toggleLineComment", dbType: db ?? null, lineToken: queryEditorLineCommentToken(db), doc: d, selection: { ranges: sel, main: 0 }, ...runCommand(commands.toggleLineComment, d, sel, { db }) });
      }
      const blockSupported = supportsQueryEditorBlockComments(undefined);
      comments.push({ name: `block ${name}`, command: "toggleBlockComment", dbType: null, supported: blockSupported, doc: d, selection: { ranges: sel, main: 0 }, ...runCommand(commands.toggleBlockComment, d, sel, {}) });
    }
  }
  const blockCommentSupport = [...DATABASE_TYPES, null].map((db) => ({ dbType: db, supported: supportsQueryEditorBlockComments(db ?? undefined), lineToken: queryEditorLineCommentToken(db ?? undefined) }));

  // line commands (QE:2306-2316)
  const insertLineBelowSource = sfcDeclaration(qe, "insertLineBelow", "QueryEditor.vue");
  const LINE_COMMANDS = {
    joinLines: joinQueryEditorLines,
    duplicateLine: commands.copyLineDown,
    deleteLine: commands.deleteLine,
    moveLineUp: commands.moveLineUp,
    moveLineDown: commands.moveLineDown,
    copyLineUp: commands.copyLineUp,
    copyLineDown: commands.copyLineDown,
    indentMore: commands.indentMore,
    indentLess: commands.indentLess,
    insertLineBelow: (view) => {
      const fn = evalSfcDeclaration(insertLineBelowSource, "insertLineBelow", { props: { readOnly: false } }, "QueryEditor.vue");
      return fn(view);
    },
    deleteEmptyLines: (view) => {
      const changes = blankLineDeletionChanges(view.state.doc, view.state.selection.main);
      if (changes.length === 0) return false;
      view.dispatch({ changes, scrollIntoView: true });
      return true;
    },
  };
  const lines = [];
  for (const [command, fn] of Object.entries(LINE_COMMANDS)) {
    for (const docName of ["select", "indented", "blanks", "joins", "oneLine"]) {
      for (const [name, d, sel] of editSelections(docName, EDIT_DOCS[docName])) {
        const indents = command.startsWith("indent") && name.endsWith("whole document") ? ["  ", "    ", "\t"] : ["  "];
        for (const indent of indents) {
          let r;
          try {
            r = runCommand(fn, d, sel, { indent });
          } catch (error) {
            r = { error: String(error.message) };
          }
          lines.push({ name: `${command} ${name}${indent !== "  " ? ` indent=${JSON.stringify(indent)}` : ""}`, command, indentUnit: indent, doc: d, selection: { ranges: sel, main: 0 }, ...r });
        }
      }
    }
  }

  // case conversion (QE:1687 convertSelectedSqlCase, QE:1716 convertSelectedNamingStyle)
  const caseCases = [];
  const CASE_DOCS = { ...EDIT_DOCS, idents: "user_name userName UserName USER_NAME user-name x1 a b", strings: "select 'abc', \"Def\", `ghi` from t /*! mysql */ -- tail" };
  for (const [docName, doc] of Object.entries(CASE_DOCS)) {
    const words = [...doc.matchAll(/[A-Za-z_][\w-]*/g)].slice(0, 6).map((m) => [[m.index, m.index + m[0].length]]);
    const sels = [...editSelections(docName, doc).map(([n, , s]) => [n, s]), ...words.map((s, i) => [`${docName}: word ${i}`, s])];
    for (const [name, sel] of sels) {
      for (const db of [undefined, "mysql", "postgres", "sqlserver"]) {
        for (const mode of ["upper", "lower"]) {
          if (db && mode === "lower" && docName !== "strings") continue;
          const st = makeEditState(deps, doc, sel, { db });
          const text = st.doc.toString();
          const tr = st.changeByRange((range) => {
            if (range.empty) return { range };
            const converted = convertSqlSelectionCase(text, { from: range.from, to: range.to }, mode, behaviorDialect(db));
            return { changes: { from: range.from, to: range.to, insert: converted }, range: state.EditorSelection.range(range.from, range.from + converted.length) };
          });
          const next = tr.changes.empty ? st : st.update(tr).state;
          caseCases.push({ name: `${mode} ${name}${db ? ` (${db})` : ""}`, command: mode === "upper" ? "uppercaseSelection" : "lowercaseSelection", dbType: db ?? null, dialect: behaviorDialect(db) ?? null, doc, selection: { ranges: sel, main: 0 }, handled: !tr.changes.empty, expectedDoc: next.doc.toString(), expectedSelection: selectionOf(next) });
        }
      }
      const st = makeEditState(deps, doc, sel, {});
      const tr = st.changeByRange((range) => {
        if (range.empty) return { range };
        const result = convertToNextNamingStyle(st.doc.sliceString(range.from, range.to));
        return { changes: { from: range.from, to: range.to, insert: result.text }, range: state.EditorSelection.range(range.from, range.from + result.text.length) };
      });
      const next = tr.changes.empty ? st : st.update(tr).state;
      caseCases.push({ name: `naming ${name}`, command: "convertNamingStyle", dbType: null, doc, selection: { ranges: sel, main: 0 }, handled: !tr.changes.empty, expectedDoc: next.doc.toString(), expectedSelection: selectionOf(next) });
    }
  }
  const namingCycle = [];
  for (const start of ["user_name", "userName", "UserName", "USER_NAME", "user-name", "  padded_name ", "x", "two words", "a.b", "already", "HTTPServer", "id2Name"]) {
    let text = start;
    const steps = [];
    for (let i = 0; i < 6; i++) {
      const r = convertToNextNamingStyle(text);
      steps.push(r);
      text = r.text;
    }
    namingCycle.push({ start, steps });
  }

  // delimited list (DelimitedListDialog.vue buildDelimitedList, defaults DLD:DEFAULT_SETTINGS)
  const dld = sfcScript("components/editor/DelimitedListDialog.vue");
  const dldSources = { DEFAULT_SETTINGS: sfcDeclaration(dld, "DEFAULT_SETTINGS", "DelimitedListDialog.vue"), unescapeDelimiter: sfcDeclaration(dld, "unescapeDelimiter", "DelimitedListDialog.vue"), buildDelimitedList: sfcDeclaration(dld, "buildDelimitedList", "DelimitedListDialog.vue"), STORAGE_KEY: sfcDeclaration(dld, "STORAGE_KEY", "DelimitedListDialog.vue") };
  const DEFAULTS = evalSfcDeclaration(dldSources.DEFAULT_SETTINGS, "DEFAULT_SETTINGS", {}, "DelimitedListDialog.vue");
  const STORAGE_KEY = evalSfcDeclaration(dldSources.STORAGE_KEY, "STORAGE_KEY", {}, "DelimitedListDialog.vue");
  const unescapeDelimiter = evalSfcDeclaration(dldSources.unescapeDelimiter, "unescapeDelimiter", {}, "DelimitedListDialog.vue");
  const delimitedList = { defaults: DEFAULTS, storageKey: STORAGE_KEY, cases: [] };
  const DL_TEXTS = ["a\nb\nc", "  a  \n\n b \n", "1,2,3", "x\ty\tz", "single", "", "   ", "alpha\nbeta\ngamma\ndelta\nepsilon\nzeta\neta\ntheta\niota\nkappa\nlambda\nmu", "it's\nO'Brien", "a\r\nb\r\nc"];
  const DL_SETTINGS = [{}, { resultDelimiter: ", " }, { quoteChar: '"' }, { quoteChar: "" }, { columnDelimiter: "," }, { columnDelimiter: "\\t" }, { wrapColumn: 10 }, { wrapColumn: 0 }, { prefixText: "pre_", suffixText: "_suf" }, { columnDelimiter: "\\r\\n", resultDelimiter: " OR " }];
  for (const text of DL_TEXTS) for (const overrides of DL_SETTINGS) {
    const s = { ...DEFAULTS, ...overrides };
    const scope = { columnDelimiter: { value: s.columnDelimiter }, resultDelimiter: { value: s.resultDelimiter }, quoteChar: { value: s.quoteChar }, wrapColumn: { value: s.wrapColumn }, prefixText: { value: s.prefixText }, suffixText: { value: s.suffixText }, unescapeDelimiter };
    const build = evalSfcDeclaration(dldSources.buildDelimitedList, "buildDelimitedList", scope, "DelimitedListDialog.vue");
    delimitedList.cases.push({ text, settings: s, preview: text.trim() ? build(text) : "", result: build(text) });
  }

  // ExPaste (QE:1745 pasteClipboardAsSqlInCondition)
  const IN_SOURCES = ["1\n2\n3", "a\nb\nc", "'a'\n'b'", "1, 2, 3", "(1, 2, 3)", "a,b,,c", "x y z", "1/2/3", "a/b/c", "foo/bar baz", "", "   \n  ", "O'Brien\nD'Arcy", "1\t2\t3", "[1, 2]", "\"a\",\"b\"", "abc", "1.5\n-2\n3e4", "NULL\nnull", "2026-01-01\n2026-02-01", "a\r\nb\r\n", "x\n" + "y".repeat(3)];
  const inListPaste = { maxSourceLength: inList.SQL_IN_LIST_PASTE_MAX_SOURCE_LENGTH, maxValues: inList.SQL_IN_LIST_PASTE_MAX_VALUES, build: [], needsListOnly: [], insertText: [], flow: [], support: [] };
  for (const source of IN_SOURCES) for (const keywordCase of ["upper", "lower", "preserve"]) inListPaste.build.push({ source, keywordCase, result: inList.buildSqlInConditionFromPasteSource(source, keywordCase) });
  inListPaste.build.push({ source: "<10001 values>", sourceRepeat: { value: "1\n", count: 10001 }, keywordCase: "upper", result: inList.buildSqlInConditionFromPasteSource("1\n".repeat(10001), "upper") });
  for (const prefix of ["", "WHERE id ", "WHERE id IN ", "WHERE id in", "AND x NOT IN", "WHERE id IN (", "SELECT ", "  ", "where a in  "]) {
    inListPaste.needsListOnly.push({ prefix, listOnly: inList.sqlInConditionNeedsListOnly(prefix) });
    for (const condition of ["IN (1, 2)", "in ('a')"]) inListPaste.insertText.push({ condition, prefix, text: inList.insertTextForSqlInCondition(condition, prefix) });
  }
  const pasteSource = sfcDeclaration(qe, "pasteClipboardAsSqlInCondition", "QueryEditor.vue");
  for (const [doc, sel, clipboard] of [["SELECT * FROM t WHERE id ", [25, 25], "1\n2\n3"], ["SELECT * FROM t WHERE id IN ", [28, 28], "a\nb"], ["SELECT * FROM t WHERE id 1\n2\n3", [25, 30], null], ["WHERE x\n", [8, 8], "p/q"], ["", [0, 0], ""], ["WHERE a ", [8, 8], "not a list at all"]]) {
    for (const keywordCase of ["upper", "lower"]) {
      const source = sel[0] !== sel[1] ? doc.slice(sel[0], sel[1]) : clipboard ?? "";
      const result = inList.buildSqlInConditionFromPasteSource(source, keywordCase);
      let expectedDoc = doc;
      let expectedCursor = sel[1];
      if (result.ok) {
        const lineStart = doc.lastIndexOf("\n", sel[0] - 1) + 1;
        const insertText = inList.insertTextForSqlInCondition(result.sql, doc.slice(lineStart, sel[0]));
        expectedDoc = doc.slice(0, sel[0]) + insertText + doc.slice(sel[1]);
        expectedCursor = sel[0] + insertText.length;
      }
      inListPaste.flow.push({ doc, selection: sel, clipboard, keywordCase, source, result, expectedDoc, expectedCursor, toastKey: result.ok ? "editor.exPastePasted" : result.reason === "too-large" ? "editor.exPasteTooLarge" : result.reason === "too-many-values" ? "editor.exPasteTooManyValues" : result.reason === "not-list" ? "editor.exPasteNotList" : "editor.exPasteNoValues" });
    }
  }
  inListPaste.support = [...DATABASE_TYPES, null].map((db) => ({ dbType: db, supported: supportsSqlInListPaste(db ?? undefined) }));

  // search query (EditorSearchPanel.vue → lib/editor/editorSearchQuery.ts + editorSearchSelection.ts)
  const SEARCH_DOC = "SELECT id, name FROM users\nWHERE name = 'Name' AND id IN (1, 11, 111)\n-- name: NAME\nselect ID from Users;";
  const SEARCHES = [["name", false, false], ["name", true, false], ["NAME", true, false], ["id", false, false], ["1", false, false], ["11", false, false], ["\\bid\\b", false, true], ["n.me", false, true], ["n.me", false, false], ["^select", false, true], ["(", false, false], ["(", false, true], ["[", false, true], ["users;$", false, true], ["\\d+", false, true], ["", false, false], ["e", false, false], ["SELECT", true, false], ["select|where", false, true], ["\\n", false, true], ["a{0}", false, true], ["name\\s*=", false, true], ["Users", false, false], ["Users", true, false], ["users", true, false], ["'", false, false], ["'.*?'", false, true], ["--", false, false], ["\\(", false, true], ["IN (", false, false], ["1, 1", false, false], ["(?i)id", false, true], ["[a-z]+_?", true, true], ["^", false, true], ["$", false, true], ["id|ID", true, true], ["\\$&", false, true], ["$&", false, false], ["name ", false, false], [" ", false, false]];
  const searchCases = [];
  const State = state.EditorState;
  const esp = sfcScript("components/editor/EditorSearchPanel.vue");
  const computeReplacementSource = sfcDeclaration(esp, "computeReplacementForMatch", "EditorSearchPanel.vue");
  for (const [text, caseSensitive, useRegex] of SEARCHES) {
    const q = searchQuery.createEditorSearchQuery({ search: text, caseSensitive, useRegex });
    const st = makeEditState(deps, SEARCH_DOC, [[0, 0]], {});
    const valid = q.valid;
    const ranges = [[0, SEARCH_DOC.length], [27, 70], [0, 10]];
    const perRange = ranges.map(([from, to]) => {
      const all = valid ? searchQuery.collectEditorSearchMatches(q, st, from, to) : [];
      const limited = valid ? searchQuery.collectEditorSearchMatches(q, st, from, to, 3) : [];
      const count = valid ? searchQuery.countEditorSearchMatches(q, st, from, to, all[1]) : { count: 0, currentIndex: 0 };
      const next = [0, 30, SEARCH_DOC.length].map((cursor) => ({ cursor, next: searchSelection.findSearchMatch(all, cursor, "next"), prev: searchSelection.findSearchMatch(all, cursor, "prev") }));
      return { from, to, matches: all, limited3: limited, count, find: next };
    });
    let replaced = null;
    if (valid && text) {
      const replace = useRegex ? "<$&|$1>" : "X";
      // In-selection replace all (EditorSearchPanel.vue doReplaceAll scoped path, :453).
      const computeReplacement = evalSfcDeclaration(computeReplacementSource, "computeReplacementForMatch", { useRegex: { value: useRegex }, replaceText: { value: replace }, searchText: { value: text }, caseSensitive: { value: caseSensitive } }, "EditorSearchPanel.vue");
      const view = fakeView(st);
      const matches = searchQuery.collectEditorSearchMatches(searchQuery.createEditorSearchQuery({ search: text, caseSensitive, useRegex }), view.state, 27, 70);
      const done = searchQuery.replaceEditorSearchMatches(view, matches, (m) => computeReplacement(view, m.from, m.to));
      // Unscoped replace all: CodeMirror's `replaceAll` with the panel's query (doReplaceAll → cmReplaceAll).
      let full = State.create({ doc: SEARCH_DOC, extensions: [search.search()] });
      const fullView = fakeView(full);
      fullView.dispatch({ effects: search.setSearchQuery.of(searchQuery.createEditorSearchQuery({ search: text, replace, caseSensitive, useRegex })) });
      const fullHandled = search.replaceAll(fullView);
      replaced = { replace, scope: [27, 70], scopedHandled: done, scopedDoc: view.state.doc.toString(), handled: fullHandled, doc: fullView.state.doc.toString() };
    }
    searchCases.push({ search: text, caseSensitive, useRegex, valid, doc: SEARCH_DOC, ranges: perRange, replaceAll: replaced });
  }
  const appendSelection = [];
  for (const [text, start] of [["name", [[7, 11]]], ["id", [[7, 9]]], ["id", [[7, 9], [27 + 25, 27 + 27]]]]) {
    const q = searchQuery.createEditorSearchQuery({ search: text, caseSensitive: false, useRegex: false });
    const st = makeEditState(deps, SEARCH_DOC, start, {});
    const matches = searchQuery.collectEditorSearchMatches(q, st, 0, SEARCH_DOC.length);
    for (const direction of ["next", "prev"]) {
      let sel = st.selection;
      const steps = [];
      for (let i = 0; i < 4; i++) {
        const next = searchSelection.appendSearchMatchSelection(sel, matches, direction);
        if (!next) break;
        sel = next;
        steps.push({ ranges: sel.ranges.map((r) => [r.anchor, r.head]), main: sel.mainIndex });
      }
      appendSelection.push({ search: text, direction, doc: SEARCH_DOC, start: { ranges: start, main: 0 }, steps });
    }
  }
  const searchModifier = [];
  for (const platform of ["MacIntel", "Win32", "Linux x86_64"]) for (const [metaKey, ctrlKey, altKey, shiftKey] of [[false, false, false, false], [true, false, false, false], [false, true, false, false], [false, false, true, false], [true, false, true, false], [false, true, true, false], [false, false, false, true]]) searchModifier.push({ platform, event: { metaKey, ctrlKey, altKey, shiftKey }, add: searchSelection.isSearchAddSelectionModifier({ metaKey, ctrlKey, altKey, shiftKey }, platform) });
  const searchPanel = { regexMaxMatchCount: 1000 };

  // occurrences (Ctrl+G / Ctrl+Mod+G on mac; lib/editor/queryEditorOccurrenceSelection.ts)
  const OCC_DOC = "select name, name_x, name FROM t WHERE name = 'name' -- name\n@var @var name";
  const occurrences = [];
  const OCC_STARTS = [["cursor in word", [[8, 8]]], ["cursor at word end", [[11, 11]]], ["selected word", [[7, 11]]], ["selected partial", [[7, 9]]], ["cursor on space", [[6, 6]]], ["cursor on @var", [[62, 62]]], ["two cursors", [[8, 8], [22, 22]]], ["selection and cursor", [[7, 11], [22, 22]]], ["mismatched selections", [[7, 11], [0, 6]]], ["blank selection", [[6, 7]]], ["last occurrence", [[71, 75]]]];
  for (const db of [undefined, "sqlserver"]) for (const [name, sel] of OCC_STARTS) {
    for (const command of ["addNextSelectionOccurrence", "selectAllSelectionOccurrences"]) {
      const view = fakeView(makeEditState(deps, OCC_DOC, sel, { db }));
      const steps = [];
      const fn = command === "addNextSelectionOccurrence" ? occurrence.addNextQueryEditorSelectionOccurrence : occurrence.selectAllQueryEditorSelectionOccurrences;
      for (let i = 0; i < (command === "addNextSelectionOccurrence" ? 6 : 1); i++) steps.push({ handled: fn(view), selection: selectionOf(view.state) });
      occurrences.push({ name: `${command} ${name}${db ? ` (${db})` : ""}`, command, dbType: db ?? null, doc: OCC_DOC, selection: { ranges: sel, main: 0 }, steps });
    }
  }

  // extend selection (Alt+W; QE:2408 extendQueryEditorSelectionForView)
  const EXT_DOCS = ["SELECT a.b, f(x, 'it''s here') FROM t WHERE (a = 1 AND b IN (2, 3))", "SELECT \"Quoted Col\", `bt`, [br] FROM s.t;\nSELECT 2", "UPDATE t SET name = 'a%b_c' WHERE id = 1", "plain words here, (and parens) [brackets] {braces}"];
  const extendSelection = [];
  for (const doc of EXT_DOCS) {
    const positions = [0, 8, Math.floor(doc.length / 2), doc.indexOf("'") + 2, doc.indexOf("(") + 1, doc.length].filter((p, i, a) => p >= 0 && a.indexOf(p) === i);
    for (const pos of positions) for (const db of [undefined, "mysql", "sqlserver", "mongodb"]) {
      const language = db === "mongodb" ? "text" : "sql";
      const view = fakeView(makeEditState(deps, doc, [[pos, pos]], { db }));
      const steps = [];
      for (let i = 0; i < 8; i++) {
        const handled = extendQueryEditorSelection(view, { databaseType: db, dialect: behaviorDialect(db), language });
        steps.push({ handled, selection: selectionOf(view.state) });
        if (!handled) break;
      }
      extendSelection.push({ doc, cursor: pos, dbType: db ?? null, dialect: behaviorDialect(db) ?? null, language, steps });
    }
  }

  // \r\n and \r line breaks: CodeMirror splits on \r\n, \r and \n and joins with "\n" (no
  // lineSeparator facet in QE), so offsets below are on the normalized text.
  const CRLF_DOCS = ["SELECT 1;\r\nSELECT 2;", "SELECT a,\r\n  b\r\nFROM t;\r\n", "a\rb\rc", "mixed\r\nlines\nand\rmore", "\r\n\r\n", "trailing\r", "-- c\r\nSELECT 1;", "BEGIN\r\n  SELECT 1;\r\nEND;"];
  const crlf = [];
  for (const raw of CRLF_DOCS) {
    const st = makeEditState(deps, raw, [[0, 0]], {});
    const normalized = st.doc.toString();
    const linesOut = [];
    for (let n = 1; n <= st.doc.lines; n++) {
      const l = st.doc.line(n);
      linesOut.push({ number: n, from: l.from, to: l.to, text: l.text });
    }
    const enterAt = (cursor) => {
      const view = fakeView(makeEditState(deps, raw, [[cursor, cursor]], {}));
      insertQueryEditorNewline(view, commands.insertNewlineKeepIndent, undefined);
      return { cursor, expectedDoc: view.state.doc.toString(), expectedSelection: selectionOf(view.state) };
    };
    const lineEnds = linesOut.map((l) => l.to);
    crlf.push({ raw, normalized, length: st.doc.length, lines: linesOut, enter: lineEnds.map(enterAt), lineComment: runCommand(commands.toggleLineComment, raw, [[0, st.doc.length]], {}), joinLines: runCommand(joinQueryEditorLines, raw, [[0, st.doc.length]], {}), deleteLine: runCommand(commands.deleteLine, raw, [[0, 0]], {}) });
  }

  const hashed = {
    "components/editor/QueryEditor.vue#insertLineBelow": insertLineBelowSource,
    "components/editor/QueryEditor.vue#convertSelectedSqlCase": sfcDeclaration(qe, "convertSelectedSqlCase", "QueryEditor.vue"),
    "components/editor/QueryEditor.vue#convertSelectedNamingStyle": sfcDeclaration(qe, "convertSelectedNamingStyle", "QueryEditor.vue"),
    "components/editor/QueryEditor.vue#deleteEmptyLines": sfcDeclaration(qe, "deleteEmptyLines", "QueryEditor.vue"),
    "components/editor/QueryEditor.vue#pasteClipboardAsSqlInCondition": pasteSource,
    "components/editor/QueryEditor.vue#extendQueryEditorSelectionForView": sfcDeclaration(qe, "extendQueryEditorSelectionForView", "QueryEditor.vue"),
    "components/editor/QueryEditor.vue#runKeymapExtension": sfcDeclaration(qe, "runKeymapExtension", "QueryEditor.vue"),
    "components/editor/QueryEditor.vue#vimModeExtension": sfcDeclaration(qe, "vimModeExtension", "QueryEditor.vue"),
    "components/editor/QueryEditor.vue#configureDbxVimCommands": sfcDeclaration(qe, "configureDbxVimCommands", "QueryEditor.vue"),
    "components/editor/QueryEditor.vue#editorIndentUnit": sfcDeclaration(qe, "editorIndentUnit", "QueryEditor.vue"),
    ...Object.fromEntries(Object.entries(dldSources).map(([k, s]) => [`components/editor/DelimitedListDialog.vue#${k}`, s])),
    "components/editor/EditorSearchPanel.vue#computeReplacementForMatch": computeReplacementSource,
    "components/editor/EditorSearchPanel.vue#doReplaceAll": sfcDeclaration(esp, "doReplaceAll", "EditorSearchPanel.vue"),
  };
  return {
    editingEnv: { defaultIndentUnit: "  ", allowMultipleSelections: true, selectionFormat: "[anchor, head] pairs + main index", offsets: "UTF-16 code units of the CodeMirror (\\n-normalized) document; seeds are ASCII" },
    editingSourceHashes: Object.fromEntries(Object.entries(hashed).map(([k, s]) => [k, sha256(s)])),
    comments,
    blockCommentSupport,
    lines,
    case: caseCases,
    namingCycle,
    delimitedList,
    inListPaste,
    searchQuery: { panel: searchPanel, cases: searchCases, appendSelection, addSelectionModifier: searchModifier },
    occurrences,
    extendSelection,
    crlf,
  };
}

// ---------------------------------------------------------------- vim (Ruling R9)
// `@replit/codemirror-vim` 6.3.0 with `vim({ status: true })` in a happy-dom `EditorView`, keys fed
// through `Vim.handleKey(cm, key, "user")` (the path its keydown handler takes). Keys vim does not
// handle in insert/replace mode are applied the way the browser would apply typed text (plain
// insertion; overwrite in replace mode). `/`, `?` and `:` prompts are answered by typing into the
// panel input and pressing Enter. QE's extras are mounted as in QE:2502-2535: `Ctrl-[` exits insert
// mode and `:w` dispatches `dbx-vim-save`. happy-dom has no layout, so `cm.findPosV` is replaced by
// its unwrapped-line equivalent (line ± n, column clamped); cases using a vertical motion carry
// `layout: "unwrapped"`. H, M, L, zz, zt, zb need the viewport and are hand-written from vim.js
// (`source: "hand"`, every line visible, no wrapping). Ctrl-d / Ctrl-u depend on the viewport height
// and are not recorded.

const VIM_DOCS = {
  sql: "SELECT id, name\nFROM users\nWHERE id = 1;",
  words: "foo bar baz\nqux quux corge\n\n  indented line here\nlast",
  brackets: "f(a, (b + c)) [x, y] {k: 'v'} \"dq str\" 'sq str'",
  para: "first para line\nsecond line\n\nnew para\nmore\n\nthird",
  num: "count 41 and -7 and 0x0f",
};

/** `[name, docKey, cursor, keys]` — keys in codemirror-vim notation. */
function vimSequences() {
  const s = [];
  const add = (group, doc, cursor, list) => {
    for (const keys of list) s.push([`${group}: ${keys.join(" ")}`, doc, cursor, keys]);
  };
  const k = (str) => str.match(/<[^>]+>|./g);
  // motions
  add("motion", "words", 4, ["h", "l", "w", "b", "e", "W", "B", "E", "0", "^", "$", "gg", "G", "ge", "gE", "3w", "2b", "5l", "10h", "j", "k", "2j", "+", "-", "_", "fz", "tz", "Fb", "Tb", "fa;", "fa;,", "%", "}", "{", "2}", "w.", "gj", "jgk", "|", "4|"].map(k));
  add("motion", "brackets", 2, ["%", "f(%", "f[%", "f{%", "w", "W", "e", "E", "b", "$b", "f'", "t'", "2f,"].map(k));
  add("motion", "sql", 20, ["j", "k", "jj", "kk", "G", "gg", "3G", "2gg", "w", "B", "$", "0", "^", "j$", "jk", "e", "ge"].map(k));
  add("motion", "para", 3, ["}", "}}", "{", "G{", ")", "(", "2)"].map(k));
  // operators
  add("operator", "words", 4, ["dw", "de", "db", "d$", "D", "d0", "d^", "dd", "2dd", "d2w", "3x", "x", "X", "dj", "dk", "dG", "dgg", "cwZZ<Esc>", "ceZZ<Esc>", "ccNEW<Esc>", "CEND<Esc>", "sQ<Esc>", "SLINE<Esc>", "rZ", "3rZ", "~", "3~", "g~w", "guw", "gUw", "gUU", "guu", "g~~", ">>", "<<", ">j", "2>>", "J", "gJ", "3J", "dfz", "dtz", "yyp", "yyP", "ywP", "yw$p", "ddp", "ddP", "xp", "Y", "yjp", "dap", "yiwP"].map(k));
  add("operator", "sql", 7, ["dw", "cwcol<Esc>", "d$", "dd", "yyjp", "J", "ciwX<Esc>", "gUiw", ">>", "=="].map(k));
  // text objects
  add("textobject", "brackets", 7, ["di(", "da(", "ci(Z<Esc>", "yi(P", "di[", "da[", "di{", "da{", "di\"", "da\"", "di'", "da'", "diw", "daw", "diW", "daW", "vi(", "va(", "vi[", "ci{Z<Esc>"].map(k));
  add("textobject", "brackets", 40, ["di\"", "ci\"Z<Esc>", "da\"", "di'", "yi\"P"].map(k));
  add("textobject", "para", 3, ["dip", "dap", "yipP", "vip", "cipX<Esc>"].map(k));
  add("textobject", "words", 5, ["diw", "daw", "ciwX<Esc>", "yiwP", "viw", "vaw", "dis", "das"].map(k));
  // visual
  add("visual", "words", 4, ["v", "vl", "vll", "vw", "ve", "v$", "vj", "vjd", "vwd", "vwy", "vwc!<Esc>", "vw~", "vwu", "vwU", "vw>", "vjJ", "vwo", "vwoh", "v<Esc>", "vwx", "vwrX", "vwp", "V", "Vd", "Vjd", "Vy", "VjyP", "V>", "V<", "Vj~", "VU", "<C-v>", "<C-v>jl", "<C-v>jld", "<C-v>jlc!<Esc>", "<C-v>jIZ<Esc>", "<C-v>j$AZ<Esc>", "<C-v>jlr#", "vw<Esc>gv", "vjV", "Vv", "v<C-v>", "vjo", "vb", "2vl"].map(k));
  add("visual", "sql", 0, ["vee", "Vjd", "<C-v>jjld", "vG", "Vgg", "v$y$p"].map(k));
  // insert / append / open
  add("insert", "words", 4, ["iX<Esc>", "aX<Esc>", "IX<Esc>", "AX<Esc>", "oNEW<Esc>", "ONEW<Esc>", "3iab<Esc>", "2oL<Esc>", "iX<C-[>", "aX<C-[>", "i<Esc>", "a<Esc>", "iX<Esc>.", "aY<Esc>j.", "AZ<Esc>j.", "oZ<Esc>.", "iab<BS><Esc>", "i<CR><Esc>", "gIX<Esc>", "giX<Esc>", "iX<Esc>u", "iX<Esc>u<C-r>", "eaX<Esc>bb.", "i", "a", "A", "o", "R"].map(k));
  add("insert", "sql", 15, ["oAND x = 1<Esc>", "OSELECT<Esc>", "A,<Esc>", "I-- <Esc>"].map(k));
  // replace mode
  add("replace", "words", 4, ["RZZ<Esc>", "RZZZZZZZZZ<Esc>", "R<Esc>", "RZ<Esc>.", "2RZ<Esc>"].map(k));
  // undo / redo / repeat
  add("undo", "words", 4, ["xu", "xxu", "xxuu", "xxuu<C-r>", "ddu", "ddu<C-r>", "dw.", "dw..", "dwu.", "x...", "2x.", "cwA<Esc>w.", "ddj.", ">>.", "~.", "U", "xU"].map(k));
  // registers
  add("register", "words", 4, ["\"ayw\"ap", "\"ayy\"bdd\"aP", "\"_dd", "\"_ddp", "yw\"0P", "dw\"1p", "\"Ayw", "\"ayw\"Ayw\"ap", "dd\"\"p", "yy\"\"P", "\"zyiw$\"zp"].map(k));
  // marks and jumps
  add("mark", "words", 4, ["mxw`x", "mxj'x", "mxjd`x", "mxjd'x", "mxjy`xP", "jjmaggd'a", "G``", "w``", "ma3w`a", "mxjjmyggd'y"].map(k));
  // search
  add("search", "words", 0, ["*", "**", "*n", "*N", "#", "#n", "/qu<CR>", "/qu<CR>n", "/qu<CR>N", "?ba<CR>", "?ba<CR>n", "/zzz<CR>", "/b.z<CR>", "/^q<CR>", "d/qux<CR>", "y/baz<CR>P", "c/bar<CR>X<Esc>", "/bar<CR>cgnX<Esc>", "gn", "/o<CR>gnd"].map(k));
  add("search", "sql", 0, ["*", "/id<CR>", "/id<CR>n", "/id<CR>nn", "/ID<CR>", "/\\d<CR>", ":noh<CR>"].map(k));
  // numbers
  add("number", "num", 0, ["<C-a>", "<C-x>", "5<C-a>", "w<C-a>", "$<C-a>", "fn<C-a>", "3<C-x>"].map(k));
  // ex
  add("ex", "words", 0, [":s/a/A/<CR>", ":s/a/A/g<CR>", ":%s/a/A/g<CR>", ":%s/qu/QU/<CR>", ":2<CR>", ":$<CR>", ":3d<CR>", ":2,3d<CR>", ":1,2y<CR>P", ":noh<CR>", ":w<CR>", ":write<CR>", ":%s/^/> /<CR>", ":s/\\(foo\\) \\(bar\\)/\\2 \\1/<CR>", ":2,$s/x/X/g<CR>", ":%sort<CR>", ":2d|1d<CR>", ":%s/o//gn<CR>", ":normal Ax<CR>", ":2normal dd<CR>"].map(k));
  add("ex", "sql", 0, [":%s/id/ID/g<CR>", ":%s/\\s\\+/ /g<CR>", ":%d<CR>", ":2,3j<CR>", ":%y<CR>GP"].map(k));
  // counts and misc
  add("misc", "words", 4, ["3l2x", "2d2w", "d3l", "5x", "100x", "0D", "yyGp", "ggdG", "Gdgg", "gg=G", "x<Esc>", "<Esc>", "dd<Esc>", "d<Esc>", "y<Esc>", "c<Esc>", "zz", "zt", "zb", "H", "M", "L", "2H", "2L"].map(k));
  return s;
}

/** Hand-written layout cases (Ruling R9): every line visible, top line 0, no wrapping. */
function vimHandCase(name, doc, cursor, keys) {
  const lines = doc.split("\n");
  const lineStart = (n) => lines.slice(0, n).reduce((sum, l) => sum + l.length + 1, 0);
  const firstNonBlank = (n) => lineStart(n) + Math.max(0, lines[n].search(/\S/) === -1 ? 0 : lines[n].search(/\S/));
  const last = lines.length - 1;
  const seq = keys.join("");
  const at = (pos) => ({ doc, selection: { ranges: [[pos, pos]], main: 0 }, mode: "normal", status: "--NORMAL--" });
  switch (seq) {
    case "zz":
    case "zt":
    case "zb":
      return at(cursor);
    case "H":
      return at(firstNonBlank(0));
    case "2H":
      return at(firstNonBlank(Math.min(1, last)));
    case "M":
      return at(firstNonBlank(Math.floor(last / 2)));
    case "L":
      return at(firstNonBlank(last));
    case "2L":
      return at(firstNonBlank(Math.max(0, last - 1)));
    default:
      return null;
  }
}

async function buildVimFixture() {
  const { Window } = await import("happy-dom");
  const window = new Window({ url: "http://localhost/", settings: { disableJavaScriptEvaluation: true } });
  for (const key of ["window", "document", "navigator", "MutationObserver", "requestAnimationFrame", "cancelAnimationFrame", "getComputedStyle", "HTMLElement", "Element", "Node", "Text", "KeyboardEvent", "MouseEvent", "Event", "CustomEvent", "InputEvent", "ResizeObserver", "getSelection", "Range", "DocumentFragment"]) {
    if (window[key] === undefined || key in globalThis) continue;
    Object.defineProperty(globalThis, key, { value: typeof window[key] === "function" && /^[a-z]/.test(key) ? window[key].bind(window) : window[key], configurable: true, writable: true });
  }
  const { EditorState: State } = await import("@codemirror/state");
  const { EditorView, drawSelection } = await import("@codemirror/view");
  const { history } = await import("@codemirror/commands");
  const vimModule = await import("@replit/codemirror-vim");
  const { vim, Vim, getCM } = vimModule;
  const { sfcScript, sfcDeclaration, evalSfcDeclaration } = await import("./parity-harness.mjs");
  const vimPkg = JSON.parse(readFileSync(join(root, "node_modules/@replit/codemirror-vim/package.json"), "utf8"));
  // QE:2530 configureDbxVimCommands, run against the real Vim API.
  const qe = sfcScript("components/editor/QueryEditor.vue");
  const configure = evalSfcDeclaration(sfcDeclaration(qe, "configureDbxVimCommands", "QueryEditor.vue"), "configureDbxVimCommands", { dbxVimCommandsConfigured: false, DBX_VIM_SAVE_EVENT: "dbx-vim-save", CustomEvent: window.CustomEvent }, "QueryEditor.vue");
  configure(Vim);
  Vim.suppressErrorLogging = true;

  const modeOf = (cm) => {
    const v = cm.state.vim;
    if (v.insertMode) return cm.state.overwrite ? "replace" : "insert";
    if (v.visualMode) return v.visualBlock ? "visual-block" : v.visualLine ? "visual-line" : "visual";
    return "normal";
  };
  const cases = [];
  for (const [name, docKey, cursor, keys] of vimSequences()) {
    const doc = VIM_DOCS[docKey];
    const hand = vimHandCase(name, doc, cursor, keys);
    if (hand) {
      cases.push({ name, doc, cursor, keys, source: "hand", expected: { ...hand, unnamedRegister: "", saveEvents: 0 } });
      continue;
    }
    Vim.resetVimGlobalState_();
    const parent = document.createElement("div");
    document.body.appendChild(parent);
    const view = new EditorView({ state: State.create({ doc, selection: { anchor: cursor }, extensions: [vim({ status: true }), history(), drawSelection(), State.allowMultipleSelections.of(true)] }), parent });
    const cm = getCM(view);
    cm.findPosV = function (start, amount) {
      const line = Math.max(this.firstLine(), Math.min(this.lastLine(), start.line + amount));
      return { line, ch: Math.min(start.ch, this.getLine(line).length), hitSide: start.line + amount !== line };
    };
    let saveEvents = 0;
    view.contentDOM.addEventListener("dbx-vim-save", () => saveEvents++);
    let error = null;
    try {
      for (const key of keys) {
        const input = parent.querySelector(".cm-vim-panel input");
        if (input) {
          // Prompt open (`/`, `?`, `:`): type into it; <CR> submits, <Esc> cancels.
          if (key === "<CR>" || key === "<Esc>") {
            const keyName = key === "<CR>" ? "Enter" : "Escape";
            input.dispatchEvent(new window.KeyboardEvent("keydown", { key: keyName, keyCode: key === "<CR>" ? 13 : 27, bubbles: true }));
            input.dispatchEvent(new window.KeyboardEvent("keyup", { key: keyName, keyCode: key === "<CR>" ? 13 : 27, bubbles: true }));
          } else {
            input.value += key === "<Space>" ? " " : key;
            input.dispatchEvent(new window.KeyboardEvent("keyup", { key, bubbles: true }));
          }
          continue;
        }
        if (key === "<C-[>" && cm.state.vim.insertMode) {
          Vim.exitInsertMode(cm, true);
          continue;
        }
        const handled = Vim.handleKey(cm, key === "<C-[>" ? "<Esc>" : key, "user");
        if (!handled && cm.state.vim.insertMode) {
          const sel = view.state.selection.main;
          if (key === "<BS>") {
            if (sel.empty && sel.head > 0) view.dispatch({ changes: { from: sel.head - 1, to: sel.head }, selection: { anchor: sel.head - 1 }, userEvent: "delete.backward" });
            continue;
          }
          const ch = key === "<CR>" ? "\n" : key === "<Space>" ? " " : key;
          if (ch.length !== 1) continue;
          const lineEnd = view.state.doc.lineAt(sel.head).to;
          const to = cm.state.overwrite && sel.empty && sel.head < lineEnd && ch !== "\n" ? sel.head + 1 : sel.to;
          view.dispatch({ changes: { from: sel.from, to, insert: ch }, selection: { anchor: sel.from + 1 }, userEvent: "input.type" });
        }
      }
    } catch (e) {
      error = String(e.message);
    }
    const panel = parent.querySelector(".cm-vim-panel");
    const vertical = keys.some((key) => /^[jk+\-_]$|^g[jk]$|^<C-v>$|^[V]$/.test(key)) || /[jk]/.test(keys.join("").replace(/<[^>]+>/g, ""));
    cases.push({
      name,
      doc,
      cursor,
      keys,
      source: "codemirror-vim",
      ...(vertical ? { layout: "unwrapped" } : {}),
      expected: {
        doc: view.state.doc.toString(),
        selection: selectionOf(view.state),
        mode: modeOf(cm),
        status: panel?.textContent ?? "",
        pendingKeys: cm.state.vim.inputState?.keyBuffer?.join?.("") ?? "",
        unnamedRegister: Vim.getRegisterController().getRegister('"').toString(),
        saveEvents,
        ...(error ? { error } : {}),
      },
    });
    view.destroy();
    parent.remove();
  }
  return { library: `${vimPkg.name}@${vimPkg.version}`, docs: VIM_DOCS, modes: ["normal", "insert", "replace", "visual", "visual-line", "visual-block"], cases };
}

const isMain = process.argv[1] && resolve(process.argv[1]) === fileURLToPath(import.meta.url);
if (isMain) {
  // compact-json layout (one case per line where it fits); key order as built, so `cases` keeps
  // its field order.
  const text = compactJson(await buildFixture());
  if (process.argv.includes("--check")) {
    const current = readCurrent(OUTPUT);
    if (current !== text) {
      console.error("editor-parity.json is stale or missing.");
      console.error("Regenerate: TSX_TSCONFIG_PATH=apps/desktop/tsconfig.json node --import tsx scripts/gpui/editor-parity.mjs");
      process.exit(1);
    }
    console.log("editor-parity.json is up to date");
  } else {
    writeFileSync(OUTPUT, text);
    console.log(`wrote ${OUTPUT}`);
  }
  // happy-dom (vim cases) keeps timers alive.
  process.exit(0);
}
