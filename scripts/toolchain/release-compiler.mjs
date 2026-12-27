// Copies the shared release binaries of a CI run (`.github/actions/release-compiler`: `tsuzuri`, `tz-fast-cc` and the Clang
// launcher) into the directory where `cargo build --release` leaves them, and runs the compiler once:
//   node scripts/toolchain/release-compiler.mjs target/release-compiler target/release
// An artifact download drops the executable bits, so both directories get them back. A missing binary is an error: a job
// that was given no compiler must fail here instead of testing another one.
import { execFileSync } from 'node:child_process';
import { chmodSync, copyFileSync, mkdirSync, statSync } from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

const suffix = process.platform === 'win32' ? '.exe' : '';
export const BINARIES = ['tsuzuri', 'tz-fast-cc', 'tsuzuri-clang'].map(name => `${name}${suffix}`);

export function placeReleaseCompiler(source, destination, execute = execFileSync) {
  for (const name of BINARIES) {
    const file = path.join(source, name);
    if (!statSync(file, { throwIfNoEntry: false })?.isFile()) { throw new Error(`release-compiler: ${file} is missing.`); }
    chmodSync(file, 0o755);
  }
  mkdirSync(destination, { recursive: true });
  // The launcher stays in `source`: scripts/toolchain/bundle.mjs takes it from there.
  for (const name of BINARIES.slice(0, 2)) {
    copyFileSync(path.join(source, name), path.join(destination, name));
    chmodSync(path.join(destination, name), 0o755);
  }
  return execute(path.resolve(destination, BINARIES[0]), ['--version'], { encoding: 'utf8' }).trim();
}

if (process.argv[1] && path.resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  const [source, destination] = process.argv.slice(2);
  if (!source || !destination) {
    console.error('usage: node scripts/toolchain/release-compiler.mjs <source> <destination>');
    process.exit(2);
  }
  console.log(placeReleaseCompiler(source, destination));
}
