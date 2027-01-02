// PX07: benchmarks/handoff gives the same answer in both styles, the probe counts exactly, and the runner writes records. No speed check.
// PX10: `--profile` names the functions that allocate and the functions on top of the stack, and says so where the host has no means.
import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { existsSync, mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { platform, tmpdir } from "node:os";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { buildAllocProbe, countAllocations, readRecords } from "../benchmarks/metrics.mjs";
import {
  buildFreeProbe, countFrees, countIr, parseArguments, parseInstructions, parsePerfReport, parseSample, parseSymbols, runHandoff, symbolAt,
} from "../benchmarks/run-handoff.mjs";

const root = resolve(dirname(fileURLToPath(import.meta.url)), "..");
assert.ok(process.argv[2], "usage: node tests/benchmark_handoff.mjs <compiler>");
const compiler = resolve(process.argv[2]);
assert.ok(existsSync(compiler), `the compiler ${compiler} does not exist`);
const exeSuffix = platform() === "win32" ? ".exe" : "";

function run(command, args, options = {}) {
  const child = spawnSync(command, args, { cwd: root, encoding: "utf8", timeout: 600_000, ...options });
  if (child.error) throw child.error;
  return child;
}
function runChecked(command, args, options) {
  const child = run(command, args, options);
  assert.equal(child.status, 0, `${command} ${args.join(" ")}\n${child.stdout}${child.stderr}`);
  return child.stdout;
}

const defaults = parseArguments([]);
assert.deepEqual([defaults.samples, defaults.metrics, defaults.lto, defaults.suites, defaults.profile], [9, null, ["default", "full"], ["handoff", "algorithm"], false]);
const chosen = parseArguments(["/some/compiler", "--samples", "3", "--lto", "full", "--suite", "algorithm", "--metrics", "/some/run"]);
assert.deepEqual(chosen, { compiler: resolve("/some/compiler"), samples: 3, metrics: resolve("/some/run"), lto: ["full"], suites: ["algorithm"], profile: false });
assert.deepEqual(parseArguments(["--lto", "both", "--suite", "all"]), defaults);
assert.deepEqual(parseArguments(["--profile", "--lto", "full"]), { ...defaults, lto: ["full"], profile: true });
for (const bad of [["--samples", "0"], ["--samples"], ["--lto", "thin"], ["--suite", "regex"], ["--quick"], ["a", "b"], ["--profile", "--metrics", "/some/run"]]) {
  assert.throws(() => parseArguments(bad), /Usage:/, bad.join(" "));
}

// The two reports, as the tools write them. A hybrid CPU has a line for each kind of core.
assert.equal(parseInstructions("        0.03 real         0.02 user         0.00 sys\n             2981888  maximum resident set size\n           272340853  instructions retired\n            76748878  cycles elapsed\n", "darwin"), 272340853);
assert.equal(parseInstructions("        0.03 real         0.02 user         0.00 sys\n             2981888  maximum resident set size\n", "darwin"), null);
assert.equal(parseInstructions("                   0  instructions retired\n", "darwin"), null);
assert.equal(parseInstructions("# started on Fri Dec 18 10:00:00 2026\n\n272340853,,instructions:u,25000000,100.00,,\n", "linux"), 272340853);
assert.equal(parseInstructions("1000,,cpu_atom/instructions/u,10,40.00,,\n234,,cpu_core/instructions/u,15,60.00,,\n", "linux"), 1234);
for (const absent of ["<not supported>", "<not counted>"]) assert.equal(parseInstructions(`${absent},,instructions:u,0,100.00,,\n`, "linux"), null);

// PX10: the symbol table as `nm -n` prints it. Mach-O puts `_` before every name; code is in the symbols of the text
// section (`T`, `t`) and in the weak functions of ELF (`W`), not in data (`D`) or in an undefined symbol (`U`, `w`).
const machSymbols = parseSymbols("                 U _malloc\n0000000100000460 T _main\n0000000100000500 t _tz.fn.Deflate.pop_min_tree\n"
  + "0000000100000a00 t _tz.fn.Deflate.build_huffman_codes\n0000000100008000 D _table\n", "darwin");
assert.deepEqual(machSymbols, [{ address: 0x100000460, name: "main" }, { address: 0x100000500, name: "tz.fn.Deflate.pop_min_tree" },
  { address: 0x100000a00, name: "tz.fn.Deflate.build_huffman_codes" }]);
assert.deepEqual([0x10, 0x100000460, 0x1000004ff, 0x100000500, 0x100000a10].map((address) => symbolAt(machSymbols, address)),
  [null, "main", "main", "tz.fn.Deflate.pop_min_tree", "tz.fn.Deflate.build_huffman_codes"]);
assert.deepEqual(parseSymbols("0000000000001040 T _start\n0000000000001130 t tz.fn.Main.run\n0000000000001200 W tsuzuri_alloc\n"
  + "                 w __gmon_start__\n0000000000004000 D table\n", "linux"),
  [{ address: 0x1040, name: "_start" }, { address: 0x1130, name: "tz.fn.Main.run" }, { address: 0x1200, name: "tsuzuri_alloc" }]);
assert.equal(symbolAt([], 0x1040), null);

// PX10: a report of `sample` with two threads. The share of a function is its samples over the samples of every thread.
const sampleReport = "Analysis of sampling program (pid 1) every 1 millisecond\n\nCall graph:\n    1500 Thread_1   DispatchQueue_1: com.apple.main-thread  (serial)\n"
  + "    + 1500 start  (in dyld) + 6000  [0x1]\n    500 Thread_2\n    + 500 thread_start  (in libsystem_pthread.dylib) + 8  [0x2]\n\n"
  + "Total number in stack (recursive counted multiple, when >=5):\n        5       start  (in dyld) + 6000  [0x1]\n\n"
  + "Sort by top of stack, same collapsed (when >= 5):\n        tz.fn.Deflate.find_chain_match  (in program)        900\n"
  + "        <deduplicated_symbol>  (in libsystem_malloc.dylib)        500\n        DYLD-STUB$$free  (in program)        5\n\nBinary Images:\n"
  + "       0x100000000 -        0x100003fff +program (0) <UUID> /path/program\n";
assert.deepEqual(parseSample(sampleReport), [{ name: "tz.fn.Deflate.find_chain_match", image: "program", share: 0.45 },
  { name: "<deduplicated_symbol>", image: "libsystem_malloc.dylib", share: 0.25 }, { name: "DYLD-STUB$$free", image: "program", share: 0.0025 }]);
assert.deepEqual(parseSample("Call graph:\n    3 Thread_1\n\nSort by top of stack, same collapsed (when >= 5):\n\nBinary Images:\n"), []);

// PX10: a report of `perf report --stdio --no-children --sort symbol`. `[.]` is user code, `[k]` the kernel.
assert.deepEqual(parsePerfReport("# To display the perf.data header info, please use --header/--header-only options.\n#\n# Samples: 12K of event 'instructions:u'\n"
  + "# Event count (approx.): 9876543210\n#\n# Overhead  Symbol\n# ........  ..............................\n#\n"
  + "    62.50%  [.] tz.fn.Deflate.find_chain_match\n    37.25%  [.] tz.fn.Deflate.compress_fast_with\n     0.25%  [k] 0xffffffff81000000\n\n"),
  [{ name: "tz.fn.Deflate.find_chain_match", share: 0.625 }, { name: "tz.fn.Deflate.compress_fast_with", share: 0.3725 }, { name: "0xffffffff81000000", share: 0.0025 }]);

assert.deepEqual(countIr("define void @f(ptr %a) {\n  call void @tz.free(ptr %a)\n  tail call void @tz.free(ptr %a)\n  store { ptr, i64 } zeroinitializer, ptr %b\n  call void @tz.free.other(ptr %a)\n}\n"),
  { lines: 6, frees: 2, zeros: 1 });

const temporary = mkdtempSync(join(tmpdir(), "tsuzuri-handoff-test-"));
try {
  runChecked(compiler, ["fmt", "--check", "benchmarks/handoff/Main.tz"]);
  const executables = ["-O0", "-O3"].map((level) => {
    const executable = join(temporary, `handoff${level}${exeSuffix}`);
    runChecked(compiler, ["build", "benchmarks/handoff", level, "--no-kg", "-o", executable]);
    return executable;
  });
  for (const executable of executables) {
    for (const window of [32, 4096, 1048576]) for (const style of ["fp", "imp"]) {
      // MODE 0 never matches. In MODE 1 every byte extends the match, so two repetitions match the 1 MiB text twice.
      for (const [mode, total] of [["0", "0"], ["1", "2097152"]]) {
        assert.equal(runChecked(executable, [style, mode, String(window), "2"]).trim(), total, `${executable}: ${style} mode ${mode} window ${window}`);
      }
    }
    for (const args of [[], ["fp", "1", "32"], ["fp", "1", "32", "2", "2"]]) assert.equal(run(executable, args).status, 2, `${args.length} arguments`);
  }
  console.log("Handoff benchmark: both styles agree at -O0 and -O3");

  // A program that frees null `argv[1]` times and a block `argv[2]` times: the counts of two runs differ by exactly that.
  const probe = buildFreeProbe(temporary);
  if (probe) {
    const source = join(temporary, "frees.c"), program = join(temporary, "frees");
    writeFileSync(source, "#include <stdlib.h>\nint main(int argc, char **argv) {\n    void *volatile null = 0;\n    (void)argc;\n"
      + "    for (int i = atoi(argv[1]); i > 0; --i) free(null);\n    for (int i = atoi(argv[2]); i > 0; --i) { void *volatile block = malloc(8); free(block); }\n}\n");
    runChecked(process.env.TSUZURI_CLANG ?? "clang", ["-std=c11", source, "-o", program]);
    const base = countFrees(probe, program, ["0", "0"]), counted = countFrees(probe, program, ["1000", "30"]);
    assert.deepEqual([counted.null - base.null, counted.nonnull - base.nonnull], [1000, 30]);
    // The probe does not change what a program writes.
    for (const style of ["fp", "imp"]) assert.equal(countFrees(probe, executables[1], [style, "1", "32", "2"]).stdout.trim(), "2097152");
    console.log("Handoff benchmark: the free probe counts exactly");
  }

  // PX10: three functions that allocate `argv[1]`, `argv[2]` and `argv[3]` times: 24 bytes, 3 * 8 zeroed bytes, and a block
  // that grows to 64 bytes. The counts of two runs differ by exactly that, each under the function that holds the call.
  const allocProbe = buildAllocProbe(temporary);
  if (allocProbe) {
    const source = join(temporary, "allocations.c"), program = join(temporary, "allocations");
    writeFileSync(source, "#include <stdlib.h>\nstatic void *volatile kept;\n"
      + "__attribute__((noinline)) static void grow(int count) { for (int i = count; i > 0; --i) kept = malloc(24); }\n"
      + "__attribute__((noinline)) static void zeroed(int count) { for (int i = count; i > 0; --i) kept = calloc(3, 8); }\n"
      + "__attribute__((noinline)) static void resized(int count) { void *volatile block = malloc(16); for (int i = count; i > 0; --i) block = realloc(block, 64); }\n"
      + "int main(int argc, char **argv) {\n    (void)argc;\n    grow(atoi(argv[1]));\n    zeroed(atoi(argv[2]));\n    resized(atoi(argv[3]));\n}\n");
    runChecked(process.env.TSUZURI_CLANG ?? "clang", ["-std=c11", source, "-o", program]);
    const symbols = parseSymbols(runChecked("nm", ["-n", program]), platform());
    const byFunction = (args) => {
      const totals = { grow: [0, 0], zeroed: [0, 0], resized: [0, 0] };
      for (const [site, { calls, bytes }] of countAllocations(allocProbe, program, args).sites) {
        const total = totals[symbolAt(symbols, site)];
        if (total) [total[0], total[1]] = [total[0] + calls, total[1] + bytes];
      }
      return totals;
    };
    // `resized` allocates its first block in both runs.
    assert.deepEqual(byFunction(["0", "0", "0"]), { grow: [0, 0], zeroed: [0, 0], resized: [1, 16] });
    assert.deepEqual(byFunction(["1000", "30", "7"]), { grow: [1000, 24000], zeroed: [30, 720], resized: [8, 16 + 7 * 64] });
    console.log("Handoff benchmark: the allocation probe counts each calling function exactly");
  }

  const metrics = join(temporary, "records"), runner = join(root, "benchmarks/run-handoff.mjs");
  const args = [runner, compiler, "--suite", "handoff", "--samples", "1", "--metrics", metrics];
  const output = runChecked(process.execPath, args);
  if (output.includes("測れない")) {
    assert.ok(!existsSync(join(metrics, "handoff.jsonl")), "no count, no record");
    console.log("Handoff benchmark: this host cannot count instructions, and the runner says so");
  } else {
    const records = readRecords(metrics);
    assert.deepEqual(records.map(({ workload, variant, size }) => [workload, variant, size]).sort(), ["fp", "imp"].flatMap((style) => ["default", "full"].flatMap((lto) => [
      ["handoff-byte", `${style}-lto-${lto}`, 20 * 1048576], ["handoff-call", `${style}-lto-${lto}`, 20 * (32768 - 256)]])).sort());
    assert.ok(records.every((record) => record.suite === "handoff" && record.metric === "instructions" && record.mode === "quick" && record.median > 0));
    const again = run(process.execPath, args);
    assert.ok(again.status !== 0 && /EEXIST/.test(again.stderr), "a run never replaces the records of another");
    console.log("Handoff benchmark: the runner writes records");
  }

  // A host without a counter measures nothing, says so and succeeds.
  const lines = [], log = console.log;
  console.log = (line) => lines.push(line);
  let unmeasured;
  try {
    unmeasured = runHandoff(parseArguments([compiler, "--suite", "handoff", "--samples", "1", "--metrics", join(temporary, "unmeasured")]), { system: "win32" });
  } finally {
    console.log = log;
  }
  assert.deepEqual(unmeasured, { handoff: [], algorithm: [], ir: [], profile: [] });
  assert.match(lines.join("\n"), /`fp` \| 測れない \| 測れない \|[^]*実行命令数: 測れない/);
  assert.ok(!existsSync(join(temporary, "unmeasured")));

  // PX10: a host without a probe and without a profiler builds nothing and says so for each suite.
  const profileOn = (host) => {
    lines.length = 0;
    console.log = (line) => lines.push(line);
    try {
      return runHandoff(parseArguments([compiler, "--profile"]), host);
    } finally {
      console.log = log;
    }
  };
  const unprofiled = profileOn({ system: "win32" });
  assert.deepEqual(unprofiled.profile, ["deflate", "regex", "dijkstra", "json", "bptree"].map((suite) =>
    ({ suite, implementation: "tsuzuri_fp", lto: "default", allocations: null, unit: null, reason: "no profiler on win32", functions: [] })));
  assert.match(lines.join("\n"), /`deflate` `tsuzuri_fp` \| 測れない \| 測れない \| 測れない \| 測れない \|[^]*`bptree` の関数別の内訳: 測れない（no profiler on win32）/);

  // PX10: this host. With a probe, every suite names the functions of the program that allocate in every sample, most
  // calls first. The profiler gives the share of each function, or the reason it failed.
  const profiled = profileOn({});
  assert.deepEqual(profiled.profile.map((row) => [row.suite, row.implementation, row.lto]), ["deflate", "regex", "dijkstra", "json", "bptree"].map((suite) => [suite, "tsuzuri_fp", "default"]));
  for (const row of profiled.profile) {
    if (allocProbe) {
      // The symbol table names it: a call from outside the program's code would have no function.
      assert.equal(typeof row.allocations[0].function, "string", `${row.suite}: the function with the most allocations`);
      assert.ok(row.allocations.every((site, index, all) => site.sites >= 1 && site.calls >= 1 && site.bytes >= 0 && (index === 0 || all[index - 1].calls >= site.calls)), `${row.suite}: allocations`);
      assert.match(lines[0], new RegExp(`\\| \`${row.suite}\` \`tsuzuri_fp\` \\| 合計（${row.allocations.length} 関数） \\|`));
    } else assert.equal(row.allocations, null);
    if (row.reason === null) {
      const shares = row.functions.map((entry) => entry.share);
      assert.ok(shares.length > 0 && shares.every((share) => share > 0 && share <= 1), `${row.suite}: shares ${shares.join(" ")}`);
    } else assert.deepEqual([row.functions, lines.some((line) => line.includes(`\`${row.suite}\` の関数別の内訳: 測れない（${row.reason}）`))], [[], true]);
  }
  console.log("Handoff benchmark: the profile names the allocating functions of the three suites");
} finally {
  rmSync(temporary, { recursive: true, force: true });
}
console.log("Handoff benchmark: all checks passed");
