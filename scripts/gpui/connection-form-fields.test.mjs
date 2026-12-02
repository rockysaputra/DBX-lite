import test from "node:test";
import assert from "node:assert/strict";
import { mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join } from "node:path";
import { spawnSync } from "node:child_process";
import { fileURLToPath } from "node:url";
import { extractRows, manifestFor, strictScope, templateAst } from "./connection-form-fields.mjs";

const root = join(dirname(fileURLToPath(import.meta.url)), "../..");
const script = "scripts/gpui/connection-form-fields.mjs";
const env = { ...process.env, TSX_TSCONFIG_PATH: "apps/desktop/tsconfig.json" };
const run = (...args) => spawnSync(process.execPath, ["--import", "tsx", script, ...args], { cwd: root, encoding: "utf8", env });

const sfc = (body) => `<template><Tabs>
  <TabsList>
    <TabsTrigger value="connection">{{ t("connection.basicTab") }}</TabsTrigger>
    <TabsTrigger v-if="supportsTlsToggle" value="tls">{{ t("connection.tlsTab") }}</TabsTrigger>
    <TabsTrigger v-if="canUseTransportLayers" value="transport">{{ t("connection.sshTunnel") }}</TabsTrigger>
    <TabsTrigger value="advanced">{{ t("connection.advancedTab") }}</TabsTrigger>
  </TabsList>
  <TabsContent value="connection"><div class="connection-form-body grid">${body}</div></TabsContent>
  <TabsContent v-if="supportsTlsToggle" value="tls"><div class="connection-form-body"><div class="grid grid-cols-4"><Label>{{ t("connection.sslEnable") }}</Label></div></div></TabsContent>
  <TabsContent v-if="canUseTransportLayers" value="transport"><div class="connection-form-body"></div></TabsContent>
  <TabsContent value="advanced"><div class="connection-form-body"></div></TabsContent>
</Tabs></template>`;

const BODY = `
  <div class="grid grid-cols-4"><Label :class="x">{{ t("connection.name") }}</Label><Input :placeholder="t('connection.namePlaceholder')" /></div>
  <!-- a comment between chain members -->
  <template v-if="form.db_type === 'redis'">
    <div class="grid grid-cols-4"><Label>{{ t("connection.mode") }}</Label></div>
    <div v-if="mode === 'sentinel'" class="grid grid-cols-4"><Label>{{ t("connection.redisSentinelNodes") }}</Label>
      <div class="grid grid-cols-4"><Label>{{ t("connection.nestedNotARow") }}</Label></div>
    </div>
    <div v-else-if="mode === 'cluster'" class="grid grid-cols-4"><Label>{{ t("connection.redisClusterNodes") }}</Label></div>
  </template>
  <template v-else>
    <div class="grid grid-cols-4"><Label>{{ databaseLabel }}</Label></div>
    <div class="grid grid-cols-4"><span /><p>{{ t("connection.savePassword") }}</p></div>
    <div class="grid grid-cols-4"><Label>URL</Label></div>
    <div class="contents"><p v-if="form.ssl">{{ t("connection.directChild") }}</p></div>
  </template>
  <div v-show="form.db_type === 'redis'" class="grid grid-cols-4"><Label>{{ t("settings.redisScanPageSize") }}</Label></div>`;

const extracted = extractRows(templateAst(sfc(BODY)), { file: "inline" });
const context = (form, extra = {}) => ({ form, mode: "standalone", databaseLabel: "x", supportsTlsToggle: false, canUseTransportLayers: true, t: (k) => k, ...extra });

test("nested v-if chains, hints, expressions and literal labels give the expected ids", () => {
  assert.deepEqual(manifestFor(extracted, context({ db_type: "redis" }, { mode: "sentinel" }), "redis").connection, [
    "connection.name",
    "connection.mode",
    "connection.redisSentinelNodes",
    "settings.redisScanPageSize",
  ]);
  assert.deepEqual(manifestFor(extracted, context({ db_type: "redis" }, { mode: "cluster" }), "redis").connection, [
    "connection.name",
    "connection.mode",
    "connection.redisClusterNodes",
    "settings.redisScanPageSize",
  ]);
  const mysql = manifestFor(extracted, context({ db_type: "mysql", ssl: true }), "mysql");
  assert.deepEqual(mysql.connection, ["connection.name", "expr:databaseLabel", "hint:connection.savePassword", "text:URL", "connection.directChild"]);
  assert.deepEqual(mysql.tabs, ["connection", "transport", "advanced"]);
  assert.deepEqual(mysql.tls, []);
  assert.deepEqual(manifestFor(extracted, context({ db_type: "mysql", ssl: true }, { supportsTlsToggle: true }), "tls").tls, ["connection.sslEnable"]);
});

test("a name the context does not define fails with that name", () => {
  const missing = context({ db_type: "redis" });
  delete missing.mode;
  assert.throws(() => manifestFor(extracted, missing, "variant redis"), /variant redis.*"mode"/s);
});

test("a form field the context does not set fails with its name instead of hiding the row", () => {
  // The mysql path reaches `<p v-if="form.ssl">`; the strict form has no `ssl`.
  const ctx = context(strictScope({ db_type: "mysql" }, "variant mysql: form"));
  assert.throws(() => manifestFor(extracted, ctx, "variant mysql"), /variant mysql: form.*"ssl"/s);
});

test("connection-form-fields.json matches ConnectionDialog.vue (--check)", () => {
  const r = run("--check");
  assert.equal(r.status, 0, r.stdout + r.stderr);
});

test("generator output is deterministic and --check catches a one-byte change", () => {
  const dir = mkdtempSync(join(tmpdir(), "dbx-connection-form-fields-"));
  try {
    const [a, b] = [join(dir, "a.json"), join(dir, "b.json")];
    for (const out of [a, b]) {
      const r = run("--out", out);
      assert.equal(r.status, 0, r.stdout + r.stderr);
    }
    const bytes = readFileSync(a);
    assert.ok(bytes.equals(readFileSync(b)), "two runs differ");
    assert.equal(run("--check", "--out", a).status, 0);
    bytes[bytes.length - 3] ^= 1;
    writeFileSync(a, bytes);
    assert.equal(run("--check", "--out", a).status, 1);
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
});
