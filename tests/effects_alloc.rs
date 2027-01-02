//! A20 Phase 3: the `alloc` rule (appendix C of A20) through `@no_alloc`. Each case is one row of
//! the rule; the expected verdicts follow the emitter's own behavior, which
//! `tests/effects_alloc_conservative.rs` checks against the IR of the whole corpus.

use tsuzuri::{analyze, analyze_current};

const MAIN: &str = "def main :: unit -> i32 = \\() -> 0\n";
const PRELUDE: &str = "record P { x: i64, y: i64 }\nunion Tree = Leaf | Node of (Tree * i64 * Tree)\n\
                       def takes :: string -> i64 = \\s -> s.length\n\
                       def borrows :: ref string -> i64 = \\s -> s.length\n\
                       def owns :: own string -> i64 = \\s -> s.length\n\
                       def curry_add :: i64 -> i64 -> i64 = \\a b -> a + b\n";

fn verdict(function: &str) -> Result<(), String> {
    let source = format!("{PRELUDE}@no_alloc\n{function}\n{MAIN}");
    match analyze(&source) {
        Ok(_) => Ok(()),
        Err(error) => {
            assert_eq!(error.code, "E1031", "{source}\n{}", error.message);
            assert_eq!(
                error.kind,
                Some("effect_alloc_in_no_alloc"),
                "{}",
                error.message
            );
            Err(error.message.clone())
        }
    }
}

fn no_alloc(function: &str) {
    if let Err(message) = verdict(function) {
        panic!("expected no alloc: {function}\n{message}");
    }
}

fn alloc(function: &str, what: &str) {
    match verdict(function) {
        Ok(()) => panic!("expected alloc: {function}"),
        Err(message) => assert!(message.contains(what), "{function}\n{message}"),
    }
}

#[test]
fn scalars_records_and_tuples_are_not_alloc() {
    no_alloc("def f :: i64 -> i64 = \\n -> n * 2 + 1");
    no_alloc("def f :: i64 -> P = \\n -> P { x: n, y: n + 1 }");
    no_alloc("def f :: i64 -> (i64 * bool) = \\n -> (n, n > 0)");
}

#[test]
fn array_literal_read_in_place_is_not_alloc() {
    no_alloc("def f :: i64 -> i64 = \\n ->\n    let xs = [1, 2, 3]\n    xs[0] + n");
    no_alloc(
        "def f :: i64 -> i64 = \\n ->\n    let mut total = 0\n    for i in 0 .. n do\n        let xs = [i, i + 1]\n        total = total + xs[1]\n    total",
    );
}

#[test]
fn returned_array_literal_is_alloc() {
    alloc(
        "def f :: i64 -> [i64] = \\n -> [n, n + 1, n + 2]",
        "leaves its slot, so it is copied to the heap",
    );
}

#[test]
fn new_array_is_alloc() {
    alloc(
        "def f :: i64 -> i64 = \\n ->\n    let xs = new [1, 2, 3]\n    xs[0] + n",
        "allocates an array or list",
    );
}

#[test]
fn string_literal_read_in_place_is_not_alloc() {
    no_alloc("def f :: i64 -> i64 = \\n ->\n    let s = \"hello\"\n    s.length + n");
    no_alloc("def f :: i64 -> bool = \\n -> String.has_pfx \"he\" \"hello\"");
    no_alloc("def f :: i64 -> i64 = \\n ->\n    let s = \"hello\"\n    (ref s |> borrows) + n");
    // In the current edition (2028), `takes :: string -> i64` borrows its parameter.
    let current = format!(
        "{PRELUDE}@no_alloc\ndef f :: i64 -> i64 = \\n ->\n    let s = \"hello\"\n    (s |> takes) + n\n{MAIN}"
    );
    analyze_current(&current).unwrap_or_else(|error| panic!("{current}\n{}", error.message));
}

#[test]
fn moved_string_literal_is_alloc() {
    alloc(
        "def f :: i64 -> i64 = \\n -> takes \"hello\" + n",
        "leaves its slot, so it is copied to the heap",
    );
    alloc(
        "def f :: i64 -> string = \\_n -> \"hello\"",
        "leaves its slot",
    );
    alloc(
        "def f :: i64 -> i64 = \\n ->\n    let s = \"hello\"\n    (s |> owns) + n",
        "leaves its slot",
    );
    alloc(
        "def f :: i64 -> i64 = \\n ->\n    let s = \"hello\"\n    match s |> Maybe.Some with\n    | Maybe.Some t -> t.length + n\n    | Maybe.None -> n",
        "leaves its slot",
    );
    alloc(
        "def f :: i64 -> i64 = \\n ->\n    let s = \"hello\"\n    let g = \\(x: string) -> x.length\n    (s |> g) + n",
        "leaves its slot",
    );
}

