// A23: `--overflow-report` end to end. The fixture's exports run with an input that wraps and one
// that does not; the values are checked against JavaScript's BigInt, natively (through a C host,
// whose standard error is the report) and on wasm32 (through `tsuzuri_overflow_hit` and the side
// table), at -O0 and -O3. A build without the report has the same values and reports nothing.
import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join, resolve, sep } from "node:path";

const compiler = resolve(process.argv[2] ?? "target/release/tsuzuri");
const clang = process.env.TSUZURI_CLANG ?? "clang";
const fixture = "tests/fixtures/overflow_report";
// The source path as the build spells it: the directory it received, then the file.
const path = `${fixture}${sep}Main.tz`;
const pattern = (text) => text.replace(/[.*+?^${}()|[\]\\]/g, "\\$&");
// A C host writes CRLF on Windows, where its standard streams are in text mode.
const lines = (text) => text.replaceAll("\r\n", "\n");
const temporary = mkdtempSync(join(tmpdir(), "tsuzuri-overflow-report-"));

const run = (program, args, env = process.env) => {
  const result = spawnSync(program, args, { encoding: "utf8", timeout: 240_000, env });
  if (result.error) throw result.error;
  assert.equal(result.status, 0, `${program} ${args.join(" ")}\n${result.stdout}\n${result.stderr}`);
  return result;
};

const i32 = (value) => BigInt.asIntN(32, value), u32 = (value) => BigInt.asUintN(32, value);
const i8 = (value) => BigInt.asIntN(8, value), i16 = (value) => BigInt.asIntN(16, value);
const i64 = (value) => BigInt.asIntN(64, value), i128 = (value) => BigInt.asIntN(128, value);
const tail = (n) => { let total = 0n; for (; n > 0n; n -= 1n) total = i32(total + 1000000000n); return total; };
// Each export with the input that wraps and the one that does not (appendix E.2), the start of
// its site's span (`line:column (type operation)`, as the side table has it) and the operator
// that the report line names.
const cases = [
  ["add32", [[2147483647n, 1n], [1n, 2n]], (a, b) => i32(a + b), "1:49 (i32 add)", "1:51"],
  ["sub32u", [[0n, 1n], [5n, 3n]], (a, b) => u32(a - b), "2:53 (i32u sub)", "2:55"],
  ["mul8", [[100n, 100n], [3n, 4n]], (a, b) => i8(a * b), "3:45 (i8 mul)", "3:47"],
  ["neg64", [[-9223372036854775808n], [5n]], (a) => i64(-a), "4:40 (i64 neg)", "4:40"],
  ["pow16", [[200n, 2n], [3n, 2n]], (a, b) => i16(a ** b), "5:49 (i16 pow)", "5:51"],
  ["wide64", [[4611686018427387904n], [1n]], (a) => i64(i128((a << 64n) + (a << 64n))), "6:36 (i128 add)", "6:47"],
  ["tail32", [[3n], [2n]], tail, "8:100 (i32 add)", "8:107"],
];
const expectedStdout = [
  ...cases.map(([, inputs, reference]) => inputs.map((input) => reference(...input)).join(" ")),
  `233 2147483647`,
].join("\n") + "\n";
const expectedReport = cases.map(([, , , site, operator]) => `warning: integer overflow wrapped at ${path}:${operator} ${site.slice(site.indexOf(" ") + 1)}\n`).join("");

