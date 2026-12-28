import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";

const repository = resolve(dirname(fileURLToPath(import.meta.url)), "..");
const compiler = resolve(process.argv[2] ?? join(repository, "target/debug/tsuzuri"));
const clang = process.env.TSUZURI_CLANG ?? "clang";
const isBundledClang = /tsuzuri-clang(?:\.exe)?$/i.test(clang);

function hostCompileFlags() {
  if (process.platform === "win32" && !isBundledClang) {
    const arch = process.arch === "arm64" ? "aarch64" : "x86_64";
    return [`--target=${arch}-pc-windows-msvc`, "-Wno-override-module", "-D_CRT_SECURE_NO_WARNINGS"];
  }
  return [];
}

function execute(program, args, success = true, extraEnv = null) {
  const result = spawnSync(program, args, {
    encoding: "utf8",
    timeout: 180_000,
    maxBuffer: 16 * 1024 * 1024,
    env: extraEnv ? { ...process.env, ...extraEnv } : process.env,
  });
  assert.ifError(result.error);
  if (success) {
    assert.equal(result.status, 0, `${program} ${args.join(" ")}\n${result.stdout}\n${result.stderr}`);
  }
  return result;
}

const root = mkdtempSync(join(tmpdir(), "tsuzuri-com-objects-"));
try {
  const fixture = join(repository, "tests/fixtures/com_objects");
  const hostSource = join(repository, "tests/com_objects_host.c");
  const objExt = process.platform === "win32" ? "obj" : "o";
  const hostObj = join(root, `host.${objExt}`);
  const hostCountingObj = join(root, `host-counting.${objExt}`);
  execute(clang, [...hostCompileFlags(), "-O1", "-c", hostSource, "-o", hostObj]);
  execute(clang, [...hostCompileFlags(), "-O1", "-DTZOBJ_COUNTING", "-c", hostSource, "-o", hostCountingObj]);

  const exeSuffix = process.platform === "win32" ? ".exe" : "";
  for (const opt of ["-O0", "-O3"]) {
    const exe = join(root, `com-obj${opt}${exeSuffix}`);
    execute(compiler, ["build", fixture, "--no-cache", opt, "--link", hostObj, "-o", exe]);
    const res = execute(exe, [], false, { TSUZURI_MAXPROCS: "1" });
    assert.equal(res.status, 42, `${opt} expected exit 42:\n${res.stdout}\n${res.stderr}`);

    // Counting build links `hostCountingObj`, whose atexit handler asserts `live == 0` and `allocs == frees > 0`.
    const countingExe = join(root, `com-obj-counting${opt}${exeSuffix}`);
    execute(compiler, [
      "build",
      fixture,
      "--no-cache",
      opt,
      "--allocator",
      "counting",
      "--link",
      hostCountingObj,
      "-o",
      countingExe,
    ]);
    const countRes = execute(countingExe, [], false, { TSUZURI_MAXPROCS: "1" });
    assert.equal(countRes.status, 42, `counting ${opt} expected exit 42:\n${countRes.stdout}\n${countRes.stderr}`);
    console.log(`com objects (Phases 1-3): native ${opt} + counting (live == 0) passed`);
  }

  // `--trap-mode return` must keep COM vtable entries free of hidden `%tz.context` parameters.
  const trapRetDir = join(root, "trap-ret");
  mkdirSync(trapRetDir, { recursive: true });
  writeFileSync(
    join(trapRetDir, "Main.tz"),
    [
      "@trusted",
      'extern interface IEmpty : Com.IUnknown "11111111-2222-3333-4444-555555555555" {}',
      "export def make_and_drop :: i32 -> i32 = \\x ->",
      "    let m = IEmpty.Methods {}",
      "    let o: IEmpty = Com.object 0 m",
      "    let _ = Com.clone (ref o)",
      "    x",
    ].join("\n") + "\n",
  );
  const trapRetIr = join(root, "com-obj-trap-return.ll");
  execute(compiler, [
    "build",
    trapRetDir,
    "--no-cache",
    "-O0",
    "--emit",
    "llvm",
    "--trap-mode",
    "return",
    "-o",
    trapRetIr,
  ]);
  const trapIrText = readFileSync(trapRetIr, "utf8");
  const comDefLines = trapIrText
    .split(/\r?\n/)
    .filter((line) => line.startsWith("define ") && line.includes("@tz.com."));
  assert.ok(comDefLines.length > 0, "expected @tz.com.* definitions in --trap-mode return IR");
  for (const line of comDefLines) {
    assert.ok(!line.includes("%tz.context"), `COM vtable entry must not take %tz.context: ${line}`);
  }

  for (const opt of ["-O0", "-O3"]) {
    execute(compiler, ["test", fixture, opt, "--link", hostObj], true, {
      TSUZURI_MAXPROCS: "1",
    });
  }

  // GD36 B: failed E_POINTER calls must zero non-NULL `[out]` interface pointers
  // (NULL record, NULL buffer with length 1, negative buffer length) and reject NULL `out`.
  const gd36Dir = join(root, "gd36-out-null");
  mkdirSync(gd36Dir, { recursive: true });
  writeFileSync(
    join(gd36Dir, "Main.tz"),
    [
      "@c_layout",
      "record Probe { x: i32 }",
      "@trusted",
      'extern interface IOutProbe : Com.IUnknown "6c3f6a52-9b0d-4e7a-8f21-5d6c7b8a9e08" {',
      "    from_record :: ref Probe -> Result<IOutProbe, i32>",
      "    @count(1, i32)",
      "    from_buf :: ref [i32] -> Result<IOutProbe, i32>",
      "}",
      '@trusted extern "gd36_check_out_null" def gd36_check_out_null :: ref IOutProbe -> i32',
      "def on_from_record :: ref IOutProbe -> i64 -> ref Probe -> Result<IOutProbe, i32> = \\self _tok _p ->",
      "    Ok (Com.clone self)",
      "def on_from_buf :: ref IOutProbe -> i64 -> ref [i32] -> Result<IOutProbe, i32> = \\self _tok _xs ->",
      "    Ok (Com.clone self)",
      "def main :: unit -> i32 = \\() ->",
      "    let m = IOutProbe.Methods { from_record: FnPtr.of on_from_record, from_buf: FnPtr.of on_from_buf }",
      "    let o: IOutProbe = Com.object 1 m",
      "    gd36_check_out_null (ref o)",
    ].join("\n") + "\n",
  );
  const gd36HostC = join(root, "gd36_host.c");
  writeFileSync(
    gd36HostC,
    [
      "#include <stdint.h>",
      "#include <stddef.h>",
      "#define E_POINTER_HR ((int32_t)0x80004003u)",
      "typedef struct { int32_t x; } Probe;",
      "typedef struct IOutProbe IOutProbe;",
      "typedef struct IOutProbeVtbl {",
      "    int32_t (*QueryInterface)(IOutProbe *self, const void *riid, void **ppv);",
      "    uint32_t (*AddRef)(IOutProbe *self);",
      "    uint32_t (*Release)(IOutProbe *self);",
      "    int32_t (*from_record)(IOutProbe *self, const Probe *p, IOutProbe **out);",
      "    int32_t (*from_buf)(IOutProbe *self, const int32_t *xs, int32_t len, IOutProbe **out);",
      "} IOutProbeVtbl;",
      "struct IOutProbe { const IOutProbeVtbl *lpVtbl; };",
      "int32_t gd36_check_out_null(IOutProbe *obj) {",
      "    IOutProbe *out = (IOutProbe *)(uintptr_t)0x10;",
      "    if (obj->lpVtbl->from_record(obj, NULL, &out) != E_POINTER_HR || out != NULL) return 1;",
      "    out = (IOutProbe *)(uintptr_t)0x10;",
      "    if (obj->lpVtbl->from_buf(obj, NULL, 1, &out) != E_POINTER_HR || out != NULL) return 2;",
      "    int32_t vals[2] = { 1, 2 };",
      "    out = (IOutProbe *)(uintptr_t)0x10;",
      "    if (obj->lpVtbl->from_buf(obj, vals, -1, &out) != E_POINTER_HR || out != NULL) return 3;",
      "    Probe p = { 7 };",
      "    if (obj->lpVtbl->from_record(obj, &p, NULL) != E_POINTER_HR) return 4;",
      "    if (obj->lpVtbl->from_buf(obj, vals, 2, NULL) != E_POINTER_HR) return 5;",
      "    out = NULL;",
      "    if (obj->lpVtbl->from_record(obj, &p, &out) != 0 || out == NULL) return 6;",
      "    out->lpVtbl->Release(out);",
      "    out = NULL;",
      "    if (obj->lpVtbl->from_buf(obj, vals, 2, &out) != 0 || out == NULL) return 7;",
      "    out->lpVtbl->Release(out);",
      "    return 0;",
      "}",
    ].join("\n") + "\n",
  );
  const gd36HostObj = join(root, `gd36_host.${objExt}`);
  execute(clang, [...hostCompileFlags(), "-O1", "-c", gd36HostC, "-o", gd36HostObj]);
  for (const opt of ["-O0", "-O3"]) {
    const exe = join(root, `gd36-out-null${opt}${exeSuffix}`);
    execute(compiler, ["build", gd36Dir, "--no-cache", opt, "--link", gd36HostObj, "-o", exe]);
    const res = execute(exe, [], false, { TSUZURI_MAXPROCS: "1" });
    assert.equal(res.status, 0, `gd36 ${opt} expected exit 0:\n${res.stdout}\n${res.stderr}`);
  }
  console.log("com objects (GD36 B): E_POINTER zeroes [out] interface pointer at -O0 and -O3");

  // WASM target reaching `Com.object` is rejected with `E1008` (`abi_native_only`).
  const wasmOut = join(root, "com-obj.wasm");
  const wasmRes = execute(
    compiler,
    ["build", fixture, "--no-cache", "--target", "wasm32", "--json", "-o", wasmOut],
    false,
  );
  assert.notEqual(wasmRes.status, 0);
  assert.match(wasmRes.stderr, /"code":"E1008"/);
  assert.match(wasmRes.stderr, /"kind":"abi_native_only"/);
  console.log("com objects: all E2E cases passed.");
} finally {
  rmSync(root, { recursive: true, force: true, maxRetries: 10, retryDelay: 200 });
}
