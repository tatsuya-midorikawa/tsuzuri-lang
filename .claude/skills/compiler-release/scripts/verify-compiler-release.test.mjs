import assert from 'node:assert/strict';
import { execFileSync, spawnSync } from 'node:child_process';
import { createHash } from 'node:crypto';
import { chmod, mkdir, mkdtemp, readdir, readFile, rm, writeFile } from 'node:fs/promises';
import * as path from 'node:path';
import { test } from 'node:test';
import { fileURLToPath } from 'node:url';
import { deflateRawSync } from 'node:zlib';
import {
  archiveFilename,
  checkCompilerReleaseVersion,
  checkPages,
  checkSkillMirrors,
  compilerVersionFromExtension,
  expectedReleaseAssetNames,
  extractCompilerVersionsFromReleases,
  extractCompilerVersionsFromTags,
  extractZipWithNode,
  hosts,
  normalizeCompilerVersion,
  parseCompilerVersion,
  parseZipEntriesFromBuffer,
  renderReleaseNotes,
  resolveNextCompilerVersion,
  setCompilerReleaseVersion,
  syncPages,
  validateArchiveEntryPaths,
  verifyArtifactZip,
  verifyCliArchive,
  verifyGitHubRelease,
  verifyReleaseBundleDir,
} from './verify-compiler-release.mjs';
import {
  digest,
  entries,
  mingwChecksums,
  mingwVersion,
  platforms,
  zigVersion,
} from '../../../../scripts/toolchain/bundle.mjs';
import { runtimeObjectCount } from '../../../../scripts/toolchain/runtime.mjs';

const repository = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '../../../..');
const sampleVersion = '2026.12.31+stable.1';

const CRC32_TABLE = (() => {
  const table = new Uint32Array(256);
  for (let i = 0; i < 256; i += 1) {
    let c = i;
    for (let k = 0; k < 8; k += 1) {
      c = (c & 1) !== 0 ? 0xedb88320 ^ (c >>> 1) : c >>> 1;
    }
    table[i] = c >>> 0;
  }
  return table;
})();

function crc32(buffer) {
  let crc = 0xffffffff;
  for (let i = 0; i < buffer.length; i += 1) {
    crc = CRC32_TABLE[(crc ^ buffer[i]) & 0xff] ^ (crc >>> 8);
  }
  return (crc ^ 0xffffffff) >>> 0;
}

async function collectRelativeFiles(baseDir, prefix = '') {
  const result = [];
  for (const name of (await readdir(baseDir, { withFileTypes: true })).sort((a, b) => a.name.localeCompare(b.name))) {
    const rel = prefix ? `${prefix}/${name.name}` : name.name;
    const full = path.join(baseDir, name.name);
    if (name.isDirectory()) {
      result.push(...(await collectRelativeFiles(full, rel)));
    } else if (name.isFile()) {
      result.push({ rel, data: await readFile(full) });
    }
  }
  return result;
}

async function writePortableZip(sourceDir, entryNames, outputZipPath) {
  const fileItems = [];
  for (const entryName of entryNames) {
    const full = path.join(sourceDir, entryName);
    let isDir = false;
    try {
      const childList = await readdir(full);
      isDir = Array.isArray(childList);
    } catch {
      // Not a directory; treat as single file.
      isDir = false;
    }
    if (isDir) {
      fileItems.push(...(await collectRelativeFiles(full, entryName)));
    } else {
      fileItems.push({ rel: entryName, data: await readFile(full) });
    }
  }

  const localParts = [];
  const centralParts = [];
  let offset = 0;

  for (const item of fileItems) {
    const nameBytes = Buffer.from(item.rel, 'utf8');
    const compressed = deflateRawSync(item.data);
    const checksum = crc32(item.data);

    const localHeader = Buffer.alloc(30);
    localHeader.writeUInt32LE(0x04034b50, 0);
    localHeader.writeUInt16LE(20, 4);
    localHeader.writeUInt16LE(0, 6);
    localHeader.writeUInt16LE(8, 8);
    localHeader.writeUInt16LE(0, 10);
    localHeader.writeUInt16LE(0, 12);
    localHeader.writeUInt32LE(checksum, 14);
    localHeader.writeUInt32LE(compressed.length, 18);
    localHeader.writeUInt32LE(item.data.length, 22);
    localHeader.writeUInt16LE(nameBytes.length, 26);
    localHeader.writeUInt16LE(0, 28);

    const centralHeader = Buffer.alloc(46);
    centralHeader.writeUInt32LE(0x02014b50, 0);
    centralHeader.writeUInt16LE(20, 4);
    centralHeader.writeUInt16LE(20, 6);
    centralHeader.writeUInt16LE(0, 8);
    centralHeader.writeUInt16LE(8, 10);
    centralHeader.writeUInt16LE(0, 12);
    centralHeader.writeUInt16LE(0, 14);
    centralHeader.writeUInt32LE(checksum, 16);
    centralHeader.writeUInt32LE(compressed.length, 20);
    centralHeader.writeUInt32LE(item.data.length, 24);
    centralHeader.writeUInt16LE(nameBytes.length, 28);
    centralHeader.writeUInt16LE(0, 30);
    centralHeader.writeUInt16LE(0, 32);
    centralHeader.writeUInt16LE(0, 34);
    centralHeader.writeUInt16LE(0, 36);
    centralHeader.writeUInt32LE((0o100644 << 16) >>> 0, 38);
    centralHeader.writeUInt32LE(offset, 42);

    localParts.push(localHeader, nameBytes, compressed);
    centralParts.push(centralHeader, nameBytes);
    offset += localHeader.length + nameBytes.length + compressed.length;
  }

  const centralDirectory = Buffer.concat(centralParts);
  const eocd = Buffer.alloc(22);
  eocd.writeUInt32LE(0x06054b50, 0);
  eocd.writeUInt16LE(0, 4);
  eocd.writeUInt16LE(0, 6);
  eocd.writeUInt16LE(fileItems.length, 8);
  eocd.writeUInt16LE(fileItems.length, 10);
  eocd.writeUInt32LE(centralDirectory.length, 12);
  eocd.writeUInt32LE(offset, 16);
  eocd.writeUInt16LE(0, 20);

  await writeFile(outputZipPath, Buffer.concat([...localParts, centralDirectory, eocd]));
}

