import assert from 'node:assert/strict';
import { execFileSync, spawnSync } from 'node:child_process';
import { createHash } from 'node:crypto';
import { createWriteStream } from 'node:fs';
import { chmod, cp, mkdir, mkdtemp, readFile, rm, writeFile } from 'node:fs/promises';
import { createRequire } from 'node:module';
import * as path from 'node:path';
import { pipeline } from 'node:stream/promises';
import { test } from 'node:test';
import { fileURLToPath } from 'node:url';
import {
  checkExtensionParity,
  checkReleaseVersion,
  compilerVersion,
  extensionVersion,
  extractChangelogVersions,
  extractCompilerTagExtensionVersions,
  extractGitTagVersions,
  hosts,
  parseReleaseVersion,
  queryLatestMarketplace,
  resolveNextVersion,
  setReleaseVersion,
  verifyMarketplace,
  verifyReleasePair,
  verifyVsix,
} from './verify-release.mjs';
import { archiveFilename } from '../../compiler-release/scripts/verify-compiler-release.mjs';
import { digest, entries, mingwChecksums, mingwVersion, platforms, zigVersion } from '../../../../scripts/toolchain/bundle.mjs';
import { runtimeObjectCount } from '../../../../scripts/toolchain/runtime.mjs';

const repository = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '../../../..');
const require = createRequire(path.join(repository, 'vsc', 'package.json'));
const { ZipFile } = require('yazl');
const version = '2026.1214.1';

async function fixture(directory, host, toolsArch, identityHost = host, targetVersion = version, releaseDate = '2026-12-14', compiler = compilerVersion(targetVersion), toolchainId = 'a'.repeat(64)) {
  const [platform, arch] = host.split('-');
  const file = path.join(directory, `tsuzuri-${targetVersion}-${host}.vsix`);
  const zip = new ZipFile();
  const add = (name, contents) => zip.addBuffer(Buffer.from(contents), name);
  add('extension/package.json', JSON.stringify({
    name: 'tsuzuri', publisher: 'tmidorikawa', version: targetVersion, main: './dist/extension.js',
    activationEvents: ['onLanguage:tsuzuri'],
    engines: { vscode: '^1.103.0' }, license: 'Apache-2.0',
    repository: { type: 'git', url: 'https://github.com/tatsuya-midorikawa/tsuzuri-lang.git' },
  }));
  add('extension.vsixmanifest', `<PackageManifest><Metadata><Identity Publisher="tmidorikawa" Id="tsuzuri" Version="${targetVersion}" TargetPlatform="${identityHost}" /></Metadata></PackageManifest>`);
  add('extension/toolchain/manifest.json', JSON.stringify({ platform, arch: toolsArch ?? arch, id: toolchainId,
    ...(compiler === null ? {} : { compiler: `tsuzuri ${compiler}` }) }));
  add('extension/changelog.md', `# Changelog\n\n## ${targetVersion} - ${releaseDate}\n\n- Release.\n`);
  add('extension/dist/extension.js', '');
  for (const name of ['tsuzuri', 'tsuzuri-clang', 'clang', 'wasm-ld']) {
    add(`extension/toolchain/bin/${name}${platform === 'win32' ? '.exe' : ''}`, 'test tool');
  }
  if (host !== 'win32-arm64') add('extension/resources/codelldb.vsix', 'test debugger');
  zip.end();
  await pipeline(zip.outputStream, createWriteStream(file));
  const digest = createHash('sha256').update(await readFile(file)).digest('hex');
  await writeFile(`${file}.sha256`, `${digest}  ${path.basename(file)}\n`);
  return file;
}

