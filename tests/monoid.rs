//! `Monoid`, `Monoids` and the float-instance rejection E1039 (F15 Phase 1).

use std::process::{Command, Output};

use tsuzuri::{analyze, analyze_modules, llvm};

const MEAN: &str = r#"record Mean { total: f64, count: i64 }
instance Monoid<Mean> {
    let empty = \() -> Mean { total: 0.0, count: 0 }
    fn combine left right = Mean { total: left.total + right.total, count: left.count + right.count }
}
"#;

const PAIR: &str = r#"record Pair { left: i64, right: f32 }
instance Monoid<Pair> {
    let empty = \() -> Pair { left: 0, right: 0.0 }
    fn combine left right = Pair { left: left.left + right.left, right: left.right + right.right }
}
"#;

const OPTIONAL: &str = r#"record Optional { value: Maybe<f64> }
instance Monoid<Optional> {
    let empty = \() -> Optional { value: Maybe.None }
    fn combine _left right = right
}
"#;

const MONEY: &str = r#"record Money { amount: d64 }
instance Monoid<Money> {
    let empty = \() -> Money { amount: 0.0m }
    fn combine left right = Money { amount: left.amount + right.amount }
}
"#;

const LANES: &str = r#"record Lanes { value: f32x4 }
instance Monoid<Lanes> {
    let empty = \() -> Lanes { value: Simd.splat 0.0f32 }
    fn combine left right = Lanes { value: left.value + right.value }
}
"#;

const FIXED: &str = r#"record Fixed { micros: i64 }
instance Monoid<Fixed> {
    let empty = \() -> Fixed { micros: 0 }
    fn combine left right = Fixed { micros: left.micros + right.micros }
}
"#;

fn e1039_message(ty: &str) -> String {
    format!(
        "no Monoid instance for {ty}: it holds a floating-point number, whose operations are not associative, so Parallel.fold could differ from Array.fold_monoid; accumulate in integers (fixed point) or use Parallel.sum for a documented order"
    )
}

fn emits(source: &str) {
    let module = analyze(source).unwrap_or_else(|error| {
        panic!("{source}\n{}: {}", error.code, error.message);
    });
    for wasm in [false, true] {
        let ir = llvm::emit_target(&module, llvm::Entry::Library, wasm).unwrap();
        assert_eq!(
            ir,
            llvm::emit_target(&module, llvm::Entry::Library, wasm).unwrap(),
            "{source}: IR is deterministic"
        );
    }
}

#[test]
fn float_monoids_are_rejected_where_they_are_used() {
    let cases = [
        (format!("{MEAN}let means = [Mean {{ total: 1.5, count: 1 }}]\nlet total = Array.fold_monoid (ref means)\ntotal.count"), "Main.Mean", "Array.fold_monoid"),
        (format!("{PAIR}let values = [Pair {{ left: 1, right: 1.0 }}]\nlet total = Parallel.fold (ref values)\ntotal.left"), "Main.Pair", "Parallel.fold"),
        (format!("{OPTIONAL}let values = [Optional {{ value: Maybe.Some 1.0 }}]\nlet total = Array.fold_monoid (ref values)\n0"), "Main.Optional", "Array.fold_monoid"),
        (format!("{MONEY}let values = [Money {{ amount: 1.5m }}]\nlet total = Array.fold_monoid (ref values)\n0"), "Main.Money", "Array.fold_monoid"),
        (format!("{LANES}let values = [Lanes {{ value: Simd.splat 1.0f32 }}]\nlet total = Array.fold_monoid (ref values)\n0"), "Main.Lanes", "Array.fold_monoid"),
        ("let values = [Monoids.Sum { value: 1.5 }, Monoids.Sum { value: 2.5 }]\nlet total = Parallel.fold (ref values)\ntotal.value".to_string(), "Monoids.Sum<f64>", "Parallel.fold"),
        ("let left = Monoids.Sum { value: 1.5 }\nlet right = Monoids.Sum { value: 2.5 }\nlet both = Monoid.combine left right\nboth.value".to_string(), "Monoids.Sum<f64>", "Monoid.combine"),
        ("let values = [Monoids.MaxOf { value: Maybe.Some 1.5 }]\nlet total = Array.fold_monoid (ref values)\n0".to_string(), "Monoids.MaxOf<f64>", "Array.fold_monoid"),
    ];
    for (source, ty, call) in cases {
        let error = analyze(&source).expect_err(&source);
        assert_eq!(error.code, "E1039", "{source}\n{}", error.message);
        assert_eq!(error.message, e1039_message(ty), "{source}");
        assert_eq!(error.span.start, source.find(call).unwrap(), "{source}");
    }
}