async function buildArchiveFromTree(stagingParent, rootName, outputArchive, isZip) {
  if (isZip) {
    await writePortableZip(stagingParent, [rootName], outputArchive);
  } else {
    execFileSync('tar', ['--no-xattrs', '-czf', outputArchive, '-C', stagingParent, rootName], {
      stdio: 'ignore',
      env: { ...process.env, COPYFILE_DISABLE: '1' },
    });
  }
}

async function createCliArchiveFixture(
  outputDir,
  host,
  {
    compilerVersion = sampleVersion,
    recordedCompiler = `tsuzuri ${compilerVersion}`,
    manifestArch,
    includeForbiddenDebugger = false,
    omitTool,
    stageLeakInRuntime = false,
    executableScript = false,
  } = {},
) {
  const [platform, arch] = host.split('-');
  const isWindows = host.startsWith('win32-');
  const toolSuffix = isWindows ? '.exe' : '';
  const rootName = `tsuzuri-${compilerVersion}-${host}`;
  const staging = await mkdtemp(path.join(outputDir, `.fixture-stage-${host}-`));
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
    ].filter(name => name !== omitTool);

    for (const tool of tools) {
      const toolPath = path.join(tree, 'bin', `${tool}${toolSuffix}`);
      if (executableScript && !isWindows && tool === 'tsuzuri') {
        const script = [
          '#!/bin/sh',
          'if [ "$1" = "--version" ]; then',
          `  printf '%s\\n' 'tsuzuri ${compilerVersion}'`,
          '  exit 0',
          'fi',
          'if [ "$1" = "toolchain" ] && [ "$2" = "info" ]; then',
          '  root="$(CDPATH= cd -- "$(dirname -- "$0")/.." && pwd -P)"',
          `  printf 'tsuzuri %s\\n' '${compilerVersion}'`,
          '  printf "distribution: %s (id aaaaaaaaaaaa)\\n" "$root"',
          '  printf "TSUZURI_CLANG: bundled %s/bin/tsuzuri-clang (clang 21.1.8)\\n" "$root"',
          '  printf "TSUZURI_WASM_LD: bundled %s/bin/wasm-ld (LLD 21.1.8)\\n" "$root"',
          '  exit 0',
          'fi',
          'exit 2',
          '',
        ].join('\n');
        await writeFile(toolPath, script, 'utf8');
      } else {
        await writeFile(toolPath, `binary:${tool}:${host}`, 'utf8');
      }
      if (!isWindows) await chmod(toolPath, 0o755);
    }

    if (includeForbiddenDebugger) {
      await writeFile(path.join(tree, 'codelldb.vsix'), 'forbidden-vsix', 'utf8');
    }

    await writeFile(path.join(tree, 'share/lldb/tsuzuri_lldb.py'), 'def __lldb_init_module(debugger, internal_dict):\n    pass\n');
    await writeFile(path.join(tree, 'share/natvis/tsuzuri.natvis'), '<AutoVisualizer />\n');

    const objectCount = runtimeObjectCount(platform);
    const objects = [];
    for (let i = 0; i < objectCount; i += 1) {
      const file = `obj-${i}.o`;
      objects.push({ file, key: `k-${i}` });
      const payload = stageLeakInRuntime && i === 0 ? 'bad /.toolchain-stage-abc/cpu.c' : `runtime-object-${i}`;
      await writeFile(path.join(tree, 'share/runtime', file), payload, 'utf8');
    }
    await writeFile(
      path.join(tree, 'share/runtime/manifest.json'),
      `${JSON.stringify({ format: 2, resource_fingerprint: 'b'.repeat(64), objects }, null, 2)}\n`,
    );

    await writeFile(path.join(tree, 'licenses/Tsuzuri.txt'), 'Apache-2.0\n');
    await writeFile(path.join(tree, 'licenses/musl-COPYRIGHT.txt'), 'MIT\n');
    await writeFile(path.join(tree, 'licenses/rust-crates.txt'), 'crates\n');
    await writeFile(
      path.join(tree, 'licenses', mingwChecksums[host] ? 'llvm-mingw.txt' : 'Zig.txt'),
      'toolchain-license\n',
    );

    const files = await entries(tree);
    const id = createHash('sha256').update(JSON.stringify(files)).digest('hex');
    const manifest = {
      version: 1,
      platform,
      arch: manifestArch ?? arch,
      compiler: recordedCompiler,
      zig: mingwChecksums[host] ? null : zigVersion,
      mingw: mingwChecksums[host] ? mingwVersion : null,
      llvm: 21,
      toolVersions: { clang: 'clang version 21.1.8', 'wasm-ld': 'LLD 21.1.8' },
      id,
      files,
    };
    await writeFile(path.join(tree, 'manifest.json'), `${JSON.stringify(manifest, null, 2)}\n`);

    const filename = archiveFilename(compilerVersion, host);
    const archivePath = path.join(outputDir, filename);
    await buildArchiveFromTree(staging, rootName, archivePath, isWindows);
    const sha256 = await digest(archivePath);
    await writeFile(`${archivePath}.sha256`, `${sha256}  ${filename}\n`, 'utf8');
    return { archivePath, sha256, toolchainId: id, filename };
  } finally {
    await rm(staging, { recursive: true, force: true });
  }
}

