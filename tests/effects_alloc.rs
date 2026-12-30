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
    // The call applies `g` to its first argument before it evaluates the second one.
    no_alloc(
        "def rec foldr :: own (i64 -> i64 -> i64) -> i64 -> i64 -> i64 = \\g last i ->\n    if i == 0 then last else g i (foldr g last (i - 1))",
    );
    no_alloc(&format!(
        "def f :: own (i64 -> i64 -> i64) -> i64 = \\g -> g 1 (use_two g){uses}"
    ));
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

/// GE18: a pipe has the verdict of the call that it is (`n |> f` of `f n`, `n |> g a` of `g a n`),
/// and the partial application on its right counts where the emitter builds its closure.
#[test]
fn pipe_has_the_verdict_of_its_call() {
    let add3 = "\ndef add3 :: i64 -> i64 -> i64 -> i64 = \\a b c -> a + b + c";
    // The call borrows the function value in both forms.
    for body in ["f n", "n |> f", "f (f n)", "n |> f |> f"] {
        no_alloc(&format!(
            "def apply :: (i64 -> i64) -> i64 -> i64 = \\f n -> {body}"
        ));
    }
    no_alloc("def apply :: ref (i64 -> i64) -> i64 -> i64 = \\f n -> n |> (deref f)");
    // A named function that receives every argument is one direct call.
    for body in [
        "curry_add 1 n",
        "n |> curry_add 1",
        "n |> curry_add 1 |> add3 1 2",
    ] {
        no_alloc(&format!("def f :: i64 -> i64 = \\n -> {body}{add3}"));
    }
    // A pipe whose result still takes arguments is a partial application, as the call is.
    for body in ["curry_add n", "n |> curry_add", "add3 1 n", "n |> add3 1"] {
        alloc(
            &format!("def f :: i64 -> (i64 -> i64) = \\n -> {body}{add3}"),
            "needs a closure environment",
        );
    }
    // The partial application of a function value is built, and then applied to the piped value.
    alloc(
        "def apply :: (i64 -> i64 -> i64) -> i64 -> i64 = \\g n -> n |> g 1",
        "needs a closure environment",
    );
    alloc(
        "def f :: i64 -> i64 = \\n ->\n    let g = curry_add\n    n |> g 1",
        "needs a closure environment",
    );
}

/// GE18: the pipes that `@no_alloc` accepts allocate nothing when they run. The function value
/// is chosen at run time, so the calls go through the closure and not through a specialization.
#[test]
fn accepted_pipes_allocate_nothing_at_run_time() {
    let source = r#"def inc :: i64 -> i64 = \x -> x + 1
def dec :: i64 -> i64 = \x -> x - 1
def add :: i64 -> i64 -> i64 = \a b -> a + b
def add3 :: i64 -> i64 -> i64 -> i64 = \a b c -> a + b + c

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

test "accepted pipes" =
    let f = if Array.len (ref [1, 2, 3]) > 2 then inc else dec
    let start = Alloc.snapshot ()
    let total = direct f 1 + piped f 1 + twice f 1 + through (ref f) 1 + named 1
    let used = Alloc.since start
    assert (used.allocs == 0)
    assert (total == 14)
"#;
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
                String::from_utf8_lossy(&output.stdout).contains("1 passed; 0 failed; 0 ignored"),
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