/// `Boxed<'a>` holds a float only when `'a` is one; `twice` resolves `Monoid.combine` for it where it is specialized.
const BOXED: &str = r#"record Boxed<'a> { value: 'a }
instance (Copy<'a>, Default<'a>) => Monoid<Boxed<'a>> {
    let empty = \() -> Boxed { value: Default.default() }
    fn combine left _right = left
}
def twice :: (Copy<'a>, Default<'a>) => Boxed<'a> -> Boxed<'a>
fn twice boxed = Monoid.combine boxed boxed
"#;

/// PR #75 review: a float in an exclusive slice (`ref mut [f64..]`), a float next to a type variable in a generic
/// function, and a float that only the specialization of a generic function brings are all `E1039`, at the
/// `Monoid.combine` that needs the instance.
#[test]
fn float_slices_and_generic_receivers_are_rejected() {
    let cases = [
        (
            r#"record Window {r} { values: ref mut {r} [f64..] }
def rec forever :: unit -> Window
fn rec forever u = forever u
instance Monoid<Window> {
    let empty = \() -> forever ()
    fn combine _left right = right
}
def join :: ref mut [f64..] -> ref mut [f64..] -> i64
fn join left right =
    let both = Monoid.combine (Window { values: left }) (Window { values: right })
    0
"#
            .to_string(),
            "Main.Window",
        ),
        (
            r#"record Wrapped<'a> { value: f64, tag: Maybe<'a> }
instance Copy<'a> => Monoid<Wrapped<'a>> {
    let empty = \() -> Wrapped { value: 0.0, tag: Maybe.None }
    fn combine left right = Wrapped { value: left.value + right.value, tag: right.tag }
}
def twice :: Copy<'a> => Wrapped<'a> -> Wrapped<'a>
fn twice wrapped = Monoid.combine wrapped wrapped
let result = twice (Wrapped { value: 1.5, tag: Maybe.Some 1 })
result.value
"#
            .to_string(),
            "Main.Wrapped<'a>",
        ),
        (
            format!("{BOXED}let result = twice (Boxed {{ value: 1.5 }})\nresult.value"),
            "Main.Boxed<f64>",
        ),
    ];
    for (source, ty) in cases {
        let error = analyze(&source).expect_err(&source);
        assert_eq!(error.code, "E1039", "{source}\n{}", error.message);
        assert_eq!(error.message, e1039_message(ty), "{source}");
        assert_eq!(
            error.span.start,
            source.find("Monoid.combine").unwrap(),
            "{source}"
        );
    }
}

#[test]
fn integer_monoids_and_unused_float_instances_are_accepted() {
    for source in [
        format!("{FIXED}let values = [Fixed {{ micros: 1 }}, Fixed {{ micros: 2 }}]\nlet total = Array.fold_monoid (ref values)\nlet parallel = Parallel.fold (ref values)\ntotal.micros + parallel.micros"),
        format!("{MEAN}0"),
        "let values = [Monoids.Sum { value: 1 }, Monoids.Sum { value: 2 }]\nlet total = Parallel.fold (ref values)\ntotal.value".to_string(),
        "let values = [Monoids.MaxOf { value: Maybe.Some 1 }, Monoids.MaxOf { value: Maybe.None }]\nlet total = Array.fold_monoid (ref values)\nmatch total.value with\n| Maybe.Some value -> value\n| Maybe.None -> 0".to_string(),
        "let values = [Monoids.All { value: true }, Monoids.All { value: false }]\nlet total = Parallel.fold (ref values)\nif total.value then 1 else 0".to_string(),
        format!("{BOXED}let result = twice (Boxed {{ value: 7 }})\nresult.value"),
    ] {
        emits(&source);
    }
}

