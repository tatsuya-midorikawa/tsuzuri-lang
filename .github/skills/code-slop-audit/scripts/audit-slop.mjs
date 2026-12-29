// Read-only AI Slop detector for the code-slop-audit skill.
// Scans Rust (`src/`, `crates/`), Tsuzuri (`std/`), TypeScript (`vsc/src/`), JavaScript (`scripts/`, `benchmarks/`),
// and agent customization mirrors (`.agents/`, `.github/`, `.claude/`) for deterministic AI Slop violations
// and structural refactoring watches.
//
// Usage:
//   node .claude/skills/code-slop-audit/scripts/audit-slop.mjs [--root DIR] [--diff [BASE]] [--json] [--strict]

import { execFileSync } from 'node:child_process';
import { existsSync, readdirSync, readFileSync } from 'node:fs';
import * as path from 'node:path';
import { fileURLToPath, pathToFileURL } from 'node:url';

const defaultRoot = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '../../../..');

export const THRESHOLDS = Object.freeze({
  cloneWindowLines: 28,
});

const SOURCE_SCAN_DIRS = [
  { dir: 'src', exts: ['.rs'] },
  { dir: 'crates', exts: ['.rs'] },
  { dir: 'std', exts: ['.tz', '.part'] },
  { dir: 'scripts', exts: ['.mjs'] },
  { dir: 'benchmarks', exts: ['.mjs'] },
  { dir: 'vsc/src', exts: ['.ts'] },
  { dir: '.agents', exts: ['.md', '.mjs'] },
  { dir: '.github/instructions', exts: ['.md'] },
  { dir: '.github/skills', exts: ['.md', '.mjs'] },
  { dir: '.claude', exts: ['.md', '.mjs'] },
];