test('compiler version parsing, extension conversion, tag extraction, and same-day auto-increment', () => {
  assert.equal(normalizeCompilerVersion('v2026.12.31+stable.1'), '2026.12.31+stable.1');
  assert.equal(normalizeCompilerVersion('2026.12.31+stable.1'), '2026.12.31+stable.1');

  assert.deepEqual(parseCompilerVersion('2026.12.31+stable.1'), {
    compilerVersion: '2026.12.31+stable.1',
    tag: 'v2026.12.31+stable.1',
    extensionVersion: '2026.1231.1',
    year: 2026,
    month: 12,
    day: 31,
    mmdd: 1231,
    sequence: 1,
    datePrefix: '2026.12.31',
    isoDate: '2026-12-31',
  });
  assert.deepEqual(parseCompilerVersion('2027.1.5+stable.12'), {
    compilerVersion: '2027.1.5+stable.12',
    tag: 'v2027.1.5+stable.12',
    extensionVersion: '2027.105.12',
    year: 2027,
    month: 1,
    day: 5,
    mmdd: 105,
    sequence: 12,
    datePrefix: '2027.1.5',
    isoDate: '2027-01-05',
  });
  assert.equal(compilerVersionFromExtension('2027.105.12'), '2027.1.5+stable.12');

  for (const invalid of [
    '0.1.9',
    'v2026.12.31+stable.1',
    '2026.1231.1',
    '2026.12.31',
    '2027.01.05+stable.1',
    '2026.12.31+stable.0',
    '2026.12.31+stable.01',
    '2026.2.29+stable.1',
    '2026.13.1+stable.1',
    '2026.12.31+stable.2147483648',
  ]) {
    assert.throws(
      () => parseCompilerVersion(invalid),
      /YYYY\.MM\.DD\+stable\.N|Invalid calendar date|Invalid release sequence/,
      invalid,
    );
  }

  const tags = [
    'vsc-v0.1.9',
    'vsc-v2026.12.14+stable.2',
    'vsc-v2026.1230.2',
    '0123456789abcdef\trefs/tags/v2026.12.31+stable.1',
    'fedcba9876543210\trefs/tags/v2026.12.31+stable.1^{}',
  ].join('\n');
  assert.deepEqual(extractCompilerVersionsFromTags(tags), ['2026.12.30+stable.2', '2026.12.31+stable.1']);

  assert.deepEqual(
    extractCompilerVersionsFromReleases([
      { tagName: 'v2026.12.31+stable.2' },
      { tagName: 'vsc-v2027.105.1' },
      { tagName: 'unrelated-tag' },
    ]),
    ['2026.12.31+stable.2', '2027.1.5+stable.1'],
  );

  assert.deepEqual(resolveNextCompilerVersion(['2026.12.30+stable.2'], '2026-12-31'), {
    date: '2026-12-31',
    compilerVersion: '2026.12.31+stable.1',
    tag: 'v2026.12.31+stable.1',
    extensionVersion: '2026.1231.1',
    sequence: 1,
    existingSameDay: [],
  });
  assert.deepEqual(
    resolveNextCompilerVersion(['2026.12.31+stable.1', '2026.12.31+stable.3'], new Date(2026, 11, 31, 18, 0)),
    {
      date: '2026-12-31',
      compilerVersion: '2026.12.31+stable.4',
      tag: 'v2026.12.31+stable.4',
      extensionVersion: '2026.1231.4',
      sequence: 4,
      existingSameDay: ['2026.12.31+stable.1', '2026.12.31+stable.3'],
    },
  );
});

