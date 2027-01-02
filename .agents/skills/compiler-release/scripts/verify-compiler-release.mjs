import assert from 'node:assert/strict';
import { execFileSync, spawnSync } from 'node:child_process';
import { createHash } from 'node:crypto';
import { lstat, mkdir, mkdtemp, readdir, readFile, realpath, rm, stat, writeFile } from 'node:fs/promises';
import * as path from 'node:path';
import { fileURLToPath } from 'node:url';
import vm from 'node:vm';
import { inflateRawSync } from 'node:zlib';
import {
  assertCompilerVersion,
  digest,
  entries,
  extractArchive,
  mingwChecksums,
  mingwVersion,
  platforms,
  systemTar,
  zigVersion,
} from '../../../../scripts/toolchain/bundle.mjs';
import { runtimeObjectCount } from '../../../../scripts/toolchain/runtime.mjs';

const repository = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '../../../..');
export const hosts = Object.freeze(['darwin-arm64', 'linux-arm64', 'linux-x64', 'win32-arm64', 'win32-x64']);

const COMPILER_PATTERN = /^([1-9]\d{3})\.([1-9]|1[0-2])\.([1-9]|[12]\d|3[01])\+stable\.([1-9]\d*)$/;
const EXTENSION_PATTERN = /^([1-9]\d{3})\.(1[0-2](?:0[1-9]|[12]\d|3[01])|[1-9](?:0[1-9]|[12]\d|3[01]))\.([1-9]\d*)$/;
const ISO_DATE_PATTERN = /^([1-9]\d{3})-(0[1-9]|1[0-2])-(0[1-9]|[12]\d|3[01])$/;
const SHA256_SIDECAR_PATTERN = /^([0-9a-f]{64})  ([^\r\n]+)\n$/;
const ARTIFACT_ARCHIVE_PATTERN =
  /^tsuzuri-[1-9]\d{3}\.(?:[1-9]|1[0-2])\.(?:[1-9]|[12]\d|3[01])\+stable\.[1-9]\d*-(darwin-arm64|linux-arm64|linux-x64|win32-arm64|win32-x64)\.(tar\.gz|zip)$/;
const MAX_SEGMENT = 2147483647;

const cargoFiles = [
  'Cargo.toml',
  'crates/tsuzuri-diagnostics/Cargo.toml',
  'crates/tsuzuri-fast-backend/Cargo.toml',
  'crates/tsuzuri-stdlib/Cargo.toml',
];
const cargoPackages = ['tsuzuri', 'tsuzuri-diagnostics', 'tsuzuri-fast-backend', 'tsuzuri-stdlib'];
const versionFiles = ['vsc/package.json', 'vsc/package-lock.json', ...cargoFiles, 'Cargo.lock'];
const documentFiles = [
  'README.md',
  '_docs/language/01-overview-and-declarations.md',
  '_docs/language.md',
  '_docs/stability.md',
  'tests/golden/kg/shop/manifest.json',
];

function assertCalendarDate(year, month, day, label) {
  const calendar = new Date(Date.UTC(year, month - 1, day));
  assert.ok(
    calendar.getUTCFullYear() === year && calendar.getUTCMonth() === month - 1 && calendar.getUTCDate() === day,
    `Invalid calendar date in ${label}`,
  );
}

export function normalizeCompilerVersion(input) {
  assert.equal(
    typeof input,
    'string',
    'Use a build-date YYYY.MM.DD+stable.N compiler version without leading zeros, such as 2026.12.31+stable.1',
  );
  return input.startsWith('v') && !input.startsWith('vsc-') ? input.slice(1) : input;
}

export function parseCompilerVersion(version) {
  assert.equal(
    typeof version,
    'string',
    'Use a build-date YYYY.MM.DD+stable.N compiler version without leading zeros, such as 2026.12.31+stable.1',
  );
  const match = COMPILER_PATTERN.exec(version);
  assert.ok(
    match,
    'Use a build-date YYYY.MM.DD+stable.N compiler version without leading zeros, such as 2026.12.31+stable.1',
  );
  const [year, month, day, sequence] = match.slice(1).map(Number);
  assertCalendarDate(year, month, day, `compiler version: ${version}`);
  assert.ok(Number.isSafeInteger(sequence) && sequence <= MAX_SEGMENT, `Invalid release sequence in ${version}`);
  const mmdd = month * 100 + day;
  return {
    compilerVersion: version,
    tag: `v${version}`,
    extensionVersion: `${year}.${mmdd}.${sequence}`,
    year,
    month,
    day,
    mmdd,
    sequence,
    datePrefix: `${year}.${month}.${day}`,
    isoDate: `${String(year).padStart(4, '0')}-${String(month).padStart(2, '0')}-${String(day).padStart(2, '0')}`,
  };
}

export function compilerVersionFromExtension(version) {
  assert.equal(typeof version, 'string', `Invalid extension version: ${version}`);
  const match = EXTENSION_PATTERN.exec(version);
  assert.ok(match, `Invalid extension version: ${version}`);
  const year = Number(match[1]);
  const mmdd = Number(match[2]);
  const month = Math.floor(mmdd / 100);
  const day = mmdd % 100;
  const sequence = Number(match[3]);
  assertCalendarDate(year, month, day, `extension version: ${version}`);
  assert.ok(Number.isSafeInteger(sequence) && sequence <= MAX_SEGMENT, `Invalid release sequence in ${version}`);
  return `${year}.${month}.${day}+stable.${sequence}`;
}

function parseBuildDate(dateInput = new Date()) {
  if (dateInput instanceof Date) {
    assert.ok(!Number.isNaN(dateInput.getTime()), 'Invalid Date instance');
    const year = dateInput.getFullYear();
    const month = dateInput.getMonth() + 1;
    const day = dateInput.getDate();
    assertCalendarDate(year, month, day, 'build date');
    return {
      year,
      month,
      day,
      mmdd: month * 100 + day,
      datePrefix: `${year}.${month}.${day}`,
      isoDate: `${String(year).padStart(4, '0')}-${String(month).padStart(2, '0')}-${String(day).padStart(2, '0')}`,
    };
  }
  assert.equal(typeof dateInput, 'string', 'Build date must be a Date or YYYY-MM-DD string');
  const match = ISO_DATE_PATTERN.exec(dateInput);
  assert.ok(match, `Invalid --date '${dateInput}'; expected YYYY-MM-DD`);
  const [year, month, day] = match.slice(1).map(Number);
  assertCalendarDate(year, month, day, `date: ${dateInput}`);
  return {
    year,
    month,
    day,
    mmdd: month * 100 + day,
    datePrefix: `${year}.${month}.${day}`,
    isoDate: dateInput,
  };
}

function tryExtractTagCompilerVersion(rawTag) {
  const normalized = rawTag.replace(/^refs\/tags\//, '');
  if (normalized.startsWith('vsc-v')) {
    const extCandidate = normalized.slice('vsc-v'.length);
    if (!EXTENSION_PATTERN.test(extCandidate)) return null;
    try {
      return compilerVersionFromExtension(extCandidate);
    } catch {
      // Ignore tags whose numeric segments do not form a calendar date.
      return null;
    }
  }
  if (normalized.startsWith('v')) {
    const compilerCandidate = normalized.slice(1);
    if (!COMPILER_PATTERN.test(compilerCandidate)) return null;
    try {
      return parseCompilerVersion(compilerCandidate).compilerVersion;
    } catch {
      // Ignore tags whose numeric segments do not form a calendar date.
      return null;
    }
  }
  return null;
}

export function extractCompilerVersionsFromTags(tagOutput) {
  const versions = [];
  for (const line of tagOutput.split(/\r?\n/)) {
    const trimmed = line.trim();
    if (!trimmed) continue;
    const refPart = trimmed.includes('\t') ? trimmed.split('\t')[1] : trimmed;
    if (refPart.endsWith('^{}')) continue;
    const parsed = tryExtractTagCompilerVersion(refPart);
    if (parsed) versions.push(parsed);
  }
  return versions;
}

export function extractCompilerVersionsFromReleases(releases) {
  assert.ok(Array.isArray(releases), 'GitHub release list must be a JSON array');
  const versions = [];
  for (const item of releases) {
    if (typeof item?.tagName !== 'string') continue;
    const parsed = tryExtractTagCompilerVersion(item.tagName);
    if (parsed) versions.push(parsed);
  }
  return versions;
}

export function resolveNextCompilerVersion(existingVersions, dateInput = new Date()) {
  const { year, month, day, mmdd, datePrefix, isoDate } = parseBuildDate(dateInput);
  const prefix = `${datePrefix}+stable.`;
  const sameDay = new Set();
  let maxSequence = 0;
  for (const candidate of existingVersions) {
    if (typeof candidate !== 'string' || !candidate.startsWith(prefix)) continue;
    const rest = candidate.slice(prefix.length);
    if (!/^[1-9]\d*$/.test(rest)) continue;
    const sequence = Number(rest);
    assert.ok(
      Number.isSafeInteger(sequence) && sequence >= 1 && sequence <= MAX_SEGMENT,
      `Invalid release sequence in ${candidate}`,
    );
    sameDay.add(candidate);
    if (sequence > maxSequence) maxSequence = sequence;
  }
  assert.ok(maxSequence < MAX_SEGMENT, `No release sequence remains for ${isoDate}`);
  const existingSameDay = [...sameDay].sort(
    (left, right) => Number(left.slice(prefix.length)) - Number(right.slice(prefix.length)),
  );
  const nextSequence = maxSequence + 1;
  const compilerVersion = `${year}.${month}.${day}+stable.${nextSequence}`;
  return {
    date: isoDate,
    compilerVersion,
    tag: `v${compilerVersion}`,
    extensionVersion: `${year}.${mmdd}.${nextSequence}`,
    sequence: nextSequence,
    existingSameDay,
  };
}

function cargoVersion(text, file) {
  const match = /^version[ \t]*=[ \t]*"([^"]+)"/m.exec(text);
  assert.ok(match, `Missing Cargo version in ${file}`);
  return match[1];
}

function cargoLockVersions(text) {
  return new Map(
    [...text.matchAll(/^\[\[package\]\]\r?\nname = "(tsuzuri(?:-diagnostics|-fast-backend|-stdlib)?)"\r?\nversion = "([^"]+)"/gm)]
      .map(([, name, version]) => [name, version]),
  );
}

function replaceField(text, pattern, replacement, label, count) {
  const matches = [...text.matchAll(pattern)];
  if (count === undefined) assert.ok(matches.length > 0, `Missing ${label}`);
  else assert.equal(matches.length, count, `${label}: expected ${count} field(s), found ${matches.length}`);
  return text.replace(pattern, replacement);
}

