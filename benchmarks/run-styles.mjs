// PX08, PX09: paired imperative and functional formulations of the same computation.
// For each group in benchmarks/styles/cases.mjs, measures the setup mode, the imperative reference, and every
// functional formulation, recording retired instructions minus the setup, peak RSS, and (at -O3 with free_probe.c)
// non-null free calls per repetition. --profiles repeats the instruction counts under more build conditions, --time
// adds the wall time of each kernel of the -O3 and -O0 builds, and --merge combines the summaries of independent
// trials into ranges (_docs/benchmarks.md, rule 4). --check-simd (PX10) searches the loops of the fused kernels for
// packed instructions. Non-completing formulations (such as stack overflow traps) are recorded as results rather than
// runner failures; a failing reference or a mismatched checksum fails the run. A host that cannot count instructions
// (Windows, Linux without perf) records null for them and measures the rest. No speed threshold.
import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { createHash } from "node:crypto";
import { existsSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { loadavg, platform, tmpdir } from "node:os";
import { basename, dirname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { assemblyLines, functionLines, vectorLoops } from "./assembly.mjs";
import { budgetKernels, budgetSource, GROUPS, groupSizes, inConditionMatrix } from "./styles/cases.mjs";
import {
  captureRun, counterProblem, freeCounter, geometricMean, makeRecord, measureRun, median, rangesOverlap, summarize,
  timeRun, writeRecords,
} from "./metrics.mjs";

const root = resolve(dirname(fileURLToPath(import.meta.url)), "..");
const exeSuffix = platform() === "win32" ? ".exe" : "";
const usage = "Usage: node benchmarks/run-styles.mjs [compiler] [--quick] [--samples N] [--only GROUP,...] [--opt O3|O0|both] [--profiles trapinfo,debug,ltofull,ltothin] [--time] [--check-simd] [--no-frees] [--metrics DIR] [--json FILE]\n       node benchmarks/run-styles.mjs --merge SUMMARY.json SUMMARY.json SUMMARY.json... [--json FILE]";
const GROUP_NAMES = GROUPS.map((entry) => entry.group);
const RUN_TIMEOUT_MS = 120_000;
// The build profiles: each adds its flags to the plain -O3 build.
export const PROFILES = Object.freeze({
  trapinfo: Object.freeze(["--trap-info"]),
  debug: Object.freeze(["-g"]),
  ltofull: Object.freeze(["--lto", "full"]),
  ltothin: Object.freeze(["--lto", "thin"]),
});
// --check-simd: the instruction sets, each as a target of Clang, the IR flavor it compiles, and the syntax of its
// listing in assembly.mjs. Native sets compile the host's 64-bit IR; simd128 compiles the wasm32 IR emitted with
// `--target wasm32 --wasm-host wasi --emit llvm` (GE24).
export const SIMD_TARGETS = Object.freeze({
  neon: Object.freeze({ syntax: "arm64", ir: "native", flags: Object.freeze(["--target=arm64-apple-macos14"]) }),
  sse2: Object.freeze({ syntax: "x86_64", ir: "native", flags: Object.freeze(["--target=x86_64-unknown-linux-gnu"]) }),
  avx2: Object.freeze({ syntax: "x86_64", ir: "native", flags: Object.freeze(["--target=x86_64-unknown-linux-gnu", "-mavx2"]) }),
  simd128: Object.freeze({ syntax: "wasm", ir: "wasm32", flags: Object.freeze(["--target=wasm32", "-msimd128"]) }),
});
// --time: a kernel is repeated until it runs for about TIME_TARGET_MS. The count is found by quadrupling it until the
// kernel takes TIME_FLOOR_MS, which is well above the difference between two runs of the setup.
const TIME_TARGET_MS = 300;
const TIME_FLOOR_MS = 40;
const TIME_SEARCH_MAX_REPS = 1 << 22;
const TIME_MAX_REPS = 1 << 24;

export function parseArguments(args) {
  const options = {
    compiler: join(root, `target/release/tsuzuri${exeSuffix}`),
    quick: false,
    samples: 9,
    only: [],
    opt: ["O3", "O0"],
    profiles: [],
    time: false,
    checkSimd: false,
    noFrees: false,
    metrics: null,
    json: null,
    merge: [],
  };
  let positional = false;
  let samplesGiven = false;
  const value = (index, flag) => {
    if (index + 1 >= args.length || args[index + 1].startsWith("--")) {
      throw new Error(`missing value for ${flag}\n${usage}`);
    }
    return args[index + 1];
  };
  for (let index = 0; index < args.length; ++index) {
    const flag = args[index];
    if (!flag.startsWith("--")) {
      if (positional) throw new Error(`unexpected positional argument: ${flag}\n${usage}`);
      options.compiler = resolve(flag);
      positional = true;
    } else if (flag === "--quick") {
      options.quick = true;
    } else if (flag === "--time") {
      options.time = true;
    } else if (flag === "--check-simd") {
      options.checkSimd = true;
    } else if (flag === "--no-frees") {
      options.noFrees = true;
    } else if (flag === "--metrics") {
      options.metrics = resolve(value(index++, flag));
    } else if (flag === "--json") {
      options.json = resolve(value(index++, flag));
    } else if (flag === "--samples") {
      const text = value(index++, flag);
      if (!/^[1-9]\d{0,2}$/.test(text)) throw new Error(`invalid --samples: ${text}\n${usage}`);
      options.samples = Number(text);
      samplesGiven = true;
    } else if (flag === "--only") {
      options.only = value(index++, flag).split(",").filter(Boolean);
      if (options.only.length === 0) throw new Error(`empty --only\n${usage}`);
      for (const name of options.only) {
        if (!GROUP_NAMES.includes(name)) throw new Error(`unknown group: ${name}\n${usage}`);
      }
    } else if (flag === "--opt") {
      const chosen = value(index++, flag);
      if (chosen === "both") options.opt = ["O3", "O0"];
      else if (chosen === "O3" || chosen === "O0") options.opt = [chosen];
      else throw new Error(`invalid --opt: ${chosen}\n${usage}`);
    } else if (flag === "--profiles") {
      options.profiles = [...new Set(value(index++, flag).split(",").filter(Boolean))];
      if (options.profiles.length === 0) throw new Error(`empty --profiles\n${usage}`);
      for (const name of options.profiles) {
        if (!Object.hasOwn(PROFILES, name)) throw new Error(`unknown profile: ${name}\n${usage}`);
      }
    } else if (flag === "--merge") {
      while (index + 1 < args.length && !args[index + 1].startsWith("--")) options.merge.push(resolve(args[++index]));
      if (options.merge.length < 3) throw new Error(`--merge needs the summaries of at least three independent trials\n${usage}`);
    } else {
      throw new Error(`unknown flag: ${flag}\n${usage}`);
    }
  }
  if (options.quick && !samplesGiven) options.samples = 1;
  if (!options.quick && options.samples < 9 && options.metrics) {
    throw new Error(`--metrics records need at least 9 samples unless --quick\n${usage}`);
  }
  if (options.profiles.length > 0 && !options.opt.includes("O3")) {
    throw new Error(`--profiles compares with the plain -O3 build: use --opt O3 or --opt both\n${usage}`);
  }
  if (options.checkSimd && !options.opt.includes("O3")) {
    throw new Error(`--check-simd reads the code of the -O3 build: use --opt O3 or --opt both\n${usage}`);
  }
  return options;
}

export function classifyRun({ status, signal, timedOut, stderr }) {
  if (timedOut) return { completed: false, reason: "timeout" };
  if (status === 0) return { completed: true };
  const firstLine = (stderr ?? "").split(/\r?\n/).map((line) => line.trim()).find(Boolean);
  return { completed: false, reason: firstLine ?? signal ?? `exit ${status}` };
}

function execute(command, args, { env = process.env } = {}) {
  const child = spawnSync(command, args, {
    cwd: root, env, encoding: "utf8", timeout: 600_000, maxBuffer: 64 * 1024 * 1024,
  });
  if (child.error) throw new Error(`${command} ${args.join(" ")}: ${child.error.message}`);
  if (child.status !== 0) {
    throw new Error(`${command} ${args.join(" ")} exited with ${child.status ?? child.signal}:\n${child.stdout}${child.stderr}`);
  }
  return child;
}

function kernelArgs(program, mode, size) {
  return program === "list-scaling"
    ? [String(mode), String(size.n)]
    : [String(mode), String(size.n), String(size.reps)];
}

// Effective `{ n, reps, visits }` for one formulation (the reference or a variant). When `item.reps`,
// `spec.baselineReps`, or `spec.repsO3` (at `-O3`) overrides the group's `reps` in a non-quick run (PX11), `visits`
// scales proportionally with `reps`.
export function variantSize(spec, size, item, opt, quick) {
  if (quick || size.reps === null) return size;
  const isRef = item.variant === spec.reference.variant;
  const reps = item.reps
    ?? (isRef ? spec.baselineReps : undefined)
    ?? (opt === "O3" ? spec.repsO3 : undefined);
  if (reps === undefined || reps === size.reps) return size;
  return { n: size.n, reps, visits: Math.round(reps * (size.visits / size.reps)) };
}

function sha256(file) {
  return createHash("sha256").update(readFileSync(file)).digest("hex");
}

function spread(values) {
  let min = values[0];
  let max = values[0];
  for (const value of values) {
    min = Math.min(min, value);
    max = Math.max(max, value);
  }
  return max - min;
}

function runVariant(executable, program, mode, size, samples, { system, setupMedian, counted, expectedStdout, label }) {
  const args = kernelArgs(program, mode, size);
  const instSamples = [];
  const rssSamples = [];
  let checksum = null;
  for (let sample = 0; sample < samples; ++sample) {
    const measured = measureRun(executable, args, { timeoutMs: RUN_TIMEOUT_MS, system });
    const verdict = classifyRun(measured);
    if (!verdict.completed) {
      return {
        completed: false,
        reason: verdict.reason,
        exit: measured.status,
        signal: measured.signal,
      };
    }
    const output = measured.stdout.trim();
    if (expectedStdout !== null && output !== expectedStdout) {
      throw new Error(`${label} mismatch (program=${program}, mode=${mode}, args=${args.join(" ")}): got ${JSON.stringify(output)}, expected ${JSON.stringify(expectedStdout)}`);
    }
    if (checksum === null) checksum = output;
    else if (output !== checksum) {
      throw new Error(`${label} output changed between samples (program=${program}, mode=${mode}, args=${args.join(" ")}): got ${JSON.stringify(output)}, expected ${JSON.stringify(checksum)}`);
    }
    if (counted) {
      if (measured.instructions === null) {
        throw new Error(`${label} returned no instruction count (program=${program}, mode=${mode}, args=${args.join(" ")})`);
      }
      instSamples.push(Math.max(0, Math.round(measured.instructions - setupMedian)));
    }
    if (measured.peak_rss_bytes !== null) rssSamples.push(measured.peak_rss_bytes);
  }
  return { completed: true, checksum, instSamples, rssSamples };
}

// The wall times of `samples` runs and their common output, or why a run did not complete.
function timeSamples(executable, args, samples, label) {
  const times = [];
  let output = null;
  for (let sample = 0; sample < samples; ++sample) {
    const measured = timeRun(executable, args, { timeoutMs: RUN_TIMEOUT_MS });
    const verdict = classifyRun(measured);
    if (!verdict.completed) return { completed: false, reason: verdict.reason };
    const text = measured.stdout.trim();
    if (output === null) output = text;
    else if (text !== output) {
      throw new Error(`${label} output changed between samples (args=${args.join(" ")}): got ${JSON.stringify(text)}, expected ${JSON.stringify(output)}`);
    }
    times.push(measured.wall_ms);
  }
  return { completed: true, times, output };
}

// The output of a run of one repetition, and the repetition count of the timed runs: `fixedReps` in quick mode,
// otherwise the count that makes the kernel run for about TIME_TARGET_MS.
function chooseReps(runOnce, setupMs, fixedReps) {
  let reps = 1;
  let run = runOnce(reps);
  if (!run.completed) return run;
  const checksum = run.output;
  if (fixedReps !== null) return { completed: true, checksum, reps: fixedReps };
  for (;;) {
    const kernelMs = run.times[0] - setupMs;
    if (kernelMs >= TIME_FLOOR_MS || reps >= TIME_SEARCH_MAX_REPS) {
      const target = Math.round(reps * TIME_TARGET_MS / Math.max(kernelMs, 0.01));
      return { completed: true, checksum, reps: Math.max(1, Math.min(TIME_MAX_REPS, target)) };
    }
    reps *= 4;
    run = runOnce(reps);
    if (!run.completed) return run;
  }
}

// --time: the wall time of the kernels of one group at one size. `items` are the formulations that completed the
// instruction runs, the reference first. A time is the median of `samples` runs minus the median setup run, per
// repetition. The repetition counts differ between formulations, so the checksum that is compared with the
// reference's is the output of a run of one repetition.
function timeKernels(executable, spec, size, items, { samples, quick, label }) {
  const args = (mode, reps) => kernelArgs(spec.program, mode, { n: size.n, reps });
  const setup = timeSamples(executable, args(spec.setup ?? 0, 1), samples, `${label}/setup`);
  if (!setup.completed) throw new Error(`setup failed for ${label}: ${setup.reason}`);
  const setupMs = median(setup.times);
  const noise = spread(setup.times);
  const visitsPerRep = size.visits / size.reps;
  const results = new Map();
  let reference = null;
  for (const item of items) {
    const itemLabel = `${label}/${item.variant}`;
    const chosen = chooseReps((reps) => timeSamples(executable, args(item.mode, reps), 1, itemLabel), setupMs, quick ? size.reps : null);
    const timed = chosen.completed ? timeSamples(executable, args(item.mode, chosen.reps), samples, itemLabel) : chosen;
    if (!timed.completed) {
      if (reference === null) throw new Error(`reference ${itemLabel} failed: ${timed.reason}`);
      results.set(item.variant, { completed: false, reason: timed.reason });
      continue;
    }
    if (reference !== null && chosen.checksum !== reference.checksum) {
      throw new Error(`${itemLabel} mismatch at one repetition (program=${spec.program}, mode=${item.mode}): got ${JSON.stringify(chosen.checksum)}, expected ${JSON.stringify(reference.checksum)}`);
    }
    const kernelMs = Math.max(0, median(timed.times) - setupMs);
    const nsPerVisit = kernelMs / chosen.reps * 1e6 / visitsPerRep;
    if (reference === null) reference = { checksum: chosen.checksum, nsPerVisit, belowNoise: kernelMs <= noise };
    results.set(item.variant, {
      completed: true,
      reps: chosen.reps,
      nsPerVisit,
      aboveNoise: kernelMs > noise,
      msPerRepSamples: timed.times.map((time) => Math.max(0, time - setupMs) / chosen.reps),
    });
  }
  return { setupMs, reference, results };
}

// --check-simd: the loops of the kernels of one program, for every instruction set of SIMD_TARGETS. Clang compiles the
// IR of the -O3 build (with the allocator of an executable) to the listing of each target, and -force-attribute keeps
// every kernel a function of its own, so that its loops are the ones of its formulation. The result maps a kernel to
// { loops, vector_loops } for each set, or to { status } where the set could not be checked.
function checkKernels(compiler, directory, program, kernels) {
  const clang = process.env.TSUZURI_CLANG ?? "clang";
  const irFiles = new Map();
  const irPathFor = (flavor) => {
    if (irFiles.has(flavor)) return irFiles.get(flavor);
    const ir = join(directory, `${program}-simd-${flavor}.ll`);
    const extra = flavor === "wasm32"
      ? ["--target", "wasm32", "--wasm-host", "wasi", "--emit", "llvm"]
      : ["--cpu", "generic", "--allocator", "small", "--emit", "llvm"];
    execute(compiler, ["build", join(root, "benchmarks/styles", program), "-O3", "--no-kg", ...extra, "-o", ir],
      { env: { ...process.env, TSUZURI_CACHE_DIR: join(directory, `cache-simd-${flavor}`) } });
    irFiles.set(flavor, ir);
    return ir;
  };
  console.error(`[styles] check ${program} (${Object.keys(SIMD_TARGETS).join(", ")})`);
  const symbol = (kernel) => `tz.fn.Main.${kernel}`;
  const found = new Map(kernels.map((kernel) => [kernel, {}]));
  for (const [set, { syntax, ir: flavor, flags }] of Object.entries(SIMD_TARGETS)) {
    const ir = irPathFor(flavor);
    const listing = join(directory, `${program}-${set}.s`);
    const pic = flavor === "wasm32" ? [] : ["-fPIC"];
    const child = spawnSync(clang, [
      "-O3", "-S", ...flags, ...pic, "-fno-fast-math", "-ffp-contract=off", "-Wno-override-module",
      ...kernels.flatMap((kernel) => ["-mllvm", `-force-attribute=${symbol(kernel)}:noinline`]), ir, "-o", listing,
    ], { cwd: root, encoding: "utf8", timeout: 600_000, maxBuffer: 64 * 1024 * 1024 });
    if (child.error) throw new Error(`${clang}: ${child.error.message}`);
    // A Clang without the backend of a target says so and writes no listing.
    const lines = child.status === 0 ? assemblyLines(readFileSync(listing, "utf8"), syntax) : null;
    const reason = lines === null ? child.stderr.split(/\r?\n/).map((line) => line.trim()).find(Boolean) ?? `exit ${child.status}` : null;
    for (const kernel of kernels) {
      const body = lines === null ? null : functionLines(lines, symbol(kernel), syntax);
      found.get(kernel)[set] = body === null ? { status: reason ?? "no such function in the listing" } : vectorLoops(body, syntax);
    }
  }
  return found;
}

// The build conditions of a run: the optimization levels of --opt, then the profiles.
function buildConditions(optLevels, profiles) {
  return [
    ...optLevels.map((opt) => ({ name: opt, opt, flags: [], profile: null })),
    ...profiles.map((profile) => ({ name: profile, opt: "O3", flags: PROFILES[profile], profile })),
  ];
}

const conditionOf = (group) => group.profile ?? group.opt;
const conditionLabel = (name) => (Object.hasOwn(PROFILES, name) ? PROFILES[name].join(" ") : `-${name}`);

// A group that runs at several lengths has one record for each: `list-scaling (N=8000)`, `fuse-pick (N×2)`.
function groupLabel(group) {
  if (group.program === "list-scaling") return `${group.group} (N=${group.n})`;
  return group.scale === undefined || group.scale === 1 ? group.group : `${group.group} (N×${group.scale})`;
}

// PS27: a variant whose instruction ratio is at most 1.05 while its time ratio exceeds 1.10 likely reflects
// microarchitectural code placement (such as an arm64 hot loop straddling a 4 KiB boundary) rather than extra
// executed instructions.
export function isPlacementSensitive(instructionRatio, timeRatio) {
  return typeof instructionRatio === "number" && typeof timeRatio === "number"
    && instructionRatio <= 1.05 && timeRatio > 1.10;
}

function formatRatio(entry) {
  if (!entry) return "-";
  if (entry.status !== "ok") return `完走しない（${entry.status}）`;
  if (entry.below_noise) return "ノイズ以下";
  return typeof entry.ratio === "number" ? entry.ratio.toFixed(2) : "-";
}

function formatTimeRatio(entry) {
  if (!entry?.time) return "-";
  if (entry.time.status !== undefined) return `完走しない（${entry.time.status}）`;
  if (entry.time.below_noise) return "ノイズ以下";
  const text = entry.time.ratio.toFixed(2);
  return entry.time.placement_sensitive ? `${text}（配置の影響の可能性あり）` : text;
}

export function printSummaryTable(summary, system) {
  const byKey = new Map();
  const order = [];
  const conditions = [];
  for (const group of summary.groups) {
    const condition = conditionOf(group);
    if (!conditions.includes(condition)) conditions.push(condition);
    for (const entry of group.formulations) {
      const key = `${groupLabel(group)}\0${entry.variant}`;
      if (!byKey.has(key)) {
        byKey.set(key, {
          groupLabel: groupLabel(group),
          variant: entry.variant,
          isRef: entry.variant === group.reference,
          measures: entry.measures,
          entries: new Map(),
        });
        order.push(key);
      }
      byKey.get(key).entries.set(condition, entry);
    }
  }
  const formatLoops = (entry) => (entry?.simd
    ? Object.entries(entry.simd).map(([set, found]) => `${set} ${found.status === undefined ? `${found.vector_loops}/${found.loops}` : "-"}`).join("、")
    : "-");
  const formatFallback = (row, entry) => {
    if (!entry?.simd) return "-";
    if (row.isRef) return "基準";
    return entry.simd_fallback.length > 0 ? entry.simd_fallback.join("・") : "なし";
  };
  const others = conditions.filter((condition) => condition !== "O3");
  // --time measures the plain builds only.
  const plain = conditions.filter((condition) => !Object.hasOwn(PROFILES, condition));
  const timed = summary.time === "measured";
  const checked = summary.simd === "checked";
  const headings = [
    "グループ", "変種", "測る対象", "-O3 命令/要素", "-O3 比", "最大 RSS (MiB)", "解放/反復",
    ...others.map((condition) => `${conditionLabel(condition)} 比`),
    ...(timed ? ["-O3 時間 (ns/要素)", ...plain.map((condition) => `${conditionLabel(condition)} 時間比`)] : []),
    ...(checked ? ["ベクトルのループ/ループ", "スカラ落ち"] : []),
  ];
  const align = headings.map((_, index) => (index < 3 ? "---" : "---:"));
  const rows = order.map((key) => {
    const row = byKey.get(key);
    const target = row.isRef ? "基準" : row.measures.length ? row.measures.join("・") : "対照";
    const o3 = row.entries.get("O3");
    const perVisit = typeof o3?.instructions_per_visit === "number" ? o3.instructions_per_visit.toFixed(2) : "-";
    const withRss = [o3, ...row.entries.values()].find((entry) => typeof entry?.peak_rss_bytes === "number");
    const rss = withRss ? (withRss.peak_rss_bytes / 1048576).toFixed(2) : "-";
    const frees = o3?.frees_per_rep !== undefined ? String(Number(o3.frees_per_rep.toFixed(2))) : "-";
    return [
      row.groupLabel, `\`${row.variant}\``, target, perVisit, formatRatio(o3), rss, frees,
      ...others.map((condition) => formatRatio(row.entries.get(condition))),
      ...(timed
        ? [o3?.time?.ns_per_visit !== undefined ? o3.time.ns_per_visit.toFixed(3) : "-", ...plain.map((condition) => formatTimeRatio(row.entries.get(condition)))]
        : []),
      ...(checked ? [formatLoops(o3), formatFallback(row, o3)] : []),
    ];
  });
  console.log([headings, align, ...rows].map((cells) => `| ${cells.join(" | ")} |`).join("\n"));
  if (system === "darwin") {
    console.log("注意（macOS、GA28）: Vec の再確保・解放は 1,000,000 要素あたり約 7.7 MiB を最大 RSS に残します。同じ反復数の値同士だけを比べてください。");
  }
}

export function runStyles(options, { system = platform() } = {}) {
  const { compiler, quick, samples, only, opt: optLevels, profiles, time, checkSimd, noFrees, metrics } = options;
  const jsonPath = options.json ?? (metrics ? join(metrics, "styles-summary.json") : null);
  const conditions = buildConditions(optLevels, profiles);
  // The records of a profile are the suite `styles-<profile>`: their keys then never meet those of the plain builds.
  const suiteOf = (condition) => (condition.profile === null ? "styles" : `styles-${condition.profile}`);
  if (metrics) {
    for (const suite of new Set(conditions.map(suiteOf))) {
      if (existsSync(join(metrics, `${suite}.jsonl`))) throw new Error(`EEXIST: ${join(metrics, `${suite}.jsonl`)}`);
    }
  }
  const selected = only.length ? GROUPS.filter((entry) => only.includes(entry.group)) : GROUPS;
  const context = metrics ? captureRun(metrics, { compiler, mode: quick ? "quick" : "benchmark" }) : null;
  const records = new Map();
  const startLoad = loadavg();
  const problem = counterProblem(system);
  const counted = problem === null;
  const directory = mkdtempSync(join(tmpdir(), "tsuzuri-styles-"));
  let freesStatus = "unavailable";

  try {
    const groupsOf = (condition) => selected.filter((entry) => (condition.profile === null || inConditionMatrix(entry))
      && groupSizes(entry, condition.opt, quick).length > 0);
    const programDir = (program) => {
      if (program !== "budget") return join(root, "benchmarks/styles", program);
      const dir = join(directory, "budget-src");
      if (!existsSync(dir)) {
        mkdirSync(dir);
        writeFileSync(join(dir, "Main.tz"), budgetSource(budgetKernels(quick)));
      }
      return dir;
    };
    const build = (program, opt, extra, tag) => {
      const output = join(directory, `${program}-${tag}${exeSuffix}`);
      console.error(`[styles] build ${program} (-${opt}${extra.length ? `, ${extra.join(" ")}` : ""})`);
      execute(compiler, ["build", programDir(program), `-${opt}`, "--cpu", "generic", "--no-kg", ...extra, "-o", output],
        { env: { ...process.env, TSUZURI_CACHE_DIR: join(directory, `cache-${tag}`) } });
      return output;
    };
    const programsOf = (condition) => [...new Set(groupsOf(condition).map((entry) => entry.program))];

    const frees = !noFrees && optLevels.includes("O3") ? freeCounter(directory, { system }) : null;
    if (frees) freesStatus = frees.kind;

    const binaries = new Map();
    for (const condition of conditions) {
      for (const program of programsOf(condition)) {
        binaries.set(`${program}:${condition.name}`, build(program, condition.opt, condition.flags, condition.name));
      }
    }
    const plain = conditions.find((condition) => condition.name === "O3");
    if (frees) {
      for (const program of programsOf(plain)) {
        binaries.set(`${program}:O3-frees`, build(program, "O3", frees.flags, "O3-frees"));
      }
    }
    // --check-simd: program -> kernel -> the loops of each instruction set.
    const simd = new Map();
    if (checkSimd) {
      for (const program of programsOf(plain)) {
        const kernels = groupsOf(plain).filter((entry) => entry.program === program)
          .flatMap((entry) => [entry.reference, ...entry.formulations]).flatMap((item) => (item.kernel === undefined ? [] : [item.kernel]));
        if (kernels.length > 0) simd.set(program, checkKernels(compiler, directory, program, [...new Set(kernels)]));
      }
    }

    const summaryGroups = [];
    // The kernel instructions per visit of every reference of the plain -O3 build, which a profile is also compared with.
    const plainReference = new Map();
    for (const condition of conditions) {
      const { opt } = condition;
      for (const spec of groupsOf(condition)) {
        const sizes = groupSizes(spec, opt, quick);
        const executable = binaries.get(`${spec.program}:${condition.name}`);
        const freesExecutable = frees && condition.name === "O3" ? binaries.get(`${spec.program}:O3-frees`) : null;
        const setupMode = spec.setup ?? 0;
        const previous = new Map();
        for (const size of sizes) {
          const label = `${spec.group}/${condition.name}`;
          const setupCache = new Map();
          const setupFor = (targetSize) => {
            const key = targetSize.reps;
            if (setupCache.has(key)) return setupCache.get(key);
            const run = runVariant(executable, spec.program, setupMode, targetSize, samples, {
              system,
              setupMedian: 0,
              counted,
              expectedStdout: null,
              label: `${label}/mode${setupMode}`,
            });
            if (!run.completed) {
              throw new Error(`MODE ${setupMode} failed for ${spec.group} (${condition.name}, n=${targetSize.n}): ${run.reason}`);
            }
            const result = {
              median: counted ? median(run.instSamples) : 0,
              spread: counted ? spread(run.instSamples) : null,
            };
            setupCache.set(key, result);
            return result;
          };

          const refSize = variantSize(spec, size, spec.reference, opt, quick);
          const refSetup = setupFor(refSize);
          const refRun = runVariant(executable, spec.program, spec.reference.mode, refSize, samples, {
            system,
            setupMedian: refSetup.median,
            counted,
            expectedStdout: null,
            label: `${label}/${spec.reference.variant}`,
          });
          if (!refRun.completed) {
            throw new Error(`reference ${spec.reference.variant} failed for ${spec.group} (${condition.name}, n=${size.n}): ${refRun.reason}`);
          }

          const refChecksums = new Map([[refSize.reps, refRun.checksum]]);
          const expectedChecksumFor = (targetSize) => {
            if (refChecksums.has(targetSize.reps)) return refChecksums.get(targetSize.reps);
            const check = runVariant(executable, spec.program, spec.reference.mode, targetSize, 1, {
              system,
              setupMedian: 0,
              counted: false,
              expectedStdout: null,
              label: `${label}/${spec.reference.variant}/checksum`,
            });
            if (!check.completed) {
              throw new Error(`reference ${spec.reference.variant} failed checksum check for ${spec.group} (${condition.name}, n=${targetSize.n}): ${check.reason}`);
            }
            refChecksums.set(targetSize.reps, check.checksum);
            return check.checksum;
          };

          const baseFreesCache = new Map();
          const baseFreesFor = (targetSize) => {
            if (!freesExecutable) return null;
            const key = targetSize.reps;
            if (!baseFreesCache.has(key)) {
              baseFreesCache.set(key, frees.count(freesExecutable, kernelArgs(spec.program, setupMode, targetSize), { timeoutMs: RUN_TIMEOUT_MS }).frees);
            }
            return baseFreesCache.get(key);
          };

          const refMedian = counted ? median(refRun.instSamples) : null;
          const refPerVisit = counted ? refMedian / refSize.visits : null;
          const belowNoise = counted && refMedian <= refSetup.spread;
          const plainKey = `${spec.group}\0${size.n}`;
          if (condition.name === "O3" && counted && !belowNoise) plainReference.set(plainKey, refPerVisit);
          const candidates = [{ ...spec.reference, measures: [], size: refSize, setup: refSetup, run: refRun }];
          const loops = condition.name === "O3" ? simd.get(spec.program) : undefined;
          for (const formulation of spec.formulations) {
            if (formulation.maxN !== undefined && size.n > formulation.maxN) continue;
            const itemSize = variantSize(spec, size, formulation, opt, quick);
            const itemSetup = setupFor(itemSize);
            const run = runVariant(executable, spec.program, formulation.mode, itemSize, samples, {
              system,
              setupMedian: itemSetup.median,
              counted,
              expectedStdout: expectedChecksumFor(itemSize),
              label: `${label}/${formulation.variant}`,
            });
            candidates.push({ ...formulation, size: itemSize, setup: itemSetup, run });
          }
          const completed = candidates.filter((item) => item.run.completed);
          const timing = time && condition.profile === null && inConditionMatrix(spec)
            ? timeKernels(executable, spec, size, completed, { samples, quick, label: `${label}/time` })
            : null;

          const entries = [];
          const suiteRecords = [];
          for (const item of candidates) {
            if (!item.run.completed) {
              const failed = { variant: item.variant, measures: item.measures, status: item.run.reason };
              if (item.run.exit !== null && item.run.exit !== undefined) failed.exit = item.run.exit;
              if (item.run.signal !== null && item.run.signal !== undefined) failed.signal = item.run.signal;
              entries.push(failed);
              continue;
            }
            const itemSize = item.size;
            const itemSetup = item.setup;
            const entry = {
              variant: item.variant,
              measures: item.measures,
              status: "ok",
              checksum: item.run.checksum,
            };
            if (itemSize.reps !== size.reps) {
              entry.reps = itemSize.reps;
              entry.visits = itemSize.visits;
            }
            const before = previous.get(item.variant);
            const scaling = { visits: itemSize.visits };
            if (counted) {
              const med = median(item.run.instSamples);
              const perVisit = med / itemSize.visits;
              entry.instructions_per_visit = Number(perVisit.toFixed(4));
              if (belowNoise) {
                entry.below_noise = true;
              } else {
                entry.ratio = perVisit / refPerVisit;
                if (condition.profile !== null && plainReference.has(plainKey)) {
                  entry.ratio_to_plain_reference = perVisit / plainReference.get(plainKey);
                }
              }
              if (before?.median > before?.noise && med > itemSetup.spread) {
                if (spec.program === "list-scaling") entry.growth = med / before.median;
                entry.per_visit_growth = perVisit / (before.median / before.visits);
              }
              scaling.median = med;
              scaling.noise = itemSetup.spread;
            } else {
              entry.instructions_per_visit = null;
              entry.ratio = null;
            }
            entry.peak_rss_bytes = item.run.rssSamples.length > 0 ? Math.round(median(item.run.rssSamples)) : null;
            if (freesExecutable) {
              const baseFrees = baseFreesFor(itemSize);
              const freed = frees.count(freesExecutable, kernelArgs(spec.program, item.mode, itemSize), { timeoutMs: RUN_TIMEOUT_MS });
              assert.equal(freed.stdout.trim(), item.run.checksum, `${spec.group}/${item.variant}: checksum of the run that counts frees`);
              entry.frees_per_rep = (freed.frees - baseFrees) / (itemSize.reps ?? 1);
            }
            if (loops && item.kernel !== undefined) {
              entry.simd = loops.get(item.kernel);
              // The sets in which the reference has a vector loop and this formulation has none.
              if (item.variant !== spec.reference.variant) {
                const reference = loops.get(spec.reference.kernel);
                entry.simd_fallback = Object.keys(SIMD_TARGETS).filter((set) => reference[set].vector_loops > 0 && entry.simd[set].vector_loops === 0);
              }
            }
            const timed = timing?.results.get(item.variant);
            if (timed && !timed.completed) entry.time = { status: timed.reason };
            if (timed?.completed) {
              entry.time = { reps: timed.reps, ns_per_visit: Number(timed.nsPerVisit.toFixed(4)) };
              if (timing.reference.belowNoise) entry.time.below_noise = true;
              else {
                entry.time.ratio = timed.nsPerVisit / timing.reference.nsPerVisit;
                if (item.variant !== spec.reference.variant && isPlacementSensitive(entry.ratio, entry.time.ratio)) {
                  entry.time.placement_sensitive = true;
                }
              }
              if (timed.aboveNoise && before?.nsPerVisit !== undefined) {
                entry.time.per_visit_growth = timed.nsPerVisit / before.nsPerVisit;
              }
              if (timed.aboveNoise) scaling.nsPerVisit = timed.nsPerVisit;
            }
            if (sizes.length > 1) previous.set(item.variant, scaling);
            entries.push(entry);

            if (context) {
              const fields = {
                suite: suiteOf(condition),
                // A second length may visit as many elements as the first, so it is a workload of its own.
                workload: spec.scaling && size.n !== sizes[0].n ? `${spec.group}-x${size.n / sizes[0].n}` : spec.group,
                language: "tsuzuri",
                variant: item.variant,
                target: "native",
                opt,
                cpu_mode: "generic",
              };
              if (counted) suiteRecords.push(makeRecord(context, { ...fields, size: itemSize.visits, metric: "instructions", samples: item.run.instSamples }));
              if (item.run.rssSamples.length > 0) suiteRecords.push(makeRecord(context, { ...fields, size: itemSize.visits, metric: "peak_rss", samples: item.run.rssSamples }));
              // The time of one repetition over `n` elements: the chosen repetition count is not part of the key.
              if (timed?.completed) suiteRecords.push(makeRecord(context, { ...fields, size: size.n, metric: "wall_time", samples: timed.msPerRepSamples }));
            }
          }
          if (suiteRecords.length > 0) {
            if (!records.has(suiteOf(condition))) records.set(suiteOf(condition), []);
            records.get(suiteOf(condition)).push(...suiteRecords);
          }

          const groupRecord = {
            program: spec.program,
            group: spec.group,
            opt,
            n: size.n,
            reps: size.reps,
            visits: size.visits,
            reference: spec.reference.variant,
            formulations: entries,
          };
          if (refSize.reps !== size.reps) {
            groupRecord.reference_reps = refSize.reps;
            groupRecord.reference_visits = refSize.visits;
          }
          if (condition.profile !== null) groupRecord.profile = condition.profile;
          if (sizes.length > 1) groupRecord.scale = size.n / sizes[0].n;
          if (counted) groupRecord.setup_spread = Math.round(refSetup.spread);
          if (timing) groupRecord.time_setup_ms = Number(timing.setupMs.toFixed(3));
          summaryGroups.push(groupRecord);
        }
      }
    }

    const firstLine = execute(compiler, ["--version"]).stdout.split("\n")[0];
    const toolchain = execute(compiler, ["toolchain", "info"]).stdout.split("\n").filter((line) => /^(distribution|TSUZURI_CLANG):/.test(line));
    const summary = {
      schema: 1,
      mode: quick ? "quick" : "benchmark",
      samples,
      compiler_sha256: sha256(compiler),
      compiler_version: firstLine,
      toolchain,
      load_start: startLoad,
      load_end: loadavg(),
      instructions: counted ? "measured" : "unavailable",
      frees: freesStatus,
      time: time ? "measured" : "not requested",
      simd: checkSimd ? "checked" : "not requested",
      profiles,
      groups: summaryGroups,
    };

    if (metrics) {
      for (const [suite, suiteRecords] of records) writeRecords(metrics, suite, suiteRecords);
    }
    if (jsonPath) {
      mkdirSync(dirname(jsonPath), { recursive: true });
      writeFileSync(jsonPath, `${JSON.stringify(summary, null, 2)}\n`);
    }

    printSummaryTable(summary, system);
    if (!counted) console.log(`実行命令数: 測れない（${problem}）`);
    const unchecked = new Set(summaryGroups.flatMap((group) => group.formulations).flatMap((entry) => Object.entries(entry.simd ?? {}))
      .filter(([, found]) => found.status !== undefined).map(([set, found]) => `${set}: ${found.status}`));
    for (const reason of unchecked) console.log(`SIMD の検査: 調べられない（${reason}）`);
    const load = (values) => values.map((value) => value.toFixed(2)).join(" ");
    console.log(`コンパイラ: ${basename(dirname(compiler))}/${basename(compiler)}（${firstLine}、SHA-256 ${summary.compiler_sha256}）`);
    console.log(`ツールチェーン: ${toolchain.join("、")}`);
    console.log(`標本数: ${samples}、負荷平均: ${load(summary.load_start)} → ${load(summary.load_end)}`);
    return summary;
  } finally {
    rmSync(directory, { recursive: true, force: true });
  }
}

// One measurement of a formulation over the trials: its range, and how it compares with the reference by rule 4 of
// _docs/benchmarks.md (the ratio is stated only when the two ranges do not overlap).
function mergeMeasurement(trials, referenceTrials, isReference) {
  const failed = [...new Set(trials.filter((trial) => trial.status !== undefined).map((trial) => trial.status))];
  if (failed.length > 0) return { verdict: "完走しない", status: failed };
  const { min, max } = summarize(trials.map((trial) => trial.value));
  const merged = { value: { min, max } };
  if (isReference) return { ...merged, verdict: "基準" };
  if (trials.some((trial) => trial.ratio === undefined)) return { ...merged, verdict: "ノイズ以下" };
  const ratio = summarize(trials.map((trial) => trial.ratio));
  const reference = summarize(referenceTrials.map((trial) => trial.value));
  return {
    ...merged,
    ratio: { min: ratio.min, max: ratio.max },
    verdict: rangesOverlap({ min, max }, reference) ? "同等" : "差あり",
  };
}

// The distribution of the functional formulations of one build condition by their ratio to the reference. A
// formulation that is 同等 counts as 1, another as the geometric mean of its smallest and largest ratio. A ratio of 0
// (a kernel that costs no more than the setup) has no place in the geometric mean of the condition.
function distributionOf(rows, metric) {
  const counts = {
    formulations: 0, faster: 0, same: 0, under_2: 0, under_10: 0, under_100: 0, from_100: 0, incomplete: 0, below_noise: 0,
  };
  const ratios = [];
  for (const row of rows) {
    const measured = row[metric];
    if (measured === undefined || measured.verdict === "基準") continue;
    counts.formulations += 1;
    if (measured.verdict === "完走しない") counts.incomplete += 1;
    else if (measured.verdict === "ノイズ以下") counts.below_noise += 1;
    else {
      const ratio = measured.verdict === "同等" ? 1 : Math.sqrt(measured.ratio.min * measured.ratio.max);
      if (ratio > 0) ratios.push(ratio);
      const bucket = ratio < 1 ? "faster" : ratio <= 1.05 ? "same" : ratio < 2 ? "under_2" : ratio < 10 ? "under_10" : ratio < 100 ? "under_100" : "from_100";
      counts[bucket] += 1;
    }
  }
  return counts.formulations === 0 ? null : { ...counts, geomean: ratios.length > 0 ? geometricMean(ratios) : null };
}

// --merge: the summaries of independent trials (each written by --json or --metrics) as one table of ranges.
export function mergeSummaries(summaries) {
  assert.ok(summaries.length >= 3, "rule 4 needs at least three independent trials");
  const [first] = summaries;
  const rows = new Map();
  const conditions = [];
  for (const [trial, summary] of summaries.entries()) {
    assert.equal(summary.schema, 1, "unknown summary schema");
    assert.equal(summary.compiler_sha256, first.compiler_sha256, "the trials measured different compilers");
    assert.equal(summary.mode, first.mode, "the trials mix quick and benchmark runs");
    // A host without counters has no instructions, also for a formulation that does not complete.
    const counted = summary.instructions === "measured";
    for (const group of summary.groups) {
      const condition = conditionOf(group);
      if (!conditions.includes(condition)) conditions.push(condition);
      // The reference always completes, so it has a time where the group was timed.
      const timed = group.formulations.some((item) => item.time !== undefined);
      for (const entry of group.formulations) {
        const key = JSON.stringify([condition, group.group, group.n, entry.variant]);
        if (!rows.has(key)) {
          rows.set(key, {
            program: group.program, group: group.group, variant: entry.variant, condition, n: group.n, scale: group.scale ?? 1,
            reference: group.reference, instructions: [], time: [],
          });
        }
        const row = rows.get(key);
        assert.equal(row.instructions.length, trial, `${group.group}/${entry.variant} (${condition}): missing in an earlier trial`);
        const failed = entry.status === "ok" ? {} : { status: entry.status };
        row.instructions.push(counted ? { ...failed, value: entry.instructions_per_visit, ratio: entry.ratio } : null);
        row.time.push(!timed ? null
          : entry.status !== "ok" ? failed
            : entry.time.status !== undefined ? { status: entry.time.status }
              : { value: entry.time.ns_per_visit, ratio: entry.time.ratio });
      }
    }
  }
  const merged = [];
  const mergedRatio = (measured) => (measured?.verdict === "同等" ? 1
    : measured?.verdict === "差あり" ? Math.sqrt(measured.ratio.min * measured.ratio.max) : null);
  for (const row of rows.values()) {
    assert.equal(row.instructions.length, summaries.length, `${row.group}/${row.variant} (${row.condition}): missing in a later trial`);
    const reference = rows.get(JSON.stringify([row.condition, row.group, row.n, row.reference]));
    const isReference = row.variant === row.reference;
    const result = {
      program: row.program, group: row.group, variant: row.variant, condition: row.condition, n: row.n, scale: row.scale,
      is_reference: isReference,
    };
    for (const metric of ["instructions", "time"]) {
      if (row[metric].every((trial) => trial !== null)) result[metric] = mergeMeasurement(row[metric], reference[metric], isReference);
    }
    if (!isReference && isPlacementSensitive(mergedRatio(result.instructions), mergedRatio(result.time))) {
      result.time.placement_sensitive = true;
    }
    merged.push(result);
  }
  const distribution = [];
  for (const condition of conditions) {
    const counted = merged.filter((row) => row.condition === condition && row.scale === 1 && inConditionMatrix(row));
    for (const metric of ["instructions", "time"]) {
      const counts = distributionOf(counted, metric);
      if (counts) distribution.push({ condition, metric, ...counts });
    }
  }
  return {
    schema: 1,
    mode: first.mode,
    trials: summaries.length,
    samples: summaries.map((summary) => summary.samples),
    compiler_sha256: first.compiler_sha256,
    compiler_version: first.compiler_version,
    toolchain: first.toolchain,
    load: summaries.map((summary) => ({ start: summary.load_start, end: summary.load_end })),
    conditions,
    rows: merged,
    distribution,
  };
}

export function printMergedTables(merged) {
  const range = ({ min, max }, digits) => (min.toFixed(digits) === max.toFixed(digits) ? min.toFixed(digits) : `${min.toFixed(digits)}〜${max.toFixed(digits)}`);
  const value = (measured, digits) => (measured?.value ? range(measured.value, digits) : "-");
  const verdict = (measured) => {
    if (!measured) return "-";
    if (measured.verdict === "完走しない") return `完走しない（${measured.status.join(" / ")}）`;
    const text = measured.verdict === "差あり" ? range(measured.ratio, 2) : measured.verdict;
    return measured.placement_sensitive ? `${text}（配置の影響の可能性あり）` : text;
  };
  const byKey = new Map();
  for (const row of merged.rows) {
    const key = JSON.stringify([row.group, row.scale, row.variant]);
    if (!byKey.has(key)) byKey.set(key, { label: groupLabel(row), variant: row.variant, conditions: new Map() });
    byKey.get(key).conditions.set(row.condition, row);
  }
  const others = merged.conditions.filter((condition) => condition !== "O3");
  const timedConditions = new Set(merged.rows.filter((row) => row.time !== undefined).map((row) => row.condition));
  const timed = timedConditions.has("O3");
  const headings = [
    "グループ", "変種", "N", "-O3 命令/要素", "-O3 命令数比",
    ...(timed ? ["-O3 時間 (ns/要素)", "-O3 時間比"] : []),
    ...others.flatMap((condition) => [`${conditionLabel(condition)} 命令数比`, ...(timedConditions.has(condition) ? [`${conditionLabel(condition)} 時間比`] : [])]),
  ];
  const lines = [headings, headings.map((_, index) => (index < 2 ? "---" : "---:"))];
  for (const row of byKey.values()) {
    const plain = row.conditions.get("O3");
    lines.push([
      row.label, `\`${row.variant}\``, plain ? plain.n.toLocaleString("en-US") : "-", value(plain?.instructions, 2), verdict(plain?.instructions),
      ...(timed ? [value(plain?.time, 3), verdict(plain?.time)] : []),
      ...others.flatMap((condition) => [verdict(row.conditions.get(condition)?.instructions), ...(timedConditions.has(condition) ? [verdict(row.conditions.get(condition)?.time)] : [])]),
    ]);
  }
  console.log(lines.map((cells) => `| ${cells.join(" | ")} |`).join("\n"));
  console.log("");
  const summaryLines = [
    ["ビルド条件と指標", "変種の数", "基準より速い", "同等（1.05 倍以下）", "1.05〜2 倍", "2〜10 倍", "10〜100 倍", "100 倍以上", "完走しない", "ノイズ以下", "幾何平均"],
    ["---", "---:", "---:", "---:", "---:", "---:", "---:", "---:", "---:", "---:", "---:"],
    ...merged.distribution.map((entry) => [
      `\`${conditionLabel(entry.condition)}\`、${entry.metric === "time" ? "実行時間" : "命令数"}`, entry.formulations, entry.faster, entry.same,
      entry.under_2, entry.under_10, entry.under_100, entry.from_100, entry.incomplete, entry.below_noise,
      entry.geomean === null ? "-" : entry.geomean.toFixed(2),
    ]),
  ];
  console.log(summaryLines.map((cells) => `| ${cells.join(" | ")} |`).join("\n"));
  console.log(`試行数: ${merged.trials}、コンパイラ: ${merged.compiler_version}（SHA-256 ${merged.compiler_sha256}）`);
}

if (process.argv[1] && resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  const options = parseArguments(process.argv.slice(2));
  if (options.merge.length > 0) {
    const merged = mergeSummaries(options.merge.map((file) => JSON.parse(readFileSync(file, "utf8"))));
    if (options.json) {
      mkdirSync(dirname(options.json), { recursive: true });
      writeFileSync(options.json, `${JSON.stringify(merged, null, 2)}\n`);
    }
    printMergedTables(merged);
  } else {
    runStyles(options);
  }
}
