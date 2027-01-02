// PX07: what it costs Tsuzuri to hand an owned value from function to function and to drop a value that was moved away.
//   handoff    benchmarks/handoff, one table walk over one record layout written twice: `fp` threads the owned state through arguments
//              and result tuples, `imp` updates it through `ref mut`. Gives the instructions of one call and of one byte.
//   algorithm  the two Tsuzuri implementations of each benchmarks/algorithm suite. Gives, for one sample of its `bench` mode, the
//              instructions, the calls of free(NULL) and the growth of the peak RSS, and counts the drops in the IR that `--emit llvm` writes.
//   --profile  (PX10) instead of the two suites: where the functional implementation of each benchmarks/algorithm suite spends its
//              work. Gives the functions that call malloc, calloc and realloc with their calls and bytes for one sample of `bench`
//              (benchmarks/handoff/alloc_probe.c in a build of the system allocator), and the functions on top of the stack in the
//              samples of a profiler (`sample` on macOS: 1 ms of run time each; `perf record` on Linux: user-mode instructions).
//              It builds with the first mode of --lto, prints tables and writes no records.
// Each program is built twice: with the LTO mode that -O3 chooses by itself (ThinLTO for a large program) and with `--lto full`.
// A count is the difference between two runs that only repeat the work a different number of times, so what a process does once (startup,
// the corpus, compiling the patterns) cancels out. Retired instructions hardly depend on the load of the machine: the table gives the median
// of --samples measurements, and `--metrics` keeps them all (fewer than 9 make `quick` records). The frees are counted once, because they
// are the same in every run. There is no threshold: the runner records what it measured, and says so where the host cannot count instructions.
import assert from "node:assert/strict";
import { spawn, spawnSync } from "node:child_process";
import { createHash } from "node:crypto";
import { existsSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { loadavg, platform, tmpdir } from "node:os";
import { basename, dirname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { generateBpTreeCorpus } from "./algorithm/bptree_corpus.mjs";
import { generateCanonicalDeflate, generateCorpus } from "./algorithm/corpus.mjs";
import { generateDijkstraCorpus } from "./algorithm/dijkstra_corpus.mjs";
import { generateJsonCorpus } from "./algorithm/json_corpus.mjs";
import { generateRegexCorpus } from "./algorithm/regex_corpus.mjs";
import {
  buildAllocProbe, buildFreeProbe, captureRun, countAllocations, countFrees, countInstructions, counterProblem, makeRecord,
  measureProcess, median, parseInstructions, writeRecords,
} from "./metrics.mjs";

export { buildFreeProbe, countFrees, parseInstructions };

const root = resolve(dirname(fileURLToPath(import.meta.url)), "..");
const exeSuffix = platform() === "win32" ? ".exe" : "";
const usage = "Usage: node benchmarks/run-handoff.mjs [compiler] [--samples N] [--metrics DIR] [--lto default|full|both] [--suite handoff|algorithm|all] [--profile]";
const UNMEASURED = "測れない";
const LTO_FLAGS = { default: [], full: ["--lto", "full"] };
const LTO_LABELS = { default: "既定", full: "`--lto full`" };
const STYLES = ["fp", "imp"];
const IMPLEMENTATIONS = ["tsuzuri", "tsuzuri_fp"];

// benchmarks/handoff walks a text of 1 MiB `reps` times, `window` bytes per call. The short window makes 32,512 more calls per repetition.
const TEXT_BYTES = 1_048_576;
const REPETITIONS = [10, 30];
const CALLS = { short: TEXT_BYTES / 32, long: TEXT_BYTES / 4096 };
// The sample counts of `bench`: the first pair gives instructions and frees, the second the peak RSS.
const BENCH_SAMPLES = [10, 30];
const RSS_SAMPLES = [20, 40];
const REPEATED = REPETITIONS[1] - REPETITIONS[0];
const benchArguments = (corpora, count) => ["bench", ...corpora, "0", String(count)];
// --profile: the profiler watches a run of `bench` that would take minutes for PROFILE_SECONDS, after the
// PROFILE_WARMUP_MS in which the program starts and reads its corpus, and the tables list the PROFILE_TOP first functions.
const PROFILE_WARMUP_MS = 500;
const PROFILE_SECONDS = 2;
const PROFILE_BENCH = 100_000;
const PROFILE_TOP = 10;

export function parseArguments(args) {
  const options = { compiler: join(root, `target/release/tsuzuri${exeSuffix}`), samples: 9, metrics: null, lto: ["default", "full"], suites: ["handoff", "algorithm"], profile: false };
  const choice = (flag, value, all, every) => {
    if (value === every) return all;
    if (!all.includes(value)) throw new Error(`invalid ${flag}: ${value}\n${usage}`);
    return [value];
  };
  let positional = false;
  for (let index = 0; index < args.length; ++index) {
    const flag = args[index];
    if (!flag.startsWith("--")) {
      if (positional) throw new Error(`unexpected positional argument: ${flag}\n${usage}`);
      options.compiler = resolve(flag);
      positional = true;
      continue;
    }
    if (flag === "--profile") {
      options.profile = true;
      continue;
    }
    if (!["--samples", "--metrics", "--lto", "--suite"].includes(flag)) throw new Error(`unknown flag: ${flag}\n${usage}`);
    const value = args[++index];
    if (value === undefined || value.startsWith("--")) throw new Error(`missing value for ${flag}\n${usage}`);
    if (flag === "--metrics") options.metrics = resolve(value);
    else if (flag === "--lto") options.lto = choice(flag, value, options.lto, "both");
    else if (flag === "--suite") options.suites = choice(flag, value, options.suites, "all");
    else {
      if (!/^[1-9]\d{0,2}$/.test(value)) throw new Error(`invalid --samples: ${value}\n${usage}`);
      options.samples = Number(value);
    }
  }
  if (options.profile && options.metrics) throw new Error(`--profile writes no records: omit --metrics\n${usage}`);
  return options;
}

function execute(command, args, { env = process.env } = {}) {
  const child = spawnSync(command, args, { cwd: root, env, encoding: "utf8", timeout: 600_000, maxBuffer: 64 * 1024 * 1024 });
  if (child.error) throw new Error(`${command} ${args.join(" ")}: ${child.error.message}`);
  if (child.status !== 0) throw new Error(`${command} ${args.join(" ")} exited with ${child.status ?? child.signal}:\n${child.stdout}${child.stderr}`);
  return child;
}

function measureHandoff(executable, style, samples) {
  const walk = (window, reps) => {
    const { stdout, instructions } = countInstructions(executable, [style, "1", String(window), String(reps)]);
    // Every transition of MODE 1 extends the match, so each repetition matches the whole text.
    assert.equal(stdout.trim(), String(reps * TEXT_BYTES), `${style} window ${window}: matched length`);
    return instructions;
  };
  const measured = { calls: REPEATED * (CALLS.short - CALLS.long), bytes: REPEATED * TEXT_BYTES, call: [], byte: [] };
  for (let sample = 0; sample < samples; ++sample) {
    const [short, long] = [32, 4096].map((window) => walk(window, REPETITIONS[1]) - walk(window, REPETITIONS[0]));
    // Both windows walk the same bytes, so the difference is the cost of the additional calls.
    const calls = short - long;
    measured.call.push(calls);
    measured.byte.push(Math.round(long - (calls / measured.calls) * REPEATED * CALLS.long));
  }
  return measured;
}

function measureAlgorithm(executable, corpora, samples, { counted, probe }) {
  const bench = (count) => benchArguments(corpora, count);
  const measured = { samples: BENCH_SAMPLES[1] - BENCH_SAMPLES[0], instructions: [], rss: [[], []], nullFrees: null };
  // The hosts that can load the probe are the ones whose peak RSS measureProcess can read.
  for (let sample = 0; sample < samples; ++sample) {
    if (counted) {
      const [low, high] = BENCH_SAMPLES.map((count) => countInstructions(executable, bench(count)).instructions);
      measured.instructions.push(high - low);
    }
    if (probe) RSS_SAMPLES.forEach((count, index) =>
      measured.rss[index].push(measureProcess(executable, bench(count), { runs: 1, warmups: 0 }).peak_rss_bytes[0]));
  }
  if (probe) {
    const [low, high] = BENCH_SAMPLES.map((count) => countFrees(probe, executable, bench(count), { timeoutMs: 600_000 }).null);
    measured.nullFrees = high - low;
  }
  return measured;
}

// The functions of a program in the order of their addresses, from the output of `nm -n`: the symbols of the text
// section (`T`, `t`) and the weak functions of ELF (`W`). Mach-O puts `_` before every name.
export function parseSymbols(listing, system) {
  const prefix = system === "darwin" ? "_" : "";
  return [...listing.matchAll(/^([0-9a-f]+) [tTW] (\S+)$/gm)].map(([, address, name]) => ({ address: Number.parseInt(address, 16), name: name.slice(prefix.length) }));
}

// The function that holds an address: the last one that starts at or before it, or null before the first function.
export function symbolAt(symbols, address) {
  let low = 0, high = symbols.length;
  while (low < high) {
    const middle = (low + high) >> 1;
    if (symbols[middle].address <= address) low = middle + 1;
    else high = middle;
  }
  return low === 0 ? null : symbols[low - 1].name;
}

// The functions on top of the stack in a report of `sample` (macOS), with their share of all samples. The report lists
// the functions that have five samples or more.
export function parseSample(report) {
  const total = [...report.matchAll(/^\s+(\d+) Thread_/gm)].reduce((sum, [, count]) => sum + Number(count), 0);
  const section = report.split(/^Sort by top of stack[^\n]*\n/m)[1] ?? "";
  const functions = [];
  for (const line of section.split("\n")) {
    const row = line.match(/^\s+(.+?)\s+\(in ([^)]+)\)\s+(\d+)$/);
    if (!row) break;
    functions.push({ name: row[1], image: row[2], share: Number(row[3]) / total });
  }
  return functions;
}

// The functions of a report of `perf report --stdio --no-children --sort symbol` (Linux), with their share of the event.
export function parsePerfReport(report) {
  return [...report.matchAll(/^\s+(\d+(?:\.\d+)?)%\s+\[[.k]\]\s+(\S.*?)\s*$/gm)].map(([, percent, name]) => ({ name, share: Number(percent) / 100 }));
}

// --profile: the functions that allocate in one sample of `bench`, most calls first (then most bytes, then by name,
// so that two runs print the same table). Several calls in one function are `sites` of one row; `function` is null
// for the calls from outside the program's code. A site counts when every sample calls it at least once on average:
// `bench` also formats the times it measured, and how often that allocates changes with their digits from run to run.
function profileAllocations(probe, executable, bench, system) {
  const [low, high] = BENCH_SAMPLES.map((count) => countAllocations(probe, executable, bench(count), { timeoutMs: 600_000 }).sites);
  const symbols = parseSymbols(execute("nm", ["-n", executable]).stdout, system);
  const samples = BENCH_SAMPLES[1] - BENCH_SAMPLES[0];
  const rows = new Map();
  for (const [site, { calls, bytes }] of high) {
    const before = low.get(site) ?? { calls: 0, bytes: 0 };
    if (calls - before.calls < samples) continue;
    const name = site === 0 ? null : symbolAt(symbols, site);
    const row = rows.get(name) ?? { function: name, sites: 0, calls: 0, bytes: 0 };
    row.sites += 1;
    row.calls += (calls - before.calls) / samples;
    row.bytes += (bytes - before.bytes) / samples;
    rows.set(name, row);
  }
  return [...rows.values()].sort((left, right) => right.calls - left.calls || right.bytes - left.bytes
    || ((left.function ?? "") < (right.function ?? "") ? -1 : 1));
}

// One run of a tool of the host's profiler: what it wrote, or `reason`, the first line of why it failed.
function profilerRun(command, args) {
  const child = spawnSync(command, args, { cwd: root, encoding: "utf8", timeout: 600_000, maxBuffer: 64 * 1024 * 1024 });
  if (!child.error && child.status === 0) return { stdout: child.stdout, reason: null };
  const line = child.error?.message ?? child.stderr.split(/\r?\n/).map((text) => text.trim()).find(Boolean);
  return { stdout: null, reason: `${command}: ${line ?? `exited with ${child.status ?? child.signal}`}` };
}

// --profile: where a run of `bench` spends its time, by the profiler of each host. `functions` is empty with a `reason`
// when the profiler fails (no permission for the counter, no `perf` in a container).
const PROFILERS = {
  // `sample` reads the stack of the running program every millisecond for PROFILE_SECONDS.
  darwin(executable, bench, directory) {
    const report = join(directory, "sample.txt");
    const program = spawn(executable, bench(PROFILE_BENCH), { cwd: root, stdio: "ignore" });
    Atomics.wait(new Int32Array(new SharedArrayBuffer(4)), 0, 0, PROFILE_WARMUP_MS);
    const { reason } = profilerRun("sample", [String(program.pid), String(PROFILE_SECONDS), "1", "-file", report]);
    program.kill("SIGKILL");
    return { unit: "samples", reason, functions: reason ? [] : parseSample(readFileSync(report, "utf8")) };
  },
  // `perf record` samples the user-mode instructions of a whole run.
  linux(executable, bench, directory) {
    const data = join(directory, "perf.data");
    const recorded = profilerRun("perf", ["record", "-q", "-e", "instructions:u", "-o", data, "--", executable, ...bench(BENCH_SAMPLES[1])]);
    const { stdout, reason } = recorded.reason ? recorded : profilerRun("perf", ["report", "--stdio", "--no-children", "--sort", "symbol", "-i", data]);
    return { unit: "instructions", reason, functions: reason ? [] : parsePerfReport(stdout) };
  },
};

// What `--emit llvm` writes before LLVM optimizes it: how much work the compiler leaves to LLVM. It does not depend on the LTO mode.
export function countIr(text) {
  const occurrences = (needle) => text.split(needle).length - 1;
  return { lines: occurrences("\n"), frees: occurrences("call void @tz.free("), zeros: occurrences("zeroinitializer, ptr") };
}

function writeCorpora(directory) {
  const write = (name, bytes) => {
    const file = join(directory, name);
    writeFileSync(file, bytes);
    return file;
  };
  const raw = generateCorpus();
  return {
    deflate: [write("deflate.raw", raw), write("deflate.deflate", generateCanonicalDeflate(raw))],
    regex: [write("regex.txt", generateRegexCorpus())],
    dijkstra: [write("dijkstra.csv", generateDijkstraCorpus())],
    json: [write("json.json", generateJsonCorpus())],
    bptree: [write("bptree.bin", generateBpTreeCorpus())],
  };
}

// The first `labels` columns hold text, the others numbers.
const printTable = (labels, headings, rows) => console.log(`${[headings, headings.map((_, index) => (index < labels ? "---" : "---:")), ...rows].map((row) => `| ${row.join(" | ")} |`).join("\n")}\n`);
const millions = (value) => `${(value / 1e6).toFixed(2)} M`;
const mebibytes = (bytes) => `${(bytes / 1048576).toFixed(2).replace("-0.00", "0.00")} MiB`;

export function runHandoff(options, { system = platform() } = {}) {
  const { compiler, samples, metrics, lto, profile } = options;
  const suites = profile ? [] : options.suites;
  if (metrics && existsSync(join(metrics, "handoff.jsonl"))) throw new Error(`EEXIST: ${join(metrics, "handoff.jsonl")}`);
  const context = metrics ? captureRun(metrics, { compiler, mode: samples < 9 ? "quick" : "benchmark" }) : null;
  const records = [];
  const record = (workload, variant, mode, size, measured) => context && measured.length && records.push(makeRecord(context, {
    suite: "handoff", workload, size, language: "tsuzuri", variant: `${variant}-lto-${mode}`, opt: "O3", metric: "instructions", samples: measured }));
  const directory = mkdtempSync(join(tmpdir(), "tsuzuri-handoff-"));
  // Each mode has a cache of its own: a build must not get an artifact that another configuration made.
  const build = (project, mode, output, extra = []) => {
    console.error(`[handoff] build ${project} (--lto ${mode}${extra.length ? `, ${extra.join(" ")}` : ""})`);
    execute(compiler, ["build", join(root, project), "-O3", "--cpu", "generic", "--no-kg", ...LTO_FLAGS[mode], ...extra, "-o", output],
      { env: { ...process.env, TSUZURI_CACHE_DIR: join(directory, `cache-${mode}`) } });
    return output;
  };
  const startLoad = loadavg();
  const problem = counterProblem(system);
  const counted = problem === null;
  const result = { handoff: [], algorithm: [], ir: [], profile: [] };
  try {
    if (profile) {
      const corpora = writeCorpora(directory);
      const probe = buildAllocProbe(directory, { system });
      const profiler = PROFILERS[system];
      const implementation = IMPLEMENTATIONS[1], mode = lto[0];
      for (const suite of Object.keys(corpora)) {
        const project = `benchmarks/algorithm/${suite}/${implementation}`;
        const bench = (count) => benchArguments(corpora[suite], count);
        // The probe sees a call of the C library, so the program it counts uses the system allocator.
        const allocations = probe
          ? profileAllocations(probe, build(project, mode, join(directory, `${suite}-system${exeSuffix}`), ["--allocator", "system"]), bench, system) : null;
        const hot = profiler
          ? profiler(build(project, mode, join(directory, `${suite}-profile${exeSuffix}`)), bench, directory) : { unit: null, reason: `no profiler on ${system}`, functions: [] };
        result.profile.push({ suite, implementation, lto: mode, allocations, ...hot });
      }
    }
    if (suites.includes("handoff") && counted) {
      for (const mode of lto) {
        const executable = build("benchmarks/handoff", mode, join(directory, `handoff-${mode}${exeSuffix}`));
        for (const style of STYLES) {
          const measured = measureHandoff(executable, style, samples);
          record("handoff-call", style, mode, measured.calls, measured.call);
          record("handoff-byte", style, mode, measured.bytes, measured.byte);
          result.handoff.push({ lto: mode, style, per_call: median(measured.call) / measured.calls, per_byte: median(measured.byte) / measured.bytes });
        }
      }
    }
    if (suites.includes("algorithm")) {
      const corpora = writeCorpora(directory);
      const probe = buildFreeProbe(directory, { system });
      for (const suite of Object.keys(corpora)) for (const implementation of IMPLEMENTATIONS) {
        const project = `benchmarks/algorithm/${suite}/${implementation}`, name = `${suite}-${implementation}`;
        for (const mode of lto) {
          const executable = build(project, mode, join(directory, `${name}-${mode}${exeSuffix}`));
          const measured = measureAlgorithm(executable, corpora[suite], samples, { counted, probe });
          // `_` is not a character of a variant.
          record(`algorithm-${suite}-sample`, implementation.replace("_", "-"), mode, measured.samples, measured.instructions);
          const rss = measured.rss.map((values) => (values.length ? median(values) : null));
          result.algorithm.push({ suite, implementation, lto: mode,
            instructions: counted ? median(measured.instructions) / measured.samples : null,
            null_frees: probe ? measured.nullFrees / measured.samples : null,
            rss: probe ? rss : null, rss_growth: probe ? (rss[1] - rss[0]) / (RSS_SAMPLES[1] - RSS_SAMPLES[0]) : null });
        }
        const ir = build(project, lto[0], join(directory, `${name}.ll`), ["--emit", "llvm"]);
        result.ir.push({ suite, implementation, ...countIr(readFileSync(ir, "utf8")) });
      }
    }
  } finally {
    rmSync(directory, { recursive: true, force: true });
  }
  if (records.length) writeRecords(metrics, "handoff", records);

  const cell = (value, format) => (value === null ? UNMEASURED : format(value));
  if (suites.includes("handoff")) {
    const rows = counted ? result.handoff : lto.flatMap((mode) => STYLES.map((style) => ({ lto: mode, style, per_call: null, per_byte: null })));
    printTable(2, ["ビルド", "形式", "呼び出し 1 回あたりの命令数", "1 バイトあたりの命令数"],
      rows.map((row) => [LTO_LABELS[row.lto], `\`${row.style}\``, cell(row.per_call, (value) => value.toFixed(1)), cell(row.per_byte, (value) => value.toFixed(2))]));
  }
  if (suites.includes("algorithm")) {
    printTable(2, ["スイート・実装", "ビルド", "1 サンプルあたりの命令数", "1 サンプルあたりの `free(NULL)`", ...RSS_SAMPLES.map((count) => `最大 RSS（${count} サンプル）`), "1 サンプルあたりの RSS の増分"],
      result.algorithm.map((row) => [`\`${row.suite}\` \`${row.implementation}\``, LTO_LABELS[row.lto], cell(row.instructions, millions),
        cell(row.null_frees, (value) => Math.round(value).toLocaleString("en-US")), ...RSS_SAMPLES.map((_, index) => cell(row.rss && row.rss[index], mebibytes)), cell(row.rss_growth, mebibytes)]));
    printTable(1, ["スイート・実装", "`--emit llvm` の行数", "`call void @tz.free(`", "`zeroinitializer, ptr`"],
      result.ir.map((row) => [`\`${row.suite}\` \`${row.implementation}\``, ...[row.lines, row.frees, row.zeros].map((value) => value.toLocaleString("en-US"))]));
  }
  if (profile) {
    const name = (row) => `\`${row.suite}\` \`${row.implementation}\``;
    const count = (value) => value.toLocaleString("en-US", { maximumFractionDigits: 1 });
    const percent = (share) => `${(share * 100).toFixed(1)}%`;
    printTable(2, ["スイート・実装", "確保する関数", "確保の呼び出し箇所", "1 サンプルあたりの確保回数", "1 サンプルあたりの確保バイト数"], result.profile.flatMap((row) => {
      if (!row.allocations) return [[name(row), UNMEASURED, UNMEASURED, UNMEASURED, UNMEASURED]];
      const total = row.allocations.reduce((sum, { sites, calls, bytes }) => ({ sites: sum.sites + sites, calls: sum.calls + calls, bytes: sum.bytes + bytes }), { sites: 0, calls: 0, bytes: 0 });
      return [...row.allocations.slice(0, PROFILE_TOP).map((site) => [name(row), site.function === null ? "（プログラムの外）" : `\`${site.function}\``, site.sites, count(site.calls), count(site.bytes)]),
        [name(row), `合計（${row.allocations.length} 関数）`, total.sites, count(total.calls), count(total.bytes)]];
    }));
    printTable(2, ["スイート・実装", "スタックの先頭の関数", "割合"], result.profile.flatMap((row) => (row.functions.length
      ? row.functions.slice(0, PROFILE_TOP).map((entry) => [name(row), `\`${entry.name}\``, percent(entry.share)])
      : [[name(row), UNMEASURED, UNMEASURED]])));
    for (const row of result.profile) if (row.reason) console.log(`\`${row.suite}\` の関数別の内訳: ${UNMEASURED}（${row.reason}）`);
    const units = { samples: `\`sample\` が 1 ms ごとに読んだスタック（${PROFILE_SECONDS} 秒間）`, instructions: "`perf record -e instructions:u` の標本" };
    const unit = result.profile.find((row) => row.functions.length)?.unit;
    if (unit) console.log(`関数別の内訳の単位: ${units[unit]}`);
  }
  if (!counted && !profile) console.log(`実行命令数: ${UNMEASURED}（${problem}）`);
  const load = (values) => values.map((value) => value.toFixed(2)).join(" ");
  const firstLine = (command) => execute(command, ["--version"]).stdout.split("\n")[0];
  console.log(`コンパイラ: ${basename(dirname(compiler))}/${basename(compiler)}（${firstLine(compiler)}、SHA-256 ${createHash("sha256").update(readFileSync(compiler)).digest("hex")}）`);
  // The compiler resolves Clang itself (a distribution bundles it), so it names the one it used.
  const toolchain = execute(compiler, ["toolchain", "info"]).stdout.split("\n").filter((line) => /^(distribution|TSUZURI_CLANG):/.test(line));
  console.log(`ツールチェーン: ${toolchain.join("、")}`);
  console.log(`${profile ? "" : `標本数: ${samples}、`}負荷平均: ${load(startLoad)} → ${load(loadavg())}`);
  return result;
}

if (process.argv[1] && resolve(process.argv[1]) === fileURLToPath(import.meta.url)) runHandoff(parseArguments(process.argv.slice(2)));