test('release hosts match the five supported toolchain platforms and verifier has no publish subcommand', async () => {
  assert.deepEqual([...Object.keys(platforms), ...Object.keys(mingwChecksums)].sort(), [...hosts]);
  const vscodeWorkflow = await readFile(path.join(repository, '.github/workflows/vscode.yml'), 'utf8');
  assert.match(vscodeWorkflow, /^\s+- v\[1-9\]\*\s*$/m, 'vscode.yml must trigger on v[1-9]* compiler release tags');
  assert.doesNotMatch(
    vscodeWorkflow,
    /^\s+- [^\n]*\*\+[^\n]*$/m,
    'GitHub Actions tag filter patterns treat + as a quantifier and reject *+',
  );
  assert.match(vscodeWorkflow, /^  decide:\s*$/m, 'vscode.yml must include the duplicate-build decide job');
  assert.match(vscodeWorkflow, /^\s+needs: \[decide\]\s*$/m, 'vscode.yml package job must depend on decide');
  const checked = await checkCompilerReleaseVersion(undefined, repository);
  assert.match(checked.compilerVersion, /^\d{4}\.\d{1,2}\.\d{1,2}\+stable\.\d+$/);
  assert.equal(checked.tag, `v${checked.compilerVersion}`);

  const result = spawnSync(
    process.execPath,
    [fileURLToPath(new URL('./verify-compiler-release.mjs', import.meta.url)), 'publish', sampleVersion],
    { encoding: 'utf8', timeout: 30000 },
  );
  assert.ifError(result.error);
  assert.equal(result.status, 1);
  assert.match(result.stderr, /Usage: verify-compiler-release\.mjs/);
});

async function createVersionTreeFixture(directory) {
  const cargo = name => `[package]\nname = "${name}"\nversion = "2026.12.30+stable.2"\n`;
  const files = {
    'Cargo.toml': `${cargo('tsuzuri')}[dependencies]\nserde_json = "1.0"\n`,
    'crates/tsuzuri-diagnostics/Cargo.toml': cargo('tsuzuri-diagnostics'),
    'crates/tsuzuri-fast-backend/Cargo.toml': cargo('tsuzuri-fast-backend'),
    'crates/tsuzuri-stdlib/Cargo.toml': cargo('tsuzuri-stdlib'),
    'Cargo.lock': `[[package]]\nname = "foreign"\nversion = "9.9.9"\n\n${[
      'tsuzuri',
      'tsuzuri-diagnostics',
      'tsuzuri-fast-backend',
      'tsuzuri-stdlib',
    ]
      .map(name => `[[package]]\nname = "${name}"\nversion = "2026.12.30+stable.2"\n`)
      .join('\n')}`.replaceAll('\n', '\r\n'),
    'vsc/package.json': `${JSON.stringify({ name: 'tsuzuri', version: '2026.1230.2', publisher: 'tmidorikawa' }, null, 2)}\n`,
    'vsc/package-lock.json': `${JSON.stringify(
      {
        name: 'tsuzuri',
        version: '2026.1230.2',
        packages: { '': { name: 'tsuzuri', version: '2026.1230.2' }, 'node_modules/dep': { version: '1.0.0' } },
      },
      null,
      2,
    )}\n`.replaceAll('\n', '\r\n'),
    'README.md':
      '現在は **2026.12.30+stable.2 — 単一仕様**\nTsuzuri 2026.12.30+stable.2 REPL; enter :quit\n`tsuzuri 2026.12.30+stable.2` の形式\n過去版 2026.12.14+stable.1\n',
    '_docs/language/01-overview-and-declarations.md': '# Tsuzuri 2026.12.30+stable.2 言語仕様\n',
    '_docs/language.md': '# Tsuzuri 2026.12.30+stable.2 言語仕様\n',
    '_docs/stability.md': '現行バージョンは Tsuzuri 2026.12.30+stable.2）\n履歴 2026.12.10\n',
    'tests/golden/kg/shop/manifest.json': '{"compiler": "tsuzuri 2026.12.30+stable.2", "schema": "tz-kg/1"}\n',
    'vsc/CHANGELOG.md': '# Changelog\n\n## Unreleased\n\n- Improved codegen.\n\n## 2026.1230.2 - 2026-12-30\n\n- Previous.\n',
  };
  for (const [file, content] of Object.entries(files)) {
    await mkdir(path.dirname(path.join(directory, file)), { recursive: true });
    await writeFile(path.join(directory, file), content);
  }
  return files;
}

