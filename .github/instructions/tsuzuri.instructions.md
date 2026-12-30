---
name: TsuzuriCodingGuidelines
description: "Use these instructions when writing, reviewing, or refactoring Tsuzuri code (.tz, .tt, .tc): Linux kernel coding style adapted for Tsuzuri, functional programming idioms, ownership/performance rules, and canonical all-lowercase short literal suffixes."
applyTo: "**/*.tz,**/*.tt,**/*.tc"
---

# Tsuzuri Coding Guidelines

Tsuzuri is a statically typed, ownership-based (no GC), functional-first language compiled via LLVM to native code and WebAssembly. Do not guess syntax or standard-library names from F#, OCaml, Rust, or Haskell.

## 1. Verify with Tsuzuri Tools First
- Call `#tsuzuriGuide` (or run `tsuzuri guide`) before writing unfamiliar syntax or stdlib calls, and use `#tsuzuriFind`, `#tsuzuriSearch`, or `#tsuzuriSymbol` to look up signatures and ownership conventions.
- Run `#tsuzuriCheck` (or `tsuzuri check . --json`) after edits and fix the first diagnostic before chasing cascading errors; call `#tsuzuriExplain` on unfamiliar diagnostic codes.
- Never invent types or functions: `u8`, `u64`, `usize`, `String`, `Option`, `else if` on a new line, `pair.0`, and `Vec.empty ()` with a space are invalid; write `i8u`, `i64u`, `i64`, `string`, `Maybe<'a>`, `elif`, tuple pattern matching, and `Vec.empty()`.

## 2. Linux Kernel Coding Style for Tsuzuri
- **Indentation and nesting**: format with 4 spaces (`tsuzuri fmt`), keep control nesting to at most 3 levels (flatten with `let!`, early `return`, guard clauses, or small helper functions), put one statement or binding per line, and separate top-level declarations with one blank line.
- **Line width and string literals**: target 80 columns (up to 100 columns for type signatures), and never split user-facing display or error string literals across lines so they remain searchable with `grep`.
- **Canonical declaration and branch forms**: write functions as `def name :: Type = \args ->` (or `pure def`, `io def`, `const def`) followed by a 4-space indented block; align `|` with `match`; use `if ... then ... elif ... then ... else ...`; keep functions short (~48 lines, 5-10 local bindings).
- **Comments, aliases, and attributes**: write top `///` doc comments stating *what* and *why* rather than inline *how* comments; avoid trivial wrapper `type` aliases; do not place `@inline` on functions longer than 3 lines without measured evidence.
- **Concise naming without module duplication**: use `UPPER_SNAKE_CASE` for `const` values (`const def` functions stay `snake_case`), choose concise C-style `snake_case` function names (`stat`, `parse`, `blit`), and never repeat the module or target type name in `Module.fn` (`Dir.make` not `Dir.mkdir`, `ByteWriter.u8` not `ByteWriter.write_byte`, `ZString.str` not `ZString.to_string`).

## 3. Functional Programming and Ownership Idioms
- **Purity and immutability by default**: prefer `pure def`, immutable `let` bindings, and algebraic data types (`record`, `union`) with exhaustive `match` (`E1021`). Confine `let mut` to tight local loops or builders when in-place updates avoid allocation, while keeping the outer signature pure.
- **Errors as values**: return `bool` from predicates, `Maybe<'a>` (`Some x` / `None`) for optional values, and `Result<'a, 'e>` (`Ok x` / `Error e`) for recoverable failures. Chain fallible operations flatly with `let! x = expr` and `return v`; avoid sentinel numbers and unchecked `Maybe.get`.
- **Pipelines, composition, and subject-last parameter order**: stdlib transformations take the subject last (`Array.map f xs`, `Map.insert k v m`, `String.sub first count text`) so `xs |> Array.filter p |> Array.map f` and `f >> g` compose naturally. Put the subject parameter last in new pure/collection functions too (resource handles such as `File`, `Net`, `Mutex`, `Channel`, `Rc`, and `Arc` take the handle first).
- **Ownership and linear-time algorithms**: plain non-`Copy` parameters borrow (`ref T`); use `own T` only when consuming, storing, or returning ownership, and `ref mut T` / `mut T` for in-place writes. Never copy arrays (`O(n)`) just to silence `E1012` or `E1014`, and avoid `O(n^2)` repeated `Array.append` or string concatenation inside loops/`fold`/recursion and `List.item i xs` index loops — use `Array.fold`, `List.fold`, lazy `Seq`, `Vec` (`Vec.push` + `Vec.to_array`), or `String.join` / `String.concat`.
- **Omit call-site `ref` and `ref mut` unless strictly required**: when a parameter type is `ref T`, `ref mut T`, `mut T`, or `ref mut [T..]`, Tsuzuri borrows call arguments automatically (`f x`, `bump x`, `Array.copy xs`, `Array.sort_mut xs`, `Parse.parse "42"`, `Rc.share rc`). Do not write redundant `f (ref x)`, `f ref x`, or `bump (ref mut x)`. Write explicit `ref` / `ref mut` only where required: subrange or view indexing (`ref xs[a..b]`, `ref mut xs[a..b]`, `ref t[[...]]`, `ref g[h1, h2]`, non-`Copy` element borrow `ref xs[i]`), non-call bindings or constructors (`let r = ref x`), or passing a reference to an unconstrained type-variable parameter `'a`.

## 4. Numeric Literals: Canonical All-Lowercase Short Suffixes Only
- **Omit suffixes when context already fixes the type**: when a type annotation, function parameter/return type, array element type, or binary operand determines the type, write unsuffixed literals (`const XS: [i16u] = [3, 4]`, `let price: d64 = 1200`). Unconstrained literals default to `i32` and `f64`.
- **Use canonical all-lowercase short suffixes when the literal must fix the type**:
  - Signed integers: `y` (`i8` / `sbyte`), `s` (`i16`), `i` (`i32`), `il` (`i64`), `q` (`i128`)
  - Unsigned integers: `uy` (`i8u` / `byte` / `ubyte`), `us` (`i16u`), `u` (`i32u`), `ul` (`i64u`), `uq` (`i128u`)
  - Arbitrary-precision integer: `n` (`bigint`)
  - Binary floats: `hf` (`f16`), `f` (`f32`), `lf` (`f64`), `qf` (`f128`)
  - Decimal floats: `hm` (`d32`), `m` (`d64`), `qm` (`d128`)
  - Fixed-width rationals: `r` (`r64`), `qr` (`r128`)
  - Decimal fixed-point: `fx` (`12.50fx`, `1200fx2` for `fix64<2>`, scale `0..=18`) and `qfx` (`12.50qfx`, `1qfx38` for `fix128<38>`, scale `0..=38`)
- **Never use full type-name or alias suffixes**: full type-name suffixes (`10i8`, `10i8u`, `3i16u`, `5i64`, `1.5f32`, `1200d64`, `0.1r64`), alias suffixes (`10sbyte`, `10byte`, `10ubyte`), and legacy non-canonical suffixes (`iq`, `I`) will be removed in a future release and must not be used (`tsuzuri fmt` normalizes existing code to canonical lowercase short suffixes).
