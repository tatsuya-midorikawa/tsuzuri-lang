use tsuzuri::check::{Type, TypeContext, TypedExprKind};
use tsuzuri::diagnostic::{
    Diagnostic, DiagnosticKind, DiagnosticSet, MAX_REPORTED_ERRORS, MAX_UNIQUE_DIAGNOSTICS, Span,
};
use tsuzuri::{
    analyze, analyze_all, analyze_modules, analyze_modules_all, analyze_modules_with_std_all,
    lexer, llvm, parser,
};

fn errors(source: &str) -> DiagnosticSet {
    let first = analyze_all(source).expect_err(source);
    assert_eq!(first, analyze_all(source).unwrap_err(), "{source}");
    assert!(!first.is_empty());
    assert_eq!(analyze(source).unwrap_err(), first.diagnostics[0]);
    first
}

fn codes(source: &str) -> Vec<&'static str> {
    let set = errors(source);
    assert!(
        set.diagnostics
            .iter()
            .all(|diagnostic| !diagnostic.message.contains("erroneous")),
        "{source}\n{set:?}"
    );
    set.diagnostics
        .iter()
        .map(|diagnostic| diagnostic.code)
        .collect()
}

#[test]
fn collects_function_errors_in_source_order_without_changing_legacy_api() {
    let source = "def z :: i64\nfn z = true\ndef a :: i64\nfn a = \"text\"\n";
    let set = errors(source);
    assert_eq!(set.diagnostics.len(), 2);
    assert!(
        set.diagnostics
            .iter()
            .all(|d| d.code == "E1003" && d.span.source == Some(0))
    );
    assert!(set.diagnostics[0].span.start < set.diagnostics[1].span.start);
    assert_eq!(set.omitted, 0);
    assert!(!set.omitted_is_lower_bound);
    let set = errors("fn a() -> i64 { true }\nfn b() -> i64 { false }");
    assert_eq!(set.diagnostics.len(), 2);
}

#[test]
fn recovers_independent_type_errors_within_one_function() {
    let cases: &[(&str, &[&str])] = &[
        (
            "fn f() -> i64 { let a: i64 = true; let b: bool = 1; 0 }",
            &["E1003", "E1003"],
        ),
        (
            "fn f() -> i64 { missing_one + missing_two }",
            &["E1002", "E1002"],
        ),
        (
            "fn f() -> i64 { if true then missing_one else missing_two }",
            &["E1002", "E1002"],
        ),
        (
            "def add :: i64 -> i64 -> i64\nfn add x y = x + y\ndef f :: i64\nfn f = add missing true",
            &["E1002", "E1003"],
        ),
        (
            "def add :: i64 -> i64 -> i64\nfn add x y = x + y\ndef f :: i64\nfn f = add (true 1) false",
            &["E1005", "E1003"],
        ),
        (
            "fn f() -> i64 { let l = [m0, m1, m2]; 0 }",
            &["E1002", "E1002", "E1002"],
        ),
        (
            "fn f() -> i64 { let values: [i64] = [true, false]; 0 }",
            &["E1003", "E1003"],
        ),
        ("missing_one + missing_two", &["E1002", "E1002"]),
        (
            "def bad :: Missing -> i64\nfn bad x = x\ndef caller :: i64\nfn caller = { let a = bad 1; let b: i64 = true; 0 }",
            &["E1004", "E1003"],
        ),
        (
            "fn f() -> i64 { let x: Missing = 1; let y: i64 = true; 0 }",
            &["E1004", "E1003"],
        ),
        (
            "fn f() -> i64 { let x: Missing = missing; let y: i64 = true; 0 }",
            &["E1004", "E1002", "E1003"],
        ),
        (
            "fn f() -> i64 { let x = match 1 with | 0 -> missing_one | _ -> missing_two; 0 }",
            &["E1002", "E1002"],
        ),
        (
            "fn f() -> i64 { missing_one(missing_two) }",
            &["E1002", "E1002"],
        ),
        (
            "fn f() -> i64 { missing_one |> missing_two }",
            &["E1002", "E1002"],
        ),
        ("fn f() -> i64 { 1 missing }", &["E1005", "E1002"]),
        ("fn f() -> i64 { missing |> 1 }", &["E1002", "E1005"]),
        (
            "fn f() -> i64 { let x = missing; let v = []; 0 }",
            &["E1002", "E1004"],
        ),
    ];
    for &(source, expected) in cases {
        assert_eq!(codes(source), expected, "{source}");
    }
    let set = errors("fn f() -> i64 { missing_one + missing_two }");
    assert_eq!(set.diagnostics[0].message, "unknown value 'missing_one'");
    assert_eq!(set.diagnostics[1].message, "unknown value 'missing_two'");
}

#[test]
fn recovery_does_not_report_cascades() {
    for (source, code) in [
        (
            "fn f() -> i64 { let x = missing; let y = x + 1; let z = y.field; x }",
            "E1002",
        ),
        (
            "fn f() -> i64 { let x = missing; if x then 1 else x }",
            "E1002",
        ),
        (
            "fn f() -> i64 { let x = missing; match x with | Some y -> y | None -> 0 }",
            "E1002",
        ),
        ("fn f() -> i64 { let g = y -> missing; g 1 }", "E1002"),
        ("fn f() -> i64 { let x: Missing = 1; x + 1 }", "E1004"),
        (
            "fn f() -> i64 { let values: [[i64]] = [true, []]; 0 }",
            "E1003",
        ),
        (
            "fn f() -> i64 { let values: [[i64]] = [missing, []]; 0 }",
            "E1002",
        ),
        ("fn f() -> [i64] { if true then missing else [] }", "E1002"),
        ("fn f() -> i64 { let v = [missing, []]; 0 }", "E1002"),
        (
            "fn f() -> i64 { let v = if true then missing else []; 0 }",
            "E1002",
        ),
        ("fn f() -> i64 { let x: Missing = []; 0 }", "E1004"),
        (
            "fn f() -> i64 { let v = [missing, \\x -> x.name]; 0 }",
            "E1002",
        ),
        (
            "fn f() -> i64 { let x = match 1 with | 0 -> missing | _ -> []; 0 }",
            "E1002",
        ),
        ("fn f() -> i64 { missing_fn (\\x -> x.name) }", "E1002"),
        ("fn f() -> i64 { missing_fn (Some []) }", "E1002"),
        ("fn f() -> i64 { missing_fn (1, \\x -> x.name) }", "E1002"),
        (
            "fn f() -> i64 { missing_fn 300000000000000000000 }",
            "E1002",
        ),
        ("fn f() -> i64 { missing_fn &[] }", "E1002"),
    ] {
        assert_eq!(codes(source), [code], "{source}");
    }
}

#[test]
fn recovery_restores_scopes_after_a_failed_construct() {
    let source = "fn f() -> i64 { let r = match (1il, 2il) with | (y, true) -> y | _ -> 0; y }";
    assert_eq!(codes(source), ["E1003", "E1002"]);
    let set = errors(source);
    assert_eq!(set.diagnostics[1].message, "unknown value 'y'");
}

#[test]
fn recovery_limits_match_the_existing_caps() {
    let values = (0..62)
        .map(|index| format!("missing{index}"))
        .collect::<Vec<_>>()
        .join(", ");
    let set = errors(&format!("fn f() -> i64 {{ let values = [{values}]; 0 }}"));
    assert_eq!(set.diagnostics.len(), MAX_REPORTED_ERRORS);
    assert_eq!(set.omitted, 12);
    assert!(!set.omitted_is_lower_bound);
    assert_eq!(
        set.omission_note().as_deref(),
        Some("12 more errors not shown")
    );

    let bindings: String = (0..11)
        .map(|group| {
            let values = (0..100)
                .map(|index| format!("missing{}", group * 100 + index))
                .collect::<Vec<_>>()
                .join(", ");
            format!("let values{group} = [{values}]; ")
        })
        .collect();
    let set = errors(&format!("fn f() -> i64 {{ {bindings}0 }}"));
    assert_eq!(set.diagnostics.len(), MAX_REPORTED_ERRORS);
    assert_eq!(set.omitted, MAX_UNIQUE_DIAGNOSTICS - MAX_REPORTED_ERRORS);
    assert!(set.omitted_is_lower_bound);
    assert_eq!(
        set.omission_note().as_deref(),
        Some("at least 950 more errors not shown")
    );
}

#[test]
fn recovery_keeps_stack_depth_bounded() {
    let nested = format!("{}missing{}", "(".repeat(100), ")".repeat(100));
    let source = format!("fn f() -> i64 {{ let a = {nested}; let b: bool = 1; 0 }}");
    assert_eq!(codes(&source), ["E1002", "E1003"]);
    let nested = (0..=100)
        .map(|index| format!("missing{index}"))
        .collect::<Vec<_>>()
        .join(" + ");
    let set = errors(&format!("fn f() -> i64 {{ {nested} }}"));
    assert_eq!(set.diagnostics.len(), MAX_REPORTED_ERRORS);
    assert_eq!(set.omitted, 51);
    assert!(!set.omitted_is_lower_bound);
}

const CONSUME: &str = "def consume :: string -> unit\nfn consume s = ()\n";
const MIXED_ERRORS: &str = "def consume :: own string -> unit\nfn consume s = ()\ndef f :: i64\nfn f = { let a = missing_one; let s = \"x\"; consume s; consume s; let b = missing_two; 0 }";

#[test]
fn recovers_ownership_errors_on_distinct_roots() {
    for (body, expected) in [
        (
            "let s = \"a\"; let t = \"b\"; consume s; consume s; consume t; consume t",
            &["E1012", "E1012"][..],
        ),
        (
            "let s = \"a\"; consume s; consume s; consume s",
            &["E1012"][..],
        ),
        (
            "let s = \"a\"; let r = &s; consume s; r; let t = \"b\"; consume t; consume t",
            &["E1014", "E1012"][..],
        ),
        (
            "let s = \"a\"; let g = _ -> { let t = \"b\"; consume t; consume t }; consume s; consume s; g ()",
            &["E1012", "E1012"][..],
        ),
    ] {
        let source = format!("{CONSUME}def f :: unit\nfn f = {{ {body} }}");
        assert_eq!(codes(&source), expected, "{source}");
    }
}