let runs = 0;
for (const optimization of ["0", "3"]) {
  // Native: the C host prints the values; the report goes to its standard error.
  for (const report of [false, true]) {
    const ir = join(temporary, `native-${optimization}-${report}.ll`);
    const executable = join(temporary, `host-${optimization}-${report}${process.platform === "win32" ? ".exe" : ""}`);
    run(compiler, ["build", fixture, "--emit", "llvm", `-O${optimization}`, "-o", ir, ...(report ? ["--overflow-report"] : [])]);
    const text = readFileSync(ir, "utf8");
    assert.equal(text.includes("tsuzuri_overflow_hits"), report);
    run(clang, [`-O${optimization}`, "-Wno-override-module", `${fixture}/host.c`, ir, "-o", executable]);
    const result = run(executable, []);
    assert.equal(lines(result.stdout), expectedStdout, `native -O${optimization} report=${report}`);
    assert.equal(lines(result.stderr), report ? expectedReport : "", `native -O${optimization} report=${report}`);
    runs += 1;
  }
  // wasm32: the hits are read through the exports, and the side table names the sites.
  const plainPath = join(temporary, `plain-${optimization}.wasm`);
  const reportPath = join(temporary, `report-${optimization}.wasm`);
  run(compiler, ["build", fixture, "--target", "wasm32", `-O${optimization}`, "-o", plainPath]);
  run(compiler, ["build", fixture, "--target", "wasm32", `-O${optimization}`, "--overflow-report", "-o", reportPath]);
  const plain = new WebAssembly.Module(readFileSync(plainPath));
  const reported = new WebAssembly.Module(readFileSync(reportPath));
  assert.deepEqual(WebAssembly.Module.imports(reported), []);
  assert.deepEqual(WebAssembly.Module.imports(plain), []);
  const plainExports = new WebAssembly.Instance(plain, {}).exports;
  assert.equal(plainExports.tsuzuri_overflow_count, undefined);
  const table = JSON.parse(readFileSync(`${reportPath}.overflow.json`, "utf8"));
  assert.equal(table.version, 1);
  assert.equal(table.sites.length, 8);
  const at = (site) => table.sites.findIndex((entry) => `${entry.span.line}:${entry.span.column} (${entry.type} ${entry.operation})` === site);
  for (const [index, entry] of table.sites.entries()) {
    assert.equal(entry.id, index);
    assert.equal(entry.path, path);
    assert.match(entry.message, new RegExp(`^integer overflow wrapped at ${pattern(path)}:${entry.span.line}:\\d+ \\(${entry.type} ${entry.operation}\\)$`));
  }
  for (const [, , , site, operator] of cases) {
    const entry = table.sites[at(site)];
    assert.equal(entry.message, `integer overflow wrapped at ${path}:${operator} ${site.slice(site.indexOf(" ") + 1)}`);
  }
  const call = (exports, name, input) => {
    const argument = (value) => (["neg64", "wide64"].includes(name) ? value : Number(value));
    const value = exports[`tz_${name}`](...input.map(argument));
    return name === "sub32u" ? BigInt(value >>> 0) : BigInt(value);
  };
  const fresh = () => new WebAssembly.Instance(reported, {}).exports;
  const wrapping = fresh(), quiet = fresh();
  assert.equal(wrapping.tsuzuri_overflow_count(), 8);
  for (const [name, [wraps, stays], reference, site] of cases) {
    assert.equal(call(wrapping, name, wraps), reference(...wraps), `${name} -O${optimization}`);
    assert.equal(call(plainExports, name, wraps), reference(...wraps), `${name} -O${optimization}`);
    assert.equal(call(quiet, name, stays), reference(...stays), `${name} -O${optimization}`);
    assert.equal(call(plainExports, name, stays), reference(...stays), `${name} -O${optimization}`);
    assert.notEqual(at(site), -1, site);
  }
  assert.equal(wrapping.tz_masked(1000), 233);
  assert.equal(wrapping.tz_saturated(2147483647, 1), 2147483647);
  const hits = (exports) => Array.from({ length: 8 }, (_, index) => exports.tsuzuri_overflow_hit(index));
  const expectedHits = Array(8).fill(1);
  expectedHits[at("8:92 (i32 sub)")] = 0;
  assert.deepEqual(hits(wrapping), expectedHits, `-O${optimization}`);
  assert.deepEqual(hits(quiet), Array(8).fill(0), `-O${optimization}`);
  assert.equal(wrapping.tsuzuri_overflow_hit(8), 0);
  assert.equal(wrapping.tsuzuri_overflow_hit(-1), 0);
  runs += 1;
}