test('build-date YYYY.MMDD.N versioning parses valid dates and increments same-day releases', () => {
  assert.deepEqual(parseReleaseVersion('2026.1214.1'), {
    version: '2026.1214.1',
    year: 2026,
    month: 12,
    day: 14,
    mmdd: 1214,
    sequence: 1,
    datePrefix: '2026.1214',
    isoDate: '2026-12-14',
  });
  assert.deepEqual(parseReleaseVersion('2027.105.12'), {
    version: '2027.105.12',
    year: 2027,
    month: 1,
    day: 5,
    mmdd: 105,
    sequence: 12,
    datePrefix: '2027.105',
    isoDate: '2027-01-05',
  });
  for (const invalid of [
    '0.1.9',
    '2026.12.14',
    '2026.12.14.1',
    '2026.12.14+stable.1',
    '2027.0105.1',
    '2026.1214.0',
    '2026.1214.01',
    '2026.230.1',
    '2026.1301.1',
    '2026.1214.1-preview.1',
  ]) {
    assert.throws(() => parseReleaseVersion(invalid), /build-date YYYY\.MMDD\.N version|Invalid calendar date/, invalid);
  }

  assert.deepEqual(resolveNextVersion(['0.1.9', '2026.12.13', '2026.12.14+stable.2'], '2026-12-14'), {
    date: '2026-12-14',
    version: '2026.1214.1',
    compilerVersion: '2026.12.14+stable.1',
    sequence: 1,
    existingSameDay: [],
  });
  assert.deepEqual(resolveNextVersion(['2026.1214.1', '2026.1213.3'], '2026-12-14'), {
    date: '2026-12-14',
    version: '2026.1214.2',
    compilerVersion: '2026.12.14+stable.2',
    sequence: 2,
    existingSameDay: ['2026.1214.1'],
  });
  assert.deepEqual(resolveNextVersion(['2026.1214.3', '2026.1214.1'], new Date(2026, 11, 14, 11, 30)), {
    date: '2026-12-14',
    version: '2026.1214.4',
    compilerVersion: '2026.12.14+stable.4',
    sequence: 4,
    existingSameDay: ['2026.1214.1', '2026.1214.3'],
  });
  assert.deepEqual(resolveNextVersion([], '2027-01-05'), {
    date: '2027-01-05',
    version: '2027.105.1',
    compilerVersion: '2027.1.5+stable.1',
    sequence: 1,
    existingSameDay: [],
  });
  assert.equal(compilerVersion('2027.105.12'), '2027.1.5+stable.12');
  assert.equal(extensionVersion('2027.1.5+stable.12'), '2027.105.12');
  assert.throws(() => compilerVersion('2026.1214.2147483648'), /Invalid release sequence/);
  assert.throws(() => resolveNextVersion(['2026.1214.2147483647'], '2026-12-14'), /No release sequence remains/);
  assert.throws(() => extensionVersion('2026.2.31+stable.1'), /Invalid calendar date/);
  assert.throws(() => resolveNextVersion([], '2026-02-29'), /Invalid calendar date/);
  assert.throws(() => resolveNextVersion([], '2026/12/14'), /Invalid --date/);

  assert.deepEqual(
    extractChangelogVersions('# Changelog\n\n## Unreleased\n\n## 2026.1214.1 - 2026-12-14\n\n## 2026.12.13 - 2026-12-13\n'),
    ['2026.1214.1', '2026.12.13'],
  );
  assert.deepEqual(
    extractGitTagVersions(
      'vsc-v2026.12.13\n0123456789abcdef\trefs/tags/vsc-v2026.1214.1\nfedcba9876543210\trefs/tags/vsc-v2026.1214.1^{}\n',
    ),
    ['2026.12.13', '2026.1214.1'],
  );
  assert.deepEqual(
    extractCompilerTagExtensionVersions(
      'vsc-v2026.1214.1\n0123456789abcdef\trefs/tags/v2027.1.1+stable.2\nfedcba9876543210\trefs/tags/v2027.1.1+stable.2^{}\nv2026.2.30+stable.1\n',
    ),
    ['2027.101.2'],
  );
});

test('release targets match the supported distribution hosts', () => {
  assert.deepEqual([...Object.keys(platforms), ...Object.keys(mingwChecksums)].sort(), hosts);
});

test('the verifier has no publish command', () => {
  const result = spawnSync(process.execPath, [fileURLToPath(new URL('./verify-release.mjs', import.meta.url)), 'publish', version],
    { encoding: 'utf8', timeout: 30000 });
  assert.ifError(result.error);
  assert.equal(result.status, 1);
  assert.match(result.stderr, /Usage: verify-release\.mjs/);
});