#[test]
fn checks_ownership_of_recovered_bodies_without_cascades() {
    assert_eq!(codes(MIXED_ERRORS), ["E1002", "E1012", "E1002"]);
    for (definitions, expected) in [
        (
            "def f :: unit\nfn f = { let s = \"a\"; missing s; consume s }",
            &["E1002"][..],
        ),
        (
            "def f :: unit\nfn f = { let x = missing; consume x; consume x }",
            &["E1002"][..],
        ),
        (
            "def g :: i64\nfn g = true\ndef f :: unit\nfn f = { let s = \"a\"; consume s; consume s }",
            &["E1003", "E1012"][..],
        ),
        (
            "def h :: string -> string\nfn h s = missing\ndef f :: unit\nfn f = { let s = \"a\"; let t = h s; consume s }",
            &["E1002", "E1012"][..],
        ),
        (
            "let x = missing; let s = \"a\"; consume s; consume s",
            &["E1002", "E1012"][..],
        ),
        (
            "def f :: unit\nfn f = { let x: Missing = \"a\"; consume x; consume x }",
            &["E1004"][..],
        ),
        (
            "def h :: &i64 -> &i64\nfn h n = missing\ndef f :: i64 -> i64\nfn f n = { let r = h &n; *r }",
            &["E1002"][..],
        ),
        (
            "def h :: &i64 -> &i64\nfn h n = { let x = missing; n }\ndef f :: i64 -> i64\nfn f n = { let r = h &n; *r }",
            &["E1002"][..],
        ),
        (
            "def h :: &i64 -> &i64\nfn h n = missing\ndef g :: &i64 -> &i64\nfn g n = h n\ndef f :: i64 -> i64\nfn f n = { let r = g &n; *r }",
            &["E1002"][..],
        ),
    ] {
        let source = format!("{CONSUME}{definitions}");
        assert_eq!(codes(&source), expected, "{source}");
    }
}