#[test]
fn monoids_are_qualified_and_the_module_names_are_reserved() {
    let error = analyze("let total = Sum { value: 1 }\ntotal.value").unwrap_err();
    assert_eq!(error.code, "E1004", "{}", error.message);
    for name in ["Monoids.tz", "Monoid.tt"] {
        let error = analyze_modules(&[("Main.tz", "0"), (name, "")]).unwrap_err();
        assert_eq!(error.code, "E1011", "{name}: {}", error.message);
        assert_eq!(
            error.message,
            format!(
                "module name '{}' is reserved for the standard library; rename the file",
                name.split('.').next().unwrap()
            ),
            "{name}"
        );
    }
}

fn run(level: &str) -> Output {
    Command::new(env!("CARGO_BIN_EXE_tsuzuri"))
        .args(["test", "tests/fixtures/monoid", level])
        .current_dir(env!("CARGO_MANIFEST_DIR"))
        .output()
        .unwrap()
}

#[test]
fn law_tests_pass_at_o0_and_o3() {
    for level in ["-O0", "-O3"] {
        let output = run(level);
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(
            output.status.success(),
            "{level}\n{stdout}\n{}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert!(
            stdout.contains("11 passed; 0 failed; 0 ignored"),
            "{level}\n{stdout}"
        );
    }
}

#[test]
fn gc30_rational_sum_partial_combine_trap_differs_between_seq_and_par() {
    let source = r#"def sums :: r64 -> r64 -> r64 -> [Monoids.Sum<r64>] = \first second third ->
    new [Monoids.Sum<r64>] (8192, \i -> Monoids.Sum { value:
        if i == 0 then first elif i == 4096 then second elif i == 4097 then third else 0i64 as r64 })

def main :: [string] -> i32 = \args ->
    let a = Rational.make 1 1099511627776
    let b = Rational.make 1 847288609443
    let xs = if args[0] == "1" then sums a b (-b) else sums a (-a) b
    let total = if args[1] == "seq" then Array.fold_monoid (ref xs) else Parallel.fold (ref xs)
    do! IO.puts $"{total.value}"
    0
"#;
    let dir = std::path::Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("gc30_rational_fold_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let main_tz = dir.join("Main.tz");
    std::fs::write(&main_tz, source).unwrap();
    let bin = dir.join(format!("main{}", std::env::consts::EXE_SUFFIX));

    let build = Command::new(env!("CARGO_BIN_EXE_tsuzuri"))
        .args([
            "build",
            main_tz.to_str().unwrap(),
            "--trap-info",
            "-o",
            bin.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert!(
        build.status.success(),
        "build failed:\n{}",
        String::from_utf8_lossy(&build.stderr)
    );

    let run_case = |a: &str, b: &str| Command::new(&bin).args([a, b]).output().unwrap();

    // Case 1 seq: traps on rational overflow
    let r1_seq = run_case("1", "seq");
    assert!(
        !r1_seq.status.success(),
        "expected trap for 1 seq, got stdout={}",
        String::from_utf8_lossy(&r1_seq.stdout)
    );
    assert!(
        String::from_utf8_lossy(&r1_seq.stderr).contains("rational overflow"),
        "expected rational overflow for 1 seq, stderr={}",
        String::from_utf8_lossy(&r1_seq.stderr)
    );

    // Case 1 par: succeeds with 1/1099511627776
    let r1_par = run_case("1", "par");
    assert!(
        r1_par.status.success(),
        "1 par failed: {}",
        String::from_utf8_lossy(&r1_par.stderr)
    );
    assert_eq!(
        String::from_utf8_lossy(&r1_par.stdout).trim(),
        "1/1099511627776"
    );

    // Case 2 seq: succeeds with 1/847288609443
    let r2_seq = run_case("2", "seq");
    assert!(
        r2_seq.status.success(),
        "2 seq failed: {}",
        String::from_utf8_lossy(&r2_seq.stderr)
    );
    assert_eq!(
        String::from_utf8_lossy(&r2_seq.stdout).trim(),
        "1/847288609443"
    );

    // Case 2 par: traps on rational overflow
    let r2_par = run_case("2", "par");
    assert!(
        !r2_par.status.success(),
        "expected trap for 2 par, got stdout={}",
        String::from_utf8_lossy(&r2_par.stdout)
    );
    assert!(
        String::from_utf8_lossy(&r2_par.stderr).contains("rational overflow"),
        "expected rational overflow for 2 par, stderr={}",
        String::from_utf8_lossy(&r2_par.stderr)
    );

    let _ = std::fs::remove_dir_all(&dir);
}
