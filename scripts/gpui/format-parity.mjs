#!/usr/bin/env node
// Records what the Vue SQL formatter produces, as replayable cases for the GPUI formatter
// engine (crates/dbx-gpui/tests/format_parity.rs, Ruling Q1 of the P2.8 plan). The outputs
// come from the real Vue modules (lib/sql/sqlFormatter.ts, sqlFormatterConfig.ts,
// autoFormat.ts) and the npm `sql-formatter` they import, run here under tsx (V8). The
// GPUI engine runs the same code bundled into QuickJS, and the Rust test asserts byte
// equality, so a QuickJS/V8 difference shows up as a failing case.
//
// Corpus: the inputs of lib/__tests__/sql/sqlFormatter.spec.ts plus DBX-shaped SQL (CTEs,
// PL/pgSQL `$$` bodies, MySQL routines, T-SQL `GO`, comments, the five parameter
// syntaxes) x the 9 dialects of `sqlFormatDialectForDbType` (SF:57) x an option matrix
// that sets every SFC key to each of its values.
//
//   TSX_TSCONFIG_PATH=apps/desktop/tsconfig.json node --import tsx scripts/gpui/format-parity.mjs [--check]
import { existsSync, readdirSync, readFileSync, writeFileSync } from "node:fs";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath, pathToFileURL } from "node:url";
import { readCurrent } from "./check-source.mjs";

const root = resolve(dirname(fileURLToPath(import.meta.url)), "../..");
export const OUTPUT = join(root, "crates/dbx-gpui/tests/fixtures/format-parity.json");

export const DIALECTS = ["mysql", "postgres", "sqlite", "sqlserver", "oracle", "clickhouse", "dameng", "duckdb", "generic"];

/** DBX-shaped SQL, run through every dialect with the default settings. */
export const CORPUS = {
  simpleSelect: "select id, name from users where active = 1 order by name",
  joinGroupBy: "select u.id, count(o.id) as orders from users u left join orders o on o.user_id = u.id where u.created_at >= '2024-01-01' group by u.id having count(o.id) > 2 order by orders desc limit 10",
  cte: "with recent as (select id, name from users where active = 1), totals as (select user_id, sum(amount) total from orders group by user_id) select r.name, t.total from recent r join totals t on t.user_id = r.id",
  subquery: "select * from t where id in (select id from u where x in (select 1)) and exists (select 1 from v where v.id = t.id)",
  caseExpr: "select case when a = 1 then 'one' when a = 2 then 'two' else 'many' end as label, coalesce(b, 0) from t",
  insertValues: "insert into users (id, name, email) values (1, 'Ann', 'ann@example.com'), (2, 'Bob', null)",
  updateSet: "update users set name = 'x', updated_at = current_timestamp where id = 1 and deleted = 0 or flag is null",
  deleteWhere: "delete from sessions where expires_at < now() and user_id not in (1, 2, 3)",
  createTable: "create table orders (id int primary key, user_id int not null references users(id), amount decimal(10,2) default 0, note varchar(255), created_at timestamp)",
  alterIndex: "alter table orders add column status varchar(20); create index idx_orders_user on orders (user_id, created_at);",
  multiStatement: "select 1; select 2;\nselect 3",
  lineComments: "-- heading\nselect a, -- first column\n  b\nfrom t -- table\nwhere x = 1",
  blockComments: "/* report\n   query */\nselect /* inline */ a from t /* trailing */",
  emptyLines: "-- section one\n\nselect 1;\n\n\n-- section two\nselect 2;\n",
  unionAll: "select a from t union all select b from u union select c from v",
  windowFn: "select id, row_number() over (partition by grp order by ts desc) rn, sum(x) over (order by ts rows between unbounded preceding and current row) from t",
  positionalParams: "select * from t where a = ? and b = ?",
  namedParams: "select * from t where a = :name and b = :other",
  atParams: "select * from t where a = @name and b = @other",
  dollarBraceParams: "select ${col} from ${table} where id = ${id}",
  mybatisParams: "select #{col} from t where id = #{id} and name = '#{literal}'",
  plpgsqlBody: "create or replace function bump(n int) returns int as $$ begin return n + 1; end; $$ language plpgsql;",
  mysqlRoutine: "create procedure p(in x int) begin select x; if x > 1 then select 2; end if; end",
  tsqlGo: "select 1\nGO\nselect top 10 * from [dbo].[orders] with (nolock)\nGO",
  postgresCast: "select '{\"a\":1}'::jsonb as j, id::text, now() - interval '1 day' from t",
  backticks: "select `schema`.`odd``name`, `col` from `user`",
  doubleQuoted: "select \"Display\"\"Name\", \"id\" from \"Users\"",
  bracketIdent: "[dbo].[orders]",
  comparisonFragment: "< 10 AND score > 2",
  unicodeIdent: "select 日期, 名称 from 订单 where 状态 = '完成'",
  trailingDot: "SELECT 1 .\n",
  incomplete: "select *\nfrom dbname.\n;",
  whitespaceOnly: "   \n\t",
  jsonLooking: "{\"a\":1}",
  xmlLooking: "<root><item id=\"1\">value</item></root>",
};