#[test]
fn cli_json_lists_every_recovered_error_in_order() {
    use std::{
        fs,
        process::Command,
        time::{SystemTime, UNIX_EPOCH},
    };
    let root = std::env::temp_dir().join(format!(
        "tsuzuri-recovered-diagnostics-{}-{}",
        std::process::id(),
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    fs::create_dir(&root).unwrap();
    fs::write(root.join("Main.tz"), MIXED_ERRORS).unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_tsuzuri"))
        .arg("check")
        .arg(&root)
        .arg("--json")
        .output()
        .unwrap();
    fs::remove_dir_all(root).unwrap();
    assert_eq!(output.status.code(), Some(1));
    assert!(output.stdout.is_empty());
    let stderr = String::from_utf8(output.stderr).unwrap();
    let lines: Vec<_> = stderr.lines().collect();
    assert_eq!(lines.len(), 3, "{stderr}");
    for (line, expected) in lines.iter().zip(["E1002", "E1012", "E1002"]) {
        assert!(
            line.starts_with("{\"severity\":\"error\",\"code\":\""),
            "{line}"
        );
        let diagnostic: serde_json::Value = serde_json::from_str(line).unwrap();
        assert_eq!(diagnostic["code"], expected);
    }
}

#[test]
fn recovers_lexer_errors_without_splitting_utf8_or_skipping_next_line() {
    let source = "\"unterminated\n`\n1bad ` /*";
    let latest = tsuzuri::syntax::Edition::LATEST;
    let (tokens, diagnostics) = lexer::lex_all(source, latest);
    assert_eq!(diagnostics.len(), 5, "{diagnostics:?}");
    assert!(diagnostics.iter().all(|d| d.code == "E0001"));
    assert_eq!(lexer::lex(source, latest).unwrap_err(), diagnostics[0]);
    assert_eq!(tokens.last().unwrap().kind, tsuzuri::syntax::TokenKind::End);
    let (_, diagnostics) = lexer::lex_all("日 ` 1__2 \"bad\\q\"\n`", latest);
    assert_eq!(diagnostics.len(), 5);
    for diagnostic in diagnostics {
        assert!("日 ` 1__2 \"bad\\q\"\n`".is_char_boundary(diagnostic.span.start));
        assert!("日 ` 1__2 \"bad\\q\"\n`".is_char_boundary(diagnostic.span.end));
    }
    assert_eq!(errors("` `").diagnostics.len(), 2);
}

#[test]
fn parser_recovers_only_at_balanced_top_level_declarations() {
    for source in [
        "fn first =\nrecord R { x: i64 }\nfn second =\n",
        "fn first() -> i64 {\ntrue + ;\nlet inside = )\n}\nfn second() -> i64 { false + ; }\n",
        "fn first =\nprivate union Choice = Chosen of i64\nfn second =\n",
        "fn rec first =\nand second x =\nfn third =\n",
        "let first =\nlet second =\n",
        "record Bad<'a 'b> { value: 'a }\nrecord Good<'a> { value: 'a }\nfn second =\n",
        "def first :: Maybe<Maybe<i64>>=>\nfn second =\n",
    ] {
        let set =
            parser::parse_with_source_all(source, 7, tsuzuri::syntax::Edition::LATEST).unwrap_err();
        assert_eq!(set.len(), 2, "{source}\n{set:?}");
        assert!(
            set.iter()
                .all(|d| d.code == "E0002" && d.span.source == Some(7))
        );
    }
    // An unclosed explicit block never makes its inner declarations top-level.
    let source = "fn first() -> i64 {\ntrue + ;\nlet inside = )\nfn nested =\n";
    assert_eq!(
        parser::parse_with_source_all(source, 0, tsuzuri::syntax::Edition::LATEST)
            .unwrap_err()
            .len(),
        1
    );
}

#[test]
fn parses_every_source_but_does_not_type_check_broken_fragments() {
    let sources = [
        ("Main.tz", "fn first =\n"),
        ("Other.tz", "fn second =\n"),
        ("Types.tz", "fn third() -> i64 { true }"),
    ];
    let set = analyze_modules_all(&sources).unwrap_err();
    assert_eq!(set.diagnostics.len(), 2);
    assert_eq!(set.diagnostics[0].span.source, Some(0));
    assert_eq!(set.diagnostics[1].span.source, Some(1));
    assert!(set.diagnostics.iter().all(|d| d.code == "E0002"));
    assert_eq!(analyze_modules(&sources).unwrap_err(), set.diagnostics[0]);
}

#[test]
fn poisoned_signatures_suppress_dependent_errors_on_every_expression_surface() {
    for body in [
        "bad 1",
        "bad []",
        "(bad 1).field",
        "(bad 1)[0]",
        "bad 1 as i64",
        "bad 1 + 1",
        "1 + bad 1",
        "! (bad 1)",
        "bad 1 |> identity",
        "identity (bad 1)",
        "(str (bad 1)).length",
        "let x: bool = bad 1; x",
        "[bad 1]",
        "[|bad 1|]",
        "(bad 1, true)",
        "Some (bad 1)",
        "Pair { first: bad 1, second: true }",
        "* (bad 1)",
        "&(bad 1)",
        "&mut (bad 1)",
        "*(bad 1) = 42",
        "if bad 1 then 0 else 1",
        "match bad 1 with | Some x -> x | None -> 0",
        "for x in bad 1 do ()",
        "let f = x -> bad x; f 1",
        "tzroutine { let _value = bad 1 }",
    ] {
        let source = format!(
            "record Pair<'a, 'b> {{ first: 'a, second: 'b }}
             def identity :: 'a -> 'a\nfn identity x = x
             def bad :: Missing -> i64\nfn bad x = x
             def caller :: i64\nfn caller = {{ let unused = {{ {body} }}; 0 }}
             def independent :: i64\nfn independent = true"
        );
        let set = errors(&source);
        assert_eq!(set.diagnostics.len(), 2, "{body}\n{set:?}");
        assert_eq!(set.diagnostics[0].code, "E1004", "{body}");
        assert_eq!(set.diagnostics[1].code, "E1003", "{body}");
        assert!(
            !set.diagnostics
                .iter()
                .any(|d| d.message.contains("erroneous"))
        );
    }
}

#[test]
fn poisoned_active_recognizers_do_not_panic_or_cascade() {
    let set = errors(
        "def (|Bad|_|) :: Missing -> bool
         fn (|Bad|_|) x = true
         def use :: i64 -> i64
         fn use x = match x with | Bad -> 1 | _ -> 0
         def other :: i64
         fn other = true",
    );
    assert_eq!(set.diagnostics.len(), 2, "{set:?}");
    assert_eq!(set.diagnostics[0].code, "E1004");
    assert_eq!(set.diagnostics[1].code, "E1003");
}

#[test]
fn collects_ownership_errors_during_inference_instead_of_stopping_at_first_function() {
    let set = errors(
        "def consume :: string -> unit\nfn consume s = ()
         def a :: unit\nfn a = { let s = \"a\"; consume s; consume s }
         def b :: unit\nfn b = { let s = \"b\"; consume s; consume s }",
    );
    assert_eq!(set.diagnostics.len(), 2, "{set:?}");
    assert!(set.diagnostics.iter().all(|d| d.code == "E1012"));
    let module = analyze("42").unwrap();
    assert!(tsuzuri::ownership::check_all(&module).is_empty());
    tsuzuri::ownership::check(&module).unwrap();
}

#[test]
fn collects_independent_declaration_and_module_errors_at_safe_phase_boundaries() {
    for source in [
        "record A { x: Missing }\nrecord B { y: AlsoMissing }",
        "union A = First of Missing\nunion B = Second of AlsoMissing",
        "record A { x: i64 }\nrecord A { x: i64 }\nrecord B { x: i64 }\nrecord B { x: i64 }",
        "union A = First | First\nunion B = Second | Second",
        "record A { a: A }\nrecord B { b: B }",
        "class A<'a> { def a :: Missing -> 'a }\nclass B<'a> { def b :: AlsoMissing -> 'a }",
        "instance Display<i64> { fn display x = \"\" }\ninstance Display<bool> { fn display x = \"\" }",
    ] {
        assert_eq!(errors(source).diagnostics.len(), 2, "{source}");
    }
    let set = analyze_modules_all(&[("Bad-name.tz", ""), ("Other-name.tz", "")]).unwrap_err();
    assert_eq!(set.diagnostics.len(), 2);
    assert!(set.diagnostics.iter().all(|d| d.code == "E1011"));
    let set = analyze_modules_all(&[
        ("Bad.tt", "record A { x: i64 }"),
        ("Other.tt", "record B { y: i64 }"),
    ])
    .unwrap_err();
    assert_eq!(set.diagnostics.len(), 2);
    assert!(set.diagnostics.iter().all(|d| d.code == "E1018"));
}

#[test]
fn sorts_sources_and_preserves_std_origins() {
    let set = analyze_modules_with_std_all(
        &[("Main", "def f :: i64\nfn f = true")],
        &[("std/Extra.tz", "def g :: i64\nfn g = false")],
    )
    .unwrap_err();
    assert_eq!(set.diagnostics.len(), 2);
    assert_eq!(set.diagnostics[0].span.source, Some(0));
    assert_eq!(set.diagnostics[1].span.source, Some(1));
    let a = Diagnostic::of(
        DiagnosticKind::TypeMismatch,
        "a",
        Span::new(5, 8).in_source(1),
    );
    let b = Diagnostic::of(
        DiagnosticKind::UnknownValue,
        "b",
        Span::new(5, 8).in_source(1),
    );
    let c = Diagnostic::of(DiagnosticKind::TypeMismatch, "c", Span::new(0, 0));
    let set = DiagnosticSet::from_diagnostics([a.clone(), c.clone(), b.clone(), a.clone()], 2);
    assert_eq!(set.diagnostics, [b, a, c]);
}

fn many_errors(count: usize) -> String {
    (0..count)
        .map(|index| format!("def f{index} :: i64\nfn f{index} = true\n"))
        .collect()
}

#[test]
fn display_cap_counts_all_unique_errors_until_the_separate_hard_limit() {
    let set = errors(&many_errors(62));
    assert_eq!(set.diagnostics.len(), MAX_REPORTED_ERRORS);
    assert_eq!(set.omitted, 12);
    assert!(!set.omitted_is_lower_bound);
    assert_eq!(
        set.omission_note().as_deref(),
        Some("12 more errors not shown")
    );
    let set = errors(&many_errors(MAX_UNIQUE_DIAGNOSTICS + 3));
    assert_eq!(set.diagnostics.len(), MAX_REPORTED_ERRORS);
    assert_eq!(set.omitted, MAX_UNIQUE_DIAGNOSTICS - MAX_REPORTED_ERRORS);
    assert!(set.omitted_is_lower_bound);
    assert_eq!(
        set.omission_note().as_deref(),
        Some("at least 950 more errors not shown")
    );
    let set = errors(&"?\n".repeat(MAX_UNIQUE_DIAGNOSTICS + 3));
    assert!(set.omitted_is_lower_bound);
    let duplicate = Diagnostic::of(DiagnosticKind::TypeMismatch, "same", Span::default());
    let set = DiagnosticSet::from_diagnostics(
        std::iter::repeat_n(duplicate, MAX_UNIQUE_DIAGNOSTICS + 3),
        0,
    );
    assert_eq!(set.diagnostics.len(), 1);
    assert_eq!(set.omitted, 0);
    assert!(!set.omitted_is_lower_bound);
}

#[test]
fn error_type_properties_and_codegen_barrier_are_explicit() {
    let empty_handles = std::collections::BTreeSet::new();
    let types = TypeContext {
        records: &[],
        unions: &[],
        must_consume_handles: &empty_handles,
    };
    assert_eq!(Type::Error.display(&types), "an erroneous type");
    assert!(Type::Error.is_copy(&types));
    assert!(!Type::Error.needs_drop(&types));
    assert!(!Type::Error.contains_reference());
    assert!(!Type::Error.exportable());
    for ty in [
        Type::Array(Box::new(Type::Error)),
        Type::List(Box::new(Type::Error)),
        Type::Tuple(vec![Type::Error]),
        Type::function(vec![Type::Error], Type::Unit),
        Type::Reference(Box::new(Type::Error), false),
        Type::Record(0, vec![Type::Error].into()),
        Type::Union(0, vec![Type::Error].into()),
    ] {
        assert!(ty.contains_error());
    }
    let mut module = analyze("42").unwrap();
    let entry = module.entry.unwrap();
    module.functions[entry].body.kind = TypedExprKind::Error;
    assert!(
        llvm::emit(&module, llvm::Entry::Library)
            .unwrap_err()
            .message
            .contains("erroneous")
    );
}

/// GA27 (S4): an ownership error inside the specialized body of a std function is reported at the
/// user's call that uses the function with these types, with the std place as a note and a help
/// about the call; one inside an instance of a user generic function keeps its place and notes the
/// call. The incremental check gives the same diagnostic as a cold one.
#[test]
fn ga27_ownership_error_in_std_instantiation_points_at_the_user_call() {
    use std::{
        fs,
        process::Command,
        time::{SystemTime, UNIX_EPOCH},
    };
    const LENDING: &str = "record Lend { buf: [i64; 2], count: i64 }
instance Iterator<Lend, ref i64> {
    fn next self =
        if self.count <= 0 then Maybe.None
        else
            self.count -= 1
            self.buf[0] = self.buf[0] + 100
            Maybe.Some (ref self.buf[0])
}
def two :: Iterator<'it, 'a> => ref mut 'it -> Maybe<('a * 'a)> = \\it ->
    let a = Iterator.next it
    let b = Iterator.next it
    match (a, b) with
    | (Maybe.Some x, Maybe.Some y) -> Maybe.Some (x, y)
    | _ -> Maybe.None
";
    const LAST: &str = "Iter.last (Iter.take 2 (Lend { buf: [1, 0], count: 3 }))";
    const TWO: &str = "two (ref mut l)";
    let in_std =
        format!("{LENDING}match {LAST} with\n| Maybe.Some v -> deref v\n| Maybe.None -> 0\n");
    let in_generic = format!(
        "{LENDING}let mut l = Lend {{ buf: [1, 0], count: 3 }}\nmatch {TWO} with\n| Maybe.Some (x, y) -> deref x + deref y\n| Maybe.None -> 0\n"
    );
    let check_json = |source: &str| -> serde_json::Value {
        let root = std::env::temp_dir().join(format!(
            "tsuzuri-ga27-call-site-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir(&root).unwrap();
        fs::write(root.join("Main.tz"), source).unwrap();
        let output = Command::new(env!("CARGO_BIN_EXE_tsuzuri"))
            .arg("check")
            .arg(&root)
            .arg("--json")
            .output()
            .unwrap();
        fs::remove_dir_all(root).unwrap();
        assert_eq!(output.status.code(), Some(1));
        let stderr = String::from_utf8(output.stderr).unwrap();
        let lines: Vec<_> = stderr.lines().collect();
        assert_eq!(lines.len(), 1, "{stderr}");
        serde_json::from_str(lines[0]).unwrap()
    };
    let path = |value: &serde_json::Value| value["path"].as_str().unwrap().replace('\\', "/");
    let roles = |diagnostic: &serde_json::Value, role: &str| -> Vec<serde_json::Value> {
        diagnostic["related"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|related| related["role"] == role)
            .cloned()
            .collect()
    };

    // An error of `Iter.last` over a lending iterator: at the call of `Iter.last`.
    let diagnostic = check_json(&in_std);
    assert_eq!(diagnostic["code"], "E1014");
    assert_eq!(diagnostic["kind"], "borrow_conflict");
    assert!(path(&diagnostic).ends_with("Main.tz"), "{diagnostic}");
    let call = in_std.find(LAST).unwrap();
    assert_eq!(diagnostic["span"]["start"], call);
    assert_eq!(diagnostic["span"]["end"], call + LAST.len());
    let notes = roles(&diagnostic, "note");
    assert_eq!(notes.len(), 1, "{diagnostic}");
    assert_eq!(path(&notes[0]), "std/Iter.tz");
    assert_eq!(
        notes[0]["message"],
        "reported inside 'Iter.last', which this call uses as 'Iter.Take<Main.Lend> -> Maybe<ref i64>'"
    );
    let std = include_str!("../std/Iter.tz");
    let kept = std
        .find("\n    while true do\n        match Iterator.__step it with\n        | Step.Yield item -> result = Maybe.Some item")
        .map(|at| at + "\n    while true do\n".len())
        .unwrap();
    assert_eq!(
        notes[0]["span"]["line"],
        std[..kept].matches('\n').count() + 1
    );
    assert_eq!(notes[0]["span"]["column"], 31);
    assert_eq!(
        diagnostic["help"],
        "the standard library function cannot be used with these types here; call it with other types or write the loop at this call"
    );

    // The same error through a pipeline without arguments: at the whole pipeline.
    const PIPED: &str = "Iter.take 2 (Lend { buf: [1, 0], count: 3 }) |> Iter.last";
    let piped = format!("{LENDING}match {PIPED} with\n| Maybe.Some _ -> 1\n| Maybe.None -> 0\n");
    let diagnostic = check_json(&piped);
    assert_eq!(diagnostic["code"], "E1014");
    let call = piped.find(PIPED).unwrap();
    assert_eq!(diagnostic["span"]["start"], call);
    assert_eq!(diagnostic["span"]["end"], call + PIPED.len());
    assert_eq!(roles(&diagnostic, "note").len(), 1, "{diagnostic}");

    // An error in an instance of the user's generic function: in place, with the call as `via_call`.
    let diagnostic = check_json(&in_generic);
    assert_eq!(diagnostic["code"], "E1014");
    assert!(path(&diagnostic).ends_with("Main.tz"), "{diagnostic}");
    let second =
        in_generic.find("let b = Iterator.next it").unwrap() + "let b = Iterator.next ".len();
    assert_eq!(diagnostic["span"]["start"], second);
    let via = roles(&diagnostic, "via_call");
    assert_eq!(via.len(), 1, "{diagnostic}");
    assert_eq!(via[0]["message"], "used with these types by this call");
    let call = in_generic.find(TWO).unwrap();
    assert_eq!(via[0]["span"]["start"], call);
    assert_eq!(via[0]["span"]["end"], call + TWO.len());
    assert!(roles(&diagnostic, "note").is_empty(), "{diagnostic}");

    // The resident (incremental) check reports what a cold check reports.
    let valid = format!("{LENDING}Iter.count (Iter.take 2 (Lend {{ buf: [1, 0], count: 3 }}))\n");
    let mut resident = tsuzuri::resident::ResidentState::new();
    let warm = |resident: &mut tsuzuri::resident::ResidentState, source: &str| {
        let _scope = tsuzuri::resident::Scope::enter(resident);
        tsuzuri::analyze_modules_with_edition(&[("Main", source)], tsuzuri::syntax::Edition::LATEST)
    };
    warm(&mut resident, &valid).unwrap();
    let incremental = warm(&mut resident, &in_std).unwrap_err();
    let cold = tsuzuri::analyze_modules_with_edition(
        &[("Main", in_std.as_str())],
        tsuzuri::syntax::Edition::LATEST,
    )
    .unwrap_err();
    assert_eq!(incremental, cold);
    assert_eq!(cold.span.source, Some(0));
    assert_eq!(cold.span.start, in_std.find(LAST).unwrap());

    // GC67: an error inside a lifted lambda of a std function moves to the user's call with no
    // `$lambda` in the diagnostic.
    const OF_ITER: &str = "(Seq.of_iter (Lend { buf: [1, 0], count: 3 }))";
    let in_std_lambda = format!("{LENDING}let first = Seq.next {OF_ITER}\n0\n");
    let diagnostic = check_json(&in_std_lambda);
    assert_eq!(diagnostic["code"], "E1014");
    assert_eq!(diagnostic["kind"], "borrow_conflict");
    assert!(path(&diagnostic).ends_with("Main.tz"), "{diagnostic}");
    let call = in_std_lambda.find(OF_ITER).unwrap();
    assert_eq!(diagnostic["span"]["start"], call);
    assert_eq!(diagnostic["span"]["end"], call + OF_ITER.len());
    let notes = roles(&diagnostic, "note");
    assert_eq!(notes.len(), 1, "{diagnostic}");
    assert_eq!(path(&notes[0]), "std/Seq.tz");
    assert_eq!(
        notes[0]["message"],
        "reported inside 'Seq.of_iter', which this call uses as 'Main.Lend -> Seq<ref i64>'"
    );
    assert_eq!(
        diagnostic["help"],
        "the standard library function cannot be used with these types here; call it with other types or write the loop at this call"
    );
    assert!(!diagnostic.to_string().contains("$lambda"), "{diagnostic}");

    // GC67: an error inside a lifted lambda of a user generic function stays in place and notes
    // the call via `via_call`.
    const STEPPER_CALL: &str = "stepper (ref lend)";
    let in_generic_lambda = format!(
        "{LENDING}def stepper :: Iterator<'it, 'a> => ref 'it -> ('it -> Maybe<('it * 'a)>) = \\_ -> \\iterator ->\n    let mut current = iterator\n    match Iterator.next (ref mut current) with\n    | Maybe.Some value -> Maybe.Some (current, value)\n    | Maybe.None -> Maybe.None\nlet lend = Lend {{ buf: [1, 0], count: 3 }}\nlet _f = {STEPPER_CALL}\n0\n"
    );
    let diagnostic = check_json(&in_generic_lambda);
    assert_eq!(diagnostic["code"], "E1014");
    assert!(path(&diagnostic).ends_with("Main.tz"), "{diagnostic}");
    let current_in_some = in_generic_lambda
        .find("Maybe.Some (current, value)")
        .unwrap()
        + "Maybe.Some (".len();
    assert_eq!(diagnostic["span"]["start"], current_in_some);
    let via = roles(&diagnostic, "via_call");
    assert_eq!(via.len(), 1, "{diagnostic}");
    assert_eq!(via[0]["message"], "used with these types by this call");
    let call = in_generic_lambda.find(STEPPER_CALL).unwrap();
    assert_eq!(via[0]["span"]["start"], call);
    assert_eq!(via[0]["span"]["end"], call + STEPPER_CALL.len());
    assert!(roles(&diagnostic, "note").is_empty(), "{diagnostic}");
    assert!(!diagnostic.to_string().contains("$lambda"), "{diagnostic}");
}

fn a61_temp_dir(label: &str) -> std::path::PathBuf {
    use std::sync::atomic::{AtomicUsize, Ordering};
    static COUNTER: AtomicUsize = AtomicUsize::new(0);
    let dir = std::env::temp_dir().join(format!(
        "tsuzuri-{label}-{}-{}",
        std::process::id(),
        COUNTER.fetch_add(1, Ordering::Relaxed)
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn a61_json_lines(bytes: &[u8]) -> Vec<serde_json::Value> {
    String::from_utf8_lossy(bytes)
        .lines()
        .filter(|line| !line.trim().is_empty())
        .map(|line| serde_json::from_str(line).unwrap_or_else(|e| panic!("{e}: {line}")))
        .collect()
}

#[test]
fn a61_interprocedural_borrow_related_traces_cover_hops_cap_and_skip_std() {
    let check_json = |source: &str| -> serde_json::Value {
        let dir = a61_temp_dir("a61-trace");
        std::fs::write(dir.join("Main.tz"), source).unwrap();
        let output = std::process::Command::new(env!("CARGO_BIN_EXE_tsuzuri"))
            .args(["check", "--json", dir.to_str().unwrap()])
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(1), "{output:?}");
        let lines = a61_json_lines(&output.stderr);
        let _ = std::fs::remove_dir_all(&dir);
        lines[0].clone()
    };
    let notes_of = |diag: &serde_json::Value| -> Vec<(String, String)> {
        diag["related"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|r| r["role"] == "note")
            .map(|r| {
                (
                    r["path"].as_str().unwrap_or("").to_owned(),
                    r["message"].as_str().unwrap_or("").to_owned(),
                )
            })
            .collect()
    };

    // 1. 2-hop retained closure trace (`E1014`).
    let two_hop_retain = "\
def leaf :: ref string -> (unit -> i64) = \\s -> { \\() -> String.len s }
def mid :: ref string -> (unit -> i64) = \\x -> leaf x
let mut text = \"hello\"
let f = mid (ref text)
text = \"world\"
f ()
";
    let diag = check_json(two_hop_retain);
    assert_eq!(diag["code"], "E1014");
    assert_eq!(diag["kind"], "borrow_conflict");
    let notes = notes_of(&diag);
    assert_eq!(notes.len(), 2, "{diag}");
    assert_eq!(
        notes[0].1,
        "borrow of parameter 'x' is retained in the result of 'mid' here"
    );
    assert_eq!(
        notes[1].1,
        "borrow of parameter 's' is retained in the result of 'leaf' here"
    );
    assert!(notes.iter().all(|(p, _)| !p.starts_with("std/")));

    // 2. 3-hop retained closure trace (`E1013` block escape).
    let three_hop_retain = "\
def hop3 :: ref string -> (unit -> i64) = \\s -> { \\() -> String.len s }
def hop2 :: ref string -> (unit -> i64) = \\b -> hop3 b
def hop1 :: ref string -> (unit -> i64) = \\a -> hop2 a
let f = { let local = \"temp\"; hop1 (ref local) }
f ()
";
    let diag = check_json(three_hop_retain);
    assert_eq!(diag["code"], "E1013");
    assert_eq!(diag["kind"], "borrow_outlives_block");
    let notes = notes_of(&diag);
    assert_eq!(notes.len(), 3, "{diag}");
    assert_eq!(
        notes[0].1,
        "borrow of parameter 'a' is retained in the result of 'hop1' here"
    );
    assert_eq!(
        notes[1].1,
        "borrow of parameter 'b' is retained in the result of 'hop2' here"
    );
    assert_eq!(
        notes[2].1,
        "borrow of parameter 's' is retained in the result of 'hop3' here"
    );

    // 3. 4-hop chain is capped at 3 hops.
    let four_hop_retain = "\
def h4 :: ref string -> (unit -> i64) = \\d -> { \\() -> String.len d }
def h3 :: ref string -> (unit -> i64) = \\c -> h4 c
def h2 :: ref string -> (unit -> i64) = \\b -> h3 b
def h1 :: ref string -> (unit -> i64) = \\a -> h2 a
let mut text = \"hello\"
let f = h1 (ref text)
text = \"world\"
f ()
";
    let diag = check_json(four_hop_retain);
    assert_eq!(diag["code"], "E1014");
    let notes = notes_of(&diag);
    assert_eq!(notes.len(), 3, "must cap at 3 hops: {diag}");
    assert!(notes[0].1.contains("'h1'"));
    assert!(notes[1].1.contains("'h2'"));
    assert!(notes[2].1.contains("'h3'"));

    // 4. 2-hop `StoreFacts` trace via `Array.write` on a mutable slice (`E1014`).
    let two_hop_store = "\
def inner_stash :: ref string -> ref mut [ref string..] -> unit = \\src dst ->
    Array.write 0 src dst
def outer_stash :: ref string -> ref mut [ref string..] -> unit = \\val buf ->
    inner_stash val buf
let seed = \"seed\"
let mut text = \"live\"
let mut slot = [ref seed]
outer_stash (ref text) (ref mut slot[0..])
text = \"changed\"
String.len slot[0]
";
    let diag = check_json(two_hop_store);
    assert_eq!(diag["code"], "E1014", "{diag}");
    assert_eq!(diag["kind"], "borrow_conflict");
    let notes = notes_of(&diag);
    assert_eq!(notes.len(), 2, "{diag}");
    assert_eq!(
        notes[0].1,
        "borrow from parameter 'val' is stored into 'buf' inside 'outer_stash' here"
    );
    assert_eq!(
        notes[1].1,
        "borrow from parameter 'src' is stored into 'dst' inside 'inner_stash' here"
    );
    assert!(notes.iter().all(|(p, _)| !p.starts_with("std/")));

    // 5. 2-hop `StoreFacts` trace via `Mutex.with_lock` + `Array.write` on `E1013` (block escape).
    let two_hop_store_escape = "\
def inner_stash :: ref string -> ref Mutex<[unit -> i64]> -> unit = \\src dst ->
    Mutex.with_lock dst (\\slot -> Array.write 0 (\\() -> String.len src) slot)
def outer_stash :: ref string -> ref Mutex<[unit -> i64]> -> unit = \\val box_cell ->
    inner_stash val box_cell
let cell = Mutex.create [\\() -> 0]
{ let local = \"short\"; outer_stash (ref local) (ref cell) }
Mutex.with_lock (ref cell) (\\slot -> slot[0] ())
";
    let diag = check_json(two_hop_store_escape);
    assert_eq!(diag["code"], "E1013", "{diag}");
    let notes = notes_of(&diag);
    assert_eq!(notes.len(), 2, "{diag}");
    assert_eq!(
        notes[0].1,
        "borrow from parameter 'val' is stored into 'box_cell' inside 'outer_stash' here"
    );
    assert_eq!(
        notes[1].1,
        "borrow from parameter 'src' is stored into 'dst' inside 'inner_stash' here"
    );
    assert!(notes.iter().all(|(p, _)| !p.starts_with("std/")));
}

/// The 1-based line and column of the only occurrence of `needle` in `source`.
fn ge20_position(source: &str, needle: &str) -> (u64, u64) {
    let mut found = source.match_indices(needle);
    let (offset, _) = found
        .next()
        .unwrap_or_else(|| panic!("'{needle}' is not in the source"));
    assert!(found.next().is_none(), "'{needle}' is in the source twice");
    let before = &source[..offset];
    let line = before.matches('\n').count() as u64 + 1;
    let column = before.rsplit('\n').next().unwrap().chars().count() as u64 + 1;
    (line, column)
}

// GE20: `--warn perf` reports `W1016` where a loop or a recursion stays quadratic in an optimized
// build, with the linear form in the help, and nothing at the forms that are linear. The expected
// positions are where the source below writes the append, the copied argument and the index.
#[test]
fn ge20_warn_perf_w1016_reports_quadratic_sites_and_no_linear_form() {
    let run = |args: &[&str]| {
        std::process::Command::new(env!("CARGO_BIN_EXE_tsuzuri"))
            .args(args)
            .output()
            .unwrap()
    };
    let source = r#"def self_interp :: own i64 -> string = \n ->
    let mut joined = ""
    for _ in 0 ..< n do joined = $"{joined},{joined.length}"
    joined

def returns_early :: own i64 -> string = \n ->
    let mut kept = "kept"
    for i in 0 ..< n do
        kept = kept + str i
        if i == 2 then return kept
    kept

def written :: own i64 -> [i64] = \n ->
    let mut cells = [7]
    for i in 0 ..< n do
        cells = Array.append (ref cells) (ref [i])
        cells[0] = i
    cells

def in_try :: own i64 -> string = \n ->
    let done: Result<string, Exception> =
        try
            let mut tried = ""
            for i in 0 ..< n do tried = tried + str (@checked i * 2)
            tried
        with
        | e -> e
    match done with
    | Ok text -> text
    | Error _ -> ""

def fold_self :: ref [i64] -> string = \xs ->
    Array.fold (\text v -> $"{text}{text.length}:{v};") "" xs

def repeat_all :: own 'a -> own i64 -> ['a] = \value n ->
    let mut copies: ['a] = []
    for _ in 0 ..< n do
        copies = Array.append (ref copies) (ref [value])
        if copies.length > 100 then return copies
    copies

def rec numbers :: own [i64] -> own i64 -> [i64] = \carried n ->
    if n == 0 then carried else numbers (Array.append (ref carried) (ref [n])) (n - 1)

def rec dashes :: own string -> own i64 -> string = \line n ->
    if n == 0 then line else dashes (line + "-") (n - 1)

def rec largest :: own [i64] -> i64 = \xs ->
    match xs with
    | [] -> 0
    | [v, ..others] -> v - (largest others)

def rec longest :: own [i64] -> i64 = \xs ->
    if xs.length == 0 then 0 else xs[0] - longest (ref xs[1..])

def rec max_rec :: own [i64] -> i64 = \xs ->
    match xs with
    | [] -> 0
    | [v, ..rest] -> Int.max v (max_rec rest)

def rec sum_until :: own [i64] -> i64 = \xs ->
    if xs.length == 3 then return 0
    match xs with
    | [] -> 0
    | [v, ..after] -> v + (sum_until after)

def total :: ref [|i64|] -> i64 = \xs ->
    let mut sum = 0
    for i in 0 ..< xs.length do sum = sum + List.item i xs
    sum

def total_while :: ref [|i64|] -> i64 = \ys ->
    let mut sum = 0
    let mut at = 0
    while at < ys.length do
        sum = sum + ys[at]
        at = at + 1
    sum

def pairs :: ref [|i64|] -> i64 = \ws ->
    let mut sum = 0
    for i in 0 ..< ws.length / 2 do sum = sum + ws[2 * i + 1] * ws[^i]
    sum

def rec total_rec :: ref [|i64|] -> own i64 -> own i64 -> i64 = \zs i acc ->
    if i >= zs.length then acc else total_rec zs (i + 1) (acc + Maybe.or 0 (List.try_item i zs))

def grid_total :: ref [|[|i64|]|] -> i64 = \grid ->
    let mut sum = 0
    for i in 0 ..< List.len grid do
        for j in 0 ..< List.len (ref grid[i]) do sum = sum + grid[i][j]
    sum

def fold_append :: ref [i64] -> [i64] = \xs ->
    let seed: [i64] = []
    Array.fold (\acc v -> if (v & 1) == 0 then Array.append (ref acc) (ref [v * 3 + 1]) else acc) seed xs

def loop_append :: own i64 -> [i64] = \n ->
    let mut out = [7]
    for i in 0 ..< n do
        out = Array.append (ref out) (ref [i])
    out

def loop_concat :: own i64 -> string = \n ->
    let mut out = ""
    for i in 0 ..< n do out = out + str i + ","
    out

def fold_interp :: ref [i64] -> string = \xs ->
    Array.fold (\acc v -> $"{acc}{v};") "" xs

def flushed :: own i64 -> [string] = \n ->
    let mut lines: Vec<string> = Vec.empty()
    let mut line = ""
    for i in 0 ..< n do
        line = line + str i
        if i % 2 == 1 then
            Vec.push_mut line (ref mut lines)
            line = ""
    Vec.to_array lines

def pushed :: own i64 -> [i64] = \n ->
    let mut items: Vec<i64> = Vec.empty()
    for i in 0 ..< n do Vec.push_mut i (ref mut items)
    Vec.to_array items

def joined_once :: own i64 -> string = \n ->
    let mut parts: Vec<string> = Vec.empty()
    for i in 0 ..< n do Vec.push_mut (str i) (ref mut parts)
    String.join "," (Vec.to_array parts)

def reversed :: own i64 -> [|i64|] = \n ->
    let mut items: [|i64|] = [||]
    for i in 0 ..< n do items = List.cons i items
    List.rev items

def rec walk :: own [i64] -> own i64 -> i64 = \xs acc ->
    match xs with
    | [] -> acc
    | [v, ..rest] -> walk rest (acc + v)

def rec sum_rec :: own [i64] -> i64 = \xs ->
    match xs with
    | [] -> 0
    | [v, ..rest] -> v + sum_rec rest

def rec by_ref :: ref [i64] -> i64 = \xs ->
    match xs with
    | [] -> 0
    | [v, ..rest] -> Int.max v (by_ref rest)

def rec halves :: own [i64] -> i64 = \xs ->
    if xs.length <= 1 then xs.length else
        let middle = xs.length / 2
        halves (ref xs[..<middle]) + halves (ref xs[middle..])

def rec paths :: own string -> own i64 -> i64 = \prefix depth ->
    if depth == 0 then prefix.length else
        let left = paths $"{prefix}/l" (depth - 1)
        left + paths (prefix + "/r") (depth - 1)

def rec words :: own string -> own i64 -> own i64 -> own i64 -> i64 = \word i n count ->
    if i >= n then count + word.length else
        if i % 3 == 2 then words "" (i + 1) n (count + word.length) else words (word + "x") (i + 1) n count

def folded :: ref [|i64|] -> i64 = \xs -> List.fold (\sum x -> sum + x) 0 xs

def iterated :: ref [|i64|] -> i64 = \xs ->
    let mut sum = 0
    for x in xs do sum = sum + x
    sum

def search :: ref [|i64|] -> own i64 -> i64 = \xs key ->
    let mut low = 0
    let mut high = xs.length
    while low < high do
        if xs[(low + high) / 2] < key then low = (low + high) / 2 + 1 else high = (low + high) / 2
    low

def lookup :: ref [|i64|] -> ref [i64] -> i64 = \table keys ->
    let mut sum = 0
    for key in keys do sum = sum + table[key]
    sum

def first_of_each :: ref [[|i64|]] -> i64 = \rows ->
    let mut sum = 0
    for row in rows do sum = sum + List.item 0 row
    sum

def fixed_index :: ref [|i64|] -> own i64 -> i64 = \xs n ->
    let mut sum = 0
    for _ in 0 ..< n do sum = sum + xs[0]
    sum

def bounded_index :: ref [|i64|] -> i64 = \xs ->
    let mut sum = 0
    for i in 0 ..< xs.length do
        sum = sum + List.item (i % 2) xs + xs[i - i] + List.item ((i as i8u) as i64) xs
    sum

def narrow_counter :: ref [|i64|] -> i64 = \vs ->
    let mut sum = 0
    for i in 0i ..< 3i do sum = sum + vs[i as i64]
    sum

def made_inside :: own i64 -> i64 = \n ->
    let mut sum = 0
    for i in 0 ..< n do
        let fresh = [|i, i + 1, i + 2|]
        sum = sum + fresh[i % 3]
    sum

def main :: unit -> i32 = \() ->
    let xs = [4, 7, 10, 3, 8]
    let list = [|1, 2, 3|]
    IO.puts (self_interp 3)
    IO.puts (returns_early 5)
    IO.puts (written 4).length
    IO.puts (in_try 4)
    IO.puts (fold_self (ref xs))
    IO.puts (repeat_all 1 3).length
    IO.puts (repeat_all true 3).length
    IO.puts (numbers [] 4).length
    IO.puts (dashes "" 4)
    IO.puts (largest [3, 9, 2])
    IO.puts (longest [3, 9, 2])
    IO.puts (max_rec [3, 9, 2])
    IO.puts (sum_until [3, 9, 2, 5, 4])
    IO.puts (total (ref list))
    IO.puts (pairs (ref list))
    IO.puts (total_while (ref list))
    IO.puts (total_rec (ref list) 0 0)
    IO.puts (grid_total (ref [|[|1|], [|2|]|]))
    IO.puts (fold_append (ref xs)).length
    IO.puts (loop_append 4).length
    IO.puts (loop_concat 4)
    IO.puts (fold_interp (ref xs))
    IO.puts (flushed 5).length
    IO.puts (pushed 4).length
    IO.puts (joined_once 4)
    IO.puts (List.len (reversed 4))
    IO.puts (walk [3, 9, 2] 0)
    IO.puts (sum_rec [3, 9, 2])
    IO.puts (by_ref (ref xs))
    IO.puts (halves [3, 9, 2, 5])
    IO.puts (paths "" 3)
    IO.puts (words "" 0 6 0)
    IO.puts (folded (ref list))
    IO.puts (iterated (ref list))
    IO.puts (search (ref list) 2)
    IO.puts (lookup (ref list) (ref [0, 2]))
    IO.puts (first_of_each (ref [[|1|], [|2|]]))
    IO.puts (fixed_index (ref list) 3)
    IO.puts (bounded_index (ref list))
    IO.puts (narrow_counter (ref list))
    IO.puts (made_inside 3)
    0
"#;
    // (where the warning points, kind, a word of the message, a word of the help)
    let expected = [
        // Loops that the accumulator promotion refuses: the appended operand reads the
        // accumulator, the loop returns it, writes an element of it, or runs inside `try`.
        (
            "$\"{joined},{joined.length}\"",
            "quadratic_append",
            "whole string",
            "String.join",
        ),
        (
            "kept + str i",
            "quadratic_append",
            "whole string",
            "String.join",
        ),
        (
            "Array.append (ref cells) (ref [i])",
            "quadratic_append",
            "whole array",
            "Vec.push_mut",
        ),
        (
            "tried + str (@checked i * 2)",
            "quadratic_append",
            "whole string",
            "String.join",
        ),
        // A fold whose folder reads the accumulator beside the append.
        (
            "$\"{text}{text.length}:{v};\"",
            "quadratic_append",
            "whole string",
            "String.join",
        ),
        // One site for the two specializations of `repeat_all`.
        (
            "Array.append (ref copies) (ref [value])",
            "quadratic_append",
            "whole array",
            "Vec.push_mut",
        ),
        // Accumulators that a self-tail recursion carries. A parenthesized argument starts at its
        // parenthesis.
        (
            "(Array.append (ref carried) (ref [n]))",
            "quadratic_append",
            "self call passes the array",
            "Vec.add",
        ),
        (
            "(line + \"-\")",
            "quadratic_append",
            "self call passes the string",
            "String.join",
        ),
        // The rest of an owned array, copied where the self call is not wrapped as a loop.
        (
            "others)",
            "quadratic_array_part_copy",
            "copies the rest of the array",
            "ref [T]",
        ),
        (
            "(ref xs[1..])",
            "quadratic_array_part_copy",
            "copies the rest of the array",
            "ref [T]",
        ),
        // The `return` keeps the recursion from becoming a loop, so the operand of `+` copies too.
        (
            "after)",
            "quadratic_array_part_copy",
            "copies the rest of the array",
            "ref [T]",
        ),
        // One list indexed by the counter of a `for`, of a `while` and of a self-tail recursion.
        (
            "List.item i xs",
            "quadratic_list_index",
            "walks the chunks of the list",
            "List.fold",
        ),
        (
            "ys[at]",
            "quadratic_list_index",
            "walks the chunks of the list",
            "List.fold",
        ),
        (
            "ws[2 * i + 1]",
            "quadratic_list_index",
            "walks the chunks of the list",
            "List.fold",
        ),
        (
            "vs[i as i64]",
            "quadratic_list_index",
            "walks the chunks of the list",
            "List.fold",
        ),
        (
            "ws[^i]",
            "quadratic_list_index",
            "walks the chunks of the list",
            "List.fold",
        ),
        (
            "(List.try_item i zs)",
            "quadratic_list_index",
            "walks the chunks of the list",
            "List.fold",
        ),
        // A list of lists: the row that the bound of the inner loop reads, and the element, where
        // `grid[i]` and `grid[i][j]` start at one position and get one warning.
        (
            "grid[i])",
            "quadratic_list_index",
            "walks the chunks of the list",
            "List.fold",
        ),
        (
            "grid[i][j]",
            "quadratic_list_index",
            "walks the chunks of the list",
            "List.fold",
        ),
    ];
    let dir = a61_temp_dir("ge20-warn-perf");
    std::fs::write(dir.join("Main.tz"), source).unwrap();
    let dir_str = dir.to_str().unwrap();

    // The warning is opt-in: a plain `check` reports no `W1016`.
    let default_out = run(&["check", "--json", dir_str]);
    assert_eq!(default_out.status.code(), Some(0), "{default_out:?}");
    let unasked = a61_json_lines(&default_out.stderr);
    assert!(
        unasked
            .iter()
            .all(|diagnostic| diagnostic["code"] != "W1016"),
        "{unasked:#?}"
    );

    let warn_out = run(&["check", "--json", "--warn", "perf", "--kg", dir_str]);
    assert_eq!(warn_out.status.code(), Some(0), "{warn_out:?}");
    let warnings: Vec<serde_json::Value> = a61_json_lines(&warn_out.stderr)
        .into_iter()
        .filter(|diagnostic| diagnostic["code"] == "W1016")
        .collect();
    let mut reported: Vec<(u64, u64, String)> = warnings
        .iter()
        .map(|warning| {
            (
                warning["span"]["line"].as_u64().unwrap(),
                warning["span"]["column"].as_u64().unwrap(),
                warning["kind"].as_str().unwrap().to_string(),
            )
        })
        .collect();
    reported.sort();
    let mut wanted: Vec<(u64, u64, String)> = expected
        .iter()
        .map(|(needle, kind, _, _)| {
            let (line, column) = ge20_position(source, needle);
            (line, column, kind.to_string())
        })
        .collect();
    wanted.sort();
    assert_eq!(reported, wanted, "{warnings:#?}");
    for (needle, _, message, help) in expected {
        let (line, column) = ge20_position(source, needle);
        let warning = warnings
            .iter()
            .find(|warning| warning["span"]["line"] == line && warning["span"]["column"] == column)
            .unwrap();
        assert_eq!(warning["severity"], "warning", "{warning}");
        assert!(
            warning["message"].as_str().unwrap().contains(message),
            "{needle}: {warning}"
        );
        assert!(
            warning["help"].as_str().unwrap().contains(help),
            "{needle}: {warning}"
        );
    }
    // The one warning at `grid[i][j]` spans the whole access, not the row `grid[i]` in it.
    let nested = "grid[i][j]";
    let (line, column) = ge20_position(source, nested);
    let whole = warnings
        .iter()
        .find(|warning| warning["span"]["line"] == line && warning["span"]["column"] == column)
        .unwrap();
    assert_eq!(
        whole["span"]["end"].as_u64().unwrap() - whole["span"]["start"].as_u64().unwrap(),
        nested.len() as u64,
        "{whole}"
    );
    // Like `W1006`, the warning is not a record of the knowledge graph.
    let recorded = std::fs::read(dir.join("target/tz/kg/diag.jsonl")).unwrap();
    let recorded = a61_json_lines(&recorded);
    assert!(
        recorded
            .iter()
            .all(|diagnostic| diagnostic["code"] != "W1016"),
        "{recorded:#?}"
    );
    // `--deny-warnings` makes the reported sites fail the check.
    let denied = run(&["check", "--warn", "perf", "--deny-warnings", dir_str]);
    assert_eq!(denied.status.code(), Some(1), "{denied:?}");
    std::fs::remove_dir_all(&dir).unwrap();

    for query in [
        "W1016",
        "quadratic_append",
        "quadratic_array_part_copy",
        "quadratic_list_index",
    ] {
        let explained = run(&["explain", query]);
        assert_eq!(explained.status.code(), Some(0), "{query}: {explained:?}");
        let stdout = String::from_utf8_lossy(&explained.stdout);
        assert!(stdout.contains("--warn perf"), "{query}: {stdout}");
    }
}

// GE31: `W1016` matches the actual wrapped-plan adoption predicate (early return, guaranteed
// mutual `musttail`, D10 drop-observing values) against `-O3` LLVM IR, classifies inclusive `..`
// and `^k` slices as `Part::FixedCount` while leaving computed bounds unreported, and suppresses
// `quadratic_list_index` for unmutated local single-chunk lists while keeping parameter/field
// lists reported.
#[test]
fn ge31_warn_perf_w1016_wrapped_adoption_slices_and_single_chunk_lists() {
    let run = |args: &[&str]| {
        std::process::Command::new(env!("CARGO_BIN_EXE_tsuzuri"))
            .args(args)
            .output()
            .unwrap()
    };
    let extract_ir_fn = |ir: &str, name: &str| -> String {
        let marker = format!("@tz.fn.Main.{name}(");
        let mut offset = 0;
        let start = loop {
            let line_end = ir[offset..]
                .find('\n')
                .map_or(ir.len(), |idx| offset + idx + 1);
            let line = &ir[offset..line_end];
            if line.starts_with("define ") && line.contains(&marker) {
                break offset;
            }
            assert!(line_end < ir.len(), "missing definition for {name} in IR");
            offset = line_end;
        };
        let rest = &ir[start..];
        let end = rest
            .find("\n}\n")
            .map_or(rest.len(), |idx| idx + "\n}\n".len());
        rest[..end].to_string()
    };

    // Program 1 (no `Drop` in program): wrapped loop, PS25 `Int.max` loop, early `return`,
    // guaranteed mutual `musttail`, inclusive `..` / `^k` / computed slices, and single-chunk vs
    // parameter/field lists.
    let source = r#"record Holder { items: [|i64|] }

def rec sum_loop :: own [i64] -> i64 = \xs ->
    match xs with
    | [] -> 0
    | [v, ..rest] -> v + sum_loop rest

def rec max_loop :: own [i64] -> i64 = \xs ->
    if xs.length <= 1 then 0 else Int.max xs[xs.length - 1] (max_loop (ref xs[..xs.length - 2]))

def rec sum_early :: own [i64] -> i64 = \xs ->
    if xs.length == 3 then return 0
    match xs with
    | [] -> 0
    | [v, ..early_rest] -> v + sum_early early_rest

def rec mut_a :: own [i64] -> i64 = \xs ->
    match xs with
    | [] -> mut_b []
    | [v, ..mut_rest] -> v + mut_a mut_rest

def rec mut_b :: own [i64] -> i64 = \xs ->
    if xs.length == 0 then 0 else mut_a xs

def rec sub_excl_len :: own [i64] -> i64 = \xs ->
    if xs.length <= 1 then 0 else xs[xs.length - 1] - sub_excl_len (ref xs[..<xs.length - 1])

def rec sub_incl_len :: own [i64] -> i64 = \xs ->
    if xs.length <= 1 then 0 else xs[xs.length - 1] - sub_incl_len (ref xs[..xs.length - 2])

def rec sub_from_end_excl :: own [i64] -> i64 = \xs ->
    if xs.length <= 1 then 0 else xs[xs.length - 1] - sub_from_end_excl (ref xs[..<^0])

def rec sub_from_end_incl :: own [i64] -> i64 = \xs ->
    if xs.length <= 1 then 0 else xs[xs.length - 1] - sub_from_end_incl (ref xs[..^1])

def rec sub_both_ends :: own [i64] -> i64 = \xs ->
    if xs.length <= 2 then 0 else xs[0] - sub_both_ends (ref xs[1..^1])

def rec sub_open_start :: own [i64] -> i64 = \xs ->
    if xs.length <= 1 then 0 else xs[0] - sub_open_start (ref xs[0<..])

def rec sub_computed :: own [i64] -> i64 = \xs ->
    if xs.length <= 1 then 0 else
        let middle = xs.length / 2
        sub_computed (ref xs[..<middle]) - sub_computed (ref xs[middle..])

def rec sub_computed_incl :: own [i64] -> i64 = \xs ->
    if xs.length <= 2 then 0 else
        let middle = xs.length / 2
        sub_computed_incl (ref xs[..middle])

def rec sub_computed_from_end :: own [i64] -> i64 = \xs ->
    if xs.length <= 2 then 0 else
        let middle = xs.length / 2
        sub_computed_from_end (ref xs[..<^middle])

def rec sub_tail_only :: own [i64] -> i64 = \xs ->
    if xs.length <= 1 then 0 else xs[0] - sub_tail_only (ref xs[^0..])

def index_new_list :: own i64 -> i64 = \n ->
    let values = new [|i64|](n, \i -> i)
    let mut sum = 0
    for i in 0 ..< values.length do sum = sum + values[i]
    sum

def index_literal_list :: unit -> i64 = \() ->
    let values = [|1, 2, 3, 4|]
    let mut sum = 0
    for i in 0 ..< values.length do sum = sum + List.item i (ref values)
    sum

def index_array_to_list :: ref [i64] -> i64 = \arr ->
    let values = Array.to_list arr
    let mut sum = 0
    for i in 0 ..< values.length do sum = sum + values[i]
    sum

def index_mapped_list :: ref [|i64|] -> i64 = \xs ->
    let values = List.map (\v -> v + 1) xs
    let mut sum = 0
    for i in 0 ..< values.length do sum = sum + values[i]
    sum

def index_reversed_list :: ref [|i64|] -> i64 = \xs ->
    let values = List.rev xs
    let mut sum = 0
    for i in 0 ..< values.length do sum = sum + values[i]
    sum

def index_param_list :: ref [|i64|] -> i64 = \param_xs ->
    let mut sum = 0
    for i in 0 ..< param_xs.length do sum = sum + param_xs[i]
    sum

def index_field_list :: own [|i64|] -> i64 = \xs ->
    let holder = Holder { items: xs }
    let mut sum = 0
    for i in 0 ..< holder.items.length do sum = sum + holder.items[i]
    sum

def rec index_wrapped_rec :: ref [|i64|] -> own i64 -> i64 = \wrap_xs i ->
    if i >= wrap_xs.length then 0 else wrap_xs[i] + index_wrapped_rec wrap_xs (i + 1)

def main :: unit -> i32 = \() ->
    let xs = [4, 7, 10, 3, 8]
    let list = [|1, 2, 3, 4|]
    IO.puts (sum_loop [1, 2, 3])
    IO.puts (max_loop [1, 2, 3])
    IO.puts (sum_early [1, 2, 3, 4])
    IO.puts (mut_a [1, 2, 3])
    IO.puts (sub_excl_len [1, 2, 3])
    IO.puts (sub_incl_len [1, 2, 3])
    IO.puts (sub_from_end_excl [1, 2, 3])
    IO.puts (sub_from_end_incl [1, 2, 3])
    IO.puts (sub_both_ends [1, 2, 3, 4])
    IO.puts (sub_open_start [1, 2, 3])
    IO.puts (sub_computed [1, 2, 3, 4])
    IO.puts (sub_computed_incl [1, 2, 3, 4])
    IO.puts (sub_computed_from_end [1, 2, 3, 4])
    IO.puts (sub_tail_only [1, 2, 3])
    IO.puts (index_new_list 4)
    IO.puts (index_literal_list ())
    IO.puts (index_array_to_list (ref xs))
    IO.puts (index_mapped_list (ref list))
    IO.puts (index_reversed_list (ref list))
    IO.puts (index_param_list (ref list))
    IO.puts (index_field_list [|1, 2, 3|])
    IO.puts (index_wrapped_rec (ref list) 0)
    0
"#;
    let dir = a61_temp_dir("ge31-warn-perf");
    std::fs::write(dir.join("Main.tz"), source).unwrap();
    let dir_str = dir.to_str().unwrap();

    let warn_out = run(&["check", "--json", "--warn", "perf", dir_str]);
    assert_eq!(warn_out.status.code(), Some(0), "{warn_out:?}");
    let warnings: Vec<serde_json::Value> = a61_json_lines(&warn_out.stderr)
        .into_iter()
        .filter(|diagnostic| diagnostic["code"] == "W1016")
        .collect();
    let mut reported: Vec<(u64, u64, String)> = warnings
        .iter()
        .map(|warning| {
            (
                warning["span"]["line"].as_u64().unwrap(),
                warning["span"]["column"].as_u64().unwrap(),
                warning["kind"].as_str().unwrap().to_string(),
            )
        })
        .collect();
    reported.sort();
    let expected = [
        ("early_rest\n", "quadratic_array_part_copy"),
        ("mut_rest\n", "quadratic_array_part_copy"),
        ("(ref xs[..<xs.length - 1])", "quadratic_array_part_copy"),
        ("(ref xs[..xs.length - 2])\n", "quadratic_array_part_copy"),
        ("(ref xs[..<^0])", "quadratic_array_part_copy"),
        ("(ref xs[..^1])", "quadratic_array_part_copy"),
        ("(ref xs[1..^1])", "quadratic_array_part_copy"),
        ("(ref xs[0<..])", "quadratic_array_part_copy"),
        ("param_xs[i]", "quadratic_list_index"),
        ("holder.items[i]", "quadratic_list_index"),
        ("wrap_xs[i]", "quadratic_list_index"),
    ];
    let mut wanted: Vec<(u64, u64, String)> = expected
        .iter()
        .map(|(needle, kind)| {
            let (line, column) = ge20_position(source, needle);
            (line, column, (*kind).to_string())
        })
        .collect();
    wanted.sort();
    assert_eq!(reported, wanted, "{warnings:#?}");

    // Cross-check `-O3` LLVM IR: wrapped loops that adopt `ArrayView` do not call `@tz.alloc(`,
    // while unadopted wrapped functions (early `return`, guaranteed `musttail`) do copy `rest`.
    let ir_path = dir.join("out.ll");
    let build_out = run(&[
        "build",
        "-O3",
        "--emit",
        "llvm",
        "-o",
        ir_path.to_str().unwrap(),
        dir_str,
    ]);
    assert_eq!(build_out.status.code(), Some(0), "{build_out:?}");
    let ir = std::fs::read_to_string(&ir_path).unwrap();
    let sum_loop_ir = extract_ir_fn(&ir, "sum_loop");
    assert!(
        sum_loop_ir.contains("br label %loop") && !sum_loop_ir.contains("@tz.alloc("),
        "sum_loop should loop without copying:\n{sum_loop_ir}"
    );
    let max_loop_ir = extract_ir_fn(&ir, "max_loop");
    assert!(
        max_loop_ir.contains("br label %loop") && !max_loop_ir.contains("@tz.alloc("),
        "max_loop should loop without copying:\n{max_loop_ir}"
    );
    let sum_early_ir = extract_ir_fn(&ir, "sum_early");
    assert!(
        sum_early_ir.contains("@tz.alloc("),
        "sum_early has early return so it must copy rest:\n{sum_early_ir}"
    );
    let mut_a_ir = extract_ir_fn(&ir, "mut_a");
    assert!(
        mut_a_ir.contains("musttail call") && mut_a_ir.contains("@tz.alloc("),
        "mut_a has guaranteed musttail so it must copy rest:\n{mut_a_ir}"
    );
    std::fs::remove_dir_all(&dir).unwrap();

    // Program 2 (with `Drop` in program, PS02 D10): a function holding a drop-observing value
    // cannot adopt a wrapped loop and copies `rest` (reported), while a sibling function in the
    // same program that holds no drop-observing value still loops (not reported).
    let drop_source = r#"record Watch { id: i64 }

instance Drop<Watch> {
    fn drop w =
        if w.id < 0 then IO.puts "drop" else ()
}

def rec sum_with_drop :: own [i64] -> own Watch -> i64 = \xs w ->
    match xs with
    | [] -> w.id
    | [v, ..drop_rest] -> v + sum_with_drop drop_rest (Watch { id: w.id })

def rec sum_no_drop :: own [i64] -> i64 = \xs ->
    match xs with
    | [] -> 0
    | [v, ..clean_rest] -> v + sum_no_drop clean_rest

def main :: unit -> i32 = \() ->
    IO.puts (sum_with_drop [1, 2, 3] (Watch { id: 1 }))
    IO.puts (sum_no_drop [1, 2, 3])
    0
"#;
    let drop_dir = a61_temp_dir("ge31-warn-perf-drop");
    std::fs::write(drop_dir.join("Main.tz"), drop_source).unwrap();
    let drop_dir_str = drop_dir.to_str().unwrap();

    let drop_warn = run(&["check", "--json", "--warn", "perf", drop_dir_str]);
    assert_eq!(drop_warn.status.code(), Some(0), "{drop_warn:?}");
    let drop_warnings: Vec<serde_json::Value> = a61_json_lines(&drop_warn.stderr)
        .into_iter()
        .filter(|diagnostic| diagnostic["code"] == "W1016")
        .collect();
    let drop_reported: Vec<(u64, u64, String)> = drop_warnings
        .iter()
        .map(|warning| {
            (
                warning["span"]["line"].as_u64().unwrap(),
                warning["span"]["column"].as_u64().unwrap(),
                warning["kind"].as_str().unwrap().to_string(),
            )
        })
        .collect();
    let (drop_line, drop_col) = ge20_position(drop_source, "drop_rest (");
    assert_eq!(
        drop_reported,
        vec![(drop_line, drop_col, "quadratic_array_part_copy".to_string())],
        "{drop_warnings:#?}"
    );

    let drop_ir_path = drop_dir.join("out.ll");
    let drop_build = run(&[
        "build",
        "-O3",
        "--emit",
        "llvm",
        "-o",
        drop_ir_path.to_str().unwrap(),
        drop_dir_str,
    ]);
    assert_eq!(drop_build.status.code(), Some(0), "{drop_build:?}");
    let drop_ir = std::fs::read_to_string(&drop_ir_path).unwrap();
    let sum_with_drop_ir = extract_ir_fn(&drop_ir, "sum_with_drop");
    assert!(
        sum_with_drop_ir.contains("@tz.alloc("),
        "sum_with_drop observes Drop so it must copy rest:\n{sum_with_drop_ir}"
    );
    let sum_no_drop_ir = extract_ir_fn(&drop_ir, "sum_no_drop");
    assert!(
        sum_no_drop_ir.contains("br label %loop") && !sum_no_drop_ir.contains("@tz.alloc("),
        "sum_no_drop has no drop-observing values so it must loop without copying:\n{sum_no_drop_ir}"
    );
    std::fs::remove_dir_all(&drop_dir).unwrap();
}

#[test]
fn a61_warn_stack_escape_w1015_fix_kg_exclusion_and_explain() {
    let run = |args: &[&str]| {
        std::process::Command::new(env!("CARGO_BIN_EXE_tsuzuri"))
            .args(args)
            .output()
            .unwrap()
    };

    // 1. Positive and negative cases in one project.
    let dir = a61_temp_dir("a61-stack-escape");
    let mut big_items = String::from("[");
    for i in 0..8200 {
        if i > 0 {
            big_items.push(',');
        }
        big_items.push('0');
    }
    big_items.push(']');
    // 5120 x i64 = 40 KiB: two of these exceed MAX_FRAME_BYTES (64 KiB), so the second goes
    // directly to the heap and must NOT emit W1015.
    let mut forty_kib = String::from("[");
    for i in 0..5120 {
        if i > 0 {
            forty_kib.push(',');
        }
        forty_kib.push('0');
    }
    forty_kib.push(']');
    let source = format!(
        "\
def take_own :: own [i64] -> i64 = \\xs -> xs.length
def take_mut :: ref mut [i64] -> unit = \\_xs -> ()
def generic_ret :: own 'a -> [i64] = \\_x ->
    let gen_arr = [10, 20]
    gen_arr
def ret_array :: unit -> [i64] = \\() ->
    let xs = [1, 2, 3]
    xs
def ret_list :: unit -> [|i64|] = \\() ->
    let ys = [|1, 2, 3|]
    ys
def pass_own :: unit -> i64 = \\() ->
    let zs = [4, 5]
    take_own zs
def pass_mut :: unit -> unit = \\() ->
    let mut ms = [6, 7]
    take_mut (ref mut ms)
def direct_ret :: unit -> [i64] = \\() -> [1, 2, 3]
def staying_read :: unit -> i64 = \\() ->
    let local = [1, 2, 3]
    Array.sum local
def empty_ret :: unit -> [i64] = \\() ->
    let empty: [i64] = []
    empty
def already_new :: unit -> [i64] = \\() ->
    let heap = new [1, 2, 3]
    heap
def over_64kib :: unit -> [i64] = \\() ->
    let huge = {big_items}
    huge
def frame_budget_exhausted :: unit -> [i64] = \\() ->
    let first = {forty_kib}
    let _s = Array.sum first
    let second = {forty_kib}
    second
let _a = generic_ret 1
let _b = generic_ret true
let _c = ret_array ()
let _d = ret_list ()
let _e = pass_own ()
let _f = pass_mut ()
let _g = direct_ret ()
let _h = staying_read ()
let _i = empty_ret ()
let _j = already_new ()
let _k = over_64kib ()
let _l = frame_budget_exhausted ()
0
"
    );
    std::fs::write(dir.join("Main.tz"), &source).unwrap();
    let dir_str = dir.to_str().unwrap();

    // Default `check` emits NO W1015 and KG `diag.jsonl` contains no W1015.
    let default_out = run(&["check", "--json", "--kg", dir_str]);
    assert_eq!(default_out.status.code(), Some(0), "{default_out:?}");
    let default_stderr = String::from_utf8_lossy(&default_out.stderr);
    assert!(!default_stderr.contains("W1015"), "{default_stderr}");
    let kg_diag_path = dir.join("target/tz/kg/diag.jsonl");
    if kg_diag_path.exists() {
        let kg_diag = std::fs::read_to_string(&kg_diag_path).unwrap();
        assert!(!kg_diag.contains("W1015"), "{kg_diag}");
    }

    // `--warn stack-escape` emits exactly 5 W1015 warnings (deduplicated across 2 generic
    // specializations of `generic_ret`, skipping direct_ret / staying_read / empty / new / >64KiB).
    let warn_out = run(&["check", "--json", "--warn", "stack-escape", "--kg", dir_str]);
    assert_eq!(warn_out.status.code(), Some(0), "{warn_out:?}");
    let warnings: Vec<serde_json::Value> = a61_json_lines(&warn_out.stderr)
        .into_iter()
        .filter(|d| d["code"] == "W1015")
        .collect();
    assert_eq!(warnings.len(), 5, "{warnings:#?}");
    for w in &warnings {
        assert_eq!(w["severity"], "warning");
        assert_eq!(w["kind"], "implicit_stack_escape");
        let fixes = w["fixes"].as_array().unwrap();
        assert_eq!(fixes.len(), 1);
        assert_eq!(fixes[0]["applicability"], "likely");
        assert_eq!(
            fixes[0]["title"],
            "allocate on the heap with 'new' to avoid stack-to-heap promotion"
        );
        assert_eq!(fixes[0]["edits"][0]["text"], "new ");
    }
    // KG `diag.jsonl` MUST still exclude `W1015` even when `--warn stack-escape` was passed.
    if kg_diag_path.exists() {
        let kg_diag = std::fs::read_to_string(&kg_diag_path).unwrap();
        assert!(!kg_diag.contains("W1015"), "{kg_diag}");
    }
    let _ = std::fs::remove_dir_all(&dir);

    // 2. `tsuzuri fix --applicability likely` rewrites `let xs = [1, 2, 3]` -> `let xs = new [1, 2, 3]`
    //    and parenthesized initializers `let ps = ([1, 2])` -> `let ps = (new [1, 2])`,
    //    and re-checking with `--warn stack-escape` yields 0 warnings.
    let fix_dir = a61_temp_dir("a61-fix");
    let fix_src = "\
def make :: unit -> [i64] = \\() ->
    let xs = [1, 2, 3]
    xs
def make_paren :: unit -> [i64] = \\() ->
    let ps = ([1, 2])
    ps
def make_paren_list :: unit -> [|i64|] = \\() ->
    let ls = (([|3, 4|]))
    ls
let _ = make ()
let _ = make_paren ()
let _ = make_paren_list ()
0
";
    let main_path = fix_dir.join("Main.tz");
    std::fs::write(&main_path, fix_src).unwrap();
    let fix_str = fix_dir.to_str().unwrap();

    let fix_out = run(&["fix", "--applicability", "likely", fix_str]);
    assert_eq!(fix_out.status.code(), Some(0), "{fix_out:?}");
    let updated = std::fs::read_to_string(&main_path).unwrap();
    assert!(updated.contains("let xs = new [1, 2, 3]"), "{updated}");
    assert!(updated.contains("let ps = (new [1, 2])"), "{updated}");
    assert!(updated.contains("let ls = ((new [|3, 4|]))"), "{updated}");

    let after_out = run(&["check", "--json", "--warn", "stack-escape", fix_str]);
    assert_eq!(after_out.status.code(), Some(0), "{after_out:?}");
    let after_w1015: Vec<serde_json::Value> = a61_json_lines(&after_out.stderr)
        .into_iter()
        .filter(|d| d["code"] == "W1015")
        .collect();
    assert!(after_w1015.is_empty(), "{after_w1015:?}");
    let _ = std::fs::remove_dir_all(&fix_dir);

    // 3. `tsuzuri explain W1015` and `tsuzuri explain implicit_stack_escape` work.
    for query in ["W1015", "implicit_stack_escape"] {
        let exp = run(&["explain", query]);
        assert_eq!(exp.status.code(), Some(0), "{query}: {exp:?}");
        let stdout = String::from_utf8_lossy(&exp.stdout);
        assert!(stdout.contains("--warn stack-escape"), "{query}: {stdout}");
    }
}
