use tsuzuri::{parser, syntax::SourceKind};

/// How a trapped program is reported: `llvm.trap` raises a signal on Unix, and on Windows it ends the process
/// with STATUS_ILLEGAL_INSTRUCTION (0xC000001D, or -1073741795 as the signed exit code).
const TRAPPED: &str = if cfg!(windows) {
    "trapped or exited with code -1073741795"
} else {
    "trapped or terminated by signal"
};

#[test]
fn native_and_wasm_tests_are_isolated_filtered_and_ordered() {
    let module = tsuzuri::analyze("test \"passes\" = assert true\ntest \"traps\" = assert false\ntest \"passes after trap\" = assert (2 + 2 == 4)").unwrap();
    for target in [
        tsuzuri::driver::Target::Native,
        tsuzuri::driver::Target::Wasm32,
    ] {
        for optimization in [0, 3] {
            let options = tsuzuri::driver::TestOptions {
                target,
                optimization,
                filter: None,
                indices: Vec::new(),
                wasm_max_memory: None,
                wasm_stack_size: None,
                ..Default::default()
            };
            let report = tsuzuri::driver::run_tests(&module, &options).unwrap();
            assert_eq!(
                report
                    .results
                    .iter()
                    .map(|result| result.case.index)
                    .collect::<Vec<_>>(),
                vec![0, 1, 2]
            );
            assert_eq!(
                report
                    .results
                    .iter()
                    .map(|result| result.failure.is_some())
                    .collect::<Vec<_>>(),
                vec![false, true, false]
            );
            let filtered = tsuzuri::driver::run_tests(
                &module,
                &tsuzuri::driver::TestOptions {
                    filter: Some("passes".into()),
                    ..options
                },
            )
            .unwrap();
            assert_eq!(filtered.results.len(), 2);
            assert_eq!(filtered.ignored, 1);
            assert!(
                filtered
                    .results
                    .iter()
                    .all(|result| result.failure.is_none())
            );
        }
    }
}

#[test]
fn wasm_memory_options_reach_the_wasm_test_link() {
    let module = tsuzuri::analyze(include_str!("fixtures/wasm_memory/Main.tz")).unwrap();
    let failures = |wasm_max_memory| {
        tsuzuri::driver::run_tests(
            &module,
            &tsuzuri::driver::TestOptions {
                target: tsuzuri::driver::Target::Wasm32,
                wasm_max_memory,
                ..Default::default()
            },
        )
        .unwrap()
        .results
        .iter()
        .filter(|result| result.failure.is_some())
        .map(|result| result.case.name.clone())
        .collect::<Vec<_>>()
    };
    assert_eq!(failures(None), ["allocates 32 MiB"]);
    assert!(failures(Some(67108864)).is_empty());
    // Above 2 GiB the heap compares the remaining room and functions check the stack.
    assert!(failures(Some(4294901760)).is_empty());
    let wasm64 = tsuzuri::driver::run_tests(
        &module,
        &tsuzuri::driver::TestOptions {
            target: tsuzuri::driver::Target::Wasm64,
            ..Default::default()
        },
    );
    match wasm64 {
        Ok(report) => assert_eq!(
            report
                .results
                .iter()
                .filter(|result| result.failure.is_some())
                .map(|result| result.case.name.as_str())
                .collect::<Vec<_>>(),
            ["allocates 32 MiB"]
        ),
        // Node.js before 24 has no memory64; tests/wasm64.mjs covers the run on Node.js 24.
        Err(error) => assert!(
            error.code == "E2002" && error.message.contains("memory64 support"),
            "{error:?}"
        ),
    }
    let native = tsuzuri::driver::run_tests(
        &module,
        &tsuzuri::driver::TestOptions {
            wasm_max_memory: Some(67108864),
            ..Default::default()
        },
    )
    .unwrap_err();
    assert_eq!(native.code, "E2000");
}