/** Inputs of lib/__tests__/sql/sqlFormatter.spec.ts, as `[name, fn, sql, dialect, settings?]`. */
export const SPEC_CASES = [
  ["spec preserve empty lines default", "formatSqlForEditing", "-- tstt\n\nSELECT * FROM AUX_TABLE AS au LIMIT 100;", "generic"],
  ["spec preserve empty lines on", "formatSqlForEditing", "-- tstt\n\nSELECT * FROM AUX_TABLE AS au LIMIT 100;", "generic", { preserveEmptyLines: true }],
  ["spec preserve consecutive empty lines", "formatSqlForEditing", "-- section\n\n\nSELECT 1;", "generic", { preserveEmptyLines: true }],
  ["spec preserve query spacing 0", "formatSqlForEditing", "SELECT 1;\n\nSELECT 2;", "generic", { preserveEmptyLines: true, linesBetweenQueries: 0 }],
  ["spec preserve query spacing 1", "formatSqlForEditing", "SELECT 1;\n\nSELECT 2;", "generic", { preserveEmptyLines: true, linesBetweenQueries: 1 }],
  ["spec preserve query spacing 2", "formatSqlForEditing", "SELECT 1;\n\nSELECT 2;", "generic", { preserveEmptyLines: true, linesBetweenQueries: 2 }],
  ["spec preserve two empty lines", "formatSqlForEditing", "SELECT 1;\n\n\nSELECT 2;", "generic", { preserveEmptyLines: true, linesBetweenQueries: 1 }],
  ["spec oceanbase oracle view", "formatSqlForDisplay", `CREATE OR REPLACE VIEW "APP"."ACTIVE_USERS" AS SELECT ID, NAME FROM USERS WHERE STATUS = 'ACTIVE'`, "oracle"],
  ["spec oceanbase oracle wrapped view", "formatSqlForDisplay", `CREATE VIEW "APP"."ACTIVE_USERS" AS\nSELECT ID, NAME FROM USERS WHERE STATUS = 'ACTIVE';`, "oracle"],
  ["spec oceanbase oracle string literal", "formatSqlForDisplay", `CREATE OR REPLACE VIEW "APP"."V" AS SELECT 'SELECT X FROM Y' AS TXT FROM DUAL`, "oracle"],
  ["spec oceanbase oracle multi-line", "formatSqlForDisplay", `CREATE OR REPLACE VIEW "APP"."ACTIVE_USERS" AS\nSELECT\n  ID,\n  NAME\nFROM USERS\nWHERE STATUS = 'ACTIVE';`, "oracle"],
  ["spec oracle hierarchy #7138", "formatSqlForEditing", "SELECT ctt.U_DM FROM cte_test ctt START WITH ctt.SU_DM IN ('16','17','18','19') CONNECT BY PRIOR ctt.U_DM = HY.SU_DM;", "oracle"],
  ["spec oracle hierarchy same alias", "formatSqlForEditing", "SELECT ctt.U_DM FROM cte_test ctt START WITH ctt.SU_DM = '16' CONNECT BY PRIOR ctt.U_DM = ctt.SU_DM;", "oracle"],
  ["spec oracle ordinary", "formatSqlForEditing", "select employee_id from employees where department_id = 10;", "oracle"],
  ["spec oracle anonymous plsql", "formatSqlForEditing", "declare v_count number := 1; begin v_count := v_count + 1; end;", "oracle"],
  ["spec oracle incomplete", "formatSqlForEditing", "select *\nfrom dbname.\n;", "oracle"],
  ["spec duckdb prefix alias unicode", "formatSqlText", "select 日期:date(订单日期) from 订单;", "duckdb"],
  ["spec duckdb prefix alias quoted", "formatSqlText", 'select total:price * quantity, "order":sum(amount) from sales;', "duckdb"],
  ["spec duckdb prefix alias range", "formatSqlText", "from r:range(:row_count) select total:r.range + :offset;", "duckdb"],
  ["spec duckdb prefix alias spaced", "formatSqlText", "select res: col1 + col2, root: sqrt(col1) from tbl;", "duckdb"],
  ["spec duckdb named parameter", "formatSqlText", "select :outside, total:price from sales;", "duckdb"],
  ["spec generic compact colon", "formatSqlText", "select total:price from sales;", "generic"],
  ["spec duckdb strings and comments", "formatSqlText", "select total:price, 'literal:date', $$dollar:date\nAND inside\nOR inside$$ as note\n      from sales /* alias:date */ /*__DBX_DUCKDB_PREFIX_ALIAS_COLON_0__*/ -- trailing:date", "duckdb", { logicalOperatorNewline: "none" }],
  ["spec duckdb casts and named args", "formatSqlText", "select struct_pack(key := :value), total:price, value::integer;", "duckdb"],
  ["spec duckdb struct literal", "formatSqlForEditing", "select {'key': value, nested: {'inner': inner_value}}, total:price;", "duckdb"],
  ["spec duckdb malformed", "formatSqlForEditing", "select total:price from dbname.\n;", "duckdb"],
  ["spec clickhouse lambda #3573", "formatSqlText", "\n      WITH industry_code_donghua_id_RYCzfD AS (SELECT id\n      FROM cd.industry_code_donghua\n      WHERE cd.industry_code_donghua.code IN ('INB0709', 'INB0004'))\n      SELECT id,ent_short,arrayMap(x->dictGet(cd.industry_donghua_dict,'name',x),prefer_industry) as prefer_industry_name,org_type,company_id,arrayCount(`investment.be_company_id` -> 1, `investment.be_company_id`) as be_company_count\n      FROM search_donghua.investor\n      WHERE arrayExists(x -> x IN industry_code_donghua_id_RYCzfD, prefer_industry)\n      ORDER BY be_company_count DESC,id ASC\n      LIMIT 0,10\n    ", "clickhouse"],
  ["spec clickhouse alias #7079", "formatSqlText", "SELECT *\nFROM MATERIAL m\nLIMIT 100;", "clickhouse"],
  ...["d", "dd", "h", "hh", "m", "mcs", "mi", "mm", "ms", "n", "ns", "q", "qq", "s", "ss", "wk", "ww", "yy", "yyyy"].map((id) => [`spec clickhouse date part ${id}`, "formatSqlText", `select ${id}, t.${id} from material ${id} limit 100;`, "clickhouse"]),
  ["spec clickhouse lower keywords", "formatSqlText", "SELECT * FROM MATERIAL M LIMIT 100;", "clickhouse", { keywordCase: "lower", identifierCase: "preserve" }],
  ["spec clickhouse lower identifiers", "formatSqlText", "SELECT * FROM MATERIAL M LIMIT 100;", "clickhouse", { keywordCase: "upper", identifierCase: "lower" }],
  ["spec clickhouse interval", "formatSqlText", "select now() + interval 1 minutes from source_table m;", "clickhouse"],
  ...["generic", "mysql"].map((d) => [`spec brace placeholders ${d}`, "formatSqlText", "SELECT ${x} AS shell_value, #{x} AS mybatis_value, '${date}' AS quoted_value", d]),
  ...["mysql", "sqlite"].flatMap((d) => [
    [`spec like upper ${d}`, "formatSqlText", "select * from users where name like '%like%' and note not like 'LIKE'", d, { keywordCase: "upper", functionCase: "preserve" }],
    [`spec like lower ${d}`, "formatSqlText", "SELECT * FROM USERS WHERE NAME LIKE '%LIKE%' AND NOTE NOT LIKE 'LIKE'", d, { keywordCase: "lower", functionCase: "preserve", identifierCase: "lower" }],
    ...[
      ["${like}", "${LIKE}"],
      ["#{like}", "#{LIKE}"],
      [":like", ":LIKE"],
      ["@like", "@LIKE"],
    ].flatMap(([lower, upper]) => [
      [`spec like placeholder ${lower} upper ${d}`, "formatSqlText", `select * from users where name like 'a';\nselect ${lower} as marker`, d, { keywordCase: "upper", functionCase: "preserve" }],
      [`spec like placeholder ${upper} lower ${d}`, "formatSqlText", `SELECT * FROM users WHERE name LIKE 'a';\nSELECT ${upper} AS marker`, d, { keywordCase: "lower", functionCase: "preserve", identifierCase: "lower" }],
    ]),
  ]),
  ["spec sqlite like function", "formatSqlText", "select like('%a%', name), filters.like from users", "sqlite", { keywordCase: "upper", functionCase: "preserve", identifierCase: "preserve" }],
  ["spec generic postgres fallback", "formatSqlText", "SELECT 1::int AS id;", "generic"],
  ["spec postgres backtick spans", "formatSqlText", "select `schema`.`odd``name` from user;", "postgres"],
  ["spec postgres double quotes", "formatSqlText", 'select "display""name" from records where payload::jsonb is not null;', "postgres"],
  ["spec mysql backticks", "formatSqlText", "select `schema`.`odd``name` from `user`;", "mysql"],
  ["spec postgres malformed backtick", "formatSqlText", "select `id from user;", "postgres"],
  ["spec postgres malformed backtick editing", "formatSqlForEditing", "select `id from user;", "postgres"],
  ["spec dameng trailing dot", "formatSqlForEditing", `SELECT JS1.REC_CREATOR as "recCreator", JS1.REC_CREATOR_JOB_ID as "recCreatorJobId" FROM APSSC.TMPJS01 JS1 WHERE 1=1 AND JS1.SUBSTR(REC_CREATE_TIME,1,8) = ? ORDER BY DECODE(JS1.STATUS,'DRAFT',1,'PENDING_APPROVAL',2,'APPROVED',3,'POSTED',4,'REJECTED',5,'DELETED',6), JS1.REC_CREATE_TIME DESC .`, "dameng"],
  ["spec dameng schema dot", "formatSqlText", "SELECT schema.", "dameng"],
  ["spec dameng double dot", "formatSqlText", "SELECT 1..", "dameng"],
  ["spec dameng dot in string", "formatSqlText", "SELECT 'value .'", "dameng"],
  ["spec dameng dot whitespace", "formatSqlForEditing", "SELECT 1 .\n", "dameng"],
  ["spec dameng dot after comment", "formatSqlForEditing", "DELETE FROM accounts -- comment\n .", "dameng"],
  ["spec generic trailing dot", "formatSqlText", "SELECT 1 .", "generic"],
  ["spec generic trailing dot editing", "formatSqlForEditing", "SELECT 1 .", "generic"],
  ["spec mysql incomplete", "formatSqlText", "select *\nfrom dbname.\n;", "mysql"],
  ["spec mysql incomplete editing", "formatSqlForEditing", "select *\nfrom dbname.\n;", "mysql"],
  ["spec mysql full-width", "formatSqlText", "update t set a=concat(t.入池时间（审核通过时间）,' 00:00:00') where t.入池时间（审核通过时间） ≠ '';", "mysql"],
  ["spec mysql full-width editing", "formatSqlForEditing", "update t set a=concat(t.入池时间（审核通过时间）,' 00:00:00') where t.入池时间（审核通过时间） ≠ '';", "mysql"],
  ["spec xml generic", "formatSqlText", `<root><item id="1">value</item></root>`, "generic"],
  ["spec xml postgres", "formatSqlText", `<root><item id="1">value</item></root>`, "postgres"],
  ["spec sqlserver bracket identifiers", "formatSqlText", "[dbo].[orders]", "sqlserver"],
  ["spec postgres comparison", "formatSqlText", "< 10", "postgres"],
  ["spec postgres comparison and", "formatSqlText", "< 10 AND score > 2", "postgres"],
  ["spec mysql logical none", "formatSqlText", "SELECT * FROM t WHERE a = 1 AND b = 2", "mysql", { logicalOperatorNewline: "none" }],
  ...["mysql", "postgres", "generic"].map((d) => [`spec logical none block comment ${d}`, "formatSqlText", "SELECT * FROM t WHERE 1 = 1 /* note:\nAND is a keyword here\nOR also */ AND b = 2", d, { logicalOperatorNewline: "none" }]),
  ["spec logical none string literal", "formatSqlText", "SELECT 'a\nAND b\nOR c' AS s WHERE x = 1 AND y = 2", "postgres", { logicalOperatorNewline: "none" }],
  ["spec from same line", "formatSqlText", "SELECT * FROM tVillage AS tv INNER JOIN tLand AS tl ON tv.villageId = tl.villageId AND 1 = 1", "sqlserver", { fromClauseLayout: "sameLine", logicalOperatorNewline: "none", useTabs: true, tabWidth: 4 }],
  ["spec from same line derived table", "formatSqlText", "SELECT * FROM (SELECT * FROM tVillage) AS tv", "sqlserver", { fromClauseLayout: "sameLine" }],
  ["spec display xml", "formatSqlForDisplay", `<root><item id="1">value</item></root>`, "generic"],
  ["spec display json", "formatSqlForDisplay", `{"a":1}`, "generic"],
  ["spec postgres jsonb literal", "formatSqlText", `SELECT '{"a":1}'::jsonb AS j FROM t`, "postgres"],
];

