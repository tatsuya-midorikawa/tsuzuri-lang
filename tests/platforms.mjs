import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
import { existsSync, mkdirSync, mkdtempSync, readFileSync, readdirSync, rmSync, statSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import * as path from 'node:path';
import { fileURLToPath } from 'node:url';
import { assertCompilerVersion, assertSupportedHost, compilerBinaries, platforms, prebuiltBinaries, mingwChecksums, repository, suffix } from '../scripts/toolchain/bundle.mjs';
import { BINARIES, buildReleaseCompiler, placeReleaseCompiler } from '../scripts/toolchain/release-compiler.mjs';
import { debuggerChecksums, workspaceCompilerVersion } from '../vsc/scripts/toolchain.mjs';
import { parseFeatureArgs, parseShard, selectShard, suiteNames } from './features.mjs';

const hosts = ['darwin-arm64', 'linux-arm64', 'linux-x64', 'win32-arm64', 'win32-x64'];
assert.deepEqual([...Object.keys(platforms), ...Object.keys(mingwChecksums)].sort(), hosts);
assert.deepEqual(Object.keys(debuggerChecksums).sort(), hosts.filter(host => host !== 'win32-arm64'));

for (const host of hosts) assert.doesNotThrow(() => assertSupportedHost(host));
assert.doesNotThrow(() => assertCompilerVersion('tsuzuri 2026.12.19+stable.1', 'tsuzuri 2026.12.19+stable.1'));
assert.throws(() => assertCompilerVersion('tsuzuri 2026.12.19+stable.1', 'tsuzuri 2026.12.14+stable.1'), /Bundled compiler version mismatch/);
assert.throws(() => assertCompilerVersion(undefined, 'tsuzuri 2026.12.19+stable.1'), /expected missing/);
const cargoVersion = /^version[ \t]*=[ \t]*"([^"]+)"/m.exec(readFileSync(new URL('../Cargo.toml', import.meta.url), 'utf8'))?.[1];
assert.equal(await workspaceCompilerVersion(), `tsuzuri ${cargoVersion}`);
assert.throws(() => assertCompilerVersion(`tsuzuri ${cargoVersion}`, 'tsuzuri 0.0.0+stale.1'), /Bundled compiler version mismatch/);
for (const host of ['darwin-x64', 'win32-ia32', 'linux-riscv64', 'freebsd-x64', 'android-arm64', 'toString', '__proto__']) {
  assert.throws(() => assertSupportedHost(host), { message: `Unsupported toolchain host: ${host}. Supported hosts: ${hosts.join(', ')}.` });
}
for (const [script, flags] of [
  ['package', []], ['package', ['--verify']], ['package', ['--scan']],
  ['toolchain', []], ['toolchain', ['--verify']], ['toolchain', ['--resources']],
  ['test-extension', []], ['test-extension', ['--installed']],
]) {
  const url = new URL(`../vsc/scripts/${script}.mjs`, import.meta.url);
  const result = spawnSync(process.execPath, ['--input-type=module', '-e', `
    Object.defineProperty(process, 'platform', { value: 'darwin' });
    Object.defineProperty(process, 'arch', { value: 'x64' });
    process.argv = [process.execPath, ${JSON.stringify(fileURLToPath(url))}, ...${JSON.stringify(flags)}];
    await import(${JSON.stringify(url.href)});
  `], { encoding: 'utf8', timeout: 30_000 });
  assert.ifError(result.error);
  assert.equal(result.status, 1, `${script} ${flags.join(' ')}: ${result.stdout}\n${result.stderr}`);
  assert.ok(result.stderr.includes(`Unsupported toolchain host: darwin-x64. Supported hosts: ${hosts.join(', ')}.`), result.stderr);
}

const bundleUrl = new URL('../scripts/toolchain/bundle.mjs', import.meta.url);
const mismatchedClang = spawnSync(process.execPath, ['--input-type=module', '-e', `
  import assert from 'node:assert/strict';
  import childProcess from 'node:child_process';
  import { syncBuiltinESMExports } from 'node:module';
  import path from 'node:path';
  Object.defineProperty(process, 'platform', { value: 'darwin' });
  Object.defineProperty(process, 'arch', { value: 'arm64' });
  process.env.LLVM_PREFIX = path.resolve('must-not-be-used');
  childProcess.execFileSync = (command, args) => {
    if (command === 'rustc') return 'host: aarch64-apple-darwin\\n';
    if (args[0] === '--version') return 'clang version 21.1.8\\n';
    if (args[0] === '-dumpmachine') return 'x86_64-apple-darwin27.0.0\\n';
    throw new Error('Unexpected native tool execution');
  };
  syncBuiltinESMExports();
  const { bundle } = await import(${JSON.stringify(bundleUrl.href)});
  await assert.rejects(bundle(path.resolve('must-not-be-created')), {
    message: 'The macOS toolchain requires an Apple Silicon (ARM64) Clang; got x86_64-apple-darwin27.0.0.',
  });
`], { encoding: 'utf8', timeout: 30_000 });
assert.ifError(mismatchedClang.error);
assert.equal(mismatchedClang.status, 0, mismatchedClang.stderr);

// G49: with prebuilt binaries, the bundle runs neither `cargo build --release` nor the `rustc` of the launcher, and an
// incomplete directory is an error instead of a silent build.
const scratch = mkdtempSync(path.join(tmpdir(), 'tsuzuri-platforms-'));
try {
  const prebuilt = path.join(scratch, 'prebuilt');
  const bin = path.join(scratch, 'bin');
  mkdirSync(prebuilt);
  mkdirSync(bin);
  const calls = [];
  const record = (command, args) => { calls.push([command, ...args]); return ''; };
  writeFileSync(path.join(prebuilt, `tsuzuri${suffix}`), 'compiler');
  await assert.rejects(prebuiltBinaries(prebuilt), { message: `TSUZURI_PREBUILT_TOOLCHAIN_BINS: ${path.join(prebuilt, `tsuzuri-clang${suffix}`)} is missing.` });
  writeFileSync(path.join(prebuilt, `tsuzuri-clang${suffix}`), 'launcher');
  assert.equal(await prebuiltBinaries(prebuilt), prebuilt);
  assert.equal(await prebuiltBinaries(''), null);
  await compilerBinaries(bin, prebuilt, record);
  assert.deepEqual(readdirSync(bin).sort(), [`tsuzuri${suffix}`, `tsuzuri-clang${suffix}`].sort());
  assert.equal(readFileSync(path.join(bin, `tsuzuri-clang${suffix}`), 'utf8'), 'launcher');
  assert.deepEqual(calls, [[path.join(bin, `tsuzuri${suffix}`), '--version']]);
  calls.length = 0;
  // Without prebuilt binaries both are built; the copy of the release binary fails where none was built, after `cargo` ran.
  await compilerBinaries(path.join(scratch, 'absent'), null, record, false).catch(() => {});
  assert.deepEqual(calls[0], ['cargo', 'build', '--release', '--locked']);
  calls.length = 0;
  // PB25: with PGO enabled, `scripts/build-pgo.mjs` builds the release compiler instead of a direct `cargo build`.
  await compilerBinaries(path.join(scratch, 'absent'), null, record, true).catch(() => {});
  assert.deepEqual(calls[0], [process.execPath, path.join(repository, 'scripts', 'build-pgo.mjs'), '--out', path.join(repository, 'target', 'release', `tsuzuri${suffix}`)]);
} finally {
  rmSync(scratch, { recursive: true, force: true });
}
const vscode = readFileSync(new URL('../.github/workflows/vscode.yml', import.meta.url), 'utf8');
const prebuiltKey = /^ +key: (vsc-compiler-\S+ .+)$/m.exec(vscode)?.[1] ?? '';
for (const input of ['matrix.target', 'steps.rust-id.outputs.hash', "'Cargo.toml'", "'Cargo.lock'", "'build.rs'", "'src/**'", "'crates/**'", "'std/**'", "'guide/**'",
  "'scripts/toolchain/**'", "'scripts/build-pgo.mjs'", "'benchmarks/build/generate.mjs'", "'benchmarks/lsp/client.mjs'", "'examples/**'", "'tests/fixtures/**'", "'.github/workflows/vscode.yml'"]) {
  assert.ok(prebuiltKey.includes(input), `the key of the prebuilt compiler lacks ${input}`);
}
assert.ok(/components:[^\n]*llvm-tools/.test(vscode), 'vscode.yml must install llvm-tools for PGO builds');
assert.ok(/TSUZURI_PGO:\s*'1'/.test(vscode), 'vscode.yml must enable TSUZURI_PGO for distribution builds');
// An inexact key would hand the bundle a compiler of other sources.
const restoreStep = vscode.slice(vscode.indexOf('actions/cache/restore@')).split(/^ {6}- /m)[0];
assert.ok(restoreStep.includes(prebuiltKey) && !restoreStep.includes('restore-keys'), 'the prebuilt compiler has restore-keys');