function updateDocuments(texts, compiler) {
  const readme = [
    [/(現在は \*\*)[^ *]+( — 単一仕様)/g, `$1${compiler}$2`],
    [/(^Tsuzuri )[^\s]+( REPL;)/gm, `$1${compiler}$2`],
    [/(`tsuzuri )[^`\s]+(` の形式)/g, `$1${compiler}$2`],
  ];
  for (const [pattern, replacement] of readme) {
    texts['README.md'] = replaceField(texts['README.md'], pattern, replacement, 'README compiler version', 1);
  }
  for (const file of ['_docs/language/01-overview-and-declarations.md', '_docs/language.md']) {
    texts[file] = replaceField(texts[file], /^(# Tsuzuri )[^\s]+( 言語仕様)/gm, `$1${compiler}$2`, file, 1);
  }
  texts['_docs/stability.md'] = replaceField(
    texts['_docs/stability.md'],
    /(現行バージョンは Tsuzuri )[^\s）)]+/g,
    `$1${compiler}`,
    '_docs/stability.md compiler version',
    1,
  );
  texts['tests/golden/kg/shop/manifest.json'] = replaceField(
    texts['tests/golden/kg/shop/manifest.json'],
    /("compiler": "tsuzuri )[^"]+("|$)/g,
    `$1${compiler}$2`,
    'KG golden compiler version',
    1,
  );
}

function checkDocumentVersions(texts, compiler) {
  const readmeChecks = [
    [/現在は \*\*([^ *]+) — 単一仕様/, 'README current version banner'],
    [/^Tsuzuri ([^\s]+) REPL;/m, 'README REPL banner'],
    [/`tsuzuri ([^`\s]+)` の形式/, 'README CLI --version example'],
  ];
  for (const [pattern, label] of readmeChecks) {
    const match = pattern.exec(texts['README.md']);
    assert.ok(match, `Missing ${label} in README.md`);
    assert.equal(match[1], compiler, `${label} mismatch in README.md`);
  }
  for (const file of ['_docs/language/01-overview-and-declarations.md', '_docs/language.md']) {
    const match = /^# Tsuzuri ([^\s]+) 言語仕様/m.exec(texts[file]);
    assert.ok(match, `Missing specification title version in ${file}`);
    assert.equal(match[1], compiler, `${file} compiler version mismatch`);
  }
  const stabilityMatch = /現行バージョンは Tsuzuri ([^\s）)]+)/.exec(texts['_docs/stability.md']);
  assert.ok(stabilityMatch, 'Missing current version in _docs/stability.md');
  assert.equal(stabilityMatch[1], compiler, '_docs/stability.md compiler version mismatch');
  const kgManifest = JSON.parse(texts['tests/golden/kg/shop/manifest.json']);
  assertCompilerVersion(`tsuzuri ${compiler}`, kgManifest.compiler);
}

function updateChangelog(text, release) {
  const eol = text.includes('\r\n') ? '\r\n' : '\n';
  const lines = text.split(/\r?\n/);
  const heading = `## ${release.extensionVersion} - ${release.isoDate}`;
  let start = lines.indexOf(heading);
  const existing = start >= 0;
  if (!existing) {
    assert.equal(lines[0], '# Changelog', 'Missing changelog title');
    start = lines.indexOf('## Unreleased');
    if (start >= 0) lines[start] = heading;
    else {
      lines.splice(1, 0, '', heading);
      start = 2;
    }
    if (lines[start + 1] !== '') lines.splice(start + 1, 0, '');
  }
  const next = lines.findIndex((line, index) => index > start && /^## /.test(line));
  const end = next < 0 ? lines.length : next;
  const note = `- Bundled compiler: \`${release.compilerVersion}\`.`;
  const noteIndex = lines.findIndex((line, index) => index > start && index < end && /^- Bundled compiler:/.test(line));
  if (noteIndex >= 0) lines[noteIndex] = note;
  else if (!existing) {
    let at = start + 1;
    if (lines[at] === '') at++;
    lines.splice(at, 0, note, '');
  }
  return lines.join(eol);
}

async function readFiles(root, files) {
  return Object.fromEntries(
    await Promise.all(files.map(async file => [file, await readFile(path.join(root, file), 'utf8')])),
  );
}

function checkAllVersionFiles(texts, inputVersion) {
  const parsed = parseCompilerVersion(normalizeCompilerVersion(inputVersion));
  const { compilerVersion, tag, extensionVersion } = parsed;
  for (const file of cargoFiles) {
    assert.equal(cargoVersion(texts[file], file), compilerVersion, `${file} compiler version mismatch`);
  }
  const locked = cargoLockVersions(texts['Cargo.lock']);
  for (const name of cargoPackages) {
    assert.equal(locked.get(name), compilerVersion, `Cargo.lock ${name} compiler version mismatch`);
  }
  const pkg = JSON.parse(texts['vsc/package.json']);
  const lock = JSON.parse(texts['vsc/package-lock.json']);
  assert.equal(pkg.version, extensionVersion, 'vsc/package.json version mismatch');
  assert.equal(lock.version, extensionVersion, 'vsc/package-lock.json version mismatch');
  assert.equal(lock.packages?.['']?.version, extensionVersion, 'vsc/package-lock.json root package version mismatch');
  checkDocumentVersions(texts, compilerVersion);
  return { compilerVersion, tag, extensionVersion };
}

export async function checkCompilerReleaseVersion(inputVersion, root = repository) {
  const texts = await readFiles(root, [...versionFiles, ...documentFiles]);
  const target = inputVersion ?? cargoVersion(texts['Cargo.toml'], 'Cargo.toml');
  const result = checkAllVersionFiles(texts, target);
  if (await hasPagesDirectory(root)) await checkPages(result.compilerVersion, root);
  return result;
}

export async function setCompilerReleaseVersion(inputVersion, root = repository) {
  const release = parseCompilerVersion(normalizeCompilerVersion(inputVersion));
  const texts = await readFiles(root, [...versionFiles, ...documentFiles, 'vsc/CHANGELOG.md']);
  const oldCompiler = cargoVersion(texts['Cargo.toml'], 'Cargo.toml');
  if (COMPILER_PATTERN.test(oldCompiler)) {
    const old = parseCompilerVersion(oldCompiler);
    const lowered =
      old.year > release.year
      || (old.year === release.year
        && (old.month > release.month
          || (old.month === release.month
            && (old.day > release.day || (old.day === release.day && old.sequence > release.sequence)))));
    if (lowered) {
      throw new Error(
        `Cannot lower compiler version from ${oldCompiler} to ${release.compilerVersion}; choose a newer release version`,
      );
    }
  }
  const next = { ...texts };
  next['vsc/package.json'] = replaceField(
    next['vsc/package.json'],
    /^([ \t]*"version":[ \t]*)"[^"]*"/gm,
    `$1"${release.extensionVersion}"`,
    'vsc/package.json version',
    1,
  );
  next['vsc/package-lock.json'] = replaceField(
    next['vsc/package-lock.json'],
    /^(\{\r?\n[ \t]*"name": "tsuzuri",\r?\n[ \t]*"version":[ \t]*)"[^"]*"/gm,
    `$1"${release.extensionVersion}"`,
    'vsc/package-lock.json version',
    1,
  );
  next['vsc/package-lock.json'] = replaceField(
    next['vsc/package-lock.json'],
    /("":\s*\{\r?\n[ \t]*"name": "tsuzuri",\r?\n[ \t]*"version":[ \t]*)"[^"]*"/gm,
    `$1"${release.extensionVersion}"`,
    'vsc/package-lock.json root package version',
    1,
  );
  for (const file of cargoFiles) {
    next[file] = replaceField(next[file], /^(version[ \t]*=[ \t]*)"[^"]+"/gm, `$1"${release.compilerVersion}"`, file, 1);
  }
  next['Cargo.lock'] = replaceField(
    next['Cargo.lock'],
    /^(\[\[package\]\]\r?\nname = "tsuzuri(?:-diagnostics|-fast-backend|-stdlib)?"\r?\nversion = )"[^"]+"/gm,
    `$1"${release.compilerVersion}"`,
    'Cargo.lock workspace versions',
    cargoPackages.length,
  );
  updateDocuments(next, release.compilerVersion);
  next['vsc/CHANGELOG.md'] = updateChangelog(next['vsc/CHANGELOG.md'], release);
  const result = checkAllVersionFiles(next, release.compilerVersion);
  await Promise.all(
    Object.keys(next)
      .filter(file => next[file] !== texts[file])
      .map(file => writeFile(path.join(root, file), next[file])),
  );
  if (await hasPagesDirectory(root)) await syncPages(release.compilerVersion, root);
  return result;
}

const PAGES_SPEC_HEADER = '// Generated by compiler-release / vscode-publish skill scripts. Do not edit manually.\nglobalThis.TSUZURI_SPEC = ';
const PAGES_REQUIRED_LANGS = Object.freeze(['en', 'ja', 'zh', 'ko', 'es']);
const PAGES_HOST_ORDER = Object.freeze(['darwin-arm64', 'linux-x64', 'linux-arm64', 'win32-x64', 'win32-arm64']);
const PAGES_HOST_LABELS = Object.freeze({
  'darwin-arm64': 'macOS (Apple Silicon)',
  'linux-x64': 'Linux (x86-64)',
  'linux-arm64': 'Linux (ARM64)',
  'win32-x64': 'Windows (x64)',
  'win32-arm64': 'Windows (ARM64)',
});
const PAGES_ALGORITHM_SUITES = Object.freeze(['dijkstra', 'regex', 'deflate', 'json', 'bptree']);
const PLACEHOLDER_TOKEN_RE = /\{\{([a-zA-Z0-9_]+)\}\}/g;

export async function hasPagesDirectory(root = repository) {
  try {
    const info = await stat(path.join(root, '_pages', 'spec-data.js'));
    return info.isFile();
  } catch (error) {
    if (error?.code === 'ENOENT') return false;
    throw error;
  }
}

export async function collectCompilerAttributes(root) {
  const syntax = await readFile(path.join(root, 'src/syntax.rs'), 'utf8');
  const attrs = new Set();
  const effectBlock = /impl EffectKind \{[\s\S]*?\n\}/.exec(syntax)?.[0] ?? '';
  for (const match of effectBlock.matchAll(/EffectKind::\w+\s*=>\s*"([a-z_]+)"/g)) {
    attrs.add(match[1]);
  }
  for (const file of ['src/parser.rs', 'src/parse_control.rs']) {
    const src = await readFile(path.join(root, file), 'utf8');
    const lines = src.split(/\r?\n/);
    for (let i = 0; i < lines.length; i += 1) {
      if (!lines[i].includes('TokenKind::At')) continue;
      const windowEnd = Math.min(lines.length, i + 45);
      for (let j = i; j < windowEnd; j += 1) {
        if (j > i + 2 && /^\s*(?:pub(?:\([^)]*\))?\s+)?fn\s+/.test(lines[j])) break;
        const match = /Some\(TokenKind::Ident\(name\)\) if (name == "[a-z_]+"(?:\s*\|\|\s*name == "[a-z_]+")*)/.exec(lines[j]);
        if (!match) continue;
        for (const quoted of match[1].matchAll(/"([a-z_]+)"/g)) attrs.add(quoted[1]);
      }
    }
  }
  return [...attrs].sort();
}

export function deriveSimdTypes() {
  const types = [];
  for (const width of [128, 256]) {
    for (const bits of [8, 16, 32, 64]) {
      const lanes = width / bits;
      types.push(`i${bits}x${lanes}`, `i${bits}ux${lanes}`, `mask${bits}x${lanes}`);
      if (bits >= 16) types.push(`f${bits}x${lanes}`);
    }
  }
  return types;
}

export async function listExpectedStdlibCompletionKeys(stdDir) {
  const keys = new Set();
  for (const name of (await readdir(stdDir)).sort()) {
    if (!/\.(tz|tc|tt)$/.test(name)) continue;
    const source = await readFile(path.join(stdDir, name), 'utf8');
    const module = path.basename(name, path.extname(name));
    const lines = source.split(/\r?\n/);
    for (const line of lines) {
      if (name.endsWith('.tt')) {
        const match = /^[ \t]+(?:(?:pure|const|io)\s+)*def\s+([A-Za-z_][A-Za-z_0-9]*)\s*(?:\{[^}]*\}\s*)?::/.exec(line);
        if (match && !match[1].startsWith('__')) keys.add(`${module}.${match[1]}`);
      } else {
        const match = /^(?:(?:export|pure|const|io)\s+)*def\s+(?:rec\s+)?([A-Za-z_][A-Za-z_0-9]*)\s*(?:\{[^}]*\}\s*)?::/.exec(line);
        if (match && !match[1].startsWith('__')) keys.add(`${module}.${match[1]}`);
      }
    }
  }
  return keys;
}

function parsePagesSpecSource(source) {
  const sandbox = {};
  vm.runInNewContext(source, sandbox, { filename: 'spec-data.js', timeout: 2000 });
  assert.ok(sandbox.TSUZURI_SPEC && typeof sandbox.TSUZURI_SPEC === 'object', 'Missing globalThis.TSUZURI_SPEC in _pages/spec-data.js');
  return sandbox.TSUZURI_SPEC;
}

function parsePagesTranslationsSource(source) {
  const sandbox = {};
  vm.runInNewContext(source, sandbox, { filename: 'translations.js', timeout: 2000 });
  assert.ok(sandbox.TSUZURI_I18N && typeof sandbox.TSUZURI_I18N === 'object', 'Missing globalThis.TSUZURI_I18N in _pages/translations.js');
  return sandbox.TSUZURI_I18N;
}

function escapeHtmlText(text) {
  return text
    .replaceAll('&', '&amp;')
    .replaceAll('<', '&lt;')
    .replaceAll('>', '&gt;');
}

function escapeHtmlAttr(text) {
  return escapeHtmlText(text).replaceAll('"', '&quot;');
}

async function fileExists(targetPath) {
  try {
    return (await stat(targetPath)).isFile();
  } catch (error) {
    if (error?.code === 'ENOENT') return false;
    throw error;
  }
}