/** Every SFC option at each of its values (sqlFormatterConfig.ts:4-12, :32-56). */
export const OPTION_MATRIX = {
  keywordCase: ["preserve", "upper", "lower"],
  dataTypeCase: ["preserve", "upper", "lower"],
  functionCase: ["preserve", "upper", "lower"],
  identifierCase: ["preserve", "upper", "lower"],
  indentStyle: ["standard", "tabularLeft", "tabularRight"],
  useTabs: [false, true],
  tabWidth: [2, 4],
  logicalOperatorNewline: ["before", "after", "none"],
  fromClauseLayout: ["newLine", "sameLine"],
  expressionWidth: [50, 80, 120],
  linesBetweenQueries: [0, 1, 2],
  preserveEmptyLines: [false, true],
  denseOperators: [false, true],
  newlineBeforeSemicolon: [false, true],
  paramTypes: [null, { positional: false, named: [":"] }, { numbered: ["$"], named: ["@"], quoted: [":"], custom: [{ regex: "\\{\\w+\\}" }] }],
};

/** SQL that exercises every option: casing of each token class, AND/OR, FROM, widths, spacing. */
const MATRIX_SQL = {
  options: "-- totals\n\nselect u.Id, Count(o.Id) as Orders, cast(o.Amount as decimal(10,2)) amt, upper(u.Name) from Users u inner join Orders o on o.User_Id = u.Id and o.Status = 'paid' or o.Flag is null where u.Active = 1 and u.Score > 2 group by u.Id;\n\nselect a+b*c, :name, @other, ? from t;",
  params: "select * from t where a = :name and b = @other and d = ? and e = ${x} and f = #{y}",
};
const MATRIX_DIALECTS = ["mysql", "postgres", "sqlserver", "clickhouse", "generic"];

