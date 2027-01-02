// Shared compiler binary resolver for documentation and conformance scripts (GE33).
// Never invokes `cargo`: either uses the caller's explicit path / `TSUZURI_BIN`, or selects
// whichever of `target/debug/tsuzuri` and `target/release/tsuzuri` exists (or is newer).

import { existsSync, readdirSync, statSync } from 'node:fs';
import { extname, join, relative, resolve } from 'node:path';

const ROOT_FILES = ['Cargo.toml', 'build.rs'];
const SOURCE_EXTENSIONS = new Set(['.rs', '.c', '.h', '.ll', '.tz', '.tc', '.tt', '.part']);
const GUIDE_EXTENSIONS = new Set(['.md', '.tmpl']);
const SOURCE_DIRS = [
    { dir: 'src', extensions: SOURCE_EXTENSIONS },
    { dir: 'crates', extensions: SOURCE_EXTENSIONS },
    { dir: 'std', extensions: SOURCE_EXTENSIONS },
    { dir: 'guide', extensions: GUIDE_EXTENSIONS },
];
const SKIP_DIRS = new Set(['target', 'node_modules', '.git']);

function isTrackedSource(name, extensions) {
    return name === 'Cargo.toml' || extensions.has(extname(name));
}

/** Returns `{ path, mtimeMs }` for the newest compiler/stdlib/guide source file under `root`, or `null`. */
export function newestSourceMtime(root) {
    let newest = null;
    const visitFile = (filePath) => {
        let stat;
        try {
            stat = statSync(filePath);
        } catch {
            return;
        }
        if (newest === null || stat.mtimeMs > newest.mtimeMs) {
            newest = { path: filePath, mtimeMs: stat.mtimeMs };
        }
    };
    const walk = (directory, extensions) => {
        let entries;
        try {
            entries = readdirSync(directory, { withFileTypes: true });
        } catch {
            return;
        }
        for (const entry of entries) {
            const full = join(directory, entry.name);
            if (entry.isDirectory()) {
                if (!SKIP_DIRS.has(entry.name)) walk(full, extensions);
            } else if (entry.isFile() && isTrackedSource(entry.name, extensions)) {
                visitFile(full);
            }
        }
    };
    for (const file of ROOT_FILES) {
        const full = join(root, file);
        if (existsSync(full)) visitFile(full);
    }
    for (const { dir, extensions } of SOURCE_DIRS) {
        const full = join(root, dir);
        if (existsSync(full)) walk(full, extensions);
    }
    return newest;
}

/** Emits one warning line to `stderr` when `compiler` is older than the newest source file under `root`. */
export function warnIfCompilerStale(compiler, root, { scriptName = 'tsuzuri', stderr = process.stderr } = {}) {
    let binStat;
    try {
        binStat = statSync(compiler);
    } catch {
        return false;
    }
    const newest = newestSourceMtime(root);
    if (!newest || binStat.mtimeMs >= newest.mtimeMs) return false;
    const rel = relative(root, newest.path).replaceAll('\\', '/');
    stderr.write(
        `${scriptName}: warning: compiler ${compiler} (${new Date(binStat.mtimeMs).toISOString()}) is older than source ${rel} (${new Date(newest.mtimeMs).toISOString()})\n`,
    );
    return true;
}

function missingCompilerError(message) {
    const error = new Error(message);
    error.code = 'ENOENT_COMPILER';
    return error;
}

/**
 * Resolves the Tsuzuri compiler binary path.
 * - Explicit `--bin`/positional arg or `TSUZURI_BIN`: used directly with no auto-selection line.
 * - Otherwise: checks `target/debug/tsuzuri` and `target/release/tsuzuri` (`.exe` on win32), picks
 *   whichever exists (or the newer `mtimeMs` when both exist), and logs one line to `stderr`.
 * - Always warns (without changing exit code) when the resolved binary is older than repository sources.
 */
export function resolveCompilerBin({
    root,
    explicit = null,
    env = process.env,
    scriptName = 'tsuzuri',
    stderr = process.stderr,
    checkStale = true,
    platform = process.platform,
}) {
    const given = explicit || env.TSUZURI_BIN || null;
    let compiler;
    if (given) {
        compiler = resolve(given);
        if (!existsSync(compiler)) {
            throw missingCompilerError(`${scriptName}: compiler not found: ${compiler}`);
        }
    } else {
        const exe = platform === 'win32' ? 'tsuzuri.exe' : 'tsuzuri';
        const debugBin = join(root, 'target', 'debug', exe);
        const releaseBin = join(root, 'target', 'release', exe);
        const debugStat = existsSync(debugBin) ? statSync(debugBin) : null;
        const releaseStat = existsSync(releaseBin) ? statSync(releaseBin) : null;
        if (!debugStat && !releaseStat) {
            throw missingCompilerError(
                `${scriptName}: compiler not found (checked ${debugBin} and ${releaseBin}); build with 'cargo build' or set TSUZURI_BIN`,
            );
        }
        if (debugStat && releaseStat) {
            compiler = debugStat.mtimeMs >= releaseStat.mtimeMs ? debugBin : releaseBin;
        } else {
            compiler = debugStat ? debugBin : releaseBin;
        }
        stderr.write(`${scriptName}: using compiler ${compiler}\n`);
    }
    if (checkStale) {
        warnIfCompilerStale(compiler, root, { scriptName, stderr });
    }
    return compiler;
}