// PB57: the simplifier and loop fusion run with the report. The copy of a function keeps the site
// of the function (`scale`, `diff`). A pipeline of which two stages report is not fused, so the
// first reports come in the order of the stages (`shifted`: every product, then the sums), and
// one whose producer reports nothing is fused and reports the site of its consumer (`masked`).
{
  const project = join(temporary, "passes");
  mkdirSync(project);
  const source = [
    "def scale :: own i32 -> own i32 -> i32 = \\v k -> v * k",
    "def diff :: own i32 -> own i32 -> i32 = \\a b -> a - b",
    "def shifted_of :: ref [i32] -> i32 = \\xs ->",
    "    xs |> Array.map (\\v -> scale v 1000000) |> Array.fold (\\acc v -> acc + v) 2000000000",
    "def masked_of :: ref [i32] -> i32 = \\xs ->",
    "    xs |> Array.map (\\v -> v &&& 255) |> Array.fold (\\acc v -> acc * v) 700000",
    "export def shifted :: i32 -> i32 -> i32 = \\a b ->",
    "    let xs = [a, b]",
    "    shifted_of (ref xs)",
    "export def masked :: i32 -> i32 -> i32 = \\a b ->",
    "    let xs = [a, b]",
    "    masked_of (ref xs)",
    "export def twice :: i32 -> i32 -> i32 = \\a b -> diff a 2147483647 &&& diff b 1",
    "",
  ];
  writeFileSync(join(project, "Main.tz"), source.join("\n"));
  const host = join(project, "host.c");
  writeFileSync(host, [
    "#include <inttypes.h>",
    "#include <stdint.h>",
    "#include <stdio.h>",
    "int32_t tz_shifted(int32_t, int32_t), tz_masked(int32_t, int32_t), tz_twice(int32_t, int32_t);",
    "int main(void) {",
    "    int32_t a = tz_shifted(200, 3000), b = tz_masked(200, 300), c = tz_twice(-5, 7);",
    "    printf(\"%\" PRId32 \" %\" PRId32 \" %\" PRId32 \"\\n\", a, b, c);",
    "    a = tz_shifted(1, 2), b = tz_masked(2, 3), c = tz_twice(5, 7);",
    "    printf(\"%\" PRId32 \" %\" PRId32 \" %\" PRId32 \"\\n\", a, b, c);",
    "    return 0;",
    "}",
    "",
  ].join("\n"));
  const max = 2147483647n;
  const references = {
    shifted: (a, b) => i32(i32(2000000000n + i32(a * 1000000n)) + i32(b * 1000000n)),
    masked: (a, b) => i32(i32(700000n * (a & 255n)) * (b & 255n)),
    twice: (a, b) => i32(i32(a - max) & i32(b - 1n)),
  };
  const inputs = { shifted: [[200n, 3000n], [1n, 2n]], masked: [[200n, 300n], [2n, 3n]], twice: [[-5n, 7n], [5n, 7n]] };
  const names = Object.keys(references);
  const values = (which) => names.map((name) => references[name](...inputs[name][which])).join(" ");
  // The operator of the operation `text`, `at` characters into it, and what the report calls it.
  const site = (text, at, operation) => {
    const line = source.findIndex((entry) => entry.includes(text));
    return `integer overflow wrapped at ${project}${sep}Main.tz:${line + 1}:${source[line].indexOf(text) + at + 1} (i32 ${operation})`;
  };
  // In the order that the program wraps them for the first time without the passes.
  const wrapped = [site("v * k", 2, "mul"), site("acc + v", 4, "add"), site("acc * v", 4, "mul"), site("a - b", 2, "sub")];
  // PB58 / PB60: -O0 (unset/on/light) and the size level run the passes too; off keeps them disabled.
  const builds = [["0", undefined], ["0", "on"], ["0", "light"], ["0", "off"], ["1", "on"], ["3", "on"], ["3", "off"], ["s", "on"]];
  for (const [optimization, simplify] of builds) {
    const env = { ...process.env };
    if (simplify === undefined) delete env.TSUZURI_SIMPLIFY;
    else env.TSUZURI_SIMPLIFY = simplify;
    const tag = simplify ?? "default";
    for (const report of [false, true]) {
      const ir = join(project, `native-${optimization}-${tag}-${report}.ll`);
      const executable = join(project, `host-${optimization}-${tag}-${report}${process.platform === "win32" ? ".exe" : ""}`);
      run(compiler, ["build", project, "--emit", "llvm", `-O${optimization}`, "-o", ir, ...(report ? ["--overflow-report"] : [])], env);
      run(clang, [`-O${optimization}`, "-Wno-override-module", host, ir, "-o", executable]);
      const result = run(executable, []);
      const label = `passes native -O${optimization} simplify=${tag} report=${report}`;
      assert.equal(lines(result.stdout), `${values(0)}\n${values(1)}\n`, label);
      assert.equal(lines(result.stderr), report ? wrapped.map((message) => `warning: ${message}\n`).join("") : "", label);
      runs += 1;
    }
    const module = join(project, `report-${optimization}-${tag}.wasm`);
    run(compiler, ["build", project, "--target", "wasm32", `-O${optimization}`, "--overflow-report", "-o", module], env);
    const compiled = new WebAssembly.Module(readFileSync(module));
    const table = JSON.parse(readFileSync(`${module}.overflow.json`, "utf8"));
    const hits = (exports) => table.sites.filter((entry) => exports.tsuzuri_overflow_hit(entry.id) !== 0).map((entry) => entry.message).sort();
    for (const which of [0, 1]) {
      const exports = new WebAssembly.Instance(compiled, {}).exports;
      const label = `passes wasm32 -O${optimization} simplify=${tag} inputs=${which}`;
      for (const name of names) {
        assert.equal(BigInt(exports[`tz_${name}`](...inputs[name][which].map(Number))), references[name](...inputs[name][which]), `${label} ${name}`);
      }
      assert.deepEqual(hits(exports), which === 0 ? [...wrapped].sort() : [], label);
    }
    runs += 1;
  }
}

rmSync(temporary, { recursive: true, force: true });
console.log(`overflow report: native and wasm32 at -O0 and -O3, ${runs} runs, ${cases.length} wrapping exports, 8 sites`);