test('catalog visibility is not completion until every exact target is validated and no orphaned targets remain', async () => {
  const metadata = {
    publisher: { publisherName: 'tmidorikawa' }, extensionName: 'tsuzuri',
    versions: [
      ...hosts.map(targetPlatform => ({ version, targetPlatform, flags: 1 })),
      ...hosts.map(targetPlatform => ({ version: '0.1.6', targetPlatform, flags: 1 })),
    ],
  };
  const latestMetadata = {
    publisher: { publisherName: 'tmidorikawa' }, extensionName: 'tsuzuri',
    versions: hosts.map(targetPlatform => ({ version, targetPlatform, flags: 1 })),
  };
  assert.equal(verifyMarketplace(version, metadata).validated, true);
  assert.equal(verifyMarketplace(version, metadata, latestMetadata).validated, true);

  const copy = () => structuredClone(metadata);
  const copyLatest = () => structuredClone(latestMetadata);

  const pending = copy();
  pending.versions[1].flags = 0;
  assert.throws(() => verifyMarketplace(version, pending, latestMetadata), /validation is not complete: linux-arm64/);

  const missing = copy();
  missing.versions.splice(0, 1);
  assert.throws(() => verifyMarketplace(version, missing, latestMetadata), /target set mismatch/);

  const unsupported = copy();
  unsupported.versions.push({ version, targetPlatform: 'darwin-x64', flags: 1 });
  assert.throws(() => verifyMarketplace(version, unsupported, latestMetadata), /target set mismatch/);

  const orphanedDarwinX64 = copy();
  orphanedDarwinX64.versions.push({ version: '0.1.1', targetPlatform: 'darwin-x64', flags: 1 });
  assert.throws(() => verifyMarketplace(version, orphanedDarwinX64, latestMetadata),
    /unsupported or orphaned targetPlatform entries: 0\.1\.1@darwin-x64/);

  const orphanedUniversal = copy();
  orphanedUniversal.versions.push({ version: '0.1.0', targetPlatform: undefined, flags: 1 });
  assert.throws(() => verifyMarketplace(version, orphanedUniversal, latestMetadata),
    /unsupported or orphaned targetPlatform entries: 0\.1\.0@universal/);

  const latestOrphaned = copyLatest();
  latestOrphaned.versions.push({ version: '0.1.1', targetPlatform: 'darwin-x64', flags: 1 });
  assert.throws(() => verifyMarketplace(version, metadata, latestOrphaned),
    /IncludeLatestVersionOnly has unsupported or orphaned targetPlatform entries: 0\.1\.1@darwin-x64/);

  const latestStaleHost = copyLatest();
  latestStaleHost.versions[0].version = '0.1.6';
  assert.throws(() => verifyMarketplace(version, metadata, latestStaleHost),
    /IncludeLatestVersionOnly returned unexpected version entries: 0\.1\.6@darwin-arm64/);

  const latestMissingHost = copyLatest();
  latestMissingHost.versions.splice(0, 1);
  assert.throws(() => verifyMarketplace(version, metadata, latestMissingHost),
    /IncludeLatestVersionOnly target set mismatch/);

  const latestUnvalidated = copyLatest();
  latestUnvalidated.versions[0].flags = 0;
  assert.throws(() => verifyMarketplace(version, metadata, latestUnvalidated),
    /IncludeLatestVersionOnly validation is not complete: darwin-arm64/);

  let capturedRequest;
  const deserializedLatest = await queryLatestMarketplace(async (url, options) => {
    capturedRequest = { url, options, body: JSON.parse(options.body) };
    return {
      ok: true,
      status: 200,
      statusText: 'OK',
      json: async () => ({
        results: [{
          extensions: [{
            publisher: { publisherName: 'tmidorikawa' },
            extensionName: 'tsuzuri',
            versions: hosts.map(targetPlatform => ({ version, targetPlatform, flags: 'validated' })),
          }],
        }],
      }),
    };
  });
  assert.match(capturedRequest.url, /\/_apis\/public\/gallery\/extensionquery$/);
  assert.equal(capturedRequest.options.method, 'POST');
  assert.deepEqual(capturedRequest.body.filters[0].criteria, [
    { filterType: 7, value: 'tmidorikawa.tsuzuri' },
    { filterType: 8, value: 'Microsoft.VisualStudio.Code' },
  ]);
  assert.equal(capturedRequest.body.flags, 0x200 | 0x10 | 0x20);
  assert.equal(verifyMarketplace(version, metadata, deserializedLatest).validated, true);

  const wrongPublisher = copy();
  wrongPublisher.publisher.publisherName = 'other';
  assert.throws(() => verifyMarketplace(version, wrongPublisher), /publisher mismatch/);
  assert.throws(() => verifyMarketplace('2026.12.14+stable.1', metadata), /build-date YYYY\.MMDD\.N version/);
  assert.throws(() => verifyMarketplace('2026.12.14', metadata), /build-date YYYY\.MMDD\.N version/);
});