async function collectLiveLanguageMetrics(root, fallbackLanguage) {
  const requiredSources = [
    'src/lexer.rs',
    'src/syntax.rs',
    'src/numeric.rs',
    'src/parser.rs',
    'src/parse_control.rs',
    'src/capabilities.rs',
    'crates/tsuzuri-stdlib/src/lib.rs',
  ];
  const present = await Promise.all(requiredSources.map(rel => fileExists(path.join(root, rel))));
  if (!present.every(Boolean)) {
    assert.ok(fallbackLanguage && typeof fallbackLanguage === 'object', 'Missing fallback language metrics in _pages/spec-data.js');
    return fallbackLanguage;
  }
  const [lexerRs, syntaxRs, numericRs, capabilitiesRs, stdlibRs, attrs, stdKeys] = await Promise.all([
    readFile(path.join(root, 'src/lexer.rs'), 'utf8'),
    readFile(path.join(root, 'src/syntax.rs'), 'utf8'),
    readFile(path.join(root, 'src/numeric.rs'), 'utf8'),
    readFile(path.join(root, 'src/capabilities.rs'), 'utf8'),
    readFile(path.join(root, 'crates/tsuzuri-stdlib/src/lib.rs'), 'utf8'),
    collectCompilerAttributes(root),
    listExpectedStdlibCompletionKeys(path.join(root, 'std')),
  ]);
  const identifierBlock = lexerRs.slice(lexerRs.indexOf('fn identifier'), lexerRs.indexOf('name => TokenKind::Ident'));
  const reservedWords = [...identifierBlock.matchAll(/"(\w+)" => TokenKind::/g)].length;
  const contextualBlock = /pub const CONTEXTUAL_KEYWORDS[\s\S]*?\];/.exec(syntaxRs)?.[0] ?? '';
  const contextualKeywords = [...contextualBlock.matchAll(/"([a-z_]+)"/g)].length;
  const modulesStart = stdlibRs.indexOf('pub const RESERVED_MODULES');
  const stdlibModules = [...stdlibRs.slice(modulesStart, stdlibRs.indexOf('];', modulesStart)).matchAll(/"(\w+)"/g)].length;
  const numericNamesBlock = /pub const NUMERIC_NAMES[\s\S]*?\];/.exec(numericRs)?.[0] ?? '';
  const numericNamesCount = [...numericNamesBlock.matchAll(/"([a-z0-9]+)"/g)].length;
  const capNamesLine = /pub const NAMES:\s*&'static str\s*=\s*"([^"]+)"/.exec(capabilitiesRs)?.[1] ?? '';
  const capabilities = capNamesLine.split(',').map(item => item.trim()).filter(Boolean).length;

  return {
    stdlibModules,
    stdlibPublicDefs: stdKeys.size,
    reservedWords,
    contextualKeywords,
    simdTypes: deriveSimdTypes().length,
    numericPrimitives: numericNamesCount + 3,
    attributes: attrs.length,
    capabilities,
  };
}

function normalizeAlgoLangKey(rawLabel) {
  const clean = rawLabel.replaceAll('*', '').trim();
  if (clean === 'Tsuzuri') return { key: 'tsuzuri', label: 'Tsuzuri' };
  if (clean === 'Tsuzuri (FP)') return { key: 'tsuzuri_fp', label: 'Tsuzuri (FP)' };
  if (clean.startsWith('C++')) return { key: 'cpp', label: 'C++20' };
  if (clean.startsWith('C#')) return { key: 'csharp', label: 'C#' };
  if (clean.startsWith('C（') || clean === 'C') return { key: 'c', label: 'C11' };
  if (clean === 'Rust') return { key: 'rust', label: 'Rust' };
  if (clean.startsWith('Zig')) return { key: 'zig', label: 'Zig' };
  if (clean.startsWith('Go')) return { key: 'go', label: 'Go' };
  if (clean.startsWith('JavaScript')) return { key: 'javascript', label: 'JavaScript' };
  if (clean.startsWith('Python')) return { key: 'python', label: 'Python' };
  return null;
}

function parseAlgorithmOverviewTable(markdown, suiteId, defaultCpu, defaultDate) {
  const headingRe = new RegExp(`^####\\s+5\\.\\d+\\.2\\s+[^\\n]*\`${suiteId}\`[^\\n]*$`, 'm');
  const headingMatch = headingRe.exec(markdown);
  assert.ok(headingMatch, `Missing 5.x.2 overview table for '${suiteId}' in benchmarks/results.md`);
  const metaMatch = /・(Apple [^・）]+)・(\d{4}-\d{2}-\d{2})/.exec(headingMatch[0]);
  const meta = {
    cpu: metaMatch ? metaMatch[1].trim() : defaultCpu,
    measuredDate: metaMatch ? metaMatch[2] : defaultDate,
  };
  const after = markdown.slice(headingMatch.index + headingMatch[0].length);
  const lines = after.split(/\r?\n/);
  const entries = [];
  let inTable = false;
  for (const line of lines) {
    const trimmed = line.trim();
    if (!inTable) {
      if (trimmed.startsWith('|')) inTable = true;
      continue;
    }
    if (!trimmed.startsWith('|')) break;
    if (trimmed.includes('---')) continue;
    const cells = trimmed.split('|').slice(1, -1).map(cell => cell.trim());
    if (cells.length < 4) continue;
    const langInfo = normalizeAlgoLangKey(cells[0]);
    if (!langInfo) continue;
    const msMatch = /([0-9]+(?:\.[0-9]+)?)\s*ms/.exec(cells[1]);
    const rssMatches = [...cells[2].matchAll(/([0-9]+(?:\.[0-9]+)?)/g)].map(m => Number(m[1]));
    const slocMatch = /([0-9,]+)\s*\/\s*([0-9,]+)/.exec(cells[3].replaceAll('*', ''));
    assert.ok(msMatch, `Unable to parse ms in ${suiteId} row '${cells[0]}'`);
    assert.ok(rssMatches.length >= 1, `Unable to parse RSS in ${suiteId} row '${cells[0]}'`);
    assert.ok(slocMatch, `Unable to parse SLOC in ${suiteId} row '${cells[0]}'`);
    const timeMs = Number(msMatch[1]);
    const peakRssMib = Math.max(...rssMatches);
    const coreSloc = Number(slocMatch[1].replaceAll(',', ''));
    entries.push({
      key: langInfo.key,
      label: langInfo.label,
      timeMs: Number(timeMs.toFixed(2)),
      timeDisplay: timeMs.toFixed(2),
      rssMib: Number(peakRssMib.toFixed(2)),
      rssDisplay: peakRssMib.toFixed(2),
      coreSloc,
    });
  }
  assert.equal(entries.length, 10, `Expected 10 implementations in '${suiteId}' table, found ${entries.length}`);
  return { entries, meta };
}

async function collectLiveBenchmarks(root, fallbackBenchmarks) {
  const summaryPath = path.join(root, '_docs/benchmarks-data/summary.json');
  const resultsPath = path.join(root, 'benchmarks/results.md');
  if (!(await fileExists(summaryPath)) || !(await fileExists(resultsPath))) {
    assert.ok(fallbackBenchmarks && typeof fallbackBenchmarks === 'object', 'Missing fallback benchmarks in _pages/spec-data.js');
    return fallbackBenchmarks;
  }
  const [summaryText, resultsMd] = await Promise.all([
    readFile(summaryPath, 'utf8'),
    readFile(resultsPath, 'utf8'),
  ]);
  const summary = JSON.parse(summaryText);
  const defaultCpu = summary.environment.cpu;
  const defaultDate = String(summary.measured_at).slice(0, 10);
  const algorithms = {};
  const suiteMeta = {};
  for (const suiteId of PAGES_ALGORITHM_SUITES) {
    const parsed = parseAlgorithmOverviewTable(resultsMd, suiteId, defaultCpu, defaultDate);
    algorithms[suiteId] = parsed.entries;
    suiteMeta[suiteId] = parsed.meta;
  }
  return {
    measuredDate: defaultDate,
    cpu: defaultCpu,
    architecture: summary.environment.architecture,
    cpuMode: summary.cpu_mode,
    suiteCount: summary.rows.length,
    algorithmSuites: [...PAGES_ALGORITHM_SUITES],
    suiteMeta,
    algorithms,
  };
}

async function collectLiveAiCost(root, fallbackAiCost) {
  const aiCostPath = path.join(root, '_docs/ai-cost.md');
  if (!(await fileExists(aiCostPath))) {
    assert.ok(fallbackAiCost && typeof fallbackAiCost === 'object', 'Missing fallback aiCost metrics in _pages/spec-data.js');
    return fallbackAiCost;
  }
  const md = await readFile(aiCostPath, 'utf8');
  const findRowTokens = (taskType, strategy) => {
    const escapedStrategy = strategy.replace(/[.*+?^${}()|[\]\\]/g, '\\$&');
    const re = new RegExp(`^\\|\\s*${taskType}\\s*\\|\\s*${escapedStrategy}\\s*\\|\\s*\\d+\\s*\\|\\s*\\d+\\s*\\|\\s*(\\d+)\\s*\\|\\s*(\\d+)\\s*\\|`, 'm');
    const match = re.exec(md);
    assert.ok(match, `Missing '${taskType} | ${strategy}' row in _docs/ai-cost.md`);
    return { calls: Number(match[1]), tokens: Number(match[2]) };
  };
  const findArtifactTokens = name => {
    const escapedName = name.replace(/[.*+?^${}()|[\]\\]/g, '\\$&');
    const re = new RegExp(`^\\|\\s*${escapedName}\\s*\\|\\s*\\d+\\s*\\|\\s*(\\d+)\\s*\\|`, 'm');
    const match = re.exec(md);
    assert.ok(match, `Missing '${name}' artifact row in _docs/ai-cost.md`);
    return Number(match[1]);
  };

  const callersFull = findRowTokens('callers', 'baseline-grep');
  const callersWin = findRowTokens('callers', 'baseline-grep-window');
  const callersKg = findRowTokens('callers', 'kb');
  const impactWin = findRowTokens('impact', 'baseline-grep-window');
  const impactKg = findRowTokens('impact', 'kb');
  const defKg = findRowTokens('definition', 'kb');
  const briefL0Tokens = findArtifactTokens('kb-brief-l0');

  return {
    callersGrepFullTokens: callersFull.tokens,
    callersGrepFullCalls: callersFull.calls,
    callersGrepWinTokens: callersWin.tokens,
    callersGrepWinCalls: callersWin.calls,
    callersKgTokens: callersKg.tokens,
    callersKgCalls: callersKg.calls,
    callersReductionRatio: (callersWin.tokens / callersKg.tokens).toFixed(1),
    impactGrepWinTokens: impactWin.tokens,
    impactGrepWinCalls: impactWin.calls,
    impactKgTokens: impactKg.tokens,
    impactKgCalls: impactKg.calls,
    impactReductionRatio: (impactWin.tokens / impactKg.tokens).toFixed(1),
    definitionKgTokens: defKg.tokens,
    briefL0Tokens,
  };
}

// A Windows checkout has CRLF line endings (`core.autocrlf`); the expected texts are built with LF.
async function readPagesText(pagesDir, name) {
  return (await readFile(path.join(pagesDir, name), 'utf8')).replaceAll('\r\n', '\n');
}

