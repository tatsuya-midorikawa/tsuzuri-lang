// Correctness, semantic probe, and PX01 metrics schema test for `benchmarks/run-libraries.mjs`.
import assert from "node:assert/strict";
import { mkdtempSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import { readRecords } from "../benchmarks/metrics.mjs";
import {
  ALL_TABLES,
  JSON_LIBRARY_LANGUAGES,
  parseArguments,
  renderLibrariesMarkdown,
  runLibrariesBenchmark,
} from "../benchmarks/run-libraries.mjs";

const compiler = process.argv[2] ? resolve(process.argv[2]) : undefined;

assert.ok(ALL_TABLES.includes("json"));
assert.deepEqual(JSON_LIBRARY_LANGUAGES, ["tsuzuri", "rust", "go", "csharp", "javascript", "python", "zig"]);

const parsed = parseArguments([...(compiler ? [compiler] : []), "--tables", "json", "--quick"]);
assert.equal(parsed.quick, true);
assert.deepEqual(parsed.tables, ["json"]);
assert.throws(() => parseArguments(["--tables", "unknown"]), /invalid --tables/);

const tmp = mkdtempSync(join(tmpdir(), "tsuzuri-test-libs-"));
try {
  const metricsDir = join(tmp, "libs-smoke");
  const args = [...(compiler ? [compiler] : []), "--tables", "json", "--quick", "--metrics", metricsDir];
  const report = runLibrariesBenchmark(parseArguments(args));
  const md = renderLibrariesMarkdown(report);
  const jsonTable = report.tables.json;
  assert.ok(jsonTable.rows.length >= 4, `expected at least 4 JSON library rows, got ${jsonTable.rows.length}`);

  const requiredProbes = ["invalid_utf8", "lone_surrogate", "i64_max", "i64_overflow", "depth_257", "duplicate_keys"];
  for (const row of jsonTable.rows) {
    assert.ok(row.tree_visit.median >= 0);
    assert.ok(row.typed_encode.median >= 0);
    assert.ok(row.encoded_bytes > 0);
    if (row.language === "javascript" || row.language === "python") {
      assert.equal(row.typed_decode, null);
    } else {
      assert.ok(row.typed_decode && row.typed_decode.median >= 0);
    }
    for (const key of requiredProbes) {
      assert.equal(typeof row.probe[key], "string", `${row.id}: missing probe ${key}`);
      assert.ok(row.probe[key].length > 0, `${row.id}: empty probe ${key}`);
    }
  }

  assert.ok(md.includes("Tsuzuri `std/Json`"));
  assert.ok(md.includes("6 項目プローブ結果"));

  const records = readRecords(metricsDir);
  assert.ok(records.some((r) => r.suite === "libraries-json" && r.language === "tsuzuri" && r.variant === "std-json" && r.workload === "tree_visit"));
  assert.ok(records.some((r) => r.suite === "libraries-json" && r.language === "tsuzuri" && r.variant === "std-json" && r.workload === "typed_decode"));
  assert.ok(records.some((r) => r.suite === "libraries-json" && r.language === "tsuzuri" && r.variant === "std-json" && r.workload === "typed_encode"));

  console.log(md);
} finally {
  rmSync(tmp, { recursive: true, force: true });
}

console.log("benchmark_libraries: all checks passed");