async function versionFixture(directory) {
  const cargo = name => `[package]\nname = "${name}"\nversion = "2026.12.14+stable.1"\n`;
  const files = {
    'Cargo.toml': `${cargo('tsuzuri')}[dependencies]\nserde_json = "1.0"\n`,
    'crates/tsuzuri-diagnostics/Cargo.toml': cargo('tsuzuri-diagnostics'),
    'crates/tsuzuri-fast-backend/Cargo.toml': cargo('tsuzuri-fast-backend'),
    'crates/tsuzuri-stdlib/Cargo.toml': cargo('tsuzuri-stdlib'),
    'Cargo.lock': `[[package]]\nname = "foreign"\nversion = "9.9.9"\n\n${['tsuzuri', 'tsuzuri-diagnostics', 'tsuzuri-fast-backend', 'tsuzuri-stdlib']
      .map(name => `[[package]]\nname = "${name}"\nversion = "2026.12.14+stable.1"\n`).join('\n')}`.replaceAll('\n', '\r\n'),
    'vsc/package.json': `${JSON.stringify({ name: 'tsuzuri', version: '2026.1218.1', publisher: 'tmidorikawa' }, null, 2)}\n`,
    'vsc/package-lock.json': `${JSON.stringify({ name: 'tsuzuri', version: '2026.1218.1', packages: { '': { name: 'tsuzuri', version: '2026.1218.1' }, 'node_modules/other': { version: '1.2.3' } } }, null, 2)}\n`.replaceAll('\n', '\r\n'),
    'README.md': '現在は **2026.12.14+stable.1 — 単一仕様**\nTsuzuri 2026.12.14+stable.1 REPL; enter :quit\n`tsuzuri 2026.12.14+stable.1` の形式\nHistory 2026.12.10\n',
    '_docs/language/01-overview-and-declarations.md': '# Tsuzuri 2026.12.14+stable.1 言語仕様\n',
    '_docs/language.md': '# Tsuzuri 2026.12.14+stable.1 言語仕様\n',
    '_docs/stability.md': '現行バージョンは Tsuzuri 2026.12.14+stable.1）\n例 2026.12.10\n',
    'tests/golden/kg/shop/manifest.json': '{"compiler": "tsuzuri 2026.12.14+stable.1", "schema": "tz-kg/1"}\n',
    'vsc/CHANGELOG.md': '# Changelog\n\n## Unreleased\n\n- A change.\n\n## 2026.1218.1 - 2026-12-18\n\n- Historical.\n',
  };
  for (const [file, text] of Object.entries(files)) {
    await mkdir(path.dirname(path.join(directory, file)), { recursive: true });
    await writeFile(path.join(directory, file), text);
  }
  return files;
}

