use tsuzuri::{analyze, llvm};

fn function_ir(source: &str, name: &str) -> String {
    let module = analyze(source).unwrap_or_else(|error| panic!("{source}\n{error:?}"));
    let first = llvm::emit(&module, llvm::Entry::Library).unwrap();
    assert_eq!(first, llvm::emit(&module, llvm::Entry::Library).unwrap());
    first
        .split_once(&format!("@tz.fn.Main.{name}("))
        .unwrap()
        .1
        .split("\n}")
        .next()
        .unwrap()
        .to_owned()
}

#[test]
fn emits_integer_argument_arithmetic_after_operand_evaluation() {
    for update in ["n - 1", "Sub.sub n 1", "{ n - 1 }", "subtract n 1"] {
        let source = format!(
            "def step :: i64 -> i64\nfn step x = x ^ (Bits.ushr x 13)
             def subtract :: i64 -> i64 -> i64\nfn subtract x y = {{ x - y }}
             def rec f :: i64 -> i64 -> i64
             fn rec f n state = match n with | 0 -> state | n -> f ({update}) (step state)"
        );
        let body = function_ir(&source, "f");
        assert!(!body.contains("call fastcc i64 @tz.fn.Main.f("));
        assert!(
            body.find("call fastcc i64 @tz.fn.Main.step(").unwrap() < body.find("sub i64").unwrap(),
            "{update}\n{body}"
        );
        assert!(
            !body.contains("call fastcc i64 @tz.fn.Main.subtract("),
            "{update}"
        );
        assert!(!body.contains("add nsw") && !body.contains("sub nsw"));
        assert!(!body.contains("nuw") && !body.contains("llvm.assume"));
        assert!(body.split("loop:").nth(1).unwrap().find("alloca").is_none());
    }
}

/// PB16: the parameters have no slot, so an argument that is another parameter is that parameter's
/// phi. The phis of a block read their values on the edge together: an exchange needs no copy.
#[test]
fn exchanged_arguments_are_phis_that_read_each_other() {
    let source = "
        def rec f :: i64 -> i64 -> i64 -> i64
        fn rec f n a b = if n == 0 then a * 1000 + b else f (n - 1) b a
    ";
    let body = function_ir(source, "f");
    assert!(!body.contains("alloca") && !body.contains("call fastcc i64 @tz.fn.Main.f("));
    let next = body
        .lines()
        .find(|line| line.contains("sub i64 %p0, 1"))
        .and_then(|line| line.split_once(" = "))
        .map(|(name, _)| name.trim())
        .unwrap_or_else(|| panic!("{body}"));
    let phis: Vec<_> = body
        .lines()
        .filter(|line| line.contains(" = phi "))
        .map(str::trim)
        .collect();
    assert_eq!(phis.len(), 3, "{body}");
    assert!(phis[0].starts_with(&format!("%p0 = phi i64 [ %arg0, %entry ], [ {next}, %")));
    assert!(phis[1].starts_with("%p1 = phi i64 [ %arg1, %entry ], [ %p2, %"));
    assert!(phis[2].starts_with("%p2 = phi i64 [ %arg2, %entry ], [ %p1, %"));
}

#[test]
fn snapshots_both_operands_before_later_argument_effects() {
    let source = "
        def mark :: &mut i64 -> i64 -> i64
        fn mark p digit = { *p = *p * 10 + digit; *p }
        def last :: &mut i64 -> i64
        fn last p = { *p = *p * 10 + 3; *p }
        def rec f :: i64 -> i64 -> i64 -> i64
        fn rec f n mut state observed =
            if n == 0 then state + observed else
            f (n - 1) (mark (&mut state) 1 + mark (&mut state) 2) (last (&mut state))
    ";
    let body = function_ir(source, "f");
    let marks: Vec<_> = body
        .match_indices("call fastcc i64 @tz.fn.Main.mark(")
        .collect();
    let last = body.find("call fastcc i64 @tz.fn.Main.last(").unwrap();
    assert_eq!(marks.len(), 2);
    assert!(marks[0].0 < marks[1].0 && marks[1].0 < last);
    assert!(last < body.find("sub i64").unwrap());
    assert!(last < body.rfind("add i64").unwrap());
}

#[test]
fn preserves_trapping_operations_and_nontrivial_helpers() {
    for (helper, operator, call) in [
        ("", "n / 2", "sdiv i64"),
        ("", "n % 2", "srem i64"),
        (
            "def checked :: i64 -> i64 -> i64\nfn checked x y = { assert (x > 0); x - y }",
            "checked n 1",
            "call fastcc i64 @tz.fn.Main.checked(",
        ),
    ] {
        let source = format!(
            "{helper}
             def step :: i64 -> i64\nfn step x = x ^ (Bits.ushr x 13)
             def rec f :: i64 -> i64 -> i64
             fn rec f n state = if n == 0 then state else f ({operator}) (step state)"
        );
        let body = function_ir(&source, "f");
        assert!(
            body.find(call).unwrap() < body.find("call fastcc i64 @tz.fn.Main.step(").unwrap(),
            "{body}"
        );
    }
}

#[test]
fn preserves_floating_arithmetic_order_and_ordinary_call_fallbacks() {
    let body = function_ir(
        "def step :: i64 -> i64\nfn step n = n - 1
         def rec f :: f64 -> i64 -> f64
         fn rec f state n = if n == 0 then state else f (state + 0.5) (step n)",
        "f",
    );
    assert!(
        body.find("fadd double").unwrap() < body.find("call fastcc i64 @tz.fn.Main.step(").unwrap()
    );
    let local_borrow = function_ir(
        "def rec f :: &i64 -> i64 -> i64
         fn rec f value n = if n == 0 then *value else { let next = n; f (&next) (n - 1) }",
        "f",
    );
    assert!(local_borrow.contains("call fastcc i64 @tz.fn.Main.f("));
    let exclusive_borrow = function_ir(
        "def rec f :: &mut i64 -> i64 -> i64
         fn rec f value n = if n == 0 then *value else f value (n - 1)",
        "f",
    );
    // PR69 Phase 5 (D8): unchanged `ref mut T` (where `T` carries no loans) now loops.
    assert!(exclusive_borrow.contains("br label %loop"));
    assert!(!exclusive_borrow.contains("call fastcc i64 @tz.fn.Main.f("));
    // PS02: `f .. + 1` jumps to the loop; under `-`, which is not associative, the self call
    // stays an ordinary call.
    let ordinary = function_ir(
        "def step :: i64 -> i64\nfn step n = n ^ 13
         def rec f :: i64 -> i64 -> i64
         fn rec f n state = if n == 0 then state else f (n - 1) (step state) - 1",
        "f",
    );
    assert!(ordinary.contains("call fastcc i64 @tz.fn.Main.f("));
    assert!(
        ordinary.find("sub i64").unwrap()
            < ordinary.find("call fastcc i64 @tz.fn.Main.step(").unwrap()
    );
}

#[test]
fn keeps_owned_temporaries_in_entry_and_drops_on_back_edges() {
    let module = analyze(include_str!("fixtures/control/Recursion.tz")).unwrap();
    for wasm in [false, true] {
        let ir = llvm::emit_target(&module, llvm::Entry::Library, wasm).unwrap();
        for name in ["owned", "temporaries"] {
            let body = ir
                .split_once(&format!("@tz.fn.Main.{name}("))
                .unwrap()
                .1
                .split("\n}")
                .next()
                .unwrap();
            if name == "owned" {
                assert!(body.contains("call void @tz.free") || body.contains("@tz.fn.Main.length"));
            } else {
                // PM37 promotes the small temporary array in `temporaries` onto the entry-block
                // stack frame (`alloca` in entry, 0 heap allocs/frees).
                assert!(
                    body.contains("call void @tz.free")
                        || (!body.contains("@tz.alloc(")
                            && body.split("loop:").next().unwrap().contains("alloca"))
                );
            }
            assert!(!body.split("loop:").nth(1).unwrap().contains("alloca"));
            assert!(!body.contains(&format!("call fastcc i64 @tz.fn.Main.{name}(")));
        }
    }
}

#[test]
fn wasm_keeps_stack_machine_argument_scheduling() {
    let module = analyze(
        "def step :: i64 -> i64\nfn step x = x ^ (Bits.ushr x 13)
             def rec f :: i64 -> i64 -> i64
             fn rec f n state = if n == 0 then state else f (n - 1) (step state)",
    )
    .unwrap();
    let ir = llvm::emit_target(&module, llvm::Entry::Library, true).unwrap();
    let body = ir
        .split_once("@tz.fn.Main.f(")
        .unwrap()
        .1
        .split("\n}")
        .next()
        .unwrap();
    assert!(!body.contains("call fastcc i64 @tz.fn.Main.f("));
    assert!(
        body.find("sub i64").unwrap() < body.find("call fastcc i64 @tz.fn.Main.step(").unwrap()
    );
}

// PM09: calls that the language guarantees to be tail calls are `musttail` calls.

const EVEN_ODD: &str = "def rec even :: i64 -> bool
    def and odd :: i64 -> bool
    fn rec even n = if n == 0 then true else odd (n - 1)
    and odd n = if n == 0 then false else even (n - 1)";

const CYCLE: &str = "def rec a :: i64 -> i64 -> i64
    def and b :: i64 -> i64 -> i64
    def and c :: i64 -> i64 -> i64
    fn rec a n acc = if n == 0 then acc else b (n - 1) (acc + 1)
    and b n acc = if n == 0 then acc else c (n - 1) (acc + 2)
    and c n acc = if n == 0 then acc else a (n - 1) (acc + 3)";

/// Each `musttail call` of `body` with the line after it.
fn musttail_lines(body: &str) -> Vec<(String, String)> {
    let lines: Vec<_> = body.lines().collect();
    lines
        .iter()
        .enumerate()
        .filter(|(_, line)| line.contains("musttail call"))
        .map(|(index, line)| ((*line).to_owned(), lines[index + 1].to_owned()))
        .collect()
}

/// The value that a line defines: `  %v5 = ...` is `%v5`.
fn defined(line: &str) -> &str {
    line.trim().split_once(" = ").unwrap().0
}

fn native(source: &str) -> String {
    let module = analyze(source).unwrap_or_else(|error| panic!("{source}\n{error:?}"));
    let first = llvm::emit(&module, llvm::Entry::Library).unwrap();
    assert_eq!(first, llvm::emit(&module, llvm::Entry::Library).unwrap());
    first
}

/// What follows the header of the definition of `@tz.fn.Main.<name>` in `ir`, up to its closing brace:
/// the first mention of the name may be a call in a function of the same group.
fn definition(ir: &str, name: &str) -> String {
    let header = format!("@tz.fn.Main.{name}(");
    let start = ir
        .match_indices("define ")
        .map(|(at, _)| at)
        .find(|at| {
            let line = ir[*at..].lines().next().unwrap();
            line.contains(&header)
        })
        .unwrap_or_else(|| panic!("no definition of {name}\n{ir}"));
    let rest = &ir[start..];
    let body = rest.split_once(&header).unwrap().1;
    body.split("\n}").next().unwrap().to_owned()
}

#[test]
fn marks_mutual_tail_calls_musttail() {
    for (source, calls) in [
        (
            EVEN_ODD,
            vec![
                ("even", "i1 @tz.fn.Main.odd(i64"),
                ("odd", "i1 @tz.fn.Main.even(i64"),
            ],
        ),
        (
            CYCLE,
            vec![
                ("a", "i64 @tz.fn.Main.b(i64"),
                ("b", "i64 @tz.fn.Main.c(i64"),
                ("c", "i64 @tz.fn.Main.a(i64"),
            ],
        ),
    ] {
        for (name, call) in calls {
            let body = definition(&native(source), name);
            let found = musttail_lines(&body);
            assert_eq!(found.len(), 1, "{body}");
            let (line, next) = &found[0];
            assert!(
                line.contains(&format!("musttail call fastcc {call}")),
                "{body}"
            );
            // The next line returns the value of the call, and nothing else comes between.
            assert_eq!(
                next.trim(),
                format!(
                    "ret {} {}",
                    if name == "even" || name == "odd" {
                        "i1"
                    } else {
                        "i64"
                    },
                    defined(line)
                ),
                "{body}"
            );
        }
    }
    // WebAssembly has no tail calls unless the build asks for them: the same program has none.
    for source in [EVEN_ODD, CYCLE] {
        let module = analyze(source).unwrap();
        let ir = llvm::emit_target(&module, llvm::Entry::Library, true).unwrap();
        assert!(!ir.contains("musttail"), "{ir}");
        assert!(ir.contains("call fastcc i"), "{ir}");
    }
}