/** Extra compress-only inputs (sqlFormatter.ts:686-698: per-dialect quote/comment rules). */
export const COMPRESS_EXTRA = {
  mysqlExecutable: "select /*! STRAIGHT_JOIN */ a,\n  b from t /*+ INDEX(t idx) */ where x = 'it\\'s'",
  nestedBlock: "select 1 /* outer /* inner */ still comment */ from t",
  hashComment: "select 1 # trailing hash comment\nfrom t",
  dashNoSpace: "select 1 --not-a-mysql-comment\nfrom t",
  dollarTagged: "select $tag$ keep   this\n spacing $tag$ , $$ and\n this $$",
  pgAdjacentStrings: "select 'a'\n  'b' as joined",
  bracketEscape: "select [weird]]name], [a b] from [t]",
  unterminatedString: "select 'never closed\n  from t",
  unterminatedComment: "select 1 /* never closed\n  from t",
  unterminatedHint: "select /*+ never closed",
  crlf: "select a,\r\n  b\r\nfrom t\r\n",
};

/** Inputs of lib/__tests__/sql/autoFormat.spec.ts, as `[name, text, indent, useTabs]`. */
export const STRUCTURED_CASES = [
  ["json object", `{"a":1,"b":[1,2]}`, 2, false],
  ["json array", `[1,2]`, 2, false],
  ["json big number", `{"big":9007199254740993,"id":1}`, 2, false],
  ["json indent 4", `{"a":{"b":[true,null,"x"]}}`, 4, false],
  ["json tabs", `{"a":{"b":1}}`, 2, true],
  ["invalid json", `{a:1}`, 2, false],
  ["unterminated json", `{`, 2, false],
  ["bracket identifier", `[dbo].[orders]`, 2, false],
  ["comparison fragment", `< 10`, 2, false],
  ["xml nested", `<root><item id="1">value</item><empty/></root>`, 2, false],
  ["xml mixed tabs", `<root>Hello <strong>world</strong>!</root>`, 2, true],
  ["xml declaration", `<?xml version="1.0"?><a><b>1</b></a>`, 4, false],
  ["xml invalid", `<root><item></root>`, 2, false],
  ["sql", "SELECT * FROM t", 2, false],
  ["sql with json literal", `SELECT '{"a":1}'::jsonb FROM t`, 2, false],
  ["json string literal", `"column"`, 2, false],
  ["whitespace", "   \n\t", 2, false],
];

