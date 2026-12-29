import assert from 'node:assert/strict';
import { execFileSync, spawnSync } from 'node:child_process';
import { mkdirSync, mkdtempSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import * as path from 'node:path';
import { test } from 'node:test';
import { fileURLToPath } from 'node:url';
import { auditSlop, parseArgs, renderMarkdownReport } from './audit-slop.mjs';

const repository = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '../../../..');
const scriptPath = fileURLToPath(new URL('./audit-slop.mjs', import.meta.url));

function makeHealthyFixture() {
  const root = mkdtempSync(path.join(tmpdir(), 'tz-slop-audit-'));
  for (const dir of [
    'src',
    'std',
    'scripts',
    'benchmarks',
    'vsc/src',
    '.agents/instructions',
    '.github/instructions',
    '.claude/skills/sample/scripts',
    '.agents/skills/sample/scripts',
    '.github/skills/sample/scripts',
  ]) {
    mkdirSync(path.join(root, dir), { recursive: true });
  }

  const instr = '---\nname: no-ai-slop\napplyTo: "**"\n---\n# No AI Slop\n';
  writeFileSync(path.join(root, '.agents/instructions/no-ai-slop.instructions.md'), instr);
  writeFileSync(path.join(root, '.github/instructions/no-ai-slop.instructions.md'), instr);

  const skillDoc = '---\nname: sample\ndescription: "Sample skill."\n---\n# Sample\n';
  for (const prefix of ['.claude', '.agents', '.github']) {
    writeFileSync(path.join(root, `${prefix}/skills/sample/SKILL.md`), skillDoc);
    writeFileSync(path.join(root, `${prefix}/skills/sample/scripts/run.mjs`), 'export const ok = true;\n');
  }

  writeFileSync(
    path.join(root, 'src/lib.rs'),
    'pub fn lookup(map: &std::collections::HashMap<u32, u32>, k: &u32) -> Option<u32> {\n    map.get(k).copied()\n}\n',
  );
  writeFileSync(path.join(root, 'std/Sample.tz'), '/// Converts items.\ndef id :: [i64] -> [i64] = \\items -> items\n');
  writeFileSync(
    path.join(root, 'scripts/gen-docs.mjs'),
    "function parseStdPage(lines, j) {\n  if (lines[j].startsWith('@')) return true;\n  return /^(?:(?:pure|io)\\s+)?def\\s+/.test(lines[j]);\n}\n",
  );
  writeFileSync(path.join(root, 'benchmarks/metrics.mjs'), 'export function median(xs) { return xs[0] ?? 0; }\n');
  writeFileSync(path.join(root, 'benchmarks/run.mjs'), "import { median } from './metrics.mjs';\nexport const m = median([1]);\n");
  writeFileSync(
    path.join(root, 'vsc/src/guard.ts'),
    'export function isItem(v: unknown): v is { id: string } {\n  return typeof v === "object" && v !== null && typeof (v as { id?: unknown }).id === "string";\n}\n',
  );
  return root;
}

test('healthy repository fixture passes with zero violations and zero watches', () => {
  const root = makeHealthyFixture();
  try {
    const report = auditSlop(root);
    assert.deepEqual(report.violations, []);
    assert.deepEqual(report.watches, []);
    assert.match(renderMarkdownReport(report), /Violations: 0/);
  } finally {
    rmSync(root, { recursive: true, force: true });
  }
});

