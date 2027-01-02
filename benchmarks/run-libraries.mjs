// Multi-language standard-library comparison runner (`benchmarks/libraries/`).
// Currently supports `--tables json` (7 languages / 8 standard JSON libraries).
//
// Usage:
//   node benchmarks/run-libraries.mjs [compiler] [--tables json] [--languages list]
//     [--quick] [--samples N] [--warmups W] [--cpu generic|native]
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
import { captureRun, makeRecord, summarize, writeRecords } from "./metrics.mjs";

const __filename = fileURLToPath(import.meta.url);
const root = resolve(dirname(__filename), "..");
const libsRoot = join(root, "benchmarks/libraries");
const exeSuffix = platform() === "win32" ? ".exe" : "";

export const ALL_TABLES = Object.freeze(["json"]);

export const JSON_LIBRARY_LANGUAGES = Object.freeze([
  "tsuzuri", "rust", "go", "csharp", "javascript", "python", "zig",
]);

const USAGE = "Usage: node benchmarks/run-libraries.mjs [compiler] [--tables json] [--languages list] [--quick] [--samples N] [--warmups W] [--cpu generic|native] [--metrics dir] [--markdown file.md] [--out file.json]";

export function parseArguments(argv) {
  const defaultCompiler = existsSync(join(root, "target/release", `tsuzuri${exeSuffix}`))
    ? join(root, "target/release", `tsuzuri${exeSuffix}`)
    : join(root, "target/debug", `tsuzuri${exeSuffix}`);
  const options = {
    compiler: defaultCompiler,
    tables: [...ALL_TABLES],
    languages: null,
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
