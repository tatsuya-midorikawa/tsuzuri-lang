//! Owned values that a function gets and gives back go through the storage of its caller (PR64): an
//! internal function that takes `own S` and returns an `S` (or a tuple with an `S`) of more than 64
//! bytes that needs a drop, leaves the result in the storage of its argument. The convention follows
//! from the type of the function alone, so the direct callers, the adapters of function values and
//! classes, and the units of a split build agree with the definition.
use std::path::{Path, PathBuf};
use std::process::Command;

use tsuzuri::analyze_modules;
use tsuzuri::check::CheckedModule;
use tsuzuri::llvm::{self, DropPlanMode};

const FILES: [(&str, &str); 3] = [
    ("Types.tz", include_str!("fixtures/in_place_abi/Types.tz")),
    (
        "Stepper.tt",
        include_str!("fixtures/in_place_abi/Stepper.tt"),
    ),
    ("Main.tz", include_str!("fixtures/in_place_abi/Main.tz")),
];

fn module() -> CheckedModule {
    analyze_modules(&FILES).unwrap_or_else(|error| panic!("{}: {}", error.code, error.message))
}

fn emit(module: &CheckedModule, wasm: bool, mode: DropPlanMode) -> String {
    let once = || {
        let options = llvm::EmitOptions {
            entry: llvm::Entry::Library,
            wasm,
            wasm_simd128: false,
            debug_output: false,
            runtime_objects: false,
            allocator: llvm::Allocator::System,
            f16: llvm::F16Path::Soft,
        };
        llvm::emit_with_drop_plan(module, options, mode).unwrap()
    };
    let ir = once();
    assert_eq!(ir, once());
    ir
}

/// The text of the definition of `symbol` (without the `@`).
fn definition<'a>(ir: &'a str, symbol: &str) -> &'a str {
    let needle = format!("@{symbol}(");
    let mut start = 0;
    for line in ir.split_inclusive('\n') {
        if line.starts_with("define ") && line.contains(&needle) {
            return &ir[start..start + ir[start..].find("\n}\n").unwrap() + 3];
        }
        start += line.len();
    }
    panic!("no definition of @{symbol}")
}

fn header<'a>(ir: &'a str, symbol: &str) -> &'a str {
    definition(ir, symbol).lines().next().unwrap()
}

/// The parameters of a header: what comes between the parentheses, split at the commas of the top
/// level.
fn parameters(header: &str) -> Vec<&str> {
    let open = header.find('(').unwrap();
    let mut depth = 0;
    let mut start = open + 1;
    let mut found = Vec::new();
    for (at, character) in header.char_indices().skip(open) {
        match character {
            '(' => depth += 1,
            ')' => {
                depth -= 1;
                if depth == 0 {
                    found.push(header[start..at].trim());
                    break;
                }
            }
            ',' if depth == 1 => {
                found.push(header[start..at].trim());
                start = at + 1;
            }
            _ => {}
        }
    }
    found
}

/// The pointers of the parameters that the caller gives the storage of: `ptr noalias ... %argN`,
/// by the numbers of the parameters, and the parameters that are storage for a part of the result,
/// `%tz.outN`.
fn storage(header: &str) -> (Vec<String>, Vec<String>) {
    let (mut arguments, mut outputs) = (Vec::new(), Vec::new());
    for parameter in parameters(header) {
        let name = parameter.rsplit(' ').next().unwrap();
        if !parameter.starts_with("ptr noalias noundef nonnull align ") {
            continue;
        }
        if let Some(number) = name.strip_prefix("%arg") {
            arguments.push(number.to_owned());
        } else if let Some(number) = name.strip_prefix("%tz.out") {
            outputs.push(number.to_owned());
        }
    }
    (arguments, outputs)
}

