//! `tsuzuri test --coverage` (G18 Phase 2). The expected counts are counted by hand from the
//! fixtures, not copied from the compiler's output.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

const CALC: &str = include_str!("fixtures/coverage/Calc.tz");
const LOGIC: &str = include_str!("fixtures/coverage/Logic.tz");
const SHORTCUTS: &str = include_str!("fixtures/coverage/Shortcuts.tz");
const THROUGH: &str = include_str!("fixtures/coverage/Through.tz");
const EARLY_EXIT: &str = include_str!("fixtures/coverage/EarlyExit.tz");
const BUILDERS: &str = include_str!("fixtures/coverage/Builders.tz");

/// A fresh project root holding `files`, as the compiler names it (no Windows `\\?\` prefix).
fn project(test: &str, files: &[(&str, &str)]) -> PathBuf {
    let root = std::env::temp_dir().join(format!("tsuzuri-coverage-{}-{test}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    fs::create_dir_all(&root).unwrap();
    for (name, text) in files {
        fs::write(root.join(name), text).unwrap();
    }
    let root = fs::canonicalize(root).unwrap();
    let plain = root
        .to_str()
        .and_then(|text| text.strip_prefix(r"\\?\"))
        .map(PathBuf::from);
    plain.unwrap_or(root)
}

fn tsuzuri(root: &Path, arguments: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_tsuzuri"))
        .arg("test")
        .arg(root)
        .args(arguments)
        .env("TSUZURI_CACHE_DIR", root.with_extension("cache"))
        .output()
        .unwrap()
}

fn clean(root: &Path) {
    let _ = fs::remove_dir_all(root.with_extension("cache"));
    fs::remove_dir_all(root).unwrap();
}

fn expected_calc(root: &Path) -> String {
    // Two passing tests call `classify` with 5 and 0; the failing third one is left out.
    format!(
        "TN:\nSF:{}\nFN:3,Calc.classify\nFN:9,Calc.unused\nFNDA:2,Calc.classify\nFNDA:0,Calc.unused\nFNF:2\nFNH:1\n\
         DA:3,2\nDA:4,1\nDA:6,1\nDA:9,0\nLF:4\nLH:3\nend_of_record\n",
        root.join("Calc.tz").display()
    )
}

#[test]
fn coverage_reports_exact_lcov_at_o0_and_o3() {
    let root = project("lcov", &[("Calc.tz", CALC)]);
    for optimization in ["-O0", "-O3"] {
        let report = root.join(format!("calc{optimization}.info"));
        let output = tsuzuri(
            &root,
            &["--coverage", report.to_str().unwrap(), optimization],
        );
        assert_eq!(output.status.code(), Some(1), "{output:?}");
        assert_eq!(fs::read_to_string(&report).unwrap(), expected_calc(&root));
    }
    clean(&root);
}

#[test]
fn coverage_json_and_text_summaries() {
    let root = project("summary", &[("Calc.tz", CALC)]);
    let report = root.join("calc.info");
    let report = report.to_str().unwrap();
    let text = tsuzuri(&root, &["--coverage", report]);
    let stdout = String::from_utf8(text.stdout).unwrap();
    assert!(
        stdout.ends_with(
            "\n2 passed; 1 failed; 0 ignored\ncoverage: 3/4 lines (75.0%), 1/2 functions; excluded 1 failed test\n"
        ),
        "{stdout}"
    );
    let json = tsuzuri(&root, &["--coverage", report, "--json"]);
    let stdout = String::from_utf8(json.stdout).unwrap();
    let path = serde_json::to_string(&root.join("Calc.tz").display().to_string()).unwrap();
    assert_eq!(
        stdout.lines().last().unwrap(),
        format!(
            "{{\"type\":\"coverage\",\"lines\":{{\"hit\":3,\"total\":4}},\"functions\":{{\"hit\":1,\"total\":2}},\"excluded_failed\":1,\"files\":[{{\"path\":{path},\"lines\":{{\"hit\":3,\"total\":4}},\"functions\":{{\"hit\":1,\"total\":2}}}}]}}"
        )
    );
    assert!(
        stdout
            .lines()
            .nth_back(1)
            .unwrap()
            .contains("\"type\":\"summary\"")
    );
    // With only the first test: `classify 5` takes the `then` branch once.
    let filtered = tsuzuri(&root, &["--coverage", report, "--filter", "Calc.positive"]);
    assert!(filtered.status.success(), "{filtered:?}");
    assert!(
        String::from_utf8(filtered.stdout)
            .unwrap()
            .ends_with("coverage: 2/4 lines (50.0%), 1/2 functions\n")
    );
    let lcov = fs::read_to_string(report).unwrap();
    assert!(
        lcov.contains("\nFNDA:1,Calc.classify\n")
            && lcov.contains("\nDA:3,1\nDA:4,1\nDA:6,0\nDA:9,0\n"),
        "{lcov}"
    );
    clean(&root);
}

#[test]
fn coverage_counts_parallel_work_exactly() {
    // 100,000 elements make 25 chunks, which run on several threads; atomic counters lose none.
    let source = "def signs :: [i64] -> [i64]\nfn signs values =\n    let sign = \\x ->\n        if x > 0 then\n            1\n        else\n            0\n    Parallel.map sign (ref values)\n\n\
        test \"parallel\" =\n    let values = new [i64](100000, \\i -> i + 1)\n    let result = signs values\n    Test.is_true (Array.sum (ref result) == 100000)\n";
    let root = project("parallel", &[("Signs.tz", source)]);
    for optimization in ["-O0", "-O3"] {
        let report = root.join(format!("signs{optimization}.info"));
        let output = tsuzuri(
            &root,
            &["--coverage", report.to_str().unwrap(), optimization],
        );
        assert!(output.status.success(), "{output:?}");
        let lcov = fs::read_to_string(&report).unwrap();
        assert!(
            lcov.contains(
                "\nFNDA:1,Signs.signs\nFNF:1\nFNH:1\nDA:3,1\nDA:4,100000\nDA:5,100000\nDA:7,0\nDA:8,1\nLF:5\nLH:4\n"
            ),
            "{lcov}"
        );
    }
    clean(&root);
}

#[test]
fn coverage_counts_calls_that_the_code_generator_shortcuts() {
    // The generated code uses the argument of `same` and an inline `add` in the self tail call of
    // `count`, but both functions ran as far as the program can tell: `same` once, `add` once per
    // recursive call (3), and `count` on entry and on each of its 3 tail calls.
    let root = project("shortcuts", &[("Shortcuts.tz", SHORTCUTS)]);
    let expected = format!(
        "TN:\nSF:{}\nFN:2,Shortcuts.same\nFN:4,Shortcuts.add\nFN:7,Shortcuts.count\n\
         FNDA:1,Shortcuts.same\nFNDA:3,Shortcuts.add\nFNDA:4,Shortcuts.count\nFNF:3\nFNH:3\n\
         DA:2,1\nDA:4,3\nDA:7,4\nDA:8,1\nDA:10,3\nLF:5\nLH:5\nend_of_record\n",
        root.join("Shortcuts.tz").display()
    );
    for optimization in ["-O0", "-O3"] {
        let report = root.join(format!("shortcuts{optimization}.info"));
        let output = tsuzuri(
            &root,
            &["--coverage", report.to_str().unwrap(), optimization],
        );
        assert!(output.status.success(), "{output:?}");
        let stdout = String::from_utf8(output.stdout).unwrap();
        assert!(
            stdout.ends_with("\ncoverage: 5/5 lines (100.0%), 3/3 functions\n"),
            "{stdout}"
        );
        assert_eq!(fs::read_to_string(&report).unwrap(), expected);
    }
    clean(&root);
}

#[test]
fn coverage_counts_pipelines_and_small_functions_that_the_passes_leave_alone() {
    // PB57 / PB61: simplification and loop fusion run in an optimized coverage build, including on
    // bodies that coverage counts. `half` runs for the two elements that the filter keeps and
    // twice in `both`; the callback of the filter runs for each of the 3 elements, the ones of
    // the map and of the fold for the 2 that are left.
    let source = "def half :: own i64 -> i64\n\
        fn half x = x / 2\n\
        def total :: ref [i64] -> i64\n\
        fn total xs =\n    xs\n    |> Array.filter (\\v -> v > 1)\n    |> Array.map (\\v -> half v)\n    |> Array.fold (\\acc v -> acc + v) 0\n\
        def both :: own i64 -> i64\n\
        fn both x = half x + half (x + 2)\n\
        test \"total\" = Test.is_true (total (ref [1, 4, 6]) == 5)\n\
        test \"both\" = Test.is_true (both 4 == 5)\n";
    let root = project("pipes", &[("Pipes.tz", source)]);
    let expected = format!(
        "TN:\nSF:{}\nFN:2,Pipes.half\nFN:5,Pipes.total\nFN:10,Pipes.both\n\
         FNDA:4,Pipes.half\nFNDA:1,Pipes.total\nFNDA:1,Pipes.both\nFNF:3\nFNH:3\n\
         DA:2,4\nDA:5,1\nDA:6,3\nDA:7,2\nDA:8,2\nDA:10,1\nLF:6\nLH:6\nend_of_record\n",
        root.join("Pipes.tz").display()
    );
    for optimization in ["-O0", "-O1", "-O3"] {
        let report = root.join(format!("pipes{optimization}.info"));
        let output = tsuzuri(
            &root,
            &["--coverage", report.to_str().unwrap(), optimization],
        );
        assert!(output.status.success(), "{optimization}: {output:?}");
        assert_eq!(
            fs::read_to_string(&report).unwrap(),
            expected,
            "{optimization}"
        );
    }

    // PB61: verify that the simplified `--coverage` runner IR fuses `Pipes.total` into a single
    // loop with no `Array.filter`/`Array.map`/`Array.fold` calls and no intermediate allocations.
    let module = tsuzuri::analyze(source).unwrap();
    let plan = tsuzuri::coverage::plan(&module);
    let ir = tsuzuri::llvm::emit_test_runner_with(
        &module,
        &[0, 1],
        tsuzuri::llvm::TestRunnerOptions {
            coverage: Some(&plan),
            simplify: true,
            ..tsuzuri::llvm::TestRunnerOptions::default()
        },
    )
    .unwrap();
    let body_of = |symbol: &str| -> String {
        let start = ir
            .lines()
            .position(|line| line.starts_with("define ") && line.contains(symbol))
            .unwrap_or_else(|| panic!("missing {symbol} in coverage IR"));
        ir.lines()
            .skip(start)
            .take_while(|line| *line != "}")
            .collect::<Vec<_>>()
            .join("\n")
    };
    let total_ir = body_of("@tz.fn.Main.total(");
    assert!(!total_ir.contains("Array.filter"), "{total_ir}");
    assert!(!total_ir.contains("Array.map"), "{total_ir}");
    assert!(!total_ir.contains("Array.fold"), "{total_ir}");
    assert!(!total_ir.contains("@tz.specialized"), "{total_ir}");
    assert!(!total_ir.contains("Vec.empty"), "{total_ir}");
    assert!(!total_ir.contains("Vec.push_mut"), "{total_ir}");
    assert!(!total_ir.contains("Vec.to_array"), "{total_ir}");
    assert!(!total_ir.contains("@tz.alloc"), "{total_ir}");
    // 1 for `total`, 1 for `filter` lambda, 1 for `map` lambda, 1 for `fold` lambda.
    let total_counters = total_ir
        .lines()
        .filter(|line| line.contains("atomicrmw add"))
        .count();
    assert!(total_counters >= 4, "{total_ir}");

    clean(&root);
}

#[test]
fn coverage_counts_short_circuit_right_hand_sides_only_when_evaluated() {
    // `both` runs with (1, 2), (0, 5), and (3, 0): its `&&` evaluates `b > 0` for the two
    // positive `a`. `either` runs with (1, 0), (0, 1), and (0, 0): its `||` evaluates `b > 0` for
    // the two zero `a`. `never 5` stops at `a > 100`, and `always` with 3 and 0 at `a >= 0`, so
    // their right-hand lines never run.
    let root = project("logic", &[("Logic.tz", LOGIC)]);
    let expected = format!(
        "TN:\nSF:{}\nFN:3,Logic.both\nFN:7,Logic.either\nFN:11,Logic.never\nFN:15,Logic.always\n\
         FNDA:3,Logic.both\nFNDA:3,Logic.either\nFNDA:1,Logic.never\nFNDA:2,Logic.always\n\
         FNF:4\nFNH:4\nDA:3,3\nDA:4,2\nDA:7,3\nDA:8,2\nDA:11,1\nDA:12,0\nDA:15,2\nDA:16,0\n\
         LF:8\nLH:6\nend_of_record\n",
        root.join("Logic.tz").display()
    );
    for optimization in ["-O0", "-O3"] {
        let report = root.join(format!("logic{optimization}.info"));
        let output = tsuzuri(
            &root,
            &["--coverage", report.to_str().unwrap(), optimization],
        );
        assert!(output.status.success(), "{output:?}");
        let stdout = String::from_utf8(output.stdout).unwrap();
        assert!(
            stdout.ends_with("\ncoverage: 6/8 lines (75.0%), 4/4 functions\n"),
            "{stdout}"
        );
        assert_eq!(fs::read_to_string(&report).unwrap(), expected);
    }
    clean(&root);
}

#[test]
fn coverage_counts_identity_calls_that_known_closures_look_through() {
    // `pass` is evaluated once in each of the first six tests, though the code generator passes,
    // calls, or captures `double` (or `add 1`) directly. `double` runs once in three tests and
    // once per element in the two three-element arrays; the two instances of `ident` share its body.
    let root = project("through", &[("Through.tz", THROUGH)]);
    let expected = format!(
        "TN:\nSF:{}\nFN:2,Through.pass\nFN:4,Through.double\nFN:6,Through.add\nFN:8,Through.apply\n\
         FN:10,Through.ident\nFNDA:6,Through.pass\nFNDA:9,Through.double\nFNDA:1,Through.add\n\
         FNDA:2,Through.apply\nFNDA:2,Through.ident\nFNF:5\nFNH:5\n\
         DA:2,6\nDA:4,9\nDA:6,1\nDA:8,2\nDA:10,2\nLF:5\nLH:5\nend_of_record\n",
        root.join("Through.tz").display()
    );
    for optimization in ["-O0", "-O3"] {
        let report = root.join(format!("through{optimization}.info"));
        let output = tsuzuri(
            &root,
            &["--coverage", report.to_str().unwrap(), optimization],
        );
        assert!(output.status.success(), "{output:?}");
        assert_eq!(fs::read_to_string(&report).unwrap(), expected);
    }
    clean(&root);
}

#[test]
fn coverage_counts_functions_whose_io_values_run_at_once() {
    // PR66 runs the block of such a function without calling it, but a coverage build keeps the
    // call: `add` runs once and takes its `else`, and `count` runs with 3, 2, 1 and 0.
    let source = "def add :: i64 -> i64 -> IO<i64> = \\a b -> IO {\n    if a > 100 then\n        return 0\n    else\n        return a * 100 + b\n}\ndef rec count :: i64 -> i64 -> IO<i64> = \\i acc -> IO {\n    if i == 0 then\n        return acc\n    else\n        return! count (i - 1) (acc + i)\n}\ntest \"io\" =\n    let! x = add 1 2\n    let! y = count 3 0\n    assert (x == 102 && y == 6)\n";
    let root = project("io", &[("Work.tz", source)]);
    let expected = format!(
        "TN:\nSF:{}\nFN:1,Work.add\nFN:7,Work.count\nFNDA:1,Work.add\nFNDA:4,Work.count\nFNF:2\nFNH:2\n\
         DA:1,1\nDA:2,1\nDA:3,0\nDA:5,1\nDA:7,4\nDA:8,4\nDA:9,1\nDA:11,3\nLF:8\nLH:7\nend_of_record\n",
        root.join("Work.tz").display()
    );
    for optimization in ["-O0", "-O3"] {
        let report = root.join(format!("io{optimization}.info"));
        let output = tsuzuri(
            &root,
            &["--coverage", report.to_str().unwrap(), optimization],
        );
        assert!(output.status.success(), "{output:?}");
        assert_eq!(fs::read_to_string(&report).unwrap(), expected);
    }
    clean(&root);
}

#[test]
fn coverage_rejects_wasm_list_and_source_output() {
    let root = project("rejects", &[("Calc.tz", CALC)]);
    for (arguments, message) in [
        (
            vec!["--coverage", "calc.info", "--target", "wasm32"],
            "test coverage supports only the native target",
        ),
        (
            vec!["--coverage", "calc.info", "--list"],
            "coverage cannot be combined with --list",
        ),
        (
            vec!["--coverage", "a.info", "--coverage", "b.info"],
            "coverage specified more than once",
        ),
    ] {
        let output = tsuzuri(&root, &arguments);
        assert_eq!(output.status.code(), Some(2), "{arguments:?}");
        let stderr = String::from_utf8(output.stderr).unwrap();
        assert!(
            stderr.contains("E2000") && stderr.contains(message),
            "{stderr}"
        );
    }
    for action in ["build", "run", "check"] {
        let output = Command::new(env!("CARGO_BIN_EXE_tsuzuri"))
            .args([
                action,
                root.join("Calc.tz").to_str().unwrap(),
                "--coverage",
                "x.info",
            ])
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(2));
        assert!(
            String::from_utf8_lossy(&output.stderr).contains("--coverage is only valid with test")
        );
    }
    let source = root.join("Calc.tz");
    let output = tsuzuri(&root, &["--coverage", source.to_str().unwrap()]);
    assert_eq!(output.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&output.stderr).contains("E2003"));
    assert_eq!(fs::read_to_string(&source).unwrap(), CALC);
    // The library rejects WASM coverage the same way.
    let module = tsuzuri::analyze(CALC).unwrap();
    let error = tsuzuri::driver::run_tests(
        &module,
        &tsuzuri::driver::TestOptions {
            target: tsuzuri::driver::Target::Wasm32,
            coverage: true,
            ..Default::default()
        },
    )
    .unwrap_err();
    assert_eq!(error.code, "E2000");
    clean(&root);
}

#[test]
fn runner_ir_without_coverage_has_no_counters() {
    let module = tsuzuri::analyze(CALC).unwrap();
    for wasm in [false, true] {
        let runner = tsuzuri::llvm::emit_test_runner(&module, &[0, 1, 2], wasm).unwrap();
        assert!(
            !runner.contains("tsuzuri_coverage") && !runner.contains("atomicrmw"),
            "{runner}"
        );
        let library =
            tsuzuri::llvm::emit_target(&module, tsuzuri::llvm::Entry::Library, wasm).unwrap();
        assert!(!library.contains("tsuzuri_coverage"));
    }
    // classify's body and branches are counted; unused has a counter but no code in the runner.
    let plan = tsuzuri::coverage::plan(&module);
    assert_eq!(plan.len(), 4);
    let covered = tsuzuri::llvm::emit_test_runner_covered(&module, &[0, 1, 2], &plan).unwrap();
    assert_eq!(
        covered,
        tsuzuri::llvm::emit_test_runner_covered(&module, &[0, 1, 2], &plan).unwrap()
    );
    assert!(covered.contains(
        "@tsuzuri_coverage_counters = global [4 x i64] zeroinitializer\n@tsuzuri_coverage_count = constant i64 4\n"
    ));
    let increments: Vec<&str> = covered
        .lines()
        .filter(|line| line.contains("atomicrmw add ptr getelementptr inbounds ([4 x i64], ptr @tsuzuri_coverage_counters"))
        .collect();
    assert_eq!(increments.len(), 3, "{covered}");
    assert!(
        increments
            .iter()
            .all(|line| line.ends_with("i64 1 monotonic"))
    );
}

#[test]
fn coverage_counts_concrete_instance_methods_and_skips_derived_ones() {
    // GB22: handwritten concrete `instance` methods are counted as lines (without `FN`/`FNDA`
    // function entries), while concrete `deriving (Eq)` methods stay excluded.
    let source = "\
record Money { cents: i64 }

instance Add<Money> {
    fn add p q =
        Money { cents: p.cents + q.cents }
}

instance Eq<Money> {
    fn eq p q =
        if p.cents == q.cents then
            true
        else
            false
    fn ne p q =
        p.cents != q.cents
}

def plus :: Money -> Money -> Money = \\p q ->
    Money { cents: p.cents + q.cents }

record Derived { value: i64 } deriving (Eq)

const MAX: i64 = 9223372036854775807

test \"def\" = assert ((plus (Money { cents: MAX }) (Money { cents: 1 })).cents < 0)
test \"instance\" = assert ((Money { cents: MAX } + Money { cents: 1 }).cents < 0)
test \"equal\" = assert (plus (Money { cents: 1 }) (Money { cents: 2 }) == Money { cents: 3 } && Derived { value: 1 } == Derived { value: 1 })
";
    let root = project("gb22-instance", &[("Main.tz", source)]);
    let expected = format!(
        "TN:\nSF:{}\nFN:19,Main.plus\nFNDA:2,Main.plus\nFNF:1\nFNH:1\n\
         DA:5,1\nDA:10,1\nDA:11,1\nDA:13,0\nDA:15,0\nDA:19,2\nLF:6\nLH:4\nend_of_record\n",
        root.join("Main.tz").display()
    );
    for optimization in ["-O0", "-O3"] {
        let report = root.join(format!("main{optimization}.info"));
        let output = tsuzuri(
            &root,
            &[
                "--allow-overflow",
                "--coverage",
                report.to_str().unwrap(),
                optimization,
            ],
        );
        assert!(output.status.success(), "{optimization}: {output:?}");
        let stdout = String::from_utf8(output.stdout).unwrap();
        assert!(
            stdout.ends_with("\ncoverage: 4/6 lines (66.7%), 1/1 functions\n"),
            "{optimization}: {stdout}"
        );
        assert_eq!(fs::read_to_string(&report).unwrap(), expected);
    }
    clean(&root);
}

#[test]
fn coverage_skips_lines_after_early_exit_and_checked_exceptions() {
    // GB24 A: lines after `return`, `break`, `continue`, `let!`, and `@checked` stay 0 when
    // skipped by early exit, and count accurately when reached.
    let root = project("gb24-early-exit", &[("EarlyExit.tz", EARLY_EXIT)]);
    let expected = format!(
        "TN:\nSF:{}\nFN:2,EarlyExit.average\nFN:7,EarlyExit.find\nFN:16,EarlyExit.odds\n\
         FN:24,EarlyExit.root\nFN:29,EarlyExit.next\nFN:41,EarlyExit.with_else\n\
         FNDA:1,EarlyExit.average\nFNDA:1,EarlyExit.find\nFNDA:1,EarlyExit.odds\n\
         FNDA:1,EarlyExit.root\nFNDA:1,EarlyExit.next\nFNDA:1,EarlyExit.with_else\n\
         FNF:6\nFNH:6\n\
         DA:2,1\nDA:3,1\nDA:4,0\n\
         DA:7,1\nDA:8,1\nDA:9,1\nDA:10,1\nDA:11,1\nDA:12,0\nDA:13,1\n\
         DA:16,1\nDA:17,1\nDA:18,3\nDA:19,3\nDA:20,0\nDA:21,1\n\
         DA:23,1\nDA:24,1\nDA:25,0\nDA:26,0\n\
         DA:29,1\nDA:30,1\nDA:31,1\nDA:32,0\nDA:33,0\nDA:35,1\nDA:36,1\nDA:37,0\nDA:38,1\n\
         DA:41,1\nDA:42,1\nDA:44,0\nLF:32\nLH:23\nend_of_record\n",
        root.join("EarlyExit.tz").display()
    );
    for optimization in ["-O0", "-O3"] {
        let report = root.join(format!("early{optimization}.info"));
        let output = tsuzuri(
            &root,
            &["--coverage", report.to_str().unwrap(), optimization],
        );
        assert!(output.status.success(), "{optimization}: {output:?}");
        let stdout = String::from_utf8(output.stdout).unwrap();
        assert!(
            stdout.ends_with("\ncoverage: 23/32 lines (71.9%), 6/6 functions\n"),
            "{optimization}: {stdout}"
        );
        assert_eq!(fs::read_to_string(&report).unwrap(), expected);
    }
    clean(&root);
}

#[test]
fn coverage_separates_builder_continuations_and_keeps_std_sync_ces() {
    // GB24 B: `Maybe { let! ... }`, bare `let!`, and `IO` `let!`/`do!` continuations each have
    // their own body counter rather than colliding with the enclosing function or being inlined.
    let root = project("gb24-builders", &[("Builders.tz", BUILDERS)]);
    let expected = format!(
        "TN:\nSF:{}\nFN:2,Builders.boxed\nFN:9,Builders.bare\nFN:15,Builders.show\n\
         FNDA:1,Builders.boxed\nFNDA:1,Builders.bare\nFNDA:1,Builders.show\n\
         FNF:3\nFNH:3\n\
         DA:1,1\nDA:2,1\nDA:3,1\nDA:4,1\nDA:5,1\n\
         DA:8,1\nDA:9,1\nDA:10,1\nDA:11,0\nDA:12,0\n\
         DA:14,1\nDA:15,1\nDA:16,1\nDA:17,1\nLF:14\nLH:12\nend_of_record\n",
        root.join("Builders.tz").display()
    );
    for optimization in ["-O0", "-O3"] {
        let report = root.join(format!("builders{optimization}.info"));
        let output = tsuzuri(
            &root,
            &["--coverage", report.to_str().unwrap(), optimization],
        );
        assert!(output.status.success(), "{optimization}: {output:?}");
        assert_eq!(fs::read_to_string(&report).unwrap(), expected);
    }
    clean(&root);
}

#[test]
fn coverage_counts_reached_continuations_index_assign_and_while_loops() {
    // GB24 acceptance criteria: non-empty `average`, `t[1] += n` without double-counting,
    // `while true do` with `return`, and a loop that exits via `break` to a following statement.
    let source = "\
def average :: ref [i64] -> i64 = \\xs ->
    if xs.length == 0 then
        return 0
    Array.sum xs / xs.length

def bump :: i64 -> i64 = \\n ->
    let mut t = Tensor.zeros [2]
    if n == 0 then
        return 0
    t[1] += n
    t[1]

def spin_return :: i64 -> i64 = \\n ->
    while true do
        if n == 0 then
            return 0
        let x = 1
        return x
    99

def loop_break :: i64 -> i64 = \\n ->
    let mut i = 0
    while i < n do
        if n < 0 then
            return -1
        if i == 2 then
            break
        i = i + 1
    i

const NONE: [i64] = []

test \"average\" =
    assert (average (ref NONE) == 0)
    assert (average (ref [10, 20]) == 15)
    assert (average (ref [4, 6]) == 5)
test \"bump\" = assert (bump 2 == 2)
test \"spin\" = assert (spin_return 0 == 0)
test \"break\" = assert (loop_break 5 == 2)
";
    let root = project("gb24-extra", &[("Extra.tz", source)]);
    let expected = format!(
        "TN:\nSF:{}\nFN:2,Extra.average\nFN:7,Extra.bump\nFN:14,Extra.spin_return\n\
         FN:22,Extra.loop_break\n\
         FNDA:3,Extra.average\nFNDA:1,Extra.bump\nFNDA:1,Extra.spin_return\n\
         FNDA:1,Extra.loop_break\n\
         FNF:4\nFNH:4\n\
         DA:2,3\nDA:3,1\nDA:4,2\n\
         DA:7,1\nDA:8,1\nDA:9,0\nDA:10,1\nDA:11,1\n\
         DA:14,1\nDA:15,1\nDA:16,1\nDA:17,0\nDA:18,0\nDA:19,0\n\
         DA:22,1\nDA:23,1\nDA:24,3\nDA:25,0\nDA:26,3\nDA:27,1\nDA:28,2\nDA:29,1\n\
         LF:22\nLH:17\nend_of_record\n",
        root.join("Extra.tz").display()
    );
    for optimization in ["-O0", "-O3"] {
        let report = root.join(format!("extra{optimization}.info"));
        let output = tsuzuri(
            &root,
            &["--coverage", report.to_str().unwrap(), optimization],
        );
        assert!(output.status.success(), "{optimization}: {output:?}");
        assert_eq!(fs::read_to_string(&report).unwrap(), expected);
    }
    clean(&root);
}

#[test]
fn coverage_preserves_gb45_std_sync_ce_ownership_and_counts_inlined_continuations() {
    let source = r#"
record Level { depth: i64, log: Arc<Atomic<i64>> }
instance Drop<Level> {
    fn drop level =
        let log = Arc.get (ref level.log)
        Atomic.store log (Atomic.load log * 10 + level.depth)
}

record Holder { item: Maybe<i64> }

def count_owned :: own Arc<i64> -> i64 = \v -> Arc.strong_count (ref v)
def drop_level_arc :: own Arc<Level> -> unit = \_ -> ()
def take_maybe :: own Maybe<i64> -> i64 = \m -> Maybe.or (-1) m

def with_block :: i64 -> i64 = \x0 ->
    let shared = Arc.new 5i64
    let r = Maybe {
        let! x = Some x0
        return (match Arc.try_unwrap shared with | Ok value -> value + x | Error _ -> 0)
    }
    Maybe.or 100 r

def with_call :: i64 -> i64 = \x0 ->
    let shared = Arc.new 5i64
    let r = Maybe.map (\x -> match Arc.try_unwrap shared with | Ok value -> value + x | Error _ -> 0) (Some x0)
    Maybe.or 100 r

def rec descend_inner :: ref Arc<Atomic<i64>> -> i64 -> Maybe<i64> = \log n -> Maybe {
    let! x = if n == 0 then None else Some n
    let level = Level { depth: x, log: Arc.share log }
    return! descend_inner log (level.depth - 1)
}

def descend_order :: i64 -> i64 = \n ->
    let log = Arc.new (Atomic.create 0)
    let none = Maybe.is_none (descend_inner (ref log) n)
    Atomic.load (Arc.get (ref log)) * 10 + (if none then 1 else 0)

def maybe_one_move :: i64 -> i64 = \v ->
    let shared = Arc.new v
    Maybe.or (-1) (Maybe { let! _x = Some 1i64; return count_owned shared })

def maybe_two_move :: i64 -> i64 = \v ->
    let shared = Arc.new v
    Maybe.or (-1) (Maybe { let! _x = Some 1i64; let! _y = Some 2i64; return count_owned shared })

def maybe_one_borrow :: i64 -> i64 = \v ->
    let shared = Arc.new v
    Maybe.or (-1) (Maybe { let! _x = Some 1i64; return Arc.strong_count (ref shared) })

def maybe_if_branch :: i64 -> i64 = \flag ->
    let shared = Arc.new 5i64
    let m = if flag > 0 then Maybe { let! _x = Some 1i64; return count_owned shared } else None
    Maybe.or (-1) m

def maybe_match_result :: i64 -> i64 = \flag ->
    let shared = Arc.new 5i64
    let m = match flag > 0 with
        | true -> Maybe { let! _x = Some 1i64; return count_owned shared }
        | false -> None
    Maybe.or (-1) m

def maybe_record_field :: i64 -> i64 = \v ->
    let shared = Arc.new v
    let h = Holder { item: Maybe { let! _x = Some 1i64; return count_owned shared } }
    Maybe.or (-1) h.item

def maybe_own_arg :: i64 -> i64 = \v ->
    let shared = Arc.new v
    take_maybe (Maybe { let! _x = Some 1i64; return count_owned shared })

def result_one_move :: i64 -> i64 = \v ->
    let shared = Arc.new v
    let r: Result<i64, string> = Result { let! _x = Ok 1i64; return count_owned shared }
    Result.or (-1) r

def result_two_move :: i64 -> i64 = \v ->
    let shared = Arc.new v
    let r: Result<i64, string> = Result { let! _x = Ok 1i64; let! _y = Ok 2i64; return count_owned shared }
    Result.or (-1) r

def result_one_borrow :: i64 -> i64 = \v ->
    let shared = Arc.new v
    let r: Result<i64, string> = Result { let! _x = Ok 1i64; return Arc.strong_count (ref shared) }
    Result.or (-1) r

def arc_drop_mid_body :: i64 -> i64 = \v ->
    let log = Arc.new (Atomic.create 0)
    let log_in = Arc.share (ref log)
    let held = Arc.new (Level { depth: v, log: Arc.share (ref log) })
    let r = Maybe {
        let! _x = Some 1i64
        drop_level_arc held
        let after_move = Atomic.load (Arc.get (ref log_in))
        return after_move
    }
    Maybe.or (-1) r * 10 + Atomic.load (Arc.get (ref log))

def rec tail_arc_loop :: i64 -> Maybe<i64> = \n -> Maybe {
    let! x = Some n
    let held = Arc.new x
    if Arc.strong_count (ref held) != 1 then return (-1)
    elif x == 0 then return 0
    else return! tail_arc_loop (x - 1)
}

def tail_arc :: i64 -> i64 = \n ->
    Maybe.or 99 (tail_arc_loop n)

test "gb45 ownership under coverage" =
    assert (with_block 1 == 6)
    assert (with_call 1 == 0)
    assert (descend_order 2 == 211)
    assert (maybe_one_move 5 == 1)
    assert (maybe_two_move 5 == 1)
    assert (maybe_one_borrow 5 == 1)
    assert (maybe_if_branch 1 == 1)
    assert (maybe_match_result 1 == 1)
    assert (maybe_record_field 5 == 1)
    assert (maybe_own_arg 5 == 1)
    assert (result_one_move 5 == 1)
    assert (result_two_move 5 == 1)
    assert (result_one_borrow 5 == 1)
    assert (arc_drop_mid_body 7 == 77)
    assert (tail_arc 1000000 == 0)
"#;
    let root = project("gb24-gb45", &[("Main.tz", source)]);
    for optimization in ["-O0", "-O3"] {
        let report = root.join(format!("gb45{optimization}.info"));
        let output = tsuzuri(
            &root,
            &[
                "--coverage",
                report.to_str().unwrap(),
                "--stack-size",
                "8MiB",
                optimization,
            ],
        );
        assert!(output.status.success(), "{optimization}: {output:?}");
        let lcov = fs::read_to_string(&report).unwrap();
        // `maybe_match_result` ran once and took the `| true ->` arm once (no double-count from
        // the synthesized `$ce_match` inside the arm body).
        assert!(lcov.contains("DA:59,1\n"), "{optimization}:\n{lcov}");
        // `with_block`'s inlined continuation line ran once.
        assert!(lcov.contains("DA:19,1\n"), "{optimization}:\n{lcov}");
    }
    clean(&root);
}

#[test]
fn pb61_coverage_matches_o0_and_o3_across_lambdas_matches_control_and_traps() {
    // PB61: immediate lambdas, known-constructor `match`, short-circuit `&&`/`||`, early
    // `return`, `try`, multi-callsite inlined helpers, non-trapping fused pipelines, and
    // `Domain.run` catching a mid-pipeline trap must all produce identical LCOV at `-O0` and `-O3`.
    let source = r#"def half :: own i64 -> i64 = \x ->
    x / 2

def imm_and_known :: own i64 -> i64 = \n ->
    let doubled = (\v ->
        v * 2
    ) n
    let matched = match Maybe.Some doubled with
    | Maybe.Some v ->
        v + 1
    | Maybe.None ->
        999
    matched

def logic_and_return :: own i64 -> own i64 -> i64 = \a b ->
    if a < 0 then
        return -1
    let ok = a > 0 && (
        b > 0
    )
    let any = a == 0 || (
        b == 0
    )
    let base = half a + half b + half (a + b)
    if ok || any then
        base + 1
    else
        base

def apply_twice :: own (i64 -> i64) -> i64 -> i64 = \f x ->
    f x + f (x + 2)

def inlined_both :: own i64 -> i64 = \x ->
    let h = \v -> half v
    apply_twice h x

def with_try :: own i64 -> i64 = \x ->
    let r = try
        @checked (x + 1)
    with
    | e ->
        e
    match r with
    | Result.Ok v -> v
    | Result.Error _ -> -1

def step_val :: own i64 -> i64 = \v ->
    v + 1

def trapping_pipe :: ref [i64] -> i64 = \xs ->
    xs
    |> Array.map (\v -> step_val v)
    |> Array.map (\v -> 100 / (v - 1))
    |> Array.sum

def safe_pipe :: ref [i64] -> i64 = \xs ->
    xs
    |> Array.filter (\v -> v % 2 == 0)
    |> Array.map (\v -> v * 3 + 1)
    |> Array.fold (\acc v -> acc + v) 0

test "pb61_all" =
    assert (imm_and_known 5 == 11)
    assert (logic_and_return (-2) 3 == -1)
    assert (logic_and_return 4 2 == 7)
    assert (logic_and_return 0 5 == 5)
    assert (inlined_both 4 == 5)
    assert (with_try 10 == 11)
    assert (with_try 9223372036854775807 == -1)
    assert (safe_pipe (ref [1, 2, 3, 4, 5, 6]) == 39)
    let trapped = Domain.run (\() -> trapping_pipe (ref [1, 0, 2]))
    assert (Result.is_err (ref trapped))
"#;
    let root = project("pb61-all", &[("Main.tz", source)]);
    let o0_report = root.join("o0.info");
    let o3_report = root.join("o3.info");
    for (opt, report) in [("-O0", &o0_report), ("-O3", &o3_report)] {
        let output = tsuzuri(&root, &["--coverage", report.to_str().unwrap(), opt]);
        assert!(
            output.status.success(),
            "{opt}: stdout={} stderr={}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
    }
    let o0_lcov = fs::read_to_string(&o0_report).unwrap();
    let o3_lcov = fs::read_to_string(&o3_report).unwrap();
    assert_eq!(
        o0_lcov, o3_lcov,
        "LCOV must match identically between -O0 and -O3"
    );
    // Verify `step_val` ran for all 3 elements of `[1, 0, 2]` before the second stage trapped on 0.
    assert!(o3_lcov.contains("FNDA:3,Main.step_val\n"), "{o3_lcov}");
    // Verify `half` ran 8 times (6 across `logic_and_return` + 2 inlined inside `inlined_both`).
    assert!(o3_lcov.contains("FNDA:8,Main.half\n"), "{o3_lcov}");
    // Verify `Maybe.None` dead arm stayed 0 and `try` handler ran once.
    assert!(o3_lcov.contains("DA:12,0\n"), "{o3_lcov}");
    assert!(o3_lcov.contains("DA:42,1\n"), "{o3_lcov}");

    // Verify `safe_pipe` is fully fused and `inlined_both` inlines `apply_twice` + `half` at both
    // call sites while duplicating `half`'s coverage counter 1-to-1.
    let module = tsuzuri::analyze(source).unwrap();
    let plan = tsuzuri::coverage::plan(&module);
    let ir = tsuzuri::llvm::emit_test_runner_with(
        &module,
        &[0],
        tsuzuri::llvm::TestRunnerOptions {
            coverage: Some(&plan),
            simplify: true,
            ..tsuzuri::llvm::TestRunnerOptions::default()
        },
    )
    .unwrap();
    let body_of = |symbol: &str| -> String {
        let start = ir
            .lines()
            .position(|line| line.starts_with("define ") && line.contains(symbol))
            .unwrap_or_else(|| panic!("missing {symbol}"));
        ir.lines()
            .skip(start)
            .take_while(|line| *line != "}")
            .collect::<Vec<_>>()
            .join("\n")
    };
    let safe_ir = body_of("@tz.fn.Main.safe_pipe(");
    assert!(!safe_ir.contains("Array.filter"), "{safe_ir}");
    assert!(!safe_ir.contains("Array.map"), "{safe_ir}");
    assert!(!safe_ir.contains("Array.fold"), "{safe_ir}");
    assert!(!safe_ir.contains("@tz.specialized"), "{safe_ir}");
    assert!(!safe_ir.contains("Vec.empty"), "{safe_ir}");
    assert!(!safe_ir.contains("Vec.push_mut"), "{safe_ir}");
    assert!(!safe_ir.contains("Vec.to_array"), "{safe_ir}");
    assert!(!safe_ir.contains("@tz.alloc"), "{safe_ir}");
    let safe_counters = safe_ir
        .lines()
        .filter(|line| line.contains("atomicrmw add"))
        .count();
    assert_eq!(safe_counters, 4, "{safe_ir}");

    let both_ir = body_of("@tz.fn.Main.inlined_both(");
    assert!(!both_ir.contains("@tz.fn.Main.apply_twice("), "{both_ir}");
    assert!(!both_ir.contains("$lambda"), "{both_ir}");
    // 1 for `inlined_both`, 1 for inlined `apply_twice`, 2 for the two inlined copies of `h`.
    let both_counters = both_ir
        .lines()
        .filter(|line| line.contains("atomicrmw add"))
        .count();
    assert_eq!(both_counters, 4, "{both_ir}");
    clean(&root);
}

#[test]
fn pb61_non_inlined_counted_callees_preserve_coverage_counts_under_o3() {
    let source = r#"@inline(never)
def is_even_counted :: i64 -> bool = \v -> v % 2 == 0

@inline(never)
def bump_counted :: i64 -> i64 = \v -> v + 1

def check_non_inlined :: ref [i64] -> i64 = \xs ->
    let evens = Array.filter is_even_counted xs
    let mapped = Array.map bump_counted xs
    let has_big = Array.exists (\v -> v > 3) (ref mapped)
    let mapped_len = (Array.map bump_counted xs).length
    evens.length + mapped_len + (if has_big then 1 else 0)

test "non-inlined counted helpers" =
    assert (check_non_inlined (ref [1, 2, 3, 4]) == 7)
"#;
    let root = project("pb61-non-inlined", &[("Main.tz", source)]);
    let o0_report = root.join("o0.info");
    let o3_report = root.join("o3.info");
    let o0_out = Command::new(env!("CARGO_BIN_EXE_tsuzuri"))
        .arg("test")
        .arg(&root)
        .args(["--coverage", o0_report.to_str().unwrap(), "-O0"])
        .env(tsuzuri::llvm::SIMPLIFY_VARIABLE, "off")
        .output()
        .unwrap();
    assert!(
        o0_out.status.success(),
        "-O0 off: stdout={} stderr={}",
        String::from_utf8_lossy(&o0_out.stdout),
        String::from_utf8_lossy(&o0_out.stderr)
    );
    let o3_out = tsuzuri(&root, &["--coverage", o3_report.to_str().unwrap(), "-O3"]);
    assert!(
        o3_out.status.success(),
        "-O3: stdout={} stderr={}",
        String::from_utf8_lossy(&o3_out.stdout),
        String::from_utf8_lossy(&o3_out.stderr)
    );
    let o0_lcov = fs::read_to_string(&o0_report).unwrap();
    let o3_lcov = fs::read_to_string(&o3_report).unwrap();
    assert_eq!(o3_lcov, o0_lcov, "non-inlined counted helper LCOV drift");
    // `is_even_counted` must run exactly 4 times (not 8 via 2-pass filter).
    assert!(
        o3_lcov.contains("FNDA:4,Main.is_even_counted\n"),
        "{o3_lcov}"
    );
    // `bump_counted` runs 4 times for `mapped` + 4 times for `mapped_len` (not skipped by len/exists).
    assert!(o3_lcov.contains("FNDA:8,Main.bump_counted\n"), "{o3_lcov}");
    clean(&root);
}