test('set-version synchronizes compiler, extension, documents and tests without rewriting history', async () => {
  const scratch = path.join(repository, 'target', 'scratch');
  await mkdir(scratch, { recursive: true });
  const directory = await mkdtemp(path.join(scratch, 'vscode-publish-versions-'));
  try {
    const files = await versionFixture(directory);
    await assert.rejects(checkReleaseVersion('2026.1219.1', directory), /vsc\/package.json version mismatch/);
    const expected = { version: '2026.1219.1', compilerVersion: '2026.12.19+stable.1' };
    assert.deepEqual(await setReleaseVersion(expected.version, directory), expected);
    assert.deepEqual(await checkReleaseVersion(expected.version, directory), expected);
    assert.deepEqual(await checkReleaseVersion(undefined, directory), expected);
    const read = file => readFile(path.join(directory, file), 'utf8');
    assert.equal(JSON.parse(await read('vsc/package-lock.json')).packages['node_modules/other'].version, '1.2.3');
    assert.match(await read('Cargo.lock'), /name = "foreign"\r\nversion = "9\.9\.9"/);
    assert.doesNotMatch(await read('Cargo.lock'), /(?<!\r)\n/);
    assert.doesNotMatch(await read('vsc/package-lock.json'), /(?<!\r)\n/);
    assert.equal((await read('README.md')).split(expected.compilerVersion).length - 1, 3);
    assert.match(await read('README.md'), /History 2026\.12\.10/);
    assert.match(await read('_docs/language/01-overview-and-declarations.md'), /^# Tsuzuri 2026\.12\.19\+stable\.1 言語仕様/);
    assert.equal(await read('_docs/language.md'), await read('_docs/language/01-overview-and-declarations.md'));
    assert.match(await read('_docs/stability.md'), /現行バージョンは Tsuzuri 2026\.12\.19\+stable\.1/);
    assert.match(await read('_docs/stability.md'), /例 2026\.12\.10/);
    assert.match(await read('tests/golden/kg/shop/manifest.json'), /"compiler": "tsuzuri 2026\.12\.19\+stable\.1"/);
    assert.match(await read('vsc/CHANGELOG.md'), /## 2026\.1219\.1 - 2026-12-19\n\n- Bundled compiler: `2026\.12\.19\+stable\.1`\.\n\n- A change\./);
    assert.match(await read('vsc/CHANGELOG.md'), /## 2026\.1218\.1 - 2026-12-18\n\n- Historical\./);
    const updated = await Promise.all(Object.keys(files).map(read));
    assert.deepEqual(await setReleaseVersion(expected.version, directory), expected);
    assert.deepEqual(await Promise.all(Object.keys(files).map(read)), updated);
    assert.deepEqual(await setReleaseVersion('2026.1219.2', directory), { version: '2026.1219.2', compilerVersion: '2026.12.19+stable.2' });
    assert.match(await read('vsc/CHANGELOG.md'), /## 2026\.1219\.2 - 2026-12-19\n\n- Bundled compiler: `2026\.12\.19\+stable\.2`/);
    assert.match(await read('vsc/CHANGELOG.md'), /## 2026\.1219\.1 - 2026-12-19/);
    await assert.rejects(setReleaseVersion(expected.version, directory), /Cannot lower compiler version/);
    await writeFile(path.join(directory, 'Cargo.toml'), (await read('Cargo.toml')).replace('2026.12.19+stable.2', '2026.12.19+stable.1'));
    await assert.rejects(checkReleaseVersion('2026.1219.2', directory), /Cargo.toml compiler version mismatch/);
  } finally {
    await rm(directory, { recursive: true, force: true });
  }
});

test('vscode-publish set-version and check-version synchronize _pages versions and downloads when _pages exists', async () => {
  const scratch = path.join(repository, 'target', 'scratch');
  await mkdir(scratch, { recursive: true });
  const directory = await mkdtemp(path.join(scratch, 'vscode-publish-pages-'));
  try {
    await versionFixture(directory);
    await cp(path.join(repository, '_pages'), path.join(directory, '_pages'), { recursive: true });
    const updated = await setReleaseVersion('2026.1220.2', directory);
    assert.deepEqual(updated, { version: '2026.1220.2', compilerVersion: '2026.12.20+stable.2' });
    assert.deepEqual(await checkReleaseVersion('2026.1220.2', directory), updated);
    const specJs = await readFile(path.join(directory, '_pages/spec-data.js'), 'utf8');
    assert.match(specJs, /"extensionVersion": "2026\.1220\.2"/);
    assert.match(specJs, /"compilerVersion": "2026\.12\.20\+stable\.2"/);
    await writeFile(path.join(directory, '_pages/spec-data.js'), specJs.replace('2026.1220.2', '2026.1220.1'));
    await assert.rejects(checkReleaseVersion('2026.1220.2', directory), /_pages\/spec-data\.js is out of sync/);
  } finally {
    await rm(directory, { recursive: true, force: true });
  }
});

test('VSIX checks cover all five hosts and reject mismatched or tampered packages', async () => {
  const scratch = path.join(repository, 'target', 'scratch');
  await mkdir(scratch, { recursive: true });
  const directory = await mkdtemp(path.join(scratch, 'vscode-publish-skill-'));
  try {
    for (const host of hosts) {
      const file = await fixture(directory, host);
      const result = await verifyVsix(version, host, file);
      assert.equal(result.host, host);
      assert.equal(result.compilerVersion, '2026.12.14+stable.1');
    }
    const file = path.join(directory, `tsuzuri-${version}-linux-x64.vsix`);
    await writeFile(`${file}.sha256`, `${'0'.repeat(64)}  ${path.basename(file)}\n`);
    await assert.rejects(verifyVsix(version, 'linux-x64', file), /SHA-256 mismatch/);
    const stale = path.join(directory, 'stale');
    await mkdir(stale);
    const staleFile = await fixture(stale, 'darwin-arm64', undefined, 'darwin-arm64', '2026.1214.2', '2026-12-14', '2026.12.14+stable.1');
    await assert.rejects(verifyVsix('2026.1214.2', 'darwin-arm64', staleFile), /Bundled compiler version mismatch: expected tsuzuri 2026\.12\.14\+stable\.2, got tsuzuri 2026\.12\.14\+stable\.1/);
    const missing = path.join(directory, 'missing-compiler');
    await mkdir(missing);
    const missingFile = await fixture(missing, 'darwin-arm64', undefined, 'darwin-arm64', version, '2026-12-14', null);
    await assert.rejects(verifyVsix(version, 'darwin-arm64', missingFile), /Bundled compiler version mismatch: .*got missing/);
    const mismatch = path.join(directory, 'mismatch');
    await mkdir(mismatch);
    const bad = await fixture(mismatch, 'darwin-arm64', 'x64');
    await assert.rejects(verifyVsix(version, 'darwin-arm64', bad), /Toolchain host mismatch/);
    await assert.rejects(verifyVsix(version, 'darwin-x64', bad), /Unsupported release target/);
    const identity = path.join(directory, 'identity');
    await mkdir(identity);
    const wrongTarget = await fixture(identity, 'darwin-arm64', undefined, 'linux-x64');
    await assert.rejects(verifyVsix(version, 'darwin-arm64', wrongTarget), /VSIX TargetPlatform mismatch/);
    const wrongDateNotes = path.join(directory, 'wrong-date');
    await mkdir(wrongDateNotes);
    const mismatchedNotes = await fixture(wrongDateNotes, 'darwin-arm64', undefined, 'darwin-arm64', '2026.1214.2', '2026-12-13');
    await assert.rejects(verifyVsix('2026.1214.2', 'darwin-arm64', mismatchedNotes), /Missing release notes/);
  } finally {
    await rm(directory, { recursive: true, force: true });
  }
});

test('check-parity passes on the repository and catches missing attributes, SIMD types, manifest sections, keywords, and mirror drift', async () => {
  const result = await checkExtensionParity(repository);
  assert.equal(result.ok, true);
  assert.ok(result.attributes >= 26, `expected >=26 attributes, got ${result.attributes}`);
  assert.equal(result.simdTypes, 30);
  assert.ok(result.manifestSections >= 9, `expected >=9 manifest sections, got ${result.manifestSections}`);
  assert.ok(result.stdlibCompletions > 1900, `expected >1900 stdlib completions, got ${result.stdlibCompletions}`);

  const scratch = path.join(repository, 'target', 'scratch');
  await mkdir(scratch, { recursive: true });
  const copyRoot = await mkdtemp(path.join(scratch, 'vscode-publish-parity-'));
  try {
    const files = [
      'vsc/src/core.ts',
      'vsc/src/editor.ts',
      'vsc/src/extension.ts',
      'vsc/src/testing.ts',
      'vsc/syntaxes/tsuzuri.tmLanguage.json',
      'src/lexer.rs',
      'crates/tsuzuri-stdlib/src/lib.rs',
      'src/syntax.rs',
      'src/numeric.rs',
      'src/check/builtins.rs',
      'src/package.rs',
      'src/capabilities.rs',
      'src/parser.rs',
      'src/parse_control.rs',
      '.claude/skills/vscode-publish/SKILL.md',
      '.claude/skills/vscode-publish/scripts/verify-release.mjs',
      '.claude/skills/vscode-publish/scripts/verify-release.test.mjs',
      '.agents/skills/vscode-publish/SKILL.md',
      '.agents/skills/vscode-publish/scripts/verify-release.mjs',
      '.agents/skills/vscode-publish/scripts/verify-release.test.mjs',
    ];
    for (const rel of files) {
      await mkdir(path.dirname(path.join(copyRoot, rel)), { recursive: true });
      await cp(path.join(repository, rel), path.join(copyRoot, rel));
    }
    await mkdir(path.join(copyRoot, 'std'), { recursive: true });
    await writeFile(path.join(copyRoot, 'std/Sample.tz'), 'pure def hello :: i64 -> i64 = \\x -> x\n');

    const grammarPath = path.join(copyRoot, 'vsc/syntaxes/tsuzuri.tmLanguage.json');
    const originalGrammar = await readFile(grammarPath, 'utf8');
    await writeFile(grammarPath, originalGrammar.replace('|soa|', '|'));
    await assert.rejects(checkExtensionParity(copyRoot), /grammar attribute @soa/);
    await writeFile(grammarPath, originalGrammar.replace('mask(?:8(?:x16|x32)|16(?:x8|x16)|32(?:x4|x8)|64(?:x2|x4))|', ''));
    await assert.rejects(checkExtensionParity(copyRoot), /grammar type mask8x16/);
    await writeFile(grammarPath, originalGrammar);

    const editorPath = path.join(copyRoot, 'vsc/src/editor.ts');
    const originalEditor = await readFile(editorPath, 'utf8');
    await writeFile(editorPath, originalEditor.replace(' mask64x4', ''));
    await assert.rejects(checkExtensionParity(copyRoot), /editor\.ts types missing 'mask64x4'/);
    await writeFile(editorPath, originalEditor.replace(' tzroutine', ''));
    await assert.rejects(checkExtensionParity(copyRoot), /editor\.ts keywords missing contextual keyword 'tzroutine'/);
    await writeFile(editorPath, originalEditor);

    const corePath = path.join(copyRoot, 'vsc/src/core.ts');
    const originalCore = await readFile(corePath, 'utf8');
    await writeFile(corePath, originalCore.replace("'sources', ", ''));
    await assert.rejects(checkExtensionParity(copyRoot), /validManifestSections missing 'sources'/);
    await writeFile(corePath, originalCore);

    const mirrorPath = path.join(copyRoot, '.agents/skills/vscode-publish/SKILL.md');
    await writeFile(mirrorPath, `${await readFile(mirrorPath, 'utf8')}\ndrift\n`);
    await assert.rejects(checkExtensionParity(copyRoot), /Skill mirror drifted: \.agents\/skills\/vscode-publish\/SKILL\.md/);
  } finally {
    await rm(copyRoot, { recursive: true, force: true });
  }
});

async function createMatchingCliArchive(outputDir, host, targetVersion) {
  const compiler = compilerVersion(targetVersion);
  const [platform, arch] = host.split('-');
  const isWindows = host.startsWith('win32-');
  const toolSuffix = isWindows ? '.exe' : '';
  const rootName = `tsuzuri-${compiler}-${host}`;
  const staging = await mkdtemp(path.join(outputDir, `.cli-stage-${host}-`));
  const tree = path.join(staging, rootName);
  try {
    await mkdir(path.join(tree, 'bin'), { recursive: true });
    await mkdir(path.join(tree, 'licenses'), { recursive: true });
    await mkdir(path.join(tree, 'share', 'lldb'), { recursive: true });
    await mkdir(path.join(tree, 'share', 'natvis'), { recursive: true });
    await mkdir(path.join(tree, 'share', 'runtime'), { recursive: true });
    const tools = [
      'tsuzuri',
      'tsuzuri-clang',
      'clang',
      'wasm-ld',
      ...(host === 'darwin-arm64' ? ['dsymutil', 'llvm-link'] : []),
      ...(host === 'win32-arm64' ? ['ld.lld'] : []),
    ];
    for (const tool of tools) {
      const p = path.join(tree, 'bin', `${tool}${toolSuffix}`);
      await writeFile(p, `bin:${tool}:${host}`, 'utf8');
      if (!isWindows) await chmod(p, 0o755);
    }
    await writeFile(path.join(tree, 'share/lldb/tsuzuri_lldb.py'), 'def __lldb_init_module(debugger, internal_dict):\n    pass\n');
    await writeFile(path.join(tree, 'share/natvis/tsuzuri.natvis'), '<AutoVisualizer />\n');
    const objectCount = runtimeObjectCount(platform);
    const objects = [];
    for (let i = 0; i < objectCount; i += 1) {
      const file = `obj-${i}.o`;
      objects.push({ file, key: `k-${i}` });
      await writeFile(path.join(tree, 'share/runtime', file), `obj-${i}`, 'utf8');
    }
    await writeFile(
      path.join(tree, 'share/runtime/manifest.json'),
      `${JSON.stringify({ format: 2, resource_fingerprint: 'c'.repeat(64), objects }, null, 2)}\n`,
    );
    await writeFile(path.join(tree, 'licenses/Tsuzuri.txt'), 'Apache-2.0\n');
    await writeFile(path.join(tree, 'licenses/musl-COPYRIGHT.txt'), 'MIT\n');
    await writeFile(path.join(tree, 'licenses/rust-crates.txt'), 'crates\n');
    await writeFile(path.join(tree, 'licenses', mingwChecksums[host] ? 'llvm-mingw.txt' : 'Zig.txt'), 'license\n');

    const files = await entries(tree);
    const id = createHash('sha256').update(JSON.stringify(files)).digest('hex');
    const manifest = {
      version: 1,
      platform,
      arch,
      compiler: `tsuzuri ${compiler}`,
      zig: mingwChecksums[host] ? null : zigVersion,
      mingw: mingwChecksums[host] ? mingwVersion : null,
      llvm: 21,
      toolVersions: { clang: 'clang version 21.1.8', 'wasm-ld': 'LLD 21.1.8' },
      id,
      files,
    };
    await writeFile(path.join(tree, 'manifest.json'), `${JSON.stringify(manifest, null, 2)}\n`);

    const filename = archiveFilename(compiler, host);
    const archivePath = path.join(outputDir, filename);
    if (isWindows) {
      const zip = new ZipFile();
      for (const item of [...files, { path: 'manifest.json' }]) {
        zip.addFile(path.join(tree, ...item.path.split('/')), `${rootName}/${item.path}`);
      }
      zip.end();
      await pipeline(zip.outputStream, createWriteStream(archivePath));
    } else {
      execFileSync('tar', ['--no-xattrs', '-czf', archivePath, '-C', staging, rootName], {
        stdio: 'ignore',
        env: { ...process.env, COPYFILE_DISABLE: '1' },
      });
    }
    const sha256 = await digest(archivePath);
    await writeFile(`${archivePath}.sha256`, `${sha256}  ${filename}\n`, 'utf8');
    return { archivePath, sha256, toolchainId: id };
  } finally {
    await rm(staging, { recursive: true, force: true });
  }
}

test('verify-pair enforces identical toolchainId between VSIX and CLI archives across all five hosts', async () => {
  const scratch = path.join(repository, 'target', 'scratch');
  await mkdir(scratch, { recursive: true });
  const directory = await mkdtemp(path.join(scratch, 'vscode-publish-pair-'));
  try {
    const vsixRoot = path.join(directory, 'vsix');
    const cliRoot = path.join(directory, 'cli');
    await mkdir(vsixRoot, { recursive: true });
    await mkdir(cliRoot, { recursive: true });

    const toolchainIds = new Map();
    for (const host of hosts) {
      const cli = await createMatchingCliArchive(cliRoot, host, version);
      toolchainIds.set(host, cli.toolchainId);
      const hostVsixDir = path.join(vsixRoot, host);
      await mkdir(hostVsixDir, { recursive: true });
      await fixture(hostVsixDir, host, undefined, host, version, '2026-12-14', compilerVersion(version), cli.toolchainId);
    }

    const result = await verifyReleasePair(version, vsixRoot, cliRoot, {
      writeSha256Sums: true,
      scratchRoot: directory,
    });
    assert.equal(result.version, version);
    assert.equal(result.compilerVersion, '2026.12.14+stable.1');
    assert.equal(result.tag, 'v2026.12.14+stable.1');
    assert.equal(result.hosts.length, 5);
    assert.equal(result.cliAssetFiles.length, 11);
    for (const item of result.hosts) {
      assert.equal(item.toolchainId, toolchainIds.get(item.host));
    }

    // Tamper one VSIX toolchainId and confirm verify-pair rejects the mismatch.
    await fixture(
      path.join(vsixRoot, 'linux-x64'),
      'linux-x64',
      undefined,
      'linux-x64',
      version,
      '2026-12-14',
      compilerVersion(version),
      'f'.repeat(64),
    );
    await assert.rejects(
      verifyReleasePair(version, vsixRoot, cliRoot, { scratchRoot: directory }),
      /Toolchain identity mismatch between VSIX .* and CLI archive .* for linux-x64/,
    );
  } finally {
    await rm(directory, { recursive: true, force: true });
  }
});