/// Each function of the fixture that gives a large value back: the pointers of the arguments that
/// come back in their own storage, the storage that the caller makes for the other large parts of
/// the result, and what the function returns beside them.
fn the_functions_of_the_fixture(ir: &str, wasm: bool) {
    let cases: [(&str, &[&str], &[&str], &str); 27] = [
        ("same", &["0"], &[], "void"),
        ("bump", &["0"], &[], "void"),
        ("other", &["1"], &[], "void"),
        ("swap", &["0"], &[], "void"),
        ("trade", &["0", "1"], &[], "void"),
        ("second", &["0", "1"], &[], "void"),
        ("stamp", &["0"], &[], "i64"),
        ("tally", &["0"], &[], "i64"),
        ("spare", &["1"], &["1"], "void"),
        ("made", &[], &["0", "2"], "i64"),
        ("stamp_pit", &["0"], &[], "i64"),
        ("count_up", &["0"], &[], "void"),
        ("trade_places", &["0", "1"], &[], "void"),
        ("rebuild", &["0"], &[], "i64"),
        ("regroup", &["0"], &[], "i64"),
        ("vh", &["0"], &[], "i64"),
        // The functions whose results are made in a `try` or beside a `return`.
        ("parts_made", &[], &["0"], "i64"),
        ("all_made", &[], &["0", "1"], "i64"),
        ("kept_made", &["1"], &["1"], "i64"),
        ("kept_self", &["1"], &["1"], "i64"),
        ("kept_one", &["1"], &[], "void"),
        ("traded_try", &["1", "2"], &[], "void"),
        ("parts_nested", &[], &["0"], "i64"),
        ("parts_loop", &[], &["0"], "i64"),
        ("parts_arm", &[], &["0"], "i64"),
        ("parts_return", &[], &["0"], "i64"),
        ("parts_leave", &[], &["0"], "i64"),
    ];
    for (name, arguments, outputs, returned) in cases {
        let header = header(ir, &format!("tz.fn.Main.{name}"));
        let (found, made) = storage(header);
        assert_eq!(found, arguments, "wasm={wasm} {name}\n{header}");
        assert_eq!(made, outputs, "wasm={wasm} {name}\n{header}");
        assert!(
            header.starts_with(&format!(
                "define internal fastcc {returned} @tz.fn.Main.{name}("
            )),
            "wasm={wasm} {name}\n{header}"
        );
    }
}

#[test]
fn every_function_that_gives_back_a_large_value_has_the_convention_of_its_type() {
    let module = module();
    for wasm in [false, true] {
        the_functions_of_the_fixture(&emit(&module, wasm, DropPlanMode::Static), wasm);
    }
}

/// A new value is made in the storage of an argument that comes back only where that argument has
/// moved as a whole: where the fields that own something have moved one by one, its Copy fields can
/// still be read, and the new value would write over them.
#[test]
fn a_new_value_takes_the_storage_of_an_old_one_only_where_it_has_moved_as_a_whole() {
    let module = module();
    let ir = emit(&module, false, DropPlanMode::Static);
    let slot = "alloca %tz.record.Main.Wide";
    assert!(!definition(&ir, "tz.fn.Main.regroup").contains(slot));
    for name in ["rebuild", "step", "vb", "vc", "vd", "vh"] {
        let body = definition(&ir, &format!("tz.fn.Main.{name}"));
        assert!(body.contains(slot), "{name}\n{body}");
    }
}

/// `off` writes what was written before PR62, and `audit` the code of `static` with its checks: the
/// convention is the one of the static mode only, which keeps every owned aggregate in its slot.
#[test]
fn the_other_modes_keep_the_convention_of_a_value() {
    let module = module();
    for mode in [DropPlanMode::Off, DropPlanMode::Audit] {
        let ir = emit(&module, false, mode);
        let trade = header(&ir, "tz.fn.Main.trade");
        assert!(
            trade.starts_with("define internal fastcc void @tz.fn.Main.trade(ptr noalias nonnull sret({ %tz.record.Main.Duo, %tz.record.Main.Duo }) align 8 %tz.sret, "),
            "{mode:?}\n{trade}"
        );
        let same = header(&ir, "tz.fn.Main.same");
        assert!(
            same.starts_with(
                "define internal fastcc void @tz.fn.Main.same(ptr noalias nonnull sret(%tz.record.Main.Duo) align 8 %tz.sret, ptr noalias noundef nonnull align 8 dereferenceable("
            ),
            "{mode:?}\n{same}"
        );
    }
}

