// G35: the generated blocks of the documents (`scripts/gen-docs.mjs`). The inputs are strings, a
// fixture page of `tsuzuri doc std` and documents in a temporary directory with a fake context, so
// no compiler is needed; every expectation is written by hand.
//
// usage: node tests/gen_docs.mjs

import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
import { chmodSync, mkdirSync, mkdtempSync, readFileSync, rmSync, statSync, utimesSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { dirname, join, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';

import {
    PLACEMENTS,
    bodyOf,
    checkBlocks,
    complexityTable,
    diagnosticKindsTable,
    parseComplexity,
    parseStdPage,
    renderComplexity,
    replaceBlock,
    scanBlocks,
    tagNotes,
    writeBlocks,
} from '../scripts/gen-docs.mjs';
import { resolveCompilerBin } from '../scripts/compiler-bin.mjs';

const root = resolve(dirname(fileURLToPath(import.meta.url)), '..');
const scratch = mkdtempSync(join(tmpdir(), 'tsuzuri-gen-docs-'));
const test = (name, check) => {
    check();
    console.log(`gen-docs: ${name} passed`);
};

try {
    // ---- F.1: scanning blocks ----------------------------------------------------------------
    const sample = ['intro', '<!-- generated:complexity:Map -->', 'old', '<!-- /generated:complexity:Map -->', 'tail', '```', '<!-- generated:x -->', '```'].join('\n');
    test('a block is found and a fenced marker is not', () => {
        assert.deepEqual(scanBlocks(sample), [{ name: 'complexity:Map', start: 1, end: 3 }]);
    });
    test('replaceBlock swaps the body only', () => {
        const replaced = replaceBlock(sample, scanBlocks(sample)[0], ['new 1', 'new 2']).split('\n');
        assert.deepEqual(replaced.slice(0, 5), ['intro', '<!-- generated:complexity:Map -->', 'new 1', 'new 2', '<!-- /generated:complexity:Map -->']);
        assert.deepEqual(replaced.slice(5), ['tail', '```', '<!-- generated:x -->', '```']);
    });
    test('a nested block is an error', () => {
        assert.throws(() => scanBlocks('<!-- generated:a -->\n<!-- generated:b -->'), /nested block 'b' inside 'a'/);
    });
    test('a start without an end is an error', () => {
        assert.throws(() => scanBlocks('<!-- generated:a -->'), /missing end marker for 'a'/);
    });
    test('an end without a start is an error', () => {
        assert.throws(() => scanBlocks('<!-- /generated:a -->'), /end marker without start 'a'/);
    });
    test('a name used twice is an error', () => {
        const twice = '<!-- generated:a -->\n<!-- /generated:a -->\n<!-- generated:a -->\n<!-- /generated:a -->';
        assert.throws(() => scanBlocks(twice), /duplicate block 'a'/);
    });
    test('an indented marker is not a marker', () => {
        assert.deepEqual(scanBlocks(' <!-- generated:a -->\n <!-- /generated:a -->'), []);
    });
    test('an empty body is read and filled', () => {
        const empty = 'x\n<!-- generated:a -->\n<!-- /generated:a -->\ny';
        const [block] = scanBlocks(empty);
        assert.deepEqual(bodyOf(empty, block), []);
        assert.equal(replaceBlock(empty, block, ['body']), 'x\n<!-- generated:a -->\nbody\n<!-- /generated:a -->\ny');
    });

    // ---- F.2: generating and checking blocks with a fake context ---------------------------
    const catalog = ['{"kind":"b","code":"E1012"}', '{"kind":"a","code":"E1012"}', '{"kind":"x","code":"E0001"}'];
    const std = {
        Sample: [
            { name: 'a', doc: '@complexity O(1)' },
            { name: 'b', doc: 'Text.\n\n@complexity amortized O(1), worst O(n)\n@since 0.2.0\n@see Sample.a' },
        ],
    };
    const fake = (overrides = {}) => ({ root: scratch, hasExplain: () => true, catalog: () => catalog, std: () => std, ...overrides });
    const placements = [
        { name: 'diagnostic-kinds', file: 'docs/diagnostics.md', requires: 'explain' },
        { name: 'complexity:Sample', file: 'docs/sample.md' },
    ];
    const write = (file, text) => {
        mkdirSync(dirname(join(scratch, file)), { recursive: true });
        writeFileSync(join(scratch, file), text);
    };
    write('docs/diagnostics.md', '# D\n<!-- generated:diagnostic-kinds -->\n<!-- /generated:diagnostic-kinds -->\n');
    write('docs/sample.md', '# S\n<!-- generated:complexity:Sample -->\n<!-- /generated:complexity:Sample -->\n');
    test('diagnosticKindsTable sorts codes and kinds', () => {
        assert.deepEqual(diagnosticKindsTable(catalog), ['| コード | kind |', '| --- | --- |', '| `E0001` | `x` |', '| `E1012` | `a`, `b` |']);
    });
    test('checkBlocks reports empty bodies as stale', () => {
        const { checked, stale } = checkBlocks(fake(), { placements });
        assert.equal(checked, 2);
        assert.equal(stale.length, 2);
        assert.equal(stale[0], 'stale docs/diagnostics.md (diagnostic-kinds)\n  line 1 of the block\n    expected: | コード | kind |\n    found:    (none)');
    });
    test('writeBlocks writes once, then nothing', () => {
        assert.deepEqual(writeBlocks(fake(), { placements }), { checked: 2, updated: 2 });
        const written = statSync(join(scratch, 'docs/sample.md')).mtimeMs;
        assert.deepEqual(writeBlocks(fake(), { placements }), { checked: 2, updated: 0 });
        assert.equal(statSync(join(scratch, 'docs/sample.md')).mtimeMs, written);
        assert.deepEqual(checkBlocks(fake(), { placements }).stale, []);
        assert.equal(
            readFileSync(join(scratch, 'docs/sample.md'), 'utf8'),
            '# S\n<!-- generated:complexity:Sample -->\n| 関数 | 計算量 | 版 | 関連 |\n| --- | --- | --- | --- |\n| `Sample.a` | $O(1)$ | - | - |\n| `Sample.b` | 償却 $O(1)$、最悪 $O(n)$ | 0.2.0 | `Sample.a` |\n<!-- /generated:complexity:Sample -->\n',
        );
    });
    test('a block that needs explain is skipped without it', () => {
        assert.deepEqual(checkBlocks(fake({ hasExplain: () => false }), { placements }), { checked: 1, stale: [], skipped: ['diagnostic-kinds'] });
    });
    test('an unknown block is an error', () => {
        write('docs/sample.md', '# S\n<!-- generated:complexity:Sample -->\n<!-- /generated:complexity:Sample -->\n<!-- generated:typo -->\n<!-- /generated:typo -->\n');
        assert.throws(() => checkBlocks(fake(), { placements }), /docs\/sample\.md: unknown block 'typo'/);
    });
    test('a missing block is an error', () => {
        write('docs/sample.md', '# S\n');
        assert.throws(() => checkBlocks(fake(), { placements }), /docs\/sample\.md: missing block 'complexity:Sample'$/);
        write('docs/diagnostics.md', '# D\n');
        assert.throws(() => checkBlocks(fake(), { placements, only: ['diagnostic-kinds'] }), /docs\/diagnostics\.md: missing block 'diagnostic-kinds' \(G23 step 4\.2 adds the markers\)/);
    });
    test('a document with CR is an error', () => {
        write('docs/sample.md', '# S\r\n<!-- generated:complexity:Sample -->\r\n<!-- /generated:complexity:Sample -->\r\n');
        assert.throws(() => checkBlocks(fake(), { placements, only: ['complexity'] }), /CRLF is not supported/);
    });
    test('--list prints the placements', () => {
        const result = spawnSync(process.execPath, [join(root, 'scripts/gen-docs.mjs'), '--list'], { encoding: 'utf8' });
        assert.equal(result.status, 0, result.stderr);
        assert.equal(result.stdout, PLACEMENTS.map(({ name, file }) => `${name}\t${file}\n`).join(''));
        const unknown = spawnSync(process.execPath, [join(root, 'scripts/gen-docs.mjs'), '--x'], { encoding: 'utf8' });
        assert.equal(unknown.status, 2);
        assert.match(unknown.stderr, /^gen-docs: unknown option '--x'\nusage: node scripts\/gen-docs\.mjs/);
        const only = spawnSync(process.execPath, [join(root, 'scripts/gen-docs.mjs'), '--check', '--only', 'nothing'], { encoding: 'utf8' });
        assert.equal(only.status, 2);
        assert.match(only.stderr, /gen-docs: no block named 'nothing'/);
    });

    // ---- F.3 (rule), F.4 and F.5: tags and the complexity table ------------------------------
    test('tagNotes follows the rule of @deprecated', () => {
        const cases = [
            ['Old.\n@deprecated use new', ['use new']],
            ['@deprecated', ['']],
            ['  @deprecated  spaced  ', ['spaced']],
            ['@deprecated\ttabbed', ['tabbed']],
            ['@deprecated a\n@deprecated b', ['a', 'b']],
            ['@deprecatedX', []],
            ['@deprecatedX\n@deprecated real', ['real']],
            ['text', []],
            ['see @deprecated here', []],
            ['', []],
            ['@deprecated x\r\n', ['x']],
        ];
        for (const [text, notes] of cases) assert.deepEqual(tagNotes(text, '@deprecated'), notes, JSON.stringify(text));
    });
    test('parseComplexity accepts the closed grammar only', () => {
        const valid = ['O(1)', 'O(log n)', 'O(n)', 'O(n log n)', 'O(n log^2 n)', 'O(n + m)', 'O(n * m)', 'O(k)', 'O(n * m + k)', 'O(n + k)', 'amortized O(1)', 'amortized O(1), worst O(n)', 'expected O(1), worst O(n)'];
        for (const text of valid) assert.notEqual(parseComplexity(text), null, text);
        const invalid = ['', 'O()', 'O(2)', 'O(n^2)', 'O(n  m)', 'O(n*m)', 'o(n)', 'O(n) ', 'worst O(n)', 'amortized O(1), worst O(n), worst O(n)', 'expected O(1), O(n)', 'O(log)', 'O(n log)', 'O(x)', 'fast', 'O(n), worst O(n)'];
        for (const text of invalid) assert.equal(parseComplexity(text), null, JSON.stringify(text));
    });
    test('renderComplexity writes math', () => {
        const cases = [
            ['O(n log^2 n)', '$O(n \\log^2 n)$'],
            ['O(n * m + k)', '$O(n \\cdot m + k)$'],
            ['amortized O(1), worst O(n)', '償却 $O(1)$、最悪 $O(n)$'],
            ['expected O(1), worst O(n)', '平均 $O(1)$、最悪 $O(n)$'],
            ['O(log n)', '$O(\\log n)$'],
        ];
        for (const [text, rendered] of cases) assert.equal(renderComplexity(parseComplexity(text)), rendered, text);
    });
    test('parseStdPage reads the def sections', () => {
        const page = readFileSync(join(root, 'tests/fixtures/gen-docs/std-doc/Sample.md'), 'utf8');
        assert.deepEqual(parseStdPage(page), std.Sample);
        // `pure`, `io`, `export`, `const` and effect/inline attributes come before `def` in the signature.
        const prefixed = [
            '# P',
            '## `p`\n\n```tsuzuri\npure def p :: i64\n```\n\nP.',
            '## `q`\n\n```tsuzuri\n@total export def q :: i64\n```\n\nQ.',
            '## `r`\n\n```tsuzuri\n@no_alloc @inline(always) export io def r :: string -> unit\n```\n\nR.',
        ].join('\n\n') + '\n';
        assert.deepEqual(parseStdPage(prefixed), [
            { name: 'p', doc: 'P.' },
            { name: 'q', doc: 'Q.' },
            { name: 'r', doc: 'R.' },
        ]);
    });
    test('complexityTable adds columns only when used', () => {
        assert.deepEqual(complexityTable('Sample', std.Sample.slice(0, 1)), ['| 関数 | 計算量 |', '| --- | --- |', '| `Sample.a` | $O(1)$ |']);
        assert.deepEqual(complexityTable('Sample', std.Sample), [
            '| 関数 | 計算量 | 版 | 関連 |',
            '| --- | --- | --- | --- |',
            '| `Sample.a` | $O(1)$ | - | - |',
            '| `Sample.b` | 償却 $O(1)$、最悪 $O(n)$ | 0.2.0 | `Sample.a` |',
        ]);
    });
    test('complexityTable names the function with a bad tag', () => {
        const table = doc => () => complexityTable('Sample', [{ name: 'c', doc }]);
        assert.throws(table('No tag.'), /^Error: Sample\.c: missing @complexity$/);
        assert.throws(table('@complexity fast'), /Sample\.c: invalid @complexity "fast"/);
        assert.throws(table('@complexity O(1)\n@since 1.0'), /invalid @since "1\.0"/);
        assert.throws(table('@complexity O(1)\n@see a b'), /invalid @see "a b"/);
    });

    // ---- GE33: shared compiler binary resolution, staleness warning, and failure messages ----
    test('resolveCompilerBin picks the newer of debug/release, errors when absent, and warns when stale', () => {
        const fakeRoot = mkdtempSync(join(scratch, 'compiler-bin-'));
        mkdirSync(join(fakeRoot, 'src'), { recursive: true });
        const srcFile = join(fakeRoot, 'src', 'lib.rs');
        writeFileSync(srcFile, '// source\n');
        const tSource = new Date('2026-12-30T12:00:00.000Z');
        utimesSync(srcFile, tSource, tSource);

        const capture = () => {
            let text = '';
            return { write: chunk => { text += chunk; }, read: () => text };
        };

        // Neither debug nor release exists -> throws ENOENT_COMPILER naming both paths.
        const outMissing = capture();
        assert.throws(
            () => resolveCompilerBin({ root: fakeRoot, env: {}, scriptName: 'gen-docs', stderr: outMissing, platform: 'linux' }),
            error => error.code === 'ENOENT_COMPILER'
                && error.message.includes(join(fakeRoot, 'target', 'debug', 'tsuzuri'))
                && error.message.includes(join(fakeRoot, 'target', 'release', 'tsuzuri')),
        );

        // Both exist: release older than source, debug newer than source -> selects debug with 1 info line and no stale warning.
        const debugBin = join(fakeRoot, 'target', 'debug', 'tsuzuri');
        const releaseBin = join(fakeRoot, 'target', 'release', 'tsuzuri');
        mkdirSync(dirname(debugBin), { recursive: true });
        mkdirSync(dirname(releaseBin), { recursive: true });
        writeFileSync(debugBin, 'debug');
        writeFileSync(releaseBin, 'release');
        const tOld = new Date('2026-12-28T00:00:00.000Z');
        const tNew = new Date('2026-12-31T00:00:00.000Z');
        utimesSync(releaseBin, tOld, tOld);
        utimesSync(debugBin, tNew, tNew);

        const outDebug = capture();
        assert.equal(resolveCompilerBin({ root: fakeRoot, env: {}, scriptName: 'gen-docs', stderr: outDebug, platform: 'linux' }), debugBin);
        assert.equal(outDebug.read(), `gen-docs: using compiler ${debugBin}\n`);

        // Release newer than debug -> selects release.
        const tNewer = new Date('2026-12-31T12:00:00.000Z');
        utimesSync(releaseBin, tNewer, tNewer);
        const outRelease = capture();
        assert.equal(resolveCompilerBin({ root: fakeRoot, env: {}, scriptName: 'gen-docs', stderr: outRelease, platform: 'linux' }), releaseBin);
        assert.equal(outRelease.read(), `gen-docs: using compiler ${releaseBin}\n`);

        // Explicit TSUZURI_BIN pointing at an old binary -> no auto-select line, 1 staleness warning naming path and timestamp.
        utimesSync(releaseBin, tOld, tOld);
        const outStale = capture();
        assert.equal(
            resolveCompilerBin({ root: fakeRoot, env: { TSUZURI_BIN: releaseBin }, scriptName: 'gen-docs', stderr: outStale, platform: 'linux' }),
            releaseBin,
        );
        assert.doesNotMatch(outStale.read(), /using compiler/);
        assert.match(outStale.read(), new RegExp(`^gen-docs: warning: compiler ${releaseBin.replace(/[.*+?^${}()|[\]\\]/g, '\\$&')} \\(2026-12-28T00:00:00\\.000Z\\) is older than source src/lib\\.rs`));

        // Guide-only edits (`guide/*.md` and `guide/*.tmpl` embedded via `include_str!` in `src/guide.rs`)
        // and `build.rs` edits must also trigger the staleness warning when newer than the binary.
        utimesSync(debugBin, tNew, tNew);
        mkdirSync(join(fakeRoot, 'guide'), { recursive: true });
        const guideWorkflow = join(fakeRoot, 'guide', 'workflow.md');
        writeFileSync(guideWorkflow, '# workflow\n');
        const tGuideMd = new Date('2027-01-01T00:00:00.000Z');
        utimesSync(guideWorkflow, tGuideMd, tGuideMd);
        const outGuideMd = capture();
        assert.equal(
            resolveCompilerBin({ root: fakeRoot, env: { TSUZURI_BIN: debugBin }, scriptName: 'check-guide', stderr: outGuideMd, platform: 'linux' }),
            debugBin,
        );
        assert.match(outGuideMd.read(), /check-guide: warning: compiler .* is older than source guide\/workflow\.md \(2027-01-01T00:00:00\.000Z\)/);

        const guideTmpl = join(fakeRoot, 'guide', 'AGENTS.md.tmpl');
        writeFileSync(guideTmpl, '# agents\n');
        const tGuideTmpl = new Date('2027-01-01T06:00:00.000Z');
        utimesSync(guideTmpl, tGuideTmpl, tGuideTmpl);
        const outGuideTmpl = capture();
        assert.equal(
            resolveCompilerBin({ root: fakeRoot, env: { TSUZURI_BIN: debugBin }, scriptName: 'check-guide', stderr: outGuideTmpl, platform: 'linux' }),
            debugBin,
        );
        assert.match(outGuideTmpl.read(), /check-guide: warning: compiler .* is older than source guide\/AGENTS\.md\.tmpl \(2027-01-01T06:00:00\.000Z\)/);

        const buildRs = join(fakeRoot, 'build.rs');
        writeFileSync(buildRs, 'fn main() {}\n');
        const tBuildRs = new Date('2027-01-01T12:00:00.000Z');
        utimesSync(buildRs, tBuildRs, tBuildRs);
        const outBuildRs = capture();
        assert.equal(
            resolveCompilerBin({ root: fakeRoot, env: { TSUZURI_BIN: debugBin }, scriptName: 'gen-docs', stderr: outBuildRs, platform: 'linux' }),
            debugBin,
        );
        assert.match(outBuildRs.read(), /gen-docs: warning: compiler .* is older than source build\.rs \(2027-01-01T12:00:00\.000Z\)/);
    });

    test('gen-docs warns on a stale stub compiler and names the compiler path on failure', () => {
        if (process.platform === 'win32') return;
        const stub = join(scratch, 'stale-tsuzuri.sh');
        writeFileSync(stub, '#!/bin/sh\necho "simulated doc failure" >&2\nexit 1\n');
        chmodSync(stub, 0o755);
        const ancient = new Date('2020-01-01T00:00:00.000Z');
        utimesSync(stub, ancient, ancient);

        // Failing compiler command: warns on staleness AND includes the compiler path in the failure message.
        const failed = spawnSync(
            process.execPath,
            [join(root, 'scripts/gen-docs.mjs'), '--check', '--only', 'complexity:Array', '--bin', stub],
            { encoding: 'utf8' },
        );
        assert.equal(failed.status, 1, failed.stderr);
        assert.ok(failed.stderr.includes(`gen-docs: warning: compiler ${stub} (2020-01-01T00:00:00.000Z)`), failed.stderr);
        assert.ok(failed.stderr.includes(`tsuzuri doc std failed (${stub}):`), failed.stderr);

        // Passing command (benchmark-summary needs no compiler subprocess): staleness warning does not alter exit code 0.
        const passed = spawnSync(
            process.execPath,
            [join(root, 'scripts/gen-docs.mjs'), '--check', '--only', 'benchmark-summary', '--bin', stub],
            { encoding: 'utf8' },
        );
        assert.equal(passed.status, 0, passed.stderr);
        assert.ok(passed.stderr.includes(`gen-docs: warning: compiler ${stub} (2020-01-01T00:00:00.000Z)`), passed.stderr);
    });
} finally {
    rmSync(scratch, { recursive: true, force: true });
}