#[test]
fn empty_string_literal_is_not_alloc() {
    no_alloc("def f :: i64 -> string = \\_n -> \"\"");
}

#[test]
fn interpolation_and_concatenation_are_alloc() {
    alloc(
        "def f :: ref string -> ref string -> string = \\a b -> $\"{a}{b}\"",
        "builds a new string",
    );
}

#[test]
fn large_literal_is_alloc() {
    let elements = vec!["1"; 9000].join(", ");
    alloc(
        &format!("def f :: i64 -> i64 = \\n ->\n    let xs = [{elements}]\n    xs[0] + n"),
        "is larger than 65536 bytes",
    );
    let elements = vec!["1"; 2000].join(", ");
    no_alloc(&format!(
        "def f :: i64 -> i64 = \\n ->\n    let xs = [{elements}]\n    xs[0] + n"
    ));
}

#[test]
fn closure_without_captures_is_not_alloc() {
    no_alloc("def f :: i64 -> i64 = \\n ->\n    let g = \\x -> x * 2\n    g (g n)");
}

#[test]
fn capturing_closure_is_alloc() {
    alloc(
        "def f :: ref [i64] -> i64 -> i64 = \\xs n -> Array.fold (\\acc x -> acc + x + n) 0 xs",
        "needs a closure environment",
    );
}

#[test]
fn recursive_union_node_is_alloc() {
    alloc(
        "def f :: i64 -> Tree = \\n -> Node (Leaf, n, Leaf)",
        "creates a heap-allocated node of a recursive union",
    );
}

#[test]
fn partial_application_is_alloc() {
    alloc(
        "def f :: i64 -> i64 = \\n ->\n    let add = curry_add n\n    add 1",
        "needs a closure environment",
    );
}

#[test]
fn giving_a_function_to_its_own_first_argument_is_alloc() {
    let uses = "\ndef use_one :: own (i64 -> i64) -> i64 = \\g -> g 1\n\
                def use_two :: own (i64 -> i64 -> i64) -> i64 = \\g -> g 1 2";
    // The call applies `g` to its first argument before it evaluates the second one, so `g` is
    // not copied for `foldr` or `g 1 (use_two g)` (unlike `g (use_two g) 1`). Under GE21, calling
    // a 2-argument function-value parameter `g` directly in a `@no_alloc` function is rejected
    // for partial-application allocation (`needs a closure environment`), while calling an
    // unattributed `foldr` with a named 2-argument function (`curry_add`) stays `@no_alloc`.
    alloc(
        "def rec foldr :: own (i64 -> i64 -> i64) -> i64 -> i64 -> i64 = \\g last i ->\n    if i == 0 then last else g i (foldr g last (i - 1))",
        "needs a closure environment",
    );
    alloc(
        &format!("def f :: own (i64 -> i64 -> i64) -> i64 = \\g -> g 1 (use_two g){uses}"),
        "needs a closure environment",
    );
    no_alloc(
        "def run_foldr :: i64 -> i64 = \\i -> foldr curry_add 0 i\n\
         def rec foldr :: own (i64 -> i64 -> i64) -> i64 -> i64 -> i64 = \\g last i ->\n    if i == 0 then last else g i (foldr g last (i - 1))",
    );
    // It does not apply `g` at all where its first argument leaves the function.
    no_alloc(&format!(
        "def f :: own (i64 -> i64) -> bool -> i64 = \\g stop -> g (if stop then return use_one g else 3){uses}"
    ));
    alloc(
        &format!("def f :: own (i64 -> i64) -> i64 = \\g -> g (use_one g){uses}"),
        "copies a function value",
    );
    alloc(
        &format!("def f :: own (i64 -> i64 -> i64) -> i64 = \\g -> g (use_two g) 1{uses}"),
        "copies a function value",
    );
}