const CHEERLEADER_COMMENT_RE =
  /^\s*\/\/(?![!/])\s*(?:Zero-edit exact match!|Here(?:'s| is) the (?:updated|fixed|new)\b|Let's now\b|Fixed the bug!|Voila!)/i;

const NOOP_TZ_ROUNDTRIP_PATTERNS = [
  { label: 'Vec.to_array (Vec.of_array ...)', re: /\bVec\.to_array\s*\(\s*Vec\.of_array\b/ },
  { label: 'Vec.of_array ... |> Vec.to_array', re: /\bVec\.of_array\b[^|\n]*\|>\s*Vec\.to_array\b/ },
  { label: 'Array.to_list (Array.of_list ...)', re: /\bArray\.to_list\s*\(\s*Array\.of_list\b/ },
  { label: 'Maybe.get ... |> Maybe.Some', re: /\bMaybe\.get\b[^|\n]*\|>\s*Maybe\.Some\b/ },
  { label: 'Maybe.Some (Maybe.get ...)', re: /\bMaybe\.Some\s*\(\s*Maybe\.get\b/ },
];

const ZERO_ARG_SPACE_UNIT_RE =
  /\b(?:Vec|SmallVec|SmallBytes|Map|Set|HashMap|HashSet)\.empty\s+\(\)|\bDefault\.default\s+\(\)/;

function rel(root, absPath) {
  return path.relative(root, absPath).replace(/\\/g, '/');
}

function walkFiles(directory, exts, results = []) {
  if (!existsSync(directory)) return results;
  for (const entry of readdirSync(directory, { withFileTypes: true })) {
    if (entry.name === 'node_modules' || entry.name === 'target' || entry.name === 'out' || entry.name === '.git') {
      continue;
    }
    const full = path.join(directory, entry.name);
    if (entry.isDirectory()) {
      walkFiles(full, exts, results);
    } else if (entry.isFile() && exts.some(ext => entry.name.endsWith(ext))) {
      results.push(full);
    }
  }
  return results;
}

function collectChangedFiles(root, base) {
  const git = (...args) =>
    execFileSync('git', args, {
      cwd: root,
      encoding: 'utf8',
      maxBuffer: 64 * 1024 * 1024,
      stdio: ['ignore', 'pipe', 'pipe'],
    });
  const names = new Set(git('ls-files', '--others', '--exclude-standard', '-z').split('\0').filter(Boolean));
  for (const range of [[`${base}...HEAD`], ['HEAD']]) {
    for (const name of git('diff', '--name-only', '--no-renames', '-z', ...range).split('\0')) {
      if (name) names.add(name);
    }
  }
  return new Set([...names].filter(file => existsSync(path.join(root, file))));
}

function listRelativeFiles(dir, baseDir = dir, out = []) {
  if (!existsSync(dir)) return out;
  for (const entry of readdirSync(dir, { withFileTypes: true })) {
    if (entry.name.startsWith('.')) continue;
    const full = path.join(dir, entry.name);
    if (entry.isDirectory()) {
      listRelativeFiles(full, baseDir, out);
    } else if (entry.isFile()) {
      out.push(path.relative(baseDir, full).replace(/\\/g, '/'));
    }
  }
  return out.sort();
}

function checkCustomizationMirrors(root, violations) {
  const agentsInstrDir = path.join(root, '.agents/instructions');
  const githubInstrDir = path.join(root, '.github/instructions');
  if (existsSync(agentsInstrDir) || existsSync(githubInstrDir)) {
    const aFiles = listRelativeFiles(agentsInstrDir);
    const gFiles = listRelativeFiles(githubInstrDir);
    const allInstr = new Set([...aFiles, ...gFiles]);
    for (const file of [...allInstr].sort()) {
      const aPath = path.join(agentsInstrDir, file);
      const gPath = path.join(githubInstrDir, file);
      if (!existsSync(aPath) || !existsSync(gPath)) {
        violations.push({
          id: 'customization_mirror_drift',
          file: existsSync(aPath) ? `.github/instructions/${file}` : `.agents/instructions/${file}`,
          line: 1,
          detail: `instruction file '${file}' must exist in both .agents/instructions/ and .github/instructions/`,
        });
      } else if (!readFileSync(aPath).equals(readFileSync(gPath))) {
        violations.push({
          id: 'customization_mirror_drift',
          file: `.agents/instructions/${file}`,
          line: 1,
          detail: `.agents/instructions/${file} and .github/instructions/${file} differ`,
        });
      }
    }
  }

  const agentsCopilot = path.join(root, '.agents/copilot-instructions.md');
  const githubCopilot = path.join(root, '.github/copilot-instructions.md');
  if (existsSync(agentsCopilot) && existsSync(githubCopilot)) {
    if (!readFileSync(agentsCopilot).equals(readFileSync(githubCopilot))) {
      violations.push({
        id: 'customization_mirror_drift',
        file: '.agents/copilot-instructions.md',
        line: 1,
        detail: '.agents/copilot-instructions.md and .github/copilot-instructions.md differ',
      });
    }
  }

  const skillRoots = ['.claude/skills', '.agents/skills', '.github/skills'];
  const existingSkillRoots = skillRoots.filter(dir => existsSync(path.join(root, dir)));
  if (existingSkillRoots.length >= 2) {
    const skillNames = new Set();
    for (const dir of existingSkillRoots) {
      for (const entry of readdirSync(path.join(root, dir), { withFileTypes: true })) {
        if (entry.isDirectory() && !entry.name.startsWith('.')) skillNames.add(entry.name);
      }
    }
    for (const skill of [...skillNames].sort()) {
      const canonicalDir = path.join(root, '.claude/skills', skill);
      if (!existsSync(canonicalDir)) {
        violations.push({
          id: 'customization_mirror_drift',
          file: `.claude/skills/${skill}`,
          line: 1,
          detail: `skill '${skill}' is missing from .claude/skills/`,
        });
        continue;
      }
      const canonicalFiles = listRelativeFiles(canonicalDir);
      for (const targetRoot of ['.agents/skills', '.github/skills']) {
        if (!existsSync(path.join(root, targetRoot))) continue;
        const mirrorDir = path.join(root, targetRoot, skill);
        if (!existsSync(mirrorDir)) {
          violations.push({
            id: 'customization_mirror_drift',
            file: `${targetRoot}/${skill}`,
            line: 1,
            detail: `skill '${skill}' is missing from ${targetRoot}/`,
          });
          continue;
        }
        const mirrorFiles = listRelativeFiles(mirrorDir);
        const union = new Set([...canonicalFiles, ...mirrorFiles]);
        for (const subFile of [...union].sort()) {
          const cFile = path.join(canonicalDir, subFile);
          const mFile = path.join(mirrorDir, subFile);
          if (!existsSync(cFile) || !existsSync(mFile)) {
            violations.push({
              id: 'customization_mirror_drift',
              file: `${targetRoot}/${skill}/${subFile}`,
              line: 1,
              detail: `skill file '${skill}/${subFile}' is not mirrored across .claude/, .agents/, and .github/`,
            });
          } else if (!readFileSync(cFile).equals(readFileSync(mFile))) {
            violations.push({
              id: 'customization_mirror_drift',
              file: `${targetRoot}/${skill}/${subFile}`,
              line: 1,
              detail: `${targetRoot}/${skill}/${subFile} differs from .claude/skills/${skill}/${subFile}`,
            });
          }
        }
      }
    }
  }
}

function checkGenDocsSyntaxSync(root, filterSet, violations) {
  const relPath = 'scripts/gen-docs.mjs';
  if (filterSet && !filterSet.has(relPath)) return;
  const fullPath = path.join(root, relPath);
  if (!existsSync(fullPath)) return;
  const text = readFileSync(fullPath, 'utf8');
  const fnMatch = /function\s+parseStdPage\b[\s\S]*?(?:\n\}|\}\s*$)/m.exec(text);
  if (!fnMatch) return;
  const body = fnMatch[0];
  const supportsIoDef = /\bio\b/.test(body);
  const supportsLeadingAttr = /@\[a-z_|startsWith\('@'\)/.test(body);
  if (!supportsIoDef || !supportsLeadingAttr) {
    violations.push({
      id: 'std_doc_syntax_drift',
      file: relPath,
      line: 1,
      detail: 'parseStdPage in scripts/gen-docs.mjs must recognize `io def` and leading `@attribute` lines',
    });
  }
}

function findNonTestLimit(lines, isRust) {
  if (!isRust) return lines.length;
  for (let i = 0; i < lines.length; i++) {
    if (lines[i].trim() === '#[cfg(test)]') {
      const next = (lines[i + 1] ?? '').trim();
      if (next.startsWith('mod ')) return i;
    }
  }
  return lines.length;
}

function detectIntraFileClones(relPath, lines, limit, windowSize, watches) {
  const norm = [];
  for (let i = 0; i < limit; i++) {
    const trimmed = lines[i].trim();
    if (
      !trimmed ||
      trimmed === '}' ||
      trimmed === '};' ||
      trimmed === '),' ||
      trimmed === ')' ||
      trimmed.startsWith('//')
    ) {
      continue;
    }
    norm.push({ line: i + 1, text: trimmed });
  }
  if (norm.length < windowSize * 2) return;
  const firstSeen = new Map();
  let lastReportedIdx = -windowSize;
  for (let i = 0; i + windowSize <= norm.length; i++) {
    const block = norm
      .slice(i, i + windowSize)
      .map(item => item.text)
      .join('\n');
    const prevLine = firstSeen.get(block);
    if (prevLine !== undefined) {
      if (i - lastReportedIdx >= windowSize) {
        watches.push({
          id: 'intra_file_exact_clone',
          file: relPath,
          line: norm[i].line,
          detail: `${windowSize}+ non-trivial lines duplicate lines starting at ${relPath}:${prevLine}`,
        });
        lastReportedIdx = i;
      }
    } else {
      firstSeen.set(block, norm[i].line);
    }
  }
}

function scanRustFile(relPath, lines, limit, violations) {
  const isBindingsTarget = relPath.startsWith('src/bindings_') || relPath === 'src/c_header.rs';
  for (let i = 0; i < limit; i++) {
    const raw = lines[i];
    const code = raw.replace(/\/\/.*$/, '');
    if (/\.name\(\)\.(?:starts_with|ends_with|split)\(/.test(code) && /\bbuiltin\b/i.test(code)) {
      violations.push({
        id: 'stringly_builtin_dispatch',
        file: relPath,
        line: i + 1,
        detail: `string prefix/split dispatch on Builtin ('${raw.trim()}'): use exhaustive Builtin methods or match`,
      });
    }
    if (!isBindingsTarget && /"u8char"/.test(code)) {
      violations.push({
        id: 'hallucinated_tz_type_name',
        file: relPath,
        line: i + 1,
        detail: `non-existent Tsuzuri scalar type literal in '${raw.trim()}': query crate::numeric::primitive instead`,
      });
    }
    const containsMatch = /\b([A-Za-z_][A-Za-z0-9_.]*)\.contains_key\(([^)]+)\)/.exec(code);
    if (containsMatch) {
      const [, mapExpr, keyExpr] = containsMatch;
      const lookahead = lines
        .slice(i + 1, Math.min(limit, i + 4))
        .map(line => line.replace(/\/\/.*$/, ''))
        .join('\n');
      if (lookahead.includes(`${mapExpr}[${keyExpr}]`) || lookahead.includes(`${mapExpr}.get(${keyExpr})`)) {
        violations.push({
          id: 'double_map_lookup',
          file: relPath,
          line: i + 1,
          detail: `contains_key(${keyExpr}) followed by second lookup on '${mapExpr}': use a single get() or entry()`,
        });
      }
    }
  }
}

function scanTsuzuriFile(relPath, lines, violations, watches) {
  for (const { label, re } of NOOP_TZ_ROUNDTRIP_PATTERNS) {
    for (let i = 0; i < lines.length; i++) {
      const code = lines[i].replace(/\/\/.*$/, '');
      if (re.test(code)) {
        violations.push({
          id: 'tz_noop_roundtrip',
          file: relPath,
          line: i + 1,
          detail: `no-op conversion round-trip '${label}'`,
        });
      }
    }
  }
  for (let i = 0; i < lines.length; i++) {
    const code = lines[i].replace(/\/\/.*$/, '');
    const m = ZERO_ARG_SPACE_UNIT_RE.exec(code);
    if (m) {
      violations.push({
        id: 'tz_zero_arg_space_unit',
        file: relPath,
        line: i + 1,
        detail: `F#-style space before '()' on 0-argument definition '${m[0]}' causes E1006; remove the space`,
      });
    }
    const trimmed = lines[i].trimStart();
    if (trimmed.startsWith('///') && /\b(?:G[A-Z]?\d{2}|P[BRMXS-Z]\d{2}|D-\d{2}|Copilot review)\b/.test(trimmed)) {
      watches.push({
        id: 'std_hover_internal_citation',
        file: relPath,
        line: i + 1,
        detail: `public std '///' hover doc cites internal ticket/decision ID: '${trimmed}'`,
      });
    }
  }
}

function scanJsTsFile(relPath, lines, violations, watches) {
  const isTsNonTest = relPath.startsWith('vsc/src/') && relPath.endsWith('.ts') && !relPath.endsWith('.test.ts');
  const isBenchmarkNonMetrics =
    relPath.startsWith('benchmarks/') && relPath.endsWith('.mjs') && relPath !== 'benchmarks/metrics.mjs';
  const isAuditScript = relPath.includes('/skills/code-slop-audit/');

  let recentLoopLine = -100;
  for (let i = 0; i < lines.length; i++) {
    const raw = lines[i];
    const trimmed = raw.trimStart();
    if (trimmed.startsWith('//')) continue;
    const code = raw.replace(/\/\/.*$/, '');
    if (isTsNonTest && /\bas\s+unknown\s+as\b/.test(code)) {
      violations.push({
        id: 'ts_unsafe_double_cast',
        file: relPath,
        line: i + 1,
        detail: `unsafe 'as unknown as' cast in '${raw.trim()}': validate fields with an explicit type guard`,
      });
    }
    if (isBenchmarkNonMetrics && /\bfunction\s+median\s*\(/.test(code)) {
      violations.push({
        id: 'duplicate_benchmark_median',
        file: relPath,
        line: i + 1,
        detail: `duplicate local 'function median': import median from benchmarks/metrics.mjs`,
      });
    }
    if (/\b(?:for|while)\s*\(/.test(code)) {
      recentLoopLine = i;
    } else if (!isAuditScript && i - recentLoopLine <= 6 && /\b(?:new\s+RegExp|readFileSync)\s*\(/.test(code)) {
      watches.push({
        id: 'loop_regexp_or_readfile',
        file: relPath,
        line: i + 1,
        detail: `hot-loop RegExp compilation or synchronous disk read near loop at line ${recentLoopLine + 1}`,
      });
    }
  }
}

export function auditSlop(root = defaultRoot, options = {}) {
  const violations = [];
  const watches = [];
  const diffBase = options.diffBase ?? null;
  const filterSet = diffBase ? collectChangedFiles(root, diffBase) : null;
  const hasAssembledTensorParts = existsSync(path.join(root, 'std/tensor')) &&
    readdirSync(path.join(root, 'std/tensor')).some(name => name.endsWith('.part'));

  checkCustomizationMirrors(root, violations);
  checkGenDocsSyntaxSync(root, filterSet, violations);

  const scannedFiles = [];
  for (const { dir, exts } of SOURCE_SCAN_DIRS) {
    for (const absPath of walkFiles(path.join(root, dir), exts)) {
      const relPath = rel(root, absPath);
      if (filterSet && !filterSet.has(relPath)) continue;
      scannedFiles.push(relPath);
      const rawText = readFileSync(absPath, 'utf8');
      if (rawText.includes('\r\n')) {
        violations.push({
          id: 'crlf_line_endings',
          file: relPath,
          line: rawText.slice(0, rawText.indexOf('\r\n')).split('\n').length,
          detail: 'CRLF (\\r\\n) line endings detected; normalize to LF (\\n)',
        });
      }
      if (relPath === 'std/Tensor.tz' && hasAssembledTensorParts) continue;

      const text = rawText.replace(/\r\n/g, '\n');
      const lines = text.split('\n');
      const isAuditSelf = relPath.includes('/skills/code-slop-audit/');
      if (!isAuditSelf) {
        for (let i = 0; i < lines.length; i++) {
          if (CHEERLEADER_COMMENT_RE.test(lines[i])) {
            violations.push({
              id: 'cheerleader_comment',
              file: relPath,
              line: i + 1,
              detail: `conversational/cheerleader comment '${lines[i].trim()}'`,
            });
          }
        }
      }

      const isRust = relPath.endsWith('.rs');
      const isTz = relPath.endsWith('.tz') || relPath.endsWith('.part');
      const isJsTs = relPath.endsWith('.mjs') || relPath.endsWith('.ts');
      const isTestFile = relPath.endsWith('.test.ts') || relPath.endsWith('.test.mjs');
      const nonTestLimit = findNonTestLimit(lines, isRust);

      if (isRust) {
        scanRustFile(relPath, lines, nonTestLimit, violations);
      } else if (isTz) {
        scanTsuzuriFile(relPath, lines, violations, watches);
      } else if (isJsTs) {
        scanJsTsFile(relPath, lines, violations, watches);
      }

      if ((isRust || isTz || isJsTs) && !isTestFile && !isAuditSelf) {
        detectIntraFileClones(
          relPath,
          lines,
          nonTestLimit,
          options.cloneWindowLines ?? THRESHOLDS.cloneWindowLines,
          watches,
        );
      }
    }
  }

  scannedFiles.sort();
  const sortItems = list =>
    list.sort((a, b) => a.id.localeCompare(b.id) || a.file.localeCompare(b.file) || a.line - b.line);
  sortItems(violations);
  sortItems(watches);

  return {
    scope: diffBase ? `diff:${diffBase}` : 'repository',
    scannedFileCount: scannedFiles.length,
    violations,
    watches,
  };
}

export function renderMarkdownReport(report) {
  const lines = [
    '# AI Slop Audit Report',
    '',
    `- Scope: \`${report.scope}\``,
    `- Scanned files: ${report.scannedFileCount}`,
    `- Violations: ${report.violations.length}`,
  ];
  for (const v of report.violations) {
    lines.push(`  - [VIOLATION] \`${v.id}\` at \`${v.file}:${v.line}\` — ${v.detail}`);
  }
  lines.push(`- Advisory watches: ${report.watches.length}`);
  for (const w of report.watches) {
    lines.push(`  - [WATCH] \`${w.id}\` at \`${w.file}:${w.line}\` — ${w.detail}`);
  }
  return lines.join('\n') + '\n';
}

export function parseArgs(argv) {
  const options = { root: defaultRoot, diffBase: null, json: false, strict: false };
  for (let i = 0; i < argv.length; i++) {
    const arg = argv[i];
    if (arg === '--json') {
      options.json = true;
    } else if (arg === '--strict') {
      options.strict = true;
    } else if (arg === '--diff') {
      const next = argv[i + 1];
      if (next && !next.startsWith('--')) {
        options.diffBase = next;
        i++;
      } else {
        options.diffBase = 'origin/main';
      }
    } else if (arg === '--root') {
      const value = argv[++i];
      if (!value) throw new Error('--root requires a directory path');
      options.root = path.resolve(value);
    } else {
      throw new Error('Usage: audit-slop.mjs [--root DIR] [--diff [BASE]] [--json] [--strict]');
    }
  }
  return options;
}

if (process.argv[1] && import.meta.url === pathToFileURL(path.resolve(process.argv[1])).href) {
  try {
    const opts = parseArgs(process.argv.slice(2));
    const report = auditSlop(opts.root, opts);
    if (opts.json) {
      process.stdout.write(JSON.stringify(report, null, 2) + '\n');
    } else {
      process.stdout.write(renderMarkdownReport(report));
    }
    if (opts.strict && report.violations.length > 0) {
      process.exit(1);
    }
  } catch (error) {
    console.error(error instanceof Error ? error.message : String(error));
    process.exit(1);
  }
}
