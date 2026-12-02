#!/usr/bin/env node
// Records how Vue's transfer rules behave, as replayable cases for the GPUI transfer model
// (crates/dbx-gpui/tests/transfer_parity.rs; plan docs/superpowers/plans/2026-11-19-gpui-p3-9-import-transfer.md Task 5):
//
// - transferObjectKindsForDatabase: every manifest database type plus none (lib/database/transferObjectKinds.ts).
// - crossFamilyTransferableKinds: every ordered pair of transfer-capable types, the family members included.
// - rebuildUnavailableReason: 3 contents x every manifest type plus none (components/transfer/transferStrategy.ts).
// - transferDatabaseTypeForConnection: plain configs of every manifest type, the MySQL Doris-family profiles,
//   GBase 8a/8s and generic JDBC URLs (lib/database/jdbcDialect.ts).
//
// `undefined` is dropped from objects (a Rust replay reads a missing key as None).
//
//   TSX_TSCONFIG_PATH=apps/desktop/tsconfig.json node --import tsx scripts/gpui/transfer-parity.mjs [--check]
import { readFileSync } from "node:fs";
import { join } from "node:path";
import { ROOT, SRC, importVue, sha256, writeOrCheck } from "./parity-harness.mjs";

export const OUTPUT = join(ROOT, "crates/dbx-gpui/tests/fixtures/transfer-parity.json");
const SCRIPT = "scripts/gpui/transfer-parity.mjs";
const SOURCES = ["lib/database/transferObjectKinds.ts", "components/transfer/transferStrategy.ts", "lib/database/jdbcDialect.ts"];

const manifest = await importVue("lib/database/databaseDriverManifest.ts");
const feature = await importVue("lib/database/databaseFeatureSupport.ts");
const kinds = await importVue("lib/database/transferObjectKinds.ts");
const strategy = await importVue("components/transfer/transferStrategy.ts");
const jdbc = await importVue("lib/database/jdbcDialect.ts");

const FAMILIES = ["mysql", "gbase", "postgres", "kingbase", "gaussdb", "kwdb", "opengauss", "oracle", "dameng", "oceanbase-oracle", "sqlserver"];
const CONTENTS = ["structureAndData", "structureOnly", "dataOnly"];

const config = (db_type, extra = {}) => ({ id: "c1", name: "Conn", db_type, host: "db.example.com", port: 1, username: "root", password: "", ...extra });

export async function buildFixture() {
  const types = manifest.manifestDatabaseTypes();
  const transferTypes = types.filter((t) => feature.supportsTransfer(t));
  const pairTypes = [...new Set([...transferTypes, ...FAMILIES])];

  const transferObjectKindsForDatabase = [...types, undefined].map((db) => ({ db, result: kinds.transferObjectKindsForDatabase(db) }));
  const crossFamilyTransferableKinds = [];
  for (const a of pairTypes) for (const b of pairTypes) crossFamilyTransferableKinds.push({ a, b, result: kinds.crossFamilyTransferableKinds(a, b) });
  const rebuildUnavailableReason = [];
  for (const content of CONTENTS) for (const target of [...types, undefined]) rebuildUnavailableReason.push({ content, target, result: strategy.rebuildUnavailableReason(content, target) });

  const configs = [
    ...types.map((t) => config(t)),
    config("mysql", { driver_profile: "starrocks" }),
    config("mysql", { driver_profile: "doris" }),
    config("mysql", { driver_profile: "selectdb" }),
    config("mysql", { driver_profile: "STARROCKS" }),
    config("mysql", { driver_profile: "manticore" }),
    config("gbase"),
    config("gbase", { driver_profile: "gbase8s" }),
    config("jdbc"),
    config("jdbc", { connection_string: "jdbc:starrocks://h:9030/db" }),
    config("jdbc", { connection_string: "jdbc:mysql://h/db" }),
    config("jdbc", { connection_string: "jdbc:oracle:thin:@h:1521/x" }),
    config("jdbc", { driver_label: "Apache Doris" }),
    config("jdbc", { connection_string: "jdbc:postgresql://h/db" }),
    config("jdbc", { driver_profile: "gbase8s", connection_string: "jdbc:gbasedbt-sqli://h" }),
  ];
  const transferDatabaseTypeForConnection = configs.map((c) => ({ config: c, result: jdbc.transferDatabaseTypeForConnection(c) }));

  return {
    generatedBy: SCRIPT,
    transferObjectKindsForDatabase,
    crossFamilyTransferableKinds,
    rebuildUnavailableReason,
    transferDatabaseTypeForConnection,
    sourceHashes: Object.fromEntries(SOURCES.map((path) => [path, sha256(readFileSync(join(SRC, path), "utf8"))])),
  };
}

const isMain = process.argv[1] && process.argv[1].endsWith("transfer-parity.mjs");
if (isMain) writeOrCheck(OUTPUT, await buildFixture(), SCRIPT);
