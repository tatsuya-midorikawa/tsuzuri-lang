// Correctness, semantic probe, and PX01 metrics schema test for `benchmarks/run-libraries.mjs`.
import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { mkdtempSync, rmSync } from "node:fs";
import { platform, tmpdir } from "node:os";
import { join, resolve } from "node:path";
import { readRecords } from "../benchmarks/metrics.mjs";
import {
  ALL_TABLES,
  JSON_LIBRARY_LANGUAGES,
  ORDERED_MAP_LANGUAGES,
  parseArguments,
  renderLibrariesMarkdown,
  runLibrariesBenchmark,
} from "../benchmarks/run-libraries.mjs";

const compiler = process.argv[2] ? resolve(process.argv[2]) : undefined;
const exeSuffix = platform() === "win32" ? ".exe" : "";

assert.deepEqual(ALL_TABLES, ["json", "ordered_map"]);
assert.deepEqual(JSON_LIBRARY_LANGUAGES, ["tsuzuri", "rust", "go", "csharp", "javascript", "python", "zig"]);
assert.deepEqual(ORDERED_MAP_LANGUAGES, ["tsuzuri", "rust", "cpp", "csharp", "zig"]);

const parsed = parseArguments([...(compiler ? [compiler] : []), "--tables", "json,ordered_map", "--quick"]);
assert.equal(parsed.quick, true);
assert.deepEqual(parsed.tables, ["json", "ordered_map"]);
assert.throws(() => parseArguments(["--tables", "unknown"]), /invalid --tables/);
assert.throws(() => parseArguments(["--sizes", "0"]), /invalid --sizes/);

