// Paired style benchmark definitions (PX08, PX09).
// Each group pairs an imperative reference formulation with functional formulations of the same computation.
// `measures` lists the Wave 7 tickets expected to improve a formulation; an empty list is a control or unassigned.
// `kernel` names the function of Main.tz that a mode calls, in the groups whose loops --check-simd searches for packed
// instructions (PX10): the array pipelines that the fusion law turns into one loop, next to the loop of the reference.

// A group of the function-style survey (PX09; _reports/fp-perf-100x-improvement-plan.md, appendix B.2). `size` holds
// `n` (elements at -O3) and `reps` (repetitions of the kernel), and where they apply `baselineReps` (repetitions for
// the reference alone when its instruction count at `reps` sits near the setup noise floor; PX11), `repsO3`
// (repetitions for all formulations at -O3 when -O3 optimizations bring the variants down to the reference's order
// while -O0 remains much slower; PX11), `visitsPerN` (elements visited per input element; default 1), `visitsPerRep`
// (elements visited per repetition, when that does not depend on `n`), `setup` (the mode that only builds the input;
// default 0) and `scaling` (the group also runs at twice `n`). A third element of a formulation is its `kernel`.
function survey(program, group, reference, variants, size) {
  const formulation = ([variant, mode, kernel]) => (kernel === undefined ? { variant, mode } : { variant, mode, kernel });
  return {
    program,
    group,
    reference: formulation(reference),
    formulations: variants.map((entry) => ({ ...formulation(entry), measures: [] })),
    ...size,
  };
}

