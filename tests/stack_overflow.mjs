// E14 Phase 3: native executables of programs that can recurse report a stack overflow themselves.
// Usage: node tests/stack_overflow.mjs [path/to/tsuzuri]
import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";

const isWindows = process.platform === "win32";
const isLinux = process.platform === "linux";
const exeExt = isWindows ? ".exe" : "";
const compiler = resolve(process.argv[2] ?? `target/release/tsuzuri${exeExt}`);
const clang = process.env.TSUZURI_CLANG ?? "clang";
const root = mkdtempSync(join(tmpdir(), "tsuzuri-stack-overflow-"));
const report = "trap: stack overflow";

function execute(program, args, success = true, environment = {}) {
  const result = spawnSync(program, args, { encoding: "utf8", timeout: 300_000, maxBuffer: 8 * 1024 * 1024, env: { ...process.env, ...environment } });
  assert.ifError(result.error);
  if (success) assert.equal(result.status, 0, `${program} ${args.join(" ")}\n${result.stdout}\n${result.stderr}`);
  return result;
}

function project(name, source) {
  const directory = join(root, name);
  mkdirSync(directory);
  writeFileSync(join(directory, "Main.tz"), source);
  return directory;
}

// The multiplication keeps the recursion non-tail, so LLVM cannot turn it into a loop.
const depth = "def rec depth :: i64 -> i64\nfn rec depth n = if n == 0 then 0 else depth (n - 1) * 3 + n\n\n";
// PM36: the remainder keeps every value small, so the result does not depend on how an overflow of i64 behaves.
const walk = "def rec walk :: i64 -> i64\nfn rec walk n = if n == 0 then 0 else (walk (n - 1) * 3 + n) % 1000003\n\n";
const walkReference = (calls) => {
  let value = 0;
  for (let n = 1; n <= calls; n++) value = (value * 3 + n) % 1000003;
  return String(value);
};
const largeTable = "def table :: i64 -> [i64; 8000] = \\seed -> FixedArray.init (\\k -> k * seed % 1000)\n\n";
const largeRec = `${largeTable}def rec solve :: i64 -> i64 = \\level ->
    if level == 0 then 1
    else
        let a = table (level + 1)
        let b = table (level + 2)
        let c = table (level + 3)
        let d = table (level + 4)
        let e = table (level + 5)
        let f = table (level + 6)
        let g = table (level + 7)
        let at = solve (level - 1) % 8000
        a[at] + b[at] + c[at] + d[at] + e[at] + f[at] + g[at] + level

def main :: unit -> i32 = \\() ->
    IO.puts (solve 100)
    0
`;
const chainNames = ["a", "b", "c", "d", "e", "f", "g", "h", "i", "j", "k", "l", "m", "n"];
const largeChainFns = Array.from({ length: 12 }, (_, idx) => {
  const n = idx + 1;
  const lets = chainNames.map((v, k) => `    let ${v} = table (seed + ${k + 1})`).join("\n");
  const at = n < 12 ? `level${n + 1} (seed + 1) % 8000` : "seed % 8000";
  const sum = `${chainNames.map((v) => `${v}[at]`).join(" + ")} + seed`;
  return `def level${n} :: i64 -> i64 = \\seed ->\n${lets}\n    let at = ${at}\n    ${sum}\n`;
}).join("\n");
const largeChain = `${largeTable}${largeChainFns}\ndef main :: unit -> i32 = \\() ->\n    IO.puts (level1 1)\n    0\n`;
const projects = {
  deep: project("deep", `${depth}let result = depth 100000000\nresult\n`),
  // Four tzroutines, each on a stack of its own with a guard page (TZ02).
  routine: project("routine", `${depth}for i in 0 ..< 4 do\n    tzroutine {\n        let _r = depth (100000000 + (i as i64))\n    }\n0\n`),
  large_rec: project("large_rec", largeRec),
  large_chain: project("large_chain", largeChain),
  // PM36: a million calls need more than the 8 MiB of a thread, and less than the 256 MiB of the main thread.
  million: project("million", `${walk}IO.puts (walk 1000000)\n0\n`),
  million_manifest: project("million_manifest", `${walk}IO.puts (walk 1000000)\n0\n`),
  // PM36: 80,000 calls need more than 1 MiB (16 bytes a call at least), and less than the 8 MiB of a tzroutine that recurses.
  routine_walk: project("routine_walk", `${walk}tzroutine {\n    IO.puts (walk 80000)\n}\n0\n`),
  shallow: project("shallow", `${depth}let result = depth 20\nresult\n`),
  // PS02: a self call under `+` or `List.cons` jumps to the loop of its function.
  wrapped: project("wrapped", `def rec range :: own i64 -> own i64 -> [|i64|]
fn rec range a b = if a >= b then [||] else List.cons a (range (a + 1) b)

def rec sum :: ref [|i64|] -> i64
fn rec sum xs =
    match xs with
    | [||] -> 0
    | v :: rest -> v + sum (ref rest)

def main :: unit -> i32 = \\() ->
    let xs = range 0 1000000
    IO.puts (sum (ref xs))
    0
`),
  // PS21: mutual tail recursion (both scalar `even`/`odd` and shared-borrow state machine) runs
  // 10,000,000 rounds in constant stack inside 8 MiB at -O0 and -O3.
  mutual_10m: project("mutual_10m", `def rec even :: own i64 -> bool = \\n ->
    if n == 0 then true else odd (n - 1)
and odd :: own i64 -> bool = \\n ->
    if n == 0 then false else even (n - 1)

def rec borrow_a :: ref i64 -> own i64 -> own i64 -> i64 = \\k n acc ->
    if n == 0 then acc else borrow_b k (n - 1) (acc + (deref k))
and borrow_b :: ref i64 -> own i64 -> own i64 -> i64 = \\k n acc ->
    if n == 0 then acc else borrow_a k (n - 1) (acc + 1)

def main :: unit -> i32 = \\() ->
    let ok = even 10000000
    let step = 2
    let total = borrow_a (ref step) 10000000 0
    IO.puts (if ok then total else -1)
    0
`),
  hello: project("hello", "let value = 6 * 7\nvalue\n"),
  // GE23: indirect/closure-only recursion (no direct self-call) still gets the stack reservation
  // and `stack.c` overflow reporting on Linux, macOS, and Windows.
  knot: project("knot", `record Knot { f: Knot -> i64 -> i64 }

def step :: Knot -> i64 -> i64 = \\k n ->
    if n == 0 then 0 else (k.f k (n - 1) * 3 + n) % 1000003

def main :: unit -> i32 = \\() ->
    let k = Knot { f: step }
    IO.puts (k.f k 1000000)
    0
`),
  // GE23: explicit `--stack-size 64MiB` links `stack.c` even without recursion or indirect calls.
  explicit_stack: project("explicit_stack", `extern "ge23_rlimit_cur" def rlimit_cur :: unit -> i64

def main :: unit -> i32 = \\() ->
    IO.puts (rlimit_cur ())
    0
`),
  // GE23 Linux-only: maps a 1-page blocker below SP before deep recursion to exercise refused_growth.
  refused_growth: project("refused_growth", `${walk}extern "ge23_block_stack_growth" def block_stack_growth :: unit -> i64

def main :: unit -> i32 = \\() ->
    let mb = block_stack_growth ()
    if mb <= 0 then 2
    else
        IO.puts (walk 1000000)
        0
`),
  // GE23 Linux-only: secondary pthread faults on an unmapped address inside main thread's stack range.
  secondary_fault: project("secondary_fault", `${walk}extern "ge23_secondary_thread_fault" def secondary_fault :: unit -> i64

def main :: unit -> i32 = \\() ->
    let _ = walk 10
    let _ = secondary_fault ()
    0
`),
  foreign: project("foreign", `${depth}extern "e14_crash" def crash :: i64 -> i64\n\ncrash (depth 4)\n`),
  signals: project("signals", `${depth}extern "e14_signal" def signal :: i64 -> i64\n\nsignal (depth 4)\n`),
  library: project("library", `${depth}export def deep :: i64 -> i64\nfn deep n = depth n\n`),
};
writeFileSync(join(projects.million_manifest, "Tsuzuri.toml"), '[package]\nname = "million-manifest"\nversion = "0.1.0"\n\n[stack]\nmain = "8MiB"\n');
const host = join(root, "host.c");
writeFileSync(host, `#if defined(__linux__) && !defined(_GNU_SOURCE)
#define _GNU_SOURCE
#endif
#include <signal.h>
#include <stdint.h>
#include <stdlib.h>
#include <string.h>
#if defined(__linux__)
#include <pthread.h>
#include <sys/mman.h>
#include <sys/resource.h>
#include <unistd.h>
#endif
int64_t e14_crash(int64_t value) {
    *(volatile int *)0 = (int)value;
    return 0;
}
int64_t e14_signal(int64_t value) {
    const char *mode = getenv("TSUZURI_TEST_SIGNAL");
    raise(mode && strcmp(mode, "bus") == 0 ? SIGBUS : SIGSEGV);
    return value;
}
#if defined(__linux__)
int64_t ge23_rlimit_cur(void) {
    struct rlimit lim;
    if (getrlimit(RLIMIT_STACK, &lim) != 0) return -1;
    return lim.rlim_cur == RLIM_INFINITY ? -2 : (int64_t)lim.rlim_cur;
}
int64_t ge23_block_stack_growth(void) {
    long page = sysconf(_SC_PAGESIZE);
    if (page <= 0) page = 4096;
    uintptr_t sp = (uintptr_t)__builtin_frame_address(0);
    uintptr_t mask = ~((uintptr_t)page - 1u);
    for (uintptr_t mb = 6; mb <= 12; mb += 2) {
        uintptr_t target = (sp - mb * 1024u * 1024u) & mask;
        void *p = mmap((void *)target, (size_t)page, PROT_READ | PROT_WRITE,
                       MAP_PRIVATE | MAP_ANONYMOUS | MAP_FIXED_NOREPLACE, -1, 0);
        if (p == (void *)target) {
            *(volatile char *)p = 1;
            return (int64_t)mb;
        }
    }
    return -1;
}
static void *ge23_fault_worker(void *arg) {
    long page = sysconf(_SC_PAGESIZE);
    if (page <= 0) page = 4096;
    /* Unmap the bottom two pages while keeping the top page mapped as a non-VM_GROWSDOWN VMA
       so find_vma(arg) does not expand the main thread's VM_GROWSDOWN stack VMA and delivers
       a genuine SEGV_MAPERR inside the main thread's stack reservation. */
    (void)munmap(arg, (size_t)page * 2u);
    volatile char *target = (volatile char *)arg;
    return (void *)(uintptr_t)*target;
}
int64_t ge23_secondary_thread_fault(void) {
    long page = sysconf(_SC_PAGESIZE);
    if (page <= 0) page = 4096;
    size_t span = (size_t)page * 3u;
    uintptr_t sp = (uintptr_t)__builtin_frame_address(0);
    uintptr_t mask = ~((uintptr_t)page - 1u);
    void *probe = NULL;
    for (uintptr_t mb = 32; mb <= 128; mb += 2) {
        uintptr_t candidate = (sp - mb * 1024u * 1024u) & mask;
        void *p = mmap((void *)candidate, span, PROT_NONE,
                       MAP_PRIVATE | MAP_ANONYMOUS | MAP_FIXED_NOREPLACE, -1, 0);
        if (p == (void *)candidate) {
            probe = p;
            break;
        }
    }
    if (probe == NULL) return -1;
    pthread_t thread;
    if (pthread_create(&thread, NULL, ge23_fault_worker, probe) != 0) {
        munmap(probe, span);
        return -1;
    }
    void *ignored = NULL;
    (void)pthread_join(thread, &ignored);
    return 0;
}
#else
int64_t ge23_rlimit_cur(void) { return 0; }
#endif
`);
const hostObject = join(root, "host.o");
if (!isWindows) {
  execute(clang, ["-c", ...(isLinux ? ["-pthread"] : []), host, "-o", hostObject]);
}