const tmp = mkdtempSync(join(tmpdir(), "tsuzuri-test-libs-"));
try {
  const metricsDir = join(tmp, "libs-smoke");
  const args = [...(compiler ? [compiler] : []), "--tables", "json,ordered_map", "--quick", "--metrics", metricsDir];
  const report = runLibrariesBenchmark(parseArguments(args));
  const md = renderLibrariesMarkdown(report);

  const jsonTable = report.tables.json;
  assert.ok(jsonTable.rows.length >= 4, `expected at least 4 JSON library rows, got ${jsonTable.rows.length}`);
  const expectedProbes = {
    "tsuzuri:std-json": {
      invalid_utf8: "error(utf8_type)",
      lone_surrogate: "tree:ok typed_utf8:error",
      i64_max: "ok:9223372036854775807",
      i64_overflow: "tree:ok typed_i64:error",
      depth_257: "error",
      duplicate_keys: "tree:error typed:error",
    },
    "rust:serde-json": {
      invalid_utf8: "error",
      lone_surrogate: "error",
      i64_max: "ok:9223372036854775807",
      i64_overflow: "tree:ok typed_i64:error",
      depth_257: "error",
      duplicate_keys: "tree:last:2 typed:error",
    },
    "go:encoding-json": {
      invalid_utf8: "replaced_fffd",
      lone_surrogate: "replaced_fffd",
      i64_max: "ok:9223372036854775807",
      i64_overflow: "tree:ok(f64) typed_i64:error",
      depth_257: "ok",
      duplicate_keys: "tree:last:2 typed:last:2",
    },
    "go:encoding-json-v2": {
      invalid_utf8: "error",
      lone_surrogate: "error",
      i64_max: "ok:9223372036854775807",
      i64_overflow: "tree:ok(f64) typed_i64:error",
      depth_257: "ok",
      duplicate_keys: "tree:error typed:error",
    },
    "csharp:system-text-json": {
      invalid_utf8: "error",
      lone_surrogate: "error",
      i64_max: "ok:9223372036854775807",
      i64_overflow: "tree:ok(f64) typed_i64:error",
      depth_257: "error",
      duplicate_keys: "tree:keep(2,last:2) typed:last:2",
    },
    "javascript:v8-json": {
      invalid_utf8: "replaced_fffd(decode)",
      lone_surrogate: "accepted(utf16)",
      i64_max: "lossy_f64:9223372036854776000",
      i64_overflow: "tree:ok(f64:9223372036854776000) typed_i64:na",
      depth_257: "ok",
      duplicate_keys: "tree:last:2 typed:na",
    },
    "python:cpython-json": {
      invalid_utf8: "error",
      lone_surrogate: "accepted(lone_surrogate)",
      i64_max: "ok:9223372036854775807",
      i64_overflow: "tree:ok(bigint:9223372036854775808) typed_i64:na",
      depth_257: "ok",
      duplicate_keys: "tree:last:2 typed:na",
    },
    "zig:std-json": {
      invalid_utf8: "error",
      lone_surrogate: "error",
      i64_max: "ok:9223372036854775807",
      i64_overflow: "tree:ok(number_string) typed_i64:error",
      depth_257: "ok",
      duplicate_keys: "tree:error typed:error",
    },
  };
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
    const expected = expectedProbes[row.id];
    assert.ok(expected, `${row.id}: missing expected probe contract in test`);
    for (const key of requiredProbes) {
      assert.equal(row.probe[key], expected[key], `${row.id}: probe ${key} mismatch`);
    }
  }

  const omTable = report.tables.ordered_map;
  assert.equal(omTable.sizes.length, 1);
  assert.equal(omTable.sizes[0].size, 4_096);
  assert.ok(omTable.sizes[0].rows.length >= 2, `expected at least 2 ordered_map rows, got ${omTable.sizes[0].rows.length}`);
  for (const row of omTable.sizes[0].rows) {
    assert.ok(row.insert_random.median >= 0);
    assert.ok(row.lookup_random.median >= 0);
    assert.ok(row.remove_random.median >= 0);
    assert.ok(row.insert_ascending.median >= 0);
  }

  assert.ok(md.includes("Tsuzuri `std/Json`"));
  assert.ok(md.includes("6 項目プローブ結果"));
  assert.ok(md.includes("標準順序付きマップ比較"));
  assert.ok(md.includes("Tsuzuri `std/Map`"));

  const records = readRecords(metricsDir);
  assert.ok(records.some((r) => r.suite === "libraries-json" && r.language === "tsuzuri" && r.variant === "std-json" && r.workload === "tree_visit"));
  assert.ok(records.some((r) => r.suite === "libraries-json" && r.language === "tsuzuri" && r.variant === "std-json" && r.workload === "typed_decode"));
  assert.ok(records.some((r) => r.suite === "libraries-json" && r.language === "tsuzuri" && r.variant === "std-json" && r.workload === "typed_encode"));
  for (const wl of ["insert_random", "lookup_random", "remove_random", "insert_ascending"]) {
    assert.ok(
      records.some((r) => r.suite === "libraries-ordered-map" && r.size === 4_096 && r.language === "tsuzuri" && r.variant === "std-map" && r.workload === wl && r.metric === "wall_time"),
      `missing libraries-ordered-map wall_time record for ${wl}`,
    );
  }

  // Verify `benchmarks/ordered/Main.tz` preserves its legacy 2-arg CLI format (`<workload> <size> <checksum> <ns>`).
  if (compiler) {
    const orderedBin = join(tmp, `ordered-legacy${exeSuffix}`);
    const built = spawnSync(compiler, ["build", "benchmarks/ordered", "-O0", "--no-kg", "-o", orderedBin], {
      encoding: "utf8",
      env: { ...process.env, TSUZURI_CACHE_DIR: join(tmp, "tz-cache") },
    });
    assert.equal(built.status, 0, `ordered build failed: ${built.stderr}`);
    const run = spawnSync(orderedBin, ["insert_random", "512"], { encoding: "utf8" });
    assert.equal(run.status, 0, `ordered legacy CLI failed: ${run.stderr}`);
    assert.match(run.stdout.trim(), /^insert_random 512 \d+ \d+$/);
  }

  console.log(md);
} finally {
  rmSync(tmp, { recursive: true, force: true });
}

console.log("benchmark_libraries: all checks passed");
