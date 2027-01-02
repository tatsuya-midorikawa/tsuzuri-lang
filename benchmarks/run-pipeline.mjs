// Multi-language concurrent channel pipeline benchmark runner (PX13).
// Compares Tsuzuri, Go, Rust, C#, and Zig across 3 workloads (`channel_transfer`,
// `log_aggregate`, `shared_table`) and configurable worker counts (default `1,4,8`).
//
// Usage:
//   node benchmarks/run-pipeline.mjs [compiler] [--languages tsuzuri,go,rust,csharp,zig]
//     [--workers 1,4,8] [--workloads channel_transfer,log_aggregate,shared_table]
//     [--quick] [--samples N] [--warmups N] [--cpu generic|native]
//     [--metrics dir] [--out file.json] [--markdown file.md]

import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { existsSync, mkdirSync, mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { arch, cpus, platform, release, tmpdir } from "node:os";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { discoverTools } from "./algorithm/run.mjs";
import { captureRun, makeRecord, measureProcess, summarize, writeRecords } from "./metrics.mjs";

const __filename = fileURLToPath(import.meta.url);
const root = resolve(dirname(__filename), "..");
const pipelineRoot = join(root, "benchmarks/pipeline");
const exeSuffix = platform() === "win32" ? ".exe" : "";

export const ALL_LANGUAGES = Object.freeze(["tsuzuri", "go", "rust", "csharp", "zig"]);
export const ALL_WORKLOADS = Object.freeze(["channel_transfer", "log_aggregate", "shared_table"]);
export const DEFAULT_WORKERS = Object.freeze([1, 4, 8]);

export const DEFAULT_TRANSFER_COUNT = 1_000_000;
export const QUICK_TRANSFER_COUNT = 50_000;
export const DEFAULT_LOG_BYTES = 8 * 1024 * 1024;
export const QUICK_LOG_BYTES = 256 * 1024;

const LABELS = Object.freeze({
  tsuzuri: "Tsuzuri",
  go: "Go",
  rust: "Rust",
  csharp: "C#",
  zig: "Zig",
});

const STATUS_CODES = Object.freeze([200, 404, 500]);
const MASK64 = (1n << 64n) - 1n;
const LOG_SEED = 0x5058313350495045n;

const USAGE = "Usage: node benchmarks/run-pipeline.mjs [compiler] [--languages list] [--workers 1,4,8] [--workloads list] [--quick] [--samples N] [--warmups N] [--cpu generic|native] [--metrics dir] [--out file.json] [--markdown file.md]";

function makeSplitMix64(seed) {
  let state = BigInt.asUintN(64, seed);
  return () => {
    state = (state + 0x9e3779b97f4a7c15n) & MASK64;
    let z = state;
    z = ((z ^ (z >> 30n)) * 0xbf58476d1ce4e5b9n) & MASK64;
    z = ((z ^ (z >> 27n)) * 0x94d049bb133111ebn) & MASK64;
    return z ^ (z >> 31n);
  };
}

export function generateLog(targetBytes = DEFAULT_LOG_BYTES) {
  assert.ok(Number.isSafeInteger(targetBytes) && targetBytes > 0, `invalid targetBytes: ${targetBytes}`);
  const next = makeSplitMix64(LOG_SEED);
  const lines = [];
  let bytes = 0;
  while (bytes < targetBytes) {
    const uid = Number(next() % 10000n);
    const status = STATUS_CODES[Number(next() % 3n)];
    const amount = Number(next() % 100000n);
    const line = `${uid},${status},${amount}\n`;
    lines.push(line);
    bytes += line.length;
  }
  return Buffer.from(lines.join(""), "ascii");
}

export function computeChannelTransferOracle(count) {
  assert.ok(Number.isSafeInteger(count) && count >= 0, `invalid count: ${count}`);
  let total = 0n;
  const limit = BigInt(count);
  for (let x = 0n; x < limit; x += 1n) {
    total += (x * 1664525n + 1013904223n) & 0x7fffffffn;
  }
  return total;
}

export function computeLogAggregateOracle(logBuffer) {
  const sums = new Map();
  const text = Buffer.isBuffer(logBuffer) ? logBuffer.toString("ascii") : String(logBuffer);
  let start = 0;
  while (start < text.length) {
    let nl = text.indexOf("\n", start);
    if (nl === -1) nl = text.length;
    if (nl > start) {
      const c1 = text.indexOf(",", start);
      const c2 = text.indexOf(",", c1 + 1);
      assert.ok(c1 > start && c2 > c1 && c2 < nl, `malformed log line at offset ${start}`);
      const uid = Number(text.slice(start, c1));
      const amount = BigInt(text.slice(c2 + 1, nl));
      sums.set(uid, (sums.get(uid) ?? 0n) + amount);
    }
    start = nl + 1;
  }
  let total = 0n;
  for (const [uid, sum] of sums) {
    total += BigInt(uid + 1) * sum;
  }
  return total;
}

export function parseArguments(argv) {
  const defaultCompiler = existsSync(join(root, "target/release", `tsuzuri${exeSuffix}`))
    ? join(root, "target/release", `tsuzuri${exeSuffix}`)
    : join(root, "target/debug", `tsuzuri${exeSuffix}`);
  const options = {
    compiler: defaultCompiler,
    languages: [...ALL_LANGUAGES],
    workers: [...DEFAULT_WORKERS],
    workloads: [...ALL_WORKLOADS],
    quick: false,
    samples: null,
    warmups: null,
    cpu: "generic",
    metrics: null,
    out: null,
    markdown: null,
  };

  let sawCompiler = false;
  for (let i = 0; i < argv.length; i += 1) {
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
    if (next === undefined || next.startsWith("-")) {
      throw new Error(`missing value for ${arg}\n${USAGE}`);
    }
    if (arg === "--languages") {
      const picked = next.split(",").map((s) => s.trim()).filter(Boolean);
      assert.ok(picked.length > 0 && picked.every((l) => ALL_LANGUAGES.includes(l)), `invalid --languages: ${next}`);
      options.languages = [...new Set(picked)];
    } else if (arg === "--workers") {
      const picked = next.split(",").map((s) => Number(s.trim()));
      assert.ok(picked.length > 0 && picked.every((w) => Number.isSafeInteger(w) && w >= 1), `invalid --workers: ${next}`);
      options.workers = [...new Set(picked)];
    } else if (arg === "--workloads") {
      const picked = next.split(",").map((s) => s.trim()).filter(Boolean);
      assert.ok(picked.length > 0 && picked.every((w) => ALL_WORKLOADS.includes(w)), `invalid --workloads: ${next}`);
      options.workloads = [...new Set(picked)];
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
    } else if (arg === "--out") {
      options.out = resolve(next);
    } else if (arg === "--markdown") {
      options.markdown = resolve(next);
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
  const child = spawnSync(command, args, {
    cwd,
    env,
    encoding: "utf8",
    timeout,
    maxBuffer: 128 * 1024 * 1024,
  });
  if (child.error) throw new Error(`${command} ${args.join(" ")}: ${child.error.message}`);
  if (child.status !== 0) {
    throw new Error(`${command} ${args.join(" ")} exited with ${child.status ?? child.signal}:\n${child.stdout}${child.stderr}`);
  }
  return child;
}

function buildLanguage(lang, tools, cpu, workDir) {
  const dir = join(pipelineRoot, lang);
  if (lang === "tsuzuri") {
    if (!tools.tsuzuri) return { skipReason: "tsuzuri compiler not available" };
    const out = join(workDir, `pipeline-tsuzuri${exeSuffix}`);
    const cacheDir = join(workDir, "tz-cache");
    runChecked(tools.tsuzuri.program, ["build", dir, "-O3", "--cpu", cpu, "--no-kg", "-o", out], {
      env: { ...process.env, TSUZURI_CACHE_DIR: cacheDir },
    });
    return {
      version: tools.tsuzuri.version,
      execCmd: out,
      execPrefix: [],
      execEnv: process.env,
    };
  }

  if (lang === "go") {
    if (!tools.go) return { skipReason: "go toolchain not available" };
    const out = join(workDir, `pipeline-go${exeSuffix}`);
    const env = { ...process.env, GOENV: "off", GOTOOLCHAIN: "local", CGO_ENABLED: "0" };
    runChecked(tools.go.program, ["build", "-C", dir, "-o", out, "."], { env });
    return {
      version: tools.go.version,
      execCmd: out,
      execPrefix: [],
      execEnv: env,
    };
  }

  if (lang === "rust") {
    if (!tools.rustc) return { skipReason: "rustc toolchain not available" };
    const out = join(workDir, `pipeline-rust${exeSuffix}`);
    const cpuArgs = cpu === "native" ? ["-C", "target-cpu=native"] : [];
    runChecked(tools.rustc.program, [
      "--edition=2021",
      "-C", "opt-level=3",
      "-C", "lto=thin",
      "-C", "codegen-units=1",
      "-C", "panic=abort",
      ...cpuArgs,
      join(dir, "main.rs"),
      "-o", out,
    ]);
    return {
      version: tools.rustc.version,
      execCmd: out,
      execPrefix: [],
      execEnv: process.env,
    };
  }

  if (lang === "csharp") {
    if (!tools.dotnet) return { skipReason: "dotnet SDK not available" };
    const csEnv = {
      ...process.env,
      DOTNET_CLI_TELEMETRY_OPTOUT: "1",
      DOTNET_NOLOGO: "1",
      DOTNET_ROLL_FORWARD: process.env.DOTNET_ROLL_FORWARD ?? "Major",
    };
    const csproj = join(dir, "PipelineBench.csproj");
    const artDir = join(workDir, "cs-artifacts");
    const outDir = join(workDir, "cs-out");
    runChecked(tools.dotnet.program, [
      "build", csproj,
      "-c", "Release",
      "--nologo",
      "--artifacts-path", artDir,
      "-o", outDir,
    ], { env: csEnv });
    return {
      version: `.NET SDK ${tools.dotnet.version}`,
      execCmd: tools.dotnet.program,
      execPrefix: [join(outDir, "PipelineBench.dll")],
      execEnv: csEnv,
    };
  }

  if (lang === "zig") {
    if (!tools.zig) return { skipReason: "zig toolchain not available (set TSUZURI_ZIG)" };
    const out = join(workDir, `pipeline-zig${exeSuffix}`);
    const mcpu = `-mcpu=${cpu === "native" ? "native" : "baseline"}`;
    runChecked(tools.zig.program, [
      "build-exe",
      join(dir, "main.zig"),
      "-lc",
      "-O", "ReleaseSafe",
      mcpu,
      `-femit-bin=${out}`,
    ], {
      env: {
        ...process.env,
        ZIG_GLOBAL_CACHE_DIR: join(workDir, "zig-global-cache"),
        ZIG_LOCAL_CACHE_DIR: join(workDir, "zig-local-cache"),
      },
    });
    return {
      version: `zig ${tools.zig.version}`,
      execCmd: out,
      execPrefix: [],
      execEnv: process.env,
    };
  }

  return { skipReason: `unknown language: ${lang}` };
}

export function renderMarkdownReport(report) {
  const lines = [
    "# 並行チャネルパイプラインベンチマーク (`benchmarks/pipeline`)",
    "",
    `- **測定日時**: \`${report.measured_at}\``,
    `- **環境**: ${report.host.cpu} (${report.host.arch}, ${report.host.cores} cores, ${report.host.os} ${report.host.os_version}) / \`cpu_mode: ${report.cpu_mode}\``,
    `- **入力**: \`channel_transfer\` = ${report.input.transfer_count.toLocaleString("en-US")} 件 / ログ = ${report.input.log_bytes.toLocaleString("en-US")} bytes (${report.input.log_lines.toLocaleString("en-US")} 行)`,
    `- **反復数**: ${report.samples} サンプル中央値（ワーカー数: ${report.workers.join(", ")}）`,
    "",
  ];

  const langs = Object.keys(report.results);
  for (const workload of report.workloads) {
    lines.push(`## \`${workload}\``, "");
    lines.push("| 言語 | ワーカー | Wall (ms) | CPU (ms) | Peak RSS (MiB) |");
    lines.push("| --- | ---: | ---: | ---: | ---: |");
    for (const lang of langs) {
      const langData = report.results[lang];
      for (const w of report.workers) {
        const cell = langData.workloads[workload]?.[`w${w}`];
        if (!cell) continue;
        const wall = cell.wall_ms.median.toFixed(3);
        const cpu = cell.cpu_ms ? cell.cpu_ms.median.toFixed(1) : "-";
        const rss = cell.peak_rss_bytes ? (cell.peak_rss_bytes.median / (1024 * 1024)).toFixed(2) : "-";
        lines.push(`| **${LABELS[lang]}** | ${w} | ${wall} | ${cpu} | ${rss} |`);
      }
    }
    lines.push("");
  }
  return lines.join("\n");
}

export function runPipelineBenchmark(options) {
  const tools = discoverTools(options.compiler);
  const workDir = mkdtempSync(join(tmpdir(), "tsuzuri-pipeline-bench-"));
  const context = options.metrics ? captureRun(options.metrics, {
    compiler: options.compiler,
    mode: options.quick ? "quick" : "benchmark",
  }) : null;
  const metricRecords = [];

  try {
    const transferCount = options.quick ? QUICK_TRANSFER_COUNT : DEFAULT_TRANSFER_COUNT;
    const logTargetBytes = options.quick ? QUICK_LOG_BYTES : DEFAULT_LOG_BYTES;
    const logBuffer = generateLog(logTargetBytes);
    const logPath = join(workDir, "pipeline-log.csv");
    writeFileSync(logPath, logBuffer);

    let logLines = 0;
    for (let i = 0; i < logBuffer.length; i += 1) {
      if (logBuffer[i] === 10) logLines += 1;
    }

    const expectedChecksums = {
      channel_transfer: computeChannelTransferOracle(transferCount),
      log_aggregate: computeLogAggregateOracle(logBuffer),
    };
    expectedChecksums.shared_table = expectedChecksums.log_aggregate;

    const results = {};
    const skipped = {};
    const canMeasureTime = ["darwin", "linux"].includes(platform());

    for (const lang of options.languages) {
      const built = buildLanguage(lang, tools, options.cpu, workDir);
      if (built.skipReason) {
        console.error(`[pipeline] skip ${lang}: ${built.skipReason}`);
        skipped[lang] = built.skipReason;
        continue;
      }
      console.error(`[pipeline] measuring ${LABELS[lang]} (${built.version})...`);

      const langWorkloads = {};
      for (const workload of options.workloads) {
        const inputArg = workload === "channel_transfer" ? String(transferCount) : logPath;
        const size = workload === "channel_transfer" ? transferCount : logBuffer.length;
        const expected = expectedChecksums[workload];
        const expectedStr = expected.toString();
        langWorkloads[workload] = {};

        for (const w of options.workers) {
          const warmups = options.warmups ?? (options.quick ? 1 : (lang === "csharp" ? 5 : 3));
          const benchOut = runChecked(
            built.execCmd,
            [...built.execPrefix, "bench", workload, String(w), inputArg, String(warmups), String(options.samples)],
            { env: built.execEnv, timeout: 600_000 },
          );
          const parsed = JSON.parse(benchOut.stdout.trim());
          const actual = BigInt(parsed.checksum);
          assert.equal(
            actual,
            expected,
            `${lang}/${workload}/w${w}: checksum mismatch (got ${actual}, expected ${expected})`,
          );
          assert.equal(
            parsed.samples_ms.length,
            options.samples,
            `${lang}/${workload}/w${w}: expected ${options.samples} samples, got ${parsed.samples_ms.length}`,
          );
          const wallSummary = summarize(parsed.samples_ms);

          let cpuSummary = null;
          let rssSummary = null;
          const onceArgs = [...built.execPrefix, "once", workload, String(w), inputArg, expectedStr];
          if (canMeasureTime) {
            const measured = measureProcess(built.execCmd, onceArgs, {
              cwd: root,
              env: built.execEnv,
              runs: options.samples,
              warmups: options.quick ? 0 : 1,
            });
            const cpuSamples = measured.user_ms.map((u, idx) => u + measured.sys_ms[idx]);
            cpuSummary = summarize(cpuSamples);
            rssSummary = summarize(measured.peak_rss_bytes);
          } else {
            runChecked(built.execCmd, onceArgs, { env: built.execEnv });
          }

          langWorkloads[workload][`w${w}`] = {
            workers: w,
            checksum: actual.toString(),
            wall_ms: wallSummary,
            cpu_ms: cpuSummary,
            peak_rss_bytes: rssSummary,
          };

          if (context) {
            const base = {
              suite: "pipeline",
              workload,
              size,
              language: lang,
              variant: `w${w}`,
              opt: "O3",
              cpu_mode: options.cpu,
            };
            metricRecords.push(makeRecord(context, { ...base, metric: "wall_time", samples: wallSummary.samples }));
            if (cpuSummary) {
              metricRecords.push(makeRecord(context, { ...base, metric: "cpu_time", samples: cpuSummary.samples }));
            }
            if (rssSummary) {
              metricRecords.push(makeRecord(context, { ...base, metric: "peak_rss", samples: rssSummary.samples }));
            }
          }
        }
      }

      results[lang] = {
        language: lang,
        label: LABELS[lang],
        toolchain: built.version,
        workloads: langWorkloads,
      };
    }

    if (context && metricRecords.length > 0) {
      writeRecords(options.metrics, "pipeline", metricRecords);
    }

    const processors = cpus();
    const report = {
      suite: "pipeline",
      mode: options.quick ? "quick" : "benchmark",
      measured_at: new Date().toISOString(),
      cpu_mode: options.cpu,
      samples: options.samples,
      workers: options.workers,
      workloads: options.workloads,
      host: {
        os: platform(),
        os_version: platform() === "darwin" ? runChecked("sw_vers", ["-productVersion"]).stdout.trim() : release(),
        arch: arch(),
        cpu: processors[0]?.model ?? "unknown",
        cores: processors.length,
      },
      input: {
        transfer_count: transferCount,
        log_bytes: logBuffer.length,
        log_lines: logLines,
        checksums: {
          channel_transfer: expectedChecksums.channel_transfer.toString(),
          log_aggregate: expectedChecksums.log_aggregate.toString(),
          shared_table: expectedChecksums.shared_table.toString(),
        },
      },
      skipped,
      results,
    };

    if (options.out) {
      mkdirSync(dirname(options.out), { recursive: true });
      writeFileSync(options.out, JSON.stringify(report, null, 2) + "\n");
    }
    if (options.markdown) {
      mkdirSync(dirname(options.markdown), { recursive: true });
      writeFileSync(options.markdown, renderMarkdownReport(report));
    }
    return report;
  } finally {
    rmSync(workDir, { recursive: true, force: true });
  }
}

if (process.argv[1] && resolve(process.argv[1]) === __filename) {
  const options = parseArguments(process.argv.slice(2));
  const report = runPipelineBenchmark(options);
  console.log(renderMarkdownReport(report));
}
