// Drift between the compiler and its documents (G35): the flags, commands and environment variables of
// `--help` against README.md and option.md (`cli`), the diagnostic codes against the code tables (`codes`),
// the version against every `Tsuzuri X.Y.Z` mention (`version`), and the public std functions against
// their module pages (`std`).
//
// usage: node scripts/check-cli-docs.mjs [--only cli|codes|version|std]... [--bin PATH]

import { spawnSync } from 'node:child_process';
import { existsSync, mkdtempSync, readFileSync, readdirSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { dirname, join, relative, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';
import { createContext } from './gen-docs.mjs';
import { resolveCompilerBin } from './compiler-bin.mjs';

const root = resolve(dirname(fileURLToPath(import.meta.url)), '..');
const unique = (values) => [...new Set(values)].sort();

// ---- cli ------------------------------------------------------------------------------------------
export function extractCli(help) {
    return {
        flags: unique([...help.matchAll(/(?<![\w-])(--[a-z][a-z0-9-]*)/g)].map((match) => match[1])),
        commands: unique([...help.matchAll(/^ {2,4}tsuzuri (?:\[(build)\]|([a-z][a-z-]*))/gm)].map((match) => match[1] ?? match[2])),
        variables: unique([...help.matchAll(/\bTSUZURI_[A-Z0-9_]+\b/g)].map((match) => match[0])),
    };
}
export const EXEMPT_FLAGS = { '--sysroot': 'a flag of the C compiler named in the TSUZURI_SYSROOT sentence of --help' };
/** The `--` flags listed in the first column of an option table (`| \`-...`). */
export function documentedFlags(text) {
    const flags = [];
    for (const line of text.split('\n')) {
        if (!line.startsWith('| `-')) continue;
        const row = /^\| ((?:\\.|[^|])+?) \|/.exec(line);
        if (!row) continue;
        flags.push(...[...row[1].matchAll(/(?<![\w-])(--[a-z][a-z0-9-]*)/g)].map((match) => match[1]));
    }
    return unique(flags);
}
/** The flags and variables that the given pages lack, and the commands that README.md lacks. */
export function checkCli(cli, pages) {
    const messages = [];
    // A whole token: `--rev` is not documented by `--reverse`, nor `TSUZURI_KG` by `TSUZURI_KG_DIR`.
    const names = (text, name) => new RegExp(`(?<![\\w-])${name}(?![\\w-])`).test(text);
    for (const [page, text] of Object.entries(pages)) {
        for (const flag of cli.flags) if (!(flag in EXEMPT_FLAGS) && !names(text, flag)) messages.push(`${page} lacks flag ${flag}`);
        for (const variable of cli.variables) if (!names(text, variable)) messages.push(`${page} lacks variable ${variable}`);
    }
    if ('README.md' in pages) {
        for (const command of cli.commands) {
            if (!new RegExp(`tsuzuri (?:\\[${command}\\]|${command})(?![A-Za-z0-9_-])`).test(pages['README.md'])) messages.push(`README.md lacks command ${command}`);
        }
        for (const flag of documentedFlags(pages['README.md'])) {
            if (!cli.flags.includes(flag)) messages.push(`--help lacks flag ${flag} documented in README.md`);
        }
    }
    return messages;
}

// ---- codes ----------------------------------------------------------------------------------------
/** The codes in the first cell of each non-generated table row of `text`; a range `E1001`–`E1003` is expanded. */
export function documentedCodes(text) {
    const codes = [];
    let generated = false;
    for (const line of text.split('\n')) {
        if (/^<!-- generated:[^ ]+ -->$/.test(line.trim())) { generated = true; continue; }
        if (/^<!-- \/generated:[^ ]+ -->$/.test(line.trim())) { generated = false; continue; }
        if (generated) continue;
        const row = /^\| (.+?) \|/.exec(line);
        if (!row) continue;
        const range = /`([EW])([0-9]{4})`\s*[–-]\s*`([EW])([0-9]{4})`/.exec(row[1]);
        if (range) for (let n = Number(range[2]); n <= Number(range[4]); n++) codes.push(`${range[1]}${String(n).padStart(4, '0')}`);
        else codes.push(...[...row[1].matchAll(/`([EW][0-9]{4})`/g)].map((match) => match[1]));
    }
    return unique(codes);
}
/** The codes that Rust sources emit, read from the text (for a compiler without `explain --catalog`). */
export function scanEmittedCodes(sources) {
    const codes = [];
    for (const text of sources) {
        codes.push(...[...text.matchAll(/\(\s*"([EW][0-9]{4})"\s*,/g)].map((match) => match[1]));
        codes.push(...[...text.matchAll(/\\"code\\":\\"([EW][0-9]{4})\\"/g)].map((match) => match[1]));
    }
    return unique(codes);
}
export function checkCodes(emitted, pages) {
    const messages = [];
    for (const [page, text] of Object.entries(pages)) {
        const documented = documentedCodes(text);
        for (const code of emitted) if (!documented.includes(code)) messages.push(`${code} is emitted but missing from ${page}`);
        for (const code of documented) if (!emitted.includes(code)) messages.push(`${code} is in ${page} but no source emits it`);
    }
    return messages;
}
const walk = (directory, extension) => readdirSync(directory, { withFileTypes: true })
    .flatMap((entry) => (entry.isDirectory() ? walk(join(directory, entry.name), extension) : entry.name.endsWith(extension) ? [join(directory, entry.name)] : []));
export function emittedCodes(context) {
    if (context.hasExplain()) return unique(context.catalog().map((line) => JSON.parse(line).code));
    return scanEmittedCodes(walk(resolve(context.root, 'src'), '.rs').map((file) => readFileSync(file, 'utf8')));
}

// ---- version --------------------------------------------------------------------------------------
export const versionMentions = (text) => [...text.matchAll(/\b[Tt]suzuri v?(\d+\.\d+\.\d+(?:\+[A-Za-z0-9]+(?:\.[A-Za-z0-9]+)*)?)(?![A-Za-z0-9_+])/g)].map((match) => match[1]);
export function checkVersion(version, versionOutput, mentions) {
    const messages = mentions.filter((mention) => mention.version !== version).map((mention) => `${mention.file} says ${mention.version}, Cargo.toml says ${version}`);
    if (versionOutput !== `tsuzuri ${version}`) messages.push(`--version prints '${versionOutput}', expected 'tsuzuri ${version}'`);
    return messages;
}

// ---- std ------------------------------------------------------------------------------------------
export const STD_PAGES = {
    Alloc: 'stdlib/testing/alloc.md',
    Anchor: 'stdlib/memory/anchor.md',
    Arc: 'stdlib/memory/rc.md',
    Arena: 'stdlib/memory/arena.md',
    Array: 'stdlib/collections/array.md',
    Atomic: 'stdlib/sync/atomic.md',
    Bench: 'stdlib/testing/bench.md',
    BigInt: 'stdlib/numeric/bigint.md',
    Blas: 'stdlib/numeric/blas-lapack.md',
    BufIo: 'stdlib/sys/buf-io.md',
    BumpArena: 'stdlib/memory/bump-arena.md',
    ByteWriter: 'stdlib/encoding/byte-writer.md',
    Bytes: 'stdlib/encoding/bytes.md',
    Cbor: 'stdlib/encoding/cbor.md',
    Channel: 'stdlib/sync/channel.md',
    Char: 'stdlib/text/char.md',
    Checksum: 'stdlib/encoding/checksum.md',
    Com: 'stdlib/memory/com.md',
    Complex: 'stdlib/numeric/complex.md',
    Cond: 'stdlib/sync/cond.md',
    Context: 'stdlib/sync/context.md',
    DataChannel: 'stdlib/sync/datachannel.md',
    Debug: 'stdlib/core/debug.md',
    Dir: 'stdlib/sys/dir.md',
    Domain: 'stdlib/core/domain.md',
    Env: 'stdlib/sys/env.md',
    ErrGroup: 'stdlib/sync/errgroup.md',
    Exception: 'stdlib/core/exception.md',
    ExternAddr: 'stdlib/memory/externaddr.md',
    Fft: 'stdlib/numeric/fft.md',
    File: 'stdlib/sys/file.md',
    Fixed: 'stdlib/numeric/fixed.md',
    FnPtr: 'stdlib/memory/fnptr.md',
    Format: 'stdlib/text/format.md',
    Gen: 'stdlib/testing/gen.md',
    Gpu: 'stdlib/numeric/gpu.md',
    HashMap: 'stdlib/collections/hashmap.md',
    HashSet: 'stdlib/collections/hashset.md',
    IO: 'stdlib/sys/io.md',
    Int: 'stdlib/numeric/int.md',
    Iter: 'stdlib/collections/iter.md',
    Job: 'stdlib/sync/job.md',
    Json: 'stdlib/encoding/json.md',
    Lapack: 'stdlib/numeric/blas-lapack.md',
    Linalg: 'stdlib/numeric/linalg.md',
    List: 'stdlib/collections/list.md',
    Map: 'stdlib/collections/map.md',
    Math: 'stdlib/numeric/math.md',
    Matrix: 'stdlib/numeric/matrix.md',
    MatrixView: 'stdlib/numeric/matrix-view.md',
    Maybe: 'stdlib/core/maybe.md',
    Monoid: 'stdlib/core/monoid.md',
    Monoids: 'stdlib/core/monoid.md',
    Mutex: 'stdlib/sync/mutex.md',
    Net: 'stdlib/sys/net.md',
    Once: 'stdlib/sync/once.md',
    OnceValue: 'stdlib/sync/once.md',
    Os: 'stdlib/sys/os.md',
    Owned: 'stdlib/memory/owned.md',
    Parallel: 'stdlib/sync/parallel.md',
    Path: 'stdlib/sys/path.md',
    Polynomial: 'stdlib/numeric/polynomial.md',
    PriorityQueue: 'stdlib/collections/priority-queue.md',
    Process: 'stdlib/sys/process.md',
    Random: 'stdlib/sys/random.md',
    RandomTensor: 'stdlib/numeric/random-tensor.md',
    Rational: 'stdlib/numeric/rational.md',
    Rc: 'stdlib/memory/rc.md',
    ReceiveOnly: 'stdlib/sync/channel.md',
    Regex: 'stdlib/text/regex.md',
    RegexText: 'stdlib/text/regex.md',
    Result: 'stdlib/core/result.md',
    Routine: 'stdlib/sync/routine.md',
    RwMutex: 'stdlib/sync/rwmutex.md',
    Semaphore: 'stdlib/sync/semaphore.md',
    SendOnly: 'stdlib/sync/channel.md',
    Seq: 'stdlib/collections/seq.md',
    Set: 'stdlib/collections/set.md',
    Simd: 'stdlib/numeric/simd.md',
    Slice: 'stdlib/numeric/slice.md',
    SmallBytes: 'stdlib/collections/small-bytes.md',
    SmallVec: 'stdlib/collections/small-vec.md',
    String: 'stdlib/text/string.md',
    SyncMap: 'stdlib/sync/syncmap.md',
    Tensor: 'stdlib/numeric/tensor.md',
    TensorCodec: 'stdlib/encoding/tensor-codec.md',
    TensorElement: 'stdlib/encoding/tensor-codec.md',
    TensorIO: 'stdlib/encoding/tensor-io.md',
    Test: 'stdlib/testing/test.md',
    Text: 'stdlib/text/text.md',
    Ticker: 'stdlib/sync/timer.md',
    Time: 'stdlib/sys/time.md',
    Timer: 'stdlib/sync/timer.md',
    Unicode: 'stdlib/text/unicode.md',
    Utf8Char: 'stdlib/text/char.md',
    Utf8String: 'stdlib/text/utf8string.md',
    Vec: 'stdlib/collections/vec.md',
    WaitGroup: 'stdlib/sync/waitgroup.md',
    ZString: 'stdlib/text/zstring.md',
    ZUtf8String: 'stdlib/text/zutf8string.md',
};
export const stdPage = (module) => STD_PAGES[module] ?? `stdlib/${module.toLowerCase()}.md`;

const STD_REF_EXTENSIONS = new Set(['tz', 'tt', 'tc', 'md', 'rs', 'json', 'toml', 'txt', 'lock']);
export const STD_REF_BATCH_SIZE = 40;

/** Deliberately written non-existent `Module.name` mentions in tsuzuri-docs (F# comparisons, naming anti-patterns, migration notes). */
export const EXEMPT_STD_REFS = {
    'Array.foldBack': 'F# comparison table in stdlib/collections/array.md',
    'Array.foldBack2': 'F# comparison table in stdlib/collections/array.md',
    'Array.mapFoldBack': 'F# comparison table in stdlib/collections/array.md',
    'Array.scanBack': 'F# comparison table in stdlib/collections/array.md',
    'BigInt.asUintN': 'JavaScript BigInt API in compiler/webassembly.md',
    'ByteWriter.write_byte': 'naming anti-pattern example in stdlib/conventions.md and syntax/lexical-structure.md',
    'Channel.bounded': 'removed API migration note in compiler/diagnostics.md and stdlib/sync/channel.md',
    'Channel.clone_sender': 'removed API migration note in stdlib/sync/channel.md',
    'Dir.mkdir': 'naming anti-pattern example in stdlib/conventions.md and syntax/lexical-structure.md',
    'IO.read_line': 'renamed API migration table in stdlib/sys/io.md',
    'IO.readln': 'renamed API migration table in stdlib/sys/io.md',
    'IO.try_read_line': 'renamed API migration table in stdlib/sys/io.md',
    'IO.try_readln': 'renamed API migration table in stdlib/sys/io.md',
    'IO.try_write': 'renamed API migration table in stdlib/sys/io.md',
    'IO.try_write_err': 'renamed API migration table in stdlib/sys/io.md',
    'IO.try_write_errln': 'renamed API migration table in stdlib/sys/io.md',
    'IO.try_write_error': 'renamed API migration table in stdlib/sys/io.md',
    'IO.try_write_error_line': 'renamed API migration table in stdlib/sys/io.md',
    'IO.try_write_line': 'renamed API migration table in stdlib/sys/io.md',
    'IO.try_writeln': 'renamed API migration table in stdlib/sys/io.md',
    'IO.write': 'renamed API migration table in stdlib/sys/io.md',
    'IO.write_err': 'renamed API migration table in stdlib/sys/io.md',
    'IO.write_errln': 'renamed API migration table in stdlib/sys/io.md',
    'IO.write_error': 'renamed API migration table in stdlib/sys/io.md',
    'IO.write_error_line': 'renamed API migration table in stdlib/sys/io.md',
    'IO.write_line': 'renamed API migration note in compiler/diagnostics.md and stdlib/sys/io.md',
    'IO.writeln': 'renamed API migration note in compiler/diagnostics.md and stdlib/sys/io.md',
    'List.foldBack': 'F# comparison table in stdlib/collections/list.md',
    'List.foldBack2': 'F# comparison table in stdlib/collections/list.md',
    'List.mapFoldBack': 'F# comparison table in stdlib/collections/list.md',
    'List.scanBack': 'F# comparison table in stdlib/collections/list.md',
    'Map.add': 'F# comparison table in stdlib/collections/map.md and stdlib/conventions.md',
    'Map.containsKey': 'F# comparison table in stdlib/collections/map.md',
    'Map.find': 'F# comparison table in stdlib/collections/map.md',
    'Map.tryFind': 'F# comparison table in stdlib/collections/map.md and stdlib/conventions.md',
    'Net.connect_async': 'removed async API migration table in concurrency/tzroutine.md',
    'Net.read_async': 'removed async API migration table in concurrency/tzroutine.md',
    'String.clone': 'explicit note recommending strdup over String.clone in stdlib/text/string.md',
    'String.replicate': 'F# comparison note in stdlib/conventions.md',
};

/** Extract `Module.name` references inside backticks in prose/tables (skipping fenced code blocks). */
export function extractStdReferences(pages, moduleNames = Object.keys(STD_PAGES)) {
    const modules = new Set(moduleNames);
    const refs = new Map();
    for (const [page, text] of Object.entries(pages)) {
        const lines = text.split('\n');
        let fence = null;
        for (let index = 0; index < lines.length; index += 1) {
            const line = lines[index];
            const fenceMatch = /^\s*(`{3,}|~{3,})/.exec(line);
            if (fenceMatch) {
                if (fence === null) fence = fenceMatch[1][0];
                else if (fenceMatch[1][0] === fence) fence = null;
                continue;
            }
            if (fence !== null) continue;
            const seenOnLine = new Set();
            for (const span of line.matchAll(/`([^`]+)`/g)) {
                for (const match of span[1].matchAll(/(?<![A-Za-z0-9_.:])([A-Z][A-Za-z0-9_]*)\.([a-z][A-Za-z0-9_]*)(?![A-Za-z0-9_*])/g)) {
                    const mod = match[1];
                    const name = match[2];
                    if (!modules.has(mod) || STD_REF_EXTENSIONS.has(name) || name.startsWith('__')) continue;
                    const key = `${mod}.${name}`;
                    if (seenOnLine.has(key)) continue;
                    seenOnLine.add(key);
                    if (!refs.has(key)) refs.set(key, []);
                    refs.get(key).push({ page, line: index + 1 });
                }
            }
        }
    }
    return refs;
}

/** Check batches of `Module.name` references with `tsuzuri check --json`, returning missing (`E1002`/`E1040`) entries. */
export function resolveMissingStdNames(compiler, names, batchSize = STD_REF_BATCH_SIZE) {
    const missing = new Map();
    if (names.length === 0) return missing;
    const directory = mkdtempSync(join(tmpdir(), 'tsuzuri-check-cli-docs-'));
    try {
        writeFileSync(join(directory, 'Tsuzuri.toml'), '[package]\nname = "std-ref-check"\nversion = "0.1.0"\n');
        const checkBatch = (batch) => {
            if (batch.length === 0) return;
            const source = `${batch.map((name, index) => `def c${index} :: unit -> unit = \\() -> { let _x = ${name}; () }`).join('\n')}\n`;
            writeFileSync(join(directory, 'Main.tz'), source);
            const result = spawnSync(compiler, ['check', '--json', directory], { encoding: 'utf8', maxBuffer: 16 * 1024 * 1024 });
            if (result.error) throw result.error;
            const diagnostics = (result.stderr ?? '')
                .split('\n')
                .filter(Boolean)
                .map((line) => {
                    try { return JSON.parse(line); } catch { return null; }
                })
                .filter(Boolean);
            if (result.signal) {
                throw new Error(`tsuzuri check terminated by signal ${result.signal} (${compiler})`);
            }
            if (result.status !== 0 && !(result.status === 1 && diagnostics.length > 0)) {
                const detail = (result.stderr ?? '').trim().split('\n')[0] || '(no stderr)';
                const reason = result.status === 1 ? 'without JSON diagnostics' : 'unexpected exit status';
                throw new Error(`tsuzuri check failed with status ${result.status} (${reason}) (${compiler}): ${detail}`);
            }
            const parseErrorLines = new Set(
                diagnostics
                    .filter((diag) => diag.code === 'E0002')
                    .map((diag) => diag.span?.line)
                    .filter((line) => Number.isInteger(line) && line >= 1 && line <= batch.length),
            );
            if (parseErrorLines.size > 0) {
                const remaining = batch.filter((_, index) => !parseErrorLines.has(index + 1));
                if (remaining.length < batch.length) {
                    checkBatch(remaining);
                    return;
                }
            }
            for (const diag of diagnostics) {
                if (diag.code !== 'E1002' && diag.code !== 'E1040') continue;
                const line = diag.span?.line;
                if (!Number.isInteger(line) || line < 1 || line > batch.length) continue;
                const key = batch[line - 1];
                if (!missing.has(key)) missing.set(key, { code: diag.code, message: diag.message ?? '' });
            }
        };
        for (let index = 0; index < names.length; index += batchSize) {
            checkBatch(names.slice(index, index + batchSize));
        }
    } finally {
        rmSync(directory, { recursive: true, force: true });
    }
    return missing;
}

/** Check that every backtick `Module.name` reference in `pages` resolves in std (or is in `exempt`), and that no `exempt` entry is stale. */
export function checkStdReferences(pages, resolveMissing, exempt = EXEMPT_STD_REFS, moduleNames = Object.keys(STD_PAGES)) {
    const refs = extractStdReferences(pages, moduleNames);
    const messages = [];
    for (const name of Object.keys(exempt).sort()) {
        if (!refs.has(name)) messages.push(`exempt std reference ${name} no longer appears in any reference page`);
    }
    const toCheck = [...refs.keys()].filter((name) => !(name in exempt)).sort();
    const missing = resolveMissing(toCheck);
    for (const name of toCheck) {
        const entry = missing instanceof Map ? missing.get(name) : missing?.[name];
        if (!entry) continue;
        const code = typeof entry === 'string' ? entry : entry.code;
        for (const { page, line } of refs.get(name)) {
            messages.push(`${page}:${line}: ${name} is not in std (${code})`);
        }
    }
    return messages;
}

/** Extract the backtick-quoted names listed in the `String`/`Utf8String` const-callable summary phrase, or `null` if absent. */
export function extractConstStringFunctions(text) {
    const match = /`String`／`Utf8String` の読み取り・変換関数（([^）]*)）/.exec(text);
    if (!match) return null;
    return unique([...match[1].matchAll(/`([a-z0-9_]+)`/g)].map((entry) => entry[1]));
}

/** Check that every `const def` String/Utf8String function named in the user reference is also listed in the language spec. */
export function checkConstStringFunctions(specText, referenceText, referencePage = 'docs/expressions/bindings-and-values.md') {
    const specNames = extractConstStringFunctions(specText);
    const refNames = extractConstStringFunctions(referenceText);
    const messages = [];
    if (specNames === null) messages.push('_docs/language/01-overview-and-declarations.md lacks the const def String/Utf8String function list');
    if (refNames === null) messages.push(`${referencePage} lacks the const def String/Utf8String function list`);
    if (specNames === null || refNames === null) return messages;
    const allowed = new Set(specNames);
    for (const name of refNames) {
        if (!allowed.has(name)) {
            messages.push(`${referencePage}: const def String/Utf8String list includes '${name}' which is not in _docs/language/01-overview-and-declarations.md`);
        }
    }
    return messages;
}

/** Check that every page path registered in `STD_PAGES` exists in the reference docs directory. */
export function checkStdPages(readPage, stdPages = STD_PAGES) {
    const messages = [];
    for (const [module, page] of Object.entries(stdPages).sort(([a], [b]) => (a < b ? -1 : a > b ? 1 : 0))) {
        if (readPage(page) === null) messages.push(`${module} is listed in STD_PAGES as ${page} but that file does not exist`);
    }
    return messages;
}

/** The public std functions that their module's reference page does not mention; `readPage` returns null for no page. */
export function checkStd(modules, readPage) {
    const messages = [];
    for (const [module, entries] of Object.entries(modules)) {
        if (entries.length === 0) continue;
        const page = stdPage(module);
        const text = readPage(page);
        if (text === null) { messages.push(`${module} has ${entries.length} public functions but no page in STD_PAGES`); continue; }
        // `List.find_index` does not mention `List.find`, nor `HashMap.get` `Map.get`: the qualified name stands alone.
        for (const { name } of entries) {
            if (!text.includes(`\`${name}\``) && !new RegExp(`(?<![A-Za-z0-9_])${module}\\.${name}(?![A-Za-z0-9_])`).test(text)) messages.push(`${module}.${name} is not mentioned in ${page}`);
        }
    }
    return messages;
}

// ---- running the checks ----------------------------------------------------------------------------
export const CHECKS = ['cli', 'codes', 'version', 'std'];
export function runChecks(context, compiler, names, referenceRoot = null) {
    const read = (path) => readFileSync(resolve(context.root, path), 'utf8');
    const run = (args) => spawnSync(compiler, args, { cwd: context.root, encoding: 'utf8', maxBuffer: 16 * 1024 * 1024 });
    const refDocs = referenceRoot ? resolve(referenceRoot, 'docs') : null;
    return CHECKS.filter((name) => names.includes(name)).map((name) => {
        if (name === 'cli') {
            const help = run(['--help']);
            if (help.status !== 0) throw new Error(`${compiler} --help failed: ${help.stderr}`);
            const cli = extractCli(help.stdout);
            const pages = { 'README.md': read('README.md') };
            if (refDocs && existsSync(join(refDocs, 'compiler/options.md'))) {
                pages['options.md'] = readFileSync(join(refDocs, 'compiler/options.md'), 'utf8');
            }
            return { name, summary: `${cli.flags.length} flags, ${cli.commands.length} commands, ${cli.variables.length} variables`,
                messages: checkCli(cli, pages) };
        }
        if (name === 'codes') {
            const emitted = emittedCodes(context);
            const pages = { '_docs/language.md': read('_docs/language.md') };
            if (refDocs && existsSync(join(refDocs, 'compiler/diagnostics.md'))) {
                pages['tsuzuri-docs/docs/compiler/diagnostics.md'] = readFileSync(join(refDocs, 'compiler/diagnostics.md'), 'utf8');
            }
            return { name, summary: `${emitted.length} codes`,
                messages: checkCodes(emitted, pages) };
        }
        if (name === 'version') {
            const version = /^version = "(\d+\.\d+\.\d+(?:\+stable\.[1-9]\d*)?)"/m.exec(read('Cargo.toml'))[1];
            const files = ['README.md', ...readdirSync(resolve(context.root, '_docs')).filter((file) => file.endsWith('.md') && file !== 'benchmarks.md' && file !== 'ai-cost.md').map((file) => `_docs/${file}`)];
            const mentions = files.flatMap((file) => versionMentions(read(file)).map((found) => ({ file, version: found })));
            if (refDocs && existsSync(refDocs)) {
                for (const file of walk(refDocs, '.md')) {
                    for (const found of versionMentions(readFileSync(file, 'utf8'))) {
                        mentions.push({ file: `tsuzuri-docs/${relative(referenceRoot, file)}`, version: found });
                    }
                }
            }
            const ver = run(['--version']);
            if (ver.status !== 0) throw new Error(`${compiler} --version failed: ${ver.stderr}`);
            return { name, summary: `${version} (${mentions.length} mentions)`, messages: checkVersion(version, ver.stdout.trim(), mentions) };
        }
        const modules = context.std();
        const functions = Object.values(modules).reduce((sum, entries) => sum + entries.length, 0);
        const moduleCount = Object.values(modules).filter((entries) => entries.length > 0).length;
        if (!refDocs || !existsSync(refDocs)) {
            return { name, summary: `${functions} public functions in ${moduleCount} modules (reference pages live in tsuzuri-docs)`, messages: [] };
        }
        const readPage = (page) => (existsSync(join(refDocs, page)) ? readFileSync(join(refDocs, page), 'utf8') : null);
        const allPages = Object.fromEntries(
            walk(refDocs, '.md')
                .sort()
                .map((file) => [relative(refDocs, file).replace(/\\/g, '/'), readFileSync(file, 'utf8')]),
        );
        const messages = [
            ...checkStd(modules, readPage),
            ...checkStdPages(readPage),
            ...checkStdReferences(allPages, (names) => resolveMissingStdNames(compiler, names)),
        ];
        const bindingsPage = join(refDocs, 'expressions/bindings-and-values.md');
        if (existsSync(bindingsPage)) {
            messages.push(
                ...checkConstStringFunctions(
                    read('_docs/language/01-overview-and-declarations.md'),
                    readFileSync(bindingsPage, 'utf8'),
                    'docs/expressions/bindings-and-values.md',
                ),
            );
        }
        return { name, summary: `${functions} public functions in ${moduleCount} modules`, messages };
    });
}

// ---- command line ----------------------------------------------------------------------------------
const USAGE = 'usage: node scripts/check-cli-docs.mjs [--only cli|codes|version|std]... [--bin PATH] [--reference-dir PATH]';

export function main(argv) {
    const only = [];
    let explicitBin = null;
    let referenceRoot = process.env.TSUZURI_REFERENCE_DIR ? resolve(process.env.TSUZURI_REFERENCE_DIR) : null;
    for (let index = 0; index < argv.length; index += 1) {
        if (argv[index] === '--only' && index + 1 < argv.length) only.push(argv[++index]);
        else if (argv[index] === '--bin' && index + 1 < argv.length) explicitBin = argv[++index];
        else if (argv[index] === '--reference-dir' && index + 1 < argv.length) referenceRoot = resolve(argv[++index]);
        else {
            console.error(`check-cli-docs: unknown option '${argv[index]}'\n${USAGE}`);
            return 2;
        }
    }
    const unknown = only.find((name) => !CHECKS.includes(name));
    if (unknown !== undefined) {
        console.error(`check-cli-docs: unknown check '${unknown}'\n${USAGE}`);
        return 2;
    }
    let compiler;
    try {
        compiler = resolveCompilerBin({ root, explicit: explicitBin, scriptName: 'check-cli-docs' });
    } catch (error) {
        if (error.code === 'ENOENT_COMPILER') {
            console.error(error.message);
            return 2;
        }
        throw error;
    }
    let failed = 0;
    const results = runChecks(createContext({ root, compiler }), compiler, only.length > 0 ? only : CHECKS, referenceRoot);
    for (const result of results) {
        if (result.messages.length === 0) console.log(`ok ${result.name}: ${result.summary}`);
        else {
            failed++;
            for (const message of result.messages) console.error(`FAIL ${result.name}: ${message}`);
        }
    }
    console.log(`check-cli-docs: ${results.length} checks, ${failed} failed`);
    return failed > 0 ? 1 : 0;
}

if (process.argv[1] && resolve(process.argv[1]) === fileURLToPath(import.meta.url)) process.exitCode = main(process.argv.slice(2));