/// The adapters of function values and classes take their arguments and give their results as
/// values, as every caller of a function value expects, and call the function with slots.
#[test]
fn the_adapters_of_function_values_and_classes_convert_to_the_convention_and_back() {
    let module = module();
    for wasm in [false, true] {
        let ir = emit(&module, wasm, DropPlanMode::Static);
        // A closure of `same` (which `by_value` makes) and of the lambdas that call `bump`.
        let adapters: Vec<_> = ir
            .lines()
            .filter(|line| {
                line.starts_with("define internal fastcc %tz.record.Main.Duo @tz.apply.")
            })
            .collect();
        assert!(!adapters.is_empty(), "wasm={wasm}");
        for adapter in adapters {
            let name = adapter
                .split_once('@')
                .and_then(|(_, rest)| rest.split_once('('))
                .unwrap()
                .0;
            let body = definition(&ir, name);
            assert!(
                body.lines().any(
                    |line| line.contains("call fastcc void @tz.fn.") && line.contains("ptr %v")
                ),
                "wasm={wasm}\n{body}"
            );
            assert!(
                body.contains("\n  ret %tz.record.Main.Duo %v"),
                "wasm={wasm}\n{body}"
            );
        }
        // The slot adapters of the instances of `Stepper` take a `Frame` and return one (or a tuple
        // with one) by value, and call the method with a slot.
        for method in ["step", "pair"] {
            let slots: Vec<_> = ir
                .lines()
                .filter(|line| {
                    line.starts_with("define internal ")
                        && line.contains("@\"tz.dyn.slot.Main.$instance.")
                        && line.contains(&format!(".{method}\"("))
                })
                .collect();
            assert_eq!(slots.len(), 2, "wasm={wasm} {method}");
            for slot in slots {
                assert!(
                    slot.contains("%tz.record.Types.Frame %a1)"),
                    "wasm={wasm}\n{slot}"
                );
                let name = slot
                    .split_once("@\"")
                    .unwrap()
                    .1
                    .split_once("\"(")
                    .unwrap()
                    .0;
                let body = definition(&ir, &format!("\"{name}\""));
                assert!(
                    body.lines().any(|line| line.contains("call fastcc ")
                        && line.contains("@tz.fn.Main.$instance.")
                        && line.contains(", ptr %v")),
                    "wasm={wasm}\n{body}"
                );
            }
        }
    }
}

/// A directory of this process that goes away with the test.
struct Scratch(PathBuf);