const configText = (options, extra = {}) => JSON.stringify({ version: 1, formatter: "sql-formatter", options, ...extra });

/** parseSqlFormatterConfig inputs: one per error message (sqlFormatterConfig.ts:239-264) plus valid files. */
export const PARSE_CONFIG_CASES = [
  ["valid full", configText({ keywordCase: "lower", tabWidth: 4, useTabs: true, paramTypes: { named: ["@"], custom: [{ regex: "\\{\\w+\\}" }] } })],
  ["valid empty options", configText({})],
  ["valid legacy params null", configText({ params: null, keywordCase: "upper" })],
  ["valid pretty", '{\n  "version": 1,\n  "formatter": "sql-formatter",\n  "options": { "logicalOperatorNewline": "none", "fromClauseLayout": "sameLine", "preserveEmptyLines": true }\n}'],
  ["invalid json", "{ not json"],
  ["not an object", "[1, 2]"],
  ["wrong version", JSON.stringify({ version: 2, formatter: "sql-formatter", options: {} })],
  ["wrong formatter", JSON.stringify({ version: 1, formatter: "prettier", options: {} })],
  ["options not an object", JSON.stringify({ version: 1, formatter: "sql-formatter", options: [] })],
  ["unknown option", configText({ keywordCase: "upper", fancy: true })],
  ["legacy params set", configText({ params: { a: 1 } })],
  ["invalid case value", configText({ keywordCase: "title" })],
  ["invalid tab width", configText({ tabWidth: 3 })],
  ["invalid boolean", configText({ useTabs: "yes" })],
  ["invalid param marker", configText({ paramTypes: { named: ["#"] } })],
  ["invalid param regex", configText({ paramTypes: { custom: [{ regex: "(" }] } })],
  ["invalid param custom key", configText({ paramTypes: { custom: [{ regex: "x", flags: "g" }] } })],
];