async function buildExpectedPagesArtifacts(inputVersion, root = repository) {
  const targetVersion = inputVersion ?? cargoVersion(await readFile(path.join(root, 'Cargo.toml'), 'utf8'), 'Cargo.toml');
  const release = parseCompilerVersion(normalizeCompilerVersion(targetVersion));
  const pagesDir = path.join(root, '_pages');
  const [existingSpecText, translationsText, currentHtml] = await Promise.all([
    readPagesText(pagesDir, 'spec-data.js'),
    readPagesText(pagesDir, 'translations.js'),
    readPagesText(pagesDir, 'index.html'),
  ]);
  const existingSpec = parsePagesSpecSource(existingSpecText);
  const i18n = parsePagesTranslationsSource(translationsText);
  const [language, benchmarks, aiCost] = await Promise.all([
    collectLiveLanguageMetrics(root, existingSpec.language),
    collectLiveBenchmarks(root, existingSpec.benchmarks),
    collectLiveAiCost(root, existingSpec.aiCost),
  ]);

  const downloads = {};
  const encodedTag = encodeURIComponent(release.tag);
  for (const host of PAGES_HOST_ORDER) {
    const archive = archiveFilename(release.compilerVersion, host);
    const encodedArchive = encodeURIComponent(archive);
    const baseReleaseUrl = `https://github.com/tatsuya-midorikawa/tsuzuri-lang/releases/download/${encodedTag}/${encodedArchive}`;
    downloads[host] = {
      label: PAGES_HOST_LABELS[host],
      archive,
      archiveUrl: baseReleaseUrl,
      sha256Url: `${baseReleaseUrl}.sha256`,
      vsix: `tsuzuri-${release.extensionVersion}-${host}.vsix`,
    };
  }

  const spec = {
    compilerVersion: release.compilerVersion,
    tag: release.tag,
    extensionVersion: release.extensionVersion,
    releaseDate: release.isoDate,
    hostsCount: hosts.length,
    nativeTriplesCount: existingSpec.nativeTriplesCount ?? 9,
    wasmTargets: ['wasm32', 'wasm64'],
    hosts: [...hosts],
    downloads,
    language,
    benchmarks,
    aiCost,
  };

  const templateVars = {
    compilerVersion: spec.compilerVersion,
    tag: spec.tag,
    extensionVersion: spec.extensionVersion,
    releaseDate: spec.releaseDate,
    hostsCount: String(spec.hostsCount),
    nativeTriplesCount: String(spec.nativeTriplesCount),
    stdlibModules: String(spec.language.stdlibModules),
    stdlibFunctions: String(spec.language.stdlibPublicDefs),
    simdTypes: String(spec.language.simdTypes),
    attributes: String(spec.language.attributes),
    reservedWords: String(spec.language.reservedWords),
    benchSuiteCount: String(spec.benchmarks.suiteCount),
    benchCpu: spec.benchmarks.cpu,
    benchDate: spec.benchmarks.measuredDate,
    kgCallersTokens: String(spec.aiCost.callersKgTokens),
    kgCallersWinTokens: spec.aiCost.callersGrepWinTokens.toLocaleString('en-US'),
    kgCallersWinCalls: String(spec.aiCost.callersGrepWinCalls),
    kgCallersFullTokens: spec.aiCost.callersGrepFullTokens.toLocaleString('en-US'),
    kgCallersFullCalls: String(spec.aiCost.callersGrepFullCalls),
    kgCallersRatio: spec.aiCost.callersReductionRatio,
    kgImpactTokens: String(spec.aiCost.impactKgTokens),
    kgImpactWinTokens: spec.aiCost.impactGrepWinTokens.toLocaleString('en-US'),
    kgImpactWinCalls: String(spec.aiCost.impactGrepWinCalls),
    kgImpactRatio: spec.aiCost.impactReductionRatio,
    kgDefTokens: String(spec.aiCost.definitionKgTokens),
    kgBriefTokens: String(spec.aiCost.briefL0Tokens),
  };

  const en = i18n.strings?.en ?? {};
  const renderEn = key => {
    assert.equal(typeof en[key], 'string', `Missing English translation key '${key}' in _pages/translations.js`);
    return en[key].replace(PLACEHOLDER_TOKEN_RE, (_, name) => {
      assert.ok(Object.hasOwn(templateVars, name), `Unknown placeholder '{{${name}}}' in translation key '${key}'`);
      return templateVars[name];
    });
  };

  let html = currentHtml;
  html = replaceField(html, /(<title>)[\s\S]*?(<\/title>)/g, `$1${escapeHtmlText(renderEn('meta.title'))}$2`, '_pages/index.html <title>', 1);
  html = replaceField(
    html,
    /(<meta name="description" content=")[^"]*(")/g,
    `$1${escapeHtmlAttr(renderEn('meta.description'))}$2`,
    '_pages/index.html meta description',
    1,
  );
  html = replaceField(
    html,
    /(<meta property="og:title" content=")[^"]*(")/g,
    `$1${escapeHtmlAttr(renderEn('meta.title'))}$2`,
    '_pages/index.html og:title',
    1,
  );
  html = replaceField(
    html,
    /(<meta property="og:description" content=")[^"]*(")/g,
    `$1${escapeHtmlAttr(renderEn('meta.description'))}$2`,
    '_pages/index.html og:description',
    1,
  );

  html = html.replace(/(<([a-z0-9]+)\b[^>]*\bdata-i18n="([^"]+)"[^>]*>)([^<]*)(<\/\2>)/g, (_, openTag, _tagName, key, _inner, closeTag) => {
    return `${openTag}${escapeHtmlText(renderEn(key))}${closeTag}`;
  });
  html = html.replace(/(<[a-z0-9]+\b[^>]*\b)aria-label="[^"]*"([^>]*\bdata-i18n-aria-label="([^"]+)")/g, (_, prefix, suffix, key) => {
    return `${prefix}aria-label="${escapeHtmlAttr(renderEn(key))}"${suffix}`;
  });

  const specDisplayMap = {
    compilerVersion: spec.compilerVersion,
    tag: spec.tag,
    extensionVersion: spec.extensionVersion,
    stdlibModules: String(spec.language.stdlibModules),
    hostsCount: String(spec.hostsCount),
    kgRatioStat: `1 / ${spec.aiCost.callersReductionRatio}`,
  };
  html = html.replace(/(<([a-z0-9]+)\b[^>]*\bdata-spec="([^"]+)"[^>]*>)([^<]*)(<\/\2>)/g, (_, openTag, _tagName, key, _inner, closeTag) => {
    assert.ok(Object.hasOwn(specDisplayMap, key), `Unknown data-spec='${key}' in _pages/index.html`);
    return `${openTag}${escapeHtmlText(specDisplayMap[key])}${closeTag}`;
  });

  const releaseTagUrl = `https://github.com/tatsuya-midorikawa/tsuzuri-lang/releases/tag/${encodedTag}`;
  html = html.replace(/(<a\b[^>]*\b)href="[^"]*"([^>]*\bdata-release-tag-link\b)/g, `$1href="${escapeHtmlAttr(releaseTagUrl)}"$2`);

  const darwin = downloads['darwin-arm64'];
  html = replaceField(
    html,
    /(<div id="dl-filename" class="download-file">)[^<]*(<\/div>)/g,
    `$1${escapeHtmlText(`${darwin.label} — ${darwin.archive}`)}$2`,
    '_pages/index.html #dl-filename',
    1,
  );
  html = replaceField(
    html,
    /(<a id="dl-archive-link"[^>]*\bhref=")[^"]*(")/g,
    `$1${escapeHtmlAttr(darwin.archiveUrl)}$2`,
    '_pages/index.html #dl-archive-link',
    1,
  );
  html = replaceField(
    html,
    /(<a id="dl-sha-link"[^>]*\bhref=")[^"]*(")/g,
    `$1${escapeHtmlAttr(darwin.sha256Url)}$2`,
    '_pages/index.html #dl-sha-link',
    1,
  );
  const darwinDir = `tsuzuri-${spec.compilerVersion}-darwin-arm64`;
  const quickstartLines = [
    `tar -xzf ${darwin.archive}`,
    `./${darwinDir}/bin/tsuzuri new hello-tsuzuri`,
    'cd hello-tsuzuri',
    `../${darwinDir}/bin/tsuzuri run Main.tz`,
    `../${darwinDir}/bin/tsuzuri build Main.tz --target wasm32 -o hello.wasm`,
  ].join('\n');
  html = replaceField(
    html,
    /(<code id="quickstart-code">)[\s\S]*?(<\/code>)/g,
    `$1${escapeHtmlText(quickstartLines)}$2`,
    '_pages/index.html #quickstart-code',
    1,
  );
  const initialDijkstra = (spec.benchmarks.algorithms?.dijkstra ?? []).filter(
    entry => entry.key === 'tsuzuri' || entry.key === 'tsuzuri_fp',
  );
  if (initialDijkstra.length > 0) {
    const tbodyRows = initialDijkstra.map(entry => [
      '                <tr class="bench-row-tz">',
      `                  <td class="bench-tz">${escapeHtmlText(entry.label)}</td>`,
      `                  <td class="speed-bar-cell"><span class="bench-tz">${escapeHtmlText(entry.timeDisplay)} ms</span></td>`,
      `                  <td class="bench-num">${escapeHtmlText(entry.rssDisplay)} MiB</td>`,
      `                  <td class="bench-num">${escapeHtmlText(String(entry.coreSloc))}</td>`,
      '                </tr>',
    ].join('\n')).join('\n');
    html = replaceField(
      html,
      /(<tbody id="algo-tbody">\n)[\s\S]*?(\n              <\/tbody>)/g,
      `$1${tbodyRows}$2`,
      '_pages/index.html #algo-tbody',
      1,
    );
  }

  const specText = `${PAGES_SPEC_HEADER}${JSON.stringify(spec, null, 2)};\n`;
  return { spec, specText, html, i18n, templateVars, currentSpecText: existingSpecText, currentHtml };
}

function validatePagesTranslationsAndAssets({ i18n, templateVars, html, stylesCss, appJs }) {
  assert.equal(i18n.defaultLang, 'en', "_pages/translations.js defaultLang must be 'en'");
  assert.ok(Array.isArray(i18n.supportedLangs), '_pages/translations.js supportedLangs must be an array');
  assert.deepEqual([...i18n.supportedLangs], [...PAGES_REQUIRED_LANGS], `_pages/translations.js supportedLangs must be ${PAGES_REQUIRED_LANGS.join(', ')}`);
  for (const lang of PAGES_REQUIRED_LANGS) {
    assert.equal(typeof i18n.labels?.[lang], 'string', `Missing language label for '${lang}' in _pages/translations.js`);
    assert.ok(i18n.strings?.[lang] && typeof i18n.strings[lang] === 'object', `Missing translation table for '${lang}' in _pages/translations.js`);
  }

  const enTable = i18n.strings.en;
  const enKeys = Object.keys(enTable).sort();
  assert.ok(enKeys.length >= 60, `Expected complete translation dictionary in _pages/translations.js, found ${enKeys.length} keys`);

  const placeholdersOf = text => [...new Set([...text.matchAll(PLACEHOLDER_TOKEN_RE)].map(match => match[1]))].sort();

  for (const key of enKeys) {
    for (const lang of PAGES_REQUIRED_LANGS) {
      const table = i18n.strings[lang];
      assert.ok(Object.hasOwn(table, key), `Translation '${lang}' is missing key '${key}'`);
      assert.ok(typeof table[key] === 'string' && table[key].trim().length > 0, `Empty '${lang}' translation for '${key}'`);
      for (const ph of placeholdersOf(table[key])) {
        assert.ok(Object.hasOwn(templateVars, ph), `Unknown placeholder '{{${ph}}}' in ${lang}['${key}']`);
      }
      assert.doesNotMatch(table[key], /\bllvm\b/i, `Translation ${lang}['${key}'] must not mention LLVM`);
    }
  }
  for (const lang of PAGES_REQUIRED_LANGS) {
    if (lang === 'en') continue;
    const extraKeys = Object.keys(i18n.strings[lang]).filter(key => !Object.hasOwn(enTable, key));
    assert.deepEqual(extraKeys, [], `Translation '${lang}' has extra keys not in 'en': ${extraKeys.join(', ')}`);
  }

  for (const match of html.matchAll(/\bdata-i18n(?:-aria-label)?="([^"]+)"/g)) {
    const key = match[1];
    assert.ok(Object.hasOwn(enTable, key), `_pages/index.html references missing translation key '${key}'`);
  }
  assert.match(html, /^<!DOCTYPE html>\n<html lang="en">/, "_pages/index.html must declare lang=\"en\" by default");

  // Enforce zero external libraries and subpath-safe relative asset references for GitHub Pages (/tsuzuri-lang/).
  for (const match of html.matchAll(/<(?:script|link)\b[^>]*\b(?:src|href)="([^"]+)"/gi)) {
    const ref = match[1];
    assert.ok(!/^https?:\/\//i.test(ref) && !ref.startsWith('//'), `_pages/index.html must not load external library or stylesheet '${ref}'`);
    assert.ok(!ref.startsWith('/'), `_pages/index.html asset '${ref}' must use a relative './' path for GitHub Pages subpath hosting`);
  }
  for (const match of html.matchAll(/<a\b[^>]*\bhref="([^"]+)"/gi)) {
    const ref = match[1];
    assert.ok(!ref.startsWith('/'), `_pages/index.html link '${ref}' must not use a root-relative '/' path`);
  }
  assert.doesNotMatch(stylesCss, /@import\s+/i, '_pages/styles.css must not use @import');
  assert.doesNotMatch(stylesCss, /url\(\s*['"]?https?:\/\//i, '_pages/styles.css must not load external URLs');
  assert.doesNotMatch(appJs, /\bimport\s*\(\s*['"]https?:\/\//i, '_pages/app.js must not import external scripts');
  assert.doesNotMatch(appJs, /::\s*\.\.\./, '_pages/app.js must not abbreviate Tsuzuri type signatures with ...');
  assert.doesNotMatch(html, /::\s*\.\.\./, '_pages/index.html must not abbreviate Tsuzuri type signatures with ...');
}

export async function syncPages(inputVersion, root = repository) {
  const built = await buildExpectedPagesArtifacts(inputVersion, root);
  const pagesDir = path.join(root, '_pages');
  const writes = [];
  if (built.specText !== built.currentSpecText) {
    writes.push(writeFile(path.join(pagesDir, 'spec-data.js'), built.specText, 'utf8'));
  }
  if (built.html !== built.currentHtml) {
    writes.push(writeFile(path.join(pagesDir, 'index.html'), built.html, 'utf8'));
  }
  await Promise.all(writes);
  return checkPages(built.spec.compilerVersion, root);
}

export async function checkPages(inputVersion, root = repository) {
  const pagesDir = path.join(root, '_pages');
  for (const requiredFile of ['index.html', 'styles.css', 'spec-data.js', 'translations.js', 'app.js', 'favicon.svg']) {
    assert.ok(await fileExists(path.join(pagesDir, requiredFile)), `Missing required GitHub Pages file '_pages/${requiredFile}'`);
  }
  const [built, stylesCss, appJs] = await Promise.all([
    buildExpectedPagesArtifacts(inputVersion, root),
    readPagesText(pagesDir, 'styles.css'),
    readPagesText(pagesDir, 'app.js'),
  ]);
  validatePagesTranslationsAndAssets({
    i18n: built.i18n,
    templateVars: built.templateVars,
    html: built.currentHtml,
    stylesCss,
    appJs,
  });
  assert.equal(
    built.currentSpecText,
    built.specText,
    '_pages/spec-data.js is out of sync with the current version or live language spec; run sync-pages or set-version',
  );
  assert.equal(
    built.currentHtml,
    built.html,
    '_pages/index.html is out of sync with _pages/spec-data.js or English translations; run sync-pages or set-version',
  );
  return {
    ok: true,
    compilerVersion: built.spec.compilerVersion,
    extensionVersion: built.spec.extensionVersion,
    tag: built.spec.tag,
    languages: [...PAGES_REQUIRED_LANGS],
    stdlibModules: built.spec.language.stdlibModules,
    stdlibPublicDefs: built.spec.language.stdlibPublicDefs,
  };
}

export async function collectReleasedCompilerVersions(root = repository, { repoSlug, includeGitHub = true } = {}) {
  const found = new Set();
  const localTags = execFileSync('git', ['--no-pager', 'tag', '-l', 'v*'], {
    cwd: root,
    encoding: 'utf8',
    timeout: 30000,
  });
  for (const item of extractCompilerVersionsFromTags(localTags)) found.add(item);

  const remoteTags = execFileSync('git', ['ls-remote', '--tags', 'origin', 'refs/tags/v*'], {
    cwd: root,
    encoding: 'utf8',
    timeout: 60000,
  });
  for (const item of extractCompilerVersionsFromTags(remoteTags)) found.add(item);

  const currentCargo = cargoVersion(await readFile(path.join(root, 'Cargo.toml'), 'utf8'), 'Cargo.toml');
  if (COMPILER_PATTERN.test(currentCargo)) found.add(parseCompilerVersion(currentCargo).compilerVersion);

  const currentPkg = JSON.parse(await readFile(path.join(root, 'vsc/package.json'), 'utf8'));
  if (typeof currentPkg?.version === 'string' && EXTENSION_PATTERN.test(currentPkg.version)) {
    found.add(compilerVersionFromExtension(currentPkg.version));
  }

  if (includeGitHub) {
    const ghArgs = ['release', 'list', '--limit', '100', '--json', 'tagName'];
    if (repoSlug) ghArgs.push('--repo', repoSlug);
    const releaseJson = execFileSync('gh', ghArgs, {
      cwd: root,
      encoding: 'utf8',
      timeout: 60000,
      maxBuffer: 8 * 1024 * 1024,
    });
    for (const item of extractCompilerVersionsFromReleases(JSON.parse(releaseJson))) found.add(item);
  }
  return found;
}

export function archiveExtension(host) {
  assert.ok(hosts.includes(host), `Unsupported release host: ${host}`);
  return host.startsWith('win32-') ? '.zip' : '.tar.gz';
}

export function archiveFilename(inputVersion, host) {
  const { compilerVersion } = parseCompilerVersion(normalizeCompilerVersion(inputVersion));
  return `tsuzuri-${compilerVersion}-${host}${archiveExtension(host)}`;
}

export function expectedReleaseAssetNames(inputVersion) {
  const { compilerVersion } = parseCompilerVersion(normalizeCompilerVersion(inputVersion));
  const names = [];
  for (const host of hosts) {
    const archive = archiveFilename(compilerVersion, host);
    names.push(archive, `${archive}.sha256`);
  }
  names.push('SHA256SUMS');
  return names;
}

export function normalizeSha256Digest(rawDigest, label = 'SHA-256 digest') {
  assert.equal(typeof rawDigest, 'string', `Missing ${label}`);
  const trimmed = rawDigest.trim().toLowerCase();
  const hex = trimmed.startsWith('sha256:') ? trimmed.slice('sha256:'.length) : trimmed;
  assert.match(hex, /^[0-9a-f]{64}$/, `Invalid ${label}: '${rawDigest}'`);
  return hex;
}

export function validateArchiveEntryPaths(rawOutput, label) {
  const lines = rawOutput.split(/\r?\n/).filter(Boolean);
  assert.ok(lines.length > 0, `Empty archive: ${label}`);
  const normalizedEntries = [];
  const seen = new Set();
  for (const raw of lines) {
    assert.ok(!raw.includes('\0'), `Archive entry contains NUL byte in ${label}`);
    assert.ok(!raw.includes('\\'), `Archive entry contains backslash in ${label}: ${raw}`);
    assert.ok(!raw.startsWith('/'), `Archive entry uses absolute path in ${label}: ${raw}`);
    assert.ok(!/^[A-Za-z]:/.test(raw), `Archive entry uses drive letter in ${label}: ${raw}`);
    const isDirectory = raw.endsWith('/');
    const stripped = isDirectory ? raw.replace(/\/+$/, '') : raw;
    assert.ok(stripped.length > 0, `Invalid root slash entry in ${label}`);
    const segments = stripped.split('/');
    for (const segment of segments) {
      assert.ok(segment.length > 0, `Archive entry contains empty path segment in ${label}: ${raw}`);
      assert.notEqual(segment, '.', `Archive entry contains '.' segment in ${label}: ${raw}`);
      assert.notEqual(segment, '..', `Archive entry contains '..' path traversal in ${label}: ${raw}`);
      assert.ok(!segment.startsWith('._'), `Archive entry contains macOS AppleDouble file in ${label}: ${raw}`);
    }
    const key = isDirectory ? `${stripped}/` : stripped;
    assert.ok(!seen.has(key), `Duplicate archive entry in ${label}: ${key}`);
    seen.add(key);
    normalizedEntries.push({ path: stripped, isDirectory, segments });
  }
  return normalizedEntries;
}

const EOCD_SIGNATURE = 0x06054b50;
const ZIP64_LOCATOR_SIGNATURE = 0x07064b50;
const ZIP64_EOCD_SIGNATURE = 0x06064b50;
const CENTRAL_FILE_HEADER_SIGNATURE = 0x02014b50;
const LOCAL_FILE_HEADER_SIGNATURE = 0x04034b50;

export function parseZipEntriesFromBuffer(buffer, label = 'archive.zip') {
  assert.ok(Buffer.isBuffer(buffer) && buffer.length >= 22, `Invalid ZIP archive: ${label}`);
  const minEocdOffset = Math.max(0, buffer.length - 22 - 0xffff);
  let eocdOffset = -1;
  for (let offset = buffer.length - 22; offset >= minEocdOffset; offset -= 1) {
    if (buffer.readUInt32LE(offset) === EOCD_SIGNATURE) {
      const commentLen = buffer.readUInt16LE(offset + 20);
      if (offset + 22 + commentLen === buffer.length) {
        eocdOffset = offset;
        break;
      }
    }
  }
  assert.ok(eocdOffset >= 0, `Missing End of Central Directory record in ${label}`);

  let totalEntries = buffer.readUInt16LE(eocdOffset + 10);
  let cdSize = buffer.readUInt32LE(eocdOffset + 12);
  let cdOffset = buffer.readUInt32LE(eocdOffset + 16);

  if (
    eocdOffset >= 20
    && buffer.readUInt32LE(eocdOffset - 20) === ZIP64_LOCATOR_SIGNATURE
  ) {
    const zip64EocdOffset = Number(buffer.readBigUInt64LE(eocdOffset - 12));
    assert.ok(
      Number.isSafeInteger(zip64EocdOffset)
        && zip64EocdOffset >= 0
        && zip64EocdOffset + 56 <= buffer.length
        && buffer.readUInt32LE(zip64EocdOffset) === ZIP64_EOCD_SIGNATURE,
      `Corrupt ZIP64 End of Central Directory in ${label}`,
    );
    totalEntries = Number(buffer.readBigUInt64LE(zip64EocdOffset + 32));
    cdSize = Number(buffer.readBigUInt64LE(zip64EocdOffset + 40));
    cdOffset = Number(buffer.readBigUInt64LE(zip64EocdOffset + 48));
  }

  assert.ok(
    cdOffset >= 0 && cdSize >= 0 && cdOffset + cdSize <= buffer.length,
    `Out-of-bounds Central Directory in ${label}`,
  );

  const parsedEntries = [];
  let cursor = cdOffset;
  const cdEnd = cdOffset + cdSize;
  for (let index = 0; index < totalEntries; index += 1) {
    assert.ok(cursor + 46 <= cdEnd, `Truncated Central Directory header in ${label}`);
    assert.equal(
      buffer.readUInt32LE(cursor),
      CENTRAL_FILE_HEADER_SIGNATURE,
      `Invalid Central Directory signature in ${label}`,
    );
    const method = buffer.readUInt16LE(cursor + 10);
    let compressedSize = buffer.readUInt32LE(cursor + 20);
    let uncompressedSize = buffer.readUInt32LE(cursor + 24);
    const nameLen = buffer.readUInt16LE(cursor + 28);
    const extraLen = buffer.readUInt16LE(cursor + 30);
    const commentLen = buffer.readUInt16LE(cursor + 32);
    const externalAttrs = buffer.readUInt32LE(cursor + 38);
    let localHeaderOffset = buffer.readUInt32LE(cursor + 42);

    const nameStart = cursor + 46;
    const extraStart = nameStart + nameLen;
    const nextCursor = extraStart + extraLen + commentLen;
    assert.ok(nextCursor <= cdEnd, `Truncated Central Directory entry in ${label}`);
    const name = buffer.subarray(nameStart, extraStart).toString('utf8');

    if (uncompressedSize === 0xffffffff || compressedSize === 0xffffffff || localHeaderOffset === 0xffffffff) {
      let extraPos = extraStart;
      const extraEnd = extraStart + extraLen;
      while (extraPos + 4 <= extraEnd) {
        const headerId = buffer.readUInt16LE(extraPos);
        const dataSize = buffer.readUInt16LE(extraPos + 2);
        let fieldPos = extraPos + 4;
        const fieldEnd = fieldPos + dataSize;
        assert.ok(fieldEnd <= extraEnd, `Truncated extra field in ${label}`);
        if (headerId === 0x0001) {
          if (uncompressedSize === 0xffffffff) {
            uncompressedSize = Number(buffer.readBigUInt64LE(fieldPos));
            fieldPos += 8;
          }
          if (compressedSize === 0xffffffff) {
            compressedSize = Number(buffer.readBigUInt64LE(fieldPos));
            fieldPos += 8;
          }
          if (localHeaderOffset === 0xffffffff) {
            localHeaderOffset = Number(buffer.readBigUInt64LE(fieldPos));
          }
          break;
        }
        extraPos = fieldEnd;
      }
    }

    parsedEntries.push({
      name,
      method,
      compressedSize,
      uncompressedSize,
      localHeaderOffset,
      unixMode: (externalAttrs >>> 16) & 0xffff,
    });
    cursor = nextCursor;
  }
  return parsedEntries;
}

export async function extractZipWithNode(zipFile, destinationDir) {
  const label = path.basename(zipFile);
  const buffer = await readFile(zipFile);
  const zipEntries = parseZipEntriesFromBuffer(buffer, label);
  const validated = validateArchiveEntryPaths(zipEntries.map(item => item.name).join('\n'), label);
  for (let i = 0; i < zipEntries.length; i += 1) {
    const entry = zipEntries[i];
    const safe = validated[i];
    const targetPath = path.join(destinationDir, ...safe.segments);
    if (safe.isDirectory) {
      await mkdir(targetPath, { recursive: true });
      continue;
    }
    assert.ok(
      entry.localHeaderOffset + 30 <= buffer.length
        && buffer.readUInt32LE(entry.localHeaderOffset) === LOCAL_FILE_HEADER_SIGNATURE,
      `Invalid Local File Header for '${entry.name}' in ${label}`,
    );
    const localNameLen = buffer.readUInt16LE(entry.localHeaderOffset + 26);
    const localExtraLen = buffer.readUInt16LE(entry.localHeaderOffset + 28);
    const dataStart = entry.localHeaderOffset + 30 + localNameLen + localExtraLen;
    const dataEnd = dataStart + entry.compressedSize;
    assert.ok(dataEnd <= buffer.length, `Truncated compressed payload for '${entry.name}' in ${label}`);
    const compressed = buffer.subarray(dataStart, dataEnd);
    let data;
    if (entry.method === 0) {
      data = compressed;
    } else if (entry.method === 8) {
      data = inflateRawSync(compressed);
    } else {
      throw new Error(`Unsupported ZIP compression method ${entry.method} for '${entry.name}' in ${label}`);
    }
    assert.equal(data.length, entry.uncompressedSize, `Uncompressed size mismatch for '${entry.name}' in ${label}`);
    await mkdir(path.dirname(targetPath), { recursive: true });
    await writeFile(targetPath, data);
  }
}

let cachedPosixZipBackend;

function resolvePosixZipBackend() {
  if (cachedPosixZipBackend !== undefined) return cachedPosixZipBackend;
  if (process.platform === 'win32' || process.platform === 'darwin') {
    cachedPosixZipBackend = 'system-tar';
    return cachedPosixZipBackend;
  }
  for (const [candidate, args] of [
    ['bsdtar', ['--version']],
    ['unzip', ['-v']],
  ]) {
    const probe = spawnSync(candidate, args, { stdio: 'ignore', timeout: 5000 });
    if (!probe.error && probe.status === 0) {
      cachedPosixZipBackend = candidate;
      return cachedPosixZipBackend;
    }
  }
  cachedPosixZipBackend = 'node-zlib';
  return cachedPosixZipBackend;
}

async function listArchiveEntries(archiveFile) {
  const isZip = archiveFile.toLowerCase().endsWith('.zip');
  if (!isZip) {
    const output = execFileSync(systemTar(), ['-tf', archiveFile], {
      encoding: 'utf8',
      timeout: 120000,
      maxBuffer: 64 * 1024 * 1024,
    });
    return validateArchiveEntryPaths(output, path.basename(archiveFile));
  }
  const backend = resolvePosixZipBackend();
  if (backend === 'system-tar' || backend === 'bsdtar') {
    const tarCmd = backend === 'bsdtar' ? 'bsdtar' : systemTar();
    const output = execFileSync(tarCmd, ['-tf', archiveFile], {
      encoding: 'utf8',
      timeout: 120000,
      maxBuffer: 64 * 1024 * 1024,
    });
    return validateArchiveEntryPaths(output, path.basename(archiveFile));
  }
  if (backend === 'unzip') {
    const output = execFileSync('unzip', ['-Z1', archiveFile], {
      encoding: 'utf8',
      timeout: 120000,
      maxBuffer: 64 * 1024 * 1024,
    });
    return validateArchiveEntryPaths(output, path.basename(archiveFile));
  }
  const buffer = await readFile(archiveFile);
  const entriesList = parseZipEntriesFromBuffer(buffer, path.basename(archiveFile));
  return validateArchiveEntryPaths(entriesList.map(item => item.name).join('\n'), path.basename(archiveFile));
}

async function extractCliOrZipArchive(archiveFile, destinationDir) {
  const isZip = archiveFile.toLowerCase().endsWith('.zip');
  if (!isZip) {
    extractArchive(archiveFile, destinationDir);
    return;
  }
  const backend = resolvePosixZipBackend();
  if (backend === 'system-tar') {
    extractArchive(archiveFile, destinationDir);
    return;
  }
  if (backend === 'bsdtar') {
    execFileSync('bsdtar', ['-xf', archiveFile, '-C', destinationDir], { stdio: 'inherit', timeout: 300000 });
    return;
  }
  if (backend === 'unzip') {
    execFileSync('unzip', ['-q', archiveFile, '-d', destinationDir], { stdio: 'inherit', timeout: 300000 });
    return;
  }
  await extractZipWithNode(archiveFile, destinationDir);
}

export async function verifyArtifactZip(zipFile, expectedDigest, expectedArchiveName) {
  const expectedHex = normalizeSha256Digest(expectedDigest, 'GitHub artifact digest');
  const actualHex = await digest(zipFile);
  assert.equal(actualHex, expectedHex, `Artifact ZIP SHA-256 mismatch for ${path.basename(zipFile)}`);

  const listed = await listArchiveEntries(zipFile);
  for (const entry of listed) {
    assert.ok(!entry.isDirectory && entry.segments.length === 1, `Artifact ZIP must contain flat files only: ${entry.path}`);
  }
  const names = listed.map(entry => entry.path).sort();
  if (expectedArchiveName !== undefined) {
    assert.deepEqual(
      names,
      [expectedArchiveName, `${expectedArchiveName}.sha256`].sort(),
      `Unexpected files inside artifact ZIP ${path.basename(zipFile)}`,
    );
  } else {
    assert.equal(names.length, 2, `Artifact ZIP must contain archive and .sha256 only, found: ${names.join(', ')}`);
    const [archiveEntry, checksumEntry] = names;
    const match = ARTIFACT_ARCHIVE_PATTERN.exec(archiveEntry);
    assert.ok(match, `Unexpected archive name in artifact ZIP: ${archiveEntry}`);
    const [, host, ext] = match;
    assert.equal(ext, host.startsWith('win32-') ? 'zip' : 'tar.gz', `Archive extension mismatch for ${host}: ${archiveEntry}`);
    assert.equal(checksumEntry, `${archiveEntry}.sha256`, `Checksum filename mismatch in artifact ZIP: ${checksumEntry}`);
  }
  return {
    file: path.resolve(zipFile),
    sha256: actualHex,
    entries: names,
  };
}

function requiredToolsForHost(host) {
  return [
    'tsuzuri',
    'tsuzuri-clang',
    'clang',
    'wasm-ld',
    ...(host === 'darwin-arm64' ? ['dsymutil', 'llvm-link'] : []),
    ...(host === 'win32-arm64' ? ['ld.lld'] : []),
  ];
}

async function verifySidecarSha256(file, expectedFilename) {
  const sidecarText = await readFile(`${file}.sha256`, 'utf8');
  const match = SHA256_SIDECAR_PATTERN.exec(sidecarText);
  assert.ok(match, `Invalid SHA-256 sidecar format in ${path.basename(file)}.sha256 (expected LF-terminated '<sha256>  <filename>')`);
  const [, expectedHex, recordedName] = match;
  assert.equal(recordedName, expectedFilename, `Checksum filename mismatch in ${path.basename(file)}.sha256`);
  const actualHex = await digest(file);
  assert.equal(actualHex, expectedHex, `Archive SHA-256 mismatch for ${expectedFilename}`);
  return actualHex;
}

async function executeVerifiedHostSmoke(extractedRoot, compilerVersion, toolSuffix, scratchDir) {
  const currentHost = `${process.platform}-${process.arch}`;
  const compilerBin = path.join(extractedRoot, 'bin', `tsuzuri${toolSuffix}`);
  const isolatedCwd = await mkdtemp(path.join(scratchDir, 'host-exec-'));
  try {
    const cleanEnv = { ...process.env };
    for (const key of Object.keys(cleanEnv)) {
      if (key.startsWith('TSUZURI_')) delete cleanEnv[key];
    }
    const versionRun = spawnSync(compilerBin, ['--version'], {
      cwd: isolatedCwd,
      env: cleanEnv,
      encoding: 'utf8',
      timeout: 30000,
    });
    assert.ifError(versionRun.error);
    assert.equal(versionRun.status, 0, `Bundled compiler --version failed on ${currentHost}:\n${versionRun.stderr}`);
    assertCompilerVersion(`tsuzuri ${compilerVersion}`, versionRun.stdout.trim());

    const infoRun = spawnSync(compilerBin, ['toolchain', 'info'], {
      cwd: isolatedCwd,
      env: cleanEnv,
      encoding: 'utf8',
      timeout: 30000,
    });
    assert.ifError(infoRun.error);
    assert.equal(infoRun.status, 0, `Bundled compiler 'toolchain info' failed on ${currentHost}:\n${infoRun.stderr}`);
    const realRoot = await realpath(extractedRoot);
    assert.ok(
      infoRun.stdout.includes(`distribution: ${realRoot} (`),
      `Expected 'toolchain info' to report bundled distribution root ${realRoot}, got:\n${infoRun.stdout}`,
    );
    assert.match(infoRun.stdout, /^TSUZURI_CLANG: bundled /m, `Expected bundled TSUZURI_CLANG in:\n${infoRun.stdout}`);
    assert.match(infoRun.stdout, /^TSUZURI_WASM_LD: bundled /m, `Expected bundled TSUZURI_WASM_LD in:\n${infoRun.stdout}`);
  } finally {
    await rm(isolatedCwd, { recursive: true, force: true });
  }
}

export async function verifyCliArchive(
  inputVersion,
  host,
  archiveFile,
  { scratchRoot = path.join(repository, 'target', 'scratch'), executeHostBinary = false } = {},
) {
  const { compilerVersion, tag } = parseCompilerVersion(normalizeCompilerVersion(inputVersion));
  assert.ok(hosts.includes(host), `Unsupported release host: ${host}`);
  const expectedName = archiveFilename(compilerVersion, host);
  assert.equal(path.basename(archiveFile), expectedName, `Unexpected CLI archive filename: ${path.basename(archiveFile)}`);

  const archiveSha256 = await verifySidecarSha256(archiveFile, expectedName);
  const rootName = `tsuzuri-${compilerVersion}-${host}`;
  const listed = await listArchiveEntries(archiveFile);
  for (const entry of listed) {
    assert.equal(
      entry.segments[0],
      rootName,
      `Archive ${expectedName} must place all entries under ${rootName}/, found: ${entry.path}`,
    );
  }

  await mkdir(scratchRoot, { recursive: true });
  const tempDir = await mkdtemp(path.join(scratchRoot, `verify-cli-${host}-`));
  try {
    await extractCliOrZipArchive(archiveFile, tempDir);
    const roots = await readdir(tempDir);
    assert.deepEqual(roots, [rootName], `Archive ${expectedName} must extract to single root ${rootName}/`);
    const extractedRoot = path.join(tempDir, rootName);

    const manifestText = await readFile(path.join(extractedRoot, 'manifest.json'), 'utf8');
    const manifest = JSON.parse(manifestText);
    assert.equal(manifest.version, 1, `Unsupported toolchain manifest version in ${expectedName}: ${manifest.version}`);
    assert.equal(`${manifest.platform}-${manifest.arch}`, host, `Toolchain manifest host mismatch in ${expectedName}`);
    assertCompilerVersion(`tsuzuri ${compilerVersion}`, manifest.compiler);
    assert.equal(manifest.llvm, 21, `Expected LLVM 21 in ${expectedName}, found ${manifest.llvm}`);
    if (mingwChecksums[host]) {
      assert.equal(manifest.mingw, mingwVersion, `Expected llvm-mingw ${mingwVersion} in ${expectedName}`);
      assert.equal(manifest.zig, null, `Expected zig to be null on ${host}`);
    } else {
      assert.ok(Object.hasOwn(platforms, host), `Missing platform configuration for ${host}`);
      assert.equal(manifest.zig, zigVersion, `Expected Zig ${zigVersion} in ${expectedName}`);
      assert.equal(manifest.mingw, null, `Expected mingw to be null on ${host}`);
    }
    assert.match(manifest.id ?? '', /^[0-9a-f]{64}$/, `Invalid toolchain manifest id in ${expectedName}`);

    const actualFiles = await entries(extractedRoot);
    assert.equal(
      JSON.stringify(actualFiles),
      JSON.stringify(manifest.files),
      `Extracted files in ${expectedName} differ from verified manifest.json`,
    );
    const computedId = createHash('sha256').update(JSON.stringify(actualFiles)).digest('hex');
    assert.equal(computedId, manifest.id, `Recomputed toolchain identity mismatch in ${expectedName}`);

    const fileMap = new Map(actualFiles.map(item => [item.path, item]));
    for (const relPath of fileMap.keys()) {
      assert.ok(!relPath.endsWith('codelldb.vsix'), `VSIX-only debugger must not be bundled in CLI archive: ${relPath}`);
    }

    const isWindowsHost = host.startsWith('win32-');
    const toolSuffix = isWindowsHost ? '.exe' : '';
    for (const toolName of requiredToolsForHost(host)) {
      const relTool = `bin/${toolName}${toolSuffix}`;
      assert.ok(fileMap.has(relTool), `Missing required bundled tool '${relTool}' in ${expectedName}`);
      if (!isWindowsHost && process.platform !== 'win32') {
        const info = await lstat(path.join(extractedRoot, 'bin', toolName));
        assert.ok((info.mode & 0o111) !== 0, `Bundled POSIX tool is not executable in ${expectedName}: ${relTool}`);
      }
    }

    for (const supportFile of ['share/lldb/tsuzuri_lldb.py', 'share/natvis/tsuzuri.natvis', 'share/runtime/manifest.json']) {
      assert.ok(fileMap.has(supportFile), `Missing required support file '${supportFile}' in ${expectedName}`);
    }

    const runtimeManifest = JSON.parse(await readFile(path.join(extractedRoot, 'share/runtime/manifest.json'), 'utf8'));
    assert.equal(runtimeManifest.format, 2, `Unexpected runtime manifest format in ${expectedName}`);
    assert.match(
      runtimeManifest.resource_fingerprint ?? '',
      /^[0-9a-f]{64}$/,
      `Invalid runtime resource_fingerprint in ${expectedName}`,
    );
    assert.ok(Array.isArray(runtimeManifest.objects), `Missing runtime objects array in ${expectedName}`);
    assert.equal(
      runtimeManifest.objects.length,
      runtimeObjectCount(manifest.platform),
      `Incomplete prebuilt runtime object count in ${expectedName}`,
    );
    const runtimeFiles = await Promise.all(
      runtimeManifest.objects.map(async item => {
        const relObject = `share/runtime/${item.file}`;
        assert.ok(fileMap.has(relObject), `Missing prebuilt runtime object '${relObject}' in ${expectedName}`);
        const bytes = await readFile(path.join(extractedRoot, 'share/runtime', item.file));
        return { file: item.file, bytes };
      }),
    );
    const stageMarker = Buffer.from('.toolchain-stage-');
    for (const { file: objectName, bytes } of runtimeFiles) {
      assert.ok(
        !bytes.includes(stageMarker),
        `Bundled runtime object '${objectName}' embeds a staging directory path in ${expectedName}`,
      );
    }

    const requiredLicenses = [
      'licenses/Tsuzuri.txt',
      'licenses/musl-COPYRIGHT.txt',
      'licenses/rust-crates.txt',
      mingwChecksums[host] ? 'licenses/llvm-mingw.txt' : 'licenses/Zig.txt',
    ];
    for (const licenseFile of requiredLicenses) {
      assert.ok(fileMap.has(licenseFile), `Missing required license '${licenseFile}' in ${expectedName}`);
    }

    if (executeHostBinary) {
      const currentHost = `${process.platform}-${process.arch}`;
      assert.equal(
        host,
        currentHost,
        `--execute-host can only run for matching local host '${currentHost}', not '${host}'`,
      );
      await executeVerifiedHostSmoke(extractedRoot, compilerVersion, toolSuffix, tempDir);
    }

    const archiveStats = await stat(archiveFile);
    return {
      compilerVersion,
      tag,
      host,
      filename: expectedName,
      size: archiveStats.size,
      sha256: archiveSha256,
      toolchainId: manifest.id,
      fileCount: actualFiles.length,
      executedHostSmoke: executeHostBinary,
      file: path.resolve(archiveFile),
    };
  } finally {
    await rm(tempDir, { recursive: true, force: true });
  }
}

export function formatSha256Sums(archives) {
  const sorted = [...archives].sort((left, right) => left.filename.localeCompare(right.filename));
  return sorted.map(item => `${item.sha256}  ${item.filename}\n`).join('');
}

export async function verifyReleaseBundleDir(
  inputVersion,
  distDir,
  {
    writeSha256Sums = false,
    executeHostBinary = false,
    scratchRoot = path.join(repository, 'target', 'scratch'),
  } = {},
) {
  const { compilerVersion, tag } = parseCompilerVersion(normalizeCompilerVersion(inputVersion));
  const resolvedDir = path.resolve(distDir);
  const expectedNames = expectedReleaseAssetNames(compilerVersion);
  const presentNames = (await readdir(resolvedDir)).sort();
  const allowedBeforeWrite = writeSha256Sums
    ? expectedNames.filter(name => name !== 'SHA256SUMS')
    : expectedNames;

  if (writeSha256Sums) {
    const withoutSums = presentNames.filter(name => name !== 'SHA256SUMS');
    assert.deepEqual(
      withoutSums,
      [...allowedBeforeWrite].sort(),
      `Release directory must contain exact 5 archives and 5 .sha256 files before writing SHA256SUMS; found: ${presentNames.join(', ')}`,
    );
  } else {
    assert.deepEqual(
      presentNames,
      [...expectedNames].sort(),
      `Release directory asset set mismatch; expected 11 release files, found: ${presentNames.join(', ')}`,
    );
  }

  const currentHost = `${process.platform}-${process.arch}`;
  const archives = [];
  for (const host of hosts) {
    const file = path.join(resolvedDir, archiveFilename(compilerVersion, host));
    const verified = await verifyCliArchive(compilerVersion, host, file, {
      scratchRoot,
      executeHostBinary: executeHostBinary && host === currentHost,
    });
    archives.push(verified);
  }

  const expectedSumsText = formatSha256Sums(archives);
  const sha256SumsPath = path.join(resolvedDir, 'SHA256SUMS');
  if (writeSha256Sums) {
    await writeFile(sha256SumsPath, expectedSumsText, 'utf8');
  }
  const actualSumsText = await readFile(sha256SumsPath, 'utf8');
  assert.equal(actualSumsText, expectedSumsText, 'SHA256SUMS content mismatch');

  const finalNames = (await readdir(resolvedDir)).sort();
  assert.deepEqual(finalNames, [...expectedNames].sort(), 'Unexpected files in release bundle directory');

  const assets = await Promise.all(
    expectedNames.map(async name => {
      const fullPath = path.join(resolvedDir, name);
      const info = await stat(fullPath);
      return {
        name,
        size: info.size,
        sha256: await digest(fullPath),
        file: fullPath,
      };
    }),
  );

  return {
    compilerVersion,
    tag,
    distDir: resolvedDir,
    sha256SumsFile: sha256SumsPath,
    archives,
    assets,
    assetFiles: assets.map(item => item.file),
  };
}

export function renderReleaseNotes({ compilerVersion: inputVersion, commitSha, archives, summaryLines = [] }) {
  const { compilerVersion, tag } = parseCompilerVersion(normalizeCompilerVersion(inputVersion));
  assert.equal(typeof commitSha, 'string', 'Missing 40-character source commit SHA');
  const normalizedSha = commitSha.trim().toLowerCase();
  assert.match(normalizedSha, /^[0-9a-f]{40}$/, `Invalid 40-character commit SHA: '${commitSha}'`);
  assert.equal(archives?.length, hosts.length, `Release notes require verified archives for all ${hosts.length} hosts`);

  const byHost = new Map(archives.map(item => [item.host, item]));
  for (const host of hosts) {
    const entry = byHost.get(host);
    assert.ok(entry, `Missing archive metadata for ${host}`);
    assert.equal(entry.filename, archiveFilename(compilerVersion, host), `Archive filename mismatch for ${host}`);
    assert.match(entry.sha256 ?? '', /^[0-9a-f]{64}$/, `Invalid archive SHA-256 for ${host}`);
    assert.match(entry.toolchainId ?? '', /^[0-9a-f]{64}$/, `Invalid toolchainId for ${host}`);
  }

  const cleanedSummary = summaryLines.map(line => line.trim()).filter(Boolean);
  const sections = [
    `## Tsuzuri ${compilerVersion}`,
    '',
    `- リリースタグ: \`${tag}\``,
    `- ソースコミット: \`${normalizedSha}\``,
  ];

  if (cleanedSummary.length > 0) {
    sections.push('', '### 主な変更点', '', ...cleanedSummary.map(line => (line.startsWith('- ') ? line : `- ${line}`)));
  }

  sections.push(
    '',
    '### 配布アーカイブとチェックサム（SHA-256）',
    '',
    '各アーカイブには PGO 適用済みの `tsuzuri` コンパイラ（LSP・フォーマッタ・テストランナー・MCP サーバーを含む）、LLVM 21（`clang`・`wasm-ld`）、クロスリンク用の Zig SDK（Windows Arm64 は `llvm-mingw`）、事前ビルド済みランタイムオブジェクト、LLDB / Natvis デバッガ定義、および再配布ライセンス一式が同梱されています。',
    '',
    '| プラットフォーム | ファイル名 | ツールチェーン ID | SHA-256 |',
    '| --- | --- | --- | --- |',
    ...hosts.map(host => {
      const item = byHost.get(host);
      return `| \`${host}\` | \`${item.filename}\` | \`${item.toolchainId.slice(0, 12)}\` | \`${item.sha256}\` |`;
    }),
    '',
    '一括照合には添付の `SHA256SUMS`、単体照合には各アーカイブに対応する `.sha256` ファイルを使用できます。',
    '',
    '### 導入と検証手順',
    '',
    '#### macOS / Linux',
    '',
    '`bin/` ディレクトリ全体を `PATH` に追加すると同梱の `clang` や `wasm-ld` がシステムの同名ツールと競合するため、`bin/tsuzuri` へのシンボリックリンクのみを `PATH` 上に配置します。',
    '',
    '```sh',
    `v="${compilerVersion}"`,
    'host="darwin-arm64" # Linux は linux-x64 または linux-arm64',
    'shasum -a 256 -c "tsuzuri-$v-$host.tar.gz.sha256" # Linux は sha256sum -c',
    'mkdir -p "$HOME/.local/share/tsuzuri" "$HOME/.local/bin"',
    'tar -xzf "tsuzuri-$v-$host.tar.gz" -C "$HOME/.local/share/tsuzuri"',
    'ln -sf "$HOME/.local/share/tsuzuri/tsuzuri-$v-$host/bin/tsuzuri" "$HOME/.local/bin/tsuzuri"',
    'tsuzuri toolchain info',
    '```',
    '',
    'macOS のブラウザ経由でダウンロードして隔離属性（`com.apple.quarantine`）が付与された場合は、チェックサム照合後に `xattr -dr com.apple.quarantine "$HOME/.local/share/tsuzuri/tsuzuri-$v-$host"` を実行します。',
    '',
    '#### Windows（PowerShell）',
    '',
    '```powershell',
    `$v = "${compilerVersion}"`,
    '$hostName = "win32-x64" # Arm64 は win32-arm64',
    '(Get-FileHash -Algorithm SHA256 "tsuzuri-$v-$hostName.zip").Hash.ToLower()',
    'Get-Content "tsuzuri-$v-$hostName.zip.sha256"',
    'Expand-Archive "tsuzuri-$v-$hostName.zip" -DestinationPath "$env:LOCALAPPDATA\\Tsuzuri"',
    '& "$env:LOCALAPPDATA\\Tsuzuri\\tsuzuri-$v-$hostName\\bin\\tsuzuri.exe" toolchain info',
    '```',
    '',
  );

  return sections.join('\n');
}

export async function inspectLocalDistAssets(inputVersion, distDir) {
  const { compilerVersion } = parseCompilerVersion(normalizeCompilerVersion(inputVersion));
  const resolvedDir = path.resolve(distDir);
  const expectedNames = expectedReleaseAssetNames(compilerVersion);
  const presentNames = (await readdir(resolvedDir)).sort();
  assert.deepEqual(
    presentNames,
    [...expectedNames].sort(),
    `Local release directory must contain exact 11 release assets, found: ${presentNames.join(', ')}`,
  );

  const sumsLines = [];
  for (const host of hosts) {
    const filename = archiveFilename(compilerVersion, host);
    const sha256 = await verifySidecarSha256(path.join(resolvedDir, filename), filename);
    sumsLines.push(`${sha256}  ${filename}\n`);
  }
  const actualSums = await readFile(path.join(resolvedDir, 'SHA256SUMS'), 'utf8');
  assert.equal(actualSums, sumsLines.join(''), 'Local SHA256SUMS does not match archive sidecars');

  const assetEntries = await Promise.all(
    expectedNames.map(async name => {
      const fullPath = path.join(resolvedDir, name);
      const info = await stat(fullPath);
      return [name, { name, size: info.size, sha256: await digest(fullPath) }];
    }),
  );
  return new Map(assetEntries);
}

export function verifyGitHubRelease(inputVersion, releaseMetadata, expectedAssetsByName) {
  const { compilerVersion, tag } = parseCompilerVersion(normalizeCompilerVersion(inputVersion));
  assert.ok(releaseMetadata && typeof releaseMetadata === 'object', 'Missing GitHub Release metadata');
  assert.equal(releaseMetadata.tagName, tag, `GitHub Release tagName mismatch: expected ${tag}, got ${releaseMetadata.tagName}`);
  assert.equal(
    releaseMetadata.isDraft,
    false,
    `GitHub Release ${tag} is still a draft; verify all 11 assets and publish before reporting completion`,
  );
  assert.equal(
    releaseMetadata.isPrerelease,
    false,
    `GitHub Release ${tag} is marked as prerelease; stable compiler releases must not be prereleases`,
  );
  assert.ok(Array.isArray(releaseMetadata.assets), `Missing assets array on GitHub Release ${tag}`);

  const expectedNames = expectedReleaseAssetNames(compilerVersion);
  const actualNames = releaseMetadata.assets.map(asset => asset?.name);
  assert.equal(new Set(actualNames).size, actualNames.length, `Duplicate asset names on GitHub Release ${tag}`);
  assert.deepEqual(
    [...actualNames].sort(),
    [...expectedNames].sort(),
    `GitHub Release ${tag} asset set mismatch (expected 11 assets: 5 archives, 5 .sha256 files, and SHA256SUMS)`,
  );

  for (const asset of releaseMetadata.assets) {
    assert.ok(Number.isInteger(asset.size) && asset.size > 0, `Uploaded asset has empty or invalid size: ${asset.name}`);
    if (asset.state !== undefined) {
      assert.equal(asset.state.toLowerCase(), 'uploaded', `GitHub Release asset '${asset.name}' is not in uploaded state: ${asset.state}`);
    }
    if (expectedAssetsByName) {
      const expected = expectedAssetsByName.get(asset.name);
      assert.ok(expected, `Unexpected asset on GitHub Release: ${asset.name}`);
      assert.equal(asset.size, expected.size, `Uploaded asset size mismatch for ${asset.name}`);
      if (typeof asset.digest === 'string' && asset.digest.length > 0) {
        const remoteSha256 = normalizeSha256Digest(asset.digest, `GitHub Release asset digest for ${asset.name}`);
        assert.equal(remoteSha256, expected.sha256, `Uploaded asset SHA-256 digest mismatch for ${asset.name}`);
      }
    }
  }

  return {
    compilerVersion,
    tag,
    name: releaseMetadata.name ?? null,
    targetCommitish: releaseMetadata.targetCommitish ?? null,
    url: releaseMetadata.url ?? null,
    assetCount: releaseMetadata.assets.length,
    verifiedWithLocalDigests: Boolean(expectedAssetsByName),
    published: true,
  };
}

export async function checkSkillMirrors(root = repository) {
  const mirrorFiles = ['SKILL.md', 'scripts/verify-compiler-release.mjs', 'scripts/verify-compiler-release.test.mjs'];
  const canonicalRoot = path.join(root, '.claude/skills/compiler-release');
  const canonicalContents = await Promise.all(
    mirrorFiles.map(async rel => [rel, await readFile(path.join(canonicalRoot, rel))]),
  );
  const errors = [];
  for (const mirrorDir of ['.agents/skills/compiler-release', '.github/skills/compiler-release']) {
    for (const [rel, canonicalBytes] of canonicalContents) {
      const targetPath = path.join(root, mirrorDir, rel);
      let mirrorBytes;
      try {
        mirrorBytes = await readFile(targetPath);
      } catch (error) {
        if (error?.code === 'ENOENT') {
          errors.push(`Skill mirror missing ${mirrorDir}/${rel}`);
          continue;
        }
        throw error;
      }
      if (!canonicalBytes.equals(mirrorBytes)) {
        errors.push(`Skill mirror drifted: ${mirrorDir}/${rel} differs from .claude/skills/compiler-release/${rel}`);
      }
    }
  }
  assert.equal(
    errors.length,
    0,
    `compiler-release skill mirror check failed (${errors.length} issue(s)):\n- ${errors.join('\n- ')}`,
  );
  return { ok: true, mirrors: ['.claude/skills/compiler-release', '.agents/skills/compiler-release', '.github/skills/compiler-release'], files: mirrorFiles };
}

function collectGitCommitSummaries(root, prevTag, commitSha) {
  const range = `${prevTag}..${commitSha}`;
  const out = execFileSync('git', ['--no-pager', 'log', '--no-merges', '--max-count=30', '--format=- %s (%h)', range], {
    cwd: root,
    encoding: 'utf8',
    timeout: 30000,
  });
  return out.split(/\r?\n/).map(line => line.trim()).filter(Boolean);
}

const USAGE = [
  'Usage: verify-compiler-release.mjs',
  '  next-version [--date YYYY-MM-DD] [--repo OWNER/REPO] [--no-github]',
  '  set-version COMPILER_VERSION',
  '  check-version [COMPILER_VERSION]',
  '  sync-pages [COMPILER_VERSION]',
  '  check-pages [COMPILER_VERSION]',
  '  artifact-zip ZIP_FILE EXPECTED_DIGEST [EXPECTED_ARCHIVE_NAME]',
  '  archive [--execute-host] COMPILER_VERSION HOST ARCHIVE_FILE',
  '  bundle-dir [--write-sha256sums] [--execute-host] COMPILER_VERSION DIST_DIR',
  '  notes COMPILER_VERSION --dist DIST_DIR --commit SHA [--prev-tag TAG] [--summary-file FILE] [--out FILE]',
  '  github-release COMPILER_VERSION [--dist DIST_DIR] [--repo OWNER/REPO]',
  '  check-mirrors',
].join('\n');

async function runCli(argv) {
  const [command, ...rest] = argv;
  if (command === 'next-version') {
    let dateArg;
    let repoSlug;
    let includeGitHub = true;
    for (let i = 0; i < rest.length; i += 1) {
      if (rest[i] === '--date' && i + 1 < rest.length) dateArg = rest[++i];
      else if (rest[i] === '--repo' && i + 1 < rest.length) repoSlug = rest[++i];
      else if (rest[i] === '--no-github') includeGitHub = false;
      else throw new Error(USAGE);
    }
    const released = await collectReleasedCompilerVersions(repository, { repoSlug, includeGitHub });
    return resolveNextCompilerVersion(released, dateArg ?? new Date());
  }
  if (command === 'set-version' && rest.length === 1) {
    return setCompilerReleaseVersion(rest[0]);
  }
  if (command === 'check-version' && rest.length <= 1) {
    return checkCompilerReleaseVersion(rest[0]);
  }
  if (command === 'sync-pages' && rest.length <= 1) {
    return syncPages(rest[0]);
  }
  if (command === 'check-pages' && rest.length <= 1) {
    return checkPages(rest[0]);
  }
  if (command === 'artifact-zip' && (rest.length === 2 || rest.length === 3)) {
    return verifyArtifactZip(rest[0], rest[1], rest[2]);
  }
  if (command === 'archive') {
    let executeHostBinary = false;
    const positional = [];
    for (const arg of rest) {
      if (arg === '--execute-host') executeHostBinary = true;
      else positional.push(arg);
    }
    if (positional.length !== 3) throw new Error(USAGE);
    return verifyCliArchive(positional[0], positional[1], positional[2], { executeHostBinary });
  }
  if (command === 'bundle-dir') {
    let writeSha256Sums = false;
    let executeHostBinary = false;
    const positional = [];
    for (const arg of rest) {
      if (arg === '--write-sha256sums') writeSha256Sums = true;
      else if (arg === '--execute-host') executeHostBinary = true;
      else positional.push(arg);
    }
    if (positional.length !== 2) throw new Error(USAGE);
    return verifyReleaseBundleDir(positional[0], positional[1], { writeSha256Sums, executeHostBinary });
  }
  if (command === 'notes') {
    const [versionArg, ...flags] = rest;
    if (!versionArg) throw new Error(USAGE);
    let distDir;
    let commitSha;
    let prevTag;
    let summaryFile;
    let outFile;
    for (let i = 0; i < flags.length; i += 1) {
      if (flags[i] === '--dist' && i + 1 < flags.length) distDir = flags[++i];
      else if (flags[i] === '--commit' && i + 1 < flags.length) commitSha = flags[++i];
      else if (flags[i] === '--prev-tag' && i + 1 < flags.length) prevTag = flags[++i];
      else if (flags[i] === '--summary-file' && i + 1 < flags.length) summaryFile = flags[++i];
      else if (flags[i] === '--out' && i + 1 < flags.length) outFile = flags[++i];
      else throw new Error(USAGE);
    }
    if (!distDir || !commitSha) throw new Error(USAGE);
    const verified = await verifyReleaseBundleDir(versionArg, distDir);
    let summaryLines = [];
    if (summaryFile) {
      summaryLines = (await readFile(summaryFile, 'utf8')).split(/\r?\n/);
    } else if (prevTag) {
      summaryLines = collectGitCommitSummaries(repository, prevTag, commitSha);
    }
    const markdown = renderReleaseNotes({
      compilerVersion: verified.compilerVersion,
      commitSha,
      archives: verified.archives,
      summaryLines,
    });
    if (outFile) {
      await mkdir(path.dirname(path.resolve(outFile)), { recursive: true });
      await writeFile(outFile, markdown, 'utf8');
    }
    return {
      compilerVersion: verified.compilerVersion,
      tag: verified.tag,
      commitSha: commitSha.trim().toLowerCase(),
      notesFile: outFile ? path.resolve(outFile) : null,
      markdown,
    };
  }
  if (command === 'github-release') {
    const [versionArg, ...flags] = rest;
    if (!versionArg) throw new Error(USAGE);
    let distDir;
    let repoSlug;
    for (let i = 0; i < flags.length; i += 1) {
      if (flags[i] === '--dist' && i + 1 < flags.length) distDir = flags[++i];
      else if (flags[i] === '--repo' && i + 1 < flags.length) repoSlug = flags[++i];
      else throw new Error(USAGE);
    }
    const { compilerVersion, tag } = parseCompilerVersion(normalizeCompilerVersion(versionArg));
    const expectedAssets = distDir ? await inspectLocalDistAssets(compilerVersion, distDir) : undefined;
    const ghArgs = [
      'release',
      'view',
      tag,
      '--json',
      'tagName,name,isDraft,isPrerelease,targetCommitish,url,assets',
    ];
    if (repoSlug) ghArgs.push('--repo', repoSlug);
    const rawJson = execFileSync('gh', ghArgs, {
      cwd: repository,
      encoding: 'utf8',
      timeout: 60000,
      maxBuffer: 8 * 1024 * 1024,
    });
    return verifyGitHubRelease(compilerVersion, JSON.parse(rawJson), expectedAssets);
  }
  if (command === 'check-mirrors' && rest.length === 0) {
    return checkSkillMirrors();
  }
  throw new Error(USAGE);
}

if (process.argv[1] && path.resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  try {
    const result = await runCli(process.argv.slice(2));
    console.log(JSON.stringify(result, null, 2));
  } catch (error) {
    console.error(error instanceof Error ? error.message : String(error));
    process.exitCode = 1;
  }
}