// GE13: one release compiler per host. Its cache key names every input of the build, as the key of the PGO compiler does.
const readRepository = name => readFileSync(new URL(`../${name}`, import.meta.url), 'utf8').replaceAll('\r\n', '\n');
const releaseAction = readRepository('.github/actions/release-compiler/action.yml');
const releaseKey = /^ +key: (release-compiler-\S+ .+)$/m.exec(releaseAction)?.[1] ?? '';
for (const input of ['inputs.target', 'steps.identity.outputs.hash', "'Cargo.toml'", "'Cargo.lock'", "'build.rs'", "'.cargo/**'", "'src/**'", "'crates/**'", "'std/**'", "'guide/**'",
  "'scripts/toolchain/clang.rs'", "'scripts/toolchain/release-compiler.mjs'", "'.github/actions/release-compiler/action.yml'"]) {
  assert.ok(releaseKey.includes(input), `the key of the release compiler lacks ${input}`);
}
assert.ok(!/^\s+restore-keys:/m.test(releaseAction), 'the release compiler has restore-keys');
for (const part of ['rustc -vV', '$RUSTFLAGS', 'ImageVersion', 'VCToolsVersion', 'WindowsSDKVersion']) {
  assert.ok(/^ +printf 'hash=.*$/m.exec(releaseAction)?.[0].includes(part), `the identity of the release compiler lacks ${part}`);
}
// A pull request bundles that compiler, without PGO. It must never be saved under the key of the PGO compiler.
const vscodeSteps = vscode.replaceAll('\r\n', '\n').split(/^ {6}- /m);
const plainStep = vscodeSteps.find(step => step.includes('uses: ./.github/actions/release-compiler')) ?? '';
assert.ok(plainStep.includes("github.event_name == 'pull_request' && steps.prebuilt.outputs.cache-hit != 'true'") && plainStep.includes('-C target-feature=+crt-static'),
  'vscode.yml must take the plain release compiler on a pull request only, with a static C runtime on Windows');
for (const step of vscodeSteps.filter(text => text.includes('actions/cache/save@') || text.startsWith('name: Compiler and launcher for the cache'))) {
  assert.ok(step.includes("github.event_name != 'pull_request'"), 'a pull request must not save the PGO compiler');
}
// A merge that changes an action starts the workflows that use it, and no other.
for (const [caller, files] of [['targets', ['targets', 'targets-host']], ['windows', ['windows', 'windows-host']], ['vscode', ['vscode']]]) {
  const used = files.flatMap(name => [...readRepository(`.github/workflows/${name}.yml`).matchAll(/uses: \.\/\.github\/actions\/(\S+)/g)].map(match => match[1]));
  const watched = [...readRepository(`.github/workflows/${caller}.yml`).matchAll(/^ {6}- \.github\/actions\/(\S+)\/\*\*$/gm)].map(match => match[1]);
  assert.deepEqual(watched.sort(), [...new Set(used)].sort(), `the paths of ${caller}.yml must list the actions that it uses`);
}
// The build must not run in Git Bash on Windows, whose PATH has another `link` before the MSVC linker.
const buildSteps = releaseAction.split(/^ {4}- /m).filter(step => step.includes('release-compiler.mjs --build'));
assert.deepEqual(buildSteps.map(step => [/runner\.os [!=]= 'Windows'/.exec(step)?.[0], /^ +shell: (\S+)$/m.exec(step)?.[1]]),
  [["runner.os != 'Windows'", 'bash'], ["runner.os == 'Windows'", 'pwsh']], 'the release compiler must be built in pwsh on Windows');
// The jobs of an artifact download get their executable bits back, and a job without a compiler fails instead of testing another one.
{
  const directory = mkdtempSync(path.join(tmpdir(), 'tsuzuri-release-compiler-'));
  try {
    const source = path.join(directory, 'source');
    const destination = path.join(directory, 'release');
    mkdirSync(source);
    const runs = [];
    const execute = (file, args) => { runs.push([file, ...args]); return 'tsuzuri 1.2.3\n'; };
    const built = path.join(directory, 'built');
    assert.throws(() => buildReleaseCompiler(built, execute, source), { code: 'ENOENT' });
    for (const name of BINARIES.slice(0, 2)) { writeFileSync(path.join(source, name), name); }
    runs.length = 0;
    buildReleaseCompiler(built, execute, source);
    assert.deepEqual(runs.map(([file, ...args]) => [file, args[0], args.at(-1)]),
      [['cargo', 'build', '--locked'], ['rustc', '--edition=2024', path.join(built, BINARIES[2])]]);
    assert.equal(runs[1].includes('target-feature=+crt-static'), process.platform === 'win32');
    assert.deepEqual(readdirSync(built).sort(), BINARIES.slice(0, 2).sort());
    for (const name of BINARIES.slice(0, 2)) { rmSync(path.join(source, name)); }
    runs.length = 0;
    for (const name of BINARIES) {
      assert.throws(() => placeReleaseCompiler(source, destination, execute), { message: `release-compiler: ${path.join(source, name)} is missing.` });
      writeFileSync(path.join(source, name), name, { mode: 0o644 });
    }
    assert.deepEqual(runs, []);
    assert.equal(placeReleaseCompiler(source, destination, execute), 'tsuzuri 1.2.3');
    assert.deepEqual(runs, [[path.join(destination, `tsuzuri${suffix}`), '--version']]);
    assert.deepEqual(readdirSync(destination).sort(), [`tsuzuri${suffix}`, `tz-fast-cc${suffix}`].sort());
    if (process.platform !== 'win32') {
      for (const file of [...BINARIES.map(name => path.join(source, name)), ...readdirSync(destination).map(name => path.join(destination, name))]) {
        assert.equal(statSync(file).mode & 0o777, 0o755, file);
      }
    }
  } finally {
    rmSync(directory, { recursive: true, force: true });
  }
}

/**
 * The workflow `NAME-host.yml` that NAME.yml calls once per host, in the form that the checks below read: each job has the hosts
 * of the caller as its matrix, and `inputs.host` is `matrix.host`.
 */
function hostWorkflow(name, callerHosts) {
  const caller = readRepository(`.github/workflows/${name}.yml`);
  assert.ok(caller.includes(`\n    uses: ./.github/workflows/${name}-host.yml\n`), `${name}.yml must call ${name}-host.yml`);
  const called = readRepository(`.github/workflows/${name}-host.yml`);
  // One release build per host: the jobs test the compiler of .github/actions/release-compiler.
  assert.ok(!/^[^#\n]*\bcargo build\b[^\n]*--release/m.test(called), `${name}-host.yml must take its release compiler from .github/actions/release-compiler`);
  const at = called.indexOf('\njobs:\n');
  assert.ok(at >= 0, `${name}-host.yml has no jobs`);
  return called.slice(0, at) + called.slice(at).replaceAll('inputs.host', 'matrix.host')
    .replace(/^  [A-Za-z0-9_-]+:$/gm, job => `${job}\n    host: [${callerHosts.join(', ')}]`);
}

const runners = {
  'darwin-arm64': 'macos-15',
  'linux-arm64': 'ubuntu-24.04-arm',
  'linux-x64': 'ubuntu-24.04',
  'win32-arm64': 'windows-11-arm',
  'win32-x64': 'windows-2022',
};
for (const [workflow, expected] of [
  ['targets', hosts.filter(host => !host.startsWith('win32-'))],
  ['windows', hosts.filter(host => host.startsWith('win32-'))],
  ['vscode', hosts],
]) {
  const source = readFileSync(new URL(`../.github/workflows/${workflow}.yml`, import.meta.url), 'utf8');
  const matrix = [...source.matchAll(/^\s+- os: (\S+)\r?\n\s+(?:host|target): (\S+)/gm)]
    .map(([, os, host]) => [host, os]).sort(([left], [right]) => left.localeCompare(right));
  assert.deepEqual(matrix, expected.map(host => [host, runners[host]]), workflow);
}
for (const name of ['Development', 'Publishing']) {
  const source = readFileSync(new URL(`../vsc/${name}.md`, import.meta.url), 'utf8');
  const documented = [...source.matchAll(/^\| `?((?:darwin|linux|win32)-[a-z0-9]+)`? \|/gm)].map(([, host]) => host).sort();
  assert.deepEqual(documented, hosts, name);
}

// G74: every suite of `tests/features.mjs`, WebAssembly `simd128` (`TSUZURI_TEST_WASM_SIMD=1` and `tests/wasm_simd.mjs`),
// and `wasm64` (`TSUZURI_TEST_WASM_TARGET=wasm64` and `tests/wasm_heap.mjs wasm64`) must run in CI without name drift.
function parseIntList(text) {
  if (!text) return [];
  return text.split(',').map(item => Number(item.trim())).filter(value => Number.isSafeInteger(value) && value > 0);
}

function parseStringList(text) {
  if (!text) return [];
  return text.split(',').map(item => item.trim().replace(/^['"]|['"]$/g, '')).filter(Boolean);
}

function parseJobMatrixCombos(jobText) {
  const hostList = parseStringList(/^\s+host:\s*\[([^\]]+)\]/m.exec(jobText)?.[1]);
  const groupList = parseStringList(/^\s+group:\s*\[([^\]]+)\]/m.exec(jobText)?.[1]);
  const sliceList = parseIntList(/^\s+slice:\s*\[([^\]]+)\]/m.exec(jobText)?.[1]).map(String);
  if (hostList.length === 0 && groupList.length === 0 && sliceList.length === 0) return [{}];
  const matrixHosts = hostList.length > 0 ? hostList : [undefined];
  const matrixGroups = groupList.length > 0 ? groupList : [undefined];
  const matrixSlices = sliceList.length > 0 ? sliceList : [undefined];
  const excludes = [];
  const excludeMatch = /^( +)exclude:\n((?:\1  .*\n?)*)/m.exec(jobText);
  if (excludeMatch) {
    for (const rawEntry of excludeMatch[2].split(/^\s+- /m).slice(1)) {
      const entry = {};
      for (const [, key, value] of rawEntry.matchAll(/^\s*([A-Za-z0-9_]+):\s*(\S+)/gm)) {
        entry[key] = value.replace(/^['"]|['"]$/g, '');
      }
      if (Object.keys(entry).length > 0) excludes.push(entry);
    }
  }
  const combos = [];
  for (const host of matrixHosts) {
    for (const group of matrixGroups) {
      for (const slice of matrixSlices) {
        const combo = {};
        if (host !== undefined) combo.host = host;
        if (group !== undefined) combo.group = group;
        if (slice !== undefined) combo.slice = slice;
        const excluded = excludes.some(rule => Object.entries(rule).every(([key, val]) => combo[key] === val));
        if (!excluded) combos.push(combo);
      }
    }
  }
  return combos;
}

function activeMatrixCombosForCondition(condition, combos, stepOutcomes) {
  const expr = (condition ?? '').replace(/^\$\{\{\s*|\s*\}\}$/g, '').trim();
  if (!expr) return { ok: true, combos };
  if (/\bfalse\b/.test(expr) || /\binputs\./.test(expr)) return { ok: true, combos: [] };
  const union = new Set();
  for (const rawBranch of expr.split('||')) {
    if (!rawBranch.trim()) return { ok: false, combos: [] };
    let active = combos;
    for (const rawClause of rawBranch.split('&&')) {
      const clause = rawClause.trim();
      if (!clause || clause === '!cancelled()' || clause === 'always()' || clause === 'success()') continue;
      const matrixCmp = /^matrix\.([A-Za-z0-9_]+)\s*(==|!=)\s*(?:['"]([^'"]+)['"]|(\d+))$/.exec(clause);
      if (matrixCmp) {
        const [, key, op, strVal, intVal] = matrixCmp;
        const val = strVal ?? intVal;
        active = active.filter(combo => key in combo && (op === '==' ? combo[key] === val : combo[key] !== val));
        continue;
      }
      const stepCmp = /^steps\.([A-Za-z0-9_-]+)\.outcome\s*==\s*['"]success['"]$/.exec(clause);
      if (stepCmp) {
        const allowed = stepOutcomes.get(stepCmp[1]);
        if (!allowed) return { ok: false, combos: [] };
        const allowedSet = new Set(allowed);
        active = active.filter(combo => allowedSet.has(combo));
        continue;
      }
      return { ok: false, combos: [] };
    }
    for (const combo of active) union.add(combo);
  }
  return { ok: true, combos: [...union] };
}

function activeSlicesForCondition(condition, slices) {
  if (!condition || !condition.includes('matrix.slice')) return { ok: true, slices };
  const equals = [...condition.matchAll(/matrix\.slice\s*==\s*(\d+)/g)].map(match => Number(match[1]));
  if (equals.length > 0) return { ok: true, slices: slices.filter(value => equals.includes(value)) };
  const notEquals = [...condition.matchAll(/matrix\.slice\s*!=\s*(\d+)/g)].map(match => Number(match[1]));
  if (notEquals.length > 0) return { ok: true, slices: slices.filter(value => !notEquals.includes(value)) };
  return { ok: false, slices: [] };
}

export function checkFeatureSuiteCoverage({ suites, workflows, required = {} }) {
  const errors = [];
  const coveredDefault = new Set();
  const simdSuites = new Set();
  const wasm64Suites = new Set();
  const standaloneRuns = new Map();
  let hasWasmSimdScript = false;
  let hasWasmHeap64 = false;
  let hasPosixOsSuite = false;
  let hasWindowsOsSuite = false;

  for (const [workflowName, rawSource] of Object.entries(workflows)) {
    const source = rawSource.replaceAll('\r\n', '\n');
    const jobsIndex = source.indexOf('\njobs:\n');
    if (jobsIndex < 0) continue;
    const jobsBody = source.slice(jobsIndex + '\njobs:\n'.length);
    const jobMatches = [...jobsBody.matchAll(/^  ([A-Za-z0-9_-]+):\s*$/gm)];
    for (let jobIndex = 0; jobIndex < jobMatches.length; jobIndex += 1) {
      const jobName = jobMatches[jobIndex][1];
      const start = jobMatches[jobIndex].index;
      const end = jobIndex + 1 < jobMatches.length ? jobMatches[jobIndex + 1].index : jobsBody.length;
      const jobText = jobsBody.slice(start, end);
      const jobIf = /^    if:\s*(.+)$/m.exec(jobText)?.[1]?.trim() ?? '';
      if (/^(?:\$\{\{\s*)?false(?:\s*\}\})?$/.test(jobIf)) continue;
      const jobSlices = parseIntList(/^\s+slice:\s*\[([^\]]+)\]/m.exec(jobText)?.[1]);
      const jobSliceCounts = parseIntList(/^\s+slices:\s*\[([^\]]+)\]/m.exec(jobText)?.[1]);
      const jobMatrixCombos = parseJobMatrixCombos(jobText);
      const stepOutcomes = new Map();
      const stepsIndex = jobText.indexOf('\n    steps:\n');
      if (stepsIndex < 0) continue;
      const steps = jobText.slice(stepsIndex + '\n    steps:\n'.length).split(/^      - /m).slice(1);
      for (const rawStep of steps) {
        const step = `      - ${rawStep}`;
        const stepId = /^        id:\s*(\S+)$/m.exec(step)?.[1]?.trim();
        const stepIf = /^        if:\s*(.+)$/m.exec(step)?.[1]?.trim() ?? '';
        if (stepId) {
          const stepActive = activeMatrixCombosForCondition(stepIf, jobMatrixCombos, stepOutcomes);
          stepOutcomes.set(stepId, stepActive.ok ? stepActive.combos : []);
        }
        const stepEnv = {};
        const envBlock = /^        env:\n((?:          .*\n?)*)/m.exec(step)?.[1] ?? '';
        for (const [, key, value] of envBlock.matchAll(/^          ([A-Za-z0-9_]+):\s*(.+)$/gm)) {
          stepEnv[key] = value.trim().replace(/^['"]|['"]$/g, '');
        }
        const multiRun = /^        run:\s*\|\n((?:          .*\n?)*)/m.exec(step)?.[1];
        const singleRun = multiRun === undefined ? /^        run:\s*(?!\|)(.+)$/m.exec(step)?.[1] : undefined;
        const lines = multiRun !== undefined
          ? multiRun.split('\n').map(line => line.replace(/^          /, ''))
          : singleRun !== undefined ? [singleRun] : [];
        const runEnv = {};
        for (const line of lines) {
          const trimmed = line.trim();
          if (!trimmed || trimmed.startsWith('#')) continue;
          for (const segment of trimmed.split(/\s*(?:&&|;)\s*/)) {
            const exported = /^export\s+(.+)$/.exec(segment)?.[1];
            if (exported) {
              for (const [, key, value] of exported.matchAll(/([A-Za-z0-9_]+)=([^\s]+)/g)) {
                runEnv[key] = value.replace(/^['"]|['"]$/g, '');
              }
              continue;
            }
            const pwshEnv = /^\$env:([A-Za-z0-9_]+)\s*=\s*(.+)$/.exec(segment);
            if (pwshEnv) {
              runEnv[pwshEnv[1]] = pwshEnv[2].trim().replace(/^['"]|['"]$/g, '');
              continue;
            }
            if (/^unset\s+/.test(segment)) {
              for (const key of segment.replace(/^unset\s+/, '').trim().split(/\s+/)) delete runEnv[key];
              continue;
            }
            if (/^(?:[A-Z0-9_]+=\S+\s+)*node\s+tests\/wasm_simd\.mjs(?:\s|$)/.test(segment)) hasWasmSimdScript = true;
            if (/^(?:[A-Z0-9_]+=\S+\s+)*node\s+tests\/wasm_heap\.mjs\s+wasm64(?:\s|$)/.test(segment)) hasWasmHeap64 = true;
            if (/^(?:[A-Z0-9_]+=\S+\s+)*node\s+tests\/os\.mjs(?:\s|$)/.test(segment)) {
              const active = activeMatrixCombosForCondition(stepIf, jobMatrixCombos, stepOutcomes);
              if (active.ok && active.combos.length > 0) {
                if (workflowName === 'windows.yml') {
                  hasWindowsOsSuite = true;
                } else if (workflowName === 'ci.yml') {
                  hasPosixOsSuite = true;
                }
              }
            }
            const standalone = /^((?:[A-Z0-9_]+=\S+\s+)*)node\s+tests\/([A-Za-z0-9_-]+)\.mjs(?:\s|$)/.exec(segment);
            if (standalone) {
              const active = activeMatrixCombosForCondition(stepIf, jobMatrixCombos, stepOutcomes);
              if (active.ok && active.combos.length > 0) {
                const inlineEnv = {};
                for (const [, key, value] of standalone[1].matchAll(/([A-Z0-9_]+)=(\S+)/g)) {
                  inlineEnv[key] = value.replace(/^['"]|['"]$/g, '');
                }
                const key = `${workflowName}:${standalone[2]}`;
                const runs = standaloneRuns.get(key) ?? [];
                runs.push({ ...stepEnv, ...runEnv, ...inlineEnv });
                standaloneRuns.set(key, runs);
              }
            }
            const invoke = /^((?:[A-Z0-9_]+=\S+\s+)*)node\s+tests\/features\.mjs(?:\s+(.*))?$/.exec(segment);
            if (!invoke) continue;
            const inlineEnv = {};
            for (const [, key, value] of invoke[1].matchAll(/([A-Z0-9_]+)=(\S+)/g)) {
              inlineEnv[key] = value.replace(/^['"]|['"]$/g, '');
            }
            const env = { ...stepEnv, ...runEnv, ...inlineEnv };
            const rawArgs = (invoke[2] ?? '').trim();
            const usesSlice = rawArgs.includes('${{ matrix.slice }}');
            const usesSlices = rawArgs.includes('${{ matrix.slices }}');
            if (usesSlice && jobSlices.length === 0) {
              errors.push(`${workflowName}:${jobName}: features.mjs uses matrix.slice without a job matrix.slice list`);
              continue;
            }
            if (usesSlices && jobSliceCounts.length !== 1) {
              errors.push(`${workflowName}:${jobName}: features.mjs uses matrix.slices without a single job matrix.slices count`);
              continue;
            }
            const conditionCheck = usesSlice ? activeSlicesForCondition(stepIf, jobSlices) : { ok: true, slices: [null] };
            if (!conditionCheck.ok) {
              errors.push(`${workflowName}:${jobName}: unsupported matrix.slice filter '${stepIf}'`);
              continue;
            }
            for (const sliceValue of conditionCheck.slices) {
              const expanded = rawArgs
                .replaceAll('${{ matrix.slice }}', String(sliceValue ?? ''))
                .replaceAll('${{ matrix.slices }}', String(jobSliceCounts[0] ?? ''));
              if (expanded.includes('${{')) {
                errors.push(`${workflowName}:${jobName}: unsupported expression in 'features.mjs ${rawArgs}'`);
                continue;
              }
              const tokens = expanded.length > 0 ? expanded.split(/\s+/) : [];
              let parsed;
              try {
                parsed = parseFeatureArgs(tokens, suites);
              } catch (error) {
                errors.push(`${workflowName}:${jobName}: ${error.message}`);
                continue;
              }
              if (parsed.list) {
                errors.push(`${workflowName}:${jobName}: features.mjs --list does not execute suites`);
                continue;
              }
              const wasmSimd = env.TSUZURI_TEST_WASM_SIMD === '1';
              const wasmTarget = env.TSUZURI_TEST_WASM_TARGET ?? 'wasm32';
              const allocator = env.TSUZURI_TEST_ALLOCATOR ?? 'default';
              if (wasmSimd && wasmTarget === 'wasm32') {
                for (const suite of parsed.selected) simdSuites.add(suite);
              }
              if (wasmTarget === 'wasm64') {
                for (const suite of parsed.selected) wasm64Suites.add(suite);
              }
              if (!wasmSimd && wasmTarget === 'wasm32' && allocator === 'default') {
                for (const suite of parsed.selected) coveredDefault.add(suite);
              }
            }
          }
        }
      }
    }
  }

  const missing = suites.filter(suite => !coveredDefault.has(suite));
  if (missing.length > 0) errors.push(`features.mjs suites not run in CI: ${missing.join(', ')}`);
  if (!hasWasmSimdScript || simdSuites.size === 0) {
    errors.push('CI workflows lack WebAssembly simd128 execution (tests/wasm_simd.mjs and TSUZURI_TEST_WASM_SIMD=1)');
  }
  if (!hasWasmHeap64 || wasm64Suites.size === 0) {
    errors.push('CI workflows lack wasm64 execution (tests/wasm_heap.mjs wasm64 and TSUZURI_TEST_WASM_TARGET=wasm64)');
  }
  if ('ci.yml' in workflows && !hasPosixOsSuite) {
    errors.push('ci.yml lacks POSIX/WASI tests/os.mjs execution');
  }
  if ('windows.yml' in workflows && !hasWindowsOsSuite) {
    errors.push('windows.yml lacks Windows tests/os.mjs execution');
  }
  for (const [workflowName, entries] of Object.entries(required)) {
    for (const { suite, env: requiredEnv = {} } of entries) {
      const runs = standaloneRuns.get(`${workflowName}:${suite}`) ?? [];
      if (runs.length === 0) {
        errors.push(`${workflowName} lacks tests/${suite}.mjs execution`);
        continue;
      }
      for (const [varName, requiredItems] of Object.entries(requiredEnv)) {
        const matched = runs.some(env => {
          const raw = (env[varName] ?? '').trim();
          if (!raw) return false;
          if (requiredItems.length === 0) return true;
          const items = new Set(raw.split(',').map(item => item.trim()).filter(Boolean));
          return requiredItems.every(item => items.has(item));
        });
        if (!matched) {
          const detail = requiredItems.length > 0 ? ` listing ${requiredItems.join(', ')}` : '';
          errors.push(`${workflowName} runs tests/${suite}.mjs without ${varName}${detail}`);
        }
      }
    }
  }
  return {
    ok: errors.length === 0,
    errors,
    coveredDefault: [...coveredDefault],
    simdSuites: [...simdSuites],
    wasm64Suites: [...wasm64Suites],
  };
}

assert.ok(suiteNames.length >= 111, `expected at least 111 suites in tests/features.mjs, got ${suiteNames.length}`);
assert.equal(new Set(suiteNames).size, suiteNames.length, 'duplicate suite names in tests/features.mjs');
for (const count of [1, 2, 4]) {
  const union = [];
  for (let index = 1; index <= count; index += 1) {
    const part = selectShard(suiteNames, index, count);
    assert.ok(part.length > 0, `empty shard ${index}/${count}`);
    union.push(...part);
  }
  assert.equal(union.length, suiteNames.length, `shard count ${count} must partition without duplicates`);
  assert.deepEqual([...union].sort(), [...suiteNames].sort(), `shard count ${count} must cover every suite`);
}
for (const bad of ['0/4', '5/4', '1/0', '-1/2', '1', 'a/b']) {
  assert.throws(() => parseShard(bad), /invalid --shard/);
}
assert.throws(() => parseFeatureArgs(['target/debug/tsuzuri', 'no_such_suite'], suiteNames), /unknown feature suite 'no_such_suite'/);
assert.throws(() => parseFeatureArgs(['target/debug/tsuzuri', '--shard', '1/4', 'vec'], suiteNames), /cannot combine --shard/);
// GE13: `--exclude` leaves suites to another job, without moving the others between the shards.
{
  const shard = selectShard(suiteNames, 3, 4);
  assert.deepEqual(parseFeatureArgs(['--shard', '3/4', '--exclude', shard[1]], suiteNames).selected, shard.filter(name => name !== shard[1]));
  assert.deepEqual(parseFeatureArgs([`--exclude=${suiteNames[0]},${suiteNames[2]}`], suiteNames).selected, suiteNames.filter((_, index) => index !== 0 && index !== 2));
  assert.throws(() => parseFeatureArgs(['--exclude', 'no_such_suite'], suiteNames), /unknown feature suite 'no_such_suite'/);
  assert.throws(() => parseFeatureArgs(['--exclude'], suiteNames), /missing value for --exclude/);
  assert.throws(() => parseFeatureArgs(['--exclude', 'vec', '--exclude', 'bytes'], suiteNames), /duplicate --exclude/);
  assert.throws(() => parseFeatureArgs(['target/debug/tsuzuri', 'vec', '--exclude', 'bytes'], suiteNames), /cannot combine --exclude/);
}

const listed = spawnSync(process.execPath, [fileURLToPath(new URL('./features.mjs', import.meta.url)), '--list'], { encoding: 'utf8', timeout: 30_000 });
assert.ifError(listed.error);
assert.equal(listed.status, 0, listed.stderr);
assert.deepEqual(listed.stdout.trim().split(/\r?\n/), [...suiteNames]);

const listedShard = spawnSync(process.execPath, [fileURLToPath(new URL('./features.mjs', import.meta.url)), '--list', '--shard', '2/4'], { encoding: 'utf8', timeout: 30_000 });
assert.ifError(listedShard.error);
assert.equal(listedShard.status, 0, listedShard.stderr);
assert.deepEqual(listedShard.stdout.trim().split(/\r?\n/), selectShard(suiteNames, 2, 4));

// GA24: standalone suites that must run in ci.yml on every pull request, with the variables that make them check what
// they are there for. cpu_kernels and cpu_dispatch: F08, F21. stack_overflow: E14. bindings: E13.
// GA45: allocator runs on every POSIX host in targets.yml (including the macOS peak memory footprint check from GA28).
const REQUIRED_CI_SUITES = {
  'ci.yml': [
    { suite: 'cpu_kernels', env: { TSUZURI_CPU_EXPECT: ['sse4.2', 'avx2'] } },
    { suite: 'cpu_dispatch' },
    { suite: 'stack_overflow' },
    { suite: 'bindings', env: { TSUZURI_TSC: [] } },
  ],
  'targets.yml': [
    { suite: 'allocator' },
    { suite: 'stack_overflow' },
  ],
};
for (const entries of Object.values(REQUIRED_CI_SUITES)) {
  for (const { suite } of entries) {
    assert.ok(existsSync(new URL(`./${suite}.mjs`, import.meta.url)), `required CI suite tests/${suite}.mjs does not exist`);
  }
}

const workflows = {
  'ci.yml': readRepository('.github/workflows/ci.yml'),
  'targets.yml': hostWorkflow('targets', hosts.filter(host => !host.startsWith('win32-'))),
  'windows.yml': hostWorkflow('windows', hosts.filter(host => host.startsWith('win32-'))),
};
// GE13: the archive of the integration tests and the job of the unit tests are together every Rust test of the workspace.
for (const command of ["cargo nextest archive --locked --workspace --bins --test '*' --archive-file", 'cargo nextest run --locked --workspace --lib --profile ci']) {
  assert.ok(new RegExp(`^ +(?:run: )?${command.replaceAll('*', '\\*')}`, 'm').test(workflows['ci.yml']), `ci.yml lacks '${command}'`);
}
// The same on Windows: the unit tests, and every slice of the integration tests.
for (const command of ['cargo nextest run --locked --workspace --lib --profile ci\n',
  `cargo nextest run --locked --workspace --bins --test '*' --profile ci --partition "slice:$env:PART"\n`]) {
  assert.ok(workflows['windows.yml'].includes(` ${command}`), `windows-host.yml lacks '${command.trim()}'`);
}
const windowsParts = [...readRepository('.github/workflows/windows.yml').matchAll(/^ +tests: '(\[.+\])'$/gm)].map(match => JSON.parse(match[1]));
assert.equal(windowsParts.length, 2, 'windows.yml must give both hosts the parts of the Rust tests');
for (const parts of windowsParts) {
  assert.deepEqual(parts, ['unit', ...Array.from({ length: parts.length - 1 }, (_, index) => `${index + 1}/${parts.length - 1}`)]);
}
const coverage = checkFeatureSuiteCoverage({ suites: suiteNames, workflows, required: REQUIRED_CI_SUITES });
assert.ok(coverage.ok, coverage.errors.join('\n'));
for (const required of ['bytes', 'bytes_search', 'string_library']) {
  assert.ok(coverage.simdSuites.includes(required), `TSUZURI_TEST_WASM_SIMD=1 must cover ${required}`);
}
for (const required of ['vec', 'bytes', 'bytes_search', 'simd']) {
  assert.ok(coverage.wasm64Suites.includes(required), `TSUZURI_TEST_WASM_TARGET=wasm64 must cover ${required}`);
}

// Regression checks for G74: an unlisted suite, an incomplete or gated shard, an unknown suite name, or missing simd128/wasm64 fails.
const sampleSuites = ['alpha', 'beta', 'gamma', 'delta'];
const validSampleCi = `name: sample
jobs:
  suites:
    strategy:
      matrix:
        slice: [1, 2]
        slices: [2]
    steps:
      - name: feature shards
        run: node tests/features.mjs target/debug/tsuzuri --shard \${{ matrix.slice }}/\${{ matrix.slices }}
      - name: simd and wasm64
        if: matrix.slice == 1
        run: |
          node tests/wasm_simd.mjs target/debug/tsuzuri
          TSUZURI_TEST_WASM_SIMD=1 node tests/features.mjs target/debug/tsuzuri alpha
          node tests/wasm_heap.mjs wasm64
          TSUZURI_TEST_WASM_TARGET=wasm64 node tests/features.mjs target/debug/tsuzuri beta
          node tests/os.mjs target/debug/tsuzuri
`;
assert.ok(checkFeatureSuiteCoverage({ suites: sampleSuites, workflows: { 'ci.yml': validSampleCi } }).ok);

const explicitOnlyCi = validSampleCi.replace(
  'node tests/features.mjs target/debug/tsuzuri --shard ${{ matrix.slice }}/${{ matrix.slices }}',
  'node tests/features.mjs target/debug/tsuzuri alpha beta gamma',
);
const missingSuiteResult = checkFeatureSuiteCoverage({ suites: sampleSuites, workflows: { 'ci.yml': explicitOnlyCi } });
assert.equal(missingSuiteResult.ok, false);
assert.ok(missingSuiteResult.errors.some(error => error.includes('features.mjs suites not run in CI: delta')), missingSuiteResult.errors.join('\n'));

const gatedShardCi = validSampleCi.replace(
  '      - name: feature shards\n        run:',
  '      - name: feature shards\n        if: matrix.slice == 1\n        run:',
);
const gatedShardResult = checkFeatureSuiteCoverage({ suites: sampleSuites, workflows: { 'ci.yml': gatedShardCi } });
assert.equal(gatedShardResult.ok, false);
assert.ok(gatedShardResult.errors.some(error => error.includes('beta, delta')), gatedShardResult.errors.join('\n'));

const incompleteMatrixCi = validSampleCi.replace('slice: [1, 2]', 'slice: [1]');
const incompleteMatrixResult = checkFeatureSuiteCoverage({ suites: sampleSuites, workflows: { 'ci.yml': incompleteMatrixCi } });
assert.equal(incompleteMatrixResult.ok, false);
assert.ok(incompleteMatrixResult.errors.some(error => error.includes('beta, delta')), incompleteMatrixResult.errors.join('\n'));

// GE13: a suite that the shards leave out must run in another job.
const excludedSuiteCi = validSampleCi.replace('slice: [1, 2]', 'slice: [1, 2, 3]')
  .replace('      - name: feature shards\n        run:', '      - name: feature shards\n        if: matrix.slice != 3\n        run:')
  .replace('--shard ${{ matrix.slice }}/${{ matrix.slices }}', '--shard ${{ matrix.slice }}/${{ matrix.slices }} --exclude delta');
const excludedSuiteResult = checkFeatureSuiteCoverage({ suites: sampleSuites, workflows: { 'ci.yml': excludedSuiteCi } });
assert.equal(excludedSuiteResult.ok, false);
assert.ok(excludedSuiteResult.errors.includes('features.mjs suites not run in CI: delta'), excludedSuiteResult.errors.join('\n'));
const movedSuiteCi = `${excludedSuiteCi}      - name: delta\n        if: matrix.slice == 3\n        run: node tests/features.mjs target/debug/tsuzuri delta\n`;
assert.ok(checkFeatureSuiteCoverage({ suites: sampleSuites, workflows: { 'ci.yml': movedSuiteCi } }).ok);

const unknownSuiteCi = `${validSampleCi}      - name: typo\n        run: node tests/features.mjs target/debug/tsuzuri not_a_suite\n`;
const unknownSuiteResult = checkFeatureSuiteCoverage({ suites: sampleSuites, workflows: { 'ci.yml': unknownSuiteCi } });
assert.equal(unknownSuiteResult.ok, false);
assert.ok(unknownSuiteResult.errors.some(error => error.includes("unknown feature suite 'not_a_suite'")), unknownSuiteResult.errors.join('\n'));

const noSimdCi = validSampleCi.replace('TSUZURI_TEST_WASM_SIMD=1 ', '');
assert.equal(checkFeatureSuiteCoverage({ suites: sampleSuites, workflows: { 'ci.yml': noSimdCi } }).ok, false);

const noWasm64Ci = validSampleCi.replace('TSUZURI_TEST_WASM_TARGET=wasm64 ', '');
assert.equal(checkFeatureSuiteCoverage({ suites: sampleSuites, workflows: { 'ci.yml': noWasm64Ci } }).ok, false);

const noWasmHeap64Ci = validSampleCi.replace('node tests/wasm_heap.mjs wasm64\n', '');
assert.equal(checkFeatureSuiteCoverage({ suites: sampleSuites, workflows: { 'ci.yml': noWasmHeap64Ci } }).ok, false);

const noPosixOsCi = validSampleCi.replace('          node tests/os.mjs target/debug/tsuzuri\n', '');
const windowsOnlyWorkflow = `name: windows\njobs:\n  gate:\n    steps:\n      - name: win os\n        run: node tests/os.mjs target/release/tsuzuri.exe\n`;
const windowsOnlyOsResult = checkFeatureSuiteCoverage({ suites: sampleSuites, workflows: { 'ci.yml': noPosixOsCi, 'windows.yml': windowsOnlyWorkflow } });
assert.equal(windowsOnlyOsResult.ok, false);
assert.ok(windowsOnlyOsResult.errors.includes('ci.yml lacks POSIX/WASI tests/os.mjs execution'), windowsOnlyOsResult.errors.join('\n'));

const deadSliceOsCi = `${noPosixOsCi}      - name: os dead slice\n        if: matrix.slice == 9\n        run: node tests/os.mjs target/debug/tsuzuri\n`;
assert.equal(checkFeatureSuiteCoverage({ suites: sampleSuites, workflows: { 'ci.yml': deadSliceOsCi } }).ok, false);

const disabledFalseOsCi = `${noPosixOsCi}      - name: os disabled\n        if: false\n        run: node tests/os.mjs target/debug/tsuzuri\n`;
assert.equal(checkFeatureSuiteCoverage({ suites: sampleSuites, workflows: { 'ci.yml': disabledFalseOsCi } }).ok, false);

const unreachablePrereqOsCi = `${noPosixOsCi}      - name: build\n        id: build\n        if: matrix.slice == 9\n        run: chmod +x target/debug/tsuzuri\n      - name: os dead prereq\n        if: \${{ !cancelled() && matrix.slice == 2 && steps.build.outcome == 'success' }}\n        run: node tests/os.mjs target/debug/tsuzuri\n`;
assert.equal(checkFeatureSuiteCoverage({ suites: sampleSuites, workflows: { 'ci.yml': unreachablePrereqOsCi } }).ok, false);

const windowsMatrixBase = `name: windows
jobs:
  windows:
    strategy:
      matrix:
        host: [win32-x64, win32-arm64]
        group: [gate, fast, tests-1, tests-3]
        exclude:
          - host: win32-arm64
            group: tests-3
    steps:
`;
const validWindowsMatrix = `${windowsMatrixBase}      - name: build\n        id: build\n        if: \${{ !cancelled() && matrix.group == 'gate' }}\n        run: cargo build --release\n      - name: win os\n        if: \${{ !cancelled() && steps.build.outcome == 'success' }}\n        run: node tests/os.mjs target/release/tsuzuri.exe\n`;
assert.ok(checkFeatureSuiteCoverage({ suites: sampleSuites, workflows: { 'ci.yml': validSampleCi, 'windows.yml': validWindowsMatrix } }).ok);

const unreachableGroupWindows = `${windowsMatrixBase}      - name: win os\n        if: matrix.group == 'nonexistent'\n        run: node tests/os.mjs target/release/tsuzuri.exe\n`;
const unreachableGroupResult = checkFeatureSuiteCoverage({ suites: sampleSuites, workflows: { 'ci.yml': validSampleCi, 'windows.yml': unreachableGroupWindows } });
assert.equal(unreachableGroupResult.ok, false);
assert.ok(unreachableGroupResult.errors.includes('windows.yml lacks Windows tests/os.mjs execution'), unreachableGroupResult.errors.join('\n'));

const excludedComboWindows = `${windowsMatrixBase}      - name: win os\n        if: matrix.host == 'win32-arm64' && matrix.group == 'tests-3'\n        run: node tests/os.mjs target/release/tsuzuri.exe\n`;
assert.equal(checkFeatureSuiteCoverage({ suites: sampleSuites, workflows: { 'ci.yml': validSampleCi, 'windows.yml': excludedComboWindows } }).ok, false);

const unreachableStepOutcomeWindows = `${windowsMatrixBase}      - name: build\n        id: build\n        if: matrix.group == 'nonexistent'\n        run: cargo build --release\n      - name: win os\n        if: steps.build.outcome == 'success'\n        run: node tests/os.mjs target/release/tsuzuri.exe\n`;
assert.equal(checkFeatureSuiteCoverage({ suites: sampleSuites, workflows: { 'ci.yml': validSampleCi, 'windows.yml': unreachableStepOutcomeWindows } }).ok, false);

// Regression checks for GA24 & GA45: required standalone suites and required env vars in ci.yml and targets.yml.
const validRequiredCi = `${validSampleCi}      - name: stack overflow
        if: matrix.slice == 1
        run: node tests/stack_overflow.mjs target/debug/tsuzuri
      - name: cpu kernels and dispatch
        if: matrix.slice == 2
        env:
          TSUZURI_CPU_EXPECT: sse4.2,avx2
        run: |
          node tests/cpu_kernels.mjs target/debug/tsuzuri
          node tests/cpu_dispatch.mjs target/debug/tsuzuri
      - name: bindings
        if: matrix.slice == 2
        run: TSUZURI_TSC=target/scratch/tsc/tsc node tests/bindings.mjs target/debug/tsuzuri
`;
const validRequiredTargets = `name: targets
jobs:
  suites:
    strategy:
      matrix:
        group: [suites, strings-tools]
    steps:
      - name: bundle
        id: bundle
        if: matrix.group == 'suites' || matrix.group == 'strings-tools'
        run: echo ok
      - name: allocator
        if: \${{ !cancelled() && matrix.group == 'suites' && steps.bundle.outcome == 'success' }}
        run: node tests/allocator.mjs target/release/tsuzuri
      - name: stack overflow
        if: \${{ !cancelled() && matrix.group == 'suites' && steps.bundle.outcome == 'success' }}
        run: node tests/stack_overflow.mjs target/release/tsuzuri
`;
assert.ok(checkFeatureSuiteCoverage({ suites: sampleSuites, workflows: { 'ci.yml': validRequiredCi, 'targets.yml': validRequiredTargets }, required: REQUIRED_CI_SUITES }).ok);

const missingAllocatorTargets = validRequiredTargets.replace(/^.*node tests\/allocator\.mjs.*\n/m, '');
const missingAllocatorResult = checkFeatureSuiteCoverage({
  suites: sampleSuites,
  workflows: { 'ci.yml': validRequiredCi, 'targets.yml': missingAllocatorTargets },
  required: REQUIRED_CI_SUITES,
});
assert.equal(missingAllocatorResult.ok, false, 'dropping allocator from targets.yml must fail');
assert.ok(missingAllocatorResult.errors.includes('targets.yml lacks tests/allocator.mjs execution'), missingAllocatorResult.errors.join('\n'));

const missingStackOverflowTargets = validRequiredTargets.replace(/^.*node tests\/stack_overflow\.mjs.*\n/m, '');
const missingStackOverflowTargetsResult = checkFeatureSuiteCoverage({
  suites: sampleSuites,
  workflows: { 'ci.yml': validRequiredCi, 'targets.yml': missingStackOverflowTargets },
  required: REQUIRED_CI_SUITES,
});
assert.equal(missingStackOverflowTargetsResult.ok, false, 'dropping stack_overflow from targets.yml must fail');
assert.ok(
  missingStackOverflowTargetsResult.errors.includes('targets.yml lacks tests/stack_overflow.mjs execution'),
  missingStackOverflowTargetsResult.errors.join('\n'),
);

for (const suite of ['stack_overflow', 'cpu_kernels', 'cpu_dispatch', 'bindings']) {
  const dropped = validRequiredCi.replace(new RegExp(`^.*node tests/${suite}\\.mjs.*\\n`, 'm'), '');
  const droppedResult = checkFeatureSuiteCoverage({ suites: sampleSuites, workflows: { 'ci.yml': dropped }, required: REQUIRED_CI_SUITES });
  assert.equal(droppedResult.ok, false, `dropping ${suite} must fail`);
  assert.ok(droppedResult.errors.includes(`ci.yml lacks tests/${suite}.mjs execution`), droppedResult.errors.join('\n'));

  const disabledFalse = `${dropped}      - name: disabled ${suite}\n        if: false\n        run: node tests/${suite}.mjs target/debug/tsuzuri\n`;
  const disabledResult = checkFeatureSuiteCoverage({ suites: sampleSuites, workflows: { 'ci.yml': disabledFalse }, required: REQUIRED_CI_SUITES });
  assert.equal(disabledResult.ok, false);
  assert.ok(disabledResult.errors.includes(`ci.yml lacks tests/${suite}.mjs execution`), disabledResult.errors.join('\n'));

  const deadSlice = `${dropped}      - name: dead slice ${suite}\n        if: matrix.slice == 9\n        run: node tests/${suite}.mjs target/debug/tsuzuri\n`;
  const deadSliceResult = checkFeatureSuiteCoverage({ suites: sampleSuites, workflows: { 'ci.yml': deadSlice }, required: REQUIRED_CI_SUITES });
  assert.equal(deadSliceResult.ok, false);
  assert.ok(deadSliceResult.errors.includes(`ci.yml lacks tests/${suite}.mjs execution`), deadSliceResult.errors.join('\n'));

  const deadPrereq = `${dropped}      - name: build\n        id: build\n        if: matrix.slice == 9\n        run: echo ok\n      - name: dead prereq ${suite}\n        if: \${{ !cancelled() && matrix.slice == 2 && steps.build.outcome == 'success' }}\n        run: node tests/${suite}.mjs target/debug/tsuzuri\n`;
  const deadPrereqResult = checkFeatureSuiteCoverage({ suites: sampleSuites, workflows: { 'ci.yml': deadPrereq }, required: REQUIRED_CI_SUITES });
  assert.equal(deadPrereqResult.ok, false);
  assert.ok(deadPrereqResult.errors.includes(`ci.yml lacks tests/${suite}.mjs execution`), deadPrereqResult.errors.join('\n'));

  const targetsOnly = `name: targets\njobs:\n  suites:\n    steps:\n      - name: ${suite}\n        run: TSUZURI_CPU_EXPECT=sse4.2,avx2 TSUZURI_TSC=/tsc node tests/${suite}.mjs target/release/tsuzuri\n`;
  const targetsOnlyResult = checkFeatureSuiteCoverage({
    suites: sampleSuites,
    workflows: { 'ci.yml': dropped, 'targets.yml': targetsOnly },
    required: REQUIRED_CI_SUITES,
  });
  assert.equal(targetsOnlyResult.ok, false);
  assert.ok(targetsOnlyResult.errors.includes(`ci.yml lacks tests/${suite}.mjs execution`), targetsOnlyResult.errors.join('\n'));
}

const noCpuExpectCi = validRequiredCi.replace('          TSUZURI_CPU_EXPECT: sse4.2,avx2\n', '');
const noCpuExpectResult = checkFeatureSuiteCoverage({ suites: sampleSuites, workflows: { 'ci.yml': noCpuExpectCi }, required: REQUIRED_CI_SUITES });
assert.equal(noCpuExpectResult.ok, false);
assert.ok(
  noCpuExpectResult.errors.includes('ci.yml runs tests/cpu_kernels.mjs without TSUZURI_CPU_EXPECT listing sse4.2, avx2'),
  noCpuExpectResult.errors.join('\n'),
);

const partialCpuExpectCi = validRequiredCi.replace('TSUZURI_CPU_EXPECT: sse4.2,avx2', 'TSUZURI_CPU_EXPECT: sse4.2');
const partialCpuExpectResult = checkFeatureSuiteCoverage({ suites: sampleSuites, workflows: { 'ci.yml': partialCpuExpectCi }, required: REQUIRED_CI_SUITES });
assert.equal(partialCpuExpectResult.ok, false);
assert.ok(
  partialCpuExpectResult.errors.includes('ci.yml runs tests/cpu_kernels.mjs without TSUZURI_CPU_EXPECT listing sse4.2, avx2'),
  partialCpuExpectResult.errors.join('\n'),
);

const noTscCi = validRequiredCi.replace('TSUZURI_TSC=target/scratch/tsc/tsc ', '');
const noTscResult = checkFeatureSuiteCoverage({ suites: sampleSuites, workflows: { 'ci.yml': noTscCi }, required: REQUIRED_CI_SUITES });
assert.equal(noTscResult.ok, false);
assert.ok(
  noTscResult.errors.includes('ci.yml runs tests/bindings.mjs without TSUZURI_TSC'),
  noTscResult.errors.join('\n'),
);

console.log('platforms: exactly five toolchain/CI hosts; macOS requires Apple Silicon Clang; unsupported VSIX build/verify and IDE test hosts are refused; Windows Arm64 has no bundled debugger; all features.mjs suites, simd128, wasm64, tests/os.mjs, and required standalone CI suites (cpu_kernels, cpu_dispatch, stack_overflow, bindings, allocator) are covered in CI');