/** normalizeSqlFormatterSettings inputs (sqlFormatterConfig.ts:184-215). */
export const NORMALIZE_CASES = [
  ["null", null],
  ["empty", {}],
  ["defaults", { keywordCase: "upper", tabWidth: 2 }],
  ["partial", { keywordCase: "lower", expressionWidth: 120, denseOperators: true }],
  ["invalid values fall back", { keywordCase: "title", tabWidth: 8, useTabs: "yes", linesBetweenQueries: 5, indentStyle: "wide" }],
  ["options wrapper", { version: 1, formatter: "sql-formatter", options: { identifierCase: "upper", newlineBeforeSemicolon: true } }],
  ["param types", { paramTypes: { custom: [{ regex: "\\{\\w+\\}" }], positional: false, named: ["@", ":"] } }],
  ["invalid param types", { paramTypes: { named: ["#"] } }],
  ["unknown keys dropped", { keywordCase: "lower", extra: 1 }],
];

/** Database types: every connection-type descriptor plus the names SF:57 matches. */
function databaseTypes() {
  const dir = join(root, "plugins/connection-types");
  const types = new Set(["postgres", "kwdb", "gaussdb", "opengauss", "questdb", "kingbase", "highgo", "uxdb", "vastbase", "redshift", "sqlite", "rqlite", "turso", "cloudflare-d1", "oracle", "oceanbase-oracle", "redis", "victoriametrics"]);
  for (const file of readdirSync(dir).filter((f) => f.endsWith(".yaml"))) {
    const match = /^dbType:\s*["']?([^"'\s]+)/m.exec(readFileSync(join(dir, file), "utf8"));
    if (match) types.add(match[1]);
  }
  return [...types].sort();
}

/** Runs one call and records `{ ok }` or the thrown error's name/message (and `detectedType`). */
async function outcome(run) {
  try {
    return { ok: await run() };
  } catch (error) {
    return { error: { name: error.name, message: error.message, ...(error.detectedType ? { detectedType: error.detectedType } : {}) } };
  }
}

export async function buildFixture() {
  const sf = await import(pathToFileURL(join(root, "apps/desktop/src/lib/sql/sqlFormatter.ts")).href);
  const sfc = await import(pathToFileURL(join(root, "apps/desktop/src/lib/sql/sqlFormatterConfig.ts")).href);
  const auto = await import(pathToFileURL(join(root, "apps/desktop/src/lib/sql/autoFormat.ts")).href);

  const format = [];
  const record = async (name, fn, sql, dialect, settings) => {
    const result = await outcome(() => sf[fn](sql, dialect, ...(settings === undefined ? [] : [settings])));
    format.push({ name, fn, sql, dialect, ...(settings === undefined ? {} : { settings }), ...result });
  };
  for (const [key, sql] of Object.entries(CORPUS)) {
    for (const dialect of DIALECTS) await record(`${key} ${dialect}`, "formatSqlText", sql, dialect);
  }
  for (const [key, sql] of Object.entries(MATRIX_SQL)) {
    for (const [option, values] of Object.entries(OPTION_MATRIX)) {
      for (const value of values) {
        for (const dialect of MATRIX_DIALECTS) await record(`${key} ${option}=${JSON.stringify(value)} ${dialect}`, "formatSqlText", sql, dialect, { [option]: value });
      }
    }
  }
  for (const [key, sql] of Object.entries(CORPUS)) {
    await record(`${key} editing`, "formatSqlForEditing", sql, "generic");
    await record(`${key} display`, "formatSqlForDisplay", sql, "postgres");
  }
  for (const [name, fn, sql, dialect, settings] of SPEC_CASES) await record(name, fn, sql, dialect, settings);

  const compress = [];
  for (const [key, sql] of [...Object.entries(CORPUS), ...Object.entries(COMPRESS_EXTRA)]) {
    for (const dialect of DIALECTS) compress.push({ name: `${key} ${dialect}`, sql, dialect, ...(await outcome(() => sf.compressSqlText(sql, dialect))) });
  }

  const structured = STRUCTURED_CASES.map(([name, text, indentSize, useTabs]) => ({ name, text, indentSize, useTabs, result: auto.detectAndFormatStructured(text, { indentSize, useTabs }) }));
  const parseConfig = PARSE_CONFIG_CASES.map(([name, text]) => ({ name, text, result: sfc.parseSqlFormatterConfig(text) }));
  const normalize = NORMALIZE_CASES.map(([name, value]) => ({ name, value, result: sfc.normalizeSqlFormatterSettings(value), serialized: sfc.serializeSqlFormatterConfig(value) }));
  const dialects = databaseTypes().map((dbType) => ({ dbType, dialect: sf.sqlFormatDialectForDbType(dbType), canFormat: sf.canFormatSqlForDatabaseType(dbType) }));

  return {
    generatedBy: "scripts/gpui/format-parity.mjs",
    defaults: sfc.DEFAULT_SQL_FORMATTER_SETTINGS,
    noDatabase: { dialect: sf.sqlFormatDialectForDbType(null), canFormat: sf.canFormatSqlForDatabaseType(null) },
    dialects,
    format,
    compress,
    structured,
    parseConfig,
    normalize,
  };
}

const isMain = process.argv[1] && resolve(process.argv[1]) === fileURLToPath(import.meta.url);
if (isMain) {
  const text = JSON.stringify(await buildFixture(), null, 2) + "\n";
  if (process.argv.includes("--check")) {
    const current = readCurrent(OUTPUT);
    if (current !== text) {
      console.error("format-parity.json is stale or missing.");
      console.error("Regenerate: TSX_TSCONFIG_PATH=apps/desktop/tsconfig.json node --import tsx scripts/gpui/format-parity.mjs");
      process.exit(1);
    }
    console.log("format-parity.json is up to date");
  } else {
    writeFileSync(OUTPUT, text);
    console.log(`wrote ${OUTPUT}`);
  }
}
