import assert from "node:assert/strict";
import { chmodSync, copyFileSync, existsSync, linkSync, mkdirSync, mkdtempSync, readFileSync, readdirSync, rmSync, statSync, symlinkSync, utimesSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import { spawn, spawnSync } from "node:child_process";
import { createHash } from "node:crypto";

const compiler = resolve(process.argv[2] ?? "target/release/tsuzuri");
const directory = mkdtempSync(join(tmpdir(), "tsuzuri-cache-e2e-"));
const cache = join(directory, "cache");
const project = join(directory, "project");
mkdirSync(project);
const source = join(project, "Main.tz");
const env = { ...process.env, TSUZURI_CACHE_DIR: cache };
const entries = () => readdirSync(cache).filter(name => /^[0-9a-f]{64}$/.test(name));
function cli(args, success = true, overrides = {}) {
  const result = spawnSync(compiler, args, { encoding: "utf8", timeout: 180000, env: { ...env, ...overrides }, maxBuffer: 4 * 1024 * 1024 });
  assert.ifError(result.error);
  if (success) assert.equal(result.status, 0, `${args.join(" ")}\n${result.stdout}\n${result.stderr}`);
  return result;
}
function concurrent(args) {
  return new Promise((resolveChild, reject) => {
    const child = spawn(compiler, args, { env, stdio: ["ignore", "pipe", "pipe"] });
    let stderr = "";
    child.stderr.on("data", chunk => { stderr += chunk; });
    child.on("error", reject);
    child.on("exit", code => code === 0 ? resolveChild() : reject(new Error(stderr)));
  });
}
try {
  writeFileSync(source, "export def answer :: i64\nfn answer = 42\n42\n");
  const first = join(directory, "first.ll");
  const second = join(directory, "second.ll");
  cli(["build", source, "--emit", "llvm", "-o", first]);
  assert.equal(entries().length, 1);
  const key = entries()[0];
  const metadataPath = join(cache, key, "metadata.json");
  const meta = JSON.parse(readFileSync(metadataPath));
  meta.last_used_unix_ms = 0;
  writeFileSync(metadataPath, JSON.stringify(meta));
  cli(["build", source, "--emit", "llvm", "-o", second]);
  assert.deepEqual(readFileSync(first), readFileSync(second));
  assert.equal(entries().length, 1);
  assert.ok(JSON.parse(readFileSync(metadataPath)).last_used_unix_ms > 0);
  const digest = createHash("sha256").update(readFileSync(first)).digest("hex");
  assert.equal(JSON.parse(readFileSync(metadataPath)).files.artifact.sha256, digest);
  writeFileSync(join(cache, key, "artifact"), "corrupt");
  cli(["build", source, "--emit", "llvm", "-o", second]);
  assert.deepEqual(readFileSync(first), readFileSync(second));
  assert.equal(createHash("sha256").update(readFileSync(join(cache, key, "artifact"))).digest("hex"), digest);
  rmSync(metadataPath);
  cli(["build", source, "--emit", "llvm", "-o", second]);
  assert.ok(JSON.parse(readFileSync(metadataPath)).files.artifact);
  const noCacheRoot = join(directory, "no-cache");
  cli(["build", source, "--emit", "llvm", "--no-cache", "-o", second], true, { TSUZURI_CACHE_DIR: noCacheRoot });
  assert.throws(() => statSync(noCacheRoot), /ENOENT/);
  const beforeNoCache = readFileSync(metadataPath);
  cli(["build", source, "--emit", "llvm", "--no-cache", "-o", second]);
  assert.deepEqual(readFileSync(metadataPath), beforeNoCache);
  cli(["build", source, "--emit", "llvm", "-O0", "-o", second]);
  assert.equal(entries().length, 2);
  writeFileSync(source, "export def answer :: i64\nfn answer = 43\n43\n");
  cli(["build", source, "--emit", "llvm", "-o", second]);
  assert.equal(entries().length, 3);
  const alias = join(directory, "alias.ll");
  linkSync(source, alias);
  assert.equal(JSON.parse(cli(["build", source, "--emit", "llvm", "-o", alias, "--json"], false).stderr).code, "E2003");
  assert.equal(JSON.parse(cli(["check", source, "--no-cache", "--json"], false).stderr).code, "E2000");
  assert.equal(cli(["run", source]).stdout, "43\n");
  assert.equal(cli(["run", source]).stdout, "43\n");
  const executable = join(directory, process.platform === "win32" ? "program.exe" : "program");
  cli(["build", source, "-o", executable]);
  rmSync(executable);
  cli(["build", source, "-o", executable]);
  const executed = spawnSync(executable, [], { encoding: "utf8" });
  assert.equal(executed.status, 0, executed.stderr);
  assert.equal(executed.stdout, "43\n");
  if (process.platform !== "win32") assert.ok(statSync(executable).mode & 0o100);
  const wasm = join(directory, "answer.wasm");
  cli(["build", source, "--target", "wasm32", "--trap-info", "-o", wasm]);
  const oldWasm = readFileSync(wasm);
  const oldTable = readFileSync(`${wasm}.trap.json`);
  rmSync(wasm); rmSync(`${wasm}.trap.json`);
  cli(["build", source, "--target", "wasm32", "--trap-info", "-o", wasm]);
  assert.deepEqual(readFileSync(wasm), oldWasm);
  assert.deepEqual(readFileSync(`${wasm}.trap.json`), oldTable);
  assert.equal((await WebAssembly.instantiate(oldWasm)).instance.exports.tz_answer(), 43n);
  writeFileSync(source, "export def answer :: i64\nfn answer = 44\n44\n");
  await Promise.all(Array.from({ length: 6 }, (_, index) => concurrent(["build", source, "--emit", "llvm", "-o", join(directory, `race-${index}.ll`)])));
  for (let index = 1; index < 6; index++) assert.deepEqual(readFileSync(join(directory, "race-0.ll")), readFileSync(join(directory, `race-${index}.ll`)));
  if (process.platform !== "win32") {
    const realClang = spawnSync("which", [process.env.TSUZURI_CLANG ?? "clang"], { encoding: "utf8" }).stdout.trim();
    const log = join(directory, "tools.log");
    const version = join(directory, "version");
    writeFileSync(version, "v1");
    const wrapper = join(directory, "clang-wrapper.mjs");
    writeFileSync(wrapper, `#!${process.execPath}\nimport { appendFileSync, readFileSync } from "node:fs";\nimport { spawnSync } from "node:child_process";\nconst args = process.argv.slice(2);\nif (args.includes("--version")) { console.log("test clang " + readFileSync(${JSON.stringify(version)}, "utf8")); } else { appendFileSync(${JSON.stringify(log)}, "compile\\n"); const result = spawnSync(${JSON.stringify(realClang)}, args, { stdio: "inherit" }); process.exitCode = result.status ?? 1; }\n`);
    chmodSync(wrapper, 0o755);
    const toolEnv = { TSUZURI_CLANG: wrapper };
    const object = join(directory, "tool.o");
    cli(["build", source, "--emit", "object", "-o", object], true, toolEnv);
    const firstLog = readFileSync(log, "utf8");
    cli(["build", source, "--emit", "object", "-o", object], true, toolEnv);
    assert.equal(readFileSync(log, "utf8"), firstLog);
    writeFileSync(version, "v2");
    cli(["build", source, "--emit", "object", "-o", object], true, toolEnv);
    assert.notEqual(readFileSync(log, "utf8"), firstLog);
    const protectedDirectory = join(directory, "cache-link");
    symlinkSync(cache, protectedDirectory);
    const warning = cli(["build", source, "--emit", "llvm", "-o", second], true, { TSUZURI_CACHE_DIR: protectedDirectory });
    assert.match(warning.stderr, /cache disabled/);

    // PB51 Phase 2: empty TSUZURI_CACHE_DIR (without --no-cache) does not spawn `clang --version`,
    // still emits `build cache disabled: no cache directory is configured`, and produces byte-identical output.
    const p2Log = join(directory, "pb51-p2-clang.log");
    writeFileSync(p2Log, "");
    const p2Wrap = join(directory, "pb51-p2-clang.mjs");
    writeFileSync(p2Wrap, `#!${process.execPath}\nimport { appendFileSync } from "node:fs";\nimport { spawnSync } from "node:child_process";\nconst args = process.argv.slice(2);\nif (args.includes("--version")) { appendFileSync(${JSON.stringify(p2Log)}, "version\\n"); console.log("pb51-p2 clang 1"); } else { appendFileSync(${JSON.stringify(p2Log)}, "compile\\n"); const r = spawnSync(${JSON.stringify(realClang)}, args, { stdio: "inherit" }); process.exitCode = r.status ?? 1; }\n`);
    chmodSync(p2Wrap, 0o755);
    const p2OutEmpty = join(directory, "pb51-p2-empty");
    const p2OutCached = join(directory, "pb51-p2-cached");
    const p2Cache = join(directory, "pb51-p2-cache");
    const p2EmptyRes = cli(["build", source, "-O1", "-o", p2OutEmpty], true, { TSUZURI_CACHE_DIR: "", TSUZURI_CLANG: p2Wrap });
    assert.match(p2EmptyRes.stderr, /build cache disabled: no cache directory is configured/);
    const p2Lines = readFileSync(p2Log, "utf8").trim().split("\n").filter(Boolean);
    assert.equal(p2Lines.filter(line => line === "version").length, 0, `PB51 Phase 2: empty TSUZURI_CACHE_DIR must not run clang --version, got: ${p2Lines.join(",")}`);
    cli(["build", source, "-O1", "-o", p2OutCached], true, { TSUZURI_CACHE_DIR: p2Cache, TSUZURI_CLANG: p2Wrap });
    assert.deepEqual(readFileSync(p2OutEmpty), readFileSync(p2OutCached), "PB51 Phase 2: output with empty TSUZURI_CACHE_DIR must match cached build byte-for-byte");
  }
  const unrelated = join(directory, "unrelated");
  mkdirSync(unrelated); writeFileSync(join(unrelated, "keep"), "preserved");
  assert.match(cli(["build", source, "--emit", "llvm", "-o", second], true, { TSUZURI_CACHE_DIR: unrelated }).stderr, /cache disabled/);
  assert.equal(readFileSync(join(unrelated, "keep"), "utf8"), "preserved");
  const dependency = join(directory, "dep");
  mkdirSync(dependency);
  writeFileSync(join(dependency, "Tsuzuri.toml"), '[package]\nname = "dependency"\nversion = "1"\n');
  writeFileSync(join(dependency, "Value.tz"), 'def value :: i64\nfn value = 50\n');
  writeFileSync(join(project, "Tsuzuri.toml"), '[package]\nname = "app"\nversion = "1"\n[dependencies]\ndependency = { path = "../dep" }\n');
  writeFileSync(source, "Dependency::Value.value()\n");
  assert.equal(cli(["run", source]).stdout, "50\n");
  const beforeDependency = entries().length;
  writeFileSync(join(dependency, "Value.tz"), 'def value :: i64\nfn value = 51\n');
  assert.equal(cli(["run", source]).stdout, "51\n");
  assert.ok(entries().length > beforeDependency);
  const manifestAlias = join(directory, "manifest-alias.ll");
  linkSync(join(dependency, "Tsuzuri.toml"), manifestAlias);
  assert.equal(JSON.parse(cli(["build", source, "--emit", "llvm", "-o", manifestAlias, "--json"], false).stderr).code, "E2003");
  if (process.platform === "darwin") {
    const debug = join(directory, "debug-program");
    cli(["build", source, "-g", "-o", debug]);
    const previous = readFileSync(`${debug}.dwarf`);
    rmSync(debug); rmSync(`${debug}.dwarf`);
    cli(["build", source, "-g", "-o", debug]);
    assert.deepEqual(readFileSync(`${debug}.dwarf`), previous);
    assert.equal(spawnSync(debug, [], { encoding: "utf8" }).stdout, "51\n");
  }

  // Stage-1 pre-analysis cache hit, warning replay, `--link` regular object caching, and `<cache>/tools/` native binary memoization.
  const warnProj = join(directory, "warn-proj");
  mkdirSync(warnProj);
  const warnMain = join(warnProj, "Main.tz");
  writeFileSync(warnMain, "private def unused_helper :: i64\nfn unused_helper = 7\nexport def answer :: i64\nfn answer = 42\n42\n");
  const warnOut = join(directory, "warn-out.o");
  const coldHuman = cli(["build", warnMain, "--emit", "object", "--no-cache", "-o", warnOut]);
  const coldJson = cli(["build", warnMain, "--emit", "object", "--no-cache", "--json", "-o", warnOut]);
  assert.match(coldHuman.stderr, /warning/);
  assert.match(coldJson.stderr, /"severity":"warning"/);
  cli(["build", warnMain, "--emit", "object", "-o", warnOut]);
  const hitHuman = cli(["build", warnMain, "--emit", "object", "-o", warnOut]);
  assert.equal(hitHuman.stderr, coldHuman.stderr);
  const hitJson = cli(["build", warnMain, "--emit", "object", "--json", "-o", warnOut]);
  assert.equal(hitJson.stderr, coldJson.stderr);
  const deniedHit = cli(["build", warnMain, "--emit", "object", "--deny-warnings", "-o", warnOut], false);
  assert.notEqual(deniedHit.status, 0);
  const timedHit = cli(["build", warnMain, "--emit", "object", "-o", warnOut], true, { TSUZURI_TIME_PASSES: "1" });
  const reportLine = timedHit.stderr.trim().split("\n").at(-1);
  const report = JSON.parse(reportLine);
  const phaseNames = report.phases.map(p => p.name);
  assert.ok(!phaseNames.includes("check") && !phaseNames.includes("emit"), `expected Stage-1 hit to skip check/emit, got: ${reportLine}`);
  assert.equal(JSON.parse(cli(["build", warnMain, "--emit", "object", "-o", warnMain, "--json"], false).stderr.trim().split("\n").at(-1)).code, "E2003");

  // Comment-only edit: misses Stage-1 (`check`/`emit` run), hits Stage-2 (0 Clang runs), and populates new Stage-1 entry.
  if (process.platform !== "win32") {
    const realClang = spawnSync("which", [process.env.TSUZURI_CLANG ?? "clang"], { encoding: "utf8" }).stdout.trim();
    const cLog = join(directory, "comment-clang.log");
    writeFileSync(cLog, "");
    const cWrap = join(directory, "comment-clang.mjs");
    writeFileSync(cWrap, `#!${process.execPath}\nimport { appendFileSync } from "node:fs";\nimport { spawnSync } from "node:child_process";\nconst args = process.argv.slice(2);\nif (args.includes("--version")) { console.log("comment-wrap v1"); } else { appendFileSync(${JSON.stringify(cLog)}, "clang\\n"); const r = spawnSync(${JSON.stringify(realClang)}, args, { stdio: "inherit" }); process.exitCode = r.status ?? 1; }\n`);
    chmodSync(cWrap, 0o755);
    const cProj = join(directory, "comment-proj");
    mkdirSync(cProj);
    const cMain = join(cProj, "Main.tz");
    const cObj = join(directory, "comment.o");
    writeFileSync(cMain, "export def f :: i64\nfn f = 99\n");
    cli(["build", cMain, "--emit", "object", "-o", cObj], true, { TSUZURI_CLANG: cWrap });
    const logAfterCold = readFileSync(cLog, "utf8");
    assert.ok(logAfterCold.length > 0);
    writeFileSync(cMain, "// added comment\nexport def f :: i64\nfn f = 99\n");
    const afterComment = cli(["build", cMain, "--emit", "object", "-o", cObj], true, { TSUZURI_CLANG: cWrap, TSUZURI_TIME_PASSES: "1" });
    const afterCommentPhases = JSON.parse(afterComment.stderr.trim().split("\n").at(-1)).phases.map(p => p.name);
    assert.ok(afterCommentPhases.includes("check"), "edited source invalidates Stage-1 and runs check once to populate new Stage-1 pointer");
    const logAfterEdit = readFileSync(cLog, "utf8");
    const thirdRun = cli(["build", cMain, "--emit", "object", "-o", cObj], true, { TSUZURI_CLANG: cWrap, TSUZURI_TIME_PASSES: "1" });
    assert.equal(readFileSync(cLog, "utf8"), logAfterEdit, "subsequent build after edit hits Stage-1 with 0 Clang invocations");
    const thirdPhases = JSON.parse(thirdRun.stderr.trim().split("\n").at(-1)).phases.map(p => p.name);
    assert.ok(!thirdPhases.includes("check"), "subsequent build after comment edit must hit Stage-1");

    // PB17 Phase 2: `--link <file.o>` caches and invalidates when `<file.o>` contents change.
    const hostC = join(directory, "ext.c");
    const hostO = join(directory, "ext.o");
    writeFileSync(hostC, "#include <stdint.h>\nint64_t ext_val(void) { return 10; }\n");
    assert.equal(spawnSync(realClang, ["-c", hostC, "-o", hostO]).status, 0);
    const linkProj = join(directory, "link-proj");
    mkdirSync(linkProj);
    const linkMain = join(linkProj, "Main.tz");
    writeFileSync(linkMain, 'extern "ext_val" def ext_val :: unit -> i64\next_val ()\n');
    const linkExe = join(directory, "linked-exe");
    cli(["build", linkMain, "--link", hostO, "-o", linkExe]);
    assert.equal(spawnSync(linkExe, [], { encoding: "utf8" }).stdout, "10\n");
    const warmLink = cli(["build", linkMain, "--link", hostO, "-o", linkExe], true, { TSUZURI_TIME_PASSES: "1" });
    const warmLinkPhases = JSON.parse(warmLink.stderr.trim().split("\n").at(-1)).phases.map(p => p.name);
    assert.ok(!warmLinkPhases.includes("check"), "--link regular object file must hit Stage-1 cache when unchanged");
    writeFileSync(hostC, "#include <stdint.h>\nint64_t ext_val(void) { return 25; }\n");
    assert.equal(spawnSync(realClang, ["-c", hostC, "-o", hostO]).status, 0);
    cli(["build", linkMain, "--link", hostO, "-o", linkExe]);
    assert.equal(spawnSync(linkExe, [], { encoding: "utf8" }).stdout, "25\n");

    // GD07: static archive (`!<arch>\n`) caches and invalidates like an object, whereas `--link answer.c`
    // bypasses the cache so edits to an included header are never masked by a stale cached binary.
    const hostA = join(directory, "libext.a");
    const arTool = process.platform === "win32" ? "llvm-ar" : "ar";
    assert.equal(spawnSync(arTool, ["rcs", hostA, hostO]).status, 0);
    cli(["build", linkMain, "--link", hostA, "-o", linkExe]);
    assert.equal(spawnSync(linkExe, [], { encoding: "utf8" }).stdout, "25\n");
    const warmArchive = cli(["build", linkMain, "--link", hostA, "-o", linkExe], true, { TSUZURI_TIME_PASSES: "1" });
    const warmArchivePhases = JSON.parse(warmArchive.stderr.trim().split("\n").at(-1)).phases.map(p => p.name);
    assert.ok(!warmArchivePhases.includes("check"), "--link static archive must hit Stage-1 cache when unchanged");
    writeFileSync(hostC, "#include <stdint.h>\nint64_t ext_val(void) { return 42; }\n");
    assert.equal(spawnSync(realClang, ["-c", hostC, "-o", hostO]).status, 0);
    rmSync(hostA, { force: true });
    assert.equal(spawnSync(arTool, ["rcs", hostA, hostO]).status, 0);
    cli(["build", linkMain, "--link", hostA, "-o", linkExe]);
    assert.equal(spawnSync(linkExe, [], { encoding: "utf8" }).stdout, "42\n");

    const gd07Dir = join(directory, "gd07-c-source");
    mkdirSync(gd07Dir);
    const gd07Main = join(gd07Dir, "Main.tz");
    const gd07C = join(gd07Dir, "answer.c");
    const gd07H = join(gd07Dir, "value.h");
    const gd07Exe = join(gd07Dir, "app");
    writeFileSync(gd07Main, `extern "answer" def answer :: unit -> i32

def main :: unit -> i32 = \\() ->
    do! IO.puts (answer ())
    0

test "answer" = assert (answer () == 1)
`);
    writeFileSync(gd07C, '#include "value.h"\nint answer(void) { return VALUE; }\n');
    writeFileSync(gd07H, "#define VALUE 1\n");
    assert.equal(cli(["run", gd07Main, "--link", gd07C]).stdout, "1\n");
    assert.equal(cli(["run", gd07Main, "-O0", "--link", gd07C]).stdout, "1\n");
    assert.equal(cli(["run", gd07Main, "-O0", "--backend", "fast", "--link", gd07C]).stdout, "1\n");
    cli(["build", gd07Main, "-o", gd07Exe, "--link", gd07C]);
    assert.equal(spawnSync(gd07Exe, [], { encoding: "utf8" }).stdout, "1\n");
    cli(["test", gd07Main, "--link", gd07C]);

    writeFileSync(gd07H, "#define VALUE 2\n");
    assert.equal(cli(["run", gd07Main, "--link", gd07C]).stdout, "2\n");
    assert.equal(cli(["run", gd07Main, "-O0", "--link", gd07C]).stdout, "2\n");
    assert.equal(cli(["run", gd07Main, "-O0", "--backend", "fast", "--link", gd07C]).stdout, "2\n");
    cli(["build", gd07Main, "-o", gd07Exe, "--link", gd07C]);
    assert.equal(spawnSync(gd07Exe, [], { encoding: "utf8" }).stdout, "2\n");
    const gd07TestFail = cli(["test", gd07Main, "--link", gd07C, "--json"], false);
    assert.notEqual(gd07TestFail.status, 0);
    assert.match(gd07TestFail.stderr + gd07TestFail.stdout, /E2006/);

    // PB18: native compiled mock `clang` binary memoizes `--version` in `<cache>/tools/` (0 calls on
    // 2nd build even when source changes) and invalidates immediately when binary or symlink target changes.
    const mockLog = join(directory, "native-mock.log");
    const mockC1 = join(directory, "mock1.c");
    const mockC2 = join(directory, "mock2.c");
    const mockBin1 = join(directory, "mock-clang-1");
    const mockBin2 = join(directory, "mock-clang-2");
    const mockLink = join(directory, "mock-clang-link");
    const mockSource = ver => `
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <unistd.h>
int main(int argc, char **argv) {
  for (int i = 1; i < argc; i++) {
    if (strcmp(argv[i], "--version") == 0) {
      FILE *f = fopen(${JSON.stringify(mockLog)}, "a");
      if (f) { fprintf(f, "version:${ver}\\n"); fclose(f); }
      printf("clang version 21.1.8 (${ver})\\n");
      return 0;
    }
  }
  argv[0] = ${JSON.stringify(realClang)};
  execv(${JSON.stringify(realClang)}, argv);
  return 127;
}
`;
    writeFileSync(mockC1, mockSource("bin1"));
    writeFileSync(mockC2, mockSource("bin2"));
    assert.equal(spawnSync(realClang, [mockC1, "-o", mockBin1]).status, 0);
    assert.equal(spawnSync(realClang, [mockC2, "-o", mockBin2]).status, 0);
    symlinkSync(mockBin1, mockLink);
    // Wait 2.1s so cMain is outside RACY_NS too? Not needed for tool memo; also ensure TSUZURI_BIN itself is >2s old!
    Atomics.wait(new Int32Array(new SharedArrayBuffer(4)), 0, 0, 2100);
    writeFileSync(mockLog, "");
    cli(["build", cMain, "--emit", "object", "-o", cObj], true, { TSUZURI_CLANG: mockLink });
    assert.equal(readFileSync(mockLog, "utf8").trim().split("\n").length, 1, "cold build queries --version once and writes <cache>/tools/ memo");
    writeFileSync(cMain, "export def f :: i64\nfn f = 100\n");
    cli(["build", cMain, "--emit", "object", "-o", cObj], true, { TSUZURI_CLANG: mockLink });
    assert.equal(readFileSync(mockLog, "utf8").trim().split("\n").length, 1, "2nd build with changed source must read <cache>/tools/ memo with 0 --version calls");
    // Corrupting tool memo recovers silently.
    for (const f of readdirSync(join(cache, "tools"))) {
      if (f.endsWith(".json")) writeFileSync(join(cache, "tools", f), "{corrupt");
    }
    cli(["build", cMain, "--emit", "object", "-o", cObj], true, { TSUZURI_CLANG: mockLink });
    // Retargeting symlink invalidates memo immediately.
    const countBeforeRetarget = readFileSync(mockLog, "utf8").trim().split("\n").length;
    rmSync(mockLink);
    symlinkSync(mockBin2, mockLink);
    writeFileSync(cMain, "export def f :: i64\nfn f = 101\n");
    cli(["build", cMain, "--emit", "object", "-o", cObj], true, { TSUZURI_CLANG: mockLink });
    const linesAfterRetarget = readFileSync(mockLog, "utf8").trim().split("\n");
    assert.ok(linesAfterRetarget.length > countBeforeRetarget && linesAfterRetarget.at(-1) === "version:bin2", "symlink retarget must invalidate <cache>/tools/ memo");
  }

  // PB38: output stat memo skips rewriting unchanged outputs (preserving inode and mtime),
  // detects deletion / 1-byte in-place mutation / chmod -x and restores bytes & permissions,
  // and still rejects symlinked source overwrite attempts (`output_overwrites_input`).
  {
    const warmProj = join(directory, "pb38-warm");
    mkdirSync(warmProj);
    const warmManifest = join(warmProj, "Tsuzuri.toml");
    writeFileSync(warmManifest, '[package]\nname = "pb38-warm"\nversion = "0.1.0"\n');
    const warmMain = join(warmProj, "Main.tz");
    writeFileSync(warmMain, "def answer :: i64 -> i64 = \\x -> x + 77\ndef main :: unit -> i32 = \\() ->\n    let _ = answer 1\n    0\n");
    const warmExe = join(directory, process.platform === "win32" ? "pb38-app.exe" : "pb38-app");
    cli(["build", warmProj, "-O0", "-o", warmExe]);
    const originalBytes = readFileSync(warmExe);
    const firstStat = statSync(warmExe);
    // 1. Second unchanged build preserves inode and mtime without rewriting.
    cli(["build", warmProj, "-O0", "-o", warmExe]);
    const secondStat = statSync(warmExe);
    assert.equal(secondStat.mtimeMs, firstStat.mtimeMs, "PB38: unchanged warm build must preserve output mtime");
    if (process.platform !== "win32") {
      assert.equal(secondStat.ino, firstStat.ino, "PB38: unchanged warm build must preserve output inode");
    }
    // 2a. Deleting output triggers restoration.
    rmSync(warmExe);
    cli(["build", warmProj, "-O0", "-o", warmExe]);
    assert.deepEqual(readFileSync(warmExe), originalBytes, "PB38: deleting output must trigger restore");
    // 2b. 1-byte in-place modification (same size, same inode) triggers rewrite immediately.
    const mutated = Buffer.from(originalBytes);
    mutated[0] ^= 0xff;
    writeFileSync(warmExe, mutated);
    cli(["build", warmProj, "-O0", "-o", warmExe]);
    assert.deepEqual(readFileSync(warmExe), originalBytes, "PB38: 1-byte modification must trigger rewrite");
    // 2c. Dropping execute bit (`chmod -x`) triggers rewrite and restores executable mode.
    if (process.platform !== "win32") {
      chmodSync(warmExe, 0o644);
      assert.equal(statSync(warmExe).mode & 0o100, 0);
      cli(["build", warmProj, "-O0", "-o", warmExe]);
      assert.ok((statSync(warmExe).mode & 0o100) !== 0, "PB38: chmod -x must trigger permission restoration");
      assert.deepEqual(readFileSync(warmExe), originalBytes);
      // 3. Symlinked parent directory targeting an input manifest must still be rejected as OutputOverwritesInput.
      const symDir = join(directory, "pb38-sym-dir");
      symlinkSync(warmProj, symDir);
      const symTarget = join(symDir, "Tsuzuri.toml");
      const symErr = JSON.parse(
        cli(["build", warmProj, "-O0", "-o", symTarget, "--json"], false).stderr.trim().split("\n").at(-1),
      );
      assert.equal(symErr.code, "E2003");
      assert.equal(symErr.kind, "output_overwrites_input");
      const symFile = join(directory, "pb38-sym-file");
      symlinkSync(warmMain, symFile);
      const symFileErr = JSON.parse(
        cli(["build", warmProj, "-O0", "-o", symFile, "--json"], false).stderr.trim().split("\n").at(-1),
      );
      assert.equal(symFileErr.code, "E2003");
    }
  }

  // GA17 (macOS): `/usr/bin/clang` is an xcrun shim whose `stat` does not change when
  // `DEVELOPER_DIR` switches or the underlying Clang binary is replaced.
  if (process.platform === "darwin") {
    const foundAppleClang = spawnSync("/usr/bin/xcrun", ["--find", "clang"], { encoding: "utf8" });
    const realAppleClang = foundAppleClang.status === 0 ? foundAppleClang.stdout.trim() : "";
    const activeDevDir = spawnSync("/usr/bin/xcode-select", ["-p"], { encoding: "utf8" }).stdout.trim();
    const libxcrun = activeDevDir ? join(activeDevDir, "usr/lib/libxcrun.dylib") : "";
    if (!existsSync("/usr/bin/clang") || !realAppleClang || realAppleClang === "/usr/bin/clang" || !existsSync(libxcrun)) {
      console.log("GA17: skipping macOS xcrun shim E2E (/usr/bin/clang shim or libxcrun.dylib unavailable)");
    } else {
      const ga17Log = join(directory, "ga17-xcrun.log");
      writeFileSync(ga17Log, "");
      const makeMock = (tag, outPath) => {
        const cPath = `${outPath}.c`;
        writeFileSync(cPath, `
#include <stdio.h>
#include <string.h>
#include <unistd.h>
int main(int argc, char **argv) {
  for (int i = 1; i < argc; i++) {
    if (strcmp(argv[i], "--version") == 0) {
      FILE *f = fopen(${JSON.stringify(ga17Log)}, "a");
      if (f) { fprintf(f, "version:${tag}\\n"); fclose(f); }
      printf("Fake clang version 99.0.0 (${tag})\\n");
      return 0;
    }
  }
  argv[0] = ${JSON.stringify(realAppleClang)};
  execv(${JSON.stringify(realAppleClang)}, argv);
  return 127;
}
`);
        const compiled = spawnSync("/usr/bin/clang", [cPath, "-o", outPath], { encoding: "utf8" });
        assert.equal(compiled.status, 0, compiled.stderr);
      };
      const makeDevDir = name => {
        const dev = join(directory, name, "Library/Developer/CommandLineTools");
        mkdirSync(join(dev, "usr/bin"), { recursive: true });
        mkdirSync(join(dev, "usr/lib"), { recursive: true });
        symlinkSync("/usr/bin/xcrun", join(dev, "usr/bin/xcrun"));
        symlinkSync(libxcrun, join(dev, "usr/lib/libxcrun.dylib"));
        const sdks = join(activeDevDir, "SDKs");
        if (existsSync(sdks)) symlinkSync(sdks, join(dev, "SDKs"));
        return dev;
      };
      const devA = makeDevDir("ga17-dev-a");
      const devB = makeDevDir("ga17-dev-b");
      makeMock("ga17-v1", join(devA, "usr/bin/clang"));
      makeMock("ga17-devB", join(devB, "usr/bin/clang"));
      const mockV2 = join(directory, "ga17-mock-v2");
      makeMock("ga17-v2", mockV2);
      const probe = spawnSync("/usr/bin/clang", ["--version"], {
        encoding: "utf8",
        env: { ...process.env, DEVELOPER_DIR: devA },
      });
      if (probe.status !== 0 || !probe.stdout.includes("ga17-v1")) {
        console.log(`GA17: skipping macOS xcrun shim E2E (xcrun rejected synthetic DEVELOPER_DIR: ${(probe.stderr || probe.stdout).trim()})`);
      } else {
        // Wait past RACY_NS (2s) so devA/devB mock binaries can be memoized in `<cache>/tools/`.
        Atomics.wait(new Int32Array(new SharedArrayBuffer(4)), 0, 0, 2100);
        writeFileSync(ga17Log, "");
        const ga17Cache = join(directory, "ga17-cache");
        const ga17Proj = join(directory, "ga17-proj");
        mkdirSync(ga17Proj);
        const ga17Main = join(ga17Proj, "Main.tz");
        const ga17Exe = join(directory, "ga17-exe");
        const logLines = () => readFileSync(ga17Log, "utf8").trim().split("\n").filter(Boolean);
        const runtimeEntries = () => readdirSync(join(ga17Cache, "runtime")).filter(name => /^[0-9a-f]{64}$/.test(name));
        const toolMemoVersions = () => readdirSync(join(ga17Cache, "tools"))
          .filter(name => name.startsWith("t-") && name.endsWith(".json"))
          .map(name => Buffer.from(JSON.parse(readFileSync(join(ga17Cache, "tools", name), "utf8")).version_stdout, "hex").toString("utf8"));

        // (a) First build under devA queries `--version` once; second build with edited source hits memo (0 calls).
        const ga17Program = n => `export def answer :: i64 = ${n}\ndef main :: own unit -> i32 = \\() ->\n    do! IO.puts (answer())\n    0\n`;
        writeFileSync(ga17Main, ga17Program(10));
        cli(["build", ga17Main, "--backend", "llvm", "-O1", "-o", ga17Exe], true, { TSUZURI_CACHE_DIR: ga17Cache, TSUZURI_CLANG: "/usr/bin/clang", DEVELOPER_DIR: devA });
        assert.deepEqual(logLines(), ["version:ga17-v1"]);
        const rtAfterV1 = runtimeEntries().length;
        assert.ok(rtAfterV1 >= 1);

        writeFileSync(ga17Main, ga17Program(11));
        cli(["build", ga17Main, "--backend", "llvm", "-O1", "-o", ga17Exe], true, { TSUZURI_CACHE_DIR: ga17Cache, TSUZURI_CLANG: "/usr/bin/clang", DEVELOPER_DIR: devA });
        assert.deepEqual(logLines(), ["version:ga17-v1"], "GA17: unchanged devA must hit <cache>/tools/ memo without running --version");

        // (c) Switching DEVELOPER_DIR to devB writes a separate memo with devB's version_stdout and hits it on reuse.
        cli(["build", ga17Main, "--backend", "llvm", "-O1", "-o", ga17Exe], true, { TSUZURI_CACHE_DIR: ga17Cache, TSUZURI_CLANG: "/usr/bin/clang", DEVELOPER_DIR: devB });
        assert.deepEqual(logLines(), ["version:ga17-v1", "version:ga17-devB"]);
        const memoVersions = toolMemoVersions();
        assert.ok(memoVersions.some(v => v.includes("ga17-v1")), `expected ga17-v1 memo, got: ${memoVersions.join("; ")}`);
        assert.ok(memoVersions.some(v => v.includes("ga17-devB")), `expected ga17-devB memo, got: ${memoVersions.join("; ")}`);
        const rtAfterDevB = runtimeEntries().length;
        assert.ok(rtAfterDevB > rtAfterV1, "GA17: devB must create its own runtime cache entry");

        writeFileSync(ga17Main, ga17Program(12));
        cli(["build", ga17Main, "--backend", "llvm", "-O1", "-o", ga17Exe], true, { TSUZURI_CACHE_DIR: ga17Cache, TSUZURI_CLANG: "/usr/bin/clang", DEVELOPER_DIR: devB });
        assert.deepEqual(logLines(), ["version:ga17-v1", "version:ga17-devB"], "GA17: unchanged devB must hit its own memo");

        // (b) Replacing devA's real clang binary (new inode) invalidates devA's memo on next build and adds a new runtime entry.
        rmSync(join(devA, "usr/bin/clang"));
        copyFileSync(mockV2, join(devA, "usr/bin/clang"));
        chmodSync(join(devA, "usr/bin/clang"), 0o755);
        writeFileSync(ga17Main, ga17Program(13));
        cli(["build", ga17Main, "--backend", "llvm", "-O1", "-o", ga17Exe], true, { TSUZURI_CACHE_DIR: ga17Cache, TSUZURI_CLANG: "/usr/bin/clang", DEVELOPER_DIR: devA });
        assert.deepEqual(logLines(), ["version:ga17-v1", "version:ga17-devB", "version:ga17-v2"], "GA17: replacing real clang under devA must invalidate memo and run --version once");
        assert.ok(runtimeEntries().length > rtAfterDevB, "GA17: replaced clang under devA must produce a new runtime cache entry");
      }
    }
  }

  // GA18: a `.lock-<key>` left by an interrupted store blocks storing while fresh (< 10 min),
  // and is reclaimed automatically once older than 10 minutes so the next build repopulates the entry.
  {
    const ga18Cache = join(directory, "ga18-cache");
    const ga18Proj = join(directory, "ga18-proj");
    mkdirSync(ga18Proj);
    const ga18Main = join(ga18Proj, "Main.tz");
    const ga18Out = join(directory, process.platform === "win32" ? "ga18-app.exe" : "ga18-app");
    writeFileSync(ga18Main, "export def answer :: i64 = 18\ndef main :: own unit -> i32 = \\() ->\n    do! IO.puts (answer())\n    0\n");
    const ga18Entries = () => readdirSync(ga18Cache).filter(name => /^[0-9a-f]{64}$/.test(name));

    cli(["build", ga18Main, "-O1", "-o", ga18Out], true, { TSUZURI_CACHE_DIR: ga18Cache });
    assert.equal(ga18Entries().length, 1);
    const ga18Key = ga18Entries()[0];
    const ga18Lock = join(ga18Cache, `.lock-${ga18Key}`);

    // Remove the cached entry and leave a fresh `.lock-<key>`: build succeeds without recreating entry.
    rmSync(join(ga18Cache, ga18Key), { recursive: true, force: true });
    writeFileSync(ga18Lock, "");
    cli(["build", ga18Main, "-O1", "-o", ga18Out], true, { TSUZURI_CACHE_DIR: ga18Cache });
    assert.equal(ga18Entries().length, 0, "GA18: fresh lock must prevent storing entry");
    assert.ok(existsSync(ga18Lock), "GA18: fresh lock must remain untouched");

    // Age `.lock-<key>` to 11 minutes ago (past STALE_LOCK_MS = 10 min): build reclaims lock and stores entry.
    const elevenMinAgo = new Date(Date.now() - 11 * 60 * 1000);
    utimesSync(ga18Lock, elevenMinAgo, elevenMinAgo);
    cli(["build", ga18Main, "-O1", "-o", ga18Out], true, { TSUZURI_CACHE_DIR: ga18Cache });
    assert.deepEqual(ga18Entries(), [ga18Key], "GA18: stale lock must be reclaimed and entry recreated");
    assert.ok(!existsSync(ga18Lock), "GA18: reclaimed lock must be removed");

    // Subsequent build hits cache cleanly without running Clang.
    const timed = cli(["build", ga18Main, "-O1", "-o", ga18Out], true, { TSUZURI_CACHE_DIR: ga18Cache, TSUZURI_TIME_PASSES: "1" });
    const phases = JSON.parse(timed.stderr.trim().split("\n").at(-1)).phases.map(p => p.name);
    assert.ok(!phases.some(name => name.startsWith("tool.")), `GA18: build after recovery must hit cache without invoking tools, got: ${phases.join(", ")}`);
  }

  // PB51: whole-build cleanup runs at most once per 10 minutes (`.evicted`), uses `metadata.json`
  // mtime updated by `touch`, and preserves recently-loaded entries while evicting 31-day-old entries.
  {
    const pb51Cache = join(directory, "pb51-cache");
    const pb51Proj = join(directory, "pb51-proj");
    mkdirSync(pb51Proj);
    const pb51Main = join(pb51Proj, "Main.tz");
    const pb51Out1 = join(directory, "pb51-out1.ll");
    const pb51Out2 = join(directory, "pb51-out2.ll");
    const pb51Entries = () => readdirSync(pb51Cache).filter(name => /^[0-9a-f]{64}$/.test(name));
    const thirtyOneDaysAgo = new Date(Date.now() - 31 * 24 * 60 * 60 * 1000);
    const elevenMinAgo = new Date(Date.now() - 11 * 60 * 1000);
    const writeSynthetic = (hexPrefix, ageDate) => {
      const k = `${hexPrefix}${"b".repeat(64 - hexPrefix.length)}`;
      const dir = join(pb51Cache, k);
      mkdirSync(dir);
      writeFileSync(join(dir, "artifact"), "synthetic");
      const metaPath = join(dir, "metadata.json");
      writeFileSync(metaPath, JSON.stringify({ format: 1, key: k, files: { artifact: { size: 9, sha256: "0".repeat(64), mode: 420 } }, messages: [], created_unix_ms: ageDate.getTime(), last_used_unix_ms: ageDate.getTime() }));
      utimesSync(metaPath, ageDate, ageDate);
      return k;
    };

    // 1. Interval: fresh `.evicted` skips cleanup; aged `.evicted` (11 min) evicts all 8 old entries.
    writeFileSync(pb51Main, "export def answer :: i64 = 510\n510\n");
    cli(["build", pb51Main, "--emit", "llvm", "-o", pb51Out1], true, { TSUZURI_CACHE_DIR: pb51Cache });
    const oldKeys = Array.from({ length: 8 }, (_, idx) => writeSynthetic(`${idx.toString(16).padStart(2, "0")}aa`, thirtyOneDaysAgo));
    const evictedMarker = join(pb51Cache, ".evicted");
    writeFileSync(evictedMarker, "00");
    writeFileSync(pb51Main, "export def answer :: i64 = 511\n511\n");
    cli(["build", pb51Main, "--emit", "llvm", "-o", pb51Out1], true, { TSUZURI_CACHE_DIR: pb51Cache });
    for (const k of oldKeys) assert.ok(existsSync(join(pb51Cache, k)), `PB51: fresh .evicted must keep old synthetic entry ${k}`);
    utimesSync(evictedMarker, elevenMinAgo, elevenMinAgo);
    writeFileSync(pb51Main, "export def answer :: i64 = 512\n512\n");
    cli(["build", pb51Main, "--emit", "llvm", "-o", pb51Out1], true, { TSUZURI_CACHE_DIR: pb51Cache });
    for (const k of oldKeys) assert.ok(!existsSync(join(pb51Cache, k)), `PB51: due .evicted must remove 31-day-old synthetic entry ${k}`);
    assert.ok(pb51Entries().length >= 1, "PB51: new build entry must remain after due cleanup");

    // 2. Used entry survives: age X's `metadata.json` to 31 days ago, hit X via `load` (different output path)
    // so `touch` refreshes `metadata.json` mtime, then trigger due cleanup with another build.
    const pb51TouchCache = join(directory, "pb51-touch-cache");
    const touchEntries = () => readdirSync(pb51TouchCache).filter(name => /^[0-9a-f]{64}$/.test(name));
    writeFileSync(pb51Main, "export def answer :: i64 = 513\n513\n");
    cli(["build", pb51Main, "--emit", "llvm", "-o", pb51Out1], true, { TSUZURI_CACHE_DIR: pb51TouchCache });
    assert.equal(touchEntries().length, 1);
    const keyX = touchEntries()[0];
    const metaX = join(pb51TouchCache, keyX, "metadata.json");
    utimesSync(metaX, thirtyOneDaysAgo, thirtyOneDaysAgo);
    const staleSynth = `${"cd"}${"e".repeat(62)}`;
    mkdirSync(join(pb51TouchCache, staleSynth));
    writeFileSync(join(pb51TouchCache, staleSynth, "artifact"), "old");
    writeFileSync(join(pb51TouchCache, staleSynth, "metadata.json"), "{}");
    utimesSync(join(pb51TouchCache, staleSynth, "metadata.json"), thirtyOneDaysAgo, thirtyOneDaysAgo);
    // Rebuild X to a distinct output path -> `load` hit -> `touch` refreshes `metadata.json` mtime.
    cli(["build", pb51Main, "--emit", "llvm", "-o", pb51Out2], true, { TSUZURI_CACHE_DIR: pb51TouchCache });
    utimesSync(join(pb51TouchCache, ".evicted"), elevenMinAgo, elevenMinAgo);
    writeFileSync(pb51Main, "export def answer :: i64 = 514\n514\n");
    cli(["build", pb51Main, "--emit", "llvm", "-o", pb51Out1], true, { TSUZURI_CACHE_DIR: pb51TouchCache });
    assert.ok(existsSync(join(pb51TouchCache, keyX)), "PB51: touched entry X must survive due cleanup");
    assert.ok(!existsSync(join(pb51TouchCache, staleSynth)), "PB51: untouched 31-day-old entry must be removed");
  }

  // PB55: pre-analysis warm `tsuzuri check` short-circuit cache (text/JSON warning replay,
  // `--deny-warnings`, `--warn-*`, `--target`, `[capabilities]`, KG deletion/tampering rebuild,
  // `TSUZURI_CACHE_DIR=""`, no-clang probing, and error non-caching).
  {
    const pb55Cache = join(directory, "pb55-cache");
    const pb55Proj = join(directory, "pb55-proj");
    mkdirSync(pb55Proj);
    const pb55Main = join(pb55Proj, "Main.tz");
    writeFileSync(
      pb55Main,
      "private def unused_helper :: i64\nfn unused_helper = 7\nexport def answer :: i64 = 42\n",
    );
    const pb55Env = { TSUZURI_CACHE_DIR: pb55Cache };
    const phasesOf = (result) => {
      const last = result.stderr.trim().split("\n").at(-1);
      return JSON.parse(last).phases.map(p => p.name);
    };

    // Cold baseline without cache (`TSUZURI_CACHE_DIR=""`) for text and JSON.
    const coldText = cli(["check", pb55Main, "--no-kg"], true, { TSUZURI_CACHE_DIR: "" });
    const coldJson = cli(["check", pb55Main, "--no-kg", "--json"], true, { TSUZURI_CACHE_DIR: "" });
    assert.match(coldText.stderr, /warning/);
    assert.match(coldJson.stderr, /"severity":"warning"/);
    const coldNoCacheTimed = cli(["check", pb55Main, "--no-kg"], true, { TSUZURI_CACHE_DIR: "", TSUZURI_TIME_PASSES: "1" });
    assert.ok(phasesOf(coldNoCacheTimed).includes("check"), "PB55: TSUZURI_CACHE_DIR='' must disable check cache");

    // First cached check (default KG enabled) populates memo and writes `target/tz/kg/`.
    const firstCheck = cli(["check", pb55Main], true, { ...pb55Env, TSUZURI_TIME_PASSES: "1" });
    assert.ok(phasesOf(firstCheck).includes("check"), "PB55: cold cached check must run check phase");
    const kgDir = join(pb55Proj, "target", "tz", "kg");
    assert.ok(existsSync(join(kgDir, ".tsuzuri-kg")), "PB55: cold check must create KG marker");
    assert.ok(existsSync(join(kgDir, "manifest.json")), "PB55: cold check must create KG manifest");

    // Warm check hits Stage-1 (no `check` phase) and matches cold text/JSON warnings byte-for-byte.
    const warmText = cli(["check", pb55Main], true, pb55Env);
    assert.equal(warmText.stderr, coldText.stderr, "PB55: warm check text warnings must match cold");
    const warmJson = cli(["check", pb55Main, "--json"], true, pb55Env);
    assert.equal(warmJson.stderr, coldJson.stderr, "PB55: warm check JSON warnings must match cold");
    const warmTimed = cli(["check", pb55Main], true, { ...pb55Env, TSUZURI_TIME_PASSES: "1" });
    assert.ok(!phasesOf(warmTimed).includes("check"), `PB55: warm check with fresh KG must skip check phase, got: ${phasesOf(warmTimed).join(",")}`);
    const warmNoKgTimed = cli(["check", pb55Main, "--no-kg"], true, { ...pb55Env, TSUZURI_TIME_PASSES: "1" });
    assert.ok(!phasesOf(warmNoKgTimed).includes("check"), `PB55: warm check --no-kg must skip check phase, got: ${phasesOf(warmNoKgTimed).join(",")}`);

    // `--deny-warnings` exits non-zero on warm hit with identical warnings.
    const coldDeny = cli(["check", pb55Main, "--no-kg", "--deny-warnings"], false, { TSUZURI_CACHE_DIR: "" });
    const warmDeny = cli(["check", pb55Main, "--deny-warnings"], false, pb55Env);
    assert.notEqual(coldDeny.status, 0);
    assert.equal(warmDeny.status, coldDeny.status, "PB55: warm --deny-warnings exit code must match cold");
    assert.equal(warmDeny.stderr, coldDeny.stderr, "PB55: warm --deny-warnings output must match cold");

    // Deleting or tampering with `target/tz/kg/` must miss Stage-1 and rebuild KG, then subsequent check hits again.
    rmSync(kgDir, { recursive: true, force: true });
    const afterKgDelete = cli(["check", pb55Main], true, { ...pb55Env, TSUZURI_TIME_PASSES: "1" });
    assert.ok(phasesOf(afterKgDelete).includes("check"), "PB55: deleted KG dir must trigger rebuild");
    assert.ok(existsSync(join(kgDir, "manifest.json")), "PB55: deleted KG dir must be recreated");
    const warmAfterRebuild = cli(["check", pb55Main], true, { ...pb55Env, TSUZURI_TIME_PASSES: "1" });
    assert.ok(!phasesOf(warmAfterRebuild).includes("check"), "PB55: check after KG rebuild must hit Stage-1");
    writeFileSync(join(kgDir, "manifest.json"), "{corrupt");
    const afterKgTamper = cli(["check", pb55Main], true, { ...pb55Env, TSUZURI_TIME_PASSES: "1" });
    assert.ok(phasesOf(afterKgTamper).includes("check"), "PB55: tampered KG manifest must trigger rebuild");
    assert.doesNotThrow(() => JSON.parse(readFileSync(join(kgDir, "manifest.json"), "utf8")));

    // Never invokes clang on check cache miss or hit.
    if (process.platform !== "win32") {
      const noClangLog = join(directory, "pb55-clang.log");
      writeFileSync(noClangLog, "");
      const noClangWrap = join(directory, "pb55-clang.mjs");
      writeFileSync(noClangWrap, `#!${process.execPath}\nimport { appendFileSync } from "node:fs";\nappendFileSync(${JSON.stringify(noClangLog)}, "invoked\\n");\nprocess.exit(1);\n`);
      chmodSync(noClangWrap, 0o755);
      const pb55NoClangCache = join(directory, "pb55-noclang-cache");
      cli(["check", pb55Main, "--no-kg"], true, { TSUZURI_CACHE_DIR: pb55NoClangCache, TSUZURI_CLANG: noClangWrap });
      const hitNoClang = cli(["check", pb55Main, "--no-kg"], true, { TSUZURI_CACHE_DIR: pb55NoClangCache, TSUZURI_CLANG: noClangWrap, TSUZURI_TIME_PASSES: "1" });
      assert.ok(!phasesOf(hitNoClang).includes("check"));
      assert.equal(readFileSync(noClangLog, "utf8"), "", "PB55: check cache must never invoke clang");
    }

    // `--warn-unwrap` change invalidates key and replays extra warning on hit.
    const pb55UnwrapProj = join(directory, "pb55-unwrap");
    mkdirSync(pb55UnwrapProj);
    const pb55UnwrapMain = join(pb55UnwrapProj, "Main.tz");
    writeFileSync(
      pb55UnwrapMain,
      "def unwrap_it :: own Maybe<i64> -> i64 = \\m -> Maybe.get m\nunwrap_it (Some 1)\n",
    );
    const plainUnwrap = cli(["check", pb55UnwrapMain, "--no-kg"], true, pb55Env);
    assert.equal(plainUnwrap.stderr, "");
    const coldWarnUnwrap = cli(["check", pb55UnwrapMain, "--no-kg", "--warn", "unwrap"], true, { TSUZURI_CACHE_DIR: "" });
    assert.match(coldWarnUnwrap.stderr, /warning/);
    const cachedWarnUnwrap1 = cli(["check", pb55UnwrapMain, "--no-kg", "--warn", "unwrap"], true, pb55Env);
    assert.equal(cachedWarnUnwrap1.stderr, coldWarnUnwrap.stderr);
    const cachedWarnUnwrap2 = cli(["check", pb55UnwrapMain, "--no-kg", "--warn", "unwrap"], true, { ...pb55Env, TSUZURI_TIME_PASSES: "1" });
    assert.ok(!phasesOf(cachedWarnUnwrap2).includes("check"), "PB55: --warn unwrap second run must hit check cache");
    assert.equal(cli(["check", pb55UnwrapMain, "--no-kg", "--warn", "unwrap"], true, pb55Env).stderr, coldWarnUnwrap.stderr);

    // `--target` change on a `@cfg` project must not reuse another target's check memo.
    const pb55CfgProj = join(directory, "pb55-cfg");
    mkdirSync(pb55CfgProj);
    const pb55CfgMain = join(pb55CfgProj, "Main.tz");
    writeFileSync(
      pb55CfgMain,
      "@cfg(family = \"wasm\")\nprivate def wasm_only_unused :: i64 = 1\nexport def ok :: i64 = 1\n",
    );
    const cfgNative = cli(["check", pb55CfgMain, "--no-kg"], true, pb55Env);
    assert.equal(cfgNative.stderr, "");
    const cfgWasmCold = cli(["check", pb55CfgMain, "--no-kg", "--target", "wasm32"], true, { TSUZURI_CACHE_DIR: "" });
    assert.match(cfgWasmCold.stderr, /warning/);
    const cfgWasmCached = cli(["check", pb55CfgMain, "--no-kg", "--target", "wasm32"], true, pb55Env);
    assert.equal(cfgWasmCached.stderr, cfgWasmCold.stderr, "PB55: --target change must invalidate @cfg check cache");

    // `[capabilities]` change in `Tsuzuri.toml` must invalidate check cache.
    const pb55CapProj = join(directory, "pb55-cap");
    mkdirSync(pb55CapProj);
    writeFileSync(
      join(pb55CapProj, "Tsuzuri.toml"),
      '[package]\nname = "pb55-cap"\nversion = "1"\n\n[capabilities]\nallow = ["stdio"]\n',
    );
    writeFileSync(
      join(pb55CapProj, "Main.tz"),
      'def main :: own unit -> i32 = \\() ->\n    do! IO.puts "ok"\n    0\n',
    );
    cli(["check", pb55CapProj, "--no-kg"], true, pb55Env);
    const capWarm = cli(["check", pb55CapProj, "--no-kg"], true, { ...pb55Env, TSUZURI_TIME_PASSES: "1" });
    assert.ok(!phasesOf(capWarm).includes("check"), "PB55: allowed capabilities warm check must hit");
    writeFileSync(
      join(pb55CapProj, "Tsuzuri.toml"),
      '[package]\nname = "pb55-cap"\nversion = "1"\n\n[capabilities]\nallow = []\n',
    );
    const capDenied = cli(["check", pb55CapProj, "--no-kg"], false, pb55Env);
    assert.notEqual(capDenied.status, 0, "PB55: tightened [capabilities] must miss check cache and fail");

    // Erroring `check` must never be cached and must return identical diagnostics on repeated runs.
    const pb55ErrProj = join(directory, "pb55-err");
    mkdirSync(pb55ErrProj);
    const pb55ErrMain = join(pb55ErrProj, "Main.tz");
    writeFileSync(pb55ErrMain, 'export def bad :: i64 = "not an int"\n');
    const err1 = cli(["check", pb55ErrMain, "--no-kg"], false, pb55Env);
    assert.notEqual(err1.status, 0);
    const err2 = cli(["check", pb55ErrMain, "--no-kg"], false, pb55Env);
    assert.equal(err2.status, err1.status);
    assert.equal(err2.stderr, err1.stderr, "PB55: repeated failing check must return identical diagnostics");
    const errTimed = cli(["check", pb55ErrMain, "--no-kg"], false, { ...pb55Env, TSUZURI_TIME_PASSES: "1" });
    assert.ok(phasesOf(errTimed).includes("check"), "PB55: failing check must never be cached");
  }

  console.log("Cache: SHA-256, byte-identical hits, Stage-1 input short-circuit, tool memoization, link file caching, corruption repair, concurrent writes, no-cache, output protection, executable permissions and sidecars passed");
} finally {
  rmSync(directory, { recursive: true, force: true });
}