#[test]
fn cli_reports_json_filters_and_failures_without_main() {
    use std::{
        fs,
        process::Command,
        time::{SystemTime, UNIX_EPOCH},
    };
    let root = std::env::temp_dir().join(format!(
        "tsuzuri-tests-{}-{}",
        std::process::id(),
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    fs::create_dir(&root).unwrap();
    fs::write(root.join("Specs.tz"), "test \"passes\" = { let expected = \"ok\"; let actual = \"ok\"; Test.equal expected actual; Test.is_true (expected.length == actual.length) }\ntest \"fails\" = Test.is_true false\ntest \"passes later\" = { let expected = 1; let actual = 2; Test.not_equal expected actual }").unwrap();
    for target in ["native", "wasm32"] {
        let output = Command::new(env!("CARGO_BIN_EXE_tsuzuri"))
            .arg("test")
            .arg(&root)
            .args(["--json", "--target", target])
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(1), "{output:?}");
        let stdout = String::from_utf8(output.stdout).unwrap();
        let lines: Vec<_> = stdout.lines().collect();
        assert_eq!(
            lines.len(),
            4,
            "{stdout}\n{}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert!(lines[0].contains("\"index\":0") && lines[0].contains("\"status\":\"passed\""));
        assert!(lines[1].contains("\"index\":1") && lines[1].contains("\"status\":\"failed\""));
        assert!(lines[2].contains("\"index\":2") && lines[2].contains("\"status\":\"passed\""));
        assert!(lines[3].contains("\"passed\":2,\"failed\":1,\"ignored\":0"));
        let stderr = String::from_utf8(output.stderr).unwrap();
        assert!(
            stderr.contains("\"code\":\"E2006\"") && stderr.contains("Specs.tz"),
            "{stderr}"
        );
        let output = Command::new(env!("CARGO_BIN_EXE_tsuzuri"))
            .arg("test")
            .arg(&root)
            .args(["--filter", "Specs.passes", "--target", target, "-O3"])
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");
        assert!(String::from_utf8_lossy(&output.stdout).contains("2 passed; 0 failed; 1 ignored"));
    }
    let output = Command::new(env!("CARGO_BIN_EXE_tsuzuri"))
        .arg("test")
        .arg(&root)
        .args(["--target", "wasm32"])
        .env("PATH", root.join("missing-tools"))
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&output.stderr).contains("E2002"));
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn normal_emission_excludes_test_only_code_and_specializations() {
    let module = tsuzuri::analyze("private def helper :: i64 -> i64\nfn helper value = value + 1\n\
        def id :: 'a -> 'a\nfn id value = value\n\
        test \"first\" = { let values = new [1, 2]; let apply = value -> id (helper value); assert (apply 0 == 1 && values.length == 2) }\n\
        test \"second\" = assert false\n\
        export def answer :: i64\nfn answer = 42").unwrap();
    for wasm in [false, true] {
        let normal =
            tsuzuri::llvm::emit_target(&module, tsuzuri::llvm::Entry::Library, wasm).unwrap();
        assert!(normal.contains("@tz_answer"));
        for excluded in [
            "$test",
            "$lambda",
            "Main.id.$mono",
            "Main.helper",
            "@tsuzuri_test_",
            "@malloc",
        ] {
            assert!(!normal.contains(excluded), "{excluded}\n{normal}");
        }
        let runner = tsuzuri::llvm::emit_test_runner(&module, &[0], wasm).unwrap();
        assert!(runner.contains("@tsuzuri_test_count"));
        assert!(runner.contains("@tsuzuri_test_run"));
        assert!(runner.contains("Main.$test.0"));
        assert!(!runner.contains("Main.$test.1"));
        assert!(!runner.contains("@tz_answer"));
        assert!(runner.contains("Main.id.$mono"));
        assert!(runner.contains("Main.helper"));
        assert_eq!(
            runner,
            tsuzuri::llvm::emit_test_runner(&module, &[0], wasm).unwrap()
        );
    }
}