/// GE18 / GE21: a pipe has the verdict of the call that it is (`n |> f` of `f n`, `n |> g a` of
/// `g a n`, `n |> g a b` of `g a b n`). Direct and piped calls through immutable local aliases of
/// named functions (`let g = curry_add`, transitively `let h = g`) are saturated direct calls and
/// do not allocate; multi-argument calls of unknown function values (parameters, mutable locals,
/// or branches) allocate in both forms.
#[test]
fn pipe_has_the_verdict_of_its_call() {
    let extras = "\ndef inc :: i64 -> i64 = \\x -> x + 1\n\
                  def dec :: i64 -> i64 = \\x -> x - 1\n\
                  def curry_sub :: i64 -> i64 -> i64 = \\a b -> a - b\n\
                  def add3 :: i64 -> i64 -> i64 -> i64 = \\a b c -> a + b + c";
    // The call borrows the function value in both forms.
    for body in ["f n", "n |> f", "f (f n)", "n |> f |> f"] {
        no_alloc(&format!(
            "def apply :: (i64 -> i64) -> i64 -> i64 = \\f n -> {body}"
        ));
    }
    no_alloc("def apply :: ref (i64 -> i64) -> i64 -> i64 = \\f n -> n |> (deref f)");
    // A named function (or an immutable local alias to one) that receives every argument is one
    // direct call.
    for body in [
        "curry_add 1 n",
        "n |> curry_add 1",
        "n |> curry_add 1 |> add3 1 2",
        "let g = curry_add\n    g 1 n",
        "let g = curry_add\n    n |> g 1",
        "let g = curry_add\n    let h = g\n    h 1 n",
        "let g = curry_add\n    let h = g\n    n |> h 1",
        "let g = add3\n    g 1 2 n",
        "let g = add3\n    n |> g 1 2",
        "let g = \\a b -> a + b\n    g 1 n",
        "let g = \\a b -> a + b\n    n |> g 1",
    ] {
        no_alloc(&format!("def f :: i64 -> i64 = \\n ->\n    {body}{extras}"));
    }
    // 1-argument branch of named functions does not allocate in either form.
    for body in [
        "(if c then inc else dec) n",
        "n |> (if c then inc else dec)",
    ] {
        no_alloc(&format!(
            "def f :: bool -> i64 -> i64 = \\c n -> {body}{extras}"
        ));
    }
    // A pipe whose result still takes arguments is a partial application, as the call is.
    for body in [
        "curry_add n",
        "n |> curry_add",
        "add3 1 n",
        "n |> add3 1",
        "let g = curry_add\n    g n",
        "let g = curry_add\n    n |> g",
        "let g = add3\n    n |> g 1",
    ] {
        alloc(
            &format!("def f :: i64 -> (i64 -> i64) = \\n ->\n    {body}{extras}"),
            "needs a closure environment",
        );
    }
    // GE21: multi-argument calls of unknown function values (2-arg and 3-arg parameters, aliases
    // of parameters, mutable locals, and 2-arg branches) are `alloc` in both direct and piped form.
    for body in [
        "g a n",
        "n |> g a",
        "let h = g\n    h a n",
        "let h = g\n    n |> h a",
    ] {
        alloc(
            &format!(
                "def apply2 :: (i64 -> i64 -> i64) -> i64 -> i64 -> i64 = \\g a n ->\n    {body}"
            ),
            "needs a closure environment",
        );
    }
    for body in ["g a b n", "n |> g a b"] {
        alloc(
            &format!(
                "def apply3 :: (i64 -> i64 -> i64 -> i64) -> i64 -> i64 -> i64 -> i64 = \\g a b n -> {body}"
            ),
            "needs a closure environment",
        );
    }
    for body in [
        "let mut g = curry_add\n    g 1 n",
        "let mut g = curry_add\n    n |> g 1",
    ] {
        alloc(
            &format!("def f :: i64 -> i64 = \\n ->\n    {body}"),
            "needs a closure environment",
        );
    }
    for body in [
        "(if c then curry_add else curry_sub) a n",
        "n |> (if c then curry_add else curry_sub) a",
    ] {
        alloc(
            &format!("def f :: bool -> i64 -> i64 -> i64 = \\c a n -> {body}{extras}"),
            "needs a closure environment",
        );
    }
    // 1-argument branch of parameters is `effect_unknown_callee` in both direct and piped form.
    for body in ["(if c then f else g) n", "n |> (if c then f else g)"] {
        let source = format!(
            "{PRELUDE}@no_alloc\ndef choose :: bool -> (i64 -> i64) -> (i64 -> i64) -> i64 -> i64 = \\c f g n -> {body}\n{MAIN}"
        );
        let error = analyze(&source).expect_err(&source);
        assert_eq!(error.code, "E1031", "{source}\n{}", error.message);
        assert_eq!(
            error.kind,
            Some("effect_unknown_callee"),
            "{source}\n{}",
            error.message
        );
    }
}