test('set-version and check-version keep compiler, extension, lockfiles, and docs synchronized', async () => {
  const scratch = path.join(repository, 'target', 'scratch');
  await mkdir(scratch, { recursive: true });
  const directory = await mkdtemp(path.join(scratch, 'compiler-release-versions-'));
  try {
    await createVersionTreeFixture(directory);
    const updated = await setCompilerReleaseVersion('v2026.12.31+stable.1', directory);
    assert.deepEqual(updated, {
      compilerVersion: '2026.12.31+stable.1',
      tag: 'v2026.12.31+stable.1',
      extensionVersion: '2026.1231.1',
    });
    assert.deepEqual(await checkCompilerReleaseVersion('2026.12.31+stable.1', directory), updated);
    assert.deepEqual(await checkCompilerReleaseVersion(undefined, directory), updated);

    const read = rel => readFile(path.join(directory, rel), 'utf8');
    assert.doesNotMatch(await read('Cargo.lock'), /(?<!\r)\n/);
    assert.doesNotMatch(await read('vsc/package-lock.json'), /(?<!\r)\n/);
    assert.match(await read('README.md'), /過去版 2026\.12\.14\+stable\.1/);
    assert.match(await read('vsc/CHANGELOG.md'), /## 2026\.1231\.1 - 2026-12-31\n\n- Bundled compiler: `2026\.12\.31\+stable\.1`\./);

    await assert.rejects(
      setCompilerReleaseVersion('2026.12.30+stable.2', directory),
      /Cannot lower compiler version/,
    );

    await writeFile(
      path.join(directory, '_docs/stability.md'),
      '現行バージョンは Tsuzuri 2026.12.30+stable.2）\n',
    );
    await assert.rejects(
      checkCompilerReleaseVersion('2026.12.31+stable.1', directory),
      /_docs\/stability\.md compiler version mismatch/,
    );
  } finally {
    await rm(directory, { recursive: true, force: true });
  }
});

test('archive entry path validation rejects path traversal, absolute paths, AppleDouble files, and duplicates', () => {
  assert.throws(() => validateArchiveEntryPaths('../escape\n', 'bad.tar.gz'), /path traversal/);
  assert.throws(() => validateArchiveEntryPaths('root/../../etc/passwd\n', 'bad.tar.gz'), /path traversal/);
  assert.throws(() => validateArchiveEntryPaths('/abs/file\n', 'bad.tar.gz'), /absolute path/);
  assert.throws(() => validateArchiveEntryPaths('C:/win/file\n', 'bad.zip'), /drive letter/);
  assert.throws(() => validateArchiveEntryPaths('root\\win\\file\n', 'bad.zip'), /backslash/);
  assert.throws(() => validateArchiveEntryPaths('root/._clang\n', 'bad.tar.gz'), /AppleDouble/);
  assert.throws(() => validateArchiveEntryPaths('root/bin/tsuzuri\nroot/bin/tsuzuri\n', 'bad.tar.gz'), /Duplicate archive entry/);
});

test('CLI archives, artifact ZIPs, bundle-dir SHA256SUMS, release notes, and GitHub Release metadata verify all five hosts', async () => {
  const scratch = path.join(repository, 'target', 'scratch');
  await mkdir(scratch, { recursive: true });
  const directory = await mkdtemp(path.join(scratch, 'compiler-release-bundle-'));
  try {
    const distDir = path.join(directory, 'dist');
    await mkdir(distDir, { recursive: true });
    const currentHost = `${process.platform}-${process.arch}`;
    for (const host of hosts) {
      await createCliArchiveFixture(distDir, host, {
        executableScript: host === currentHost && process.platform !== 'win32',
      });
    }

    // Wrap one host archive + sidecar inside a simulated GitHub Actions artifact ZIP and verify digest + flat contents.
    const artifactStaging = path.join(directory, 'artifact-zip-stage');
    await mkdir(artifactStaging, { recursive: true });
    const sampleArchiveName = archiveFilename(sampleVersion, 'linux-x64');
    await writeFile(path.join(artifactStaging, sampleArchiveName), await readFile(path.join(distDir, sampleArchiveName)));
    await writeFile(
      path.join(artifactStaging, `${sampleArchiveName}.sha256`),
      await readFile(path.join(distDir, `${sampleArchiveName}.sha256`)),
    );
    const artifactZipPath = path.join(directory, 'tsuzuri-cli-linux-x64.zip');
    await writePortableZip(artifactStaging, [sampleArchiveName, `${sampleArchiveName}.sha256`], artifactZipPath);
    const parsedZipEntries = parseZipEntriesFromBuffer(await readFile(artifactZipPath), 'tsuzuri-cli-linux-x64.zip');
    assert.deepEqual(parsedZipEntries.map(item => item.name).sort(), [sampleArchiveName, `${sampleArchiveName}.sha256`].sort());
    const nodeExtractedDir = path.join(directory, 'node-zip-extract');
    await mkdir(nodeExtractedDir, { recursive: true });
    await extractZipWithNode(artifactZipPath, nodeExtractedDir);
    assert.equal(await digest(path.join(nodeExtractedDir, sampleArchiveName)), await digest(path.join(distDir, sampleArchiveName)));
    const artifactZipSha = await digest(artifactZipPath);
    const verifiedZip = await verifyArtifactZip(artifactZipPath, `sha256:${artifactZipSha}`, sampleArchiveName);
    assert.equal(verifiedZip.sha256, artifactZipSha);
    await assert.rejects(
      verifyArtifactZip(artifactZipPath, `sha256:${'0'.repeat(64)}`, sampleArchiveName),
      /Artifact ZIP SHA-256 mismatch/,
    );

    const bundleResult = await verifyReleaseBundleDir(sampleVersion, distDir, {
      writeSha256Sums: true,
      executeHostBinary: process.platform !== 'win32' && hosts.includes(currentHost),
      scratchRoot: directory,
    });
    assert.equal(bundleResult.archives.length, 5);
    assert.equal(bundleResult.assetFiles.length, 11);
    const sumsContent = await readFile(bundleResult.sha256SumsFile, 'utf8');
    assert.equal(sumsContent.trim().split('\n').length, 5);
    assert.doesNotMatch(sumsContent, /\r\n/);

    // Second pass without --write-sha256sums verifies existing SHA256SUMS.
    const rechecked = await verifyReleaseBundleDir(sampleVersion, distDir, { scratchRoot: directory });
    assert.equal(rechecked.assets.length, 11);

    const commitSha = 'f68dbddc13782370501cd801a7637be046a2e1ed';
    const notes = renderReleaseNotes({
      compilerVersion: sampleVersion,
      commitSha,
      archives: bundleResult.archives,
      summaryLines: ['Added closed-source package distribution (.tzapi / .tzmod).'],
    });
    assert.match(notes, /^## Tsuzuri 2026\.12\.31\+stable\.1/m);
    assert.match(notes, /リリースタグ: `v2026\.12\.31\+stable\.1`/);
    assert.match(notes, new RegExp(`ソースコミット: \`${commitSha}\``));
    for (const host of hosts) {
      assert.ok(notes.includes(archiveFilename(sampleVersion, host)), `notes missing ${host} filename`);
    }

    const expectedAssetsMap = new Map(rechecked.assets.map(item => [item.name, item]));
    const releaseMeta = {
      tagName: `v${sampleVersion}`,
      name: `Tsuzuri ${sampleVersion}`,
      isDraft: false,
      isPrerelease: false,
      targetCommitish: commitSha,
      url: `https://github.com/tatsuya-midorikawa/tsuzuri-lang/releases/tag/v${sampleVersion}`,
      assets: expectedReleaseAssetNames(sampleVersion).map(name => {
        const local = expectedAssetsMap.get(name);
        return {
          name,
          size: local.size,
          state: 'uploaded',
          digest: `sha256:${local.sha256}`,
        };
      }),
    };
    const verifiedRelease = verifyGitHubRelease(sampleVersion, releaseMeta, expectedAssetsMap);
    assert.equal(verifiedRelease.published, true);
    assert.equal(verifiedRelease.assetCount, 11);

    // Draft, prerelease, missing assets, unsupported host assets, and digest mismatch must fail.
    assert.throws(
      () => verifyGitHubRelease(sampleVersion, { ...releaseMeta, isDraft: true }, expectedAssetsMap),
      /still a draft/,
    );
    assert.throws(
      () => verifyGitHubRelease(sampleVersion, { ...releaseMeta, isPrerelease: true }, expectedAssetsMap),
      /prerelease/,
    );
    assert.throws(
      () => verifyGitHubRelease(sampleVersion, { ...releaseMeta, assets: releaseMeta.assets.slice(0, 10) }, expectedAssetsMap),
      /asset set mismatch/,
    );
    const tamperedDigestMeta = structuredClone(releaseMeta);
    tamperedDigestMeta.assets[0].digest = `sha256:${'f'.repeat(64)}`;
    assert.throws(
      () => verifyGitHubRelease(sampleVersion, tamperedDigestMeta, expectedAssetsMap),
      /SHA-256 digest mismatch/,
    );

    // Negative archive checks: version mismatch, wrong arch, forbidden codelldb.vsix, missing tool, runtime stage leak.
    const badDir = path.join(directory, 'bad');
    await mkdir(badDir, { recursive: true });
    const stale = await createCliArchiveFixture(badDir, 'darwin-arm64', {
      recordedCompiler: 'tsuzuri 2026.12.30+stable.1',
    });
    await assert.rejects(
      verifyCliArchive(sampleVersion, 'darwin-arm64', stale.archivePath, { scratchRoot: directory }),
      /Bundled compiler version mismatch/,
    );

    const badArchDir = path.join(directory, 'bad-arch');
    await mkdir(badArchDir, { recursive: true });
    const wrongArch = await createCliArchiveFixture(badArchDir, 'darwin-arm64', { manifestArch: 'x64' });
    await assert.rejects(
      verifyCliArchive(sampleVersion, 'darwin-arm64', wrongArch.archivePath, { scratchRoot: directory }),
      /Toolchain manifest host mismatch/,
    );

    const badDbgDir = path.join(directory, 'bad-dbg');
    await mkdir(badDbgDir, { recursive: true });
    const withDebugger = await createCliArchiveFixture(badDbgDir, 'linux-x64', { includeForbiddenDebugger: true });
    await assert.rejects(
      verifyCliArchive(sampleVersion, 'linux-x64', withDebugger.archivePath, { scratchRoot: directory }),
      /VSIX-only debugger must not be bundled/,
    );

    const badToolDir = path.join(directory, 'bad-tool');
    await mkdir(badToolDir, { recursive: true });
    const missingTool = await createCliArchiveFixture(badToolDir, 'win32-arm64', { omitTool: 'ld.lld' });
    await assert.rejects(
      verifyCliArchive(sampleVersion, 'win32-arm64', missingTool.archivePath, { scratchRoot: directory }),
      /Missing required bundled tool 'bin\/ld\.lld\.exe'/,
    );

    const badStageDir = path.join(directory, 'bad-stage');
    await mkdir(badStageDir, { recursive: true });
    const leakedStage = await createCliArchiveFixture(badStageDir, 'linux-arm64', { stageLeakInRuntime: true });
    await assert.rejects(
      verifyCliArchive(sampleVersion, 'linux-arm64', leakedStage.archivePath, { scratchRoot: directory }),
      /embeds a staging directory path/,
    );
  } finally {
    await rm(directory, { recursive: true, force: true });
  }
});

test('check-mirrors enforces byte-identical skill files across .claude, .agents, and .github', async () => {
  const result = await checkSkillMirrors(repository);
  assert.equal(result.ok, true);

  const scratch = path.join(repository, 'target', 'scratch');
  await mkdir(scratch, { recursive: true });
  const copyRoot = await mkdtemp(path.join(scratch, 'compiler-release-mirrors-'));
  try {
    const files = ['SKILL.md', 'scripts/verify-compiler-release.mjs', 'scripts/verify-compiler-release.test.mjs'];
    for (const rootDir of ['.claude/skills/compiler-release', '.agents/skills/compiler-release', '.github/skills/compiler-release']) {
      for (const rel of files) {
        const dest = path.join(copyRoot, rootDir, rel);
        await mkdir(path.dirname(dest), { recursive: true });
        await writeFile(dest, await readFile(path.join(repository, '.claude/skills/compiler-release', rel)));
      }
    }
    assert.equal((await checkSkillMirrors(copyRoot)).ok, true);

    const drifted = path.join(copyRoot, '.agents/skills/compiler-release/SKILL.md');
    await writeFile(drifted, `${await readFile(drifted, 'utf8')}\ndrift\n`);
    await assert.rejects(
      checkSkillMirrors(copyRoot),
      /Skill mirror drifted: \.agents\/skills\/compiler-release\/SKILL\.md/,
    );

    await rm(path.join(copyRoot, '.github/skills/compiler-release/scripts/verify-compiler-release.mjs'));
    await assert.rejects(
      checkSkillMirrors(copyRoot),
      /Skill mirror missing \.github\/skills\/compiler-release\/scripts\/verify-compiler-release\.mjs/,
    );
  } finally {
    await rm(copyRoot, { recursive: true, force: true });
  }
});

test('sync-pages and check-pages keep _pages versions, live spec metrics, 5-language dictionary, and zero-external-dep rules verified', async () => {
  const livePages = await checkPages(undefined, repository);
  assert.equal(livePages.ok, true);
  assert.deepEqual(livePages.languages, ['en', 'ja', 'zh', 'ko', 'es']);
  assert.ok(livePages.stdlibModules >= 100);

  const scratch = path.join(repository, 'target', 'scratch');
  await mkdir(scratch, { recursive: true });
  const directory = await mkdtemp(path.join(scratch, 'compiler-release-pages-'));
  try {
    await createVersionTreeFixture(directory);
    await mkdir(path.join(directory, '_pages'), { recursive: true });
    for (const name of ['index.html', 'styles.css', 'spec-data.js', 'translations.js', 'app.js', 'favicon.svg']) {
      await writeFile(path.join(directory, '_pages', name), await readFile(path.join(repository, '_pages', name), 'utf8'));
    }
    await syncPages('2026.12.30+stable.2', directory);
    const bumped = await setCompilerReleaseVersion('2026.12.31+stable.3', directory);
    assert.equal(bumped.extensionVersion, '2026.1231.3');

    const specJs = await readFile(path.join(directory, '_pages/spec-data.js'), 'utf8');
    const html = await readFile(path.join(directory, '_pages/index.html'), 'utf8');
    assert.match(specJs, /"compilerVersion": "2026\.12\.31\+stable\.3"/);
    assert.match(specJs, /"extensionVersion": "2026\.1231\.3"/);
    assert.match(specJs, /"callersKgTokens": \d+/);
    assert.match(specJs, /"dijkstra": \[/);
    assert.match(specJs, /"json": \[/);
    assert.match(specJs, /"bptree": \[/);
    assert.match(specJs, /"suiteMeta": \{/);
    assert.match(html, /v2026\.12\.31\+stable\.3/);
    assert.match(html, /VS Code Extension v2026\.1231\.3/);
    assert.match(html, /id="kg"/);

    // A Windows checkout (core.autocrlf) has CRLF line endings; a stale page must still fail there.
    const textPages = ['index.html', 'styles.css', 'spec-data.js', 'translations.js', 'app.js'].map(name => path.join(directory, '_pages', name));
    const lfPages = await Promise.all(textPages.map(file => readFile(file, 'utf8')));
    await Promise.all(textPages.map((file, index) => writeFile(file, lfPages[index].replaceAll('\n', '\r\n'))));
    assert.equal((await checkPages('2026.12.31+stable.3', directory)).ok, true);
    await assert.rejects(checkPages('2026.12.31+stable.4', directory), /spec-data\.js is out of sync/);
    await Promise.all(textPages.map((file, index) => writeFile(file, lfPages[index])));

    // Missing translation key or LLVM mention in one of the 5 languages must fail check-pages.
    const translationsPath = path.join(directory, '_pages/translations.js');
    const origTranslations = await readFile(translationsPath, 'utf8');
    await writeFile(translationsPath, origTranslations.replace("'nav.docs': 'Referencia',", ''));
    await assert.rejects(checkPages('2026.12.31+stable.3', directory), /Translation 'es' is missing key 'nav\.docs'/);
    await writeFile(translationsPath, origTranslations.replace("'nav.docs': 'Referencia',", "'nav.docs': 'LLVM Referencia',"));
    await assert.rejects(checkPages('2026.12.31+stable.3', directory), /must not mention LLVM/);
    await writeFile(translationsPath, origTranslations);

    // External library script tag or root-relative asset path must fail check-pages.
    const htmlPath = path.join(directory, '_pages/index.html');
    await writeFile(htmlPath, html.replace('<script src="./app.js"></script>', '<script src="https://cdn.example.com/lib.js"></script>'));
    await assert.rejects(checkPages('2026.12.31+stable.3', directory), /must not load external library/);
    await writeFile(htmlPath, html.replace('href="./styles.css"', 'href="/styles.css"'));
    await assert.rejects(checkPages('2026.12.31+stable.3', directory), /must use a relative '\.\/' path/);
  } finally {
    await rm(directory, { recursive: true, force: true });
  }
});
