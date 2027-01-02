// PX08, PX09, PX10: paired style benchmarks validate their tables, CLI parsing, failure classification, the merge of
// independent trials, quick runs, the search for vector loops and a run on a host that cannot count instructions.
// No speed, instruction-count, or ratio threshold is asserted.
import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { existsSync, mkdtempSync, readFileSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { readRecords } from "../benchmarks/metrics.mjs";
import { budgetSource, GROUPS, groupSizes, inConditionMatrix } from "../benchmarks/styles/cases.mjs";
import {
  classifyRun, isPlacementSensitive, mergeSummaries, parseArguments, printMergedTables, printSummaryTable, PROFILES,
  runStyles, SIMD_TARGETS, variantSize,
} from "../benchmarks/run-styles.mjs";

const root = resolve(dirname(fileURLToPath(import.meta.url)), "..");
assert.ok(process.argv[2], "usage: node tests/benchmark_styles.mjs <compiler>");
const compiler = resolve(process.argv[2]);
assert.ok(existsSync(compiler), `the compiler ${compiler} does not exist`);

const ALLOWED_TICKETS = new Set(["PR67", "PR68", "PR69", "PR70", "PR71", "PR72", "PR73"]);
const groupNames = new Set();
for (const entry of GROUPS) {
  assert.ok(!groupNames.has(entry.group), `duplicate group: ${entry.group}`);
  groupNames.add(entry.group);
  // The reference of `reuse` is the recursive insert that reuses the cell: the group compares recursive forms.
  assert.ok(entry.reference.variant.startsWith("imp") || entry.group === "reuse", `${entry.group}: reference must start with imp`);
  const variants = new Set([entry.reference.variant]);
  const modes = new Set([entry.reference.mode]);
  assert.match(entry.reference.variant, /^[a-z0-9-]+$/, `${entry.group}: reference variant format`);
  for (const formulation of entry.formulations) {
    assert.match(formulation.variant, /^[a-z0-9-]+$/, `${entry.group}: variant ${formulation.variant} format`);
    assert.ok(!variants.has(formulation.variant), `${entry.group}: duplicate variant ${formulation.variant}`);
    assert.ok(!modes.has(formulation.mode), `${entry.group}: duplicate mode ${formulation.mode}`);
    variants.add(formulation.variant);
    modes.add(formulation.mode);
    for (const ticket of formulation.measures) {
      assert.ok(ALLOWED_TICKETS.has(ticket), `${entry.group}/${formulation.variant}: unexpected ticket ${ticket}`);
    }
  }
  if (entry.program !== "budget") {
    assert.ok(existsSync(join(root, "benchmarks/styles", entry.program, "Main.tz")), `${entry.program}/Main.tz missing`);
  }
  // PX10: a kernel is the function that `run` calls for the mode, and a group names all of them or none.
  const kernels = [entry.reference, ...entry.formulations].filter((item) => item.kernel !== undefined);
  if (kernels.length > 0) {
    assert.ok(entry.reference.kernel !== undefined, `${entry.group}: a checked group names the kernel of its reference`);
    const source = readFileSync(join(root, "benchmarks/styles", entry.program, "Main.tz"), "utf8");
    for (const { variant, mode, kernel } of kernels) {
      assert.match(kernel, /^[a-z0-9_]+$/, `${entry.group}/${variant}: kernel format`);
      assert.ok(source.includes(`\ndef ${kernel} ::`), `${entry.group}/${variant}: ${kernel} is a function of Main.tz`);
      assert.ok(new RegExp(`^ +\\| ${mode} -> (?:sum_of \\()?${kernel} `, "m").test(source), `${entry.group}/${variant}: mode ${mode} calls ${kernel}`);
    }
  }
  for (const opt of ["O3", "O0"]) {
    for (const quick of [false, true]) {
      for (const size of groupSizes(entry, opt, quick)) {
        assert.ok(Number.isSafeInteger(size.n) && size.n > 0, `${entry.group}: n`);
        assert.ok(Number.isSafeInteger(size.visits) && size.visits > 0, `${entry.group}: visits`);
      }
    }
  }
}

// PX09: 26 groups of PX08 and 50 of the survey (including 2 PS26 groups). The build profiles and
// the time mode cover 72 groups, whose 176 functional formulations are the population of the survey.
assert.equal(GROUPS.length, 76);
assert.equal(GROUPS.reduce((count, entry) => count + entry.formulations.length, 0), 183);
const matrixGroups = GROUPS.filter(inConditionMatrix);
assert.equal(matrixGroups.length, 72);
assert.equal(matrixGroups.reduce((count, entry) => count + entry.formulations.length, 0), 176);
assert.deepEqual(GROUPS.filter((entry) => !inConditionMatrix(entry)).map((entry) => entry.group),
  ["list-scaling", "budget-first", "budget-last", "budget-deep"]);
const groupNamed = (name) => GROUPS.find((entry) => entry.group === name);
assert.deepEqual(groupSizes(groupNamed("reduce"), "O3", false), [{ n: 1_000_000, reps: 20, visits: 20_000_000 }]);
assert.deepEqual(groupSizes(groupNamed("hof-cps"), "O3", false), [{ n: 100_000, reps: 10, visits: 1_000_000 }]);
assert.deepEqual(groupSizes(groupNamed("hof-cps"), "O0", false), [{ n: 25_000, reps: 10, visits: 250_000 }]);
assert.deepEqual(groupSizes(groupNamed("take"), "O3", false), [{ n: 1_000_000, reps: 10, visits: 5_000_000 }]);
assert.deepEqual(groupSizes(groupNamed("rev-append"), "O3", false), [{ n: 1_000_000, reps: 5, visits: 10_000_000 }]);
// The groups whose cost per element (per repetition for the two `fuse` groups) must not grow with the length.
assert.deepEqual(GROUPS.filter((entry) => entry.scaling).map((entry) => entry.group),
  ["format-fold", "push-append", "fuse-prefix", "fuse-pick"]);
assert.deepEqual(groupSizes(groupNamed("push-append"), "O3", false),
  [{ n: 20_000, reps: 2, visits: 40_000 }, { n: 40_000, reps: 2, visits: 80_000 }]);
assert.deepEqual(groupSizes(groupNamed("fuse-prefix"), "O3", false),
  [{ n: 10_000, reps: 100_000, visits: 650_000 }, { n: 20_000, reps: 100_000, visits: 650_000 }]);
assert.deepEqual(groupSizes(groupNamed("fuse-pick"), "O0", false),
  [{ n: 2_500, reps: 100_000, visits: 100_000 }, { n: 5_000, reps: 100_000, visits: 100_000 }]);
// PX11: baselineReps and repsO3 scale each formulation's repetitions and visits independently in non-quick runs.
{
  const pushAppend = groupNamed("push-append");
  const pushO3 = groupSizes(pushAppend, "O3", false)[0];
  const pushO0 = groupSizes(pushAppend, "O0", false)[0];
  assert.deepEqual(variantSize(pushAppend, pushO3, pushAppend.reference, "O3", false), { n: 20_000, reps: 40, visits: 800_000 });
  assert.deepEqual(variantSize(pushAppend, pushO3, pushAppend.formulations[0], "O3", false), { n: 20_000, reps: 40, visits: 800_000 });
  assert.deepEqual(variantSize(pushAppend, pushO0, pushAppend.reference, "O0", false), { n: 5_000, reps: 40, visits: 200_000 });
  assert.deepEqual(variantSize(pushAppend, pushO0, pushAppend.formulations[0], "O0", false), pushO0);
  assert.deepEqual(variantSize(pushAppend, groupSizes(pushAppend, "O3", true)[0], pushAppend.reference, "O3", true),
    { n: 1_000, reps: 2, visits: 2_000 });
  const fusePick = groupNamed("fuse-pick");
  const pickO3 = groupSizes(fusePick, "O3", false)[0];
  const pickO0 = groupSizes(fusePick, "O0", false)[0];
  assert.deepEqual(variantSize(fusePick, pickO3, fusePick.reference, "O3", false), { n: 10_000, reps: 1_500_000, visits: 1_500_000 });
  assert.deepEqual(variantSize(fusePick, pickO3, fusePick.formulations[0], "O3", false), { n: 10_000, reps: 1_500_000, visits: 1_500_000 });
  assert.deepEqual(variantSize(fusePick, pickO0, fusePick.reference, "O0", false), { n: 2_500, reps: 1_500_000, visits: 1_500_000 });
  assert.deepEqual(variantSize(fusePick, pickO0, fusePick.formulations[0], "O0", false), pickO0);
  assert.deepEqual(variantSize(fusePick, pickO3, { variant: "custom", mode: 56, reps: 250_000 }, "O3", false),
    { n: 10_000, reps: 250_000, visits: 250_000 });
}
assert.equal(groupNamed("table").setup, 9);
// PX10: the groups that --check-simd reads, and how many functional formulations of each have a kernel.
assert.deepEqual(GROUPS.filter((entry) => entry.reference.kernel !== undefined)
  .map((entry) => [entry.group, entry.formulations.filter((item) => item.kernel !== undefined).length]),
[["reduce", 6], ["dot", 3], ["build", 3], ["count", 1], ["max", 2], ["fuse-for", 3], ["fuse-len", 3], ["fuse-three", 1], ["fuse-init", 2], ["fuse-build", 2]]);
assert.deepEqual(Object.keys(SIMD_TARGETS), ["neon", "sse2", "avx2", "simd128"]);
assert.equal(SIMD_TARGETS.simd128.ir, "wasm32");
assert.deepEqual(SIMD_TARGETS.simd128.flags, ["--target=wasm32", "-msimd128"]);

const generated3 = budgetSource(3);
assert.ok(generated3.includes("def k2 ::"), "budgetSource(3) defines k2");
assert.ok(generated3.includes("| 4 -> k2 xs"), "budgetSource(3) dispatches mode 4 to k2");
assert.ok(!generated3.includes("def k3 ::"), "budgetSource(3) does not define k3");
assert.equal(generated3.split("\n").length, 57);

const quickOptions = parseArguments(["--quick"]);
assert.equal(quickOptions.quick, true);
assert.equal(quickOptions.samples, 1);
assert.deepEqual(quickOptions.opt, ["O3", "O0"]);
assert.deepEqual(parseArguments(["--opt", "O3"]).opt, ["O3"]);
assert.deepEqual(parseArguments(["--opt", "O0"]).opt, ["O0"]);
assert.deepEqual(parseArguments(["--opt", "both"]).opt, ["O3", "O0"]);
assert.deepEqual(parseArguments(["--only", "reduce,scan"]).only, ["reduce", "scan"]);
assert.equal(parseArguments(["--no-frees"]).noFrees, true);
assert.deepEqual(Object.keys(PROFILES), ["trapinfo", "debug", "ltofull", "ltothin"]);
assert.deepEqual(parseArguments([]).profiles, []);
assert.equal(parseArguments([]).time, false);
assert.equal(parseArguments(["--time"]).time, true);
assert.equal(parseArguments([]).checkSimd, false);
assert.equal(parseArguments(["--check-simd", "--opt", "O3"]).checkSimd, true);
assert.deepEqual(parseArguments(["--profiles", "ltothin,trapinfo,ltothin"]).profiles, ["ltothin", "trapinfo"]);
assert.deepEqual(parseArguments(["--opt", "O3", "--profiles", "debug"]).profiles, ["debug"]);
assert.deepEqual(parseArguments(["--merge", "a.json", "b.json", "c.json", "--json", "out.json"]).merge,
  ["a.json", "b.json", "c.json"].map((name) => resolve(name)));
for (const bad of [
  ["--unknown"],
  ["--samples", "0"],
  ["--samples"],
  ["--opt", "O2"],
  ["--only", "missing"],
  ["--only", ","],
  ["--metrics", "/some/dir", "--samples", "3"],
  ["--profiles"],
  ["--profiles", ","],
  ["--profiles", "O0"],
  ["--opt", "O0", "--profiles", "trapinfo"],
  ["--opt", "O0", "--check-simd"],
  ["--merge", "a.json", "b.json"],
  ["a", "b"],
]) {
  assert.throws(() => parseArguments(bad), /Usage:/, bad.join(" "));
}

assert.deepEqual(classifyRun({ status: 0 }), { completed: true });
assert.deepEqual(classifyRun({ status: 134, stderr: "trap: stack overflow\n" }), {
  completed: false,
  reason: "trap: stack overflow",
});
assert.deepEqual(classifyRun({ timedOut: true }), { completed: false, reason: "timeout" });

// --merge applies rule 4 of _docs/benchmarks.md: a ratio is stated only when the range of the three trials does not
// overlap the range of the reference. Each row below is [variant, instructions per visit, ns per visit] of one trial.
const syntheticTrial = (rows) => ({
  schema: 1, mode: "benchmark", samples: 9, compiler_sha256: "0".repeat(64), compiler_version: "tsuzuri test", toolchain: [],
  load_start: [1, 1, 1], load_end: [1, 1, 1], instructions: "measured", frees: "unavailable", time: "measured", profiles: [],
  groups: [{
    program: "reduce", group: "reduce", opt: "O3", n: 1_000_000, reps: 20, visits: 20_000_000, reference: "imp-for",
    formulations: rows.map(([variant, instructions, ns]) => (instructions === null
      ? { variant, measures: [], status: "trap: stack overflow" }
      : {
        variant, measures: [], status: "ok", checksum: "1", instructions_per_visit: instructions, ratio: instructions / rows[0][1],
        time: { reps: 100, ns_per_visit: ns, ratio: ns / rows[0][2] },
      })),
  }, {
    // A profile has instructions only. `rec` does not complete there.
    program: "reduce", group: "reduce", opt: "O3", profile: "trapinfo", n: 1_000_000, reps: 20, visits: 20_000_000, reference: "imp-for",
    formulations: [
      { variant: "imp-for", measures: [], status: "ok", checksum: "1", instructions_per_visit: 9, ratio: 1 },
      { variant: "rec", measures: [], status: "trap: stack overflow" },
    ],
  }],
});
const syntheticTrials = [
  syntheticTrial([["imp-for", 7.00, 0.70], ["fold", 7.01, 0.70], ["rec", 14.0, 0.35], ["let-rec", 7.0, 0.7]]),
  syntheticTrial([["imp-for", 7.01, 0.71], ["fold", 7.00, 0.70], ["rec", 14.1, 0.36], ["let-rec", null, null]]),
  syntheticTrial([["imp-for", 7.02, 0.69], ["fold", 7.03, 0.72], ["rec", 14.2, 0.34], ["let-rec", 7.0, 0.7]]),
];
const mergedSynthetic = mergeSummaries(syntheticTrials);
assert.equal(mergedSynthetic.trials, 3);
assert.deepEqual(mergedSynthetic.conditions, ["O3", "trapinfo"]);
const mergedRow = (variant) => mergedSynthetic.rows.find((row) => row.variant === variant);
const close = (actual, expected) => assert.ok(Math.abs(actual - expected) < 1e-9, `${actual} is not ${expected}`);
assert.deepEqual(mergedRow("imp-for").instructions, { value: { min: 7.00, max: 7.02 }, verdict: "基準" });
assert.equal(mergedRow("imp-for").is_reference, true);
assert.equal(mergedRow("fold").instructions.verdict, "同等");
assert.equal(mergedRow("fold").time.verdict, "同等");
assert.equal(mergedRow("rec").instructions.verdict, "差あり");
close(mergedRow("rec").instructions.ratio.min, 14.0 / 7.00);
close(mergedRow("rec").instructions.ratio.max, 14.2 / 7.02);
assert.equal(mergedRow("rec").time.verdict, "差あり");
close(mergedRow("rec").time.ratio.min, 0.34 / 0.69);
close(mergedRow("rec").time.ratio.max, 0.36 / 0.71);
assert.deepEqual(mergedRow("let-rec").instructions, { verdict: "完走しない", status: ["trap: stack overflow"] });
assert.deepEqual(mergedRow("let-rec").time, { verdict: "完走しない", status: ["trap: stack overflow"] });
// PS27: a variant whose instruction ratio is <= 1.05 while its time ratio is > 1.10 is marked as placement-sensitive
// in both single-run and merged outputs.
assert.equal(isPlacementSensitive(1.00, 1.19), true);
assert.equal(isPlacementSensitive(1.05, 1.101), true);
assert.equal(isPlacementSensitive(1.05, 1.10), false);
assert.equal(isPlacementSensitive(1.06, 1.25), false);
assert.equal(isPlacementSensitive(null, 1.25), false);
assert.equal(mergedRow("fold").time.placement_sensitive, undefined);
assert.equal(mergedRow("rec").time.placement_sensitive, undefined);
{
  const placementTrials = [
    syntheticTrial([["imp-for", 7.00, 0.70], ["read-capture", 7.00, 0.83], ["slower-ir", 7.50, 0.83]]),
    syntheticTrial([["imp-for", 7.01, 0.71], ["read-capture", 7.01, 0.84], ["slower-ir", 7.51, 0.84]]),
    syntheticTrial([["imp-for", 7.02, 0.69], ["read-capture", 7.02, 0.82], ["slower-ir", 7.52, 0.82]]),
  ];
  const mergedPlacement = mergeSummaries(placementTrials);
  const flagged = mergedPlacement.rows.find((row) => row.variant === "read-capture");
  const notFlagged = mergedPlacement.rows.find((row) => row.variant === "slower-ir");
  assert.equal(flagged.time.placement_sensitive, true);
  assert.equal(notFlagged.time.placement_sensitive, undefined);
  const captureLines = (fn) => {
    const out = [];
    const orig = console.log;
    console.log = (line) => out.push(line);
    try {
      fn();
    } finally {
      console.log = orig;
    }
    return out.join("\n");
  };
  const mergedOut = captureLines(() => printMergedTables(mergedPlacement));
  assert.match(mergedOut, /`read-capture`[^\n]*（配置の影響の可能性あり）/);
  assert.doesNotMatch(mergedOut, /`slower-ir`[^\n]*（配置の影響の可能性あり）/);
  const singleSummary = {
    ...placementTrials[0],
    groups: [{
      ...placementTrials[0].groups[0],
      formulations: placementTrials[0].groups[0].formulations.map((item) => (item.variant === "read-capture"
        ? { ...item, time: { ...item.time, placement_sensitive: true } } : item)),
    }],
  };
  const singleOut = captureLines(() => printSummaryTable(singleSummary, "linux"));
  assert.match(singleOut, /`read-capture`[^\n]*1\.19（配置の影響の可能性あり）/);
  assert.doesNotMatch(singleOut, /`slower-ir`[^\n]*（配置の影響の可能性あり）/);
}
// `fold` counts as 1, `rec` as the geometric mean of its smallest and largest ratio, `let-rec` as incomplete.
const instructionCounts = mergedSynthetic.distribution.find((entry) => entry.metric === "instructions");
assert.deepEqual({ ...instructionCounts, geomean: null }, {
  condition: "O3", metric: "instructions", formulations: 3, faster: 0, same: 1, under_2: 0, under_10: 1, under_100: 0, from_100: 0,
  incomplete: 1, below_noise: 0, geomean: null,
});
close(instructionCounts.geomean, Math.sqrt(Math.sqrt((14.0 / 7.00) * (14.2 / 7.02))));
const timeCounts = mergedSynthetic.distribution.find((entry) => entry.metric === "time");
assert.equal(timeCounts.faster, 1);
assert.equal(timeCounts.same, 1);
close(timeCounts.geomean, Math.sqrt(Math.sqrt((0.34 / 0.69) * (0.36 / 0.71))));
// A condition that was not timed has no time, also for the formulation that does not complete.
const untimed = mergedSynthetic.rows.find((row) => row.condition === "trapinfo" && row.variant === "rec");
assert.deepEqual([untimed.instructions.verdict, untimed.time], ["完走しない", undefined]);
assert.deepEqual(mergedSynthetic.distribution.map(({ condition, metric }) => [condition, metric]), [["O3", "instructions"], ["O3", "time"], ["trapinfo", "instructions"]]);
// PX10: a host without counters has times only, also for the formulation that completes in no trial.
const uncountedTrial = (rows) => {
  const trial = syntheticTrial(rows);
  const formulations = trial.groups[0].formulations
    .map((item) => (item.status === "ok" ? { ...item, instructions_per_visit: null, ratio: null } : item));
  return { ...trial, instructions: "unavailable", groups: [{ ...trial.groups[0], formulations }] };
};
const mergedUncounted = mergeSummaries([
  uncountedTrial([["imp-for", 7.00, 0.70], ["fold", 7.01, 0.70], ["let-rec", null, null]]),
  uncountedTrial([["imp-for", 7.01, 0.71], ["fold", 7.00, 0.70], ["let-rec", null, null]]),
  uncountedTrial([["imp-for", 7.02, 0.69], ["fold", 7.03, 0.72], ["let-rec", null, null]]),
]);
assert.ok(mergedUncounted.rows.every((row) => row.instructions === undefined), "no instructions without counters");
assert.deepEqual(mergedUncounted.rows.find((row) => row.variant === "let-rec").time, { verdict: "完走しない", status: ["trap: stack overflow"] });
assert.deepEqual(mergedUncounted.distribution.map(({ condition, metric }) => [condition, metric]), [["O3", "time"]]);
assert.throws(() => mergeSummaries(syntheticTrials.slice(0, 2)), /three independent trials/);
assert.throws(() => mergeSummaries([...syntheticTrials.slice(0, 2), { ...syntheticTrials[2], compiler_sha256: "1".repeat(64) }]),
  /different compilers/);
assert.throws(() => mergeSummaries([...syntheticTrials.slice(0, 2), { ...syntheticTrials[2], groups: [] }]), /missing in a later trial/);

const temporary = mkdtempSync(join(tmpdir(), "tsuzuri-styles-test-"));
try {
  const metrics = join(temporary, "records");
  const summary = runStyles(parseArguments([compiler, "--quick", "--time", "--metrics", metrics]));
  assert.equal(summary.schema, 1);
  assert.equal(summary.mode, "quick");
  assert.equal(summary.samples, 1);
  assert.equal(summary.time, "measured");
  assert.deepEqual(summary.profiles, []);
  assert.ok(summary.groups.length > 0);
  const checkGroup = (group) => {
    const label = `${group.group}/${group.profile ?? group.opt}`;
    const ref = group.formulations.find((item) => item.variant === group.reference);
    assert.ok(ref, `${label}: reference missing`);
    assert.equal(ref.status, "ok", `${label}: reference status`);
    for (const item of group.formulations) {
      assert.equal(item.status, "ok", `${label}/${item.variant}: status`);
      assert.equal(item.checksum, ref.checksum, `${label}/${item.variant}: checksum`);
    }
  };
  summary.groups.forEach(checkGroup);
  // Every group but budget-deep, which a quick run leaves out, at both optimization levels.
  assert.deepEqual([...new Set(summary.groups.map((group) => group.group))],
    GROUPS.map((entry) => entry.group).filter((name) => name !== "budget-deep"));
  for (const group of summary.groups) {
    const timed = inConditionMatrix(group);
    assert.equal(group.time_setup_ms !== undefined, timed, `${group.group}/${group.opt}: time_setup_ms`);
    for (const item of group.formulations) {
      assert.equal(item.time !== undefined, timed, `${group.group}/${group.opt}/${item.variant}: time`);
      if (!timed) continue;
      assert.ok(Number.isSafeInteger(item.time.reps) && item.time.reps > 0);
      assert.ok(Number.isFinite(item.time.ns_per_visit) && item.time.ns_per_visit >= 0);
      assert.ok(item.time.below_noise === true || Number.isFinite(item.time.ratio), `${group.group}/${group.opt}/${item.variant}: time ratio`);
    }
  }
  for (const entry of GROUPS.filter((spec) => spec.scaling)) {
    for (const opt of ["O3", "O0"]) {
      const sizes = summary.groups.filter((group) => group.group === entry.group && group.opt === opt);
      assert.deepEqual(sizes.map((group) => [group.n, group.scale]), [[1_000, 1], [2_000, 2]], `${entry.group}/${opt}: lengths`);
    }
  }
  const summaryFile = join(metrics, "styles-summary.json");
  assert.ok(existsSync(summaryFile), "styles-summary.json written");
  assert.deepEqual(JSON.parse(readFileSync(summaryFile, "utf8")), summary);

  const recordsFile = join(metrics, "styles.jsonl");
  if (!existsSync(recordsFile)) {
    assert.equal(summary.instructions, "unavailable", "records omitted only when instructions are unavailable");
    assert.ok(
      summary.groups.every((group) => group.formulations.every((item) => item.peak_rss_mib === undefined || item.peak_rss_mib === null)),
      "records omitted only when RSS is also unavailable",
    );
  } else {
    const records = readRecords(metrics);
    assert.ok(records.length > 0);
    assert.ok(records.every((record) => record.suite === "styles" && record.mode === "quick"));
    assert.ok(records.every((record) => ["instructions", "peak_rss", "wall_time"].includes(record.metric)));
    assert.ok(records.some((record) => record.metric === "wall_time" && record.workload === "fuse-pick-x2"), "time records of a second length");
    if (summary.instructions === "unavailable") {
      assert.ok(records.every((record) => record.metric !== "instructions"), "no instruction records when unavailable");
    } else {
      assert.equal(summary.instructions, "measured");
      assert.ok(records.some((record) => record.metric === "instructions"), "instruction records written");
    }

    const again = spawnSync(process.execPath, [join(root, "benchmarks/run-styles.mjs"), compiler, "--quick", "--metrics", metrics], {
      cwd: root, encoding: "utf8", timeout: 60_000,
    });
    assert.ok(again.status !== 0 && /EEXIST/.test(again.stderr), "refuses to overwrite existing styles.jsonl");
  }

  // The four build profiles on three programs: each is an -O3 build with more flags, without list-scaling. --time
  // measures the plain build only.
  const profiled = join(temporary, "profiles");
  const profileSummary = runStyles(parseArguments([compiler, "--quick", "--no-frees", "--time", "--opt", "O3",
    "--only", "reduce,table,fuse-pick,list-scaling", "--profiles", "trapinfo,debug,ltofull,ltothin", "--metrics", profiled]));
  assert.deepEqual(profileSummary.profiles, ["trapinfo", "debug", "ltofull", "ltothin"]);
  assert.equal(profileSummary.time, "measured");
  profileSummary.groups.forEach(checkGroup);
  for (const group of profileSummary.groups) {
    const timed = group.profile === undefined && inConditionMatrix(group);
    assert.ok(group.formulations.every((item) => (item.time !== undefined) === timed), `${group.group}/${group.profile ?? group.opt}: time`);
  }
  assert.deepEqual(profileSummary.groups.filter((group) => group.profile === undefined).map((group) => group.group),
    ["reduce", "list-scaling", "list-scaling", "list-scaling", "table", "fuse-pick", "fuse-pick"]);
  for (const profile of Object.keys(PROFILES)) {
    const groups = profileSummary.groups.filter((group) => group.profile === profile);
    assert.deepEqual(groups.map((group) => [group.group, group.opt]), [["reduce", "O3"], ["table", "O3"], ["fuse-pick", "O3"], ["fuse-pick", "O3"]]);
    if (profileSummary.instructions === "measured") {
      const profileRecords = readFileSync(join(profiled, `styles-${profile}.jsonl`), "utf8").trim().split("\n").map((line) => JSON.parse(line));
      assert.ok(profileRecords.every((record) => record.suite === `styles-${profile}` && record.opt === "O3"));
    }
  }
  if (profileSummary.instructions === "measured") readRecords(profiled);

  // PX10: --check-simd finds every kernel in the listing of each instruction set that Clang can write, and names the
  // sets in which a formulation has no vector loop although its reference has one.
  const sets = Object.keys(SIMD_TARGETS);
  const checkSimd = (checked) => {
    assert.equal(checked.simd, "checked");
    for (const group of checked.groups) {
      const spec = groupNamed(group.group);
      const reference = group.formulations.find((item) => item.variant === group.reference);
      for (const item of group.formulations) {
        const label = `${group.group}/${item.variant}`;
        const kernel = [spec.reference, ...spec.formulations].find((entry) => entry.variant === item.variant).kernel;
        assert.equal(item.simd !== undefined, kernel !== undefined, `${label}: simd`);
        if (item.simd === undefined) continue;
        assert.deepEqual(Object.keys(item.simd), sets, `${label}: sets`);
        for (const set of sets) {
          const found = item.simd[set];
          if (found.status !== undefined) {
            assert.notEqual(found.status, "no such function in the listing", `${label}/${set}: ${kernel} is not in the listing`);
            continue;
          }
          assert.ok(Number.isSafeInteger(found.loops) && Number.isSafeInteger(found.vector_loops), `${label}/${set}: counts`);
          assert.ok(found.vector_loops >= 0 && found.vector_loops <= found.loops, `${label}/${set}: vector loops are loops`);
        }
        assert.equal(item.simd_fallback === undefined, item === reference, `${label}: simd_fallback`);
        if (item !== reference) {
          assert.deepEqual(item.simd_fallback, sets.filter((set) => reference.simd[set].vector_loops > 0 && item.simd[set].vector_loops === 0), `${label}: fallback`);
        }
      }
    }
  };
  const simdSummary = runStyles(parseArguments([compiler, "--quick", "--no-frees", "--opt", "O3", "--only", "max,fuse-len,table", "--check-simd"]));
  checkSimd(simdSummary);
  // The loop that counts the even values needs no 64-bit multiplication, so LLVM vectorizes it for every set: each
  // syntax of benchmarks/assembly.mjs finds a vector loop in a listing that Clang wrote.
  const counter = simdSummary.groups.find((group) => group.group === "fuse-len").formulations.find((item) => item.variant === "imp");
  for (const set of sets.filter((name) => counter.simd[name].status === undefined)) {
    assert.ok(counter.simd[set].vector_loops >= 1, `fuse-len/imp has a vector loop for ${set}`);
  }

  // PX10: a host that cannot count instructions (here every host says it is Windows) records null for them, and still
  // measures the time, counts the frees with the counting allocator and checks the loops.
  const hostFile = join(temporary, "host.json");
  const hostSummary = runStyles(parseArguments([compiler, "--quick", "--time", "--check-simd", "--opt", "O3", "--only", "max,fuse-build", "--json", hostFile]),
    { system: "win32" });
  assert.deepEqual([hostSummary.instructions, hostSummary.frees, hostSummary.time], ["unavailable", "counting", "measured"]);
  hostSummary.groups.forEach(checkGroup);
  checkSimd(hostSummary);
  for (const group of hostSummary.groups) {
    assert.equal(group.setup_spread, undefined);
    for (const item of group.formulations) {
      const label = `${group.group}/${item.variant}`;
      assert.deepEqual([item.instructions_per_visit, item.ratio, item.peak_rss_bytes], [null, null, null], `${label}: no counters`);
      assert.ok(Number.isFinite(item.time.ns_per_visit) && item.time.ns_per_visit >= 0, `${label}: time`);
      assert.ok(Number.isSafeInteger(item.frees_per_rep * group.reps) && item.frees_per_rep >= 0, `${label}: frees`);
    }
  }
  // The loop of `imp-max` reads the input and allocates nothing.
  assert.equal(hostSummary.groups.find((group) => group.group === "max").formulations.find((item) => item.variant === "imp-max").frees_per_rep, 0);
  assert.deepEqual(JSON.parse(readFileSync(hostFile, "utf8")), JSON.parse(JSON.stringify(hostSummary)));
  const hostMerged = mergeSummaries([hostSummary, hostSummary, hostSummary]);
  assert.ok(hostMerged.rows.every((row) => row.instructions === undefined && row.time !== undefined), "a host without counters merges its times");

  // PX11: a non-quick run of a group with baselineReps uses different repetition counts for the reference and the
  // variant at -O0, verifies their checksums at the variant's repetition count, and divides instructions/visit and
  // ratio by each side's own visits.
  const splitRepsSummary = runStyles(parseArguments([compiler, "--samples", "1", "--opt", "O0", "--only", "push-append"]));
  const splitGroup = splitRepsSummary.groups.find((group) => group.group === "push-append" && group.scale === 1);
  assert.equal(splitGroup.reps, 2);
  assert.equal(splitGroup.reference_reps, 40);
  assert.equal(splitGroup.reference_visits, 200_000);
  const splitRef = splitGroup.formulations.find((item) => item.variant === splitGroup.reference);
  const splitVar = splitGroup.formulations.find((item) => item.variant === "append-fold");
  assert.equal(splitRef.reps, 40);
  assert.equal(splitRef.visits, 200_000);
  assert.equal(splitVar.reps, undefined);
  assert.equal(splitVar.status, "ok");
  if (splitRepsSummary.instructions === "measured") {
    assert.ok(splitRef.instructions_per_visit > 0);
    assert.equal(splitRef.ratio, 1);
    const expectedRatio = splitVar.instructions_per_visit / splitRef.instructions_per_visit;
    assert.ok(Math.abs(splitVar.ratio - expectedRatio) / expectedRatio < 1e-3,
      `ratio ${splitVar.ratio} should match per-visit ratio ${expectedRatio}`);
  }

  // The summaries of real runs merge: the same quick summary three times gives ranges of one value.
  const merged = mergeSummaries([summary, summary, summary]);
  assert.equal(merged.rows.length, summary.groups.reduce((count, group) => count + group.formulations.length, 0));
  assert.deepEqual(merged.conditions, ["O3", "O0"]);
  for (const row of merged.rows) {
    assert.equal(row.time !== undefined, inConditionMatrix(row), `${row.group}/${row.variant}: merged time`);
    assert.ok(["基準", "同等", "差あり", "ノイズ以下"].includes(row.time?.verdict ?? "基準"), `${row.group}/${row.variant}: verdict`);
  }
  for (const entry of merged.distribution) assert.equal(entry.formulations, 176, `${entry.condition}/${entry.metric}: population`);
  const mergedFile = join(temporary, "merged.json");
  const mergeCli = spawnSync(process.execPath, [join(root, "benchmarks/run-styles.mjs"), "--merge", summaryFile, summaryFile, summaryFile, "--json", mergedFile], {
    cwd: root, encoding: "utf8", timeout: 60_000,
  });
  assert.equal(mergeCli.status, 0, mergeCli.stderr);
  assert.match(mergeCli.stdout, /\| ビルド条件と指標 \|/);
  assert.deepEqual(JSON.parse(readFileSync(mergedFile, "utf8")), JSON.parse(JSON.stringify(merged)));
} finally {
  rmSync(temporary, { recursive: true, force: true });
}
console.log("Paired style benchmarks: tables, arguments, classification, merge, quick runs, vector loops and a host without counters verified");