test('all ten deterministic AI Slop violation classes and structural watches are detected', () => {
  const root = makeHealthyFixture();
  try {
    // 1. customization_mirror_drift
    writeFileSync(path.join(root, '.github/instructions/no-ai-slop.instructions.md'), '# Drifted\n');

    // 2. stringly_builtin_dispatch, 3. hallucinated_tz_type_name, 4. double_map_lookup, 5. cheerleader_comment, + exact clone watch
    const repeatedBlock = Array.from({ length: 10 }, (_, idx) => `    let v${idx} = x + ${idx};`).join('\n');
    writeFileSync(
      path.join(root, 'src/sloppy.rs'),
      [
        '// Zero-edit exact match!',
        'pub fn bad(builtin: Builtin, ty_name: &str, map: &std::collections::BTreeMap<u32, u32>, k: &u32) -> u32 {',
        '    if builtin.name().starts_with("Vec.") || ty_name == "u8char" {',
        '        return 0;',
        '    }',
        '    if map.contains_key(k) {',
        '        return map[k];',
        '    }',
        '    let x = 1u32;',
        repeatedBlock,
        repeatedBlock,
        '    v0',
        '}',
        '',
      ].join('\n'),
    );

    // 6. tz_noop_roundtrip + 7. tz_zero_arg_space_unit + 8. crlf_line_endings + hover internal citation watch
    writeFileSync(
      path.join(root, 'std/Sloppy.tz'),
      '/// Internal leak (PR99, D-70).\r\ndef f :: [i64] -> [i64] = \\xs ->\r\n    let _v: Vec<i64> = Vec.empty ()\r\n    Vec.to_array (Vec.of_array xs)\r\n',
    );

    // 8. std_doc_syntax_drift
    writeFileSync(
      path.join(root, 'scripts/gen-docs.mjs'),
      'function parseStdPage(line) { return /^(?:pure\\s+)?def\\s+/.test(line); }\n',
    );

    // 9. duplicate_benchmark_median + loop_regexp_or_readfile watch
    writeFileSync(
      path.join(root, 'benchmarks/run.mjs'),
      'function median(xs) { return xs[0]; }\nfor (const s of ["a"]) {\n  const re = new RegExp(s);\n  void re;\n}\n',
    );

    // 10. ts_unsafe_double_cast
    writeFileSync(
      path.join(root, 'vsc/src/sloppy.ts'),
      'export const parse = (raw: unknown): { id: string } => raw as unknown as { id: string };\n',
    );

    const report = auditSlop(root, { cloneWindowLines: 10 });
    const violationIds = [...new Set(report.violations.map(v => v.id))].sort();
    const watchIds = [...new Set(report.watches.map(w => w.id))].sort();

    assert.deepEqual(violationIds, [
      'cheerleader_comment',
      'crlf_line_endings',
      'customization_mirror_drift',
      'double_map_lookup',
      'duplicate_benchmark_median',
      'hallucinated_tz_type_name',
      'std_doc_syntax_drift',
      'stringly_builtin_dispatch',
      'ts_unsafe_double_cast',
      'tz_noop_roundtrip',
      'tz_zero_arg_space_unit',
    ]);
    assert.deepEqual(watchIds, [
      'intra_file_exact_clone',
      'loop_regexp_or_readfile',
      'std_hover_internal_citation',
    ]);

    const cli = spawnSync(process.execPath, [scriptPath, '--root', root, '--strict', '--json'], { encoding: 'utf8' });
    assert.equal(cli.status, 1);
    const parsed = JSON.parse(cli.stdout);
    assert.equal(parsed.violations.length, report.violations.length);
  } finally {
    rmSync(root, { recursive: true, force: true });
  }
});

test('--diff mode scans only changed files against the git base while preserving mirror checks', () => {
  const root = makeHealthyFixture();
  try {
    const git = (...args) =>
      execFileSync('git', ['-c', 'user.name=t', '-c', 'user.email=t@example.invalid', '-c', 'commit.gpgsign=false', ...args], {
        cwd: root,
        encoding: 'utf8',
      });
    git('init', '--quiet', '--initial-branch', 'main');
    // Put a pre-existing watch in an untouched file on main.
    writeFileSync(path.join(root, 'std/Legacy.tz'), '/// Legacy note (D-59).\ndef ok :: i64 -> i64 = \\x -> x\n');
    git('add', '.');
    git('commit', '--quiet', '-m', 'base');
    git('checkout', '--quiet', '-b', 'feature');

    // Touch only std/Sample.tz cleanly.
    writeFileSync(path.join(root, 'std/Sample.tz'), '/// Clean doc.\ndef id :: [i64] -> [i64] = \\items -> items\n');
    const cleanDiff = auditSlop(root, { diffBase: 'main' });
    assert.equal(cleanDiff.scope, 'diff:main');
    assert.equal(cleanDiff.scannedFileCount, 1);
    assert.deepEqual(cleanDiff.violations, []);
    assert.deepEqual(cleanDiff.watches, []);

    // Introduce a round-trip violation in the changed file.
    writeFileSync(
      path.join(root, 'std/Sample.tz'),
      'def wrap :: Maybe<i64> -> Maybe<i64> = \\m -> Maybe.get m |> Maybe.Some\n',
    );
    const dirtyDiff = auditSlop(root, { diffBase: 'main' });
    assert.deepEqual(dirtyDiff.violations.map(v => v.id), ['tz_noop_roundtrip']);
  } finally {
    rmSync(root, { recursive: true, force: true });
  }
});

test('parseArgs handles defaults and explicit flags', () => {
  assert.deepEqual(parseArgs(['--diff', '--strict', '--json']), {
    root: repository,
    diffBase: 'origin/main',
    json: true,
    strict: true,
  });
  assert.equal(parseArgs(['--diff', 'HEAD~1']).diffBase, 'HEAD~1');
});

test('real repository passes full AI Slop audit with zero violations', () => {
  const report = auditSlop(repository);
  assert.deepEqual(report.violations, []);
});