const aborted = (result) => isWindows ? (result.status >>> 0) === 0xc00000fd : result.signal === "SIGABRT";
const invalidAccess = (result) => ["SIGSEGV", "SIGBUS"].includes(result.signal);
const symbols = (file) => execute("nm", ["-u", file]).stdout;
// Only the soft limit: Linux raises it to the size of --stack-size, as far as the hard limit allows (PM36).
const executeWith8MiBStack = (command, args) =>
  isWindows
    ? execute(command, args, false)
    : execute("/bin/sh", ["-c", 'ulimit -S -s 8192 && exec "$0" "$@"', command, ...args], false);
let cases = 0;

try {
  if (isLinux) {
    const kernel = execute("uname", ["-r"]).stdout.trim();
    let mmapRndBits = "unavailable";
    try {
      mmapRndBits = readFileSync("/proc/sys/vm/mmap_rnd_bits", "utf8").trim();
    } catch {
      // /proc may be absent in restricted containers.
    }
    console.log(`stack_overflow (linux ${process.arch}): kernel=${kernel} vm.mmap_rnd_bits=${mmapRndBits}`);
  }
  for (const optimization of ["-O0", "-O3"]) {
    // A deep recursion on the main thread, large local frames (GB28), and tzroutines: the report, then abort/fail-fast.
    for (const name of ["deep", "routine", "large_rec", "large_chain"]) {
      const program = join(root, `${name}${optimization}${exeExt}`);
      // PM36: the large frames overflow 8 MiB and fit in the default 256 MiB, so their builds ask for 8 MiB.
      const large = name === "large_rec" || name === "large_chain";
      execute(compiler, ["build", projects[name], optimization, ...(large ? ["--stack-size", "8MiB"] : []), "-o", program]);
      const result = large ? executeWith8MiBStack(program, []) : execute(program, [], false);
      assert.ok(aborted(result), `${name} ${optimization}: ${result.signal} ${result.status}`);
      assert.match(result.stderr, new RegExp(`^${report}\\r?\\n`), `${name} ${optimization}`);
      // Every tzroutine that overflows may write it before the first fault ends the process.
      if (name !== "routine") assert.equal(result.stderr.split(report).length, 2, `${name} ${optimization}: the report is written once`);
      cases++;
    }

    // PM36: the main thread reserves 256 MiB by default, also where the limit of the shell is 8 MiB. The 8 MiB
    // of the manifest's [stack] bring the overflow back, and --stack-size takes precedence over the manifest.
    const million = join(root, `million${optimization}${exeExt}`);
    execute(compiler, ["build", projects.million, optimization, "-o", million]);
    const completed = executeWith8MiBStack(million, []);
    assert.equal(completed.status, 0, `million ${optimization}: ${completed.signal} ${completed.status}\n${completed.stderr}`);
    assert.equal(completed.stdout.split(/\r?\n/)[0], walkReference(1_000_000), `million ${optimization}`);
    cases++;
    const manifest = join(root, `million_manifest${optimization}${exeExt}`);
    execute(compiler, ["build", projects.million_manifest, optimization, "-o", manifest]);
    const limited = executeWith8MiBStack(manifest, []);
    assert.ok(aborted(limited), `million_manifest ${optimization}: ${limited.signal} ${limited.status}`);
    assert.match(limited.stderr, new RegExp(`^${report}\\r?\\n`), `million_manifest ${optimization}`);
    cases++;
    execute(compiler, ["build", projects.million_manifest, optimization, "--stack-size", "256MiB", "-o", manifest]);
    const raised = executeWith8MiBStack(manifest, []);
    assert.equal(raised.status, 0, `million_manifest --stack-size ${optimization}: ${raised.signal} ${raised.status}\n${raised.stderr}`);
    assert.equal(raised.stdout.split(/\r?\n/)[0], walkReference(1_000_000), `million_manifest --stack-size ${optimization}`);
    cases++;
    // PM36: a tzroutine that recurses has 8 MiB by default, and the 1 MiB of --tzroutine-stack-size overflow.
    const routineWalk = join(root, `routine_walk${optimization}${exeExt}`);
    execute(compiler, ["build", projects.routine_walk, optimization, "-o", routineWalk]);
    assert.equal(execute(routineWalk, []).stdout.split(/\r?\n/)[0], walkReference(80_000), `routine_walk ${optimization}`);
    cases++;
    execute(compiler, ["build", projects.routine_walk, optimization, "--tzroutine-stack-size", "1MiB", "-o", routineWalk]);
    const routineLimited = execute(routineWalk, [], false);
    assert.ok(aborted(routineLimited), `routine_walk 1MiB ${optimization}: ${routineLimited.signal} ${routineLimited.status}`);
    assert.match(routineLimited.stderr, new RegExp(`^${report}\\r?\\n`), `routine_walk 1MiB ${optimization}`);
    cases++;

    // GE23: indirect/closure-only recursion (`Knot`) gets the 256 MiB reservation and reports
    // `trap: stack overflow` when exhausted under `--stack-size 8MiB`.
    const knot = join(root, `knot${optimization}${exeExt}`);
    execute(compiler, ["build", projects.knot, optimization, "-o", knot]);
    if (!isWindows) {
      assert.match(symbols(knot), /sigaltstack/, `knot ${optimization} links stack.c`);
      assert.match(symbols(knot), /sigaction/, `knot ${optimization} links stack.c`);
    }
    const knotOk = executeWith8MiBStack(knot, []);
    assert.equal(knotOk.status, 0, `knot ${optimization}: ${knotOk.signal} ${knotOk.status}\n${knotOk.stderr}`);
    assert.equal(knotOk.stdout.split(/\r?\n/)[0], walkReference(1_000_000), `knot ${optimization}`);
    cases++;
    const knotSmall = join(root, `knot_8m${optimization}${exeExt}`);
    execute(compiler, ["build", projects.knot, optimization, "--stack-size", "8MiB", "-o", knotSmall]);
    const knotOverflow = executeWith8MiBStack(knotSmall, []);
    assert.ok(aborted(knotOverflow), `knot 8MiB ${optimization}: ${knotOverflow.signal} ${knotOverflow.status}`);
    assert.match(knotOverflow.stderr, new RegExp(`^${report}\\r?\\n`), `knot 8MiB ${optimization}`);
    cases++;

    if (!isWindows) {
      // GE23: explicit `--stack-size 64MiB` links `stack.c` even without recursion or indirect calls.
      const explicitStack = join(root, `explicit_stack${optimization}`);
      execute(compiler, ["build", projects.explicit_stack, optimization, "--stack-size", "64MiB", "--link", hostObject, "-o", explicitStack]);
      assert.match(symbols(explicitStack), /sigaltstack/, `explicit_stack ${optimization} links stack.c`);
      const explicitRun = executeWith8MiBStack(explicitStack, []);
      assert.equal(explicitRun.status, 0, `explicit_stack ${optimization}: ${explicitRun.stderr}`);
      if (isLinux) {
        const cur = Number(explicitRun.stdout.trim());
        assert.ok(cur === -2 || cur >= 64 * 1024 * 1024, `explicit_stack ${optimization} expected >=64MiB, got ${cur}`);
      }
      cases++;
    }

    if (isLinux) {
      // GE23 Linux Case 1: hard limit (16 MiB) caps the raised soft limit and overflows with `trap: stack overflow`.
      const hardLimited = execute(
        "/bin/sh",
        ["-c", 'ulimit -H -s 16384 && ulimit -S -s 8192 && exec "$0"', million],
        false,
      );
      assert.ok(aborted(hardLimited), `hard limit ${optimization}: ${hardLimited.signal} ${hardLimited.status}`);
      assert.match(hardLimited.stderr, new RegExp(`^${report}\\r?\\n`), `hard limit ${optimization}`);
      cases++;

      // GE23 Linux Case 2: refused growth (blocker page below SP) reports `trap: stack overflow`, not silent SIGSEGV.
      const refusedExe = join(root, `refused_growth${optimization}`);
      execute(compiler, ["build", projects.refused_growth, optimization, "--link", hostObject, "-o", refusedExe]);
      const refused = executeWith8MiBStack(refusedExe, []);
      assert.ok(aborted(refused), `refused_growth ${optimization}: ${refused.signal} ${refused.status}\n${refused.stderr}`);
      assert.match(refused.stderr, new RegExp(`^${report}\\r?\\n`), `refused_growth ${optimization}`);
      cases++;

      // GE23 Linux Case 3: secondary pthread faulting in main thread's unmapped stack range dies with SIGSEGV
      // and must NOT falsely report `trap: stack overflow`.
      const secondaryExe = join(root, `secondary_fault${optimization}`);
      execute(compiler, ["build", projects.secondary_fault, optimization, "--link", hostObject, "-l", "pthread", "-o", secondaryExe]);
      const secondary = executeWith8MiBStack(secondaryExe, []);
      assert.equal(secondary.signal, "SIGSEGV", `secondary_fault ${optimization}: ${secondary.signal} ${secondary.status}\n${secondary.stderr}`);
      assert.doesNotMatch(secondary.stderr, /stack overflow/, `secondary_fault ${optimization} falsely reported stack overflow`);
      cases++;
    }

    // The same program stays correct when it does not overflow, and `run` names the cause.
    const shallow = join(root, `shallow${optimization}${exeExt}`);
    execute(compiler, ["build", projects.shallow, optimization, "-o", shallow]);
    assert.equal(execute(shallow, []).status, 0);
    cases++;
    // PS02: 1,000,000 rounds of the wrapped self calls run in one frame (the sum of 0..999999). PM36: in 8 MiB,
    // which does not hold a frame for each round as the default 256 MiB would.
    const wrapped = join(root, `wrapped${optimization}${exeExt}`);
    execute(compiler, ["build", projects.wrapped, optimization, "--stack-size", "8MiB", "-o", wrapped]);
    const summed = executeWith8MiBStack(wrapped, []);
    assert.equal(summed.status, 0, `wrapped ${optimization}: ${summed.signal} ${summed.status}\n${summed.stderr}`);
    assert.equal(summed.stdout.trim(), "499999500000");
    cases++;
    // PS21: 10,000,000 mutual tail rounds (scalar and shared-borrow) run in constant stack within 8 MiB.
    const mutual10m = join(root, `mutual_10m${optimization}${exeExt}`);
    execute(compiler, ["build", projects.mutual_10m, optimization, "--stack-size", "8MiB", "-o", mutual10m]);
    const mutualRes = executeWith8MiBStack(mutual10m, []);
    assert.equal(mutualRes.status, 0, `mutual_10m ${optimization}: ${mutualRes.signal} ${mutualRes.status}\n${mutualRes.stderr}`);
    assert.equal(mutualRes.stdout.trim(), "15000000");
    cases++;
    const run = execute(compiler, ["run", projects.deep, optimization], false);
    assert.equal(run.status, 1);
    assert.match(run.stderr, /E2005.*stack overflow: the stack was exhausted by deep recursion or large local values; reduce the recursion depth, use a loop, or keep large arrays on the heap/s);
    assert.doesNotMatch(run.stderr, /probably/);
    cases++;
    const runChain = executeWith8MiBStack(compiler, ["run", projects.large_chain, optimization, "--stack-size", "8MiB"]);
    assert.equal(runChain.status, 1);
    assert.match(runChain.stderr, /E2005.*stack overflow: the stack was exhausted by deep recursion or large local values/s);
    assert.doesNotMatch(runChain.stderr, /probably/);
    cases++;
    // B10: the JSON diagnostic carries the trap, a stack overflow without a site or frames.
    const json = execute(compiler, ["run", projects.deep, optimization, "--json"], false);
    assert.equal(json.status, 1);
    const line = json.stderr.split("\n").find((text) => text.includes('"code":"E2005"'));
    assert.ok(line, json.stderr);
    assert.deepEqual(JSON.parse(line).trap, { kind: "stack overflow", site: 0, frames: [] });
    cases++;

    // A debug executable keeps its report (its own object, without debug information).
    const debug = join(root, `debug${optimization}${exeExt}`);
    execute(compiler, ["build", projects.deep, optimization, "-g", "-o", debug]);
    const crashed = execute(debug, [], false);
    assert.ok(aborted(crashed));
    assert.match(crashed.stderr, new RegExp(`^${report}\\r?\\n`));
    cases++;

    if (!isWindows) {
      // Only programs that can recurse carry the handler; objects never do (a host keeps its own signals).
      const hello = join(root, `hello${optimization}`);
      execute(compiler, ["build", projects.hello, optimization, "-o", hello]);
      assert.doesNotMatch(symbols(hello), /sigaltstack|sigaction/);
      assert.match(symbols(join(root, `deep${optimization}`)), /sigaltstack/);
      assert.match(symbols(join(root, `deep${optimization}`)), /sigaction/);
      const object = join(root, `library${optimization}.o`);
      execute(compiler, ["build", projects.library, "--emit", "object", optimization, "-o", object]);
      assert.doesNotMatch(symbols(object), /sigaltstack|sigaction/);
      cases++;

      // A fault that is not a stack overflow is not reported as one, and `run` keeps the signal-based inference.
      const foreign = join(root, `foreign${optimization}`);
      execute(compiler, ["build", projects.foreign, optimization, "--link", hostObject, "-o", foreign]);
      assert.match(symbols(foreign), /sigaction/);
      const fault = execute(foreign, [], false);
      assert.ok(invalidAccess(fault));
      assert.doesNotMatch(fault.stderr, /stack overflow/);
      cases++;
      const inferred = execute(compiler, ["run", projects.foreign, optimization, "--link", hostObject], false);
      assert.equal(inferred.status, 1);
      assert.match(inferred.stderr, /E2005.*the stack was probably exhausted by deep recursion or large local values/s);
      cases++;

      const signals = join(root, `signals${optimization}`);
      execute(compiler, ["build", projects.signals, optimization, "--link", hostObject, "-o", signals]);
      assert.match(symbols(signals), /sigaction/);
      for (const [mode, expected] of [["segv", "SIGSEGV"], ["bus", "SIGBUS"]]) {
        const result = execute(signals, [], false, { TSUZURI_TEST_SIGNAL: mode });
        assert.equal(result.signal, expected, `${optimization} ${mode}: ${result.signal} ${result.status}`);
        assert.doesNotMatch(result.stderr, /stack overflow/);
        cases++;
      }
    }
  }
  console.log(`stack_overflow: ${cases} cases`);
} finally {
  rmSync(root, { recursive: true, force: true });
}