export const GROUPS = Object.freeze([
  {
    program: "reduce",
    group: "reduce",
    reference: { variant: "imp-for", mode: 1, kernel: "imp_for" },
    formulations: [
      { variant: "imp-foreach", mode: 2, measures: [] },
      { variant: "fold", mode: 3, measures: [] },
      { variant: "rec", mode: 4, measures: ["PR69"] },
      { variant: "let-rec", mode: 5, measures: ["PR69"] },
      { variant: "user-fold-rec", mode: 6, measures: ["PR69"] },
      { variant: "user-fold-loop", mode: 7, measures: [] },
      { variant: "pipeline-fold", mode: 8, measures: [], kernel: "fp_pipeline" },
      { variant: "pipeline-sum", mode: 9, measures: ["PR71"], kernel: "fp_pipeline_sum" },
      { variant: "let-callbacks", mode: 10, measures: ["PR70"], kernel: "fp_let_cb" },
      { variant: "compose", mode: 11, measures: ["PR70"], kernel: "fp_compose" },
      { variant: "iter-slice-fold", mode: 12, measures: [] },
      { variant: "range-fold", mode: 13, measures: [] },
      { variant: "iter-chain", mode: 14, measures: ["PR71"], kernel: "fp_iter_chain" },
      { variant: "iter-slice-chain", mode: 15, measures: ["PR71"], kernel: "fp_iter_slice_chain" },
    ],
  },
  {
    program: "arrays",
    group: "dot",
    reference: { variant: "imp-dot", mode: 1, kernel: "imp_dot" },
    formulations: [
      { variant: "fold2", mode: 2, measures: [], kernel: "fp_dot_fold2" },
      { variant: "map2-sum", mode: 3, measures: ["PR71"], kernel: "fp_dot_map2_sum" },
      { variant: "zip-fold", mode: 4, measures: ["PR71"], kernel: "fp_dot_zip" },
      { variant: "let-rec", mode: 5, measures: [] },
    ],
  },
  {
    program: "arrays",
    group: "build",
    reference: { variant: "imp-build", mode: 10, kernel: "imp_build" },
    formulations: [
      { variant: "mapi", mode: 11, measures: [], kernel: "fp_build_mapi" },
      { variant: "init", mode: 12, measures: [], kernel: "fp_build_init" },
      { variant: "map-mapi", mode: 13, measures: ["PR71"], kernel: "fp_build_map_map" },
    ],
  },
  {
    program: "arrays",
    group: "filter-build",
    reference: { variant: "imp-filter", mode: 20 },
    formulations: [
      { variant: "filter-map", mode: 21, measures: ["PR71"] },
      { variant: "choose", mode: 22, measures: [] },
    ],
  },
  {
    program: "arrays",
    group: "scan",
    reference: { variant: "imp-scan", mode: 30 },
    formulations: [{ variant: "scan", mode: 31, measures: ["PR71"] }],
  },
  {
    program: "arrays",
    group: "count",
    reference: { variant: "imp-count", mode: 40, kernel: "imp_count" },
    formulations: [{ variant: "map-count", mode: 41, measures: ["PR71"], kernel: "fp_count" }],
  },
  {
    program: "arrays",
    group: "max",
    reference: { variant: "imp-max", mode: 50, kernel: "imp_max" },
    formulations: [
      { variant: "map-max", mode: 51, measures: ["PR71"], kernel: "fp_max" },
      { variant: "map-fold-max", mode: 52, measures: [], kernel: "fp_max_fold" },
    ],
  },
  {
    program: "option",
    group: "option-chain",
    reference: { variant: "imp-opt", mode: 1 },
    formulations: [
      { variant: "maybe-match", mode: 2, measures: ["PR67"] },
      { variant: "maybe-bind", mode: 3, measures: ["PR67", "PR70"] },
      { variant: "maybe-ce", mode: 4, measures: ["PR67", "PR70"] },
      { variant: "user-bind", mode: 5, measures: ["PR67", "PR70"] },
      { variant: "user-map-bind", mode: 6, measures: ["PR67", "PR70"] },
    ],
  },
  {
    program: "option",
    group: "closures",
    reference: { variant: "imp-affine", mode: 10 },
    formulations: [
      { variant: "capture", mode: 11, measures: [] },
      { variant: "partial", mode: 12, measures: [] },
      { variant: "returned", mode: 13, measures: [] },
      { variant: "passed", mode: 14, measures: [] },
      { variant: "record-fn", mode: 15, measures: [] },
      { variant: "compose", mode: 16, measures: ["PR70"] },
    ],
  },
  {
    program: "state",
    group: "stats",
    reference: { variant: "imp-stats", mode: 1 },
    formulations: [
      { variant: "record-literal", mode: 2, measures: [] },
      { variant: "record-with", mode: 3, measures: [] },
      { variant: "tuple", mode: 4, measures: [] },
    ],
  },
  {
    program: "state",
    group: "wide",
    reference: { variant: "imp-wide", mode: 10 },
    formulations: [
      { variant: "record-literal", mode: 11, measures: [] },
      { variant: "let-rec", mode: 12, measures: [] },
    ],
  },
  {
    program: "state",
    group: "sum-recursion",
    reference: { variant: "imp-sum", mode: 20 },
    formulations: [
      { variant: "nontail", mode: 21, measures: [] },
      { variant: "divide-conquer", mode: 22, measures: [] },
    ],
  },
  {
    program: "state",
    group: "machine",
    reference: { variant: "imp-machine", mode: 30 },
    formulations: [{ variant: "mutual-tail", mode: 31, measures: [] }],
  },
  {
    program: "state",
    group: "dispatch",
    reference: { variant: "imp-dispatch", mode: 40 },
    formulations: [{ variant: "rec", mode: 41, measures: ["PR69"] }],
  },
  {
    program: "collections",
    group: "list-reduce",
    reference: { variant: "imp-list", mode: 1 },
    formulations: [
      { variant: "fold", mode: 2, measures: [] },
      { variant: "pipeline", mode: 3, measures: ["PR71"] },
    ],
  },
  {
    program: "collections",
    group: "bsearch",
    reference: { variant: "imp-probe", mode: 10 },
    formulations: [{ variant: "rec", mode: 11, measures: [] }],
  },
  {
    program: "collections",
    group: "class-generic",
    reference: { variant: "imp-area", mode: 20 },
    formulations: [{ variant: "class-foldr", mode: 21, measures: [] }],
  },
  {
    program: "collections",
    group: "grid",
    reference: { variant: "imp-grid", mode: 30 },
    formulations: [{ variant: "mapir-mapi-sum", mode: 31, measures: ["PR71"] }],
  },
  {
    program: "builders",
    group: "state-builder",
    reference: { variant: "imp-state", mode: 1 },
    formulations: [
      { variant: "direct", mode: 2, measures: [] },
      { variant: "state-ce", mode: 3, measures: ["PR70"] },
    ],
  },
  {
    program: "builders",
    group: "option-builder",
    reference: { variant: "imp-opt", mode: 12 },
    formulations: [
      { variant: "std-ce", mode: 10, measures: ["PR67", "PR70"] },
      { variant: "user-ce", mode: 11, measures: ["PR70"] },
    ],
  },
  {
    program: "builders",
    group: "seq",
    reference: { variant: "imp-sum", mode: 20 },
    formulations: [{ variant: "seq-map-filter", mode: 21, measures: ["PR71"] }],
  },
  {
    program: "list-map",
    group: "list-map",
    reference: { variant: "imp-for", mode: 1 },
    formulations: [
      { variant: "map-fold", mode: 2, measures: ["PR71"] },
      { variant: "mapi-fold", mode: 3, measures: ["PR71"] },
      { variant: "fold", mode: 4, measures: [] },
    ],
  },
  {
    program: "list-scaling",
    group: "list-scaling",
    reference: { variant: "imp-for", mode: 1 },
    formulations: [
      { variant: "pattern", mode: 2, measures: ["PR68"], maxN: 32_000 },
      { variant: "tail", mode: 3, measures: [] },
      { variant: "ref-pattern", mode: 4, measures: ["PR69"] },
      { variant: "fold", mode: 5, measures: [] },
    ],
  },
  {
    program: "budget",
    group: "budget-first",
    reference: { variant: "imp", mode: 1 },
    formulations: [{ variant: "first", mode: 2, measures: [] }],
  },
  {
    program: "budget",
    group: "budget-last",
    reference: { variant: "imp", mode: 3 },
    formulations: [{ variant: "last", mode: 4, measures: ["PR73"] }],
  },
  {
    program: "budget",
    group: "budget-deep",
    reference: { variant: "imp", mode: 3 },
    formulations: [{ variant: "last", mode: 4, measures: ["PR73"] }],
  },
  survey("hof", "hof", ["imp", 1],
    [["partial2", 2], ["compose5", 3], ["flip", 4], ["twice", 5], ["levels", 6], ["record-passed", 8], ["user-combinators", 9]],
    { n: 1_000_000, reps: 10 }),
  survey("hof", "hof-cps", ["imp", 1], [["cps", 10]], { n: 100_000, reps: 10 }),
  // Both sides copy the list on every repetition, because the recursive formulations consume an owned list.
  survey("lists", "lists-owned", ["imp-copy", 13], [["map-rec", 2], ["map-acc-rev", 3], ["sum-rec", 4]],
    { n: 1_000_000, reps: 5 }),
  survey("lists", "lists", ["imp", 1],
    [["fold-back", 5], ["map-filter-sum", 6], ["choose-sum", 7], ["zip", 8], ["rev-fold", 9], ["indexed", 10], ["to-array", 11], ["item", 12]],
    { n: 1_000_000, reps: 5 }),
  // The survey calls this group `count`; that name is the group of `arrays` above.
  survey("maps", "key-count", ["imp-hash", 1], [["map-change", 2], ["map-get-insert", 3], ["hash-fold", 4], ["count-by", 5]],
    { n: 1_000_000, reps: 2 }),
  survey("maps", "histogram", ["imp-write", 10], [["update-at", 11]], { n: 100_000, reps: 2 }),
  survey("maps", "distinct", ["imp-hashset", 20], [["set-fold", 21], ["distinct", 22], ["sort-runs", 23]],
    { n: 1_000_000, reps: 2 }),
  survey("strings", "split", ["imp-scan", 1], [["split", 2], ["split-ranges", 3]], { n: 200_000, reps: 5 }),
  survey("strings", "upper", ["imp-scan", 10], [["chars-count", 11], ["chars-filter", 12], ["iter-chars", 13]],
    { n: 200_000, reps: 5 }),
  // At 200,000 elements the output of `format` passes 1 MiB, where macOS copies the whole string at every growth (GA28).
  survey("strings", "concat", ["imp-append", 20], [["fold-concat", 21], ["concat", 22]], { n: 100_000, reps: 5 }),
  survey("strings", "format", ["imp-append", 30], [["format-join", 31]], { n: 100_000, reps: 5 }),
  survey("strings", "format-fold", ["imp-append", 30], [["format-fold", 32]], { n: 20_000, reps: 2, scaling: true }),
  survey("tree", "bst-sum", ["imp-arena", 1], [["insert-sum", 2]], { n: 200_000, reps: 2 }),
  survey("tree", "bst-map", ["imp-arena", 11], [["insert-map-sum", 3]], { n: 200_000, reps: 2 }),
  survey("tree", "bst-height", ["imp-arena", 12], [["insert-height", 4]], { n: 200_000, reps: 2 }),
  survey("lazy", "range", ["imp", 1], [["iter-range", 2], ["iter-unfold", 3], ["seq-unfold", 4], ["iter-step", 5]],
    { n: 1_000_000, reps: 10 }),
  survey("lazy", "take", ["imp", 10], [["iter-enum-take", 11], ["iter-zip", 12], ["array-take", 13]],
    { n: 1_000_000, reps: 10, visitsPerN: 0.5 }),
  survey("lazy", "find", ["imp", 20], [["map-find", 21], ["iter-any", 22], ["map-exists", 23]],
    { n: 1_000_000, reps: 10, visitsPerN: 0.5 }),
  survey("records", "move", ["imp", 1], [["with", 2], ["two-maps", 3], ["owned", 4]], { n: 1_000_000, reps: 5 }),
  survey("records", "weighted", ["imp", 10], [["filter-map-sum", 11], ["tuples", 12], ["sum-by", 13]],
    { n: 1_000_000, reps: 5 }),
  survey("records", "partition", ["imp", 20], [["partition", 21]], { n: 1_000_000, reps: 5 }),
  survey("records", "pairwise", ["imp", 30], [["pairwise", 31], ["windowed", 32]], { n: 1_000_000, reps: 5 }),
  survey("records", "flat", ["imp", 40], [["collect", 41]], { n: 1_000_000, reps: 5 }),
  survey("records", "sort", ["imp-sort-mut", 50], [["sort-by", 51], ["sort-with", 52]], { n: 200_000, reps: 2 }),
  survey("records", "rev-append", ["imp", 60], [["rev-append", 61]], { n: 1_000_000, reps: 5, visitsPerN: 2 }),
  survey("multi", "stats3", ["imp-one-pass", 1], [["three-passes", 2], ["three-folds", 3]], { n: 1_000_000, reps: 10 }),
  survey("multi", "fsum", ["imp", 10], [["map-sum", 11], ["fold", 12]], { n: 1_000_000, reps: 10 }),
  survey("multi", "fdot", ["imp", 15], [["map2-sum", 16]], { n: 1_000_000, reps: 10 }),
  survey("multi", "result", ["imp", 20], [["bind", 21], ["ce", 22], ["array", 23]], { n: 1_000_000, reps: 10 }),
  survey("multi", "push", ["imp-vec-push", 30], [["push-owned", 31], ["cons-rev", 33]], { n: 1_000_000, reps: 5 }),
  survey("multi", "push-append", ["imp-vec-push", 30], [["append-fold", 32]], { n: 20_000, reps: 2, baselineReps: 40, repsO3: 40, scaling: true }),
  survey("multi", "qsort", ["imp-in-place", 40], [["filter-append", 41]], { n: 200_000, reps: 2 }),
  survey("fn2", "callback", ["imp", 1],
    [["own-callback", 2], ["read-callback", 3], ["read-nocapture", 4], ["param-direct", 5], ["param-wrapped", 6], ["chosen", 7], ["strategy", 8]],
    { n: 1_000_000, reps: 10 }),
  survey("fn2", "table", ["imp", 10], [["fold-capture", 11], ["own-capture", 12], ["read-capture", 13], ["let-capture", 14]],
    { n: 100_000, reps: 10, setup: 9 }),
  survey("fn2", "state", ["imp-ref-mut", 20], [["fold", 21], ["loop", 22], ["rec", 23]], { n: 1_000_000, reps: 5 }),
  // Neither side calls a function that is not inlined: the lambda and the loop update the field themselves.
  survey("fn2", "state-inline", ["imp-inline", 25], [["fold-with", 24]], { n: 1_000_000, reps: 5 }),
  survey("fn2", "state-result", ["imp-ref-mut", 30], [["result-rec", 31], ["result-fold", 32], ["maybe-rec", 33]],
    { n: 1_000_000, reps: 5 }),
  // The reference is the recursive insert whose every arm rebuilds the node, so that the cell is reused.
  survey("fn2", "reuse", ["direct", 40], [["guard", 41], ["helper", 42]], { n: 200_000, reps: 2 }),
  survey("fn2", "pipe", ["imp", 50], [["direct-tail", 51], ["pipe-tail", 52]], { n: 1_000_000, reps: 10 }),
  survey("fuse", "fuse-table", ["imp", 1], [["map-fold-table", 2]], { n: 1_000_000, reps: 10 }),
  survey("fuse", "fuse-for", ["imp", 10, "imp_total"],
    [["for-call", 11, "fp_for_call"], ["acc-first", 12, "fp_acc_first"], ["let-first", 13, "fp_let_first"]],
    { n: 1_000_000, reps: 10 }),
  survey("fuse", "fuse-len", ["imp", 20, "imp_count"],
    [["filter-len", 21, "fp_filter_len"], ["count", 22, "fp_count"], ["iter-count", 23, "fp_iter_count"]],
    { n: 1_000_000, reps: 10 }),
  survey("fuse", "fuse-array", ["imp-vec-push", 30], [["map-filter", 31], ["filter-map", 32]], { n: 1_000_000, reps: 5 }),
  survey("fuse", "fuse-three", ["imp", 35, "imp_three"], [["three-maps", 36, "fp_three"]], { n: 1_000_000, reps: 5 }),
  survey("fuse", "fuse-init", ["imp", 40, "imp_init"], [["init-sum", 41, "fp_init"], ["new-sum", 42, "fp_new"]],
    { n: 1_000_000, reps: 10 }),
  // A repetition reads the first 5 to 8 elements (6.5 on average), or one element, whatever the length.
  survey("fuse", "fuse-prefix", ["imp", 50], [["map-take", 51], ["take-map", 52], ["iter-take", 53]],
    { n: 10_000, reps: 100_000, visitsPerRep: 6.5, scaling: true }),
  survey("fuse", "fuse-pick", ["imp", 55], [["map-index", 56]], { n: 10_000, reps: 100_000, baselineReps: 1_500_000, repsO3: 1_500_000, visitsPerRep: 1, scaling: true }),
  survey("fuse", "fuse-build", ["imp", 60, "imp_build"], [["iter-to-array", 61, "fp_iter_to_array"], ["map", 62, "fp_map_build"]],
    { n: 1_000_000, reps: 5 }),
  survey("fuse_ps26", "fuse-trap-exists", ["imp", 1], [["map-exists", 2]], { n: 100_000, reps: 10 }),
  survey("fuse_ps26", "fuse-list-take", ["imp", 10], [["map-take", 11]], { n: 10_000, reps: 100_000, visitsPerRep: 6.5 }),
]);

