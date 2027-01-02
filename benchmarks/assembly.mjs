// The comparison of two assembly listings that benchmarks/run-range-flags.mjs makes, and the search for packed
// instructions in the loops of a function that benchmarks/run-styles.mjs --check-simd makes.

// Each target's own comment syntax, which skips quoted strings: `;` and `//` on AArch64 (where `#` starts an immediate and
// `@` is an operand character), `#` on x86 (AT&T; `@` names relocations and symbol types) and in WebAssembly text.
const hashComment = /("(?:[^"\\]|\\.)*")|\s*#.*$/g;
const comments = { arm64: /("(?:[^"\\]|\\.)*")|\s*(?:;|\/\/).*$/g, x86_64: hashComment, wasm: hashComment };

// The lines of an assembly listing in order. Comments and blank lines are the only text that is ignored: operands,
// immediates, labels, directives and data all take part in the comparison.
export function assemblyLines(assembly, target) {
  const comment = comments[target];
  if (!comment) throw new Error(`unknown assembly target: ${target}`);
  return assembly.split(/\r?\n/).map((line) => line.replace(comment, "$1").trim()).filter(Boolean);
}

// The length of the shortest edit script (lines inserted plus lines deleted) from `a` to `b`: Myers' O(ND) algorithm, so
// the same lines in another order are a difference, and similar listings are cheap to compare.
export function difference(a, b) {
  let start = 0;
  while (start < a.length && start < b.length && a[start] === b[start]) ++start;
  let endA = a.length, endB = b.length;
  while (endA > start && endB > start && a[endA - 1] === b[endB - 1]) { --endA; --endB; }
  const n = endA - start, m = endB - start;
  if (n === 0 || m === 0) return n + m;
  const frontier = new Int32Array(2 * (n + m) + 3), middle = n + m + 1;
  for (let d = 0; d <= n + m; ++d) {
    for (let k = -d; k <= d; k += 2) {
      let x = k === -d || (k !== d && frontier[middle + k - 1] < frontier[middle + k + 1]) ? frontier[middle + k + 1] : frontier[middle + k - 1] + 1;
      let y = x - k;
      while (x < n && y < m && a[start + x] === b[start + y]) { ++x; ++y; }
      frontier[middle + k] = x;
      if (x >= n && y >= m) return d;
    }
  }
}

// What Clang writes for each target: the label of the function `name`, the labels that belong to a function (every
// other label starts the next symbol), and the instructions that compute on several lanes of a vector register.
// Loads, stores, moves and constants of a vector register are not counted, because scalar code copies records and
// clears memory with them. Neither are the packed sequences that Clang emits for scalar code: the population count
// of AArch64 (cnt.8b and uaddlv.8b), and on x86 the clearing of a register (pxor of a register with itself) and
// the sign and absolute value of a scalar float (xorps, andps and their kin).
const listings = {
  // Mach-O, as `--target=arm64-apple-macos` writes it: the lanes follow the mnemonic (`add.2d v0, v5, v0`), and
  // an instruction on one lane names only its width (`mov.d v0[1], x8`).
  arm64: {
    label: (name) => `_${name}`,
    local: /^L/,
    packed: (mnemonic) => {
      const [operation, lanes] = mnemonic.split(".");
      return /^(?:16b|8b|8h|4h|4s|2s|2d|1d)$/.test(lanes ?? "")
        && !/^(?:movi|mvni|mov|dup|ins|ld[1-4]r?|st[1-4])$/.test(operation)
        && !(lanes === "8b" && /^(?:cnt|uaddlv)$/.test(operation));
    },
  },
  // ELF in AT&T syntax, as `--target=x86_64-unknown-linux-gnu` writes it, with or without -mavx2.
  x86_64: {
    label: (name) => name,
    local: /^\.L/,
    packed: (mnemonic, operands) => /%[xyz]mm\d+/.test(operands)
      && (/^v?p[a-z]/.test(mnemonic) || /p[sd]$/.test(mnemonic))
      && !/^v?(?:mov|(?:and|andn|or|xor)p[sd]$)/.test(mnemonic)
      && !(/^v?pxor$/.test(mnemonic) && new Set(operands.split(/[\s,]+/)).size === 1),
  },
  // WebAssembly text, as `--target=wasm64 -msimd128` writes it. Its loops are blocks, not branches to a label.
  wasm: {
    label: (name) => name,
    packed: (mnemonic) => /^(?:i8x16|i16x8|i32x4|i64x2|f32x4|f64x2)\.(?!splat$|extract_lane|replace_lane)/.test(mnemonic)
      || /^v128\.(?:and|andnot|or|xor|not|bitselect|any_true)$/.test(mnemonic),
  },
};

// The lines of the function `name` in a listing that assemblyLines returned, without its label, or null when the
// listing has no such function (Clang inlined every call of it).
export function functionLines(lines, name, target) {
  const { label, local } = listings[target];
  const start = lines.findIndex((line) => line === `${label(name)}:` || line === `"${label(name)}":`);
  if (start < 0) return null;
  const rest = lines.slice(start + 1);
  const end = target === "wasm"
    ? rest.indexOf("end_function")
    : rest.findIndex((line) => line.endsWith(":") && !local.test(line));
  return end < 0 ? rest : rest.slice(0, end);
}

// The loops of a function as [first line, last line] pairs. On AArch64 and x86 a loop runs from a label to the last
// instruction after it that names the label; in WebAssembly text it is a `loop` block.
function loopRanges(body, target) {
  if (target === "wasm") {
    const open = [];
    const loops = [];
    body.forEach((line, index) => {
      const [mnemonic] = line.split(/\s+/);
      if (mnemonic === "loop") open.push(index);
      else if (mnemonic === "end_loop") loops.push([open.pop(), index]);
    });
    return loops;
  }
  const labels = new Map();
  const ends = new Map();
  body.forEach((line, index) => {
    if (line.endsWith(":")) labels.set(line.slice(0, -1), index);
    else if (!line.startsWith(".")) {
      for (const operand of line.split(/[\s,]+/).slice(1)) if (labels.has(operand)) ends.set(labels.get(operand), index);
    }
  });
  return [...ends];
}

// How many loops a function has, and how many of them compute on several lanes of a vector register. A loop that
// holds a vectorized loop is one of them too.
export function vectorLoops(body, target) {
  const { packed } = listings[target];
  const isPacked = (line) => {
    const [mnemonic, ...operands] = line.split(/\s+/);
    return !line.endsWith(":") && !line.startsWith(".") && packed(mnemonic, operands.join(" "));
  };
  const loops = loopRanges(body, target);
  return { loops: loops.length, vector_loops: loops.filter(([start, end]) => body.slice(start, end + 1).some(isPacked)).length };
}