#[test]
fn drops_owned_locals_before_guaranteed_tail_calls() {
    // The strings are heap strings: a function of a recursion keeps no buffer in its frame.
    let source = "def rec ping :: i64 -> i64
        def and pong :: i64 -> i64
        fn rec ping n = {
            let s = (if n > 0 then \"ab\" else \"abc\") + \"x\";
            if n == 0 then s.length else pong (n - 1)
        }
        and pong n = {
            let s = (if n > 0 then \"cd\" else \"cde\") + \"y\";
            if n == 0 then s.length else ping (n - 1)
        }";
    for name in ["ping", "pong"] {
        let body = definition(&native(source), name);
        let lines: Vec<_> = body.lines().collect();
        let call = lines
            .iter()
            .position(|line| line.contains("musttail call"))
            .unwrap();
        // The string that the function owns is freed before the call, and the `ret` follows it.
        let freed = lines[..call]
            .iter()
            .rposition(|line| line.contains("call void @tz.free("))
            .unwrap();
        let argument = lines[..freed]
            .iter()
            .rposition(|line| line.contains("sub i64"))
            .unwrap();
        assert!(argument < freed && freed < call, "{body}");
        assert!(lines[call + 1].trim().starts_with("ret i64 "), "{body}");
        // The call is the only call after the drops: the order is arguments, drops, call, ret.
        assert!(
            lines[freed + 1..call]
                .iter()
                .all(|line| !line.contains("call ")),
            "{body}"
        );
        // The other way out frees the string before it returns, as an ordinary function does.
        assert!(
            lines
                .iter()
                .any(|line| line.contains("ret i64 ") && !line.contains("musttail")),
            "{body}"
        );
    }
}

#[test]
fn keeps_ordinary_calls_outside_the_guarantee() {
    for (what, source, names) in [
        (
            "a function of another group",
            format!("{EVEN_ODD}\ndef asks :: i64 -> bool\nfn asks n = even n"),
            vec!["asks"],
        ),
        (
            "a result that is not a scalar",
            "def rec f :: i64 -> string
             def and g :: i64 -> string
             fn rec f n = if n == 0 then \"x\" else g (n - 1)
             and g n = if n == 0 then \"y\" else f (n - 1)"
                .to_owned(),
            vec!["f", "g"],
        ),
        (
            "a parameter that holds a borrow",
            "def rec f :: &i64 -> i64 -> i64
             def and g :: &i64 -> i64 -> i64
             fn rec f value n = if n == 0 then *value else g value (n - 1)
             and g value n = if n == 0 then *value else f value (n - 1)"
                .to_owned(),
            vec!["f", "g"],
        ),
        (
            "different parameter types",
            "def rec f :: i64 -> bool
             def and g :: i32 -> bool
             fn rec f n = if n == 0 then true else g (n as i32)
             and g m = if m == 0 then false else f (m as i64)"
                .to_owned(),
            vec!["f", "g"],
        ),
        (
            "a call through a function value",
            "def rec f :: i64 -> i64
             fn rec f n = { let next = \\i -> f (i - 1); if n == 0 then 0 else next n }"
                .to_owned(),
            vec!["f"],
        ),
        (
            "a call that is not the last thing",
            "def rec f :: i64 -> i64
             def and g :: i64 -> i64
             fn rec f n = if n == 0 then 0 else g (n - 1) + 1
             and g n = if n == 0 then 0 else f (n - 1) + 1"
                .to_owned(),
            vec!["f", "g"],
        ),
        (
            "a different number of parameters",
            "def rec f :: i64 -> bool
             def and g :: i64 -> i64 -> bool
             fn rec f n = if n == 0 then true else g (n - 1) 1
             and g n m = if n == 0 then false else f (n - m)"
                .to_owned(),
            vec!["f", "g"],
        ),
    ] {
        let source = analyze(&source).unwrap_or_else(|error| panic!("{what}\n{error:?}"));
        let ir = llvm::emit(&source, llvm::Entry::Library).unwrap();
        for name in names {
            let body = definition(&ir, name);
            assert!(!body.contains("musttail"), "{what}\n{body}");
        }
    }
    // A tail call of the function itself is a jump back to its loop, and a call through a name of a
    // function of the group is a `musttail` call.
    let body = function_ir(
        "def rec f :: i64 -> i64 -> i64
         fn rec f n acc = if n == 0 then acc else f (n - 1) (acc + 1)",
        "f",
    );
    assert!(
        !body.contains("musttail") && body.contains("br label %loop"),
        "{body}"
    );
}

/// The mutual recursion `f`, `g` that returns `ty` from the two bases, with an owned heap string in each function that its base
/// case reads.
fn recursion_returning(ty: &str, prelude: &str, bases: [&str; 2]) -> String {
    format!(
        "{prelude}
         def rec f :: i64 -> {ty}
         def and g :: i64 -> {ty}
         fn rec f n = {{
             let s = (if n > 0 then \"ab\" else \"abc\") + \"x\";
             if s.length == 0 then {second} else if n == 0 then {first} else g (n - 1)
         }}
         and g n = {{
             let s = (if n > 0 then \"cd\" else \"cde\") + \"y\";
             if s.length == 0 then {first} else if n == 0 then {second} else f (n - 1)
         }}",
        first = bases[0],
        second = bases[1],
    )
}

#[test]
fn guarantees_the_results_that_the_language_type_names_and_no_other() {
    // The type of the result decides: a flag, a character, `unit`, or a number of at most 64 bits. The calls of
    // these are `musttail` calls, and the strings that the functions own are freed before them.
    for (ty, prelude, bases) in [
        ("bool", "", ["true", "false"]),
        ("unit", "", ["()", "()"]),
        ("char", "", ["'a'", "'b'"]),
        ("utf8char", "", ["u8'a'", "u8'b'"]),
        ("i8", "", ["1i8", "2i8"]),
        ("i8u", "", ["(1 as i8u)", "(2 as i8u)"]),
        ("i16", "", ["1i16", "2i16"]),
        ("i16u", "", ["(1 as i16u)", "(2 as i16u)"]),
        ("i32", "", ["1i32", "2i32"]),
        ("i32u", "", ["(1 as i32u)", "(2 as i32u)"]),
        ("i64", "", ["1", "2"]),
        ("i64u", "", ["(1 as i64u)", "(2 as i64u)"]),
        ("f16", "", ["1.0f16", "2.0f16"]),
        ("f32", "", ["1.0f32", "2.0f32"]),
        ("f64", "", ["1.0", "2.0"]),
        ("d32", "", ["1.5d32", "2.5d32"]),
        ("d64", "", ["1.5d64", "2.5d64"]),
    ] {
        let ir = native(&recursion_returning(ty, prelude, bases));
        for (name, other) in [("f", "g"), ("g", "f")] {
            let body = definition(&ir, name);
            let found = musttail_lines(&body);
            assert_eq!(found.len(), 1, "{ty}\n{body}");
            let (line, next) = &found[0];
            assert!(
                line.contains(&format!("@tz.fn.Main.{other}(i64")),
                "{ty}\n{body}"
            );
            assert_eq!(
                next.trim()
                    .strip_prefix("ret ")
                    .map(|rest| rest.split_once(' ').unwrap().1),
                Some(defined(line)),
                "{ty}\n{body}"
            );
            let lines: Vec<_> = body.lines().collect();
            let call = lines
                .iter()
                .position(|line| line.contains("musttail call"))
                .unwrap();
            // The string is freed before the call (with at most the 1-bit SSO inline-skip join
            // block from PM16 and the stack-buffer check join block from PM37 between `@tz.free`
            // and `musttail call`), and never after it.
            let freed = lines[..call]
                .iter()
                .rposition(|line| line.contains("call void @tz.free("))
                .unwrap_or_else(|| panic!("{ty}: no free before the call\n{body}"));
            let labels_between = lines[freed..call]
                .iter()
                .filter(|line| line.ends_with(':'))
                .count();
            assert!(labels_between <= 2, "{ty}\n{body}");
            assert!(
                !lines[call..]
                    .iter()
                    .any(|line| line.contains("call void @tz.free(")),
                "{ty}\n{body}"
            );
        }
    }
    // The type of any other result is not guaranteed, whatever its representation: a union is not, be it a tag, a
    // payload, a niche or a pointer (a recursive union), and neither is a shared pointer or a number of more than
    // 64 bits. The calls are ordinary calls: the string that the function owns is freed after the call returns.
    for (ty, prelude, bases) in [
        ("i128", "", ["1i128", "2i128"]),
        ("f128", "", ["1.0f128", "2.0f128"]),
        ("d128", "", ["1.5d128", "2.5d128"]),
        ("string", "", ["\"x\"", "\"y\""]),
        ("utf8string", "", ["u8\"x\"", "u8\"y\""]),
        ("[i64]", "", ["[1, 2]", "[3, 4]"]),
        ("[|i64|]", "", ["[|1, 2|]", "[|3, 4|]"]),
        ("i64 * i64", "", ["(1, 2)", "(3, 4)"]),
        ("i32x4", "", ["Simd.splat 1i32", "Simd.splat 2i32"]),
        ("P", "record P { a: i64 }", ["P { a: 1 }", "P { a: 2 }"]),
        ("Color", "union Color = Red | Green", ["Red", "Green"]),
        (
            "Pick",
            "union Pick = Left of i64 | Right of i64 | Neither",
            ["Left 1", "Neither"],
        ),
        (
            "Maybe<i64>",
            "union Maybe<'a> = None | Some of 'a",
            ["Some 1", "None"],
        ),
        (
            "Maybe<string>",
            "union Maybe<'a> = None | Some of 'a",
            ["Some \"x\"", "None"],
        ),
        (
            "Nat",
            "union Nat = Zero | Succ of Nat",
            ["Zero", "Succ Zero"],
        ),
        ("Arc<i64>", "", ["Arc.new 1", "Arc.new 2"]),
        (
            "Maybe<Arc<i64>>",
            "union Maybe<'a> = None | Some of 'a",
            ["Some (Arc.new 1)", "None"],
        ),
    ] {
        let ir = native(&recursion_returning(ty, prelude, bases));
        for (name, other) in [("f", "g"), ("g", "f")] {
            let body = definition(&ir, name);
            assert!(!body.contains("musttail"), "{ty}\n{body}");
            let lines: Vec<_> = body.lines().collect();
            let call = lines
                .iter()
                .position(|line| {
                    line.contains("= call ") && line.contains(&format!("@tz.fn.Main.{other}("))
                })
                .unwrap_or_else(|| panic!("{ty}: no call of {other}\n{body}"));
            let ret = call
                + lines[call..]
                    .iter()
                    .position(|line| line.trim().starts_with("ret "))
                    .unwrap();
            assert!(
                lines[call..ret]
                    .iter()
                    .any(|line| line.contains("call void @tz.free(")),
                "{ty}\n{body}"
            );
        }
    }
}

#[test]
fn self_tail_calls_stay_loops() {
    // `f` calls itself and `g`: the call of itself is a jump to its loop, as it was, and the call of `g` is
    // a `musttail` call.
    let ir = native(
        "def rec f :: i64 -> i64 -> i64
         def and g :: i64 -> i64 -> i64
         fn rec f n acc = if n == 0 then acc else if n % 2 == 0 then f (n - 1) (acc + 1) else g (n - 1) (acc + 2)
         and g n acc = if n == 0 then acc else f (n - 1) (acc + 3)",
    );
    let body = definition(&ir, "f");
    let found = musttail_lines(&body);
    assert_eq!(found.len(), 1, "{body}");
    assert!(found[0].0.contains("@tz.fn.Main.g("), "{body}");
    assert!(!body.contains("@tz.fn.Main.f("), "{body}");
    assert!(body.contains("br label %loop"), "{body}");
    let body = definition(&ir, "g");
    assert!(
        musttail_lines(&body)[0].0.contains("@tz.fn.Main.f("),
        "{body}"
    );
}

#[test]
fn pipes_into_a_function_of_the_group_are_tail_calls() {
    let ir = native(
        "def rec even :: i64 -> bool
         def and odd :: i64 -> bool
         fn rec even n = if n == 0 then true else (n - 1) |> odd
         and odd n = if n == 0 then false else (n - 1) |> even",
    );
    for name in ["even", "odd"] {
        let body = definition(&ir, name);
        assert_eq!(musttail_lines(&body).len(), 1, "{body}");
    }
}

#[test]
fn native_trap_context_and_debug_builds_keep_the_prototypes_equal() {
    let module = analyze(EVEN_ODD).unwrap();
    let sources = [tsuzuri::trap::TrapSource {
        path: "Main.tz",
        text: EVEN_ODD,
    }];
    let options = llvm::EmitOptions {
        entry: llvm::Entry::Library,
        wasm: false,
        debug_output: false,
        runtime_objects: false,
        wasm_simd128: false,
        allocator: llvm::Allocator::System,
        f16: llvm::F16Path::Soft,
    };
    // Trap information gives each function an `i32` context as its last parameter and each call an
    // `i32` argument: the prototypes still match, and the line after the call is still the `ret`.
    let traced = llvm::emit_with_trap_info(&module, options, &sources).unwrap();
    for (name, other) in [("even", "odd"), ("odd", "even")] {
        let body = definition(&traced.ir, name);
        assert!(
            body.starts_with("i64 noundef %arg0, i32 %tz.context)"),
            "{body}"
        );
        let found = musttail_lines(&body);
        assert_eq!(found.len(), 1, "{body}");
        assert!(
            found[0].0.contains(&format!(
                "musttail call fastcc i1 @tz.fn.Main.{other}(i64 %v"
            )),
            "{body}"
        );
        assert!(
            found[0].0.contains(", i32 ") && found[0].0.trim_end().ends_with(')'),
            "{body}"
        );
        assert!(found[0].1.trim().starts_with("ret i1 "), "{body}");
        assert!(!found[0].0.contains("!tz.site"), "{body}");
    }
    // Line tables put a location on the call and on the `ret`; nothing else comes between them.
    let debugged = llvm::emit_with_debug_info(&module, options, &sources, false, false).unwrap();
    let body = definition(&debugged.ir, "even");
    let found = musttail_lines(&body);
    assert_eq!(found.len(), 1, "{body}");
    assert!(
        found[0].0.contains("!dbg") && found[0].1.contains("ret i1") && found[0].1.contains("!dbg")
    );
}

#[test]
fn loops_unchanged_shared_borrow_parameters_and_preserves_sound_fallbacks() {
    for (label, source) in [
        (
            "scalar shared borrow direct",
            "def rec f :: ref i64 -> own i64 -> i64\nfn rec f value n = if n == 0 then deref value else f value (n - 1)",
        ),
        (
            "scalar shared borrow explicit reborrow",
            "def rec f :: ref i64 -> own i64 -> i64\nfn rec f value n = if n == 0 then deref value else f (ref value) (n - 1)",
        ),
        (
            "slice shared borrow with Routine.scope in same module",
            "def rec f :: ref [i64] -> own i64 -> own i64 -> i64\nfn rec f values index total = if index >= values.length then total else f values (index + 1) (total + values[index])\ndef par :: own i64 -> [i64]\nfn par seed = Routine.scope (ref seed) 2 (\\s i -> deref s + i)",
        ),
        (
            "string shared borrow",
            "def rec f :: ref string -> own i64 -> own i64 -> i64\nfn rec f text index total = if index >= text.length then total else f text (index + 1) (total + text[index] as i64)",
        ),
        (
            "frozen nested shared borrow record",
            "record Pair<'a> { left: ref ['a], right: ref string }\ndef rec f :: ref Pair<i64> -> own i64 -> i64\nfn rec f pair n = if n == 0 then pair.left.length + pair.right.length else f pair (n - 1)",
        ),
        (
            "single-parameter pipe shared borrow",
            "def rec f :: ref [i64] -> i64\nfn rec f values = if values.length >= 0 then values.length else values |> f",
        ),
    ] {
        let module = analyze(source).unwrap_or_else(|error| panic!("{label}\n{error:?}"));
        for wasm in [false, true] {
            let ir = llvm::emit_target(&module, llvm::Entry::Library, wasm).unwrap();
            let body = definition(&ir, "f");
            let loop_body = body.split_once("\nloop:\n").unwrap().1;
            assert!(
                !body.contains("call fastcc i64 @tz.fn.Main.f("),
                "{label} wasm={wasm}\n{body}"
            );
            assert!(
                !loop_body.contains("@tz.preempt.poll"),
                "{label} wasm={wasm}\n{body}"
            );
            assert!(
                body.matches("br label %loop").count() >= 2,
                "{label} wasm={wasm}\n{body}"
            );
        }
    }

    // With `Routine.scope` in the same module (`spawn = true`), the loop body of a recursive
    // `ref [i64]` sum has no preemption poll and vectorizes at `-O3`.
    let vec_module = analyze(
        "def rec sum :: ref [i64] -> own i64 -> own i64 -> i64
         fn rec sum values index total =
             if index >= values.length then total
             else sum values (index + 1) (total + values[index])
         export def array_sum :: own i64 -> own i64 -> i64
         fn array_sum count seed =
             assert (count >= 0 && count <= 100000000)
             let values = new [i64](count, \\i -> (i ^ seed) * 6364136223846793005 + 1442695040888963407)
             sum (ref values) 0 0
         export def par :: own i64 -> i64
         fn par seed =
             let parts = Routine.scope (ref seed) 2 (\\s i -> deref s + i)
             parts[0] + parts[1]",
    )
    .unwrap();
    let vec_ir = llvm::emit(&vec_module, llvm::Entry::Library).unwrap();
    let opt = std::process::Command::new(
        std::env::var("TSUZURI_CLANG").unwrap_or_else(|_| "clang".into()),
    )
    .args([
        "-O3",
        "-S",
        "-emit-llvm",
        "-Wno-override-module",
        "-x",
        "ir",
        "-",
        "-o",
        "-",
    ])
    .stdin(std::process::Stdio::piped())
    .stdout(std::process::Stdio::piped())
    .stderr(std::process::Stdio::piped())
    .spawn()
    .and_then(|mut child| {
        use std::io::Write;
        child.stdin.take().unwrap().write_all(vec_ir.as_bytes())?;
        child.wait_with_output()
    })
    .unwrap();
    assert!(
        opt.status.success(),
        "{}",
        String::from_utf8_lossy(&opt.stderr)
    );
    let opt_ir = String::from_utf8(opt.stdout).unwrap();
    let tz_array_sum = opt_ir
        .split_once("define i64 @tz_array_sum(")
        .unwrap()
        .1
        .split("\n}")
        .next()
        .unwrap();
    assert!(
        tz_array_sum.contains("@llvm.vector.reduce.add."),
        "{tz_array_sum}"
    );

    for (label, source) in [
        (
            "rebindable shared-reference parameter",
            "def rec f :: ref [i64] -> ref [i64] -> own i64 -> i64\nfn rec f mut values other n = if n == 0 then values.length else { values = other; f values other (n - 1) }",
        ),
        (
            "local-frame borrow passed as argument",
            "def rec f :: ref [i64] -> own i64 -> i64\nfn rec f values n = if n == 0 then values.length else { let local = [n]; f (ref local) (n - 1) }",
        ),
        (
            "shared borrow of mutex carrying closures",
            "def rec f :: ref Mutex<[unit -> i64]> -> own i64 -> i64\nfn rec f cell n = if n == 0 then Mutex.with_lock cell (\\slot -> slot[0] ()) else f cell (n - 1)",
        ),
    ] {
        let body = function_ir(source, "f");
        assert!(
            body.contains("call fastcc i64 @tz.fn.Main.f("),
            "{label}\n{body}"
        );
        assert_eq!(body.matches("br label %loop").count(), 0, "{label}\n{body}");
    }

    // PR69 Phase 4 (D1) & Phase 5 (D8): resliced shared views, unchanged `ref mut T`, and shared
    // borrows of function-value carriers loop instead of calling themselves.
    for (label, source) in [
        (
            "subslice argument",
            "def rec f :: ref [i64] -> own i64 -> i64\nfn rec f values acc = if values.length == 0 then acc else f (ref values[1..<values.length]) (acc + values[0])",
        ),
        (
            "exclusive reference parameter",
            "def rec f :: ref mut i64 -> own i64 -> i64\nfn rec f value n = if n == 0 then deref value else { deref value = deref value + 1; f value (n - 1) }",
        ),
        (
            "shared borrow of closure",
            "def rec f :: ref (i64 -> i64) -> own i64 -> i64\nfn rec f step n = if n == 0 then (deref step) 0 else f step (n - 1)",
        ),
    ] {
        let body = function_ir(source, "f");
        assert!(
            !body.contains("call fastcc i64 @tz.fn.Main.f("),
            "{label}\n{body}"
        );
        assert!(
            body.matches("br label %loop").count() >= 2,
            "{label}\n{body}"
        );
    }

    // Mixed branches: forwarding `values` jumps to `%loop`, while passing `ref local` stays an
    // ordinary call that drops `local` only after the nested call returns.
    let mixed = function_ir(
        "def rec f :: ref [i64] -> own i64 -> own i64 -> i64
         fn rec f values n acc =
             if n == 0 then acc
             elif n == 2 then
                 let local = new [i64](4, \\i -> i + 10)
                 f (ref local) 1 (acc + values[0])
             else f values (n - 1) (acc + values[0])",
        "f",
    );
    assert_eq!(
        mixed.matches("call fastcc i64 @tz.fn.Main.f(").count(),
        1,
        "{mixed}"
    );
    assert_eq!(mixed.matches("br label %loop").count(), 2, "{mixed}");
}

#[test]
fn pr57_large_owned_self_tail_recursion_runs_100k_depth_in_constant_stack() {
    use tsuzuri::driver::{Target, TestOptions, run_tests};

    let source = r#"
record BigAcc {
    v0: Vec<i64>,
    v1: Vec<i64>,
    v2: Vec<i64>,
    v3: Vec<i64>,
    pad: [i64; 64],
    sum: i64
}

def rec loop_unchanged :: own i64 -> own BigAcc -> BigAcc
fn rec loop_unchanged n acc =
    if n <= 0 then acc
    else loop_unchanged (n - 1) acc

def rec loop_updated :: own i64 -> own BigAcc -> BigAcc
fn rec loop_updated n acc =
    if n <= 0 then acc
    else loop_updated (n - 1) ({ acc with sum = acc.sum + 1 })

test "100k self tail recursion over >512B owned record runs in O(1) stack" =
    let init0 = BigAcc {
        v0: Vec.of_array [1, 2],
        v1: Vec.of_array [3, 4],
        v2: Vec.empty(),
        v3: Vec.empty(),
        pad: FixedArray.init (\_ -> 0),
        sum: 10
    }
    let r0 = loop_unchanged 100000 init0
    assert (r0.sum == 10 && r0.v0[1] == 2 && r0.v1[0] == 3)

    let init1 = BigAcc {
        v0: Vec.of_array [7],
        v1: Vec.empty(),
        v2: Vec.empty(),
        v3: Vec.empty(),
        pad: FixedArray.init (\_ -> 0),
        sum: 0
    }
    let r1 = loop_updated 100000 init1
    assert (r1.sum == 100000 && r1.v0[0] == 7)
"#;
    let module = analyze(source).unwrap();
    for wasm in [false, true] {
        let ir = llvm::emit_target(&module, llvm::Entry::Library, wasm).unwrap();
        let unch = definition(&ir, "loop_unchanged");
        assert!(unch.contains("br label %loop"), "wasm={wasm}\n{unch}");
        assert!(
            !unch.contains("call fastcc void @tz.fn.Main.loop_unchanged("),
            "wasm={wasm}\n{unch}"
        );
        let upd = definition(&ir, "loop_updated");
        assert!(upd.contains("br label %loop"), "wasm={wasm}\n{upd}");
        assert!(
            !upd.contains("call fastcc void @tz.fn.Main.loop_updated("),
            "wasm={wasm}\n{upd}"
        );
    }
    for target in [Target::Native, Target::Wasm32] {
        for optimization in [0, 3] {
            let report = run_tests(
                &module,
                &TestOptions {
                    target,
                    optimization,
                    stack_size: (target == Target::Native).then_some(8 << 20),
                    ..Default::default()
                },
            )
            .unwrap_or_else(|e| panic!("{target:?} -O{optimization}: {}", e.message));
            assert_eq!(report.results.len(), 1);
            assert!(
                report.results[0].failure.is_none(),
                "{target:?} -O{optimization}: {:?}",
                report.results[0].failure
            );
        }
    }
}

/// The lifted body of the thunk that function `name` of `Main` makes.
fn thunk_body(ir: &str, name: &str) -> (String, String) {
    let made = definition(ir, name);
    let lambda = made
        .split_once("@tz.desc.$lambda.")
        .unwrap_or_else(|| panic!("{name} makes no thunk\n{made}"))
        .1
        .split('.')
        .next()
        .unwrap();
    let symbol = format!("@tz.fn.$lambda.{lambda}(");
    let body = ir
        .split("\ndefine ")
        .find(|definition| definition.lines().next().unwrap().contains(&symbol))
        .unwrap_or_else(|| panic!("{symbol}\n{ir}"))
        .to_owned();
    (symbol, body)
}

/// PR66: `return! f ...` at the end of `f`'s `IO { ... }` block is a self tail call of the thunk's
/// lifted body, which is a jump to its loop. `f` still makes the thunk for every other use.
#[test]
fn io_self_tail_recursion_loops_in_the_body_of_its_thunk() {
    for (label, source) in [
        (
            "owned state",
            "def rec f :: own i64 -> own Vec<i64> -> IO<i64> = \\i acc -> IO { if i == 0 then return (Vec.len (ref acc)) else return! f (i - 1) (Vec.push_owned i acc) }",
        ),
        (
            "shared borrow",
            "def rec f :: ref [i64] -> i64 -> i64 -> IO<i64> = \\xs i acc -> IO { if i < xs.length then return! f xs (i + 1) (acc * 3 + xs[i]) else return acc }",
        ),
        (
            "match!",
            "def next :: i64 -> IO<Maybe<i64>> = \\i -> IO { return (if i < 3 then Some i else None) }\ndef rec f :: i64 -> i64 -> IO<i64> = \\i acc -> IO {\n    match! next i with\n    | Some v -> return! f (i + 1) (acc + v)\n    | None -> return acc\n}",
        ),
        (
            "explicit reborrow",
            "def rec f :: ref Vec<i64> -> i64 -> IO<i64> = \\xs i -> IO { if i == 0 then return Vec.len xs else return! f (ref xs) (i - 1) }",
        ),
        (
            "function value",
            "def rec f :: i64 -> own (i64 -> i64) -> i64 -> IO<i64> = \\n step acc -> IO { if n == 0 then return acc else return! f (n - 1) step (step acc) }",
        ),
        (
            "unit parameter",
            "def rec f :: unit -> IO<i64> = \\() -> IO {\n    let items: Vec<i64> = Vec.empty()\n    if Vec.len (ref items) > 0 then return 1 else return! f ()\n}",
        ),
    ] {
        let module = analyze(source).unwrap_or_else(|error| panic!("{label}\n{error:?}"));
        for wasm in [false, true] {
            let ir = llvm::emit_target(&module, llvm::Entry::Library, wasm).unwrap();
            assert_eq!(
                ir,
                llvm::emit_target(&module, llvm::Entry::Library, wasm).unwrap()
            );
            let (symbol, body) = thunk_body(&ir, "f");
            assert!(
                body.contains("br label %loop"),
                "{label} wasm={wasm}\n{body}"
            );
            assert!(
                !body.contains(&format!("call fastcc i64 {symbol}"))
                    && !body.contains("@tz.fn.Main.f(")
                    && !body.contains("@tz.fn.IO.run."),
                "{label} wasm={wasm}\n{body}"
            );
        }
    }

    // A value whose drop the program sees, here a `Drop` instance and a reference count, is dropped
    // when the thunk returns, after the rounds that it starts. A jump would drop it before them, so
    // the call stays as it is, also where an `IO` function makes the value and nothing names it.
    for source in [
        "record Guard { id: i64 }\ninstance Drop<Guard> { fn drop g = Debug.print g.id }\ndef rec f :: i64 -> IO<unit> = \\n -> IO {\n    use _guard = Guard { id: n }\n    if n > 0 then return! f (n - 1)\n}",
        "record Guard { id: i64 }\ninstance Drop<Guard> { fn drop g = Debug.print g.id }\ndef guard :: i64 -> IO<Guard> = \\id -> IO { return Guard { id: id } }\ndef rec f :: i64 -> IO<unit> = \\n -> IO {\n    use! _guard = guard n\n    if n > 0 then return! f (n - 1)\n}",
        "def rec f :: i64 -> own Arc<i64> -> IO<i64> = \\n count -> IO { if n == 0 then return Arc.strong_count (ref count) else return! f (n - 1) (Arc.share (ref count)) }",
    ] {
        let ir = llvm::emit(&analyze(source).unwrap(), llvm::Entry::Library).unwrap();
        let (_, body) = thunk_body(&ir, "f");
        assert!(!body.contains("br label %loop"), "{source}\n{body}");
        assert!(body.contains("@tz.fn.Main.f("), "{source}\n{body}");
    }
}

/// PR66: a worker that is specialized for a function value borrows it from its caller, which drops
/// it after the call. Each round of the loop passes that value on as it is: a clone would belong to
/// no round and leak, and a call per round would not fit 200,000 rounds in 1 MiB of WASM stack.
#[test]
fn io_loops_pass_function_values_on_without_a_clone() {
    use tsuzuri::driver::{Target, TestOptions, run_tests};
    let source = r#"
record Step { name: string, apply: i64 -> i64 }
def adder :: own [i64] -> (i64 -> i64) = \values -> \x -> x + values[0] + values[1]
def rec applied :: i64 -> own (i64 -> i64) -> i64 -> IO<i64> = \n step acc -> IO {
    if n == 0 then return acc else return! applied (n - 1) step (step acc)
}
def rec carried :: i64 -> own (i64 -> i64) -> IO<i64> = \n step -> IO {
    if n == 0 then return 1 else return! carried (n - 1) step
}
def rec recorded :: i64 -> own Step -> IO<i64> = \n step -> IO {
    if n == 0 then return 2 else return! recorded (n - 1) step
}
def rec between :: i64 -> own (i64 -> i64) -> own string -> own (i64 -> i64) -> i64 -> IO<i64> = \n f text g acc -> IO {
    if n == 0 then return acc + text.length else return! between (n - 1) f text g (g (f acc))
}

test "every block that a loop passes on is freed" =
    let weights = [7i64, 8i64]
    let start = Alloc.snapshot ()
    let! a = applied 200000 (\x -> x + weights[0]) 0
    let! b = applied 1000 (adder [3, 4]) 0
    let! c = carried 200000 (\x -> x + weights[0])
    let! d = recorded 200000 (Step { name: strdup (ref "a name that needs a block of its own"), apply: \x -> x + weights[1] })
    let! e = between 1000 (\x -> x + weights[0]) (strdup (ref "a text that needs a block of its own")) (adder [1, 2]) 0
    let used = Alloc.since start
    assert (a == 1400000 && b == 7000 && c == 1 && d == 2 && e == 10036)
    assert (used.allocs == used.frees)
"#;
    let module = analyze(source).unwrap_or_else(|error| panic!("{error:?}"));
    for target in [Target::Native, Target::Wasm32] {
        for optimization in [0, 3] {
            let report = run_tests(
                &module,
                &TestOptions {
                    target,
                    optimization,
                    stack_size: (target == Target::Native).then_some(8 << 20),
                    ..Default::default()
                },
            )
            .unwrap_or_else(|e| panic!("{target:?} -O{optimization}: {}", e.message));
            assert_eq!(report.results.len(), 1);
            assert!(
                report.results[0].failure.is_none(),
                "{target:?} -O{optimization}: {:?}\n{}",
                report.results[0].failure,
                report.results[0].output
            );
        }
    }
}

/// Recursion groups whose functions pass owned values that need a drop, which the callee takes in memory (PR57, PR64): records of
/// 80, 190 and 580 bytes, a tuple, a union and a record of 32 bytes without a drop (a value); a value that is passed on, updated,
/// new in each round, or exchanged with another; a function that also calls itself, and a parameter that is assigned. Each group
/// runs 1,000,000 rounds in the stack of one call. The expected values come from a model of the functions in Python.
const OWNED_RECURSIONS: &str = r#"
record Cargo { a: Vec<i64>, b: Vec<i64>, c: Vec<i64>, n: i64 }
record Wide { a: Vec<i64>, pad: [i64; 20], n: i64 }
record Huge { a: Vec<i64>, pad: [i64; 70], n: i64 }
record Quad { a: i64, b: i64, c: i64, n: i64 }
union Load = Nothing | Carry of Cargo

def cargo :: own i64 -> Cargo = \n -> Cargo { a: Vec.of_array [1], b: Vec.of_array [2], c: Vec.of_array [3], n }
def wide :: own i64 -> Wide = \n -> Wide { a: Vec.of_array [1], pad: FixedArray.init (\i -> i), n }
def huge :: own i64 -> Huge = \n -> Huge { a: Vec.of_array [1], pad: FixedArray.init (\i -> i), n }
def quad :: own i64 -> Quad = \n -> Quad { a: 1, b: 2, c: 3, n }

def rec ping :: i64 -> own Cargo -> i64
def and pong :: i64 -> own Cargo -> i64
fn rec ping n c = if n == 0 then c.n + Vec.len (ref c.a) else pong (n - 1) ({ c with n = c.n + 1 })
and pong n c = if n == 0 then c.n else ping (n - 1) ({ c with n = c.n + 2 })

@inline(never)
def fresh :: own i64 -> Cargo = \k -> cargo k
def rec renew_a :: i64 -> own Cargo -> i64
def and renew_b :: i64 -> own Cargo -> i64
fn rec renew_a n c = if n == 0 then c.n else renew_b (n - 1) (fresh (c.n + 1))
and renew_b n c = if n == 0 then c.n else renew_a (n - 1) (fresh (c.n + 2))

def rec swap_a :: i64 -> own Cargo -> own Cargo -> i64
def and swap_b :: i64 -> own Cargo -> own Cargo -> i64
fn rec swap_a n a b = if n == 0 then a.n * 1000 + b.n else swap_b (n - 1) b ({ a with n = a.n + 1 })
and swap_b n a b = if n == 0 then a.n * 1000 + b.n else swap_a (n - 1) b ({ a with n = a.n + 2 })
def rec keep_a :: i64 -> own Cargo -> i64
def and keep_b :: i64 -> own Cargo -> i64
fn rec keep_a n c = if n == 0 then c.n else keep_b (n - 1) c
and keep_b n c = if n == 0 then c.n + 1 else keep_a (n - 1) c

def rec wide_a :: i64 -> own Wide -> i64
def and wide_b :: i64 -> own Wide -> i64
fn rec wide_a n w = if n == 0 then w.n + w.pad[19] else wide_b (n - 1) ({ w with n = w.n + 1 })
and wide_b n w = if n == 0 then w.n else wide_a (n - 1) ({ w with n = w.n + 3 })
def rec huge_a :: i64 -> own Huge -> i64
def and huge_b :: i64 -> own Huge -> i64
fn rec huge_a n h = if n == 0 then h.n + h.pad[69] else huge_b (n - 1) ({ h with n = h.n + 1 })
and huge_b n h = if n == 0 then h.n else huge_a (n - 1) ({ h with n = h.n + 3 })
def rec quad_a :: i64 -> own Quad -> i64
def and quad_b :: i64 -> own Quad -> i64
fn rec quad_a n q = if n == 0 then q.n + q.c else quad_b (n - 1) ({ q with n = q.n + 1 })
and quad_b n q = if n == 0 then q.n else quad_a (n - 1) ({ q with n = q.n + 3 })
def rec tick :: i64 -> own (Vec<i64> * Vec<i64> * Vec<i64>) -> i64
def and tock :: i64 -> own (Vec<i64> * Vec<i64> * Vec<i64>) -> i64
fn rec tick n t = if n == 0 then 5 else tock (n - 1) t
and tock n t = if n == 0 then 1 else tick (n - 1) t
def rec left :: i64 -> own Load -> i64
def and right :: i64 -> own Load -> i64
fn rec left n l = if n == 0 then 7 else right (n - 1) l
and right n l = if n == 0 then 8 else left (n - 1) l

def rec mix_a :: i64 -> own Cargo -> i64
def and mix_b :: i64 -> own Cargo -> i64
fn rec mix_a n c = if n == 0 then c.n elif n % 3 == 0 then mix_a (n - 1) ({ c with n = c.n + 1 }) else mix_b (n - 1) ({ c with n = c.n + 10 })
and mix_b n c = if n == 0 then c.n + 1000 else mix_a (n - 1) ({ c with n = c.n + 100 })
def rec mut_a :: i64 -> own Cargo -> i64 = \n mut c ->
    c = { c with n = c.n + 1 }
    if n == 0 then c.n else mut_b (n - 1) c
def and mut_b :: i64 -> own Cargo -> i64 = \n mut c ->
    c = { c with n = c.n * 2 % 1000003 }
    if n == 0 then c.n else mut_a (n - 1) c

def balanced :: own string -> own i64 -> own (unit -> i64) -> unit = \name expected scenario ->
    let start = Alloc.snapshot ()
    let value = scenario ()
    let used = Alloc.since start
    if value != expected || used.allocs != used.frees then
        Debug.print $"{name}: value {value}/{expected} allocs {used.allocs} frees {used.frees}"
    assert (value == expected && used.allocs == used.frees)

test "mutual tail calls that pass owned values in memory run in constant stack" =
    balanced "ping" 1500001 (\() -> ping 1000000 (cargo 0))
    balanced "renew" 1500000 (\() -> renew_a 1000000 (cargo 0))
    balanced "swap" 501000000 (\() -> swap_a 1000000 (cargo 0) (cargo 0))
    balanced "keep" 1 (\() -> keep_a 1000001 (cargo 0))
    balanced "wide" 2000019 (\() -> wide_a 1000000 (wide 0))
    balanced "huge" 2000069 (\() -> huge_a 1000000 (huge 0))
    balanced "quad" 2000003 (\() -> quad_a 1000000 (quad 0))
    balanced "tick" 5 (\() -> tick 1000000 (Vec.of_array [1], Vec.of_array [2], Vec.of_array [3]))
    balanced "tock" 1 (\() -> tick 1000001 (Vec.of_array [1], Vec.of_array [2], Vec.of_array [3]))
    balanced "left" 7 (\() -> left 1000000 (Carry (cargo 0)))
    balanced "right" 8 (\() -> left 1000001 (Carry (cargo 0)))
    balanced "mix" 37000072 (\() -> mix_a 1000000 (cargo 0))
    balanced "mut" 1000001 (\() -> mut_a 1000000 (cargo 0))
"#;

/// The functions of `OWNED_RECURSIONS` with the one that they call at their end, and the arguments that they pass in memory.
const OWNED_CALLS: [(&str, &str, &str); 22] = [
    ("ping", "pong", "ptr %arg1"),
    ("pong", "ping", "ptr %arg1"),
    ("renew_a", "renew_b", "ptr %arg1"),
    ("renew_b", "renew_a", "ptr %arg1"),
    ("swap_a", "swap_b", "ptr %arg1, ptr %arg2"),
    ("swap_b", "swap_a", "ptr %arg1, ptr %arg2"),
    ("keep_a", "keep_b", "ptr %arg1"),
    ("keep_b", "keep_a", "ptr %arg1"),
    ("wide_a", "wide_b", "ptr %arg1"),
    ("wide_b", "wide_a", "ptr %arg1"),
    ("huge_a", "huge_b", "ptr %arg1"),
    ("huge_b", "huge_a", "ptr %arg1"),
    ("quad_a", "quad_b", "%tz.record.Main.Quad %v"),
    ("quad_b", "quad_a", "%tz.record.Main.Quad %v"),
    ("tick", "tock", "ptr %arg1"),
    ("tock", "tick", "ptr %arg1"),
    ("left", "right", "ptr %arg1"),
    ("right", "left", "ptr %arg1"),
    ("mix_a", "mix_b", "ptr %arg1"),
    ("mix_b", "mix_a", "ptr %arg1"),
    ("mut_a", "mut_b", "ptr %arg1"),
    ("mut_b", "mut_a", "ptr %arg1"),
];

/// A callee that takes an owned value in memory gets the memory that the caller got its own parameter in: the caller of the caller
/// keeps that until the chain returns, unlike the frame that the `musttail` call takes away. The value that the function builds
/// goes there once the old one is dropped; a parameter that is passed on as it is stays.
#[test]
fn mutual_tail_calls_pass_an_owned_value_in_the_memory_of_the_parameter() {
    let ir = native(OWNED_RECURSIONS);
    for (name, callee, passed) in OWNED_CALLS {
        let body = definition(&ir, name);
        let found = musttail_lines(&body);
        assert_eq!(found.len(), 1, "{name}\n{body}");
        let (line, next) = &found[0];
        let call = format!("musttail call fastcc i64 @tz.fn.Main.{callee}(i64 ");
        // The record of 32 bytes is a value, which a callee takes as it is.
        let ends = if passed.starts_with("ptr") {
            line.trim_end().ends_with(&format!("{passed})"))
        } else {
            line.contains(passed)
        };
        assert!(line.contains(&call) && ends, "{name}\n{body}");
        assert_eq!(next.trim(), format!("ret i64 {}", defined(line)), "{name}");
        // The group has no ordinary call besides: the stack does not grow.
        let ordinary = format!("call fastcc i64 @tz.fn.Main.{callee}(");
        assert!(
            body.lines()
                .all(|line| !line.contains(&ordinary) || line.contains("musttail")),
            "{name}\n{body}"
        );
    }
    let position = |body: &str, text: &str| body.lines().position(|line| line.contains(text));
    let last = |body: &str, text: &str| {
        body.lines()
            .enumerate()
            .filter(|(_, line)| line.contains(text))
            .map(|(index, _)| index)
            .last()
    };
    // A record that is new in each round is built, the old one dropped, and the new one stored where the old one was.
    let body = definition(&ir, "renew_a");
    let store = position(&body, "store %tz.record.Main.Cargo %v").unwrap();
    let call = position(&body, "musttail call").unwrap();
    assert!(
        last(&body, "call void @tz.free(").unwrap() < store && store < call,
        "{body}"
    );
    assert!(
        body.lines().nth(store).unwrap().ends_with("ptr %arg1"),
        "{body}"
    );
    // Two values that change places are both read before either is written.
    let body = definition(&ir, "swap_b");
    let first = position(&body, "store %tz.record.Main.Cargo %v").unwrap();
    assert!(
        last(&body, "load %tz.record.Main.Cargo").unwrap() < first,
        "{body}"
    );
    for text in ["ptr %arg1", "ptr %arg2"] {
        assert!(
            body.lines().any(
                |line| line.contains("store %tz.record.Main.Cargo %v") && line.ends_with(text)
            ),
            "{body}"
        );
    }
    // What is passed on as it is has no copy: the old value is not dropped, and nothing is stored.
    for name in ["keep_a", "tick", "left"] {
        let body = definition(&ir, name);
        assert!(
            !body.contains("store %tz.record")
                && !body.contains("store { %tz.vec")
                && !body.contains("store %\"tz.union")
                && !body.contains("@llvm.memcpy"),
            "{name}\n{body}"
        );
    }
}

#[test]
fn mutual_tail_calls_that_pass_owned_values_in_memory_run_in_constant_stack() {
    use tsuzuri::driver::{Backend, Target, TestOptions, run_tests};

    let module = analyze(OWNED_RECURSIONS).unwrap();
    let mut runs = vec![(Backend::Llvm, 0), (Backend::Llvm, 3)];
    if cfg!(any(target_os = "macos", target_os = "linux")) {
        runs.push((Backend::Fast, 0));
    }
    for (backend, optimization) in runs {
        let report = run_tests(
            &module,
            &TestOptions {
                target: Target::Native,
                optimization,
                backend,
                stack_size: Some(8 << 20),
                ..Default::default()
            },
        )
        .unwrap_or_else(|e| panic!("{backend:?} -O{optimization}: {}", e.message));
        assert_eq!(report.results.len(), 1);
        assert!(
            report.results[0].failure.is_none(),
            "{backend:?} -O{optimization}: {:?}\n{}",
            report.results[0].failure,
            report.results[0].output
        );
    }
}

/// The functions of a recursion drop what they own before the call that ends them, and an owned record is a value that they own:
/// the drops of `bounce 3` come in the order of the rounds, which a call that returns here would reverse.
#[test]
fn an_owned_record_is_dropped_before_the_guaranteed_tail_call() {
    use tsuzuri::driver::{Target, TestOptions, run_tests};

    let source = r#"
record Token { digit: i64, log: Arc<Atomic<i64>> }
instance Drop<Token> {
    fn drop token =
        let log = Arc.get (ref token.log)
        Atomic.store log (Atomic.load log * 10 + token.digit)
}
record Cell { tokens: Vec<Token>, spare: Vec<i64>, more: Vec<i64>, id: i64, log: Arc<Atomic<i64>> }
def cell :: own Arc<Atomic<i64>> -> own i64 -> Cell = \log id ->
    Cell { tokens: Vec.push_owned (Token { digit: id, log: Arc.share (ref log) }) (Vec.empty()), spare: Vec.empty(), more: Vec.empty(), id, log }

def rec bounce :: i64 -> own Cell -> i64
def and rebound :: i64 -> own Cell -> i64
fn rec bounce n c = if n == 0 then c.id else rebound (n - 1) (cell (Arc.share (ref c.log)) (c.id + 1))
and rebound n c = if n == 0 then c.id else bounce (n - 1) (cell (Arc.share (ref c.log)) (c.id + 1))

test "the record of a round is dropped before the next round runs" =
    let log = Arc.new (Atomic.create 0)
    let last = bounce 3 (cell (Arc.share (ref log)) 1)
    // Cell 1 drops before round 2 runs, and so on; the last cell drops where the last round returns.
    assert (last == 4 && Atomic.load (Arc.get (ref log)) == 1234)
"#;
    let module = analyze(source).unwrap();
    for optimization in [0, 3] {
        let report = run_tests(
            &module,
            &TestOptions {
                target: Target::Native,
                optimization,
                stack_size: Some(8 << 20),
                ..Default::default()
            },
        )
        .unwrap_or_else(|e| panic!("-O{optimization}: {}", e.message));
        assert_eq!(report.results.len(), 1);
        assert!(
            report.results[0].failure.is_none(),
            "-O{optimization}: {:?}\n{}",
            report.results[0].failure,
            report.results[0].output
        );
    }
}

/// PR64: a self tail call passes on the argument that comes back in the storage of the caller by
/// leaving it where it is. The loop of a function shaped like `scan_fp` of `benchmarks/handoff` reads
/// and writes no whole `Cache`, makes no `phi` of one, and runs 100,000 rounds, of a state that comes
/// back and of a pair that trades places, in constant stack.
#[test]
fn pr64_self_tail_recursion_over_an_in_place_state_runs_100k_rounds_in_constant_stack() {
    use tsuzuri::driver::{Target, TestOptions, run_tests};

    let source = r#"
record Cache { fwd: Vec<i64>, rev: Vec<i64>, hits: Vec<i64>, misses: Vec<i64>, work: Vec<i64>, count: i64 }

def new_cache :: i64 -> Cache
fn new_cache k = Cache { fwd: Vec.of_array [k], rev: Vec.empty(), hits: Vec.empty(), misses: Vec.empty(), work: Vec.empty(), count: 0 }

@inline(never)
def find :: own i64 -> own Cache -> (i64 * Cache)
fn find n c = (n % 3, { c with count = c.count + 1 })

def rec scan :: own i64 -> own i64 -> own Cache -> (i64 * Cache)
fn rec scan n total c =
    if n <= 0 then (total, c)
    else
        let (hit, c1) = find n c
        scan (n - 1) (total + hit) c1

@inline(never)
def trade :: own Cache -> own Cache -> (Cache * Cache)
fn trade a b = (b, a)

def rec swap_rounds :: own i64 -> own Cache -> own Cache -> (Cache * Cache)
fn rec swap_rounds n a b =
    if n <= 0 then (a, b)
    else
        let (c, d) = trade a b
        swap_rounds (n - 1) c d

test "100k rounds of a state that comes back, and of a pair that trades places, run in O(1) stack" =
    // The hits are n % 3 for n = 100000 down to 1: 33,333 groups of 1 + 2 + 0, and the last 1.
    let (total, c) = scan 100000 0 (new_cache 5)
    assert (total == 100000 && c.count == 100000 && c.fwd[0] == 5)
    let (p, q) = swap_rounds 100000 (new_cache 1) (new_cache 2)
    assert (p.fwd[0] == 1 && q.fwd[0] == 2)
    let (p, q) = swap_rounds 100001 (new_cache 1) (new_cache 2)
    assert (p.fwd[0] == 2 && q.fwd[0] == 1)
"#;
    let module = analyze(source).unwrap();
    for wasm in [false, true] {
        let ir = llvm::emit_target(&module, llvm::Entry::Library, wasm).unwrap();
        let scan = definition(&ir, "scan");
        assert!(scan.contains("br label %loop"), "wasm={wasm}\n{scan}");
        assert!(!scan.contains("@tz.fn.Main.scan("), "wasm={wasm}\n{scan}");
        // The state is in the storage of the caller in every round: no `phi`, no copy.
        let cache = "%tz.record.Main.Cache";
        assert!(
            !scan.contains(&format!("= phi {cache}")) && !scan.contains(" = phi ptr [ %arg2"),
            "wasm={wasm}\n{scan}"
        );
        assert!(
            !scan.contains(&format!("= load {cache}"))
                && !scan.contains(&format!("store {cache}"))
                && !scan.contains("@llvm.memcpy"),
            "wasm={wasm}\n{scan}"
        );
        assert!(
            scan.contains("@tz.fn.Main.find(i64 "),
            "wasm={wasm}\n{scan}"
        );
        assert!(scan.contains(", ptr %arg2)"), "wasm={wasm}\n{scan}");
        let swap = definition(&ir, "swap_rounds");
        assert!(swap.contains("br label %loop"), "wasm={wasm}\n{swap}");
        assert!(
            !swap.contains("@tz.fn.Main.swap_rounds("),
            "wasm={wasm}\n{swap}"
        );
    }
    for target in [Target::Native, Target::Wasm32] {
        for optimization in [0, 3] {
            let report = run_tests(
                &module,
                &TestOptions {
                    target,
                    optimization,
                    stack_size: (target == Target::Native).then_some(8 << 20),
                    ..Default::default()
                },
            )
            .unwrap_or_else(|e| panic!("{target:?} -O{optimization}: {}", e.message));
            assert_eq!(report.results.len(), 1);
            assert!(
                report.results[0].failure.is_none(),
                "{target:?} -O{optimization}: {:?}\n{}",
                report.results[0].failure,
                report.results[0].output
            );
        }
    }
}

#[test]
fn pr69_function_carriers_exclusive_borrows_reslices_and_short_circuit_loop() {
    use tsuzuri::driver::{Target, TestOptions, run_tests};

    // Looping IR shapes for PR69 Phase 4 (rule 4) and Phase 5 (rules 5, 6, && / ||).
    for (label, source) in [
        (
            "function value parameter",
            "def rec f :: own (i64 -> i64 -> i64) -> own i64 -> own i64 -> i64\nfn rec f step acc n = if n == 0 then acc else f step (step acc n) (n - 1)",
        ),
        (
            "record of function values",
            "record Ops { step: i64 -> i64 -> i64 }\ndef rec f :: own Ops -> own i64 -> own i64 -> i64\nfn rec f ops acc n = if n == 0 then acc else f ops (ops.step acc n) (n - 1)",
        ),
        (
            "tuple of function value",
            "def rec f :: own ((i64 -> i64 -> i64) * i64) -> own i64 -> own i64 -> i64\nfn rec f pair acc n = if n == 0 then acc else { let (step, k) = pair; f pair (step acc (n + k)) (n - 1) }",
        ),
        (
            "fixed array of function values",
            "def rec f :: own [i64 -> i64; 1] -> own i64 -> own i64 -> i64\nfn rec f steps acc n = if n == 0 then acc else f steps (acc + (steps[0] n)) (n - 1)",
        ),
        (
            "shared ref to function value",
            "def rec f :: ref (i64 -> i64 -> i64) -> own i64 -> own i64 -> i64\nfn rec f step acc n = if n == 0 then acc else f step ((deref step) acc n) (n - 1)",
        ),
        (
            "and / or right-hand side",
            "def rec f :: ref [i64] -> own i64 -> own i64 -> bool\nfn rec f xs i limit = i >= xs.length || (xs[i] < limit && f xs (i + 1) limit)",
        ),
    ] {
        let body = function_ir(source, "f");
        assert!(body.contains("br label %loop"), "{label}\n{body}");
        assert!(!body.contains("@tz.fn.Main.f("), "{label}\n{body}");
    }

    // Sound fallbacks that must stay ordinary calls.
    for (label, source) in [
        (
            "different function value passed",
            "def rec f :: own (i64 -> i64) -> own (i64 -> i64) -> own i64 -> i64\nfn rec f a b n = if n == 0 then a 0 else f b a (n - 1)",
        ),
        (
            "function value with borrowing parameter",
            "def rec f :: own (ref i64 -> i64) -> own i64 -> i64\nfn rec f g n = if n == 0 then g (ref n) else f g (n - 1)",
        ),
        (
            "mutable function value parameter",
            "def rec f :: own (i64 -> i64) -> own (i64 -> i64) -> own i64 -> i64\nfn rec f mut g h n = if n == 0 then g 0 else { g = h; f g h (n - 1) }",
        ),
        (
            "exclusive ref to borrowing value",
            "def rec f :: ref mut (ref i64) -> own i64 -> i64\nfn rec f p n = if n == 0 then deref (deref p) else f p (n - 1)",
        ),
    ] {
        let body = function_ir(source, "f");
        assert!(
            body.contains("call fastcc i64 @tz.fn.Main.f("),
            "{label}\n{body}"
        );
        assert_eq!(body.matches("br label %loop").count(), 0, "{label}\n{body}");
    }

    // Constant-stack execution at depth 1,000,000 (Native & wasm32, -O0 & -O3) plus
    // sibling consumption of a forwarded closure value with live == 0.
    let runtime = r#"
record Ops { step: i64 -> i64 -> i64 }

def rec hof :: own (i64 -> i64 -> i64) -> own i64 -> own i64 -> i64
fn rec hof step acc n =
    if n == 0 then acc else hof step (step acc n) (n - 1)

def rec rec_ops :: own Ops -> own i64 -> own i64 -> i64
fn rec rec_ops ops acc n =
    if n == 0 then acc else rec_ops ops (ops.step acc n) (n - 1)

def rec ref_fn :: ref (i64 -> i64 -> i64) -> own i64 -> own i64 -> i64
fn rec ref_fn step acc n =
    if n == 0 then acc else ref_fn step ((deref step) acc n) (n - 1)

def rec bump :: ref mut i64 -> own i64 -> i64
fn rec bump value n =
    if n == 0 then deref value
    else
        deref value = deref value + 1
        bump value (n - 1)

def rec slice_sum :: ref [i64] -> own i64 -> i64
fn rec slice_sum values acc =
    if values.length == 0 then acc
    else slice_sum (ref values[1..<values.length]) (acc + values[0])

def rec all_small :: ref [i64] -> own i64 -> own i64 -> bool
fn rec all_small xs i limit =
    i >= xs.length || (xs[i] < limit && all_small xs (i + 1) limit)

def consume :: own (i64 -> i64) -> i64 -> i64
fn consume f x = f x

def rec consume_fwd :: own (i64 -> i64) -> own i64 -> own i64 -> i64
fn rec consume_fwd f acc n =
    if n == 0 then acc else consume_fwd f (acc + consume f n) (n - 1)

def make_ops :: own i64 -> Ops
fn make_ops bias = Ops { step: \a b -> a + 1 + bias }

def make_adder :: own i64 -> (i64 -> i64)
fn make_adder bias = \x -> x + bias

test "depth 1000000 loops and sibling closure consume keeps live == 0" =
    let n = 1000000
    let ops = make_ops 0
    let step = \a b -> a + 1
    let r1 = hof step 0 n
    let r2 = rec_ops ops 0 n
    let r3 = ref_fn (ref step) 0 n
    let mut counter = 0
    let r4 = bump (ref mut counter) n
    let xs = new [i64](n, \_ -> 1)
    let r5 = slice_sum (ref xs) 0
    let r6 = all_small (ref xs) 0 2
    let start = Alloc.snapshot ()
    let r7 = consume_fwd (make_adder 1) 0 1000
    let used = Alloc.since start
    Test.is_true (r1 == n && r2 == n && r3 == n && r4 == n && r5 == n && r6 && r7 == 501500 && used.allocs == used.frees)
"#;
    let module = analyze(runtime).unwrap_or_else(|e| panic!("{}: {}", e.code, e.message));
    for target in [Target::Native, Target::Wasm32] {
        for optimization in [0, 3] {
            let report = run_tests(
                &module,
                &TestOptions {
                    target,
                    optimization,
                    stack_size: (target == Target::Native).then_some(8 << 20),
                    ..Default::default()
                },
            )
            .unwrap_or_else(|e| panic!("{target:?} -O{optimization}: {}", e.message));
            assert_eq!(report.results.len(), 1);
            assert!(
                report.results[0].failure.is_none(),
                "{target:?} -O{optimization}: {:?}\n{}",
                report.results[0].failure,
                report.results[0].output
            );
        }
    }
}

#[test]
fn pr69_mutable_reslice_destination_remains_an_ordinary_call() {
    let source = "\
def rec mut_reslice :: ref [i64] -> ref [i64] -> i64 -> i64
fn rec mut_reslice mut xs source n =
    if n == 0 then xs.length
    else mut_reslice (ref source[0..<source.length]) source (n - 1)
0
";
    let body = function_ir(source, "mut_reslice");
    assert!(
        body.contains("call fastcc i64 @tz.fn.Main.mut_reslice("),
        "mutable destination reslice must remain an ordinary call:\n{body}"
    );
    assert!(
        !body.contains("br label %loop"),
        "mutable destination reslice must not jump to %loop:\n{body}"
    );
}

// PS02: a `ref [|T|]` parameter that takes a suffix of a lent list is carried by the loop (rule 7),
// and a self call whose result one operation takes (`x + f ..`, `List.cons x (f ..)`,
// `Case (x, f ..)`) jumps to the loop as well.

const PS02_UNIONS: &str = "\
union Chain =
    | End
    | Link of i64 * Chain

union Peano =
    | Zero
    | Succ of Peano

union Tree =
    | Leaf
    | Node of Tree * i64 * Tree
";

#[test]
fn ps02_list_suffix_views_loop_and_other_lists_stay_calls() {
    for (label, source) in [
        (
            "rest of the parameter",
            "def rec f :: ref [|i64|] -> own i64 -> i64\nfn rec f xs acc = match xs with | [||] -> acc | v :: rest -> f (ref rest) (acc + v)",
        ),
        (
            "rest of the rest",
            "def rec f :: ref [|i64|] -> own i64 -> i64\nfn rec f xs acc = match xs with | a :: b :: rest -> f (ref rest) (acc + a * b) | a :: _ -> acc + a | [||] -> acc",
        ),
    ] {
        let body = function_ir(source, "f");
        assert!(body.contains("br label %loop"), "{label}\n{body}");
        assert!(!body.contains("@tz.fn.Main.f("), "{label}\n{body}");
        let entry = body.split("loop:").next().unwrap();
        assert!(
            entry.contains("load %tz.list, ptr %arg0"),
            "{label}\n{body}"
        );
        if label == "rest of the parameter" {
            // PS21 (FP-H03): single-element `v :: rest` lowers into a two-level outer-chunk +
            // inner-slice loop with no per-element descriptor-slot stores.
            assert!(
                body.contains("add nuw i64 ") && !body.contains("store %tz.list "),
                "{label}\n{body}"
            );
        } else {
            // The frame holds the descriptor of the suffix: the entry block copies the list that
            // the caller lent into one slot, and the jump writes the suffix there.
            let slot = entry
                .lines()
                .find_map(|line| line.trim().strip_prefix("store %tz.list "))
                .and_then(|stored| stored.split_once(", ptr "))
                .unwrap_or_else(|| panic!("{label}\n{body}"))
                .1;
            let stores = body
                .lines()
                .filter(|line| {
                    line.trim().starts_with("store %tz.list ")
                        && line.ends_with(&format!(", ptr {slot}"))
                })
                .count();
            assert_eq!(stores, 2, "{label}\n{body}");
        }
    }

    // A parameter that the body rebinds and a list that the frame owns keep the ordinary call.
    for (label, source) in [
        (
            "mutable parameter",
            "def rec f :: ref [|i64|] -> own i64 -> i64\nfn rec f mut xs acc = match xs with | [||] -> acc | v :: rest -> f (ref rest) (acc + v)",
        ),
        (
            "list of the frame",
            "def rec f :: ref [|i64|] -> own i64 -> i64\nfn rec f xs acc = match xs with | [||] -> acc | v :: _ -> { let local = List.cons (v - 1) [||]; f (ref local) (acc + v) }",
        ),
    ] {
        let body = function_ir(source, "f");
        assert!(
            body.contains("call fastcc i64 @tz.fn.Main.f("),
            "{label}\n{body}"
        );
        assert!(!body.contains("br label %loop"), "{label}\n{body}");
    }
}

#[test]
fn ps02_wrapped_self_calls_jump_and_order_sensitive_operations_stay_calls() {
    // (label, source, what the entry block stores for the rounds)
    let loops = [
        (
            "add",
            "def rec f :: own i64 -> i64\nfn rec f n = if n == 0 then 0 else n + f (n - 1)".to_owned(),
            "store i64 0, ptr",
        ),
        (
            "multiply",
            "def rec f :: own i64 -> i64\nfn rec f n = if n == 0 then 1 else n * f (n - 1)".to_owned(),
            "store i64 1, ptr",
        ),
        (
            "and",
            "def rec f :: own i64 -> i64\nfn rec f n = if n == 0 then 255 else n & f (n - 1)".to_owned(),
            "store i64 -1, ptr",
        ),
        (
            "or",
            "def rec f :: own i64 -> i64\nfn rec f n = if n == 0 then 0 else n | f (n - 1)".to_owned(),
            "store i64 0, ptr",
        ),
        (
            "xor",
            "def rec f :: own i64 -> i64\nfn rec f n = if n == 0 then 0 else n ^ f (n - 1)".to_owned(),
            "store i64 0, ptr",
        ),
        (
            "call on the left of a literal",
            "def rec f :: own i64 -> i64\nfn rec f n = if n == 0 then 7 else f (n - 1) + 2".to_owned(),
            "store i64 0, ptr",
        ),
        (
            "call on the left of an unchanged local",
            "def rec f :: own i64 -> own i64 -> i64\nfn rec f n k = if n == 0 then 7 else f (n - 1) k + k".to_owned(),
            "store i64 0, ptr",
        ),
        (
            "narrow integer",
            "def rec f :: own i32 -> i32\nfn rec f n = if n == 0 then 0 else n + f (n - 1)".to_owned(),
            "store i32 0, ptr",
        ),
        (
            "Int.min",
            "def rec f :: own i64 -> i64\nfn rec f n = if n == 0 then 42 else Int.min n (f (n - 1))".to_owned(),
            "store i64 9223372036854775807, ptr",
        ),
        (
            "Int.max",
            "def rec f :: own i64 -> i64\nfn rec f n = if n == 0 then 0 else Int.max n (f (n - 1))".to_owned(),
            "store i64 -9223372036854775808, ptr",
        ),
        (
            "Int.max call on left",
            "def rec f :: own i64u -> i64u\nfn rec f n = if n == 0 then 0 else Int.max (f (n - 1)) n".to_owned(),
            "store i64 0, ptr",
        ),
        (
            "owned list",
            "def rec f :: own [|i64|] -> i64\nfn rec f xs = match xs with | [||] -> 0 | v :: rest -> v + f rest".to_owned(),
            "store i64 0, ptr",
        ),
        (
            "lent list",
            "def rec f :: ref [|i64|] -> i64\nfn rec f xs = match xs with | [||] -> 0 | v :: rest -> v + f (ref rest)".to_owned(),
            "store i64 0, ptr",
        ),
        (
            "List.cons",
            "def rec f :: own i64 -> own i64 -> [|i64|]\nfn rec f a b = if a >= b then [||] else List.cons a (f (a + 1) b)".to_owned(),
            "store %tz.vec zeroinitializer, ptr",
        ),
        (
            "constructor field",
            format!(
                "{PS02_UNIONS}def rec f :: own i64 -> Chain\nfn rec f n = if n == 0 then Chain.End else Chain.Link (n, f (n - 1))"
            ),
            "store ptr %",
        ),
        (
            "constructor payload",
            format!(
                "{PS02_UNIONS}def rec f :: own i64 -> Peano\nfn rec f n = if n == 0 then Peano.Zero else Peano.Succ (f (n - 1))"
            ),
            "store ptr %",
        ),
        (
            "constructor fields after the call",
            format!(
                "{PS02_UNIONS}def rec f :: own i64 -> own Tree -> Tree\nfn rec f k t = match t with | Tree.Leaf -> Tree.Node (Tree.Leaf, k, Tree.Leaf) | Tree.Node (l, v, r) -> if k < v then Tree.Node (f k l, v, r) else Tree.Node (l, v, f k r)"
            ),
            "store ptr %",
        ),
    ];
    for (label, source, opened) in &loops {
        let body = function_ir(source, "f");
        assert!(body.contains("br label %loop"), "{label}\n{body}");
        assert!(!body.contains("@tz.fn.Main.f("), "{label}\n{body}");
        let entry = body.split("loop:").next().unwrap();
        assert!(entry.contains(opened), "{label}\n{body}");
    }

    // Operations that cannot be accumulated or deferred keep the ordinary call.
    let calls = [
        (
            "no_alloc floating-point addition",
            "@no_alloc\ndef rec f :: own i64 -> f64\nfn rec f n = if n == 0 then 0.0 else 0.5 + f (n - 1)".to_owned(),
        ),
        (
            "no_alloc checked addition",
            "@no_alloc\ndef rec f :: own i64 -> i64\nfn rec f n = if n == 0 then 0 else @checked (n + f (n - 1))".to_owned(),
        ),
        (
            "subtraction",
            "def rec f :: own i64 -> i64\nfn rec f n = if n == 0 then 0 else n - f (n - 1)".to_owned(),
        ),
        (
            "division",
            "def rec f :: own i64 -> i64\nfn rec f n = if n == 0 then 1 else n / f (n - 1)".to_owned(),
        ),
        (
            "operand evaluated after the call",
            "def g :: i64 -> i64\nfn g x = x ^ (Bits.ushr x 13)\ndef rec f :: own i64 -> i64\nfn rec f n = if n == 0 then 7 else f (n - 1) + g n".to_owned(),
        ),
        (
            "mutable operand after the call",
            "def rec f :: own i64 -> i64\nfn rec f n = { let mut k = n; k = k + 1; if n == 0 then 7 else f (n - 1) + k }".to_owned(),
        ),
        (
            "early return",
            "def rec f :: own i64 -> i64\nfn rec f n =\n    if n < 0 then return 0\n    if n == 0 then 0 else n + f (n - 1)".to_owned(),
        ),
        (
            "field evaluated after the call",
            format!(
                "{PS02_UNIONS}def g :: i64 -> i64\nfn g x = x ^ (Bits.ushr x 13)\ndef rec f :: own i64 -> own Tree -> Tree\nfn rec f k t = match t with | Tree.Leaf -> Tree.Node (Tree.Leaf, k, Tree.Leaf) | Tree.Node (l, v, r) -> Tree.Node (f k l, g v, r)"
            ),
        ),
    ];
    for (label, source) in &calls {
        let body = function_ir(source, "f");
        assert!(body.contains("@tz.fn.Main.f("), "{label}\n{body}");
        assert!(!body.contains("br label %loop"), "{label}\n{body}");
    }

    // One loop applies one operation: of two self calls, and of two operations, one jumps and the
    // other stays a call.
    for (label, source) in [
        (
            "two self calls",
            "def rec f :: own i64 -> i64\nfn rec f n = if n < 2 then n else f (n - 1) + f (n - 2)",
        ),
        (
            "two operations",
            "def rec f :: own i64 -> i64\nfn rec f n = if n == 0 then 1 elif n % 2 == 0 then n + f (n - 1) else n * f (n - 1)",
        ),
    ] {
        let body = function_ir(source, "f");
        assert_eq!(
            body.matches("call fastcc i64 @tz.fn.Main.f(").count(),
            1,
            "{label}\n{body}"
        );
        assert_eq!(body.matches("br label %loop").count(), 2, "{label}\n{body}");
    }

    // A function that makes a guaranteed tail call keeps its prototype and its `musttail` call:
    // its wrapped self call stays a call.
    let ir = native(
        "def rec f :: i64 -> i64
         def and g :: i64 -> i64
         fn rec f n = if n == 0 then 0 else if n % 2 == 0 then g (n - 1) else 1 + f (n - 1)
         and g n = if n == 0 then 1 else f (n - 1)",
    );
    let body = definition(&ir, "f");
    assert_eq!(musttail_lines(&body).len(), 1, "{body}");
    assert!(body.contains("call fastcc i64 @tz.fn.Main.f("), "{body}");
    assert!(!body.contains("br label %loop"), "{body}");
}

/// PS02: a wrapped self call is no tail call, so a function drops what it owns after the call has
/// returned. In a program that can see a drop (an `Arc`, a `Drop` instance), a function that owns a
/// value of such a type, or a function value, keeps the call: the tokens of `plus 3` drop from the
/// innermost call outwards (1, 2, 3) and every round of `owners 3` holds its `Arc`, with and
/// without the overflow report. The expected logs and counts are those of the compiler before the
/// loops. A function of the same program that owns no such value still loops, and a self tail
/// call over a list suffix (rule 7) is a loop that drops the token of a round before the next one.
#[test]
fn ps02_wrapped_self_calls_keep_the_drops_that_the_program_sees() {
    use tsuzuri::driver::{OverflowTests, Target, TestOptions, run_tests};

    let source = [
        PS02_UNIONS,
        r#"
record Token { digit: i64, log: Arc<Atomic<i64>> }
instance Drop<Token> {
    fn drop token =
        let log = Arc.get (ref token.log)
        Atomic.store log (Atomic.load log * 10 + token.digit)
}

def token :: ref Arc<Atomic<i64>> -> own i64 -> Token = \log digit -> Token { digit, log: Arc.share log }

def seen :: ref Arc<Atomic<i64>> -> i64 = \log -> Atomic.load (Arc.get log)

def rec plus :: own i64 -> ref Arc<Atomic<i64>> -> i64
fn rec plus n log =
    if n == 0 then 0
    else
        let held = token log n
        held.digit + plus (n - 1) log

def rec minus :: own i64 -> ref Arc<Atomic<i64>> -> i64
fn rec minus n log =
    if n == 0 then 0
    else
        let held = token log n
        held.digit - minus (n - 1) log

def rec max_held :: own i64 -> ref Arc<Atomic<i64>> -> i64
fn rec max_held n log =
    if n == 0 then 0
    else
        let held = token log n
        Int.max held.digit (max_held (n - 1) log)

def rec min_held :: own i64 -> ref Arc<Atomic<i64>> -> i64
fn rec min_held n log =
    if n == 0 then 99
    else
        let held = token log n
        Int.min held.digit (min_held (n - 1) log)

def rec fplus_held :: own i64 -> ref Arc<Atomic<i64>> -> f64
fn rec fplus_held n log =
    if n == 0 then 0.0
    else
        let held = token log n
        (held.digit as f64) + fplus_held (n - 1) log

def rec heads :: own i64 -> ref Arc<Atomic<i64>> -> [|i64|]
fn rec heads n log =
    if n == 0 then [||]
    else
        let held = token log n
        List.cons held.digit (heads (n - 1) log)

def rec links :: own i64 -> ref Arc<Atomic<i64>> -> Chain
fn rec links n log =
    if n == 0 then Chain.End
    else
        let held = token log n
        Chain.Link (held.digit, links (n - 1) log)

def rec passed :: own i64 -> own Token -> ref Arc<Atomic<i64>> -> i64
fn rec passed n held log =
    if n == 0 then 0 else held.digit + passed (n - 1) (token log (n + 4)) log

def rec owners :: own i64 -> ref Arc<i64> -> i64
fn rec owners n cell =
    if n == 0 then Arc.strong_count cell
    else
        let held = Arc.share cell
        Arc.strong_count (ref held) * 0 + owners (n - 1) cell

def rec applied :: own i64 -> own (i64 -> i64) -> i64
fn rec applied n step = if n == 0 then 0 else step n + applied (n - 1) step

def rec cloned_step :: own i64 -> own (i64 -> i64) -> i64
fn rec cloned_step n step =
    if n == 0 then 0
    else
        let copy = step
        copy n + cloned_step (n - 1) step

def rec map_own :: own (i64 -> i64) -> own [|i64|] -> [|i64|]
fn rec map_own f xs =
    match xs with
    | [||] -> [||]
    | v :: rest -> List.cons (f v) (map_own f rest)

def rec map_ref :: ref (i64 -> i64) -> own [|i64|] -> [|i64|]
fn rec map_ref f xs =
    match xs with
    | [||] -> [||]
    | v :: rest -> List.cons ((deref f) v) (map_ref f rest)

def rec map_curried :: own (i64 -> i64 -> i64) -> own [|i64|] -> [|i64|]
fn rec map_curried f xs =
    match xs with
    | [||] -> [||]
    | v :: rest -> List.cons (f v 1) (map_curried f rest)

def rec fold_digits :: ref [|i64|] -> i64 = \xs -> List.fold (\acc v -> acc * 100 + v) 0 xs

def rec walk :: ref [|i64|] -> own i64 -> ref Arc<Atomic<i64>> -> i64
fn rec walk xs acc log =
    match xs with
    | [||] -> acc
    | v :: rest ->
        let held = token log v
        walk (ref rest) (acc + held.digit) log

def rec xors :: own i64 -> i64
fn rec xors n = if n == 0 then 0 else n ^ xors (n - 1)

def rec range :: own i64 -> own i64 -> [|i64|]
fn rec range a b = if a >= b then [||] else List.cons a (range (a + 1) b)

def rec digits :: own Chain -> own i64 -> i64
fn rec digits c acc =
    match c with
    | Chain.End -> acc
    | Chain.Link (v, rest) -> digits rest (acc * 10 + v)

test "the values of a wrapped self call drop after it has returned" =
    let a = Arc.new (Atomic.create 0)
    let b = Arc.new (Atomic.create 0)
    let c = Arc.new (Atomic.create 0)
    let d = Arc.new (Atomic.create 0)
    let e = Arc.new (Atomic.create 0)
    let f = Arc.new (Atomic.create 0)
    let g = Arc.new (Atomic.create 0)
    let h = Arc.new (Atomic.create 0)
    assert (plus 3 (ref a) == 6 && seen (ref a) == 123)
    assert (minus 3 (ref b) == 2 && seen (ref b) == 123)
    let listed = heads 3 (ref c)
    assert (List.len (ref listed) == 3 && seen (ref c) == 123)
    assert (digits (links 3 (ref d)) 0 == 321 && seen (ref d) == 123)
    assert (passed 3 (token (ref e) 9) (ref e) == 22 && seen (ref e) == 5679)
    assert (max_held 3 (ref f) == 3 && seen (ref f) == 123)
    assert (min_held 3 (ref g) == 1 && seen (ref g) == 123)
    assert (fplus_held 3 (ref h) == 6.0 && seen (ref h) == 123)

test "every round of a wrapped self call owns its Arc" =
    let cell = Arc.new 5
    assert (owners 3 (ref cell) == 4 && Arc.strong_count (ref cell) == 1)
    assert (applied 3 (\v -> v * 2) == 12)
    assert (cloned_step 3 (\v -> v * 2) == 12)

test "forwarded callbacks keep Arc counts and Drop order" =
    let log = Arc.new (Atomic.create 0)
    let cell = Arc.new 10
    let c1 = Arc.share (ref cell)
    let m1 = map_own (\v -> Arc.strong_count (ref c1) * 10 + v) [|1, 2, 3|]
    let after1 = Arc.strong_count (ref cell)
    let c2 = Arc.share (ref cell)
    let cb2 = if after1 > 0 then (\v -> Arc.strong_count (ref c2) * 10 + v) else (\v -> v)
    let m2 = map_own cb2 [|1, 2, 3|]
    let after2 = Arc.strong_count (ref cell)
    let c3 = Arc.share (ref cell)
    let cb3 = if after2 > 0 then (\v -> Arc.strong_count (ref c3) * 10 + v) else (\v -> v)
    let m3 = map_ref (ref cb3) [|1, 2, 3|]
    let after3 = Arc.strong_count (ref cell)
    let c4 = Arc.share (ref cell)
    let cb4 = if after3 > 0 then (\a b -> Arc.strong_count (ref c4) * 10 + a + b) else (\a b -> a + b)
    let m4 = map_curried cb4 [|1, 2, 3|]
    let after4 = Arc.strong_count (ref cell)
    let tok_arc = Arc.new (Token { digit: 9, log: Arc.share (ref log) })
    let log2 = Arc.share (ref log)
    let cb5 = if after4 > 0 then (\v -> {
        let a = Arc.get (ref log2);
        Atomic.store a (Atomic.load a * 10 + v);
        Arc.strong_count (ref tok_arc) * 10 + v
    }) else (\v -> v)
    let s5 = applied 3 cb5
    let log_after5 = seen (ref log)
    assert (fold_digits (ref m1) == 212223 && after1 == 1)
    assert (fold_digits (ref m2) == 212223 && after2 == 1)
    assert (fold_digits (ref m3) == 212223 && after3 == 2)
    assert (fold_digits (ref m4) == 424344 && after4 == 2)
    assert (s5 == 36 && log_after5 == 3219)

test "a self tail call over a list suffix drops before the next round" =
    let log = Arc.new (Atomic.create 0)
    let xs = [|1, 2, 3|]
    assert (walk (ref xs) 0 (ref log) == 6 && seen (ref log) == 123)

test "functions that own no such value loop" =
    let long = range 0 1000000
    assert (xors 1000000 == 1000000 && List.len (ref long) == 1000000)
"#,
    ]
    .concat();
    let ir = native(&source);
    // (function, whether its self call is a jump)
    for (name, jumps) in [
        ("plus", false),
        ("minus", false),
        ("max_held", false),
        ("min_held", false),
        ("fplus_held", false),
        ("heads", false),
        ("links", false),
        ("passed", false),
        ("owners", false),
        // PS30: `applied`, `map_own`, `map_ref`, and `map_curried` only call and forward their
        // `FunctionCarrier` parameter unchanged; `cloned_step` clones it to a local and stays a call.
        ("applied", true),
        ("cloned_step", false),
        ("map_own", true),
        ("map_ref", true),
        ("map_curried", true),
        ("walk", true),
        ("xors", true),
        ("range", true),
    ] {
        let body = definition(&ir, name);
        assert_eq!(body.contains("br label %loop"), jumps, "{name}\n{body}");
        assert_eq!(
            body.contains(&format!("@tz.fn.Main.{name}(")),
            !jumps,
            "{name}\n{body}"
        );
    }

    let module = analyze(&source).unwrap_or_else(|e| panic!("{}: {}", e.code, e.message));
    for target in [Target::Native, Target::Wasm32] {
        for optimization in [0, 3] {
            for reported in [false, true] {
                let overflow = reported.then(|| OverflowTests {
                    fail: true,
                    sources: vec![tsuzuri::overflow::Source {
                        path: "./Main.tz".into(),
                        text: source.clone(),
                        reported: true,
                    }],
                });
                let report = run_tests(
                    &module,
                    &TestOptions {
                        target,
                        optimization,
                        wasm_max_memory: (target == Target::Wasm32).then_some(64 * 1024 * 1024),
                        stack_size: (target == Target::Native).then_some(8 << 20),
                        overflow,
                        ..Default::default()
                    },
                )
                .unwrap_or_else(|e| {
                    panic!(
                        "{target:?} -O{optimization} report {reported}: {}",
                        e.message
                    )
                });
                assert_eq!(report.results.len(), 5);
                for result in &report.results {
                    assert!(
                        result.failure.is_none(),
                        "{target:?} -O{optimization} report {reported} {}: {:?}\n{}",
                        result.case.name,
                        result.failure,
                        result.output
                    );
                }
            }
        }
    }
}

/// PS30: in a `Drop`-observing program, wrapped self-calls that only call and forward an immutable
/// `FunctionCarrier` parameter (`List.cons (f v) (map_rec f rest)`) lower to constant-stack loops
/// completing depth 1,000,000 on native and `wasm32` at `-O0` and `-O3`, whereas functions that
/// clone the callback, read an owned carrier after its argument position, or hold a `Drop` local
/// remain recursive calls.
#[test]
fn ps30_forwarded_callbacks_loop_in_drop_observing_programs() {
    use tsuzuri::driver::{Target, TestOptions, run_tests};

    let source = r#"
record Token { digit: i64, log: Arc<Atomic<i64>> }
instance Drop<Token> {
    fn drop token =
        let log = Arc.get (ref token.log)
        Atomic.store log (Atomic.load log * 10 + token.digit)
}

def rec range :: own i64 -> own i64 -> [|i64|]
fn rec range a b = if a >= b then [||] else List.cons a (range (a + 1) b)

def rec map_rec :: own (i64 -> i64) -> own [|i64|] -> [|i64|]
fn rec map_rec f xs =
    match xs with
    | [||] -> [||]
    | v :: rest -> List.cons (f v) (map_rec f rest)

def rec map_ref :: ref (i64 -> i64) -> own [|i64|] -> [|i64|]
fn rec map_ref f xs =
    match xs with
    | [||] -> [||]
    | v :: rest -> List.cons ((deref f) v) (map_ref f rest)

def rec map_cloned :: own (i64 -> i64) -> own [|i64|] -> [|i64|]
fn rec map_cloned f xs =
    match xs with
    | [||] -> [||]
    | v :: rest ->
        let copy = f
        List.cons (copy v) (map_cloned f rest)

def rec map_with_drop :: own (i64 -> i64) -> own [|i64|] -> ref Arc<Atomic<i64>> -> [|i64|]
fn rec map_with_drop f xs log =
    match xs with
    | [||] -> [||]
    | v :: rest ->
        let held = Token { digit: v, log: Arc.share log }
        List.cons (f held.digit) (map_with_drop f rest log)

def rec own_used_after :: own (i64 -> i64) -> own i64 -> i64
fn rec own_used_after f n =
    if n <= 0 then 0 else 1 + own_used_after f (f n)

def sum :: ref [|i64|] -> i64 = \xs -> List.fold (\acc v -> acc + v) 0 xs

test "forwarded callback map_rec runs depth 1,000,000 in a Drop-observing program" =
    let log = Arc.new (Atomic.create 0)
    let tok = Token { digit: 7, log: Arc.share (ref log) }
    let mapped_own = map_rec (\v -> v * 2) (range 0 1000000)
    let double = \v -> v * 2
    let mapped_ref = map_ref (ref double) (range 0 1000000)
    let small_cloned = map_cloned (\v -> v + 1) [|1, 2, 3|]
    let small_drop = map_with_drop (\v -> v + 1) [|1, 2, 3|] (ref log)
    let after = own_used_after (\v -> v - 1) 3
    assert (List.len (ref mapped_own) == 1000000 && sum (ref mapped_own) == 999999000000)
    assert (List.len (ref mapped_ref) == 1000000 && sum (ref mapped_ref) == 999999000000)
    assert (sum (ref small_cloned) == 9 && sum (ref small_drop) == 9 && after == 3 && tok.digit == 7)
"#;

    let ir = native(source);
    for (name, jumps) in [
        ("map_rec", true),
        ("map_ref", true),
        ("map_cloned", false),
        ("map_with_drop", false),
        ("own_used_after", false),
    ] {
        let body = definition(&ir, name);
        assert_eq!(body.contains("br label %loop"), jumps, "{name}\n{body}");
        assert_eq!(
            body.contains(&format!("@tz.fn.Main.{name}(")),
            !jumps,
            "{name}\n{body}"
        );
    }

    let module = analyze(source).unwrap_or_else(|e| panic!("{}: {}", e.code, e.message));
    for target in [Target::Native, Target::Wasm32] {
        for optimization in [0, 3] {
            let report = run_tests(
                &module,
                &TestOptions {
                    target,
                    optimization,
                    wasm_max_memory: (target == Target::Wasm32).then_some(128 * 1024 * 1024),
                    stack_size: (target == Target::Native).then_some(8 << 20),
                    ..Default::default()
                },
            )
            .unwrap_or_else(|e| panic!("{target:?} -O{optimization}: {}", e.message));
            assert_eq!(report.results.len(), 1);
            assert!(
                report.results[0].failure.is_none(),
                "{target:?} -O{optimization}: {:?}\n{}",
                report.results[0].failure,
                report.results[0].output
            );
        }
    }
}

/// PS25: `Int.min` / `Int.max` accumulate in a zero-allocation slot (Phase 1), and binary float
/// (`f16`/`f32`/`f64`) `+ * - /` and `@checked` integer `+ * - /` record operands into an inline
/// stack buffer spilling to a heap buffer and replay LIFO (Phase 2), skipped for `@no_alloc` and
/// limited-heap WebAssembly (`wasm_limited_heap`).
#[test]
fn ps25_int_minmax_and_order_preserving_deferred_wrapped_self_calls() {
    use tsuzuri::driver::{Target, TestOptions, run_tests};

    let source = r#"
def rec max_i64 :: own i64 -> i64
fn rec max_i64 n = if n == 0 then 0 else Int.max n (max_i64 (n - 1))

def rec min_i64 :: own i64 -> i64
fn rec min_i64 n = if n == 0 then 10000000 else Int.min n (min_i64 (n - 1))

def rec max_u64 :: own i64u -> i64u
fn rec max_u64 n = if n == 0 then 0 else Int.max (max_u64 (n - 1)) n

def rec min_u64 :: own i64u -> i64u
fn rec min_u64 n = if n == 0 then 10000000 else Int.min (min_u64 (n - 1)) n

def rec harmonic :: own i64 -> f64
fn rec harmonic n = if n == 0 then 0.0 else 1.0 / (n as f64) + harmonic (n - 1)

def rec harmonic_f32 :: own i64 -> f32
fn rec harmonic_f32 n = if n == 0 then 0.0f32 else 1.0f32 / (n as f32) + harmonic_f32 (n - 1)

def rec fsub_rec :: own i64 -> f64
fn rec fsub_rec n = if n == 0 then 0.0 else (n as f64) - fsub_rec (n - 1)

def rec fdiv_rec :: own i64 -> f64
fn rec fdiv_rec n = if n == 0 then 1.0 else (n as f64) / fdiv_rec (n - 1)

def rec checked_sum :: ref [|i64|] -> i64
fn rec checked_sum xs =
    match xs with
    | [||] -> 0
    | v :: rest -> @checked (v + checked_sum (ref rest))

def rec checked_count :: own i64 -> i64
fn rec checked_count n = if n == 0 then 0 else @checked (1 + checked_count (n - 1))

def rec checked_sub :: own i64 -> i64
fn rec checked_sub n = if n == 0 then 0 else @checked (n - checked_sub (n - 1))

def rec checked_mul :: own i64 -> i64
fn rec checked_mul n = if n == 0 then 1 else @checked (n * checked_mul (n - 1))

@no_alloc
def rec harmonic_no_alloc :: own i64 -> f64
fn rec harmonic_no_alloc n = if n == 0 then 0.0 else 1.0 / (n as f64) + harmonic_no_alloc (n - 1)

@no_alloc
def rec checked_no_alloc :: own i64 -> i64
fn rec checked_no_alloc n = if n == 0 then 0 else @checked (1 + checked_no_alloc (n - 1))

@no_alloc
def rec max_no_alloc :: own i64 -> i64
fn rec max_no_alloc n = if n == 0 then 0 else Int.max n (max_no_alloc (n - 1))

test "Int.min and Int.max run depth 1,000,000 with zero allocations" =
    let start = Alloc.snapshot ()
    let a = max_i64 1000000
    let b = min_i64 1000000
    let c = max_u64 1000000
    let d = min_u64 1000000
    let e = max_no_alloc 1000000
    let used = Alloc.since start
    assert (a == 1000000 && b == 1 && c == 1000000 && d == 1 && e == 1000000)
    assert (used.allocs == 0 && used.frees == 0)

test "float and checked wrapped self calls preserve exact order and no_alloc" =
    let s1 = Alloc.snapshot ()
    let h10 = harmonic 10
    let h10_na = harmonic_no_alloc 10
    let c10_na = checked_no_alloc 10
    let sub4 = fsub_rec 4
    let div3 = fdiv_rec 3
    let csub4 = checked_sub 4
    let cmul5 = checked_mul 5
    let csum = {
        let late = List.cons 9223372036854775807 (List.cons 1 (List.cons (0 - 1) [||]));
        checked_sum (ref late)
    }
    let u1 = Alloc.since s1
    assert (h10 == h10_na && c10_na == 10 && sub4 == 2.0 && div3 == 1.5 && csub4 == 2 && cmul5 == 120)
    assert (csum == 9223372036854775807)
    // Depth <= 32 uses the inline stack buffer (only `late`'s list chunks allocate and free).
    assert (u1.allocs == u1.frees)
    let s2 = Alloc.snapshot ()
    let h1000 = harmonic 1000
    let h1000_na = harmonic_no_alloc 1000
    let u2 = Alloc.since s2
    assert (h1000 == 7.485470860550343 && h1000 == h1000_na)
    assert (u2.allocs == u2.frees)
"#;

    let module = analyze(source).unwrap_or_else(|e| panic!("{}: {}", e.code, e.message));
    let native_ir = llvm::emit(&module, llvm::Entry::Library).unwrap();
    let wasm_limited_ir = llvm::emit_target(&module, llvm::Entry::Library, true).unwrap();
    let wasm_host_ir = llvm::emit_with_options(
        &module,
        llvm::EmitOptions {
            entry: llvm::Entry::Library,
            wasm: true,
            wasm_simd128: false,
            debug_output: false,
            runtime_objects: false,
            allocator: llvm::Allocator::Host,
            f16: llvm::F16Path::Soft,
        },
    )
    .unwrap();

    // Phase 1 (`Int.min`/`Int.max`): loops with 0 allocations on both native and limited-heap WASM,
    // including `@no_alloc`.
    for name in ["max_i64", "min_i64", "max_u64", "min_u64", "max_no_alloc"] {
        for (label, ir) in [("native", &native_ir), ("wasm_limited", &wasm_limited_ir)] {
            let body = definition(ir, name);
            assert!(body.contains("br label %loop"), "{label} {name}\n{body}");
            assert!(
                !body.contains(&format!("@tz.fn.Main.{name}(")),
                "{label} {name}\n{body}"
            );
            assert!(!body.contains("@tz.alloc("), "{label} {name}\n{body}");
        }
    }

    // Phase 2 (float & `@checked`): loops on native and host-allocator WASM, stays recursive on
    // limited-heap WASM and `@no_alloc`.
    for name in [
        "harmonic",
        "harmonic_f32",
        "fsub_rec",
        "fdiv_rec",
        "checked_sum",
        "checked_count",
        "checked_sub",
        "checked_mul",
    ] {
        for (label, ir) in [("native", &native_ir), ("wasm_host", &wasm_host_ir)] {
            let body = definition(ir, name);
            assert!(body.contains("br label %loop"), "{label} {name}\n{body}");
            assert!(
                !body.contains(&format!("@tz.fn.Main.{name}(")),
                "{label} {name}\n{body}"
            );
        }
        let wasm_body = definition(&wasm_limited_ir, name);
        assert!(
            !wasm_body.contains("br label %loop")
                && wasm_body.contains(&format!("@tz.fn.Main.{name}(")),
            "wasm_limited {name}\n{wasm_body}"
        );
    }
    for name in ["harmonic_no_alloc", "checked_no_alloc"] {
        let body = definition(&native_ir, name);
        assert!(
            !body.contains("br label %loop")
                && body.contains(&format!("@tz.fn.Main.{name}("))
                && !body.contains("@tz.alloc("),
            "no_alloc {name}\n{body}"
        );
    }

    for target in [Target::Native, Target::Wasm32] {
        for optimization in [0, 3] {
            let report = run_tests(
                &module,
                &TestOptions {
                    target,
                    optimization,
                    wasm_max_memory: (target == Target::Wasm32).then_some(64 * 1024 * 1024),
                    stack_size: (target == Target::Native).then_some(8 << 20),
                    ..Default::default()
                },
            )
            .unwrap_or_else(|e| panic!("{target:?} -O{optimization}: {}", e.message));
            assert_eq!(report.results.len(), 2);
            for result in &report.results {
                assert!(
                    result.failure.is_none(),
                    "{target:?} -O{optimization} {}: {:?}\n{}",
                    result.case.name,
                    result.failure,
                    result.output
                );
            }
        }
    }

    // Native depth-1,000,000 float & `@checked` execution plus `@checked` overflow trap with
    // prefix side effects and exact `--trap-info` line.
    let deep_source = r#"
def rec harmonic :: own i64 -> f64
fn rec harmonic n = if n == 0 then 0.0 else 1.0 / (n as f64) + harmonic (n - 1)

def rec checked_count :: own i64 -> i64
fn rec checked_count n = if n == 0 then 0 else @checked (1 + checked_count (n - 1))

def rec checked_spill_overflow :: own i64 -> ref Atomic<i64> -> i64
fn rec checked_spill_overflow n seen =
    if n == 0 then 9223372036854775807
    else
        let _ = Atomic.store seen (Atomic.load seen + 1)
        @checked (1 + checked_spill_overflow (n - 1) seen)

test "native float and checked depth 1,000,000" =
    let start = Alloc.snapshot ()
    let h = harmonic 1000000
    let c = checked_count 1000000
    let used = Alloc.since start
    assert (h > 14.392726 && h < 14.392727 && c == 1000000)
    assert (used.allocs == used.frees && used.allocs > 0)

test "checked overflow after heap spill traps at the checked site" =
    let seen = Atomic.create 0
    let _ = checked_spill_overflow 50 (ref seen)
    assert false
"#;
    let deep_module = analyze(deep_source).unwrap_or_else(|e| panic!("{}: {}", e.code, e.message));
    for optimization in [0, 3] {
        let report = run_tests(
            &deep_module,
            &TestOptions {
                target: Target::Native,
                optimization,
                stack_size: Some(8 << 20),
                trap_sources: vec![("./Main.tz".into(), deep_source.to_owned())],
                ..Default::default()
            },
        )
        .unwrap_or_else(|e| panic!("native -O{optimization}: {}", e.message));
        assert_eq!(report.results.len(), 2);
        assert!(
            report.results[0].failure.is_none(),
            "-O{optimization} deep: {:?}\n{}",
            report.results[0].failure,
            report.results[0].output
        );
        assert!(
            report.results[1].failure.is_some(),
            "-O{optimization} overflow must trap"
        );
        assert!(
            report.results[1].output.contains("OverflowException")
                && report.results[1].output.contains("./Main.tz:13:"),
            "-O{optimization} overflow trap output: {}",
            report.results[1].output
        );
    }
}

/// PS25: bitwise `f16` deferred-replay execution tests against `@no_alloc` recursion across
/// inline/spill depths (32/33/65), rounding-sensitive `+`/`*`/`-`/`/`, `NaN`, and `-0.0` for
/// both `F16Path::Hardware` and `F16Path::Soft`, at `-O0` and `-O3` on native and host-allocator
/// `wasm32`.
#[test]
fn ps25_f16_deferred_replay_bitwise_matches_no_alloc_recursion() {
    use std::process::Command;
    use tsuzuri::driver::{BuildOptions, Emit, OptLevel, Project, Target, TestOptions, run_tests};

    let source = r#"
def f16_bits :: own f16 -> i64
fn f16_bits x =
    let arr = [x]
    let bs = Bytes.as_bytes (ref arr)
    (bs[0] as i64) + (bs[1] as i64) * 256

def small_term :: own i64 -> own i64 -> f16
fn small_term n big_at = if n == big_at then 1.0f16 else 0.00048828125f16

def sub_term :: own i64 -> f16
fn sub_term n = (((n % 7) + 1) as f16) / 3.0f16

def mul_term :: own i64 -> f16
fn mul_term n = if n % 2 == 0 then 1.0009765625f16 else 0.99951171875f16

def div_term :: own i64 -> f16
fn div_term n =
    let num = if n % 3 == 0 then 3.0f16 elif n % 3 == 1 then 5.0f16 else 7.0f16
    num / 4.0f16

def rec f16_add_r :: own i64 -> own i64 -> own f16 -> f16
fn rec f16_add_r n big_at base =
    if n == 0 then base else small_term n big_at + f16_add_r (n - 1) big_at base

@no_alloc
def rec f16_add_r_ref :: own i64 -> own i64 -> own f16 -> f16
fn rec f16_add_r_ref n big_at base =
    if n == 0 then base else small_term n big_at + f16_add_r_ref (n - 1) big_at base

def rec f16_add_l :: own i64 -> own i64 -> own f16 -> f16
fn rec f16_add_l n big_at base =
    if n == 0 then base
    else
        let t = small_term n big_at
        f16_add_l (n - 1) big_at base + t

@no_alloc
def rec f16_add_l_ref :: own i64 -> own i64 -> own f16 -> f16
fn rec f16_add_l_ref n big_at base =
    if n == 0 then base
    else
        let t = small_term n big_at
        f16_add_l_ref (n - 1) big_at base + t

def rec f16_sub_r :: own i64 -> own f16 -> f16
fn rec f16_sub_r n base =
    if n == 0 then base else sub_term n - f16_sub_r (n - 1) base

@no_alloc
def rec f16_sub_r_ref :: own i64 -> own f16 -> f16
fn rec f16_sub_r_ref n base =
    if n == 0 then base else sub_term n - f16_sub_r_ref (n - 1) base

def rec f16_sub_l :: own i64 -> own f16 -> f16
fn rec f16_sub_l n base =
    if n == 0 then base
    else
        let t = sub_term n
        f16_sub_l (n - 1) base - t

@no_alloc
def rec f16_sub_l_ref :: own i64 -> own f16 -> f16
fn rec f16_sub_l_ref n base =
    if n == 0 then base
    else
        let t = sub_term n
        f16_sub_l_ref (n - 1) base - t

def rec f16_mul_r :: own i64 -> own f16 -> f16
fn rec f16_mul_r n base =
    if n == 0 then base else mul_term n * f16_mul_r (n - 1) base

@no_alloc
def rec f16_mul_r_ref :: own i64 -> own f16 -> f16
fn rec f16_mul_r_ref n base =
    if n == 0 then base else mul_term n * f16_mul_r_ref (n - 1) base

def rec f16_div_r :: own i64 -> own f16 -> f16
fn rec f16_div_r n base =
    if n == 0 then base else div_term n / f16_div_r (n - 1) base

@no_alloc
def rec f16_div_r_ref :: own i64 -> own f16 -> f16
fn rec f16_div_r_ref n base =
    if n == 0 then base else div_term n / f16_div_r_ref (n - 1) base

def rec f16_div_l :: own i64 -> own f16 -> f16
fn rec f16_div_l n base =
    if n == 0 then base
    else
        let t = div_term n
        f16_div_l (n - 1) base / t

@no_alloc
def rec f16_div_l_ref :: own i64 -> own f16 -> f16
fn rec f16_div_l_ref n base =
    if n == 0 then base
    else
        let t = div_term n
        f16_div_l_ref (n - 1) base / t

def rec f16_neg_zero_add :: own i64 -> own f16 -> f16
fn rec f16_neg_zero_add n base =
    if n == 0 then base else (-0.0f16) + f16_neg_zero_add (n - 1) base

@no_alloc
def rec f16_neg_zero_add_ref :: own i64 -> own f16 -> f16
fn rec f16_neg_zero_add_ref n base =
    if n == 0 then base else (-0.0f16) + f16_neg_zero_add_ref (n - 1) base

export def check_all :: own i64 -> i64
fn check_all _ =
    let pzero = 0.0f16
    let nzero = -0.0f16
    let pnan = 0.0f16 / 0.0f16
    let nnan = -0.0f16 / 0.0f16
    assert (f16_bits pzero == 0 && f16_bits nzero == 32768)
    assert (f16_bits pnan == 32256 && f16_bits nnan == 65024)

    // Rounding-order sensitivity check: placing 1.0f16 at depth 33 vs depth 1 yields different bits.
    assert (f16_bits (f16_add_r 33 33 pzero) != f16_bits (f16_add_r 33 1 pzero))

    let depths = [0i64, 1, 32, 33, 65]
    let bases = [pzero, nzero, 1.0f16, -1.5f16, pnan, nnan]
    for d in depths do
        for b in bases do
            assert (f16_bits (f16_add_r d d b) == f16_bits (f16_add_r_ref d d b))
            assert (f16_bits (f16_add_r d 1 b) == f16_bits (f16_add_r_ref d 1 b))
            assert (f16_bits (f16_add_l d d b) == f16_bits (f16_add_l_ref d d b))
            assert (f16_bits (f16_sub_r d b) == f16_bits (f16_sub_r_ref d b))
            assert (f16_bits (f16_sub_l d b) == f16_bits (f16_sub_l_ref d b))
            assert (f16_bits (f16_mul_r d b) == f16_bits (f16_mul_r_ref d b))
            assert (f16_bits (f16_div_r d b) == f16_bits (f16_div_r_ref d b))
            assert (f16_bits (f16_div_l d b) == f16_bits (f16_div_l_ref d b))
            assert (f16_bits (f16_neg_zero_add d b) == f16_bits (f16_neg_zero_add_ref d b))
    // Signed-zero preservation across inline (32) and spill (33) boundaries.
    assert (f16_bits (f16_neg_zero_add 32 nzero) == 32768)
    assert (f16_bits (f16_neg_zero_add 33 nzero) == 32768)
    assert (f16_bits (f16_neg_zero_add 32 pzero) == 0)
    assert (f16_bits (f16_neg_zero_add 33 pzero) == 0)
    1

test "f16 deferred replay matches @no_alloc recursion bitwise" =
    assert (check_all 0 == 1)
"#;

    let module = analyze(source).unwrap_or_else(|e| panic!("{}: {}", e.code, e.message));

    // 1. IR checks for F16Path::Hardware, F16Path::Soft, and host-allocator WASM.
    let hw_ir = llvm::emit_with_options(
        &module,
        llvm::EmitOptions {
            entry: llvm::Entry::Library,
            wasm: false,
            wasm_simd128: false,
            debug_output: false,
            runtime_objects: false,
            allocator: llvm::Allocator::System,
            f16: llvm::F16Path::Hardware,
        },
    )
    .unwrap();
    let soft_ir = llvm::emit_with_options(
        &module,
        llvm::EmitOptions {
            entry: llvm::Entry::Library,
            wasm: false,
            wasm_simd128: false,
            debug_output: false,
            runtime_objects: false,
            allocator: llvm::Allocator::System,
            f16: llvm::F16Path::Soft,
        },
    )
    .unwrap();
    let wasm_host_ir = llvm::emit_with_options(
        &module,
        llvm::EmitOptions {
            entry: llvm::Entry::Library,
            wasm: true,
            wasm_simd128: false,
            debug_output: false,
            runtime_objects: false,
            allocator: llvm::Allocator::Host,
            f16: llvm::F16Path::Soft,
        },
    )
    .unwrap();

    for (name, hw_insn) in [
        ("f16_add_r", "fadd half"),
        ("f16_add_l", "fadd half"),
        ("f16_sub_r", "fsub half"),
        ("f16_sub_l", "fsub half"),
        ("f16_mul_r", "fmul half"),
        ("f16_div_r", "fdiv half"),
        ("f16_div_l", "fdiv half"),
        ("f16_neg_zero_add", "fadd half"),
    ] {
        let hw_body = definition(&hw_ir, name);
        assert!(
            hw_body.contains("br label %loop")
                && !hw_body.contains(&format!("@tz.fn.Main.{name}("))
                && hw_body.contains(hw_insn)
                && !hw_body.contains("@tsuzuri_soft_op"),
            "hardware {name}:\n{hw_body}"
        );
        for (label, ir) in [("soft", &soft_ir), ("wasm_host", &wasm_host_ir)] {
            let body = definition(ir, name);
            assert!(
                body.contains("br label %loop")
                    && !body.contains(&format!("@tz.fn.Main.{name}("))
                    && body.contains("call void @tsuzuri_soft_op")
                    && !body.contains(hw_insn),
                "{label} {name}:\n{body}"
            );
        }
        let ref_name = format!("{name}_ref");
        let ref_body = definition(&hw_ir, &ref_name);
        assert!(
            !ref_body.contains("br label %loop")
                && ref_body.contains(&format!("@tz.fn.Main.{ref_name}("))
                && !ref_body.contains("@tz.alloc("),
            "no_alloc {ref_name}:\n{ref_body}"
        );
    }

    // 2. Native execution via `run_tests` at -O0 and -O3 (exercises Hardware on AArch64 /
    // AVX512-FP16 hosts, Soft on generic x86-64).
    for optimization in [0, 3] {
        let report = run_tests(
            &module,
            &TestOptions {
                target: Target::Native,
                optimization,
                ..Default::default()
            },
        )
        .unwrap_or_else(|e| panic!("native -O{optimization}: {}", e.message));
        assert_eq!(report.results.len(), 1);
        assert!(
            report.results[0].failure.is_none(),
            "native -O{optimization}: {:?}\n{}",
            report.results[0].failure,
            report.results[0].output
        );
    }

    // 3. Native `F16Path::Soft` execution at -O0 and -O3 (so AArch64 hosts also execute the
    // software fallback path natively, not only the hardware `half` path).
    let scratch_root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("target/scratch/ps25-f16-defer")
        .join(format!("{}", std::process::id()));
    std::fs::create_dir_all(&scratch_root).unwrap();
    let clang = std::env::var_os("TSUZURI_CLANG").unwrap_or_else(|| "clang".into());
    let harness = r#"#include <stdint.h>
extern int64_t tz_check_all(int64_t);
int main(void) { return tz_check_all(0) == 1 ? 0 : 1; }
"#;
    let ll_path = scratch_root.join("soft.ll");
    let c_path = scratch_root.join("main.c");
    std::fs::write(&ll_path, &soft_ir).unwrap();
    std::fs::write(&c_path, harness).unwrap();
    for opt in ["-O0", "-O3"] {
        let bin_path = scratch_root.join(format!(
            "check_soft_{}{}",
            opt.trim_start_matches('-'),
            if cfg!(windows) { ".exe" } else { "" }
        ));
        let mut cmd = Command::new(&clang);
        cmd.args(["-Wno-override-module", opt])
            .arg(&ll_path)
            .arg(&c_path);
        if cfg!(windows) {
            cmd.arg(concat!(env!("CARGO_MANIFEST_DIR"), "/src/runtime/wasm.ll"));
        }
        let compile = cmd.arg("-o").arg(&bin_path).output().unwrap();
        assert!(
            compile.status.success(),
            "soft native clang {opt} failed:\n{}",
            String::from_utf8_lossy(&compile.stderr)
        );
        let run = Command::new(&bin_path).output().unwrap();
        assert!(
            run.status.success(),
            "soft native execution {opt} failed:\n{}",
            String::from_utf8_lossy(&run.stderr)
        );
    }

    // 4. Host-allocator `wasm32` execution at -O0 and -O3 via Node.js, proving deferred replay
    // runs on WASM with `--allocator host`, spills & reallocates at depth 33/65, frees all blocks,
    // and matches `@no_alloc` recursion bitwise.
    let wasm_proj_dir = scratch_root.join("wasm_proj");
    std::fs::create_dir_all(&wasm_proj_dir).unwrap();
    std::fs::write(wasm_proj_dir.join("Main.tz"), source).unwrap();
    let project = Project::load(&wasm_proj_dir).unwrap();
    let wasm_module = project.analyze().unwrap();
    let runner_js = r#"
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";

const wasmBytes = readFileSync(process.argv[2]);
const mod = new WebAssembly.Module(wasmBytes);
let instance, next = 0, live = 0n, calls = { alloc: 0, free: 0, realloc: 0 };
const blocks = new Map();
const allocate = (size) => {
  const memory = instance.exports.memory;
  if (next === 0) next = (instance.exports.__heap_base.value + 15) & ~15;
  const address = next;
  next += Number((size + 15n) & ~15n);
  if (next > memory.buffer.byteLength) memory.grow(Math.ceil((next - memory.buffer.byteLength) / 65536));
  blocks.set(address, size);
  live += size;
  return address;
};
const release = (address, size) => {
  assert.equal(blocks.get(address), size);
  blocks.delete(address);
  live -= size;
};
instance = new WebAssembly.Instance(mod, { tsuzuri_heap: {
  alloc(size, align) { assert.equal(align, 16n); calls.alloc++; return allocate(size); },
  free(address, size, align) { assert.equal(align, 16n); calls.free++; release(address, size); },
  realloc(address, oldSize, newSize, align) {
    assert.equal(align, 16n);
    calls.realloc++;
    const moved = allocate(newSize);
    const bytes = new Uint8Array(instance.exports.memory.buffer);
    bytes.copyWithin(moved, address, address + Number(oldSize < newSize ? oldSize : newSize));
    release(address, oldSize);
    return moved;
  },
} });
assert.equal(instance.exports.tz_check_all(0n), 1n);
assert.ok(calls.alloc > 0 && calls.realloc > 0 && calls.alloc === calls.free && live === 0n, JSON.stringify({ calls, live: live.toString() }));
"#;
    let runner_path = scratch_root.join("run_wasm_host.mjs");
    std::fs::write(&runner_path, runner_js).unwrap();
    for (opt, tag) in [(OptLevel::O0, "O0"), (OptLevel::O3, "O3")] {
        let wasm_out = scratch_root.join(format!("f16_host_{tag}.wasm"));
        tsuzuri::driver::build(
            &wasm_module,
            &project,
            &wasm_out,
            BuildOptions {
                target: Target::Wasm32,
                emit: Emit::Wasm,
                optimization: opt,
                allocator: llvm::Allocator::Host,
                cache: false,
                ..BuildOptions::default()
            },
        )
        .unwrap_or_else(|e| panic!("wasm32 host build {tag}: {}", e.message));
        let run = Command::new("node")
            .arg(&runner_path)
            .arg(&wasm_out)
            .output()
            .unwrap();
        assert!(
            run.status.success(),
            "wasm32 host execution {tag} failed:\n{}",
            String::from_utf8_lossy(&run.stderr)
        );
    }
    let _ = std::fs::remove_dir_all(&scratch_root);
}

/// GE25 Phase 2: `@no_copy` / `@no_alloc` functions using `ParamPass::ArrayView` (implicit `rest`
/// and explicit `deref rest`) compile without `E1031` and execute with zero heap allocations on
/// native and `wasm32` at `-O0` and `-O3`.
#[test]
fn ge25_no_copy_and_no_alloc_array_view_self_tail_runs_with_zero_allocs() {
    use tsuzuri::driver::{Target, TestOptions, run_tests};

    let source = r#"
@no_copy
@no_alloc
def rec sum_implicit :: own [i64] -> own i64 -> i64
fn rec sum_implicit xs acc =
    match xs with
    | [] -> acc
    | [v, ..rest] -> sum_implicit rest (acc + v)

@no_copy
@no_alloc
def rec sum_explicit :: own [i64] -> own i64 -> i64
fn rec sum_explicit xs acc =
    match xs with
    | [] -> acc
    | [v, ..rest] -> sum_explicit (deref rest) (acc + v)

test "ArrayView self-tail functions run with zero extra allocations" =
    let a = Array.init 100 (\i -> i + 1)
    let b = Array.init 100 (\i -> i + 1)
    let start = Alloc.snapshot ()
    let r1 = sum_implicit a 0
    let r2 = sum_explicit b 0
    let used = Alloc.since start
    assert (r1 == 5050 && r2 == 5050 && used.allocs == 0 && used.frees == 2)
"#;
    let module = analyze(source).unwrap_or_else(|e| panic!("{}: {}", e.code, e.message));
    for target in [Target::Native, Target::Wasm32] {
        for optimization in [0, 3] {
            let report = run_tests(
                &module,
                &TestOptions {
                    target,
                    optimization,
                    wasm_max_memory: (target == Target::Wasm32).then_some(64 * 1024 * 1024),
                    stack_size: (target == Target::Native).then_some(8 << 20),
                    ..Default::default()
                },
            )
            .unwrap_or_else(|e| panic!("{target:?} -O{optimization}: {}", e.message));
            assert_eq!(report.results.len(), 1);
            assert!(
                report.results[0].failure.is_none(),
                "{target:?} -O{optimization}: {:?}\n{}",
                report.results[0].failure,
                report.results[0].output
            );
        }
    }
}

#[test]
fn ps02_suffix_views_and_wrapped_self_calls_run_1m_rounds_in_constant_stack() {
    use tsuzuri::driver::{Target, TestOptions, run_tests};

    // The expected values are closed forms: sum of 0..n-1 = n(n-1)/2, 25! mod 2^64, the XOR of
    // 1..n for n % 4 == 0 is n, fib 25 = 75025, and the 1,000 labels `n1`..`n1000` hold
    // 1000 + 9 + 180 + 2700 + 4 bytes. `mixed` adds terms of both signs that wrap on the way:
    // 6364136223846793005 * n(n+1)/2 mod 2^64. `harmonic 1000` is the sum that adds 1/1 first
    // (0x1.df11f45f4e618p+2); adding 1/1000 first gives 7.485470860550341. `checked_sum` of
    // `[i64::MAX, 1, -1]` adds `1 + -1` first and stays in range; adding `i64::MAX + 1` first
    // would raise.
    let runtime = format!(
        r#"{PS02_UNIONS}
def rec sum_view :: ref [|i64|] -> own i64 -> i64
fn rec sum_view xs acc =
    match xs with
    | [||] -> acc
    | v :: rest -> sum_view (ref rest) (acc + v)

def rec sum_pairs :: ref [|i64|] -> own i64 -> i64
fn rec sum_pairs xs acc =
    match xs with
    | a :: b :: rest -> sum_pairs (ref rest) (acc + a + b)
    | a :: _ -> acc + a
    | [||] -> acc

def rec sum_ref :: ref [|i64|] -> i64
fn rec sum_ref xs =
    match xs with
    | [||] -> 0
    | v :: rest -> v + sum_ref (ref rest)

def rec sum_own :: own [|i64|] -> i64
fn rec sum_own xs =
    match xs with
    | [||] -> 0
    | v :: rest -> (v * 3 + 1) + sum_own rest

def rec count :: own i64 -> i64
fn rec count n = if n == 0 then 0 else 1 + count (n - 1)

def rec left :: own i64 -> own i64 -> i64
fn rec left n k = if n == 0 then 7 else left (n - 1) k + k

def rec prod :: own i64 -> i64
fn rec prod n = if n == 0 then 1 else n * prod (n - 1)

def rec xors :: own i64 -> i64
fn rec xors n = if n == 0 then 0 else n ^ xors (n - 1)

def rec ors :: own i64 -> i64
fn rec ors n = if n == 0 then 0 else n | ors (n - 1)

def rec ands :: own i64 -> i64
fn rec ands n = if n == 0 then 0 - 1 else (n | 1024) & ands (n - 1)

def rec fib :: own i64 -> i64
fn rec fib n = if n < 2 then n else fib (n - 1) + fib (n - 2)

def rec mixed :: own i64 -> i64
fn rec mixed n = if n == 0 then 0 else n * 6364136223846793005 + mixed (n - 1)

def rec harmonic :: own i64 -> f64
fn rec harmonic n = if n == 0 then 0.0 else 1.0 / (n as f64) + harmonic (n - 1)

def rec checked_sum :: ref [|i64|] -> i64
fn rec checked_sum xs =
    match xs with
    | [||] -> 0
    | v :: rest -> @checked (v + checked_sum (ref rest))

def rec range :: own i64 -> own i64 -> [|i64|]
fn rec range a b = if a >= b then [||] else List.cons a (range (a + 1) b)

def rec map_rec :: own (i64 -> i64) -> own [|i64|] -> [|i64|]
fn rec map_rec f xs =
    match xs with
    | [||] -> [||]
    | v :: rest -> List.cons (f v) (map_rec f rest)

def rec append :: own [|i64|] -> own [|i64|] -> [|i64|]
fn rec append xs ys =
    match xs with
    | [||] -> ys
    | v :: rest -> List.cons v (append rest ys)

def rec labels :: own i64 -> [|string|]
fn rec labels n = if n == 0 then [||] else List.cons $"n{{n}}" (labels (n - 1))

def rec lengths :: own [|string|] -> own i64 -> i64
fn rec lengths xs acc =
    match xs with
    | [||] -> acc
    | s :: rest -> lengths rest (acc + s.length)

def rec units :: own i64 -> [|unit|]
fn rec units n = if n == 0 then [||] else List.cons () (units (n - 1))

def rec chain :: own i64 -> Chain
fn rec chain n = if n == 0 then Chain.End else Chain.Link (n, chain (n - 1))

def rec bump :: own Chain -> Chain
fn rec bump c =
    match c with
    | Chain.End -> Chain.End
    | Chain.Link (v, rest) -> Chain.Link (v + 1, bump rest)

def rec total :: own Chain -> own i64 -> i64
fn rec total c acc =
    match c with
    | Chain.End -> acc
    | Chain.Link (v, rest) -> total rest (acc + v)

def rec peano :: own i64 -> Peano
fn rec peano n = if n == 0 then Peano.Zero else Peano.Succ (peano (n - 1))

def rec depth :: own Peano -> own i64 -> i64
fn rec depth p acc =
    match p with
    | Peano.Zero -> acc
    | Peano.Succ inner -> depth inner (acc + 1)

def rec insert :: own i64 -> own Tree -> Tree
fn rec insert k t =
    match t with
    | Tree.Leaf -> Tree.Node (Tree.Leaf, k, Tree.Leaf)
    | Tree.Node (l, v, r) -> if k < v then Tree.Node (insert k l, v, r) else Tree.Node (l, v, insert k r)

def rec grow :: own i64 -> own i64 -> own Tree -> Tree
fn rec grow i n t = if i > n then t else grow (i + 1) n (insert i t)

def rec shrink :: own i64 -> own Tree -> Tree
fn rec shrink i t = if i == 0 then t else shrink (i - 1) (insert i t)

def rec in_order :: ref Tree -> own i64 -> i64
fn rec in_order t acc =
    match t with
    | Tree.Leaf -> acc
    | Tree.Node (l, v, r) -> in_order r ((in_order l acc) * 31 + v)

def sum :: ref [|i64|] -> i64
fn sum xs = List.fold (\acc v -> acc + v) 0 xs

def lists :: own i64 -> bool
fn lists n =
    let xs = range 0 n
    let viewed = sum_view (ref xs) 0 == 499999500000 && sum_pairs (ref xs) 0 == 499999500000
    let folded = sum_ref (ref xs) == 499999500000
    let owned = sum_own xs == 1499999500000
    let doubled = map_rec (\v -> v * 2) (range 0 n)
    let mapped = List.len (ref doubled) == n && sum (ref doubled) == 999999000000
    let joined = append (range 0 n) (range 0 3)
    let long = List.len (ref joined) == n + 3 && sum (ref joined) == 499999500003
    let prefixed = append (range 0 3) (range 0 n)
    let short = List.len (ref prefixed) == n + 3 && sum (ref prefixed) == 499999500003
    let none = range 0 0
    let one = range 5 6
    let edges = List.len (ref none) == 0 && List.len (ref one) == 1 && sum (ref one) == 5
    let blanks = units n
    let names = labels 1000
    let moved = List.len (ref blanks) == n && lengths names 0 == 3893
    viewed && folded && owned && mapped && long && short && edges && moved

def numbers :: own i64 -> bool
fn numbers n =
    let adds = count n == n && left n 2 == 2000007 && fib 25 == 75025
    let bits = xors n == n && ors 1000 == 1023 && ands 1000 == 1024
    adds && bits && prod 25 == 7034535277573963776

def nodes :: own i64 -> bool
fn nodes n =
    let right = grow 1 2000 Tree.Leaf
    let left = shrink 2000 Tree.Leaf
    let small = grow 1 3 Tree.Leaf
    let chains = total (bump (chain n)) 0 == 500001500000 && depth (peano n) 0 == n
    let trees = in_order (ref right) 0 == in_order (ref left) 0 && in_order (ref small) 0 == (1 * 31 + 2) * 31 + 3
    chains && trees

test "list suffix views and List.cons builders" =
    let start = Alloc.snapshot ()
    let passed = lists 1000000
    let used = Alloc.since start
    Test.is_true (passed && used.allocs == used.frees)

test "integer accumulators" =
    Test.is_true (numbers 1000000 && mixed 1000000 == 8627272395660466848)

test "checked and floating-point additions keep their order" =
    let late = List.cons 9223372036854775807 (List.cons 1 (List.cons (0 - 1) [||]))
    Test.is_true (checked_sum (ref late) == 9223372036854775807 && harmonic 1000 == 7.485470860550343)

test "constructor fields" =
    let start = Alloc.snapshot ()
    let passed = nodes 1000000
    let used = Alloc.since start
    Test.is_true (passed && used.allocs == used.frees)
"#
    );
    let module = analyze(&runtime).unwrap_or_else(|e| panic!("{}: {}", e.code, e.message));
    for target in [Target::Native, Target::Wasm32] {
        for optimization in [0, 3] {
            let report = run_tests(
                &module,
                &TestOptions {
                    target,
                    optimization,
                    wasm_max_memory: (target == Target::Wasm32).then_some(256 * 1024 * 1024),
                    stack_size: (target == Target::Native).then_some(8 << 20),
                    ..Default::default()
                },
            )
            .unwrap_or_else(|e| panic!("{target:?} -O{optimization}: {}", e.message));
            assert_eq!(report.results.len(), 4);
            for result in &report.results {
                assert!(
                    result.failure.is_none(),
                    "{target:?} -O{optimization} {}: {:?}\n{}",
                    result.case.name,
                    result.failure,
                    result.output
                );
            }
        }
    }
    // GE22 negative control: a non-tail recursion at the same depth (1,000,000) overflows an
    // 8 MiB native test runner stack and reports `trap: stack overflow`.
    let control = analyze(
        "def rec walk :: i64 -> i64\nfn rec walk n = if n == 0 then 0 else (walk (n - 1) * 3 + n) % 1000003\n\ntest \"non-tail 1m overflows 8MiB\" =\n    assert (walk 1000000 >= 0)\n",
    )
    .unwrap();
    let control_report = run_tests(
        &control,
        &TestOptions {
            target: Target::Native,
            optimization: 0,
            stack_size: Some(8 << 20),
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(control_report.results.len(), 1);
    assert!(control_report.results[0].failure.is_some());
    assert!(
        control_report.results[0]
            .output
            .contains("trap: stack overflow"),
        "GE22 negative control output: {}",
        control_report.results[0].output
    );
}

// PS03: an owned `[T]` parameter that its function only reads in place takes a part of its own
// array (the `rest` of an array pattern, or a slice) without a copy (rule 8), and the `rest` of an
// array pattern on a `ref [T]` parameter is a resliced view (rule 6).

#[test]
fn ps03_parts_of_an_owned_array_pass_on_without_a_copy_and_other_uses_copy() {
    let copies = |body: &str| body.contains("@tz.alloc(");
    for (label, source) in [
        (
            "rest after the head",
            "def rec walk :: own [i64] -> own i64 -> i64\nfn rec walk xs acc =\n    match xs with\n    | [] -> acc\n    | [v, ..rest] -> walk rest (acc + v)\n0\n",
        ),
        (
            "written deref of the rest",
            "def rec walk :: own [i64] -> own i64 -> i64\nfn rec walk xs acc =\n    match xs with\n    | [] -> acc\n    | [v, ..rest] -> walk (deref rest) (acc + v)\n0\n",
        ),
        (
            "rest before the last element",
            "def rec walk :: own [i64] -> own i64 -> i64\nfn rec walk xs acc =\n    match xs with\n    | [] -> acc\n    | [..init, v] -> walk init (acc * 31 + v)\n0\n",
        ),
        (
            "rest between both ends",
            "def rec walk :: own [i64] -> own i64 -> i64\nfn rec walk xs acc =\n    match xs with\n    | [a, ..mid, b] -> walk mid (acc + a * b)\n    | [a] -> acc + a\n    | [] -> acc\n0\n",
        ),
        (
            "rest of the rest",
            "def rec walk :: own [i64] -> own i64 -> i64\nfn rec walk xs acc =\n    match xs with\n    | [a, ..rest] ->\n        match rest with\n        | [b, ..more] -> walk more (acc + a * b)\n        | [] -> acc + a\n    | [] -> acc\n0\n",
        ),
        (
            "slice of the parameter",
            "def rec walk :: own [i64] -> own i64 -> i64\nfn rec walk xs acc = if xs.length == 0 then acc else walk (ref xs[1..]) (acc + xs[0])\n0\n",
        ),
        (
            "under a wrapping addition",
            "def rec walk :: own [i64] -> i64\nfn rec walk xs =\n    match xs with\n    | [] -> 0\n    | [v, ..rest] -> v + walk rest\n0\n",
        ),
    ] {
        let body = function_ir(source, "walk");
        assert!(
            body.contains("br label %loop") && !body.contains("@tz.fn.Main.walk("),
            "{label}:\n{body}"
        );
        assert!(!copies(&body), "{label} copies:\n{body}");
        // The entry keeps the whole array in a slot of its own, and every exit frees it there.
        assert!(
            body.split("\nloop:\n")
                .next()
                .unwrap()
                .contains("store %tz.array %arg0, ptr "),
            "{label}:\n{body}"
        );
        assert!(body.contains("call void @tz.free("), "{label}:\n{body}");
    }
    // A jump that passes another array drops the whole array and keeps the new one instead.
    let body = function_ir(
        "def rec walk :: own [i64] -> own i64 -> own i64 -> i64\nfn rec walk xs rounds acc =\n    match xs with\n    | [] -> if rounds == 0 then acc else walk (Array.init rounds (\\i -> i)) (rounds - 1) acc\n    | [v, ..rest] -> walk rest rounds (acc + v)\n0\n",
        "walk",
    );
    let whole = body
        .split_once("store %tz.array %arg0, ptr ")
        .and_then(|(_, rest)| rest.lines().next())
        .unwrap_or_else(|| panic!("{body}"));
    let stores = body
        .lines()
        .filter(|line| {
            line.trim_start().starts_with("store %tz.array ")
                && line.ends_with(&format!(", ptr {whole}"))
        })
        .count();
    assert_eq!(
        stores, 2,
        "the entry and the jump with a new array store the whole array:\n{body}"
    );
    assert!(
        !body.contains("@tz.fn.Main.walk("),
        "both self calls jump:\n{body}"
    );
    // Any other use of the parameter keeps the copy: a mutable parameter, a move, a loan of the
    // whole array, a part of another parameter, and a call of another function.
    for (label, source) in [
        (
            "mutable parameter",
            "def rec walk :: own [i64] -> own i64 -> i64\nfn rec walk mut xs acc =\n    match xs with\n    | [] -> acc\n    | [v, ..rest] -> walk rest (acc + v)\n0\n",
        ),
        (
            "moved in another arm",
            "def keep :: own [i64] -> i64\nfn keep xs = xs.length\ndef rec walk :: own [i64] -> own i64 -> i64\nfn rec walk xs acc =\n    match xs with\n    | [] -> acc + keep xs\n    | [v, ..rest] -> walk rest (acc + v)\n0\n",
        ),
        (
            "lent as a whole",
            "def rec walk :: own [i64] -> own i64 -> i64\nfn rec walk xs acc =\n    match xs with\n    | [] -> acc\n    | [v, ..rest] -> walk rest (acc + v + Array.sum (ref xs))\n0\n",
        ),
        (
            "part of another parameter",
            "def rec walk :: own [i64] -> own [i64] -> own i64 -> i64\nfn rec walk xs ys acc =\n    match xs with\n    | [] -> acc + ys.length\n    | [v, ..rest] -> walk ys rest (acc + v)\n0\n",
        ),
        (
            "argument of another function",
            "def other :: own [i64] -> own i64 -> i64\nfn other xs acc = acc + xs.length\ndef rec walk :: own [i64] -> own i64 -> i64\nfn rec walk xs acc =\n    match xs with\n    | [] -> acc\n    | [v, ..rest] -> if v < 0 then other rest acc else walk rest (acc + v)\n0\n",
        ),
    ] {
        let body = function_ir(source, "walk");
        assert!(copies(&body), "{label} must copy:\n{body}");
    }
    // An array of elements that are not Copy has no such copy to leave out: the call is an error.
    let error = analyze(
        "def rec walk :: own [string] -> own i64 -> i64\nfn rec walk xs acc =\n    match xs with\n    | [] -> acc\n    | [s, ..rest] -> walk rest (acc + s.length)\n0\n",
    )
    .unwrap_err();
    assert_eq!(error.code, "E1012", "{}", error.message);
    // The rest of an array pattern on a lent array is a view of the caller's array: a jump.
    let body = function_ir(
        "def rec walk :: ref [i64] -> own i64 -> i64\nfn rec walk xs acc =\n    match xs with\n    | [] -> acc\n    | [v, ..rest] -> walk rest (acc + v)\n0\n",
        "walk",
    );
    assert!(
        body.contains("br label %loop") && !body.contains("@tz.fn.Main.walk(") && !copies(&body),
        "{body}"
    );
    // A mutable `ref [T]` parameter may come to name a local array, so it stays a call.
    let body = function_ir(
        "def rec walk :: ref [i64] -> own i64 -> i64\nfn rec walk mut xs acc =\n    match xs with\n    | [] -> acc\n    | [v, ..rest] -> walk rest (acc + v)\n0\n",
        "walk",
    );
    assert!(
        body.contains("call fastcc i64 @tz.fn.Main.walk(") && !body.contains("br label %loop"),
        "{body}"
    );
}

#[test]
fn ps03_parts_of_an_owned_array_run_in_place_and_free_the_array_once() {
    use tsuzuri::driver::{Target, TestOptions, run_tests};

    // The expected values come from the definitions, for `numbers n` = 0..n-1: the sum is
    // n(n-1)/2; `sum_last` folds `acc * 31 + v` from the last element (wrapping); `ends` adds
    // k * (n-1-k) for k < n/2; `pairs` adds 2j * (2j+1) for j < n/2; `restart` adds the sums of
    // 0..r-1 for r = 100..1, C(101, 3) = 166650; `find` returns 777 * 2 from the middle;
    // `swapped` takes the heads of both arrays in turn, 1999000 + 3998000.
    let source = r#"
def numbers :: own i64 -> [i64]
fn numbers n = Array.init n (\i -> i)

def rec sum_head :: own [i64] -> own i64 -> i64
fn rec sum_head xs acc =
    match xs with
    | [] -> acc
    | [v, ..rest] -> sum_head rest (acc + v)

def rec sum_last :: own [i64] -> own i64 -> i64
fn rec sum_last xs acc =
    match xs with
    | [] -> acc
    | [..init, v] -> sum_last init (acc * 31 + v)

def rec ends :: own [i64] -> own i64 -> i64
fn rec ends xs acc =
    match xs with
    | [a, ..mid, b] -> ends mid (acc + a * b)
    | [a] -> acc + a
    | [] -> acc

def rec pairs :: own [i64] -> own i64 -> i64
fn rec pairs xs acc =
    match xs with
    | [a, ..rest] ->
        match rest with
        | [b, ..more] -> pairs more (acc + a * b)
        | [] -> acc + a
    | [] -> acc

def rec sliced :: own [i64] -> own i64 -> i64
fn rec sliced xs acc = if xs.length == 0 then acc else sliced (ref xs[1..]) (acc + xs[0])

def rec folded :: own [i64] -> i64
fn rec folded xs =
    match xs with
    | [] -> 0
    | [v, ..rest] -> v + folded rest

def rec find :: own [i64] -> own i64 -> i64
fn rec find xs key =
    match xs with
    | [] -> 0 - 1
    | [v, ..rest] -> if v == key then v * 2 else find rest key

def rec until :: own [i64] -> own i64 -> own i64 -> i64
fn rec until xs limit seen =
    match xs with
    | [] -> seen
    | [v, ..rest] ->
        if v == limit then return 0 - seen
        until rest limit (seen + 1)

def rec restart :: own [i64] -> own i64 -> own i64 -> i64
fn rec restart xs rounds acc =
    match xs with
    | [] -> if rounds == 0 then acc else restart (numbers rounds) (rounds - 1) acc
    | [v, ..rest] -> restart rest rounds (acc + v)

def rec sum_ref :: ref [i64] -> own i64 -> i64
fn rec sum_ref xs acc =
    match xs with
    | [] -> acc
    | [v, ..rest] -> sum_ref rest (acc + v)

def keep :: own [i64] -> i64
fn keep xs = xs.length

def rec moved :: own [i64] -> own i64 -> i64
fn rec moved xs acc =
    match xs with
    | [] -> acc + keep xs
    | [v, ..rest] -> moved rest (acc + v)

def rec swapped :: own [i64] -> own [i64] -> own i64 -> i64
fn rec swapped xs ys acc =
    match xs with
    | [] -> acc + ys.length
    | [v, ..rest] -> swapped ys rest (acc + v)

test "parts of an owned array pass on without an allocation" =
    let a = numbers 50000
    let b = numbers 50000
    let c = numbers 50000
    let d = numbers 50000
    let e = numbers 50000
    let f = numbers 50000
    let start = Alloc.snapshot ()
    let heads = sum_head a 0 == 1249975000 && sliced e 0 == 1249975000 && folded f == 1249975000
    let tails = sum_last b 0 == 721785319764011352
    let both = ends c 0 == 10416041675000 && pairs d 0 == 20832708325000
    let used = Alloc.since start
    Test.is_true (heads && tails && both && used.allocs == 0 && used.frees == 6)

test "short and odd arrays" =
    let empty = sum_head [] 5 == 5 && sum_last [] 5 == 5 && ends [] 5 == 5 && pairs [] 5 == 5 && folded [] == 0
    let one = sum_head [7] 0 == 7 && sum_last [7] 1 == 38 && ends [7] 0 == 7 && pairs [7] 0 == 7
    let odd = ends [1, 2, 3, 4, 5, 6, 7] 0 == 38 && pairs [1, 2, 3, 4, 5, 6, 7] 0 == 51
    Test.is_true (empty && one && odd && sum_last [1, 2, 3, 4, 5, 6, 7] 0 == 6389040388)

test "every exit frees the whole array once" =
    let a = numbers 50000
    let b = numbers 50000
    let c = numbers 50000
    let d = numbers 50000
    let start = Alloc.snapshot ()
    let found = find a 777 == 1554 && find b 50000 == 0 - 1
    let returned = until c 1234 0 == 0 - 1234 && until d 50000 0 == 50000
    let used = Alloc.since start
    Test.is_true (found && returned && used.allocs == 0 && used.frees == 4)

test "a jump with a new array replaces the whole array" =
    let a = numbers 50000
    let start = Alloc.snapshot ()
    let total = restart a 100 0
    let used = Alloc.since start
    Test.is_true (total == 1250141650 && used.allocs == 100 && used.frees == 101)

test "1,000,000 rounds in constant stack" =
    let big = numbers 1000000
    let lent = sum_ref (ref big) 0 == 499999500000
    Test.is_true (lent && sum_head big 0 == 499999500000)

test "other uses of the parameter copy and stay balanced" =
    let start = Alloc.snapshot ()
    let passed = moved (numbers 2000) 0 == 1999000 && swapped (numbers 2000) (Array.init 2000 (\i -> i * 2)) 0 == 5997000
    let used = Alloc.since start
    Test.is_true (passed && used.allocs == used.frees)
"#;
    let module = analyze(source).unwrap_or_else(|e| panic!("{}: {}", e.code, e.message));
    for target in [Target::Native, Target::Wasm32] {
        for optimization in [0, 3] {
            let report = run_tests(
                &module,
                &TestOptions {
                    target,
                    optimization,
                    wasm_max_memory: (target == Target::Wasm32).then_some(256 * 1024 * 1024),
                    stack_size: (target == Target::Native).then_some(8 << 20),
                    ..Default::default()
                },
            )
            .unwrap_or_else(|e| panic!("{target:?} -O{optimization}: {}", e.message));
            assert_eq!(report.results.len(), 6);
            for result in &report.results {
                assert!(
                    result.failure.is_none(),
                    "{target:?} -O{optimization} {}: {:?}\n{}",
                    result.case.name,
                    result.failure,
                    result.output
                );
            }
        }
    }
}

/// PS03 D9: a self tail call that passes the rest of an array pattern on a `ref [T]` parameter is
/// a loop (rule 6), so the token that a round owns drops before the next round runs: 1, 2, 3 over
/// the heads of `[1, 2, 3]` and 3, 2, 1 over its last elements. Without the rule the call is an
/// ordinary call and the tokens drop after it has returned (3, 2, 1 and 1, 2, 3). A walk over an
/// owned array was a loop before rule 8 and keeps its order.
#[test]
fn ps03_rests_of_a_lent_array_drop_the_values_of_a_round_before_the_next_round() {
    use tsuzuri::driver::{Target, TestOptions, run_tests};

    let source = r#"
record Token { digit: i64, log: Arc<Atomic<i64>> }
instance Drop<Token> {
    fn drop token =
        let log = Arc.get (ref token.log)
        Atomic.store log (Atomic.load log * 10 + token.digit)
}

def token :: ref Arc<Atomic<i64>> -> own i64 -> Token = \log digit -> Token { digit, log: Arc.share log }

def seen :: ref Arc<Atomic<i64>> -> i64 = \log -> Atomic.load (Arc.get log)

def rec heads :: ref [i64] -> own i64 -> ref Arc<Atomic<i64>> -> i64
fn rec heads xs acc log =
    match xs with
    | [] -> acc
    | [v, ..rest] ->
        let held = token log v
        heads rest (acc + held.digit) log

def rec lasts :: ref [i64] -> own i64 -> ref Arc<Atomic<i64>> -> i64
fn rec lasts xs acc log =
    match xs with
    | [] -> acc
    | [..init, v] ->
        let held = token log v
        lasts init (acc + held.digit) log

def rec owned :: own [i64] -> own i64 -> ref Arc<Atomic<i64>> -> i64
fn rec owned xs acc log =
    match xs with
    | [] -> acc
    | [v, ..rest] ->
        let held = token log v
        owned rest (acc + held.digit) log

test "the token of a round drops before the next round" =
    let a = Arc.new (Atomic.create 0)
    let b = Arc.new (Atomic.create 0)
    let c = Arc.new (Atomic.create 0)
    let xs = [1, 2, 3]
    assert (heads (ref xs) 0 (ref a) == 6 && seen (ref a) == 123)
    assert (lasts (ref xs) 0 (ref b) == 6 && seen (ref b) == 321)
    assert (owned [1, 2, 3] 0 (ref c) == 6 && seen (ref c) == 123)
"#;
    let ir = native(source);
    for name in ["heads", "lasts", "owned"] {
        let body = definition(&ir, name);
        assert!(body.contains("br label %loop"), "{name}\n{body}");
        assert!(
            !body.contains(&format!("@tz.fn.Main.{name}(")),
            "{name}\n{body}"
        );
    }

    let module = analyze(source).unwrap_or_else(|e| panic!("{}: {}", e.code, e.message));
    for target in [Target::Native, Target::Wasm32] {
        for optimization in [0, 3] {
            let report = run_tests(
                &module,
                &TestOptions {
                    target,
                    optimization,
                    stack_size: (target == Target::Native).then_some(8 << 20),
                    ..Default::default()
                },
            )
            .unwrap_or_else(|e| panic!("{target:?} -O{optimization}: {}", e.message));
            assert_eq!(report.results.len(), 1);
            assert!(
                report.results[0].failure.is_none(),
                "{target:?} -O{optimization}: {:?}\n{}",
                report.results[0].failure,
                report.results[0].output
            );
        }
    }
}

// GA59: PR20-promoted `Copy` aggregates (> 32 B) keep mutual `musttail` guarantees when both
// callees share the same SCC, LLVM signature, and exact parameter type at the reused slot.

const GA59_FLAT_REPRO: &str = r#"
record Flat { pad: [i64; 10], n: i64 }

def flat :: own i64 -> Flat = \n -> Flat { pad: FixedArray.init (\i -> i), n }
const STATIC_FLAT: Flat = Flat { pad: FixedArray.init (\i -> i), n: 0 }

def rec flat_a :: i64 -> own Flat -> i64
def and flat_b :: i64 -> own Flat -> i64
fn rec flat_a n f = if n == 0 then f.n + f.pad[9] else flat_b (n - 1) ({ f with n = f.n + 1 })
and flat_b n f = if n == 0 then f.n else flat_a (n - 1) ({ f with n = f.n + 3 })

def rec swap_flat_a :: i64 -> own Flat -> own Flat -> i64
def and swap_flat_b :: i64 -> own Flat -> own Flat -> i64
fn rec swap_flat_a n a b =
    if n == 0 then a.n * 1000 + b.n + a.pad[9]
    else swap_flat_b (n - 1) ({ b with n = b.n + 1 }) ({ a with n = a.n + 2 })
and swap_flat_b n a b =
    if n == 0 then a.n * 1000 + b.n
    else swap_flat_a (n - 1) b a

def rec mix_flat_a :: i64 -> own Flat -> i64
def and mix_flat_b :: i64 -> own Flat -> i64
fn rec mix_flat_a n f =
    if n == 0 then f.n
    elif n % 3 == 0 then mix_flat_a (n - 1) ({ f with n = f.n + 1 })
    else mix_flat_b (n - 1) ({ f with n = f.n + 2 })
and mix_flat_b n f =
    if n == 0 then f.n + 1000
    else mix_flat_a (n - 1) ({ f with n = f.n + 3 })

def rec mut_flat_a :: i64 -> own Flat -> i64 = \n mut f ->
    f = { f with n = f.n + 1 }
    if n == 0 then f.n else mut_flat_b (n - 1) f
def and mut_flat_b :: i64 -> own Flat -> i64 = \n mut f ->
    f = { f with n = f.n + 2 }
    if n == 0 then f.n else mut_flat_a (n - 1) f

def rec nontail_flat_a :: i64 -> own Flat -> i64
def and nontail_flat_b :: i64 -> own Flat -> i64
fn rec nontail_flat_a n f =
    if n == 0 then f.n
    else
        let inner = nontail_flat_b (n - 1) ({ f with n = f.n + 1 })
        inner + f.n
and nontail_flat_b n f =
    if n == 0 then f.n
    else nontail_flat_a (n - 1) ({ f with n = f.n + 2 })

def rec keep_flat_a :: i64 -> own Flat -> i64
def and keep_flat_b :: i64 -> own Flat -> i64
fn rec keep_flat_a n f = if n == 0 then f.n + f.pad[9] else keep_flat_b (n - 1) f
and keep_flat_b n f = if n == 0 then f.n else keep_flat_a (n - 1) f

def rec half_write_a :: i64 -> own Flat -> i64
def and half_write_b :: i64 -> own Flat -> i64
fn rec half_write_a n f = if n == 0 then f.n + f.pad[9] else half_write_b (n - 1) ({ f with n = f.n + 1 })
and half_write_b n f = if n == 0 then f.n else half_write_a (n - 1) f

test "GA59 large Copy mutual tail calls run in constant stack and preserve callers" =
    assert (flat_a 1000000 (flat 0) == 2000009)
    let orig = flat 0
    assert (flat_a 10 orig == 29 && orig.n == 0)
    assert (flat_a 10 STATIC_FLAT == 29 && STATIC_FLAT.n == 0)
    let x = flat 0
    assert (swap_flat_a 1000000 x x == 1000500009 && x.n == 0)
    assert (keep_flat_a 1000000 (flat 7) == 16)
    assert (half_write_a 1000000 (flat 0) == 500009)
    assert (mix_flat_a 1000000 (flat 0) == 2000002)
    assert (mut_flat_a 1000000 (flat 0) == 1500001)
    assert (nontail_flat_a 6 orig == 18 && orig.n == 0)
    let partial = flat_a 10
    assert (partial orig + partial orig == 58 && orig.n == 0)
"#;

#[test]
fn ga59_large_copy_mutual_tail_calls_emit_musttail_without_readonly() {
    let ir = native(GA59_FLAT_REPRO);
    for (name, callee) in [("flat_a", "flat_b"), ("flat_b", "flat_a")] {
        let header = ir
            .lines()
            .find(|line| {
                line.starts_with("define ") && line.contains(&format!("@tz.fn.Main.{name}("))
            })
            .unwrap_or_else(|| panic!("no header for {name}\n{ir}"));
        assert!(header.contains("ptr noalias noundef nonnull"), "{header}");
        assert!(!header.contains("readonly"), "{header}");
        assert!(!header.contains("nocapture"), "{header}");
        assert!(!header.contains("memory(argmem: read)"), "{header}");
        assert!(!header.contains("memory(none)"), "{header}");
        let body = definition(&ir, name);
        let found = musttail_lines(&body);
        assert_eq!(found.len(), 1, "{name}\n{body}");
        assert!(
            found[0].0.contains(&format!(
                "musttail call fastcc i64 @tz.fn.Main.{callee}(i64 "
            )),
            "{name}\n{body}"
        );
        assert!(
            found[0].0.trim_end().ends_with(", ptr %arg1)"),
            "{name}\n{body}"
        );
        assert_eq!(
            found[0].1.trim(),
            format!("ret i64 {}", defined(&found[0].0)),
            "{name}\n{body}"
        );
        let store = body
            .lines()
            .position(|line| {
                line.contains("store %tz.record.Main.Flat ") && line.ends_with("ptr %arg1")
            })
            .unwrap_or_else(|| panic!("{name}: no store to %arg1\n{body}"));
        let call = body
            .lines()
            .position(|line| line.contains("musttail call"))
            .unwrap();
        assert!(store < call, "{name}\n{body}");
    }
    // `swap_flat_b` forwards both parameters; `swap_flat_a` loads both before either store.
    let swap_a = definition(&ir, "swap_flat_a");
    let first_store = swap_a
        .lines()
        .position(|line| line.contains("store %tz.record.Main.Flat "))
        .unwrap();
    let last_load = swap_a
        .lines()
        .enumerate()
        .filter(|(_, line)| line.contains("load %tz.record.Main.Flat"))
        .map(|(i, _)| i)
        .last()
        .unwrap();
    assert!(last_load < first_store, "{swap_a}");
    assert_eq!(musttail_lines(&swap_a).len(), 1, "{swap_a}");
    // Forwarding-only mutual recursion keeps `readonly nocapture`, `musttail`, and zero stores.
    for (name, callee) in [
        ("keep_flat_a", "keep_flat_b"),
        ("keep_flat_b", "keep_flat_a"),
    ] {
        let header = ir
            .lines()
            .find(|line| {
                line.starts_with("define ") && line.contains(&format!("@tz.fn.Main.{name}("))
            })
            .unwrap_or_else(|| panic!("no header for {name}\n{ir}"));
        assert!(header.contains("readonly nocapture"), "{name}: {header}");
        let body = definition(&ir, name);
        let found = musttail_lines(&body);
        assert_eq!(found.len(), 1, "{name}\n{body}");
        assert!(
            found[0].0.contains(&format!("@tz.fn.Main.{callee}(")),
            "{name}\n{body}"
        );
        assert!(
            found[0].0.trim_end().ends_with(", ptr %arg1)"),
            "{name}\n{body}"
        );
        assert!(
            !body.contains("store %tz.record.Main.Flat"),
            "{name}\n{body}"
        );
    }
    // Asymmetric writer + forwarder pair drops `readonly` on both; only writer stores to `%arg1`.
    for (name, callee, writes) in [
        ("half_write_a", "half_write_b", true),
        ("half_write_b", "half_write_a", false),
    ] {
        let header = ir
            .lines()
            .find(|line| {
                line.starts_with("define ") && line.contains(&format!("@tz.fn.Main.{name}("))
            })
            .unwrap_or_else(|| panic!("no header for {name}\n{ir}"));
        assert!(header.contains("ptr noalias noundef nonnull"), "{header}");
        assert!(!header.contains("readonly"), "{header}");
        assert!(!header.contains("nocapture"), "{header}");
        let body = definition(&ir, name);
        let found = musttail_lines(&body);
        assert_eq!(found.len(), 1, "{name}\n{body}");
        assert!(
            found[0].0.contains(&format!("@tz.fn.Main.{callee}(")),
            "{name}\n{body}"
        );
        assert!(
            found[0].0.trim_end().ends_with(", ptr %arg1)"),
            "{name}\n{body}"
        );
        assert_eq!(
            body.contains("store %tz.record.Main.Flat"),
            writes,
            "{name}\n{body}"
        );
    }
    // Mixed self-tail + mutual-tail and `mut` param store to `%arg1` before `musttail`.
    for (name, callee) in [
        ("mix_flat_a", "mix_flat_b"),
        ("mix_flat_b", "mix_flat_a"),
        ("mut_flat_a", "mut_flat_b"),
        ("mut_flat_b", "mut_flat_a"),
    ] {
        let body = definition(&ir, name);
        let found = musttail_lines(&body);
        assert_eq!(found.len(), 1, "{name}\n{body}");
        assert!(
            found[0].0.contains(&format!("@tz.fn.Main.{callee}(")),
            "{name}\n{body}"
        );
        assert!(
            body.lines()
                .any(|line| line.contains("store %tz.record.Main.Flat ")
                    && line.ends_with("ptr %arg1")),
            "{name}\n{body}"
        );
    }
    // Default WASM (without tail-call feature) keeps `readonly` and no `musttail`.
    let module = analyze(GA59_FLAT_REPRO).unwrap();
    let wasm_ir = llvm::emit_target(&module, llvm::Entry::Library, true).unwrap();
    assert!(!wasm_ir.contains("musttail"), "{wasm_ir}");
    let wasm_header = wasm_ir
        .lines()
        .find(|line| line.starts_with("define ") && line.contains("@tz.fn.Main.flat_a("))
        .unwrap();
    assert!(wasm_header.contains("readonly nocapture"), "{wasm_header}");
}

#[test]
fn ga59_large_copy_mutual_tail_calls_run_in_constant_stack() {
    use tsuzuri::driver::{Target, TestOptions, run_tests};

    let module = analyze(GA59_FLAT_REPRO).unwrap();
    for optimization in [0, 3] {
        let report = run_tests(
            &module,
            &TestOptions {
                target: Target::Native,
                optimization,
                stack_size: Some(8 << 20),
                ..Default::default()
            },
        )
        .unwrap_or_else(|e| panic!("-O{optimization}: {}", e.message));
        assert_eq!(report.results.len(), 1);
        assert!(
            report.results[0].failure.is_none(),
            "-O{optimization}: {:?}\n{}",
            report.results[0].failure,
            report.results[0].output
        );
    }
}

#[test]
fn ga59_non_matching_and_non_mutual_large_copy_params_stay_readonly_and_ordinary() {
    // Self-recursive and non-mutual functions taking `Flat` keep `readonly nocapture`.
    let self_ir = native(
        "record Flat { pad: [i64; 10], n: i64 }
         def rec self_flat :: i64 -> own Flat -> i64
         fn rec self_flat n f = if n == 0 then f.n else self_flat (n - 1) ({ f with n = f.n + 1 })",
    );
    let self_header = self_ir
        .lines()
        .find(|line| line.starts_with("define ") && line.contains("@tz.fn.Main.self_flat("))
        .unwrap();
    assert!(self_header.contains("readonly nocapture"), "{self_header}");
    assert!(!self_ir.contains("musttail"), "{self_ir}");

    // Same type at different position has different LLVM signatures, so it stays ordinary + readonly.
    {
        let source = "record Flat { pad: [i64; 10], n: i64 }
             def rec a :: i64 -> own Flat -> i64
             def and b :: own Flat -> i64 -> i64
             fn rec a n f = if n == 0 then f.n else b ({ f with n = f.n + 1 }) (n - 1)
             and b f n = if n == 0 then f.n else a (n - 1) ({ f with n = f.n + 2 })";
        let ir = native(source);
        for name in ["a", "b"] {
            let header = ir
                .lines()
                .find(|line| {
                    line.starts_with("define ") && line.contains(&format!("@tz.fn.Main.{name}("))
                })
                .unwrap();
            assert!(
                header.contains("readonly nocapture"),
                "same type at different position {name}: {header}"
            );
            let body = definition(&ir, name);
            assert!(
                !body.contains("musttail"),
                "same type at different position {name}:\n{body}"
            );
        }
    }

    // GD04: Different types at the same position share the same LLVM signature `(i64, ptr, ptr)`
    // and now emit `musttail` via D2 scalarization / `%tz.scratch`.
    {
        let source = "record Flat { pad: [i64; 10], n: i64 }
             record OtherBig { pad: [i64; 10], m: i64 }
             def flat :: i64 -> Flat = \\n -> Flat { pad: FixedArray.init (\\i -> i), n }
             def other :: i64 -> OtherBig = \\m -> OtherBig { pad: FixedArray.init (\\i -> i), m }
             def rec a :: i64 -> own Flat -> own OtherBig -> i64
             def and b :: i64 -> own OtherBig -> own Flat -> i64
             fn rec a n f o = if n == 0 then f.n + o.m else b (n - 1) (other (o.m + 1)) (flat (f.n + 1))
             and b n o f = if n == 0 then o.m + f.n else a (n - 1) (flat (f.n + 2)) (other (o.m + 2))";
        let ir = native(source);
        for (name, callee) in [("a", "b"), ("b", "a")] {
            let body = definition(&ir, name);
            assert!(
                body.lines().any(|line| line.contains("musttail")
                    && line.contains(&format!("@tz.fn.Main.{callee}("))),
                "different types at same position {name}:\n{body}"
            );
        }
    }

    // GD04: 3-function SCC where `a` has `(i64, Flat, OtherBig)` and `b`/`c` have `(i64, OtherBig, Flat)`:
    // all three share LLVM signature `(i64, ptr, ptr)` so all three emit `musttail`.
    let scc_ir = native(
        "record Flat { pad: [i64; 10], n: i64 }
         record OtherBig { pad: [i64; 10], m: i64 }
         def rec a :: i64 -> own Flat -> own OtherBig -> i64
         def and b :: i64 -> own OtherBig -> own Flat -> i64
         def and c :: i64 -> own OtherBig -> own Flat -> i64
         fn rec a n f o = if n == 0 then f.n + o.m else b (n - 1) ({ o with m = o.m + 1 }) ({ f with n = f.n + 1 })
         and b n o f = if n == 0 then o.m + f.n elif n % 5 == 0 then a (n - 1) ({ f with n = f.n + 1 }) ({ o with m = o.m + 1 }) else c (n - 1) ({ o with m = o.m + 2 }) ({ f with n = f.n + 2 })
         and c n o f = if n == 0 then o.m + f.n else b (n - 1) ({ o with m = o.m + 3 }) ({ f with n = f.n + 3 })",
    );
    for (name, callees) in [("a", vec!["b"]), ("b", vec!["a", "c"]), ("c", vec!["b"])] {
        let body = definition(&scc_ir, name);
        let found = musttail_lines(&body);
        assert_eq!(found.len(), callees.len(), "{name}\n{body}");
        for callee in callees {
            assert!(
                found
                    .iter()
                    .any(|(line, _)| line.contains(&format!("@tz.fn.Main.{callee}("))),
                "{name} -> {callee}\n{body}"
            );
        }
    }

    // GD04: Partially matching signatures `(i64, Flat, OtherA)` <-> `(i64, Flat, OtherB)` share
    // LLVM signature `(i64, ptr, ptr)` and now emit `musttail`.
    let partial_ir = native(
        "record Flat { pad: [i64; 10], n: i64 }
         record OtherA { pad: [i64; 10], a: i64 }
         record OtherB { pad: [i64; 10], b: i64 }
         def other_a :: i64 -> OtherA = \\a -> OtherA { pad: FixedArray.init (\\i -> i), a }
         def other_b :: i64 -> OtherB = \\b -> OtherB { pad: FixedArray.init (\\i -> i), b }
         def rec pa :: i64 -> own Flat -> own OtherA -> i64
         def and pb :: i64 -> own Flat -> own OtherB -> i64
         fn rec pa n f x = if n == 0 then f.n + x.a else pb (n - 1) ({ f with n = f.n + 1 }) (other_b (x.a + 1))
         and pb n f y = if n == 0 then f.n + y.b else pa (n - 1) ({ f with n = f.n + 2 }) (other_a (y.b + 1))",
    );
    for (name, callee) in [("pa", "pb"), ("pb", "pa")] {
        let body = definition(&partial_ir, name);
        assert!(
            body.lines().any(|line| line.contains("musttail")
                && line.contains(&format!("@tz.fn.Main.{callee}("))),
            "{name}:\n{body}"
        );
    }

    // GD04: `a -> b` passing updated `f` and original `f` now emits `musttail` safely without
    // aliasing writable and read-only storage.
    let alias_ir = native(
        "record Flat { pad: [i64; 10], n: i64 }
         record OtherBig { pad: [i64; 10], m: i64 }
         record ThirdBig { pad: [i64; 10], k: i64 }
         const STATIC_OTHER: OtherBig = OtherBig { pad: [0, 1, 2, 3, 4, 5, 6, 7, 8, 9], m: 0 }
         def flat :: i64 -> Flat = \\n -> Flat { pad: FixedArray.init (\\i -> i), n }
         def third :: i64 -> ThirdBig = \\k -> ThirdBig { pad: FixedArray.init (\\i -> i), k }
         def rec a :: i64 -> own Flat -> own OtherBig -> i64
         def and b :: i64 -> own Flat -> own Flat -> i64
         def and c :: i64 -> own ThirdBig -> own OtherBig -> i64
         fn rec a n f o =
             if n == 0 then f.n + o.m
             elif n % 2 == 0 then b (n - 1) ({ f with n = f.n + 1 }) f
             else c (n - 1) (third n) o
         and b n x y = if n == 0 then x.n + y.n else a (n - 1) ({ x with n = x.n + 1 }) STATIC_OTHER
         and c n t o = if n == 0 then t.k + o.m else a (n - 1) (flat t.k) ({ o with m = o.m + 1 })",
    );
    let a_body = definition(&alias_ir, "a");
    assert!(
        a_body
            .lines()
            .any(|line| line.contains("musttail") && line.contains("@tz.fn.Main.b(")),
        "a -> b should emit musttail:\n{a_body}"
    );

    // Mixed-parameter-order forwarding cycle (`a(n, x: A, y: B)` <-> `b(n, y: B, x: A)`):
    // GD04 keeps `musttail` on `a <-> b` (and also `a -> c`) without copying any record.
    let mixed_order_source = "
record A { pad: [i64; 10], x: i64 }
record B { pad: [i64; 10], y: i64 }
def mk_a :: i64 -> A = \\x -> A { pad: FixedArray.init (\\i -> i), x }
def mk_b :: i64 -> B = \\y -> B { pad: FixedArray.init (\\i -> i), y }
def rec a :: i64 -> own A -> own B -> i64
def and b :: i64 -> own B -> own A -> i64
def and c :: i64 -> own A -> own B -> i64
fn rec a n x y =
    if n == 0 then x.x + y.y
    elif n == -1 then
        let r = a 0 ({ x with x = x.x + 1 }) y
        r + 1
    elif n < 0 then c n ({ x with x = x.x + 1 }) y
    else b (n - 1) y x
and b n y x =
    if n == 0 then x.x + y.y
    elif n < 0 then
        let r = b 0 y ({ x with x = x.x + 1 })
        r + 1
    else a (n - 1) x y
and c n x y =
    if n == 0 then x.x + y.y
    else a (n - 1) x y

test \"mixed parameter order forwarding cycle stays constant stack\" =
    assert (a 1000000 (mk_a 3) (mk_b 4) == 7)
";
    let mixed_ir = native(mixed_order_source);
    for (name, callee) in [("a", "b"), ("b", "a")] {
        let body = definition(&mixed_ir, name);
        assert!(
            body.lines().any(|line| line.contains("musttail")
                && line.contains(&format!("@tz.fn.Main.{callee}("))),
            "{name}:\n{body}"
        );
        assert!(
            !body.contains("load %tz.record.")
                && !body.contains("store %tz.record.")
                && !body.contains("memcpy"),
            "{name} should not copy records on mutual tail calls:\n{body}"
        );
    }
    let mixed_module = tsuzuri::analyze(mixed_order_source).unwrap();
    let mixed_report = tsuzuri::driver::run_tests(
        &mixed_module,
        &tsuzuri::driver::TestOptions {
            target: tsuzuri::driver::Target::Native,
            optimization: 0,
            stack_size: Some(8 << 20),
            ..Default::default()
        },
    )
    .unwrap();
    assert!(
        mixed_report.results[0].failure.is_none(),
        "{mixed_report:?}"
    );

    // GD04 (D1): Short-circuit `||` right-hand side is a guaranteed tail position, so `sc_a` and
    // `sc_b` now emit `musttail` on both directions.
    let sc_ir = native(
        "record Flat { pad: [i64; 10], n: i64 }
         def rec sc_a :: i64 -> own Flat -> bool
         def and sc_b :: i64 -> own Flat -> bool
         fn rec sc_a n f = n == 0 || sc_b (n - 1) ({ f with n = f.n + 1 })
         and sc_b n f = n == 0 || sc_a (n - 1) f",
    );
    for (name, callee) in [("sc_a", "sc_b"), ("sc_b", "sc_a")] {
        let body = definition(&sc_ir, name);
        assert!(
            body.lines().any(|line| line.contains("musttail")
                && line.contains(&format!("@tz.fn.Main.{callee}("))),
            "{name}:\n{body}"
        );
    }

    // One-sided write + swap: `os_a` updates `x` and forwards `y`, `os_b` swaps `y` and `x`.
    // Both positions stay allowed in Step 1 and propagate in Step 2 so both emit `musttail`.
    let os_ir = native(
        "record Flat { pad: [i64; 10], n: i64 }
         def rec os_a :: i64 -> own Flat -> own Flat -> i64
         def and os_b :: i64 -> own Flat -> own Flat -> i64
         fn rec os_a n x y = if n == 0 then x.n + y.n else os_b (n - 1) ({ x with n = x.n + 1 }) y
         and os_b n x y = if n == 0 then x.n + y.n else os_a (n - 1) y x",
    );
    for (name, callee) in [("os_a", "os_b"), ("os_b", "os_a")] {
        let header = os_ir
            .lines()
            .find(|line| {
                line.starts_with("define ") && line.contains(&format!("@tz.fn.Main.{name}("))
            })
            .unwrap();
        assert!(!header.contains("readonly"), "{name}: {header}");
        let body = definition(&os_ir, name);
        assert!(
            body.lines().any(|line| line.contains("musttail")
                && line.contains(&format!("@tz.fn.Main.{callee}("))),
            "{name}:\n{body}"
        );
    }

    // GD04: 3-arg swap + update (`pa3`, `pb3`, `pc3`): all mutual tail calls now emit `musttail`.
    let pa3_ir = native(
        "record A { pad: [i64; 10], x: i64 }
         record B { pad: [i64; 10], y: i64 }
         record C { pad: [i64; 10], z: i64 }
         def rec pa3 :: i64 -> own A -> own B -> own C -> i64
         def and pb3 :: i64 -> own B -> own A -> own C -> i64
         def and pc3 :: i64 -> own A -> own B -> own C -> i64
         fn rec pa3 n x y z =
             if n == 0 then x.x + y.y + z.z
             elif n < 0 then pc3 n ({ x with x = x.x + 1 }) y ({ z with z = z.z + 1 })
             else pb3 (n - 1) y x z
         and pb3 n y x z =
             if n == 0 then x.x + y.y + z.z
             else pa3 (n - 1) x y z
         and pc3 n x y z =
             if n == 0 then x.x + y.y + z.z
             else pa3 (n - 1) x y z",
    );
    for (name, callee) in [
        ("pa3", "pb3"),
        ("pa3", "pc3"),
        ("pb3", "pa3"),
        ("pc3", "pa3"),
    ] {
        let body = definition(&pa3_ir, name);
        assert!(
            body.lines().any(|line| line.contains("musttail")
                && line.contains(&format!("@tz.fn.Main.{callee}("))),
            "{name} -> {callee}:\n{body}"
        );
    }
}

#[test]
fn ga59_musttail_ir_passes_clang_verification_on_six_targets() {
    let ir = native(GA59_FLAT_REPRO);
    let clang = std::env::var_os("TSUZURI_CLANG").unwrap_or_else(|| "clang".into());
    for target in [
        "x86_64-unknown-linux-gnu",
        "aarch64-unknown-linux-gnu",
        "x86_64-pc-windows-msvc",
        "aarch64-pc-windows-msvc",
        "x86_64-pc-windows-gnu",
        "aarch64-apple-darwin",
    ] {
        let mut child = std::process::Command::new(&clang)
            .args([
                "-x",
                "ir",
                "-target",
                target,
                "-Wno-override-module",
                "-S",
                "-o",
                if cfg!(windows) { "NUL" } else { "/dev/null" },
                "-",
            ])
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .spawn()
            .expect("spawn clang");
        use std::io::Write;
        child
            .stdin
            .take()
            .unwrap()
            .write_all(ir.as_bytes())
            .unwrap();
        let output = child.wait_with_output().unwrap();
        assert!(
            output.status.success(),
            "clang rejected GA59 IR for {target}:\n{}",
            String::from_utf8_lossy(&output.stderr)
        );
    }
}

#[test]
fn gd04_case_a_three_functions_and_drop_order() {
    let source = r#"
record Acc { sum: i64, b: i64, c: i64, d: i64, e: i64 }
record Fault { code: i64, q: i64, r: i64, s: i64, t: i64 }
const ZERO: Acc = Acc { sum: 0, b: 0, c: 0, d: 0, e: 0 }

def rec ping :: i64 -> Acc -> i64 = \n x ->
    if n == 0 then x.sum else pong (n - 1) ({ x with sum = x.sum + 1 })
and pong :: i64 -> Acc -> i64 = \n x ->
    if n == 0 then x.sum
    elif n < 0 then reset n (Fault { code: n, q: 0, r: 0, s: 0, t: 0 })
    else ping (n - 1) ({ x with sum = x.sum + 1 })
and reset :: i64 -> Fault -> i64 = \n e ->
    if e.code == 0 then n else ping 0 ZERO

record Limits { max: i64, tab: i64, wrap: i64, warn: i64, stop: i64 }
record Cursor { words: i64, line: i64, column: i64, offset: i64, errors: i64 }
const LIMITS: Limits = Limits { max: 9, tab: 4, wrap: 80, warn: 1, stop: 5 }

def rec outside :: i64 -> Limits -> Cursor -> i64 = \n limits c ->
    if n == 0 then c.words + limits.max else inside (n - 1) c c
and inside :: i64 -> Cursor -> Cursor -> i64 = \n start c ->
    if n == 0 then start.words + c.words else outside (n - 1) LIMITS ({ c with words = start.words + 1 })

def rec step :: i64 -> Cursor -> Limits -> i64 = \n c k ->
    if n == 0 then c.words
    elif n < 0 then other n k c
    else next (n - 1) ({ c with words = c.words + 1 }) k
and next :: i64 -> Cursor -> Limits -> i64 = \n c k ->
    if n == 0 then c.words else step (n - 1) ({ c with words = c.words + 1 }) k
and other :: i64 -> Limits -> Cursor -> i64 = \n k c ->
    if n == 0 then c.words else step 0 c k

record Held { id: i64, log: Arc<Atomic<i64>> }
instance Drop<Held> {
    fn drop self =
        let prev = Atomic.load (Arc.get (ref self.log))
        Atomic.store (Arc.get (ref self.log)) (prev * 1000 + self.id)
}

def rec drop_ping :: i64 -> Acc -> own Arc<Atomic<i64>> -> i64 = \n x log ->
    let _held = Held { id: 100 + n, log: Arc.share (ref log) }
    if n == 0 then x.sum else drop_pong (n - 1) ({ x with sum = x.sum + 1 }) log
and drop_pong :: i64 -> Acc -> own Arc<Atomic<i64>> -> i64 = \n x log ->
    let _held = Held { id: 200 + n, log: Arc.share (ref log) }
    if n == 0 then x.sum
    elif n < 0 then drop_reset n (Fault { code: n, q: 0, r: 0, s: 0, t: 0 }) log
    else drop_ping (n - 1) ({ x with sum = x.sum + 1 }) log
and drop_reset :: i64 -> Fault -> own Arc<Atomic<i64>> -> i64 = \n e log ->
    if e.code == 0 then n else drop_ping 0 ZERO log

test "case A ping pong reset" =
    assert (ping 1000000 ZERO == 1000000)

test "case A outside inside" =
    assert (outside 1000000 LIMITS (Cursor { words: 0, line: 1, column: 1, offset: 0, errors: 0 }) == 500009)

test "case A step next other" =
    assert (step 1000000 (Cursor { words: 0, line: 1, column: 1, offset: 0, errors: 0 }) (Limits { max: 9, tab: 4, wrap: 80, warn: 1, stop: 5 }) == 1000000)

test "case A drop order" =
    let log = Arc.new (Atomic.create 0)
    let r = drop_ping 2 ZERO (Arc.share (ref log))
    assert (r == 2)
    assert (Atomic.load (Arc.get (ref log)) == 102201100)
"#;
    let ir = native(source);
    for (name, callee) in [
        ("ping", "pong"),
        ("pong", "ping"),
        ("pong", "reset"),
        ("reset", "ping"),
        ("outside", "inside"),
        ("inside", "outside"),
        ("step", "next"),
        ("next", "step"),
    ] {
        let body = definition(&ir, name);
        assert!(
            body.lines()
                .any(|l| l.contains("musttail") && l.contains(&format!("@tz.fn.Main.{callee}("))),
            "{name} -> {callee} must be musttail:\n{body}"
        );
    }
    let module = tsuzuri::analyze(source).unwrap();
    for (opt, backend) in [
        (0, tsuzuri::driver::Backend::Llvm),
        (3, tsuzuri::driver::Backend::Llvm),
        (0, tsuzuri::driver::Backend::Fast),
    ] {
        let report = tsuzuri::driver::run_tests(
            &module,
            &tsuzuri::driver::TestOptions {
                target: tsuzuri::driver::Target::Native,
                optimization: opt,
                backend,
                stack_size: Some(8 << 20),
                ..Default::default()
            },
        )
        .unwrap();
        for res in &report.results {
            assert!(
                res.failure.is_none(),
                "O{opt} {backend:?} failed {}: {:?}",
                res.case.name,
                res.failure
            );
        }
    }
}

#[test]
fn gd04_case_b_short_circuit_and_or_guaranteed_tail_and_drop_order() {
    let source = r#"
def rec even :: i64 -> bool = \n -> n == 0 || odd (n - 1)
and odd :: i64 -> bool = \n -> n != 0 && even (n - 1)

def rec all_even :: i64 -> bool = \n ->
    let text = $"{n}"
    text == "0" || all_odd (n - 1)
and all_odd :: i64 -> bool = \n ->
    let text = $"{n}"
    text != "0" && all_even (n - 1)

record Held { id: i64, log: Arc<Atomic<i64>> }
instance Drop<Held> {
    fn drop self =
        let prev = Atomic.load (Arc.get (ref self.log))
        Atomic.store (Arc.get (ref self.log)) (prev * 1000 + self.id)
}

def rec sc_a :: i64 -> own Arc<Atomic<i64>> -> bool = \n log ->
    let held = Held { id: 100 + n, log: Arc.share (ref log) }
    held.id == 100 || sc_b (n - 1) log
and sc_b :: i64 -> own Arc<Atomic<i64>> -> bool = \n log ->
    let held = Held { id: 200 + n, log: Arc.share (ref log) }
    held.id != 200 && sc_a (n - 1) log

def rec if_a :: i64 -> own Arc<Atomic<i64>> -> bool = \n log ->
    let held = Held { id: 100 + n, log: Arc.share (ref log) }
    if held.id == 100 then true else if_b (n - 1) log
and if_b :: i64 -> own Arc<Atomic<i64>> -> bool = \n log ->
    let held = Held { id: 200 + n, log: Arc.share (ref log) }
    if held.id != 200 then if_a (n - 1) log else false

test "even 1000000" = Test.is_true (even 1000000)
test "all_even 1000000" = Test.is_true (all_even 1000000)
test "short-circuit drop order matches if" =
    let sc_log = Arc.new (Atomic.create 0)
    let if_log = Arc.new (Atomic.create 0)
    assert (sc_a 2 (Arc.share (ref sc_log)))
    assert (if_a 2 (Arc.share (ref if_log)))
    assert (Atomic.load (Arc.get (ref sc_log)) == 102201100)
    assert (Atomic.load (Arc.get (ref sc_log)) == Atomic.load (Arc.get (ref if_log)))
"#;
    let ir = native(source);
    for (name, callee) in [
        ("even", "odd"),
        ("odd", "even"),
        ("all_even", "all_odd"),
        ("all_odd", "all_even"),
        ("sc_a", "sc_b"),
        ("sc_b", "sc_a"),
    ] {
        let body = definition(&ir, name);
        assert!(
            body.lines()
                .any(|l| l.contains("musttail") && l.contains(&format!("@tz.fn.Main.{callee}("))),
            "{name} -> {callee} must be musttail:\n{body}"
        );
    }
    let module = tsuzuri::analyze(source).unwrap();
    for (opt, backend) in [
        (0, tsuzuri::driver::Backend::Llvm),
        (3, tsuzuri::driver::Backend::Llvm),
        (0, tsuzuri::driver::Backend::Fast),
    ] {
        let report = tsuzuri::driver::run_tests(
            &module,
            &tsuzuri::driver::TestOptions {
                target: tsuzuri::driver::Target::Native,
                optimization: opt,
                backend,
                stack_size: Some(8 << 20),
                ..Default::default()
            },
        )
        .unwrap();
        for res in &report.results {
            assert!(
                res.failure.is_none(),
                "O{opt} {backend:?} failed {}: {:?}",
                res.case.name,
                res.failure
            );
        }
    }
}

#[test]
fn gd04_case_c_different_types_owned_arc_small_large_and_runtime_select() {
    let source = r#"
record Work { done: i64, a: i64, b: i64, c: i64, d: i64 }
record Rest { done: i64, x: i64, y: i64, z: i64, w: i64 }
const START: Work = Work { done: 7, a: 0, b: 0, c: 0, d: 0 }

def rec work :: i64 -> Work -> i64 = \n s ->
    if n == 0 then s.done
    else rest (n - 1) (Rest { done: s.done + 1, x: s.a, y: s.b, z: s.c, w: s.d })
and rest :: i64 -> Rest -> i64 = \n s ->
    if n == 0 then s.done
    else work (n - 1) (Work { done: s.done, a: s.x, b: s.y, c: s.z, d: s.w })

record Job { name: string, done: i64, a: i64, b: i64, c: i64, d: i64, e: i64, f: i64, g: i64 }
record Log { text: string, done: i64, a: i64, b: i64, c: i64, d: i64, e: i64, f: i64, g: i64 }
def job :: own string -> i64 -> Job = \name done -> Job { name, done, a: 0, b: 0, c: 0, d: 0, e: 0, f: 0, g: 0 }
def log :: own string -> i64 -> Log = \text done -> Log { text, done, a: 0, b: 0, c: 0, d: 0, e: 0, f: 0, g: 0 }

def rec run_job :: i64 -> own Job -> i64 = \n s ->
    if n == 0 then s.done else run_log (n - 1) (log s.name (s.done + 1))
and run_log :: i64 -> own Log -> i64 = \n s ->
    if n == 0 then s.done else run_job (n - 1) (job s.text s.done)

def rec mix_work :: i64 -> Work -> i64 = \n s ->
    if n == 0 then s.done else mix_note (n - 1) (log $"{n}" (s.done + 1))
and mix_note :: i64 -> own Log -> i64 = \n s ->
    if n == 0 then s.done else mix_work (n - 1) (Work { done: s.done, a: 0, b: 0, c: 0, d: 0 })

def rec one_const :: i64 -> Work -> i64 = \n w ->
    if n == 0 then w.done else two_const (n - 1) (Arc.new (w.done + n))
and two_const :: i64 -> own Arc<i64> -> i64 = \n a ->
    if n == 0 then (deref (Arc.get a)) else one_const (n - 1) START

def rec one_fresh :: i64 -> Work -> i64 = \n w ->
    if n == 0 then w.done else two_fresh (n - 1) (Arc.new (w.done + 1))
and two_fresh :: i64 -> own Arc<i64> -> i64 = \n a ->
    if n == 0 then (deref (Arc.get a))
    else one_fresh (n - 1) (Work { done: deref (Arc.get a), a: 0, b: 0, c: 0, d: 0 })

record Row { a: i64, b: i64, c: i64, d: i64, e: i64, f: i64, g: i64, h: i64 }
record Small { n: i64, a: i64, b: i64, c: i64, d: i64 }
record Large { n: i64, x: Row, y: Row }
const ROW: Row = Row { a: 1, b: 2, c: 3, d: 4, e: 5, f: 6, g: 7, h: 8 }

def rec small :: i64 -> Small -> i64 = \n s ->
    if n == 0 then s.n + s.a
    else large (n - 1) (Large { n: s.n + 1, x: ROW, y: { ROW with h = s.a + 1 } })
and large :: i64 -> Large -> i64 = \n s ->
    if n == 0 then s.n + s.y.h
    else small (n - 1) (Small { n: s.n + 1, a: s.y.h, b: 0, c: 0, d: 0 })

def total :: i64 -> i64 = \n -> small n (Small { n: 0, a: 0, b: 0, c: 0, d: 0 })

// 3-function runtime-selected compartment swap (all 5 fields read so not scalarized):
def rec swap_a :: i64 -> Work -> Work -> i64 = \n p q ->
    if n == 0 then p.done + p.a + p.b + p.c + p.d + q.done + q.a + q.b + q.c + q.d
    else swap_b (n - 1) q p
and swap_b :: i64 -> Work -> Work -> i64 = \n p q ->
    if n == 0 then p.done + p.a + p.b + p.c + p.d + q.done + q.a + q.b + q.c + q.d
    else swap_c (n - 1) q p
and swap_c :: i64 -> Work -> Work -> i64 = \n p q ->
    if n == 0 then p.done + p.a + p.b + p.c + p.d + q.done + q.a + q.b + q.c + q.d
    else swap_a (n - 1) q (Work { done: p.done + 1, a: p.a, b: p.b, c: p.c, d: p.d })

// Rational-field mutual-tail group where `rat_skip` takes a different record type and ignores
// its parameter so the unused decomposed `r64` slot (`{ i64, i64 }`) must be padded with
// `zeroinitializer`, not `0`.
record RatState { value: r64, a: i64, b: i64, c: i64, d: i64 }
record RatSkip { a: i64, b: i64, c: i64, d: i64, e: i64 }
def rec rat_read :: i64 -> RatState -> i64 = \n s ->
    if n == 0 then (if s.value == 3r64 / 2r64 then 32 else 12)
    else rat_skip (n - 1) (RatSkip { a: 1, b: 2, c: 3, d: 4, e: 5 })
and rat_skip :: i64 -> RatSkip -> i64 = \n _s ->
    if n == 0 then 0
    else rat_read (n - 1) (RatState { value: 3r64 / 2r64, a: 0, b: 0, c: 0, d: 0 })

test "case C work rest" =
    assert (work 1000000 (Work { done: 0, a: 0, b: 0, c: 0, d: 0 }) == 500000)

test "case C run_job and mix_work" =
    assert (run_job 1000000 (job "a" 0) == 500000)
    assert (mix_work 1000000 (Work { done: 0, a: 0, b: 0, c: 0, d: 0 }) == 500000)

test "case C one two with Arc" =
    assert (one_const 1000000 START == 7)
    assert (one_fresh 1000000 START == 500007)

test "small large direct and indirect callers" =
    assert (total 1 == 2)
    assert (total 2 == 3)
    assert (total 7 == 11)
    assert (total 1000000 == 1500000)
    let f = small
    let z = Small { n: 0, a: 0, b: 0, c: 0, d: 0 }
    assert (f 7 z == 11)
    let mapped = Array.map (\n -> f n z) [1, 2, 7]
    assert (mapped[0] == 2 && mapped[1] == 3 && mapped[2] == 11)
    let folded = Array.fold (\acc n -> acc + f n z) 0 [1, 2, 7]
    assert (folded == 16)

test "three-function runtime scratch slot selection" =
    let w0 = Work { done: 1, a: 2, b: 3, c: 4, d: 5 }
    let w1 = Work { done: 10, a: 20, b: 30, c: 40, d: 50 }
    assert (swap_a 6 w0 w1 == 167)
    assert (swap_a 90000 w0 w1 == 30165)

test "rational field scalarization pads unused r64 slot with zeroinitializer" =
    assert (rat_read 10000 (RatState { value: 1r64 / 2r64, a: 0, b: 0, c: 0, d: 0 }) == 32)
    assert (rat_read 0 (RatState { value: 1r64 / 2r64, a: 0, b: 0, c: 0, d: 0 }) == 12)
"#;
    let ir = native(source);
    // `one_const` / `two_const` already passed `promoted_safe`, so it must NOT get `%tz.scratch`.
    let one_const_hdr = ir
        .lines()
        .find(|l| l.starts_with("define ") && l.contains("@tz.fn.Main.one_const("))
        .unwrap();
    assert!(!one_const_hdr.contains("%tz.scratch"), "{one_const_hdr}");
    // `one_fresh` / `two_fresh` uses `%tz.scratch` and emits `musttail`.
    let two_fresh_body = definition(&ir, "two_fresh");
    assert!(
        two_fresh_body
            .lines()
            .any(|l| l.contains("musttail") && l.contains("@tz.fn.Main.one_fresh(")),
        "{two_fresh_body}"
    );
    let rat_read_body = definition(&ir, "rat_read");
    assert!(
        rat_read_body
            .lines()
            .any(|l| l.contains("musttail") && l.contains("@tz.fn.Main.rat_skip(")),
        "{rat_read_body}"
    );
    assert!(
        rat_read_body.contains("{ i64, i64 } zeroinitializer"),
        "unused rational slot should pad with zeroinitializer:\n{rat_read_body}"
    );
    let module = tsuzuri::analyze(source).unwrap();
    for (opt, backend) in [
        (0, tsuzuri::driver::Backend::Llvm),
        (3, tsuzuri::driver::Backend::Llvm),
        (0, tsuzuri::driver::Backend::Fast),
    ] {
        let report = tsuzuri::driver::run_tests(
            &module,
            &tsuzuri::driver::TestOptions {
                target: tsuzuri::driver::Target::Native,
                optimization: opt,
                backend,
                stack_size: Some(8 << 20),
                ..Default::default()
            },
        )
        .unwrap();
        for res in &report.results {
            assert!(
                res.failure.is_none(),
                "O{opt} {backend:?} failed {}: {:?}",
                res.case.name,
                res.failure
            );
        }
    }
}

#[test]
fn ps21_two_level_list_loops_owned_borrowed_and_by_tail() {
    let source = r#"
def rec build :: own i64 -> own [|i64|] -> [|i64|] = \n acc ->
    if n == 0 then acc else build (n - 1) (List.cons n acc)

def rec sum_rec :: own [|i64|] -> i64 = \xs ->
    match xs with
    | [||] -> 0
    | v :: rest -> (v * 3 + 1) + sum_rec rest

def rec by_pattern :: own [|i64|] -> own i64 -> i64 = \xs acc ->
    match xs with
    | [||] -> acc
    | v :: rest -> by_pattern rest (acc + v)

def rec by_tail :: own [|i64|] -> own i64 -> i64 = \xs acc ->
    if List.is_empty (ref xs) then acc
    else
        let v = List.head (ref xs)
        by_tail (List.tail xs) (acc + v)

def rec by_ref_pattern :: ref [|i64|] -> own i64 -> i64 = \xs acc ->
    match xs with
    | [||] -> acc
    | v :: rest -> by_ref_pattern (ref rest) (acc + v)

def rec find_owned :: own [|i64|] -> own i64 -> i64 = \xs target ->
    match xs with
    | [||] -> -1
    | v :: rest -> if v == target then v else find_owned rest target

def rec sum_strings :: own [|string|] -> own i64 -> i64 = \xs acc ->
    match xs with
    | [||] -> acc
    | s :: rest -> sum_strings rest (acc + s.length)

def rec find_string :: own [|string|] -> own i64 -> i64 = \xs want ->
    match xs with
    | [||] -> -1
    | s :: rest -> if s.length == want then s.length else find_string rest want

def pop_non_copy :: own [|string|] -> i64 = \xs ->
    match xs with
    | [||] -> 0
    | head :: tail -> head.length + tail.length

def rec build_strings :: own i64 -> own [|string|] -> [|string|] = \n acc ->
    if n == 0 then acc else build_strings (n - 1) (List.cons (str n) acc)

test "two-level list loops match across chunks and early exits" =
    let xs = build 5000 [||]
    let expected = 5000 * 5001 / 2
    assert (by_ref_pattern (ref xs) 0 == expected)
    assert (by_pattern (List.copy (ref xs)) 0 == expected)
    assert (by_tail (List.copy (ref xs)) 0 == expected)
    assert (sum_rec (List.copy (ref xs)) == expected * 3 + 5000)
    assert (find_owned (List.copy (ref xs)) 2500 == 2500)
    assert (find_owned (List.copy (ref xs)) 99999 == -1)
    assert (sum_rec [||] == 0)
    assert (by_pattern [||] 7 == 7)
    assert (by_tail [||] 9 == 9)
    assert (sum_strings (build_strings 300 [||]) 0 == 792)
    assert (find_string (build_strings 300 [||]) 3 == 3)
    assert (find_string (build_strings 300 [||]) 9 == -1)
    assert (pop_non_copy (build_strings 300 [||]) == 300)
"#;
    let ir = native(source);
    for (name, expect_free) in [
        ("sum_rec", true),
        ("by_pattern", true),
        ("by_tail", true),
        ("by_ref_pattern", false),
    ] {
        let body = definition(&ir, name);
        assert!(body.contains("br label %loop"), "{name}\n{body}");
        assert!(
            body.contains("add nuw i64 "),
            "{name} should emit inner counted slice loop:\n{body}"
        );
        assert!(
            !body.contains("call fastcc") && !body.contains("llvm.trap"),
            "{name} should have no per-element list helper calls or bounds traps:\n{body}"
        );
        assert_eq!(
            body.contains("call void @tz.free("),
            expect_free,
            "{name}\n{body}"
        );
    }
    let module = analyze(source).unwrap();
    for opt in [0, 3] {
        let report = tsuzuri::driver::run_tests(
            &module,
            &tsuzuri::driver::TestOptions {
                target: tsuzuri::driver::Target::Native,
                optimization: opt,
                ..Default::default()
            },
        )
        .unwrap();
        for res in &report.results {
            assert!(res.failure.is_none(), "O{opt}: {:?}", res.failure);
        }
    }
}

#[test]
fn ps21_projected_shared_borrow_and_multibranch_unroll() {
    let source = r#"
union Tree = Leaf | Node of Tree * i64 * Tree

def rec member :: ref Tree -> own i64 -> bool = \tree key ->
    match tree with
    | Leaf -> false
    | Node (l, k, r) ->
        if key == k then true
        elif key < k then member (ref l) key
        else member (ref r) key

def rec tree_sum :: ref Tree -> i64 = \tree ->
    match tree with
    | Leaf -> 0
    | Node (l, k, r) -> tree_sum (ref l) + k + tree_sum (ref r)

def rec dc :: ref [i64] -> own i64 -> own i64 -> i64 = \xs lo hi ->
    if hi - lo <= 8 then
        let mut t = 0
        for i in lo ..< hi do t = t + xs[i]
        t
    else
        let mid = lo + (hi - lo) / 2
        dc xs lo mid + dc xs mid hi

def rec build_right_skewed :: own i64 -> own Tree -> Tree = \n acc ->
    if n == 0 then acc else build_right_skewed (n - 1) (Node (Leaf, n, acc))

def rec build_balanced :: own i64 -> own i64 -> Tree = \lo hi ->
    if lo >= hi then Leaf
    else
        let mid = lo + (hi - lo) / 2
        Node (build_balanced lo mid, mid, build_balanced (mid + 1) hi)

test "projected sub-borrow loops and unrolled multi-branch recursion" =
    let bal = build_balanced 0 200
    assert (member (ref bal) 137)
    assert (!member (ref bal) 999)
    assert (tree_sum (ref bal) == 200 * 199 / 2)
    let skewed = build_right_skewed 5000 Leaf
    assert (member (ref skewed) 5000)
    assert (tree_sum (ref skewed) == 5000 * 5001 / 2)
    let xs = new [i64](1000, \i -> i + 1)
    assert (dc (ref xs) 0 xs.length == 1000 * 1001 / 2)
"#;
    let module = analyze(source).unwrap();
    let ir = llvm::emit_simplified(
        &module,
        llvm::EmitOptions {
            entry: llvm::Entry::Library,
            wasm: false,
            debug_output: false,
            runtime_objects: false,
            wasm_simd128: false,
            allocator: llvm::Allocator::System,
            f16: llvm::F16Path::Soft,
        },
    )
    .unwrap();
    let member_ir = definition(&ir, "member");
    assert!(member_ir.contains("br label %loop"), "{member_ir}");
    assert!(
        !member_ir.contains("@tz.fn.Main.member("),
        "member should loop with zero recursive calls:\n{member_ir}"
    );
    let tree_sum_ir = definition(&ir, "tree_sum");
    assert!(
        tree_sum_ir.contains("br label %loop"),
        "tree_sum right branch should jump to loop:\n{tree_sum_ir}"
    );
    assert!(
        tree_sum_ir.matches("icmp eq ptr ").count() >= 2,
        "tree_sum left branch should inline 1-level Leaf check:\n{tree_sum_ir}"
    );
    let dc_ir = definition(&ir, "dc");
    assert!(dc_ir.contains("br label %loop"), "{dc_ir}");
    assert!(
        dc_ir.matches("icmp sle i64 ").count() >= 2,
        "dc left branch should inline 1-level base-case check:\n{dc_ir}"
    );
    for opt in [0, 3] {
        let report = tsuzuri::driver::run_tests(
            &module,
            &tsuzuri::driver::TestOptions {
                target: tsuzuri::driver::Target::Native,
                optimization: opt,
                ..Default::default()
            },
        )
        .unwrap();
        for res in &report.results {
            assert!(res.failure.is_none(), "O{opt}: {:?}", res.failure);
        }
    }
}

#[test]
fn ps21_multi_arg_pipe_and_explicit_return_self_tail() {
    let source = r#"
def rec sum_pipe :: ref [i64] -> own i64 -> own i64 -> i64 = \xs i acc ->
    if i >= xs.length then acc else (acc + xs[i]) |> sum_pipe xs (i + 1)

def mark :: ref Atomic<i64> -> own i64 -> i64 = \log digit ->
    let cur = Atomic.load log
    Atomic.store log (cur * 10 + digit)
    cur * 10 + digit

def rec pipe_order :: ref Atomic<i64> -> own i64 -> own i64 -> own i64 -> i64 = \log n a b ->
    if n == 0 then Atomic.load log + a * 0 + b * 0
    else (mark log 1) |> pipe_order log (n - 1) (mark log 2)

def rec sum_return :: own i64 -> own i64 -> i64 = \n acc ->
    if n == 0 then return acc
    let label = (if n > 0 then "ab" else "abc") + "z"
    sum_return (n - 1) (acc + n + label.length - 3)

def rec explicit_return :: own i64 -> own i64 -> i64 = \n acc ->
    if n == 0 then acc
    else return explicit_return (n - 1) (acc + n)

test "multi-arg pipe preserves left-first order and early return preserves self-tail loop" =
    let xs = new [i64](1000, \i -> i + 1)
    assert (sum_pipe (ref xs) 0 0 == 1000 * 1001 / 2)
    let log = Atomic.create 0
    assert (pipe_order (ref log) 2 0 0 == 1212)
    assert (sum_return 50000 0 == 50000 * 50001 / 2)
    assert (explicit_return 100 0 == 100 * 101 / 2)
"#;
    let ir = native(source);
    for name in ["sum_pipe", "pipe_order", "sum_return"] {
        let body = definition(&ir, name);
        assert!(body.contains("br label %loop"), "{name}\n{body}");
        assert!(
            !body.contains(&format!("@tz.fn.Main.{name}(")),
            "{name} should loop without recursive calls:\n{body}"
        );
    }
    let explicit_ir = definition(&ir, "explicit_return");
    assert!(
        explicit_ir.contains("@tz.fn.Main.explicit_return("),
        "explicit `return f x` must remain a normal call per _docs/language.md:\n{explicit_ir}"
    );
    let sum_pipe_ir = definition(&ir, "sum_pipe");
    assert!(
        !sum_pipe_ir.contains("llvm.trap"),
        "SCC entry range fixed-point should eliminate xs[i] bounds check in sum_pipe:\n{sum_pipe_ir}"
    );
    let module = analyze(source).unwrap();
    for opt in [0, 3] {
        let report = tsuzuri::driver::run_tests(
            &module,
            &tsuzuri::driver::TestOptions {
                target: tsuzuri::driver::Target::Native,
                optimization: opt,
                ..Default::default()
            },
        )
        .unwrap();
        for res in &report.results {
            assert!(res.failure.is_none(), "O{opt}: {:?}", res.failure);
        }
    }
}

#[test]
fn ps21_mutual_tail_scc_fusion_and_range_bounds() {
    let source = r#"
def rec st_a :: ref [i64] -> own i64 -> own i64 -> i64 = \xs i acc ->
    if i >= xs.length then acc
    else
        let v = xs[i]
        if (v & 3) == 0 then st_b xs (i + 1) (acc + v) else st_a xs (i + 1) (acc + v)
and st_b :: ref [i64] -> own i64 -> own i64 -> i64 = \xs i acc ->
    if i >= xs.length then acc
    else
        let v = xs[i]
        if (v & 3) == 1 then st_a xs (i + 1) (acc ^ v) else st_b xs (i + 1) (acc ^ v)

def run_machine :: ref [i64] -> i64 = \xs -> st_a xs 0 0

test "fused shared-borrow mutual state machine matches imperative loop" =
    let xs = new [i64](5000, \i -> i * 7 + 3)
    let mut state = 0
    let mut acc = 0
    for v in xs do
        if state == 0 then
            acc = acc + v
            if (v & 3) == 0 then state = 1
        else
            acc = acc ^ v
            if (v & 3) == 1 then state = 0
    assert (run_machine (ref xs) == acc)
"#;
    let ir = native(source);
    let worker_hdr = ir
        .lines()
        .find(|l| l.starts_with("define ") && l.contains("@tz.fn.Main.$mutual.st_a."))
        .unwrap_or_else(|| panic!("expected fused $mutual.st_a worker:\n{ir}"));
    let worker_name = worker_hdr
        .split("@tz.fn.Main.")
        .nth(1)
        .unwrap()
        .split('(')
        .next()
        .unwrap();
    let worker_ir = definition(&ir, worker_name);
    assert!(worker_ir.contains("br label %loop"), "{worker_ir}");
    assert!(worker_ir.contains("switch i32 "), "{worker_ir}");
    assert!(
        !worker_ir.contains("call fastcc"),
        "fused worker should have zero inter-function calls:\n{worker_ir}"
    );
    assert!(
        !worker_ir.contains("icmp ult i64 %p2"),
        "fused worker with dead secondary wrapper pruned should eliminate xs[i] bounds checks:\n{worker_ir}"
    );

    // On WebAssembly without tail calls, `even`/`odd` also fuse into a single state-machine loop.
    let wasm_module = analyze(EVEN_ODD).unwrap();
    let wasm_ir = llvm::emit_target(&wasm_module, llvm::Entry::Library, true).unwrap();
    assert!(!wasm_ir.contains("musttail"), "{wasm_ir}");
    assert!(
        wasm_ir.contains("@tz.fn.Main.$mutual.even.") && wasm_ir.contains("switch i32 "),
        "Wasm mutual recursion should fuse into a single switch loop:\n{wasm_ir}"
    );

    let module = analyze(source).unwrap();
    for opt in [0, 3] {
        let report = tsuzuri::driver::run_tests(
            &module,
            &tsuzuri::driver::TestOptions {
                target: tsuzuri::driver::Target::Native,
                optimization: opt,
                ..Default::default()
            },
        )
        .unwrap();
        for res in &report.results {
            assert!(res.failure.is_none(), "O{opt}: {:?}", res.failure);
        }
    }
}

#[test]
fn ps21_linear_recurrence_dp_and_scc_escape_precision() {
    let source = r#"
def rec fib :: own i64 -> i64 = \n ->
    if n <= 1 then n else fib (n - 1) + fib (n - 2)

def rec helper :: ref [i64] -> own i64 -> own i64 -> i64 = \xs i acc ->
    if i >= xs.length then acc else helper xs (i + 1) (acc + xs[i])

def rec outer :: own i64 -> own i64 -> i64 = \n acc ->
    if n == 0 then acc
    else
        let local_arr = [1, 2, 3, 4]
        outer (n - 1) (acc + helper (ref local_arr) 0 0)

test "linear recurrence runs in O(n) and cross-SCC local array stays on stack" =
    assert (fib 20 == 6765)
    assert (fib 0 == 0)
    assert (fib 1 == 1)
    assert (fib (-3) == -3)
    assert (outer 10 0 == 100)
"#;
    let module = analyze(source).unwrap();
    let ir = llvm::emit_simplified(
        &module,
        llvm::EmitOptions {
            entry: llvm::Entry::Library,
            wasm: false,
            debug_output: false,
            runtime_objects: false,
            wasm_simd128: false,
            allocator: llvm::Allocator::System,
            f16: llvm::F16Path::Soft,
        },
    )
    .unwrap();
    let fib_ir = definition(&ir, "fib");
    assert!(
        !fib_ir.contains("@tz.fn.Main.fib("),
        "fib should lower to an iterative DP loop:\n{fib_ir}"
    );
    let outer_ir = definition(&ir, "outer");
    assert!(
        !outer_ir.contains("@tz.alloc("),
        "local_arr passed only to independent recursive SCC `helper` should stay on the stack:\n{outer_ir}"
    );
    for opt in [0, 3] {
        let report = tsuzuri::driver::run_tests(
            &module,
            &tsuzuri::driver::TestOptions {
                target: tsuzuri::driver::Target::Native,
                optimization: opt,
                ..Default::default()
            },
        )
        .unwrap();
        for res in &report.results {
            assert!(res.failure.is_none(), "O{opt}: {:?}", res.failure);
        }
    }
    // At -O3 (with simplification enabled), `fib 50` completes instantaneously via the DP loop.
    let fib50 = analyze(
        "def rec fib :: own i64 -> i64 = \\n -> if n <= 1 then n else fib (n - 1) + fib (n - 2)\n\
         test \"fib 50\" = assert (fib 50 == 12586269025)\n",
    )
    .unwrap();
    let report = tsuzuri::driver::run_tests(
        &fib50,
        &tsuzuri::driver::TestOptions {
            target: tsuzuri::driver::Target::Native,
            optimization: 3,
            ..Default::default()
        },
    )
    .unwrap();
    for res in &report.results {
        assert!(res.failure.is_none(), "fib 50 O3: {:?}", res.failure);
    }
}

#[test]
fn ps21_mutual_tail_scc_respects_observable_user_drop_order() {
    let drop_source = r#"
extern "drop_log" def drop_log :: own i64 -> unit

record Guard { id: i64 }

instance Drop<Guard> {
    fn drop self = drop_log self.id
}

def rec bounce :: own i64 -> i64
    def and rebound :: own i64 -> i64
fn rec bounce n =
    let held = Guard { id: 100 + n }
    if n == 0 then held.id else rebound (n - 1)
and rebound n =
    let held = Guard { id: 200 + n }
    if n == 0 then held.id else bounce (n - 1)

export def run :: i64 = bounce 2
"#;
    let drop_module = analyze(drop_source).unwrap();
    let wasm_drop_ir = llvm::emit_with_options(
        &drop_module,
        llvm::EmitOptions {
            entry: llvm::Entry::Library,
            wasm: true,
            debug_output: false,
            runtime_objects: false,
            wasm_simd128: false,
            allocator: llvm::Allocator::System,
            f16: llvm::F16Path::Soft,
        },
    )
    .unwrap();
    assert!(
        !wasm_drop_ir.contains("@tz.fn.Main.$mutual."),
        "wasm32 mutual recursion with user Drop must not fuse into a self-tail loop:\n{wasm_drop_ir}"
    );

    let pure_source = r#"
def rec even :: own i64 -> bool = \n -> if n == 0 then true else odd (n - 1)
and odd :: own i64 -> bool = \n -> if n == 0 then false else even (n - 1)

export def run :: own i64 -> bool = \n -> even n
"#;
    let pure_module = analyze(pure_source).unwrap();
    let wasm_pure_ir = llvm::emit_with_options(
        &pure_module,
        llvm::EmitOptions {
            entry: llvm::Entry::Library,
            wasm: true,
            debug_output: false,
            runtime_objects: false,
            wasm_simd128: false,
            allocator: llvm::Allocator::System,
            f16: llvm::F16Path::Soft,
        },
    )
    .unwrap();
    assert!(
        wasm_pure_ir.contains("@tz.fn.Main.$mutual."),
        "pure wasm32 mutual recursion should still fuse into a state-machine loop:\n{wasm_pure_ir}"
    );
}