// list-scaling (how the cost grows with the length) and budget-* (the specialisation budget) each answer one question
// with the -O3 and -O0 instruction counts. The build profiles and the time mode leave them out, like the survey: its
// 174 formulations are the functional formulations of the other 70 groups.
export function inConditionMatrix(spec) {
  return spec.program !== "list-scaling" && spec.program !== "budget";
}

// Run sizes for one group at `opt` ("O3" or "O0") and `quick` (boolean). Returns an array of `{ n, reps, visits }`,
// or an empty array when the group is skipped in quick mode. A survey group runs a quarter of its elements at -O0,
// where the kernels are several times slower, and a `scaling` group runs at `n` and at twice `n`.
export function groupSizes(spec, opt, quick) {
  const { group } = spec;
  if (spec.n !== undefined) {
    const n = quick ? 1_000 : opt === "O0" ? spec.n / 4 : spec.n;
    const reps = quick ? 2 : spec.reps;
    return (spec.scaling ? [n, n * 2] : [n]).map((length) => (
      { n: length, reps, visits: Math.round(reps * (spec.visitsPerRep ?? length * (spec.visitsPerN ?? 1))) }
    ));
  }
  if (group === "list-scaling") {
    const lengths = quick ? [100, 200, 400] : [8_000, 16_000, 32_000, 1_000_000];
    return lengths.map((n) => ({ n, reps: null, visits: n }));
  }
  if (group === "budget-first" || group === "budget-last") {
    if (quick) return [{ n: 1_000, reps: 2, visits: 2_000 }];
    return [{ n: 100_000, reps: 100, visits: 10_000_000 }];
  }
  if (group === "budget-deep") {
    if (quick) return [];
    return [{ n: 1_000_000, reps: 1, visits: 1_000_000 }];
  }
  const n = quick ? 1_000 : 1_000_000;
  const reps = quick ? 2 : opt === "O3" ? 20 : 5;
  const visits = group === "bsearch" ? 200_000 * reps : n * reps;
  return [{ n, reps, visits }];
}

