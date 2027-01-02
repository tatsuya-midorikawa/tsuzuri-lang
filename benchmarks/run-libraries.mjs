// Multi-language standard-library comparison runner (`benchmarks/libraries/`).
// Supports `--tables json,ordered_map` (7-language standard JSON libraries and 5-language ordered maps).
//
// Usage:
//   node benchmarks/run-libraries.mjs [compiler] [--tables json,ordered_map] [--languages list]
//     [--sizes N,...] [--quick] [--samples N] [--warmups W] [--cpu generic|native]
//     [--metrics dir] [--markdown file.md] [--out file.json]

import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { existsSync, mkdirSync, mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { arch, cpus, platform, release, tmpdir } from "node:os";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import {
  DEFAULT_JSON_CORPUS_BYTES,
  QUICK_JSON_CORPUS_BYTES,
  computeExpectedLibraryJsonMetrics,
  generateJsonCorpus,
} from "./algorithm/json_corpus.mjs";
import { discoverTools } from "./algorithm/run.mjs";
import { captureRun, makeRecord, measureProcess, summarize, writeRecords } from "./metrics.mjs";

const __filename = fileURLToPath(import.meta.url);
const root = resolve(dirname(__filename), "..");
const libsRoot = join(root, "benchmarks/libraries");
const exeSuffix = platform() === "win32" ? ".exe" : "";

export const ALL_TABLES = Object.freeze(["json", "ordered_map"]);

export const JSON_LIBRARY_LANGUAGES = Object.freeze([
  "tsuzuri", "rust", "go", "csharp", "javascript", "python", "zig",
]);

export const ORDERED_MAP_LANGUAGES = Object.freeze([
  "tsuzuri", "rust", "cpp", "csharp", "zig",
]);

export const DEFAULT_ORDERED_MAP_SIZES = Object.freeze([10_000, 100_000, 1_000_000]);
export const QUICK_ORDERED_MAP_SIZES = Object.freeze([4_096]);

const USAGE = "Usage: node benchmarks/run-libraries.mjs [compiler] [--tables json,ordered_map] [--languages list] [--sizes N,...] [--quick] [--samples N] [--warmups W] [--cpu generic|native] [--metrics dir] [--markdown file.md] [--out file.json]";

export function parseArguments(argv) {
  const defaultCompiler = existsSync(join(root, "target/release", `tsuzuri${exeSuffix}`))
    ? join(root, "target/release", `tsuzuri${exeSuffix}`)
    : join(root, "target/debug", `tsuzuri${exeSuffix}`);
  const options = {
    compiler: defaultCompiler,
    tables: [...ALL_TABLES],
    languages: null,
    sizes: null,
    quick: false,
    samples: null,
    warmups: null,
    cpu: "generic",
    metrics: null,
    markdown: null,
    out: null,
  };

  let sawCompiler = false;
  for (let i = 0; i < argv.length; i++) {
    const arg = argv[i];
    if (!arg.startsWith("-")) {
      if (sawCompiler) throw new Error(`unexpected positional argument '${arg}'\n${USAGE}`);
      options.compiler = resolve(arg);
      sawCompiler = true;
      continue;
    }
    if (arg === "--quick") {
      options.quick = true;
      continue;
    }
    const next = argv[++i];
    if (next === undefined || next.startsWith("-")) throw new Error(`missing value for ${arg}\n${USAGE}`);
    if (arg === "--tables" || arg === "--table") {
      const picked = next === "all" ? [...ALL_TABLES] : next.split(",").map((s) => s.trim()).filter(Boolean);
      assert.ok(picked.length > 0 && picked.every((t) => ALL_TABLES.includes(t)), `invalid --tables: ${next}`);
      options.tables = [...new Set(picked)];
    } else if (arg === "--languages") {
      const picked = next.split(",").map((s) => s.trim()).filter(Boolean);
      assert.ok(picked.length > 0, `invalid --languages: ${next}`);
      options.languages = [...new Set(picked)];
    } else if (arg === "--sizes") {
      const picked = next.split(",").map((s) => Number(s.trim()));
      assert.ok(picked.length > 0 && picked.every((n) => Number.isSafeInteger(n) && n >= 1), `invalid --sizes: ${next}`);
      options.sizes = [...new Set(picked)];
    } else if (arg === "--samples") {
      options.samples = Number(next);
      assert.ok(Number.isSafeInteger(options.samples) && options.samples >= 1, `invalid --samples: ${next}`);
    } else if (arg === "--warmups") {
      options.warmups = Number(next);
      assert.ok(Number.isSafeInteger(options.warmups) && options.warmups >= 0, `invalid --warmups: ${next}`);
    } else if (arg === "--cpu") {
      assert.ok(["generic", "native"].includes(next), `invalid --cpu: ${next}`);
      options.cpu = next;
    } else if (arg === "--metrics") {
      options.metrics = resolve(next);
    } else if (arg === "--markdown") {
      options.markdown = resolve(next);
    } else if (arg === "--out") {
      options.out = resolve(next);
    } else {
      throw new Error(`unknown option '${arg}'\n${USAGE}`);
    }
  }

  options.samples ??= options.quick ? 1 : 9;
  if (options.metrics && !options.quick) {
    assert.ok(options.samples >= 9, "--metrics in benchmark mode requires >= 9 samples");
  }
  return options;
}

function runChecked(command, args, { cwd = root, env = process.env, timeout = 300_000 } = {}) {
  const child = spawnSync(command, args, { cwd, env, encoding: "utf8", timeout, maxBuffer: 64 * 1024 * 1024 });
  if (child.error) throw new Error(`${command} ${args.join(" ")}: ${child.error.message}`);
  if (child.status !== 0) {
    throw new Error(`${command} ${args.join(" ")} exited with ${child.status ?? child.signal}:\n${child.stdout}${child.stderr}`);
  }
  return child;
}

function buildJsonTargets(languages, tools, cpu, workDir) {
  const targets = [];
  const jsonDir = join(libsRoot, "json");

  for (const lang of languages) {
    if (lang === "tsuzuri") {
      if (!tools.tsuzuri) {
        console.error("[libraries/json] skip tsuzuri: compiler not available");
        continue;
      }
      const out = join(workDir, `lib-json-tsuzuri${exeSuffix}`);
      runChecked(tools.tsuzuri.program, [
        "build", join(jsonDir, "tsuzuri"), "-O3", "--cpu", cpu, "--no-kg", "-o", out,
      ], { env: { ...process.env, TSUZURI_CACHE_DIR: join(workDir, "tz-cache") } });
      targets.push({
        id: "tsuzuri:std-json",
        label: "Tsuzuri `std/Json`",
        language: "tsuzuri",
        variant: "std-json",
        opt: "O3",
        toolchain: tools.tsuzuri.version,
        cmd: out,
        prefix: [],
        env: process.env,
      });
    } else if (lang === "rust") {
      if (!tools.cargo) {
        console.error("[libraries/json] skip rust: cargo not available");
        continue;
      }
      const manifest = join(jsonDir, "rust/Cargo.toml");
      const targetDir = join(workDir, "rust-json-target");
      const env = { ...process.env };
      if (cpu === "native") env.RUSTFLAGS = `${env.RUSTFLAGS ? `${env.RUSTFLAGS} ` : ""}-C target-cpu=native`;
      let built = spawnSync(
        tools.cargo.program,
        ["build", "--release", "--locked", "--offline", "--manifest-path", manifest, "--target-dir", targetDir],
        { cwd: root, env, encoding: "utf8", timeout: 300_000 },
      );
      if (built.error || built.status !== 0) {
        console.error("[libraries/json] rust offline build failed; retrying online (`cargo build --release --locked`)...");
        built = spawnSync(
          tools.cargo.program,
          ["build", "--release", "--locked", "--manifest-path", manifest, "--target-dir", targetDir],
          { cwd: root, env, encoding: "utf8", timeout: 300_000 },
        );
      }
      if (built.error || built.status !== 0) {
        console.error(
          "[libraries/json] skip rust: failed to build serde_json benchmark. "
          + "Fetch crates first with: cargo fetch --locked --manifest-path benchmarks/libraries/json/rust/Cargo.toml",
        );
        continue;
      }
      const bin = join(targetDir, "release", `json-lib-bench${exeSuffix}`);
      targets.push({
        id: "rust:serde-json",
        label: "Rust `serde_json`",
        language: "rust",
        variant: "serde-json",
        opt: "O3",
        toolchain: tools.rustc ? tools.rustc.version : tools.cargo.version,
        cmd: bin,
        prefix: [],
        env: process.env,
      });
    } else if (lang === "go") {
      if (!tools.go) {
        console.error("[libraries/json] skip go: go not available");
        continue;
      }
      const bin = join(workDir, `lib-json-go${exeSuffix}`);
      const env = { ...process.env, GOENV: "off", GOTOOLCHAIN: "local", CGO_ENABLED: "0", GOCACHE: join(workDir, "go-cache") };
      runChecked(tools.go.program, ["build", "-C", join(jsonDir, "go"), "-o", bin, "."], { env });
      targets.push(
        {
          id: "go:encoding-json",
          label: "Go `encoding/json`",
          language: "go",
          variant: "encoding-json",
          opt: "O3",
          toolchain: tools.go.version,
          cmd: bin,
          prefix: ["v1"],
          env,
        },
        {
          id: "go:encoding-json-v2",
          label: "Go `encoding/json/v2`",
          language: "go",
          variant: "encoding-json-v2",
          opt: "O3",
          toolchain: tools.go.version,
          cmd: bin,
          prefix: ["v2"],
          env,
        },
      );
    } else if (lang === "csharp") {
      if (!tools.dotnet) {
        console.error("[libraries/json] skip csharp: dotnet not available");
        continue;
      }
      const csproj = join(jsonDir, "csharp/JsonLibBench.csproj");
      const csEnv = { ...process.env, DOTNET_CLI_TELEMETRY_OPTOUT: "1", DOTNET_NOLOGO: "1" };
      const art = join(workDir, "cs-json-art");
      const outDir = join(workDir, "cs-json-out");
      runChecked(tools.dotnet.program, ["restore", csproj, "--nologo", `--packages=${join(workDir, "nuget-pkgs")}`, "--artifacts-path", art], { env: csEnv });
      runChecked(tools.dotnet.program, ["build", csproj, "-c", "Release", "--no-restore", "--nologo", "--artifacts-path", art, "-o", outDir], { env: csEnv });
      targets.push({
        id: "csharp:system-text-json",
        label: "C# `System.Text.Json`",
        language: "csharp",
        variant: "system-text-json",
        opt: "O3",
        toolchain: `.NET SDK ${tools.dotnet.version}`,
        cmd: tools.dotnet.program,
        prefix: [join(outDir, "JsonLibBench.dll")],
        env: csEnv,
      });
    } else if (lang === "javascript") {
      if (!tools.node) {
        console.error("[libraries/json] skip javascript: node not available");
        continue;
      }
      targets.push({
        id: "javascript:v8-json",
        label: "Node.js `JSON`",
        language: "javascript",
        variant: "v8-json",
        opt: "none",
        toolchain: `Node.js ${tools.node.version}`,
        cmd: tools.node.program,
        prefix: [join(jsonDir, "javascript/main.mjs")],
        env: process.env,
      });
    } else if (lang === "python") {
      if (!tools.python) {
        console.error("[libraries/json] skip python: python3 not available");
        continue;
      }
      targets.push({
        id: "python:cpython-json",
        label: "Python `json`",
        language: "python",
        variant: "cpython-json",
        opt: "none",
        toolchain: tools.python.version,
        cmd: tools.python.program,
        prefix: ["-B", join(jsonDir, "python/main.py")],
        env: { ...process.env, PYTHONDONTWRITEBYTECODE: "1" },
      });
    } else if (lang === "zig") {
      if (!tools.zig) {
        console.error("[libraries/json] skip zig: zig not available");
        continue;
      }
      const out = join(workDir, `lib-json-zig${exeSuffix}`);
      const mcpu = `-mcpu=${cpu === "native" ? "native" : "baseline"}`;
      runChecked(tools.zig.program, [
        "build-exe", join(jsonDir, "zig/main.zig"), "-lc", "-O", "ReleaseSafe", mcpu, `-femit-bin=${out}`,
      ], {
        env: {
          ...process.env,
          ZIG_GLOBAL_CACHE_DIR: join(workDir, "zig-global"),
          ZIG_LOCAL_CACHE_DIR: join(workDir, "zig-local"),
        },
      });
      targets.push({
        id: "zig:std-json",
        label: "Zig `std.json`",
        language: "zig",
        variant: "std-json",
        opt: "O3",
        toolchain: `zig ${tools.zig.version}`,
        cmd: out,
        prefix: [],
        env: process.env,
      });
    }
  }
  return targets;
}

function runJsonTable(options, tools, workDir, context) {
  const langs = options.languages
    ? options.languages.filter((l) => JSON_LIBRARY_LANGUAGES.includes(l))
    : [...JSON_LIBRARY_LANGUAGES];
  assert.ok(langs.length > 0, `no valid languages for json table: ${options.languages?.join(",")}`);

  const corpusBytes = options.quick ? QUICK_JSON_CORPUS_BYTES : DEFAULT_JSON_CORPUS_BYTES;
  const rawCorpus = generateJsonCorpus(corpusBytes, { floatPrices: true });
  const expected = computeExpectedLibraryJsonMetrics(rawCorpus);
  const corpusPath = join(workDir, "lib-json-corpus.json");
  writeFileSync(corpusPath, rawCorpus);

  const targets = buildJsonTargets(langs, tools, options.cpu, workDir);
  const rows = [];
  const probes = {};
  const records = [];

  for (const t of targets) {
    console.error(`[libraries/json] measuring ${t.label} (${t.toolchain})...`);
    const probeOut = runChecked(t.cmd, [...t.prefix, "probe"], { env: t.env });
    probes[t.id] = JSON.parse(probeOut.stdout.trim());

    const warmups = options.warmups ?? (options.quick ? 1 : (["csharp", "javascript"].includes(t.language) ? 5 : t.language === "python" ? 1 : 3));
    const benchOut = runChecked(t.cmd, [...t.prefix, "bench", corpusPath, String(warmups), String(options.samples)], {
      env: t.env,
      timeout: 600_000,
    });
    const parsed = JSON.parse(benchOut.stdout.trim());
    assert.equal(parsed.raw_bytes, expected.raw_bytes, `${t.id}: raw_bytes mismatch`);
    assert.equal(parsed.node_count, expected.node_count, `${t.id}: node_count mismatch`);
    assert.equal(parsed.str_bytes, expected.str_bytes, `${t.id}: str_bytes mismatch`);
    const relErr = Math.abs(parsed.num_sum - expected.num_sum) / Math.max(1, Math.abs(expected.num_sum));
    assert.ok(relErr <= 1e-11, `${t.id}: num_sum mismatch (got ${parsed.num_sum}, expected ${expected.num_sum})`);
    assert.equal(parsed.order_count, expected.order_count, `${t.id}: order_count mismatch`);
    assert.equal(parsed.typed_checksum >>> 0, expected.typed_checksum, `${t.id}: typed_checksum mismatch`);
    assert.equal(parsed.roundtrip_checksum >>> 0, expected.typed_checksum, `${t.id}: roundtrip_checksum mismatch`);

    const treeVisit = summarize(parsed.tree_visit_ms);
    const typedDecode = Array.isArray(parsed.typed_decode_ms) ? summarize(parsed.typed_decode_ms) : null;
    const typedEncode = summarize(parsed.typed_encode_ms);

    rows.push({
      id: t.id,
      label: t.label,
      language: t.language,
      variant: t.variant,
      toolchain: t.toolchain,
      encoded_bytes: parsed.encoded_bytes,
      tree_visit: treeVisit,
      typed_decode: typedDecode,
      typed_encode: typedEncode,
      probe: probes[t.id],
    });

    if (context) {
      const base = {
        suite: "libraries-json",
        size: rawCorpus.length,
        language: t.language,
        variant: t.variant,
        opt: t.opt,
        cpu_mode: options.cpu,
        metric: "wall_time",
      };
      records.push(makeRecord(context, { ...base, workload: "tree_visit", samples: parsed.tree_visit_ms }));
      if (typedDecode) {
        records.push(makeRecord(context, { ...base, workload: "typed_decode", samples: parsed.typed_decode_ms }));
      }
      records.push(makeRecord(context, { ...base, workload: "typed_encode", samples: parsed.typed_encode_ms }));
    }
  }

  if (context && records.length > 0) {
    writeRecords(options.metrics, "libraries-json", records);
  }

  return {
    table: "json",
    corpus: expected,
    rows,
    probes,
  };
}

function buildOrderedMapTargets(languages, tools, cpu, workDir) {
  const targets = [];
  const omDir = join(libsRoot, "ordered_map");
  const nativeArchFlag = ["x64", "ia32"].includes(arch()) ? "-march=native" : "-mcpu=native";

  for (const lang of languages) {
    if (lang === "tsuzuri") {
      if (!tools.tsuzuri) {
        console.error("[libraries/ordered_map] skip tsuzuri: compiler not available");
        continue;
      }
      const out = join(workDir, `lib-om-tsuzuri${exeSuffix}`);
      runChecked(tools.tsuzuri.program, [
        "build", join(root, "benchmarks/ordered"), "-O3", "--cpu", cpu, "--no-kg", "-o", out,
      ], { env: { ...process.env, TSUZURI_CACHE_DIR: join(workDir, "tz-cache") } });
      targets.push({
        id: "tsuzuri:std-map",
        label: "Tsuzuri `std/Map`",
        language: "tsuzuri",
        variant: "std-map",
        opt: "O3",
        toolchain: tools.tsuzuri.version,
        cmd: out,
        prefix: [],
        env: process.env,
      });
    } else if (lang === "rust") {
      if (!tools.rustc) {
        console.error("[libraries/ordered_map] skip rust: rustc not available");
        continue;
      }
      const out = join(workDir, `lib-om-rust${exeSuffix}`);
      const flags = [
        "--edition=2021", "-C", "opt-level=3", "-C", "lto=thin", "-C", "codegen-units=1", "-C", "panic=abort",
      ];
      if (cpu === "native") flags.push("-C", "target-cpu=native");
      runChecked(tools.rustc.program, [...flags, join(omDir, "rust/main.rs"), "-o", out]);
      targets.push({
        id: "rust:btreemap",
        label: "Rust `BTreeMap`",
        language: "rust",
        variant: "btreemap",
        opt: "O3",
        toolchain: tools.rustc.version,
        cmd: out,
        prefix: [],
        env: process.env,
      });
    } else if (lang === "cpp") {
      if (!tools.clang) {
        console.error("[libraries/ordered_map] skip cpp: clang not available");
        continue;
      }
      const out = join(workDir, `lib-om-cpp${exeSuffix}`);
      const flags = ["--driver-mode=g++", "-std=c++20", "-O3", "-Wall", "-Wextra"];
      if (cpu === "native") flags.push(nativeArchFlag);
      runChecked(tools.clang.program, [...flags, join(omDir, "cpp/main.cpp"), "-o", out]);
      targets.push({
        id: "cpp:std-map",
        label: "C++ `std::map`",
        language: "cpp",
        variant: "std-map",
        opt: "O3",
        toolchain: tools.clang.version,
        cmd: out,
        prefix: [],
        env: process.env,
      });
    } else if (lang === "csharp") {
      if (!tools.dotnet) {
        console.error("[libraries/ordered_map] skip csharp: dotnet not available");
        continue;
      }
      const csproj = join(omDir, "csharp/OrderedMapBench.csproj");
      const csEnv = { ...process.env, DOTNET_CLI_TELEMETRY_OPTOUT: "1", DOTNET_NOLOGO: "1" };
      const art = join(workDir, "cs-om-art");
      const outDir = join(workDir, "cs-om-out");
      runChecked(tools.dotnet.program, ["restore", csproj, "--nologo", `--packages=${join(workDir, "nuget-pkgs")}`, "--artifacts-path", art], { env: csEnv });
      runChecked(tools.dotnet.program, ["build", csproj, "-c", "Release", "--no-restore", "--nologo", "--artifacts-path", art, "-o", outDir], { env: csEnv });
      targets.push({
        id: "csharp:sorted-dictionary",
        label: "C# `SortedDictionary`",
        language: "csharp",
        variant: "sorted-dictionary",
        opt: "O3",
        toolchain: `.NET SDK ${tools.dotnet.version}`,
        cmd: tools.dotnet.program,
        prefix: [join(outDir, "OrderedMapBench.dll")],
        env: csEnv,
      });
    } else if (lang === "zig") {
      if (!tools.zig) {
        console.error("[libraries/ordered_map] skip zig: zig not available");
        continue;
      }
      const out = join(workDir, `lib-om-zig${exeSuffix}`);
      const mcpu = `-mcpu=${cpu === "native" ? "native" : "baseline"}`;
      runChecked(tools.zig.program, [
        "build-exe", join(omDir, "zig/main.zig"), "-lc", "-O", "ReleaseSafe", mcpu, `-femit-bin=${out}`,
      ], {
        env: {
          ...process.env,
          ZIG_GLOBAL_CACHE_DIR: join(workDir, "zig-global"),
          ZIG_LOCAL_CACHE_DIR: join(workDir, "zig-local"),
        },
      });
      targets.push({
        id: "zig:std-treap",
        label: "Zig `std.Treap`",
        language: "zig",
        variant: "std-treap",
        opt: "O3",
        toolchain: `zig ${tools.zig.version}`,
        cmd: out,
        prefix: [],
        env: process.env,
      });
    }
  }
  return targets;
}

function runOrderedMapTable(options, tools, workDir, context) {
  const langs = options.languages
    ? options.languages.filter((l) => ORDERED_MAP_LANGUAGES.includes(l))
    : [...ORDERED_MAP_LANGUAGES];
  assert.ok(langs.length > 0, `no valid languages for ordered_map table: ${options.languages?.join(",")}`);

  const sizes = options.sizes ?? (options.quick ? [...QUICK_ORDERED_MAP_SIZES] : [...DEFAULT_ORDERED_MAP_SIZES]);
  const targets = buildOrderedMapTargets(langs, tools, options.cpu, workDir);
  const rssRuns = options.quick ? 1 : (options.metrics ? 9 : 5);
  const canMeasureRss = ["darwin", "linux"].includes(platform());

  const bySize = [];
  const records = [];

  for (const size of sizes) {
    let expected = null;
    const rows = [];
    for (const t of targets) {
      console.error(`[libraries/ordered_map] measuring ${t.label} at N=${size.toLocaleString("en-US")} (${t.toolchain})...`);
      const verifyOut = runChecked(t.cmd, [...t.prefix, "verify", String(size)], { env: t.env, timeout: 600_000 });
      const verified = JSON.parse(verifyOut.stdout.trim());
      assert.equal(verified.size, size, `${t.id}: verify size mismatch`);
      assert.equal(verified.asc_len, size, `${t.id}: verify asc_len mismatch`);
      if (!expected) {
        expected = verified;
      } else {
        assert.equal(verified.insert_len, expected.insert_len, `${t.id} (N=${size}): insert_len mismatch`);
        assert.equal(verified.insert_hash >>> 0, expected.insert_hash >>> 0, `${t.id} (N=${size}): insert_hash mismatch`);
        assert.equal(verified.half_delete_len, expected.half_delete_len, `${t.id} (N=${size}): half_delete_len mismatch`);
        assert.equal(verified.half_delete_hash >>> 0, expected.half_delete_hash >>> 0, `${t.id} (N=${size}): half_delete_hash mismatch`);
        assert.equal(String(verified.lookup_checksum), String(expected.lookup_checksum), `${t.id} (N=${size}): lookup_checksum mismatch`);
      }

      const warmups = options.warmups ?? (options.quick ? 1 : (t.language === "csharp" ? 3 : 2));
      const benchOut = runChecked(t.cmd, [...t.prefix, "lib-bench", String(size), String(warmups), String(options.samples)], {
        env: t.env,
        timeout: 900_000,
      });
      const parsed = JSON.parse(benchOut.stdout.trim());
      assert.equal(parsed.size, size, `${t.id} (N=${size}): bench size mismatch`);
      assert.equal(parsed.insert_len, expected.insert_len, `${t.id} (N=${size}): bench insert_len mismatch`);
      assert.equal(String(parsed.lookup_checksum), String(expected.lookup_checksum), `${t.id} (N=${size}): bench lookup_checksum mismatch`);
      assert.equal(parsed.remove_len, 0, `${t.id} (N=${size}): bench remove_len must be 0`);
      assert.equal(parsed.asc_len, size, `${t.id} (N=${size}): bench asc_len mismatch`);

      let peakRss = null;
      let peakRssSamples = null;
      if (canMeasureRss) {
        const m = measureProcess(t.cmd, [...t.prefix, "insert_random", String(size)], {
          cwd: root,
          env: t.env,
          runs: rssRuns,
          warmups: 0,
        });
        peakRssSamples = m.peak_rss_bytes;
        peakRss = summarize(peakRssSamples);
      }

      const insertRandom = summarize(parsed.insert_random_ms);
      const lookupRandom = summarize(parsed.lookup_random_ms);
      const removeRandom = summarize(parsed.remove_random_ms);
      const insertAscending = summarize(parsed.insert_ascending_ms);

      rows.push({
        id: t.id,
        label: t.label,
        language: t.language,
        variant: t.variant,
        toolchain: t.toolchain,
        insert_random: insertRandom,
        lookup_random: lookupRandom,
        remove_random: removeRandom,
        insert_ascending: insertAscending,
        peak_rss_bytes: peakRss,
      });

      if (context) {
        const base = {
          suite: "libraries-ordered-map",
          size,
          language: t.language,
          variant: t.variant,
          opt: t.opt,
          cpu_mode: options.cpu,
        };
        records.push(makeRecord(context, { ...base, workload: "insert_random", metric: "wall_time", samples: parsed.insert_random_ms }));
        records.push(makeRecord(context, { ...base, workload: "lookup_random", metric: "wall_time", samples: parsed.lookup_random_ms }));
        records.push(makeRecord(context, { ...base, workload: "remove_random", metric: "wall_time", samples: parsed.remove_random_ms }));
        records.push(makeRecord(context, { ...base, workload: "insert_ascending", metric: "wall_time", samples: parsed.insert_ascending_ms }));
        if (peakRssSamples) {
          records.push(makeRecord(context, { ...base, workload: "insert_random", metric: "peak_rss", samples: peakRssSamples }));
        }
      }
    }
    bySize.push({ size, verification: expected, rows });
  }

  if (context && records.length > 0) {
    writeRecords(options.metrics, "libraries-ordered-map", records);
  }

  return {
    table: "ordered_map",
    sizes: bySize,
  };
}

export function renderLibrariesMarkdown(report) {
  const sections = [];
  if (report.tables?.json) {
    const t = report.tables.json;
    const sizeLabel = t.corpus.raw_bytes % (1024 * 1024) === 0
      ? `${t.corpus.raw_bytes / (1024 * 1024)} MiB`
      : `${(t.corpus.raw_bytes / 1024).toFixed(0)} KiB`;
    const lines = [
      `# 標準 JSON ライブラリ比較（${sizeLabel} 注文 JSON コーパス、小数価格付き）`,
      "",
      `- **測定日時**: \`${report.measured_at}\``,
      `- **環境**: ${report.host.cpu} (${report.host.arch}, ${report.host.cores} cores, ${report.host.os} ${report.host.os_version}) / \`cpu_mode: ${report.cpu_mode}\``,
      `- **入力コーパス**: **${t.corpus.raw_bytes.toLocaleString("en-US")} bytes** (ノード数 \`${t.corpus.node_count}\`, 文字列バイト合計 \`${t.corpus.str_bytes}\`, 注文数 \`${t.corpus.order_count}\`, チェックサム \`${t.corpus.typed_checksum}\`)`,
      `- **反復数**: **${report.samples} サンプル中央値**`,
      "",
      "| ライブラリ | `tree_visit` (ms) | `typed_decode` (ms) | `typed_encode` (ms) | 出力サイズ (B) |",
      "| --- | ---: | ---: | ---: | ---: |",
    ];
    for (const r of t.rows) {
      const tv = r.tree_visit.median.toFixed(3);
      const td = r.typed_decode ? r.typed_decode.median.toFixed(3) : "–";
      const te = r.typed_encode.median.toFixed(3);
      lines.push(`| ${r.label} | ${tv} | ${td} | ${te} | ${r.encoded_bytes.toLocaleString("en-US")} |`);
    }
    lines.push(
      "",
      "## ライブラリごとの入力の扱い（6 項目プローブ結果）",
      "",
      "| ライブラリ | 不正 UTF-8 | 孤立サロゲート | `i64` 最大値 | `i64` オーバーフロー | 深さ 257 | 重複キー |",
      "| --- | --- | --- | --- | --- | --- | --- |",
    );
    for (const r of t.rows) {
      const p = r.probe;
      lines.push(`| ${r.label} | \`${p.invalid_utf8}\` | \`${p.lone_surrogate}\` | \`${p.i64_max}\` | \`${p.i64_overflow}\` | \`${p.depth_257}\` | \`${p.duplicate_keys}\` |`);
    }
    lines.push("");
    sections.push(lines.join("\n"));
  }
  if (report.tables?.ordered_map) {
    const om = report.tables.ordered_map;
    const lines = [
      "# 標準順序付きマップ比較（5 言語）",
      "",
      `- **測定日時**: \`${report.measured_at}\``,
      `- **環境**: ${report.host.cpu} (${report.host.arch}, ${report.host.cores} cores, ${report.host.os} ${report.host.os_version}) / \`cpu_mode: ${report.cpu_mode}\``,
      `- **反復数**: **${report.samples} サンプル中央値**`,
      "",
    ];
    for (const block of om.sizes) {
      const v = block.verification;
      lines.push(
        `## N = ${block.size.toLocaleString("en-US")} 件`,
        "",
        `- **検証値**: 挿入後 \`len=${v.insert_len}\` / \`hash=${v.insert_hash}\`, 半数削除後 \`len=${v.half_delete_len}\` / \`hash=${v.half_delete_hash}\`, 検索 \`checksum=${v.lookup_checksum}\``,
        "",
        "| ライブラリ | `insert_random` (ms) | `lookup_random` (ms) | `remove_random` (ms) | `insert_ascending` (ms) | ピーク RSS (MiB) |",
        "| --- | ---: | ---: | ---: | ---: | ---: |",
      );
      for (const r of block.rows) {
        const rss = r.peak_rss_bytes ? (r.peak_rss_bytes.median / (1024 * 1024)).toFixed(2) : "–";
        lines.push(
          `| ${r.label} | ${r.insert_random.median.toFixed(3)} | ${r.lookup_random.median.toFixed(3)} | ${r.remove_random.median.toFixed(3)} | ${r.insert_ascending.median.toFixed(3)} | ${rss} |`,
        );
      }
      lines.push("");
    }
    sections.push(lines.join("\n"));
  }
  return sections.join("\n---\n\n");
}

export function runLibrariesBenchmark(options) {
  const tools = discoverTools(options.compiler);
  const workDir = mkdtempSync(join(tmpdir(), "tsuzuri-lib-bench-"));
  const context = options.metrics ? captureRun(options.metrics, {
    compiler: options.compiler,
    mode: options.quick ? "quick" : "benchmark",
  }) : null;

  try {
    const tables = {};
    if (options.tables.includes("json")) {
      tables.json = runJsonTable(options, tools, workDir, context);
    }
    if (options.tables.includes("ordered_map")) {
      tables.ordered_map = runOrderedMapTable(options, tools, workDir, context);
    }

    const processors = cpus();
    const report = {
      suite: "libraries",
      mode: options.quick ? "quick" : "benchmark",
      measured_at: new Date().toISOString(),
      cpu_mode: options.cpu,
      samples: options.samples,
      host: {
        os: platform(),
        os_version: platform() === "darwin" ? runChecked("sw_vers", ["-productVersion"]).stdout.trim() : release(),
        arch: arch(),
        cpu: processors[0]?.model ?? "unknown",
        cores: processors.length,
      },
      tables,
    };

    if (options.out) {
      mkdirSync(dirname(options.out), { recursive: true });
      writeFileSync(options.out, JSON.stringify(report, null, 2) + "\n");
    }
    if (options.markdown) {
      mkdirSync(dirname(options.markdown), { recursive: true });
      writeFileSync(options.markdown, renderLibrariesMarkdown(report));
    }
    return report;
  } finally {
    rmSync(workDir, { recursive: true, force: true });
  }
}

if (process.argv[1] && resolve(process.argv[1]) === __filename) {
  const options = parseArguments(process.argv.slice(2));
  const report = runLibrariesBenchmark(options);
  console.log(renderLibrariesMarkdown(report));
}