#[test]
fn cli_discovers_without_tools_and_selects_duplicate_names_by_index() {
    use std::{
        fs,
        process::Command,
        time::{SystemTime, UNIX_EPOCH},
    };
    let root = std::env::temp_dir().join(format!(
        "tsuzuri-discovery-{}-{}",
        std::process::id(),
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    fs::create_dir(&root).unwrap();
    fs::write(root.join("Specs.tz"), "/* test \"not a test\" = () */\ntest \"same \u{1f600}\" = assert false\ntest \"same \u{1f600}\" = assert true").unwrap();
    let listing = Command::new(env!("CARGO_BIN_EXE_tsuzuri"))
        .arg("test")
        .arg(&root)
        .args(["--list", "--json"])
        .env("PATH", root.join("missing-tools"))
        .env("TSUZURI_CLANG", root.join("missing-clang"))
        .output()
        .unwrap();
    assert!(listing.status.success(), "{listing:?}");
    let cases: Vec<serde_json::Value> = String::from_utf8(listing.stdout)
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    assert_eq!(cases.len(), 2);
    assert_eq!(cases[0]["index"], 0);
    assert_eq!(cases[1]["index"], 1);
    assert_eq!(cases[0]["name"], cases[1]["name"]);
    assert_eq!(
        cases[0]["range"]["start"],
        serde_json::json!({"line": 1, "character": 5})
    );
    assert_eq!(cases[0]["range"]["end"]["character"], 14);
    assert_eq!(cases[0]["path"], root.join("Specs.tz").to_str().unwrap());
    for target in ["native", "wasm32"] {
        for optimization in ["-O0", "-O3"] {
            let selected = Command::new(env!("CARGO_BIN_EXE_tsuzuri"))
                .arg("test")
                .arg(&root)
                .args(["--json", "--index", "1", "--target", target, optimization])
                .output()
                .unwrap();
            assert!(selected.status.success(), "{selected:?}");
            let output = String::from_utf8(selected.stdout).unwrap();
            assert!(output.contains("\"index\":1"), "{output}");
            assert!(!output.contains("\"index\":0"), "{output}");
            assert!(
                output.contains("\"passed\":1,\"failed\":0,\"ignored\":1"),
                "{output}"
            );
        }
    }
    let invalid = Command::new(env!("CARGO_BIN_EXE_tsuzuri"))
        .arg("test")
        .arg(&root)
        .args(["--list", "--index", "2", "--json"])
        .output()
        .unwrap();
    assert!(!invalid.status.success());
    assert!(String::from_utf8_lossy(&invalid.stderr).contains("E2000"));
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn tests_are_checked_and_keep_private_dependencies_reachable() {
    let module = tsuzuri::analyze("private def helper :: i64 -> i64\nfn helper value = value + 1\n\
        test \"uses private and lambda\" = { let calculate = value -> helper value; assert (calculate 1 == 2) }\n\
        test \"builder\" = { let value = Maybe { let! number = Some 2; return number }; assert (Maybe.get value == 2) }").unwrap();
    assert_eq!(module.tests.len(), 2);
    assert!(module.warnings.is_empty(), "{:?}", module.warnings);
    for test in &module.tests {
        assert_eq!(
            module.functions[test.function].origin.test,
            Some(test.index)
        );
        assert_eq!(
            module.functions[test.function].signature.result,
            tsuzuri::check::Type::Unit
        );
    }
    assert_eq!(
        tsuzuri::analyze("test \"bad type\" = 42").unwrap_err().code,
        "E1003"
    );
    assert_eq!(
        tsuzuri::analyze(
            "test \"moved\" = { let value = \"x\"; let _used = value; assert (value.length == 1) }"
        )
        .unwrap_err()
        .code,
        "E1012"
    );
    tsuzuri::analyze_modules(&[("Specs.tz", "test \"ok\" = assert true")]).unwrap();
    // Test listings name a nested module as source code does.
    let nested =
        tsuzuri::analyze_modules(&[("Geometry/Specs.tz", "test \"ok\" = assert true")]).unwrap();
    assert_eq!(nested.tests[0].module, "Geometry::Specs");
    tsuzuri::analyze_modules(&[(
        "Builder.tc",
        "def Return :: unit -> unit\nfn Return value = value\ntest \"ok\" = assert true",
    )])
    .unwrap();
    assert_eq!(
        tsuzuri::analyze_modules(&[("Traits.tt", "test \"bad\" = assert true")])
            .unwrap_err()
            .code,
        "E1018"
    );
}

#[test]
fn shared_specializations_work_in_normal_and_selected_test_roots() {
    let module = tsuzuri::analyze("def identity :: 'a -> 'a\nfn identity value = value\n\
        export def answer :: i64\nfn answer = identity 42\n\
        test \"one\" = assert (identity 1 == 1)\ntest \"two\" = assert (identity 2 == 2)\n\
        test \"parallel\" = { let results = Parallel.init 1 (\\_index -> identity 3); assert (results[0] == 3) }").unwrap();
    for target in [
        tsuzuri::driver::Target::Native,
        tsuzuri::driver::Target::Wasm32,
    ] {
        let normal = tsuzuri::llvm::emit_target(
            &module,
            tsuzuri::llvm::Entry::Library,
            target == tsuzuri::driver::Target::Wasm32,
        )
        .unwrap();
        assert!(normal.contains("Main.identity.$mono"));
        assert!(!normal.contains("$test"));
        let report = tsuzuri::driver::run_tests(
            &module,
            &tsuzuri::driver::TestOptions {
                target,
                optimization: 3,
                filter: None,
                indices: Vec::new(),
                wasm_max_memory: None,
                wasm_stack_size: None,
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(report.results.len(), 3);
        assert!(
            report.results.iter().all(|result| result.failure.is_none()),
            "{report:?}"
        );
    }
}

#[test]
fn parser_keeps_tests_separate_and_preserves_names_and_spans() {
    let source = "test \"same\"=assert true\ntest \"same\"=\n  let value=1\n  assert(value==1)\ntest \"\" = ()";
    let program = parser::parse(source).unwrap();
    assert_eq!(program.tests.len(), 3);
    assert!(program.functions.is_empty());
    assert!(program.entry.is_none());
    assert_eq!(program.tests[0].name, "same");
    assert_eq!(program.tests[1].name, "same");
    assert_eq!(program.tests[2].name, "");
    assert_eq!(
        &source[program.tests[0].name_span.start..program.tests[0].name_span.end],
        "\"same\""
    );
    let formatted =
        tsuzuri::formatter::format_source("Specs.tz", source, SourceKind::Code).unwrap();
    assert_eq!(parser::parse(&formatted.formatted).unwrap().tests.len(), 3);
    for invalid in [
        "let test = 1",
        "test 1 = ()",
        "test \"bad\"",
        "private test \"bad\" = ()",
        "export test \"bad\" = ()",
        "{ test \"bad\" = () }",
        "test \"\\uD800\" = ()",
    ] {
        assert!(parser::parse(invalid).is_err(), "{invalid}");
    }
}

#[test]
fn cli_builds_one_test_with_debug_information_without_running_it() {
    use std::{
        fs,
        process::Command,
        time::{SystemTime, UNIX_EPOCH},
    };
    let root = std::env::temp_dir().join(format!(
        "tsuzuri-debug-test-{}-{}",
        std::process::id(),
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    fs::create_dir(&root).unwrap();
    fs::write(
        root.join("Specs.tz"),
        "test \"passes\" = assert true\ntest \"body\" =\n    let total = 40 + 2\n    assert (total == 42)\ntest \"fails\" = assert false\n",
    )
    .unwrap();
    let runner = root.join("out").join("runner");
    let debug = |index: &str| {
        Command::new(env!("CARGO_BIN_EXE_tsuzuri"))
            .arg("test")
            .arg(&root)
            .args(["--index", index, "-g", "-o"])
            .arg(&runner)
            .arg("--json")
            .output()
            .unwrap()
    };
    for (index, passes) in [("1", true), ("2", false)] {
        let output = debug(index);
        assert!(output.status.success(), "{output:?}");
        let stdout = String::from_utf8(output.stdout).unwrap();
        let record: serde_json::Value = serde_json::from_str(stdout.trim()).unwrap();
        assert_eq!(record["type"], "debug");
        assert_eq!(record["index"], index.parse::<u64>().unwrap());
        assert_eq!(record["module"], "Specs");
        assert_eq!(record["arguments"], serde_json::json!(["0"]));
        let program = std::path::PathBuf::from(record["program"].as_str().unwrap());
        assert_eq!(
            fs::canonicalize(&program).unwrap(),
            fs::canonicalize(&runner).unwrap()
        );
        // The runner holds only the selected test, which argument 0 runs; the build ran nothing.
        let status = Command::new(&program).arg("0").status().unwrap();
        assert_eq!(status.success(), passes, "{status:?}");
        assert!(!Command::new(&program).arg("1").status().unwrap().success());
        if cfg!(target_os = "macos") {
            let mut dwarf = runner.clone().into_os_string();
            dwarf.push(".dwarf");
            assert!(fs::metadata(dwarf).unwrap().len() > 0);
        } else if cfg!(target_os = "linux") {
            let bytes = fs::read(&program).unwrap();
            assert!(bytes.windows(11).any(|window| window == b".debug_info"));
        }
    }
    let missing = debug("3");
    assert!(!missing.status.success());
    assert!(String::from_utf8_lossy(&missing.stderr).contains("E2000"));
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn failed_tests_show_the_end_of_their_stderr() {
    use std::{fs, process::Command};
    let root = std::env::temp_dir().join(format!("tsuzuri-stderr-{}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    fs::create_dir_all(&root).unwrap();
    fs::write(
        root.join("Specs.tz"),
        "test \"quiet pass\" = { let message = \"hidden\"; Debug.print (ref message); assert true }\n\
         test \"loud failure\" = { let message = \"shown\"; Debug.print (ref message); assert false }\n",
    )
    .unwrap();
    let text = Command::new(env!("CARGO_BIN_EXE_tsuzuri"))
        .arg("test")
        .arg(&root)
        .output()
        .unwrap();
    assert_eq!(text.status.code(), Some(1));
    let stdout = String::from_utf8(text.stdout).unwrap();
    assert!(
        stdout.contains(&format!(
            "ok 1 - Specs quiet pass\nnot ok 2 - Specs loud failure\n  failure: {TRAPPED}\n  shown\n"
        )),
        "{stdout}"
    );
    assert!(!stdout.contains("hidden"), "{stdout}");
    let json = Command::new(env!("CARGO_BIN_EXE_tsuzuri"))
        .arg("test")
        .arg(&root)
        .arg("--json")
        .output()
        .unwrap();
    let lines: Vec<serde_json::Value> = String::from_utf8(json.stdout)
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    assert!(lines[0].get("output").is_none(), "{}", lines[0]);
    assert_eq!(lines[1]["output"], "shown\n");
    fs::remove_dir_all(root).unwrap();
}

#[cfg(unix)]
#[test]
fn runner_caches_runtime_whole_binary_and_split_units_while_rerunning_tests() {
    use std::{
        fs,
        os::unix::fs::PermissionsExt,
        process::Command,
        time::{SystemTime, UNIX_EPOCH},
    };
    let root = std::env::temp_dir().join(format!(
        "tsuzuri-runner-cache-{}-{}",
        std::process::id(),
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let project = root.join("project");
    let cache = root.join("cache");
    fs::create_dir_all(&project).unwrap();
    fs::create_dir_all(&cache).unwrap();
    let real_clang = std::env::var("TSUZURI_CLANG").unwrap_or_else(|_| "clang".into());
    let log_file = root.join("clang.log");
    let wrapper = root.join("clang-wrap.sh");
    fs::write(
        &wrapper,
        format!(
            "#!/bin/sh\nprintf '%s\\n' \"$*\" >> '{}'\nexec '{}' \"$@\"\n",
            log_file.display(),
            real_clang
        ),
    )
    .unwrap();
    fs::set_permissions(&wrapper, fs::Permissions::from_mode(0o755)).unwrap();

    let marker = root.join("marker.txt");
    fs::write(&marker, "run-1").unwrap();
    fs::write(
        project.join("Alpha.tz"),
        "def value :: unit -> i64\nfn value _unit = 10\ntest \"alpha\" = assert (value () == 10)\n",
    )
    .unwrap();
    fs::write(
        project.join("Beta.tz"),
        "def value :: unit -> i64\nfn value _unit = 20\ntest \"beta\" = assert (value () == 20)\n",
    )
    .unwrap();
    fs::write(
        project.join("Gamma.tz"),
        format!(
            "test \"reads marker\" =\n    let res = File.reads \"{}\"\n    match res with\n    | Ok _ -> assert true\n    | Error _ -> assert false\n",
            marker.display()
        ),
    )
    .unwrap();

    let take_calls = || -> Vec<String> {
        let content = fs::read_to_string(&log_file).unwrap_or_default();
        let _ = fs::write(&log_file, "");
        content.lines().map(str::to_owned).collect()
    };
    let run_cli = |extra: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_tsuzuri"))
            .arg("test")
            .arg(&project)
            .args(extra)
            .env("TSUZURI_CACHE_DIR", &cache)
            .env("TSUZURI_CLANG", &wrapper)
            .env("TSUZURI_CODEGEN_UNITS", "split")
            .output()
            .unwrap()
    };

    // Cold run populates runtime/, units/, and builds/.
    let first = run_cli(&[]);
    assert!(first.status.success(), "{first:?}");
    let cold_calls = take_calls();
    let cold_c = cold_calls
        .iter()
        .filter(|line| line.contains("-x c "))
        .count();
    let cold_ll = cold_calls
        .iter()
        .filter(|line| line.contains("-x ir "))
        .count();
    assert!(
        cold_c >= 2,
        "expected runtime C compiles on cold run: {cold_calls:?}"
    );
    assert!(
        cold_ll >= 3,
        "expected split unit compiles on cold run: {cold_calls:?}"
    );

    // Warm run with modified runtime data file: 0 compile/link calls, yet test body executes freshly.
    fs::remove_file(&marker).unwrap();
    let second = run_cli(&[]);
    assert!(
        !second.status.success(),
        "cached runner binary must still execute tests freshly and detect missing marker"
    );
    let second_calls: Vec<_> = take_calls()
        .into_iter()
        .filter(|line| line != "--version")
        .collect();
    assert!(
        second_calls.is_empty(),
        "unchanged test sources must hit whole-runner cache with zero compile/link calls: {second_calls:?}"
    );

    // Changing --json output format reuses the cached whole-runner binary with zero compile/link calls.
    fs::write(&marker, "run-json").unwrap();
    let json_run = run_cli(&["--json"]);
    assert!(json_run.status.success(), "{json_run:?}");
    let json_calls: Vec<_> = take_calls()
        .into_iter()
        .filter(|line| line != "--version")
        .collect();
    assert!(
        json_calls.is_empty(),
        "--json change must reuse cached whole-runner binary: {json_calls:?}"
    );

    // Filtered run prunes unreferenced tests/runtime (0 C compiles), and repeating it hits the runner cache.
    let filtered = run_cli(&["--filter", "alpha"]);
    assert!(filtered.status.success(), "{filtered:?}");
    let filtered_first = take_calls();
    assert_eq!(
        filtered_first
            .iter()
            .filter(|line| line.contains("-x c "))
            .count(),
        0,
        "filtered run must reuse cached runtime objects: {filtered_first:?}"
    );
    let filtered_again = run_cli(&["--filter", "alpha"]);
    assert!(filtered_again.status.success(), "{filtered_again:?}");
    let filtered_second: Vec<_> = take_calls()
        .into_iter()
        .filter(|line| line != "--version")
        .collect();
    assert!(
        filtered_second.is_empty(),
        "repeated filtered run must hit whole-runner cache: {filtered_second:?}"
    );

    // Editing one module recompiles 0 C runtime files and at most 2 split IR units.
    fs::write(&marker, "run-2").unwrap();
    fs::write(
        project.join("Beta.tz"),
        "def value :: unit -> i64\nfn value _unit = 21\ntest \"beta\" = assert (value () == 21)\n",
    )
    .unwrap();
    let edited = run_cli(&[]);
    assert!(edited.status.success(), "{edited:?}");
    let edit_calls = take_calls();
    let edit_c = edit_calls
        .iter()
        .filter(|line| line.contains("-x c "))
        .count();
    let edit_ll = edit_calls
        .iter()
        .filter(|line| line.contains("-x ir "))
        .count();
    assert_eq!(
        edit_c, 0,
        "runtime C objects must come from <cache>/runtime/: {edit_calls:?}"
    );
    assert!(
        (1..=2).contains(&edit_ll),
        "editing one module must recompile only its unit (1..=2), got {edit_ll}: {edit_calls:?}"
    );

    fs::remove_dir_all(root).unwrap();
}

#[test]
fn ga98_stack_arguments_pass_at_o0_and_o3() {
    let module =
        tsuzuri::analyze_current(include_str!("fixtures/stack_arguments/Main.tz")).unwrap();
    for optimization in [0, 3] {
        let report = tsuzuri::driver::run_tests(
            &module,
            &tsuzuri::driver::TestOptions {
                target: tsuzuri::driver::Target::Native,
                optimization,
                ..Default::default()
            },
        )
        .unwrap_or_else(|e| panic!("-O{optimization}: {}", e.message));
        assert_eq!(report.results.len(), 9, "-O{optimization}");
        for result in &report.results {
            assert!(
                result.failure.is_none(),
                "-O{optimization} {}: {:?}\n{}",
                result.case.name,
                result.failure,
                result.output
            );
        }
    }
}

#[test]
fn gd49_brace_first_test_body_executes_following_assert() {
    let src = "def area :: i64 -> i64 -> i64 = \\w h -> w + h\ntest \"area\" =\n    { let a = area 2 2; assert (a == 4) }\n    assert (area 3 5 == 15)\n";
    let module = tsuzuri::analyze(src).unwrap();
    let report =
        tsuzuri::driver::run_tests(&module, &tsuzuri::driver::TestOptions::default()).unwrap();
    assert_eq!(report.results.len(), 1);
    assert!(report.results[0].failure.is_some());
}

#[cfg(unix)]
#[test]
fn gb29_runner_cache_key_includes_link_attribute_names() {
    use std::{
        fs,
        os::unix::fs::PermissionsExt,
        process::Command,
        time::{SystemTime, UNIX_EPOCH},
    };
    let root = std::env::temp_dir().join(format!(
        "tsuzuri-gb29-{}-{}",
        std::process::id(),
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let project = root.join("project");
    let cache = root.join("cache");
    fs::create_dir_all(&project).unwrap();
    fs::create_dir_all(&cache).unwrap();

    let real_clang = std::env::var("TSUZURI_CLANG").unwrap_or_else(|_| "clang".into());
    let lib_dir = root.join("lib");
    fs::create_dir_all(&lib_dir).unwrap();
    let demo_c = root.join("tzdemo.c");
    let demo_o = root.join("tzdemo.o");
    let demo_a = lib_dir.join("libtzdemo.a");
    fs::write(
        &demo_c,
        "double gb29_demo_unit(double x) { return x + 1.0; }\n",
    )
    .unwrap();
    let cc = Command::new(&real_clang)
        .args(["-c", "-O2"])
        .arg(&demo_c)
        .arg("-o")
        .arg(&demo_o)
        .output()
        .expect("compile test archive object");
    assert!(cc.status.success(), "clang -c failed: {cc:?}");
    let ar = Command::new("ar")
        .args(["rcs"])
        .arg(&demo_a)
        .arg(&demo_o)
        .output()
        .expect("archive test library");
    assert!(ar.status.success(), "ar rcs failed: {ar:?}");

    let log_file = root.join("clang.log");
    let wrapper = root.join("clang-wrap.sh");
    fs::write(
        &wrapper,
        format!(
            "#!/bin/sh\nprintf '%s\\n' \"$*\" >> '{}'\nexec '{}' \"$@\"\n",
            log_file.display(),
            real_clang
        ),
    )
    .unwrap();
    fs::set_permissions(&wrapper, fs::Permissions::from_mode(0o755)).unwrap();

    let main_file = project.join("Main.tz");
    let write_lib = |attr: &str| {
        fs::write(
            &main_file,
            format!(
                "{attr}\nextern \"gb29_demo_unit\" def c_unit :: f64 -> f64\n\ntest \"unit\" = assert (c_unit 0.0 == 1.0)\n\nbench \"unit\" = Bench.of (\\() -> c_unit 0.0)\n"
            ),
        )
        .unwrap();
    };
    let take_calls = || -> Vec<String> {
        let content = fs::read_to_string(&log_file).unwrap_or_default();
        let _ = fs::write(&log_file, "");
        content
            .lines()
            .filter(|line| *line != "--version")
            .map(str::to_owned)
            .collect()
    };
    let run_cli = |args: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_tsuzuri"))
            .args(args)
            .arg(&main_file)
            .env("TSUZURI_CACHE_DIR", &cache)
            .env("TSUZURI_CLANG", &wrapper)
            .env("LIBRARY_PATH", &lib_dir)
            .output()
            .unwrap()
    };

    let mut modes: Vec<&[&str]> = vec![&["test"], &["test", "-O3"], &["bench", "--samples", "1"]];
    if cfg!(feature = "fast-backend") {
        modes.push(&["test", "--backend", "fast"]);
    }

    // 1. Populate cache with a self-contained test-local archive (@link("tzdemo")).
    write_lib("@link(\"tzdemo\")");
    for mode in &modes {
        let out = run_cli(mode);
        assert!(out.status.success(), "{mode:?}: {out:?}");
    }
    let _ = take_calls();

    // 2. Unchanged source hits whole-runner cache without invoking clang for linking.
    let warm = run_cli(&["test"]);
    assert!(warm.status.success(), "{warm:?}");
    let warm_calls = take_calls();
    assert!(
        warm_calls.is_empty(),
        "unchanged @link(\"tzdemo\") must hit runner cache without invoking clang: {warm_calls:?}"
    );

    // 3. Changing @link name to a missing library must miss cache and fail with E2002.
    write_lib("@link(\"no_such_library\")");
    for mode in &modes {
        let out = run_cli(mode);
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(
            !out.status.success() && stderr.contains("E2002"),
            "{mode:?} should fail with E2002: {out:?}\nstderr: {stderr}"
        );
    }

    // 4. Restoring @link("tzdemo") succeeds again.
    write_lib("@link(\"tzdemo\")");
    for mode in [&["test"][..], &["bench", "--samples", "1"][..]] {
        let out = run_cli(mode);
        assert!(out.status.success(), "{mode:?}: {out:?}");
    }

    // 5. On macOS, changing @link(framework = ...) must also miss cache and fail with E2002.
    if cfg!(target_os = "macos") {
        let write_framework = |attr: &str| {
            fs::write(
                &main_file,
                format!(
                    "{attr}\nextern \"cos\" def c_cos :: f64 -> f64\n\ntest \"cos\" = assert (c_cos 0.0 == 1.0)\n\nbench \"cos\" = Bench.of (\\() -> c_cos 0.0)\n"
                ),
            )
            .unwrap();
        };
        write_framework("@link(framework = \"Foundation\")");
        for mode in [&["test"][..], &["bench", "--samples", "1"][..]] {
            let out = run_cli(mode);
            assert!(out.status.success(), "Foundation {mode:?}: {out:?}");
        }
        write_framework("@link(framework = \"NoSuch\")");
        for mode in [&["test"][..], &["bench", "--samples", "1"][..]] {
            let out = run_cli(mode);
            let stderr = String::from_utf8_lossy(&out.stderr);
            assert!(
                !out.status.success() && stderr.contains("E2002"),
                "NoSuch framework {mode:?} should fail with E2002: {out:?}\nstderr: {stderr}"
            );
        }
    }

    fs::remove_dir_all(root).unwrap();
}

/// GE22 Phase 2: `tsuzuri test` and `tsuzuri bench` reserve 256 MiB for the main thread by
/// default, honor `Tsuzuri.toml` `[stack]` and `--stack-size`, report `trap: stack overflow` on
/// exhaustion, and keep reporting sibling tests when one test overflows.
#[test]
fn ge22_native_test_and_bench_stack_reservation_and_overflow_reporting() {
    use std::{
        fs,
        process::Command,
        time::{SystemTime, UNIX_EPOCH},
    };
    let root = std::env::temp_dir().join(format!(
        "tsuzuri-ge22-{}-{}",
        std::process::id(),
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let project = root.join("project");
    let cache = root.join("cache");
    fs::create_dir_all(&project).unwrap();
    fs::create_dir_all(&cache).unwrap();

    let compiler = env!("CARGO_BIN_EXE_tsuzuri");
    let run_cli = |args: &[&str]| {
        #[cfg(unix)]
        {
            Command::new("/bin/sh")
                .args(["-c", "ulimit -S -s 8192 && exec \"$0\" \"$@\""])
                .arg(compiler)
                .args(args)
                .env("TSUZURI_CACHE_DIR", &cache)
                .output()
                .unwrap()
        }
        #[cfg(not(unix))]
        {
            Command::new(compiler)
                .args(args)
                .env("TSUZURI_CACHE_DIR", &cache)
                .output()
                .unwrap()
        }
    };

    let walk_expected = {
        let mut value: i64 = 0;
        for n in 1..=1_000_000i64 {
            value = (value * 3 + n) % 1_000_003;
        }
        value
    };
    let source = format!(
        r#"def rec walk :: i64 -> i64
fn rec walk n = if n == 0 then 0 else (walk (n - 1) * 3 + n) % 1000003

test "million non-tail recursion" =
    assert (walk 1000000 == {walk_expected})

bench "million non-tail recursion" =
    Bench.of (\() -> walk 1000000)
"#
    );
    fs::write(project.join("Main.tz"), &source).unwrap();
    let project_str = project.to_str().unwrap();

    // 1. Depth 1,000,000 non-tail recursion at -O0 passes under default 256 MiB reservation.
    let default_test = run_cli(&["test", project_str, "-O0"]);
    assert!(
        default_test.status.success(),
        "default test failed:\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&default_test.stdout),
        String::from_utf8_lossy(&default_test.stderr)
    );

    // 2. `tsuzuri bench` also applies the 256 MiB default reservation and `--stack-size`.
    let default_bench = run_cli(&["bench", project_str, "-O0", "--samples", "1"]);
    assert!(
        default_bench.status.success(),
        "default bench failed:\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&default_bench.stdout),
        String::from_utf8_lossy(&default_bench.stderr)
    );
    let limited_bench = run_cli(&[
        "bench",
        project_str,
        "-O0",
        "--samples",
        "1",
        "--stack-size",
        "8MiB",
    ]);
    assert!(
        !limited_bench.status.success(),
        "8MiB bench must overflow:\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&limited_bench.stdout),
        String::from_utf8_lossy(&limited_bench.stderr)
    );
    let limited_bench_text = format!(
        "{}\n{}",
        String::from_utf8_lossy(&limited_bench.stdout),
        String::from_utf8_lossy(&limited_bench.stderr)
    );
    assert!(
        limited_bench_text.contains("trap: stack overflow"),
        "8MiB bench must report trap: stack overflow:\n{limited_bench_text}"
    );

    // 3. `Tsuzuri.toml` `[stack] main = "8MiB"` causes the same test to fail with `trap: stack overflow`,
    //    and `--stack-size 256MiB` overrides the manifest.
    fs::write(
        project.join("Tsuzuri.toml"),
        "[package]\nname = \"ge22-test\"\nversion = \"0.1.0\"\n\n[stack]\nmain = \"8MiB\"\n",
    )
    .unwrap();
    let manifest_test = run_cli(&["test", project_str, "-O0"]);
    assert!(
        !manifest_test.status.success(),
        "8MiB manifest test must overflow:\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&manifest_test.stdout),
        String::from_utf8_lossy(&manifest_test.stderr)
    );
    let manifest_text = format!(
        "{}\n{}",
        String::from_utf8_lossy(&manifest_test.stdout),
        String::from_utf8_lossy(&manifest_test.stderr)
    );
    assert!(
        manifest_text.contains("trap: stack overflow"),
        "8MiB manifest test must report trap: stack overflow:\n{manifest_text}"
    );
    let override_test = run_cli(&["test", project_str, "-O0", "--stack-size", "256MiB"]);
    assert!(
        override_test.status.success(),
        "--stack-size 256MiB must override manifest:\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&override_test.stdout),
        String::from_utf8_lossy(&override_test.stderr)
    );

    // 4. Infinite recursion in one test reports `trap: stack overflow` and still outputs sibling test results.
    let sibling_dir = root.join("siblings");
    fs::create_dir_all(&sibling_dir).unwrap();
    fs::write(
        sibling_dir.join("Main.tz"),
        r#"def rec forever :: i64 -> i64
fn rec forever n = forever (n + 1) * 3 + n

test "sibling before" =
    assert (1 + 1 == 2)

test "infinite recursion" =
    assert (forever 0 >= 0)

test "sibling after" =
    assert (2 + 2 == 4)
"#,
    )
    .unwrap();
    let sibling_out = run_cli(&["test", sibling_dir.to_str().unwrap(), "-O0"]);
    assert!(!sibling_out.status.success());
    let stdout = String::from_utf8_lossy(&sibling_out.stdout);
    assert!(
        stdout.contains("ok 1 - Main sibling before")
            && stdout.contains("not ok 2 - Main infinite recursion")
            && stdout.contains("trap: stack overflow")
            && stdout.contains("ok 3 - Main sibling after")
            && stdout.contains("2 passed; 1 failed"),
        "unexpected sibling output:\nstdout:\n{stdout}\nstderr:\n{}",
        String::from_utf8_lossy(&sibling_out.stderr)
    );

    fs::remove_dir_all(root).unwrap();
}