/// GE18 / GE21: every `@no_alloc` function-value call, pipe, immutable local alias, 1-argument
/// named branch, and direct-callback fold allocates nothing when it runs on native and wasm32 at
/// `-O0` and `-O3`, whereas an unattributed `apply2` really allocates 1 closure for an `Arc`-
/// capturing closure (when `Arc.strong_count` watches drops) or a closure-returning function.
#[test]
fn accepted_pipes_allocate_nothing_at_run_time() {
    let source = r#"def inc :: i64 -> i64 = \x -> x + 1
def dec :: i64 -> i64 = \x -> x - 1
def add :: i64 -> i64 -> i64 = \a b -> a + b
def add3 :: i64 -> i64 -> i64 -> i64 = \a b c -> a + b + c
def make_adder :: i64 -> i64 -> i64 = \a ->
    let k1 = a + 1
    let k2 = a + 2
    \b -> k1 + k2 + b

@no_alloc
def direct :: (i64 -> i64) -> i64 -> i64 = \f n -> f n

@no_alloc
def piped :: (i64 -> i64) -> i64 -> i64 = \f n -> n |> f

@no_alloc
def twice :: (i64 -> i64) -> i64 -> i64 = \f n -> n |> f |> f

@no_alloc
def through :: ref (i64 -> i64) -> i64 -> i64 = \f n -> n |> (deref f)

@no_alloc
def named :: i64 -> i64 = \n -> n |> add 1 |> add3 1 2

@no_alloc
def alias_direct :: i64 -> i64 = \n ->
    let g = add
    let h = g
    h 1 n

@no_alloc
def alias_pipe :: i64 -> i64 = \n ->
    let g = add
    let h = g
    n |> h 1

@no_alloc
def alias3_direct :: i64 -> i64 = \n ->
    let g = add3
    g 1 2 n

@no_alloc
def alias3_pipe :: i64 -> i64 = \n ->
    let g = add3
    n |> g 1 2

@no_alloc
def branch1_direct :: bool -> i64 -> i64 = \c n -> (if c then inc else dec) n

@no_alloc
def branch1_pipe :: bool -> i64 -> i64 = \c n -> n |> (if c then inc else dec)

@no_alloc
def fold_direct :: ref [i64] -> i64 = \xs -> Array.fold add 0 xs

def apply2_unchecked :: (i64 -> i64 -> i64) -> i64 -> i64 -> i64 = \g a n -> g a n

test "accepted pipes and aliases allocate nothing" =
    let cond = (Alloc.snapshot ()).allocs >= 0
    let f = if cond then inc else dec
    let xs = [1, 2, 3]
    let start = Alloc.snapshot ()
    let total = direct f 1 + piped f 1 + twice f 1 + through (ref f) 1 + named 1 + alias_direct 1 + alias_pipe 1 + alias3_direct 1 + alias3_pipe 1 + branch1_direct cond 1 + branch1_pipe cond 1 + fold_direct (ref xs)
    let used = Alloc.since start
    assert (used.allocs == 0)
    assert (total == 36)

test "apply2 reproduces runtime allocation for Arc-capturing and closure-returning values" =
    let cond = (Alloc.snapshot ()).allocs >= 0
    let box = Arc.new 5
    let keep = Arc.share (ref box)
    let arc_fn = \a b -> a + b + deref (Arc.get (ref keep))
    let chosen_arc = if cond then arc_fn else add
    let s1 = Alloc.snapshot ()
    let r1 = apply2_unchecked chosen_arc 10 20
    let u1 = Alloc.since s1
    assert (r1 == 35)
    assert (u1.allocs == 1 && u1.frees == 1)

    let chosen_ret = if cond then make_adder else add
    let s2 = Alloc.snapshot ()
    let r2 = apply2_unchecked chosen_ret 10 20
    let u2 = Alloc.since s2
    assert (r2 == 43)
    assert (u2.allocs == 1 && u2.frees == 1)
    assert (Arc.strong_count (ref box) == 2)
"#;
    let module =
        analyze(source).unwrap_or_else(|error| panic!("{}: {}", error.code, error.message));
    // Verify that alias_direct and alias_pipe emit direct calls to `@tz.fn.Main.add` with no
    // closure allocation in the generated IR on both native and wasm32.
    for wasm in [false, true] {
        let ir = tsuzuri::llvm::emit_target(&module, tsuzuri::llvm::Entry::TestRunner, wasm)
            .unwrap_or_else(|error| panic!("wasm={wasm}: {}", error.message));
        for name in [
            "@tz.fn.Main.alias_direct(",
            "@tz.fn.Main.alias_pipe(",
            "@tz.fn.Main.alias3_direct(",
            "@tz.fn.Main.alias3_pipe(",
        ] {
            let start = ir
                .find(&format!("define internal fastcc i64 {name}"))
                .or_else(|| ir.find(&format!("define internal i64 {name}")))
                .or_else(|| ir.find(&format!("define i64 {name}")))
                .unwrap_or_else(|| panic!("wasm={wasm}: missing {name}"));
            let rest = &ir[start..];
            let body = &rest[..rest.find("\n}\n").map_or(rest.len(), |end| end + 2)];
            assert!(
                !body.contains("@tz.alloc"),
                "wasm={wasm} {name} must not allocate:\n{body}"
            );
            let expected = if name.contains("alias3") {
                "@tz.fn.Main.add3("
            } else {
                "@tz.fn.Main.add("
            };
            assert!(
                body.contains(expected),
                "wasm={wasm} {name} must emit direct call to {expected}:\n{body}"
            );
        }
    }
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("target/scratch")
        .join(format!("ge18-pipes-{}", std::process::id()));
    std::fs::create_dir_all(&root).unwrap();
    std::fs::write(root.join("Main.tz"), source).unwrap();
    for target in ["native", "wasm32"] {
        for opt in ["-O0", "-O3"] {
            let output = std::process::Command::new(env!("CARGO_BIN_EXE_tsuzuri"))
                .args(["test", root.to_str().unwrap(), "--target", target, opt])
                .env("TSUZURI_CACHE_DIR", root.join("cache"))
                .output()
                .unwrap();
            assert!(output.status.success(), "{target} {opt}: {output:?}");
            assert!(
                String::from_utf8_lossy(&output.stdout).contains("2 passed; 0 failed; 0 ignored"),
                "{target} {opt}: {output:?}"
            );
        }
    }
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn matched_tuple_of_arrays_is_alloc() {
    alloc(
        "def f :: i64 -> i64 = \\n ->\n    match ([1, 2], [3, 4]) with\n    | (a, b) -> a[0] + b[1] + n",
        "leaves its slot",
    );
}

#[test]
fn allocating_std_calls_are_alloc() {
    alloc(
        "def f :: i64 -> i64 = \\n ->\n    let out = Array.init n (\\i -> i * 2)\n    out.length",
        "this call reaches 'Array.init', which allocates an array or list",
    );
}

#[test]
fn reading_std_calls_are_not_alloc() {
    no_alloc("def f :: ref [i64] -> i64 = \\xs -> Array.len xs + Array.sum xs");
    no_alloc("def f :: ref string -> i64 = \\s -> s.length");
    no_alloc("def f :: f64 -> f64 = \\x -> Math.sqrt x + Math.abs x");
    no_alloc("def f :: i64 -> i64 = \\x -> Int.abs x + Int.max x 3");
}

#[test]
fn pm29_sync_maybe_result_ce_preserves_conservative_alloc_effect() {
    // Direct `match` on `Maybe` / `Result` and non-escaping stack literals remain `@no_alloc`.
    no_alloc(
        "def f :: i64 -> Maybe<i64> = \\x ->
    match if x > 0 then Some x else None with
    | Some a -> Some (a + 1)
    | None -> None",
    );
    // PM29 Phase 1 runs after effect checking so `@no_alloc` remains conservatively sound on
    // CE continuations and allocating bodies, matching `capturing_closure_is_alloc`.
    alloc(
        "def f :: i64 -> Maybe<i64> = \\x ->
    Maybe {
        let! a = if x > 0 then Some x else None
        let! b = Some (a + 1)
        return a + b
    }",
        "needs a closure environment",
    );
    alloc(
        "def f :: i64 -> Maybe<i64> = \\n ->
    match Some n with
    | Some a ->
        let xs = Array.init a (\\i -> i)
        Some xs.length
    | None -> None",
        "this call reaches 'Array.init', which allocates an array or list",
    );
}