export function budgetKernels(quick) {
  return quick ? 40 : 1_100;
}

// The source of the generated program `budget`: `kernels` functions that each pass a lambda of their own to one
// recursive higher-order fold, so that each asks for a callback specialisation of its own.
export function budgetSource(kernels) {
  const lines = [
    "// Paired styles (PX08), generated by benchmarks/styles/cases.mjs: more callback specialisations than the budget.",
    `// Usage: budget MODE N REPS (MODE 0 only builds the input; 1 and 2 use the first kernel, 3 and 4 the last of ${kernels}).`,
    "",
    "def mix :: own i64 -> i64 = \\i -> (i ^ (Bits.ushr i 7)) * 6364136223846793005 + 1442695040888963407",
    "",
    "def imp :: own i64 -> ref [i64] -> i64 = \\c xs ->",
    "    let mut total = 0",
    "    for v in xs do",
    "        if (v & 1) == 0 then total = total + v * 3 + c",
    "    total",
    "",
    "def rec my_fold :: own ('s -> i64 -> 's) -> own 's -> own i64 -> ref [i64] -> 's = \\f acc i xs ->",
    "    if i >= xs.length then acc else my_fold f (f acc xs[i]) (i + 1) xs",
    "",
  ];
  for (let k = 0; k < kernels; ++k) {
    lines.push(
      `def k${k} :: ref [i64] -> i64 = \\xs ->`,
      `    my_fold (\\acc v -> if (v & 1) == 0 then acc + v * 3 + ${k} else acc) 0 0 xs`,
      "",
    );
  }
  lines.push("def touch :: ref [i64] -> i64 = \\xs ->", "    let mut total = 0");
  for (let k = 0; k < kernels; ++k) lines.push(`    total = total + k${k} xs`);
  lines.push(
    "    total",
    "",
    "def run :: own i64 -> ref [i64] -> i64 = \\mode xs ->",
    "    match mode with",
    "    | 0 -> 0",
    "    | 1 -> imp 0 xs",
    "    | 2 -> k0 xs",
    `    | 3 -> imp ${kernels - 1} xs`,
    `    | 4 -> k${kernels - 1} xs`,
    "    | _ -> -1",
    "",
    "def main :: unit -> i32 = \\() ->",
    "    let args_res = Env.args ()",
    "    match args_res with",
    "    | Result.Error _ -> 2",
    "    | Result.Ok args ->",
    "        let m: Maybe<i64> = Parse.parse (ref args[0])",
    "        let n: Maybe<i64> = Parse.parse (ref args[1])",
    "        let r: Maybe<i64> = Parse.parse (ref args[2])",
    "        let mode = Maybe.get m",
    "        let count = Maybe.get n",
    "        let reps = Maybe.get r",
    "        let xs = new [i64](count, \\i -> mix i)",
    "        let one = new [i64](1, \\i -> mix i)",
    "        let mut total = touch (ref one)",
    "        for _ in 0 ..< reps do total = total + run mode (ref xs)",
    "        IO.puts total",
    "        0",
  );
  return `${lines.join("\n")}\n`;
}
