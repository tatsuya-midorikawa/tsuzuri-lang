// G35: the drift checks between the compiler and its documents (`scripts/check-cli-docs.mjs`), on fake
// `--help` text, fake pages and fake sources. No compiler is needed.
//
// usage: node tests/check_cli_docs.mjs

import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
import { chmodSync, mkdtempSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { dirname, join, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';

import {
    EXEMPT_FLAGS,
    EXEMPT_STD_REFS,
    checkCli,
    checkCodes,
    checkConstStringFunctions,
    checkStd,
    checkStdPages,
    checkStdReferences,
    checkVersion,
    documentedCodes,
    extractCli,
    extractConstStringFunctions,
    extractStdReferences,
    resolveMissingStdNames,
    scanEmittedCodes,
    stdPage,
    versionMentions,
} from '../scripts/check-cli-docs.mjs';

const root = resolve(dirname(fileURLToPath(import.meta.url)), '..');
const test = (name, check) => {
    check();
    console.log(`check-cli-docs: ${name} passed`);
};

test('extractCli reads flags, commands and variables', () => {
    const help = '  tsuzuri check x [--json]\n  tsuzuri [build] y [options]\n    --wasm-feature <name>  set TSUZURI_SYSROOT for --sysroot\n  -O0, -O1\n';
    assert.deepEqual(extractCli(help), {
        flags: ['--json', '--sysroot', '--wasm-feature'],
        commands: ['build', 'check'],
        variables: ['TSUZURI_SYSROOT'],
    });
    assert.ok('--sysroot' in EXEMPT_FLAGS);
});
test('checkCli names what a page lacks', () => {
    const cli = { flags: ['--json', '--sysroot'], commands: ['build'], variables: ['TSUZURI_SYSROOT'] };
    const full = 'tsuzuri build --json TSUZURI_SYSROOT';
    assert.deepEqual(checkCli(cli, { 'README.md': full, 'option.md': full }), []);
    assert.deepEqual(checkCli(cli, { 'README.md': 'tsuzuri buildx TSUZURI_SYSROOT', 'option.md': full }), [
        'README.md lacks flag --json',
        'README.md lacks command build',
    ]);
    // A longer token does not document a shorter one.
    assert.deepEqual(checkCli({ flags: ['--rev'], commands: [], variables: ['TSUZURI_KG'] }, { 'README.md': '--reverse TSUZURI_KG_DIR', 'option.md': '`--rev` and TSUZURI_KG.' }), [
        'README.md lacks flag --rev',
        'README.md lacks variable TSUZURI_KG',
    ]);
    assert.deepEqual(checkCli(cli, { 'README.md': 'tsuzuri [build] --json', 'option.md': '--json' }), [
        'README.md lacks variable TSUZURI_SYSROOT',
        'option.md lacks variable TSUZURI_SYSROOT',
    ]);
    assert.deepEqual(
        checkCli(
            { flags: ['--json'], commands: [], variables: [] },
            {
                'README.md': [
                    '| `--json` | json |',
                    '| `-o`, `--output PATH` | out |',
                    '| `--doc` / `--allow-overflow` | test |',
                ].join('\n'),
            },
        ),
        [
            '--help lacks flag --allow-overflow documented in README.md',
            '--help lacks flag --doc documented in README.md',
            '--help lacks flag --output documented in README.md',
        ],
    );
});
test('documentedCodes expands ranges and joined cells', () => {
    assert.deepEqual(documentedCodes('| `E1001`–`E1003` | x |\n| `E2001` / `E2002` | y |\n| 項目 | 説明 |\n'), ['E1001', 'E1002', 'E1003', 'E2001', 'E2002']);
});
test('checkCodes reports both directions', () => {
    assert.deepEqual(checkCodes(['E1001', 'W2001'], { 'p.md': '| `E1001` | a |\n| `E9999` | b |\n' }), [
        'W2001 is emitted but missing from p.md',
        'E9999 is in p.md but no source emits it',
    ]);
});
test('scanEmittedCodes reads the code literals of sources', () => {
    const source = 'Diagnostic::new("E1001", message)\nlet json = "{{\\"severity\\":\\"warning\\",\\"code\\":\\"W2001\\"}}";\nEdition::parse("E2026")\n';
    assert.deepEqual(scanEmittedCodes([source]), ['E1001', 'W2001']);
});
test('versionMentions and checkVersion', () => {
    assert.deepEqual(
        versionMentions('Tsuzuri 0.1.0 と tsuzuri v0.2.1 と Tsuzuri 2026.12.14+stable.1. と Tsuzuri 1.0'),
        ['0.1.0', '0.2.1', '2026.12.14+stable.1'],
    );
    assert.deepEqual(checkVersion('2026.12.14+stable.1', 'tsuzuri 2026.12.14+stable.1', [{ file: 'a.md', version: '2026.12.14+stable.1' }]), []);
    assert.deepEqual(checkVersion('2026.12.14+stable.2', 'tsuzuri 2026.12.14+stable.1', [{ file: 'a.md', version: '2026.12.14+stable.1' }]), [
        'a.md says 2026.12.14+stable.1, Cargo.toml says 2026.12.14+stable.2',
        "--version prints 'tsuzuri 2026.12.14+stable.1', expected 'tsuzuri 2026.12.14+stable.2'",
    ]);
});
test('checkStd looks for each function on its module page', () => {
    assert.equal(stdPage('MatrixView'), 'stdlib/numeric/matrix-view.md');
    assert.equal(stdPage('Array'), 'stdlib/collections/array.md');
    assert.equal(stdPage('PriorityQueue'), 'stdlib/collections/priority-queue.md');
    const pages = { 'stdlib/sample.md': 'Use `a` or `Sample.b`.' };
    const read = page => pages[page] ?? null;
    assert.deepEqual(checkStd({ Sample: [{ name: 'a' }, { name: 'b' }, { name: 'c' }], Empty: [] }, read), ['Sample.c is not mentioned in stdlib/sample.md']);
    assert.deepEqual(checkStd({ Other: [{ name: 'a' }] }, read), ['Other has 1 public functions but no page in STD_PAGES']);
    // `Sample.bc` does not mention `Sample.b`.
    assert.deepEqual(checkStd({ Sample: [{ name: 'b' }] }, () => 'Use `Sample.bc`.'), ['Sample.b is not mentioned in stdlib/sample.md']);
    assert.deepEqual(checkStd({ Map: [{ name: 'get' }] }, () => 'Use HashMap.get.'), ['Map.get is not mentioned in stdlib/collections/map.md']);
    assert.deepEqual(
        checkStdPages((page) => (page === 'stdlib/numeric/int.md' ? '# Int' : null), {
            Fixed: 'stdlib/numeric/fixed.md',
            Int: 'stdlib/numeric/int.md',
            Rational: 'stdlib/numeric/rational.md',
        }),
        [
            'Fixed is listed in STD_PAGES as stdlib/numeric/fixed.md but that file does not exist',
            'Rational is listed in STD_PAGES as stdlib/numeric/rational.md but that file does not exist',
        ],
    );
});
test('extractStdReferences collects backtick prose/table refs and filters non-API names', () => {
    const pages = {
        'a.md': [
            'Use `BigInt.of_i64` and `Seq.init` in `Array.tz`.',
            'Skip `Int.checked_*`, `Array.__blit`, `Foo::Array.map`, and `Array.Empty`.',
            '```tsuzuri',
            'let x = `Seq.of_array`',
            '```',
            '| `Once.do_` | `Gen.pair` |',
        ].join('\n'),
    };
    const refs = extractStdReferences(pages);
    assert.deepEqual([...refs.keys()].sort(), ['BigInt.of_i64', 'Gen.pair', 'Once.do_', 'Seq.init']);
    assert.deepEqual(refs.get('Once.do_'), [{ page: 'a.md', line: 6 }]);
});
test('checkStdReferences reports missing names and stale exemptions, ignores valid and exempt ones', () => {
    const pages = {
        'types/casts.md': 'Convert with `BigInt.from_i64` or `BigInt.of_i64`.\nAvoid `Dir.mkdir`.',
        'concurrency/lazy.md': 'Old `IO.write_line` and valid `Once.call`.',
    };
    const checked = [];
    const resolveMissing = (names) => {
        checked.push(...names);
        return new Map([
            ['BigInt.from_i64', { code: 'E1002', message: 'missing' }],
            ['IO.write_line', { code: 'E1040', message: 'renamed' }],
        ]);
    };
    const messages = checkStdReferences(pages, resolveMissing, {
        'Dir.mkdir': 'naming anti-pattern',
        'Map.tryFind': 'F# comparison (stale here)',
    });
    assert.deepEqual(checked, ['BigInt.from_i64', 'BigInt.of_i64', 'IO.write_line', 'Once.call']);
    assert.deepEqual(messages, [
        'exempt std reference Map.tryFind no longer appears in any reference page',
        'types/casts.md:1: BigInt.from_i64 is not in std (E1002)',
        'concurrency/lazy.md:1: IO.write_line is not in std (E1040)',
    ]);
    assert.ok('Dir.mkdir' in EXEMPT_STD_REFS);
});
test('resolveMissingStdNames rejects compiler crashes, signals, and non-JSON failures', () => {
    // Running `node check --json <dir>` exits 1 with non-JSON stderr on every platform.
    assert.throws(
        () => resolveMissingStdNames(process.execPath, ['BigInt.of_i64']),
        /tsuzuri check failed with status \d+ \(without JSON diagnostics\)/,
    );
    if (process.platform !== 'win32') {
        const dir = mkdtempSync(join(tmpdir(), 'tsuzuri-check-cli-docs-test-'));
        try {
            const emptyFail = join(dir, 'empty-fail.sh');
            writeFileSync(emptyFail, '#!/bin/sh\nexit 1\n');
            chmodSync(emptyFail, 0o755);
            assert.throws(
                () => resolveMissingStdNames(emptyFail, ['BigInt.of_i64']),
                error => /tsuzuri check failed with status 1 \(without JSON diagnostics\)/.test(error.message)
                    && error.message.includes(emptyFail),
            );

            const statusTwo = join(dir, 'status-two.sh');
            writeFileSync(statusTwo, '#!/bin/sh\necho \'{"code":"E1002","span":{"line":1}}\' >&2\nexit 2\n');
            chmodSync(statusTwo, 0o755);
            assert.throws(
                () => resolveMissingStdNames(statusTwo, ['BigInt.of_i64']),
                /tsuzuri check failed with status 2 \(unexpected exit status\)/,
            );

            const signaled = join(dir, 'signaled.sh');
            writeFileSync(signaled, '#!/bin/sh\nkill -KILL $$\n');
            chmodSync(signaled, 0o755);
            assert.throws(
                () => resolveMissingStdNames(signaled, ['BigInt.of_i64']),
                /tsuzuri check terminated by signal SIGKILL/,
            );
        } finally {
            rmSync(dir, { recursive: true, force: true });
        }
    }
});
test('checkConstStringFunctions flags extra reference names and missing phrases', () => {
    const spec = '`String`／`Utf8String` の読み取り・変換関数（`len`・`slice`・`compare`）';
    const matching = '`String`／`Utf8String` の読み取り・変換関数（`compare`・`len`・`slice`）';
    const extra = '`String`／`Utf8String` の読み取り・変換関数（`len`・`rfind`・`slice`）';
    assert.deepEqual(extractConstStringFunctions(spec), ['compare', 'len', 'slice']);
    assert.equal(extractConstStringFunctions('no list here'), null);
    assert.deepEqual(checkConstStringFunctions(spec, matching), []);
    const extraMessages = checkConstStringFunctions(spec, extra);
    assert.equal(extraMessages.length, 1);
    assert.match(extraMessages[0], /rfind/);
    assert.equal(checkConstStringFunctions(spec, 'no list here').length, 1);
    assert.equal(checkConstStringFunctions('no list here', matching).length, 1);
});
test('the command line reports usage errors with 2', () => {
    const script = join(root, 'scripts/check-cli-docs.mjs');
    const unknown = spawnSync(process.execPath, [script, '--only', 'nope'], { encoding: 'utf8' });
    assert.equal(unknown.status, 2);
    assert.match(unknown.stderr, /^check-cli-docs: unknown check 'nope'/);
    const missing = spawnSync(process.execPath, [script, '--bin', join(root, 'target/no-such-compiler')], { encoding: 'utf8' });
    assert.equal(missing.status, 2);
    assert.match(missing.stderr, /^check-cli-docs: compiler not found: /);
    const flag = spawnSync(process.execPath, [script, '--x'], { encoding: 'utf8' });
    assert.equal(flag.status, 2);
    assert.match(flag.stderr, /^check-cli-docs: unknown option '--x'/);
});