impl Scratch {
    fn new(name: &str) -> Self {
        let root = std::env::temp_dir().join(format!("tsuzuri-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        Self(root)
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// The fixture writes down the order of its drops and compares the blocks that it allocates and
/// frees, for the four shapes of a function that gives its argument back, for the arguments of every
/// kind, function values, a class, an exception, and for up to 100,000 rounds of a self tail call. It
/// also runs the bodies of `IO` blocks that are called directly (PR66), closures that own what they
/// capture (PR65) and callbacks of `Array.fold` around such functions, the new values that are made in
/// the storage of an argument (the Copy fields of the old value stay readable), and the exceptions
/// that a `try` catches between the parts of a result, and a raise, a `return`, a `break` or a
/// `continue` in a later argument of a call, which drops the arguments that are finished in the
/// reverse order of their making whether they wait in a slot, are values or are locals that the call
/// takes whole. Its expected values were worked out by hand and, for the long loops, the blocks, the
/// new values and the exceptions, with a model of the functions in another language; none of them is
/// the output of a compiler. The same run in the other modes of the drop plan, which pass values as
/// before, has the same results.
#[test]
fn the_same_values_come_back_and_drop_in_the_same_order() {
    let root = Scratch::new("in-place-abi-run");
    for (name, text) in FILES {
        std::fs::write(root.path().join(name), text).unwrap();
    }
    let fast = cfg!(any(target_os = "macos", target_os = "linux"));
    let mut runs = vec![
        ("static", "-O0", vec!["--target", "native"]),
        ("static", "-O3", vec!["--target", "native"]),
        ("static", "-O0", vec!["--target", "wasm32"]),
        ("static", "-O3", vec!["--target", "wasm32"]),
        ("off", "-O0", vec!["--target", "native"]),
        ("audit", "-O3", vec!["--target", "native"]),
    ];
    if fast {
        runs.push(("static", "-O0", vec!["--backend", "fast"]));
    }
    for (mode, level, target) in runs {
        let output = Command::new(env!("CARGO_BIN_EXE_tsuzuri"))
            .args(["test", level])
            .args(&target)
            .arg(root.path())
            .env("TSUZURI_CACHE_DIR", root.path().join("cache"))
            .env("TSUZURI_DROP_PLAN", mode)
            .output()
            .unwrap();
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(
            output.status.success() && stdout.contains("30 passed; 0 failed"),
            "{mode} {level} {target:?}\n{stdout}\n{}",
            String::from_utf8_lossy(&output.stderr)
        );
    }
}

/// PR80: assigning the result of an in-place convention call (or pipe chain) back to the same
/// static mutable local lends its slot directly with zero whole-value `llvm.memcpy`, including
/// for large `SmallVec<i64, 1024>` values, while `-g` keeps the non-lending lowering.
#[test]
fn assign_back_lends_slot_without_whole_value_memcpy() {
    let module = module();
    for wasm in [false, true] {
        let ir = emit(&module, wasm, DropPlanMode::Static);
        for name in [
            "assign_back_loop",
            "assign_back_pipe",
            "assign_back_read_first",
        ] {
            let body = definition(&ir, &format!("tz.fn.Main.{name}"));
            assert!(
                !body.contains("llvm.memcpy"),
                "wasm={wasm} {name} should not emit whole-value memcpy:\n{body}"
            );
        }
    }

    let source = r#"
def owned :: own SmallVec<i64, 1024> -> own i64 -> i64 = \start count ->
    let mut v = start
    for i in 0 ..< count do v = SmallVec.set (i % 3) i v
    deref (SmallVec.at 0 (ref v))

def chained :: own SmallVec<i64, 1024> -> own i64 -> i64 = \start count ->
    let mut v = start
    for i in 0 ..< count do v = v |> SmallVec.set (i % 3) i |> SmallVec.set 1 i
    deref (SmallVec.at 0 (ref v))

def main :: unit -> i32 = \() ->
    let a: SmallVec<i64, 1024> = SmallVec.of_array [1, 2, 3]
    let b: SmallVec<i64, 1024> = SmallVec.of_array [1, 2, 3]
    IO.puts $"{owned a 10} {chained b 10}"
    0
"#;
    let checked = analyze_modules(&[("Main.tz", source)])
        .unwrap_or_else(|error| panic!("{}: {}", error.code, error.message));
    let ir = emit(&checked, false, DropPlanMode::Static);
    for name in ["owned", "chained"] {
        let body = definition(&ir, &format!("tz.fn.Main.{name}"));
        assert!(
            !body.contains("llvm.memcpy"),
            "{name} should update SmallVec<i64, 1024> in place without llvm.memcpy:\n{body}"
        );
    }

    // `-g` disables slot handoff and still runs the assign-back test with identical drop order.
    let root = Scratch::new("in-place-abi-debug");
    for (name, text) in FILES {
        std::fs::write(root.path().join(name), text).unwrap();
    }
    let runner = root.path().join("runner");
    let build = Command::new(env!("CARGO_BIN_EXE_tsuzuri"))
        .args([
            "test", "-O0", "-g", "--index", "29", "--target", "native", "-o",
        ])
        .arg(&runner)
        .arg(root.path())
        .env("TSUZURI_CACHE_DIR", root.path().join("cache"))
        .output()
        .unwrap();
    assert!(
        build.status.success(),
        "-O0 -g build\n{}\n{}",
        String::from_utf8_lossy(&build.stdout),
        String::from_utf8_lossy(&build.stderr)
    );
    let output = Command::new(&runner).arg("0").output().unwrap();
    assert!(
        output.status.success(),
        "-O0 -g run\n{}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}

/// PM38 (FP-F01, FP-F02, FP-F04, FP-F07, FP-F08): IR contracts for `Array.fold` slot pinning,
/// union-return (`Result<S, E>` / `Maybe<S>`) in-place ABI, dead-local record reconstruction vs
/// live `Copy`-field preservation, vacant-slot `sret` forwarding, and large `Copy` `sret` direct
/// construction.
#[test]
fn pm38_in_place_extensions_ir_contracts() {
    let source = r#"
record Big { a: Vec<i64>, b: Vec<i64>, c: Vec<i64>, d: Vec<i64>, mark: i64, pad: [i64; 4] }
record BigCopy { tag: i64, words: [i64; 40] }

@inline(never)
def make_big :: own i64 -> Big = \k ->
    Big { a: Vec.of_array [k], b: Vec.of_array [k + 1], c: Vec.of_array [k + 2], d: Vec.of_array [k + 3], mark: k * 10, pad: [k, k + 1, k + 2, k + 3] }

@inline(never)
def sink_big :: own Big -> i64 = \s -> s.mark + s.a[0]

@inline(never)
def bump :: own i64 -> own Big -> Big = \v s -> { s with mark = s.mark + v }

// FP-F01: Array.fold with both direct call and inline record-with lambda.
def fold_call :: ref [i64] -> i64 = \xs ->
    let s = Array.fold (\s v -> bump v s) (make_big 1) xs
    s.mark

def fold_with :: ref [i64] -> i64 = \xs ->
    let s = Array.fold (\s v -> { s with mark = s.mark + v }) (make_big 1) xs
    s.mark

// FP-F02: Result<Big, string> and Maybe<Big> in-place union convention + self-tail + Result.bind.
@inline(never)
def step_res :: own i64 -> own Big -> Result<Big, string> = \v s ->
    if v == 1 then Result.Error "stop" else Result.Ok ({ s with mark = s.mark + v })

@inline(never)
def step_opt :: own i64 -> own Big -> Maybe<Big> = \v s ->
    if v == 1 then Maybe.None else Maybe.Some ({ s with mark = s.mark + v })

def rec res_rec :: ref [i64] -> own i64 -> own Big -> Result<Big, string> = \xs i s ->
    if i >= xs.length then Result.Ok s
    else
        match step_res xs[i] s with
        | Result.Error e -> Result.Error e
        | Result.Ok s2 -> res_rec xs (i + 1) s2

def rec opt_rec :: ref [i64] -> own i64 -> own Big -> Maybe<Big> = \xs i s ->
    if i >= xs.length then Maybe.Some s
    else
        match step_opt xs[i] s with
        | Maybe.None -> Maybe.None
        | Maybe.Some s2 -> opt_rec xs (i + 1) s2

def res_fold :: ref [i64] -> i64 = \xs ->
    match Array.fold (\acc v -> Result.bind (step_res v) acc) (Result.Ok (make_big 1)) xs with
    | Result.Error _ -> -1
    | Result.Ok s -> s.mark

// FP-F04: dead-local record reconstruction reuses slot; live Copy field read preserves old slot.
@inline(never)
def rebuild_dead :: own Big -> Big = \s ->
    let next = Big { a: s.a, b: s.b, c: s.c, d: s.d, mark: s.mark + 1, pad: s.pad }
    next

@inline(never)
def rebuild_dead_swap :: own Big -> Big = \s ->
    let next = Big { a: s.b, b: s.a, c: s.c, d: s.d, mark: s.mark + 1, pad: s.pad }
    next

@inline(never)
def rebuild_loop :: ref [i64] -> own Big -> Big = \xs start ->
    let mut s = start
    for v in xs do
        s = Big { a: s.a, b: s.b, c: s.c, d: s.d, mark: s.mark + v, pad: s.pad }
    s

@inline(never)
def rebuild_live_copy :: own Big -> (Big * i64) = \s ->
    let next = Big { a: s.a, b: s.b, c: s.c, d: s.d, mark: 999, pad: [9, 9, 9, 9] }
    (next, s.mark + s.pad[2])

// FP-F07: vacant parameter slot receives direct sret call without temporary alloca/memcpy.
@inline(never)
def replace_after_move :: own Big -> Big = \s ->
    let n = sink_big s
    make_big n

// FP-F08: >256 B Copy record constructed directly into sret through branches.
@inline(never)
def build_big_copy :: own bool -> own i64 -> BigCopy = \c k ->
    if c then BigCopy { tag: k, words: FixedArray.init (\i -> i + k) }
    else BigCopy { tag: k + 1, words: FixedArray.init (\i -> i - k) }

def main :: unit -> i32 = \() ->
    let xs = [2, 3, 4]
    let a = fold_call (ref xs) + fold_with (ref xs) + res_fold (ref xs)
    let b = match res_rec (ref xs) 0 (make_big 1) with | Result.Ok s -> s.mark | Result.Error _ -> 0
    let c = match opt_rec (ref xs) 0 (make_big 1) with | Maybe.Some s -> s.mark | Maybe.None -> 0
    let d = (rebuild_dead (make_big 2)).mark + (rebuild_dead_swap (make_big 3)).mark
    let e = (rebuild_loop (ref xs) (make_big 1)).mark
    let (f_big, f_old) = rebuild_live_copy (make_big 5)
    let g = (replace_after_move (make_big 4)).mark
    let h = (build_big_copy true 7).tag
    IO.puts $"{a + b + c + d + e + f_big.mark + f_old + g + h}"
    0
"#;
    let checked = analyze_modules(&[("Main.tz", source)])
        .unwrap_or_else(|error| panic!("{}: {}", error.code, error.message));
    for wasm in [false, true] {
        let ir = emit(&checked, wasm, DropPlanMode::Static);

        // FP-F02: signatures of step_res, step_opt, res_rec, opt_rec have union in-place ABI (no sret).
        let step_res_head = header(&ir, "tz.fn.Main.step_res");
        assert!(
            step_res_head.starts_with(
                "define internal fastcc { i1, %tz.string } @tz.fn.Main.step_res(i64 noundef %arg0, ptr noalias noundef nonnull align 8 dereferenceable("
            ),
            "wasm={wasm}\n{step_res_head}"
        );
        let step_opt_head = header(&ir, "tz.fn.Main.step_opt");
        assert!(
            step_opt_head.starts_with(
                "define internal fastcc i32 @tz.fn.Main.step_opt(i64 noundef %arg0, ptr noalias noundef nonnull align 8 dereferenceable("
            ),
            "wasm={wasm}\n{step_opt_head}"
        );
        for name in ["res_rec", "opt_rec"] {
            let body = definition(&ir, &format!("tz.fn.Main.{name}"));
            assert!(
                !body.contains("llvm.memcpy") && !body.contains("load %tz.record.Main.Big"),
                "wasm={wasm} {name} should not copy Big across iterations:\n{body}"
            );
        }

        // FP-F01: specialized Array.fold loops and Result.bind worker emit zero llvm.memcpy.
        for name in ["fold_call", "fold_with", "res_fold"] {
            let caller = definition(&ir, &format!("tz.fn.Main.{name}"));
            let spec_sym = caller
                .split("@tz.specialized.")
                .nth(1)
                .and_then(|rest| rest.split('(').next())
                .unwrap_or_else(|| panic!("no specialized fold called from {name}:\n{caller}"));
            let spec_body = definition(&ir, &format!("tz.specialized.{spec_sym}"));
            assert!(
                !spec_body.contains("llvm.memcpy"),
                "wasm={wasm} {name} specialized fold @tz.specialized.{spec_sym} should have zero memcpy:\n{spec_body}"
            );
        }

        // FP-F04: dead-local record reconstructions reuse slot with zero alloca/memcpy;
        // live Copy-field read keeps a distinct alloca so old Copy fields stay intact.
        for name in ["rebuild_dead", "rebuild_dead_swap", "rebuild_loop"] {
            let body = definition(&ir, &format!("tz.fn.Main.{name}"));
            assert!(
                !body.contains("alloca %tz.record.Main.Big") && !body.contains("llvm.memcpy"),
                "wasm={wasm} {name} should reuse dead slot without alloca or memcpy:\n{body}"
            );
        }
        let live_body = definition(&ir, "tz.fn.Main.rebuild_live_copy");
        assert!(
            live_body.contains("alloca %tz.record.Main.Big"),
            "wasm={wasm} rebuild_live_copy must preserve old Copy fields in separate slot:\n{live_body}"
        );

        // FP-F07: vacant parameter slot receives direct sret write from make_big.
        let replace_body = definition(&ir, "tz.fn.Main.replace_after_move");
        assert!(
            !replace_body.contains("alloca %tz.record.Main.Big")
                && !replace_body.contains("llvm.memcpy"),
            "wasm={wasm} replace_after_move should write make_big directly into %arg0:\n{replace_body}"
        );

        // FP-F08: >256 B Copy record constructed directly into %tz.sret across branches.
        let copy_body = definition(&ir, "tz.fn.Main.build_big_copy");
        assert!(
            !copy_body.contains("store %tz.record.Main.BigCopy "),
            "wasm={wasm} build_big_copy should write fields directly into %tz.sret:\n{copy_body}"
        );
    }
}

/// PM38 end-to-end runtime verification across native/wasm32, -O0/-O3, and static/off/audit
/// modes: exact drop ordering, zero leaks (`allocs == frees`), no double-frees on `Error`/`None`,
/// caller slot preservation on `Error` and live `Copy` field reads, and closure adapters.
#[test]
fn pm38_in_place_extensions_runtime_and_drop_order() {
    let source = r#"
record Token { digit: i64, log: Arc<Atomic<i64>> }
instance Drop<Token> {
    fn drop token =
        let log = Arc.get (ref token.log)
        Atomic.store log ((Atomic.load log * 10 + token.digit) % 1000000007)
}

record Big { a: Vec<Token>, b: Vec<Token>, c: Vec<i64>, d: Vec<i64>, mark: i64, pad: [i64; 4] }

def new_log :: unit -> Arc<Atomic<i64>> = \() -> Arc.new (Atomic.create 0)
def big :: ref Arc<Atomic<i64>> -> own i64 -> Big = \log k ->
    Big {
        a: Vec.push_owned (Token { digit: k, log: Arc.share log }) (Vec.empty()),
        b: Vec.push_owned (Token { digit: k + 1, log: Arc.share log }) (Vec.empty()),
        c: Vec.of_array [k],
        d: Vec.of_array [k + 2],
        mark: k * 100,
        pad: [k, k + 1, k + 2, k + 3],
    }

@inline(never)
def bump :: own i64 -> own Big -> Big = \v s -> { s with mark = s.mark + v }

@inline(never)
def step_res :: own i64 -> own Big -> Result<Big, string> = \v s ->
    if v == 1 then Result.Error $"err:{s.mark}" else Result.Ok ({ s with mark = s.mark + v })

@inline(never)
def step_opt :: own i64 -> own Big -> Maybe<Big> = \v s ->
    if v == 1 then Maybe.None else Maybe.Some ({ s with mark = s.mark + v })

def rec res_rec :: ref [i64] -> own i64 -> own Big -> Result<Big, string> = \xs i s ->
    if i >= xs.length then Result.Ok s
    else
        match step_res xs[i] s with
        | Result.Error e -> Result.Error e
        | Result.Ok s2 -> res_rec xs (i + 1) s2

def rec opt_rec :: ref [i64] -> own i64 -> own Big -> Maybe<Big> = \xs i s ->
    if i >= xs.length then Maybe.Some s
    else
        match step_opt xs[i] s with
        | Maybe.None -> Maybe.None
        | Maybe.Some s2 -> opt_rec xs (i + 1) s2

@inline(never)
def rebuild_dead :: own Big -> Big = \s ->
    let next = Big { a: s.a, b: s.b, c: s.c, d: s.d, mark: s.mark + 7, pad: s.pad }
    next

@inline(never)
def rebuild_dead_swap :: own Big -> Big = \s ->
    let next = Big { a: s.b, b: s.a, c: s.c, d: s.d, mark: s.mark + 3, pad: s.pad }
    next

@inline(never)
def rebuild_live_copy :: own Big -> (Big * i64) = \s ->
    let next = Big { a: s.a, b: s.b, c: s.c, d: s.d, mark: 999, pad: [9, 9, 9, 9] }
    (next, s.mark * 10 + s.pad[2])

@inline(never)
def rebuild_live_borrow :: own Big -> (Big * i64) = \s ->
    let r = ref s.mark
    let next = Big { a: s.a, b: s.b, c: s.c, d: s.d, mark: 888, pad: [8, 8, 8, 8] }
    (next, deref r)

@inline(never)
def rebuild_loop :: ref [i64] -> own Big -> Big = \xs start ->
    let mut s = start
    for v in xs do
        s = Big { a: s.a, b: s.b, c: s.c, d: s.d, mark: s.mark + v, pad: s.pad }
    s

@inline(never)
def sink_big :: own Big -> i64 = \s -> s.mark + s.c[0]

@inline(never)
def replace_after_move :: ref Arc<Atomic<i64>> -> own Big -> Big = \log s ->
    let _ = sink_big s
    big log 5

def apply_res :: (i64 -> Big -> Result<Big, string>) -> own i64 -> own Big -> Result<Big, string> = \f v s -> f v s

def check :: own i64 -> own i64 -> own (ref Arc<Atomic<i64>> -> i64) -> unit = \expected order scenario ->
    let log = new_log ()
    let start = Alloc.snapshot ()
    let actual = scenario (ref log)
    let used = Alloc.since start
    let drops = Atomic.load (Arc.get (ref log))
    if actual != expected || drops != order || used.allocs != used.frees then
        Debug.print $"actual {actual}/{expected} drops {drops}/{order} allocs {used.allocs} frees {used.frees}"
    assert (actual == expected && drops == order && used.allocs == used.frees)

test "FP-F01 fold slot pinning" =
    check 109 12 (\log ->
        let xs = [2, 3, 4]
        (Array.fold (\s v -> bump v s) (big log 1) (ref xs)).mark)
    check 109 12 (\log ->
        let xs = [2, 3, 4]
        (Array.fold (\s v -> { s with mark = s.mark + v }) (big log 1) (ref xs)).mark)

test "FP-F02 union return Result and Maybe ok, error, closure, and fold" =
    check 109 12 (\log ->
        let xs = [2, 3, 4]
        match res_rec (ref xs) 0 (big log 1) with | Result.Ok s -> s.mark | Result.Error _ -> -1)
    check 102 12 (\log ->
        let xs = [2, 1, 4]
        match res_rec (ref xs) 0 (big log 1) with
        | Result.Ok _ -> -1
        | Result.Error msg -> if msg == "err:102" then 102 else -2)
    check 109 12 (\log ->
        let xs = [2, 3, 4]
        match opt_rec (ref xs) 0 (big log 1) with | Maybe.Some s -> s.mark | Maybe.None -> -1)
    check 0 12 (\log ->
        let xs = [2, 1, 4]
        match opt_rec (ref xs) 0 (big log 1) with | Maybe.Some _ -> -1 | Maybe.None -> 0)
    check 109 12 (\log ->
        let xs = [2, 3, 4]
        match Array.fold (\acc v -> Result.bind (step_res v) acc) (Result.Ok (big log 1)) (ref xs) with
        | Result.Ok s -> s.mark
        | Result.Error _ -> -1)
    check 102 12 (\log ->
        let xs = [2, 1, 4]
        match Array.fold (\acc v -> Result.bind (step_res v) acc) (Result.Ok (big log 1)) (ref xs) with
        | Result.Ok _ -> -1
        | Result.Error msg -> if msg == "err:102" then 102 else -2)
    check 105 12 (\log ->
        match apply_res step_res 5 (big log 1) with | Result.Ok s -> s.mark | Result.Error _ -> -1)
    check 100 12 (\log ->
        match apply_res step_res 1 (big log 1) with
        | Result.Ok _ -> -1
        | Result.Error msg -> if msg == "err:100" then 100 else -2)
    check 410 23 (\log ->
        match step_res 5 (big log 2) with
        | Result.Ok (Big { mark: m } as s) -> m + s.mark
        | Result.Error _ -> -1)

test "FP-F04 dead vs live-Copy-field record reconstruction" =
    check 207 23 (\log -> (rebuild_dead (big log 2)).mark)
    check 203 32 (\log -> (rebuild_dead_swap (big log 2)).mark)
    check 9993005 34 (\log ->
        let (next, old) = rebuild_live_copy (big log 3)
        next.mark * 10000 + old)
    check 8880400 45 (\log ->
        let (next, old) = rebuild_live_borrow (big log 4)
        next.mark * 10000 + old)
    check 109 12 (\log ->
        let xs = [2, 3, 4]
        (rebuild_loop (ref xs) (big log 1)).mark)

test "FP-F07 vacant slot direct sret replacement" =
    check 500 1256 (\log -> (replace_after_move log (big log 1)).mark)
"#;
    let root = Scratch::new("pm38-in-place-run");
    std::fs::write(root.path().join("Main.tz"), source).unwrap();
    let runs = [
        ("static", "-O0", vec!["--target", "native"]),
        ("static", "-O3", vec!["--target", "native"]),
        ("static", "-O0", vec!["--target", "wasm32"]),
        ("static", "-O3", vec!["--target", "wasm32"]),
        ("off", "-O0", vec!["--target", "native"]),
        ("audit", "-O3", vec!["--target", "native"]),
    ];
    for (mode, level, target) in runs {
        let output = Command::new(env!("CARGO_BIN_EXE_tsuzuri"))
            .args(["test", level])
            .args(&target)
            .arg(root.path())
            .env("TSUZURI_CACHE_DIR", root.path().join("cache"))
            .env("TSUZURI_DROP_PLAN", mode)
            .output()
            .unwrap();
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(
            output.status.success() && stdout.contains("4 passed; 0 failed"),
            "{mode} {level} {target:?}\n{stdout}\n{}",
            String::from_utf8_lossy(&output.stderr)
        );
    }
}
