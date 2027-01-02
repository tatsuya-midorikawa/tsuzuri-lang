//! PR71 Phase 2: tests for single-law stream fusion (`src/fusion_law.rs`).

use tsuzuri::driver::{Target, TestOptions, run_tests};
use tsuzuri::llvm;

fn emit_test_ir(source: &str, wasm: bool, allocator: llvm::Allocator, debug_info: bool) -> String {
    let module = tsuzuri::analyze_current(source).unwrap_or_else(|e| {
        let line = source[..e.span.start].lines().count();
        panic!("line {line} {}: {}", e.code, e.message);
    });
    let opts = llvm::EmitOptions {
        entry: llvm::Entry::TestRunner,
        wasm,
        wasm_simd128: false,
        debug_output: false,
        runtime_objects: false,
        allocator,
        f16: llvm::F16Path::Soft,
    };
    if debug_info {
        let sources = [tsuzuri::trap::TrapSource {
            path: "Main.tz",
            text: source,
        }];
        let out = llvm::emit_with_debug_info(&module, opts, &sources, false, false).unwrap();
        assert_eq!(
            out.ir,
            llvm::emit_with_debug_info(&module, opts, &sources, false, false)
                .unwrap()
                .ir,
            "emitted IR must be deterministic"
        );
        return out.ir;
    }
    let ir = llvm::emit_simplified(&module, opts).unwrap();
    assert_eq!(
        ir,
        llvm::emit_simplified(&module, opts).unwrap(),
        "emitted IR must be deterministic"
    );
    ir
}

fn fn_body<'a>(ir: &'a str, name: &str) -> &'a str {
    let needle = format!("@tz.fn.Main.{name}(");
    ir.split(&needle)
        .nth(1)
        .unwrap_or_else(|| panic!("missing function {name} in IR"))
        .split("\n}\n")
        .next()
        .unwrap()
}

fn run_all_modes(source: &str) {
    let module = tsuzuri::analyze_current(source).unwrap_or_else(|e| {
        let line = source[..e.span.start].lines().count();
        panic!("line {line} {}: {}", e.code, e.message);
    });
    for target in [Target::Native, Target::Wasm32] {
        for optimization in [0, 3] {
            let report = run_tests(
                &module,
                &TestOptions {
                    target,
                    optimization,
                    ..Default::default()
                },
            )
            .unwrap_or_else(|e| panic!("{target:?} -O{optimization}: {}", e.message));
            assert!(!report.results.is_empty(), "expected at least one test");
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
    #[cfg(all(feature = "fast-backend", unix))]
    {
        let report = run_tests(
            &module,
            &TestOptions {
                target: Target::Native,
                optimization: 0,
                backend: tsuzuri::driver::Backend::Fast,
                ..Default::default()
            },
        )
        .unwrap_or_else(|e| panic!("fast -O0: {}", e.message));
        for result in &report.results {
            assert!(
                result.failure.is_none(),
                "fast -O0 {}: {:?}\n{}",
                result.case.name,
                result.failure,
                result.output
            );
        }
    }
}

#[test]
fn fusion_law_shapes_callbacks_and_allocations() {
    let source = r#"
def dbl :: i64 -> i64 = \x -> x * 2
def inc :: i64 -> i64 = \x -> x + 1
def is_even :: i64 -> bool = \x -> x % 2 == 0

def filter_map_sum :: ref [i64] -> i64 = \xs ->
    Array.filter is_even xs |> Array.map (dbl >> inc) |> Array.sum

def map_count :: ref [i64] -> i64 = \xs ->
    Array.map (\x -> x * 3) xs |> Array.count (\x -> x >= 6)

def map_max :: ref [i64] -> i64 = \xs ->
    Array.map (\x -> x + 10) xs |> Array.max

def map_exists :: ref [i64] -> bool = \xs ->
    Array.map (\x -> x * 2) xs |> Array.exists (\x -> x == 6)

def map2_sum :: ref [i64] -> ref [i64] -> i64 = \xs ys ->
    Array.map2 (\a b -> a + b) xs ys |> Array.sum

def zip_fold :: ref [i64] -> ref [i64] -> i64 = \xs ys ->
    Array.zip xs ys |> Array.fold (\acc p -> { let (a, b) = p; acc + a * b }) 0

def nested_mapir_mapi_sum :: ref [[i64]] -> i64 = \rows ->
    Array.mapir (\r row -> Array.mapi (\c v -> v + r * 10 + c) row |> Array.sum) rows |> Array.sum

def filter_map_array :: ref [i64] -> [i64] = \xs ->
    Array.filter is_even xs |> Array.map (\x -> x * 10)

def map_map_array :: ref [i64] -> [i64] = \xs ->
    let f = \x -> x + 1
    let g = \x -> x * 2
    Array.map f xs |> Array.map g

def scan_fold :: ref [i64] -> i64 = \xs ->
    Array.scan (\acc x -> acc + x) 0 xs |> Array.fold (\acc s -> acc + s) 0

def filter_mapi_array :: ref [i64] -> [i64] = \xs ->
    Array.filter is_even xs |> Array.mapi (\i x -> i * 100 + x)

test "shapes and edge cases" =
    let xs = [1, 2, 3, 4]
    let ys = [10, 20, 30, 40]
    let empty: [i64] = []
    let all_odd = [1, 3, 5]
    let rows = [[1, 2], [3, 4]]

    Test.equal (ref 14i64) (ref (filter_map_sum (ref xs)))
    Test.equal (ref 0i64) (ref (filter_map_sum (ref empty)))
    Test.equal (ref 0i64) (ref (filter_map_sum (ref all_odd)))

    Test.equal (ref 3i64) (ref (map_count (ref xs)))
    Test.equal (ref 0i64) (ref (map_count (ref empty)))

    Test.equal (ref 14i64) (ref (map_max (ref xs)))
    Test.equal (ref true) (ref (map_exists (ref xs)))
    Test.equal (ref false) (ref (map_exists (ref [1, 5, 7])))
    Test.equal (ref false) (ref (map_exists (ref empty)))
    Test.equal (ref 110i64) (ref (map2_sum (ref xs) (ref ys)))
    Test.equal (ref 300i64) (ref (zip_fold (ref xs) (ref ys)))
    Test.equal (ref 32i64) (ref (nested_mapir_mapi_sum (ref rows)))

    let fm = filter_map_array (ref xs)
    Test.equal (ref [20i64, 40i64]) (ref fm)
    let mm = map_map_array (ref xs)
    Test.equal (ref [4i64, 6i64, 8i64, 10i64]) (ref mm)
    Test.equal (ref 20i64) (ref (scan_fold (ref xs)))
    let fmi = filter_mapi_array (ref xs)
    Test.equal (ref [2i64, 104i64]) (ref fmi)

    let before_scan = Alloc.snapshot ()
    let scanned = Array.scan (\acc x -> acc + x) 0 (ref xs)
    let scan_delta = Alloc.since before_scan
    Test.equal (ref [0i64, 1i64, 3i64, 6i64, 10i64]) (ref scanned)
    Test.equal (ref 1i64) (ref scan_delta.allocs)
"#;
    // Native IR: fused scalar pipelines have zero intermediate allocations and no closure desc.
    let native_ir = emit_test_ir(source, false, llvm::Allocator::Counting, false);
    for name in [
        "filter_map_sum",
        "map_count",
        "map_max",
        "map_exists",
        "map2_sum",
        "zip_fold",
        "scan_fold",
    ] {
        let body = fn_body(&native_ir, name);
        assert_eq!(
            body.matches("@tz.alloc(").count(),
            0,
            "{name} should allocate nothing after fusion:\n{body}"
        );
        assert!(
            !body.contains("@tz.desc."),
            "{name} should have no curried closure descriptor:\n{body}"
        );
    }
    let fm_body = fn_body(&native_ir, "filter_map_array");
    assert_eq!(
        fm_body.matches("@tz.alloc(").count(),
        0,
        "filter_map_array body should not allocate intermediate array directly (Vec grows via helper):\n{fm_body}"
    );
    let mm_body = fn_body(&native_ir, "map_map_array");
    assert!(
        mm_body.matches("@tz.alloc(").count() <= 1,
        "map_map_array should allocate only output array:\n{mm_body}"
    );

    // WASM limited heap: growing `filter` does NOT fuse, while bounded `map` emits `heap_fits`.
    let wasm_counting_ir = emit_test_ir(source, true, llvm::Allocator::Counting, false);
    let wasm_map_count = fn_body(&wasm_counting_ir, "map_count");
    assert!(
        wasm_map_count.contains("heap_fits"),
        "bounded map_count under wasm limited heap must keep heap_fits check:\n{wasm_map_count}"
    );
    let wasm_filter_map = fn_body(&wasm_counting_ir, "filter_map_sum");
    assert!(
        wasm_filter_map.contains("@tz.fn.Array.where")
            || wasm_filter_map.contains("@tz.fn.Array.filter")
            || wasm_filter_map.contains("@tz.vec.grow_one")
            || wasm_filter_map.contains("Vec.push_mut")
            || wasm_filter_map.contains("@tz.specialized."),
        "growing filter must NOT be eliminated under wasm limited heap:\n{wasm_filter_map}"
    );

    // WASM host allocator: `filter_map_sum` fuses just like native (separate source without Alloc).
    let host_source = r#"
def dbl :: i64 -> i64 = \x -> x * 2
def inc :: i64 -> i64 = \x -> x + 1
def is_even :: i64 -> bool = \x -> x % 2 == 0
def filter_map_sum :: ref [i64] -> i64 = \xs ->
    Array.filter is_even xs |> Array.map (dbl >> inc) |> Array.sum
test "host" = Test.equal (ref 14i64) (ref (filter_map_sum (ref [1, 2, 3, 4])))
"#;
    let wasm_host_ir = emit_test_ir(host_source, true, llvm::Allocator::Host, false);
    let wasm_host_fm = fn_body(&wasm_host_ir, "filter_map_sum");
    assert!(
        !wasm_host_fm.contains("heap_fits") && !wasm_host_fm.contains("@tz.vec.grow_one"),
        "filter_map_sum under wasm host allocator should fuse cleanly:\n{wasm_host_fm}"
    );

    // Debug info builds disable simplify and fusion, keeping separate scan and fold calls.
    let debug_ir = emit_test_ir(source, false, llvm::Allocator::Counting, true);
    let debug_body = fn_body(&debug_ir, "scan_fold");
    assert!(
        debug_body.matches("@tz.specialized.").count() >= 2
            && !debug_body.contains("phi i64 [ 0, "),
        "debug builds must skip fusion:\n{debug_body}"
    );

    run_all_modes(source);
}

#[test]
fn fusion_law_standalone_map_map_without_vec_wrappers() {
    let source = r#"
def map_map_only :: ref [i64] -> [i64] = \xs ->
    xs |> Array.map (\x -> x * 2) |> Array.map (\x -> x + 1)

test "standalone map |> map" =
    let xs = [1i64, 2, 3, 4]
    let ys = map_map_only (ref xs)
    Test.equal (ref 3i64) (ref ys[0])
    Test.equal (ref 9i64) (ref ys[3])
"#;
    for wasm in [false, true] {
        let ir = emit_test_ir(source, wasm, llvm::Allocator::System, false);
        let body = fn_body(&ir, "map_map_only");
        assert!(
            body.matches("@tz.alloc(").count() <= 1,
            "map_map_only should fuse into single bounded output allocation (wasm={wasm}):\n{body}"
        );
    }
    run_all_modes(source);
}

#[test]
fn fusion_law_respects_effects_traps_drop_and_early_exit() {
    let source = r#"
def trap_map_exists :: ref [i64] -> bool = \xs ->
    Array.map (\x -> 100 / x) xs |> Array.exists (\v -> v == 50)

def map2_mismatch :: ref [i64] -> ref [i64] -> i64 = \xs ys ->
    let mut called = 0
    let _ = Array.map2 (\a b -> { called = called + 1; a + b }) xs ys |> Array.sum
    called

def drop_intermediate :: ref [i64] -> i64 = \xs ->
    Array.map (\x -> $"{x}") xs |> Array.fold (\acc s -> acc + s.length) 0

record Tracked { value: i64 }

instance Drop<Tracked> {
    fn drop self = IO.puts self.value
}

def user_drop_intermediate :: ref [i64] -> i64 = \xs ->
    Array.map (\x -> Tracked { value: x }) xs |> Array.foldr (\acc item -> acc + item.value) 0

def (|Above|_|) :: i64 -> i64 -> bool = \limit value -> value > limit

def active_grade :: ref [i64] -> i64 -> i64 = \limits score ->
    match score with
    | Above (limits[1] * 10) -> 2
    | Above (limits[0] * 10) -> 1
    | _ -> 0

def active_grade_loop :: unit -> i64 = \() ->
    let limits = [5]
    let t = new [i64] (3, \i -> 10 / (1 - i))
    let mut acc = 0
    for x in t do
        acc = acc + active_grade (ref limits) x
    acc

record Loop { step: pure (ref Loop -> i64 -> i64) }

pure def call_loop :: pure (ref Loop -> i64 -> i64) -> ref Loop -> i64 -> i64 = \f self k -> f self k

def spin_value :: i64 -> i64 = \n ->
    let knot = Loop { step: \self k -> call_loop self.step self (k + 1) }
    call_loop knot.step (ref knot) n

def spin_loop :: unit -> i64 = \() ->
    let t = new [i64] (3, \i -> 10 / (1 - i))
    let mut acc = 0
    for x in t do
        acc = acc + spin_value x
    acc

def ref_mut_consumer :: ref [i64] -> i64 = \xs ->
    let mut acc = 0
    let r = ref mut acc
    Array.map (\x -> x + 1) xs |> Array.iter (\v -> { deref r = deref r + v })
    acc

test "early exit, drop, traps, and min/max edge cases" =
    let has_zero = [2, 0, 5]
    let trapped = Domain.run (\() -> trap_map_exists (ref has_zero))
    match trapped with
    | Result.Ok _ -> assert false
    | Result.Error _ -> ()

    let mismatch = Domain.run (\() -> map2_mismatch (ref [1, 2]) (ref [1]))
    match mismatch with
    | Result.Ok _ -> assert false
    | Result.Error _ -> ()

    Test.equal (ref 4i64) (ref (drop_intermediate (ref [1, 22, 3])))
    Test.equal (ref 6i64) (ref (user_drop_intermediate (ref [1, 2, 3])))
    Test.equal (ref 9i64) (ref (ref_mut_consumer (ref [1, 2, 3])))

    let empty: [i64] = []
    match Domain.run (\() -> Array.min (ref empty)) with
    | Result.Ok _ -> assert false
    | Result.Error _ -> ()
    match Domain.run (\() -> Array.max (ref empty)) with
    | Result.Ok _ -> assert false
    | Result.Error _ -> ()

    let nan = 0.0 / 0.0
    let fmin = Array.min (ref [nan, 1.0, 2.0])
    Test.equal (ref true) (ref (fmin != fmin))
    let fmax = Array.max (ref [nan, 1.0, 2.0])
    Test.equal (ref true) (ref (fmax != fmax))

    match Domain.run (\() -> active_grade_loop ()) with
    | Result.Ok _ -> assert false
    | Result.Error failure -> assert (String.contains "division by zero" failure.message)

    match Domain.run (\() -> spin_loop ()) with
    | Result.Ok _ -> assert false
    | Result.Error failure -> assert (String.contains "division by zero" failure.message)
"#;
    let ir = emit_test_ir(source, false, llvm::Allocator::Counting, false);
    // PS04: a producer that only traps fuses with an early-exit consumer; the residual loop
    // keeps the trap of the elements after the exit (checked by the test above and by
    // `ps04_views_and_residual_loops_keep_values_and_traps`).
    let trap_body = fn_body(&ir, "trap_map_exists");
    assert!(
        !trap_body.contains("@tz.fn.Array.map") && !trap_body.contains("@tz.alloc("),
        "early-exit consumer must fuse over a trap-only producer:\n{trap_body}"
    );
    // PS08 (FP-D07 / FP-D10): standard heap-owned intermediates without user `Drop` (`string`)
    // fuse cleanly, while types with a user `Drop` implementation must NOT fuse.
    let drop_body = fn_body(&ir, "drop_intermediate");
    assert!(
        !drop_body.contains("@tz.alloc(") && !drop_body.contains("@tz.fn.Array.map"),
        "non-Copy string intermediate without user Drop must fuse:\n{drop_body}"
    );
    let user_drop_body = fn_body(&ir, "user_drop_intermediate");
    assert!(
        user_drop_body.contains("@tz.alloc(") || user_drop_body.contains("@tz.fn.Array.map"),
        "user Drop intermediate must NOT fuse:\n{user_drop_body}"
    );
    let rmut_body = fn_body(&ir, "ref_mut_consumer");
    assert!(
        rmut_body.contains("@tz.alloc(") || rmut_body.contains("@tz.fn.Array.map"),
        "ref mut consumer must NOT fuse:\n{rmut_body}"
    );
    let active_body = fn_body(&ir, "active_grade_loop");
    assert!(
        active_body.contains("@tz.alloc(") || active_body.contains("alloca [3 x i64]"),
        "active-pattern index trap must NOT fuse producer with consumer:\n{active_body}"
    );
    let spin_body = fn_body(&ir, "spin_loop");
    assert!(
        spin_body.contains("@tz.alloc(") || spin_body.contains("alloca [3 x i64]"),
        "self-calling function value must NOT fuse producer with consumer:\n{spin_body}"
    );

    run_native_modes(source);
}

/// PS04: positional reads of a comprehension (`[k]`, `get`, `last`, `try_last`, `take`, `skip`,
/// `sub`, `tail`, `truncate`, `rev`, the inputs of `map2` / `zip`) and early-exit consumers of a
/// trap-only producer fuse without the intermediate array, with the values, the trap kinds and
/// the trap order of the unfused program. The expected values are computed by hand from
/// `v * 3 + 1` over `[1, 2, 3, 4, 5]`, which is `[4, 7, 10, 13, 16]`.
#[test]
fn ps04_views_and_residual_loops_keep_values_and_traps() {
    let functions = r#"
@inline(never)
def pick_get :: own i64 -> ref [i64] -> i64 = \k xs -> Array.map (\v -> v * 3 + 1) xs |> Array.get k

@inline(never)
def pick_index :: own i64 -> ref [i64] -> i64 = \k xs -> (Array.map (\v -> v * 3 + 1) xs)[k]

@inline(never)
def pick_last :: ref [i64] -> i64 = \xs -> Array.map (\v -> v * 3 + 1) xs |> Array.last

@inline(never)
def pick_try_last :: ref [i64] -> i64 = \xs -> Maybe.or (0 - 1) (Array.try_last (Array.map (\v -> v * 3 + 1) xs))

@inline(never)
def pick_two :: own i64 -> ref [i64] -> i64 = \k xs ->
    let t = new [i64](xs.length, \i -> xs[i] * 3 + 1)
    t[k] * 1000 + t[t.length - 1]

@inline(never)
def take_sum :: own i64 -> ref [i64] -> i64 = \k xs -> xs |> Array.map (\v -> v * 3 + 1) |> Array.take k |> Array.sum

@inline(never)
def skip_sum :: own i64 -> ref [i64] -> i64 = \k xs -> xs |> Array.map (\v -> v * 3 + 1) |> Array.skip k |> Array.sum

@inline(never)
def sub_sum :: own i64 -> own i64 -> ref [i64] -> i64 = \start count xs ->
    Array.map (\v -> v * 3 + 1) xs |> Array.sub start count |> Array.sum

@inline(never)
def tail_sum :: ref [i64] -> i64 = \xs -> Array.map (\v -> v * 3 + 1) xs |> Array.tail |> Array.sum

@inline(never)
def truncate_sum :: own i64 -> ref [i64] -> i64 = \k xs ->
    let kept = Array.truncate k (Array.map (\v -> v * 3 + 1) xs)
    kept.length * 1000 + Array.sum (ref kept)

@inline(never)
def slice_copy :: own i64 -> own i64 -> ref [i64] -> i64 = \lo hi xs ->
    let t = new [i64](xs.length, \i -> xs[i] * 3 + 1)
    let part = deref (ref t[lo ..< hi])
    part.length * 1000 + Array.sum (ref part)

@inline(never)
def rev_fold :: ref [i64] -> i64 = \xs ->
    Array.map (\v -> v * 3 + 1) xs |> Array.rev |> Array.fold (\acc v -> acc * 31 + v) 0

@inline(never)
def map2_right :: ref [i64] -> ref [i64] -> i64 = \xs ys ->
    Array.map2 (\a b -> a * b) xs (Array.map (\v -> v + 1) ys) |> Array.sum

@inline(never)
def map2_left :: ref [i64] -> ref [i64] -> i64 = \xs ys ->
    Array.map2 (\a b -> a * b) (Array.map (\v -> v + 1) xs) ys |> Array.sum

@inline(never)
def map2_both :: ref [i64] -> ref [i64] -> i64 = \xs ys ->
    Array.map2 (\a b -> a * b) (Array.map (\v -> v + 1) xs) (Array.map (\v -> v * 2) ys) |> Array.sum

@inline(never)
def zip_right :: ref [i64] -> ref [i64] -> i64 = \xs ys ->
    Array.zip xs (Array.map (\v -> v + 1) ys) |> Array.fold (\acc p -> { let (a, b) = p; acc + a * b }) 0

@inline(never)
def chars_exists :: ref string -> bool = \text -> String.chars text |> Array.exists (\c -> c == 'a')

@inline(never)
def counted_prefix :: own i64 -> ref [i64] -> i64 = \k xs ->
    let t = new [i64](xs.length, \i -> xs[i] * 3 + 1)
    let mut total = 0
    for i in 0 ..< k do total = total + t[i]
    total

@inline(never)
def repeated_read :: own i64 -> ref [i64] -> i64 = \k xs ->
    let t = new [i64](xs.length, \i -> xs[i] * 3 + 1)
    let mut total = 0
    for i in 0 ..< k do total = total + t[0]
    total

@inline(never)
def shifted_read :: own i64 -> ref [i64] -> i64 = \k xs ->
    let t = new [i64](xs.length, \i -> xs[i] * 3 + 1)
    let mut total = 0
    for i in 0 ..< t.length - k do total = total + t[i + k]
    total

@inline(never)
def paired_read :: ref [i64] -> i64 = \xs ->
    let t = new [i64](xs.length, \i -> xs[i] * 3 + 1)
    let mut total = 0
    for i in 0 ..< t.length do
        let offset = i &&& 1
        total = total + t[i - offset]
    total

@inline(never)
def held_read :: ref [i64] -> i64 = \xs ->
    let t = new [i64](xs.length, \i -> xs[i] * 3 + 1)
    let mut total = 0
    let mut offset = 0
    for i in 0 ..< t.length do
        total = total + t[i - offset]
        offset = offset + 1
    total

@inline(never)
def list_take_sum :: own i64 -> ref [|i64|] -> i64 = \k xs -> List.take k xs |> List.sum

@inline(never)
def trap_exists :: ref [i64] -> bool = \xs -> Array.map (\x -> 100 / x) xs |> Array.exists (\y -> y == 100)

@inline(never)
def trap_forall :: ref [i64] -> bool = \xs -> Array.map (\x -> 100 / x) xs |> Array.forall (\y -> y != 100)

@inline(never)
def trap_find :: ref [i64] -> i64 = \xs -> Array.map (\x -> 100 / x) xs |> Array.find (\y -> y == 100)

@inline(never)
def trap_return :: ref [i64] -> i64 = \xs ->
    let t = new [i64](xs.length, \i -> 100 / xs[i])
    for v in t do
        if v == 100 then return 1
    0

@inline(never)
def trap_take :: own i64 -> ref [i64] -> i64 = \k xs -> Array.map (\x -> 100 / x) xs |> Array.take k |> Array.sum

@inline(never)
def trap_pick :: own i64 -> ref [i64] -> i64 = \k xs -> (Array.map (\x -> 100 / x) xs)[k]

@inline(never)
def trap_in_loop :: own i64 -> ref [i64] -> i64 = \k xs ->
    let t = new [i64](xs.length, \i -> 100 / xs[i])
    let mut total = 0
    for i in 0 ..< k do total = total + t[i]
    total
"#;
    let values = r#"
test "single elements of a comprehension" =
    let xs = [1, 2, 3, 4, 5]
    let empty: [i64] = []
    Test.equal (ref 10i64) (ref (pick_get 2 (ref xs)))
    Test.equal (ref 13i64) (ref (pick_index 3 (ref xs)))
    Test.equal (ref 16i64) (ref (pick_last (ref xs)))
    Test.equal (ref 16i64) (ref (pick_try_last (ref xs)))
    Test.equal (ref (0i64 - 1)) (ref (pick_try_last (ref empty)))
    Test.equal (ref 7016i64) (ref (pick_two 1 (ref xs)))

test "ranges of a comprehension" =
    let xs = [1, 2, 3, 4, 5]
    Test.equal (ref 11i64) (ref (take_sum 2 (ref xs)))
    Test.equal (ref 0i64) (ref (take_sum 0 (ref xs)))
    Test.equal (ref 50i64) (ref (take_sum 5 (ref xs)))
    Test.equal (ref 39i64) (ref (skip_sum 2 (ref xs)))
    Test.equal (ref 0i64) (ref (skip_sum 5 (ref xs)))
    Test.equal (ref 50i64) (ref (skip_sum (0 - 3) (ref xs)))
    Test.equal (ref 30i64) (ref (sub_sum 1 3 (ref xs)))
    Test.equal (ref 0i64) (ref (sub_sum 5 0 (ref xs)))
    Test.equal (ref 46i64) (ref (tail_sum (ref xs)))
    Test.equal (ref 2011i64) (ref (truncate_sum 2 (ref xs)))
    Test.equal (ref 5050i64) (ref (truncate_sum 9 (ref xs)))
    Test.equal (ref 0i64) (ref (truncate_sum 0 (ref xs)))
    Test.equal (ref 3030i64) (ref (slice_copy 1 4 (ref xs)))
    Test.equal (ref 0i64) (ref (slice_copy 2 2 (ref xs)))
    Test.equal (ref 5050i64) (ref (slice_copy 0 5 (ref xs)))

test "reversed and paired comprehensions" =
    let xs = [1, 2, 3, 4, 5]
    let ys = [10, 20, 30, 40, 50]
    let empty: [i64] = []
    Test.equal (ref 15173450i64) (ref (rev_fold (ref xs)))
    Test.equal (ref 0i64) (ref (rev_fold (ref empty)))
    Test.equal (ref 565i64) (ref (map2_right (ref xs) (ref ys)))
    Test.equal (ref 700i64) (ref (map2_left (ref xs) (ref ys)))
    Test.equal (ref 1400i64) (ref (map2_both (ref xs) (ref ys)))
    Test.equal (ref 565i64) (ref (zip_right (ref xs) (ref ys)))
    Test.equal (ref true) (ref (chars_exists (ref "hello a")))
    Test.equal (ref false) (ref (chars_exists (ref "hello")))
    Test.equal (ref false) (ref (chars_exists (ref "")))
    Test.equal (ref 21i64) (ref (counted_prefix 3 (ref xs)))
    Test.equal (ref 12i64) (ref (repeated_read 3 (ref xs)))
    Test.equal (ref 39i64) (ref (shifted_read 2 (ref xs)))
    Test.equal (ref 44i64) (ref (paired_read (ref xs)))
    Test.equal (ref 20i64) (ref (held_read (ref xs)))

test "a producer that can trap, where no element traps" =
    let no_zero = [1, 2, 4]
    let no_hit = [3, 4, 5]
    Test.equal (ref true) (ref (trap_exists (ref no_zero)))
    Test.equal (ref false) (ref (trap_exists (ref no_hit)))
    Test.equal (ref false) (ref (trap_forall (ref no_zero)))
    Test.equal (ref true) (ref (trap_forall (ref no_hit)))
    Test.equal (ref 100i64) (ref (trap_find (ref no_zero)))
    Test.equal (ref 1i64) (ref (trap_return (ref no_zero)))
    Test.equal (ref 0i64) (ref (trap_return (ref no_hit)))
    Test.equal (ref 100i64) (ref (trap_take 1 (ref no_zero)))
    Test.equal (ref 175i64) (ref (trap_take 3 (ref no_zero)))
    Test.equal (ref 50i64) (ref (trap_pick 1 (ref no_zero)))
    Test.equal (ref 150i64) (ref (trap_in_loop 2 (ref no_zero)))

test "the first elements of a list" =
    let ls = [|4, 7, 10, 13, 16|]
    Test.equal (ref 21i64) (ref (list_take_sum 3 (ref ls)))
    Test.equal (ref 0i64) (ref (list_take_sum 0 (ref ls)))
    Test.equal (ref 50i64) (ref (list_take_sum 5 (ref ls)))
    Test.equal (ref [|4, 7|]) (ref (List.take 2 (ref ls)))
    Test.equal (ref 0i64) (ref (List.take 0 (ref ls)).length)
    Test.equal (ref [|4, 7, 10, 13, 16|]) (ref (List.truncate 9 (ref ls)))
    let (front, back) = List.split_at 1 (ref ls)
    Test.equal (ref [|4|]) (ref front)
    Test.equal (ref [|7, 10, 13, 16|]) (ref back)
    Test.equal (ref [|4, 7|]) (ref (List.take_while (\v -> v < 10) (ref ls)))
"#;
    // `Domain.run` needs a native build, and a module that uses it reports its traps: such a
    // build may keep the calls of the std functions, so these tests name the kind of each trap in
    // whichever form it builds. `tests/features.mjs` (`fusion_traps`) runs inputs that trap in
    // the fused loops, natively and on WebAssembly.
    let traps = r#"
def kind :: own Result<i64, Domain.Failure> -> string = \outcome ->
    match outcome with
    | Result.Ok value -> $"{value}"
    | Result.Error failure ->
        if String.contains "division by zero" failure.message then "div" else if String.contains "index out of bounds" failure.message then "bounds" else if String.contains "assertion failed" failure.message then "assert" else "other"

test "a read outside a comprehension traps as the array does" =
    let xs = [1, 2, 3, 4, 5]
    let ys = [10, 20, 30, 40, 50]
    let empty: [i64] = []
    Test.equal (ref "bounds") (ref (kind (Domain.run (\() -> pick_get 5 (ref xs)))))
    Test.equal (ref "bounds") (ref (kind (Domain.run (\() -> pick_get (0 - 1) (ref xs)))))
    Test.equal (ref "bounds") (ref (kind (Domain.run (\() -> pick_index 5 (ref xs)))))
    Test.equal (ref "assert") (ref (kind (Domain.run (\() -> pick_last (ref empty)))))
    Test.equal (ref "bounds") (ref (kind (Domain.run (\() -> pick_two 0 (ref empty)))))
    Test.equal (ref "assert") (ref (kind (Domain.run (\() -> take_sum 6 (ref xs)))))
    Test.equal (ref "assert") (ref (kind (Domain.run (\() -> take_sum (0 - 1) (ref xs)))))
    Test.equal (ref "assert") (ref (kind (Domain.run (\() -> skip_sum 6 (ref xs)))))
    Test.equal (ref "assert") (ref (kind (Domain.run (\() -> sub_sum 3 3 (ref xs)))))
    Test.equal (ref "assert") (ref (kind (Domain.run (\() -> tail_sum (ref empty)))))
    Test.equal (ref "bounds") (ref (kind (Domain.run (\() -> slice_copy 3 2 (ref xs)))))
    Test.equal (ref "bounds") (ref (kind (Domain.run (\() -> slice_copy 0 6 (ref xs)))))
    Test.equal (ref "bounds") (ref (kind (Domain.run (\() -> slice_copy (0 - 1) 2 (ref xs)))))
    Test.equal (ref "assert") (ref (kind (Domain.run (\() -> map2_right (ref xs) (ref [1, 2])))))
    Test.equal (ref "assert") (ref (kind (Domain.run (\() -> map2_left (ref [1, 2]) (ref ys)))))
    Test.equal (ref "assert") (ref (kind (Domain.run (\() -> map2_both (ref xs) (ref [1, 2])))))
    Test.equal (ref "assert") (ref (kind (Domain.run (\() -> zip_right (ref xs) (ref empty)))))
    Test.equal (ref "bounds") (ref (kind (Domain.run (\() -> counted_prefix 6 (ref xs)))))
    Test.equal (ref "assert") (ref (kind (Domain.run (\() -> list_take_sum 6 (ref [|4, 7, 10, 13, 16|])))))
    Test.equal (ref "assert") (ref (kind (Domain.run (\() -> list_take_sum (0 - 1) (ref [|4, 7|])))))

test "a trap of a skipped producer element stays" =
    let zero_last = [1, 2, 0]
    Test.equal (ref "div") (ref (kind (Domain.run (\() -> if trap_exists (ref zero_last) then 1 else 0))))
    Test.equal (ref "div") (ref (kind (Domain.run (\() -> if trap_forall (ref zero_last) then 1 else 0))))
    Test.equal (ref "div") (ref (kind (Domain.run (\() -> trap_find (ref zero_last)))))
    Test.equal (ref "div") (ref (kind (Domain.run (\() -> trap_return (ref zero_last)))))
    Test.equal (ref "div") (ref (kind (Domain.run (\() -> trap_take 1 (ref zero_last)))))
    Test.equal (ref "div") (ref (kind (Domain.run (\() -> trap_pick 0 (ref zero_last)))))
    Test.equal (ref "div") (ref (kind (Domain.run (\() -> trap_in_loop 1 (ref zero_last)))))

test "a trap of the producer comes before a trap of the read" =
    let zero_last = [1, 2, 0]
    let no_zero = [1, 2, 4]
    Test.equal (ref "div") (ref (kind (Domain.run (\() -> trap_pick 9 (ref zero_last)))))
    Test.equal (ref "bounds") (ref (kind (Domain.run (\() -> trap_pick 9 (ref no_zero)))))
    Test.equal (ref "div") (ref (kind (Domain.run (\() -> trap_take 9 (ref zero_last)))))
    Test.equal (ref "assert") (ref (kind (Domain.run (\() -> trap_take 9 (ref no_zero)))))
"#;
    // The IR of the module that `run_all_modes` runs: it reports no trap, so the std functions
    // are expanded.
    let all = format!("{functions}{values}");
    let ir = emit_test_ir(&all, false, llvm::Allocator::Counting, false);
    // The functions that sum a range fuse twice: the range is a builder that the sum consumes.
    for name in [
        "pick_get",
        "pick_index",
        "pick_last",
        "pick_try_last",
        "pick_two",
        "take_sum",
        "skip_sum",
        "sub_sum",
        "tail_sum",
        "rev_fold",
        "map2_right",
        "map2_left",
        "map2_both",
        "zip_right",
        "chars_exists",
        "counted_prefix",
        "shifted_read",
        "list_take_sum",
        "trap_exists",
        "trap_forall",
        "trap_find",
        "trap_return",
        "trap_take",
        "trap_pick",
    ] {
        let body = fn_body(&ir, name);
        assert!(
            !body.contains("@tz.alloc(")
                && !body.contains("@tz.fn.Array.map")
                && !body.contains("@tz.fn.String.chars")
                && !body.contains("@tz.fn.List.take")
                && !body.contains("@tz.builtin.Vec.with_cap"),
            "{name} must not allocate:\n{body}"
        );
    }
    // The copy of a range allocates its result and nothing else.
    for name in ["truncate_sum", "slice_copy"] {
        let body = fn_body(&ir, name);
        assert_eq!(
            body.matches("@tz.alloc(").count() + body.matches("@tz.builtin.Vec.with_cap").count(),
            1,
            "{name} must allocate only the copy:\n{body}"
        );
    }
    // A view computes an element where it is read, so a read that a loop repeats, also at an
    // offset that changes with the iteration (`paired_read`, `held_read`), and a read in
    // a loop over a producer that must be checked in full first, keep the array.
    for name in ["repeated_read", "paired_read", "held_read", "trap_in_loop"] {
        let body = fn_body(&ir, name);
        assert!(
            body.contains("@tz.alloc("),
            "{name} must keep the intermediate array:\n{body}"
        );
    }

    run_all_modes(&all);
    run_native_modes(&format!("{functions}{traps}"));
}

/// PS04 / PS29: a comprehension whose element function captures a value with a destructor now
/// aliases the captured local instead of moving it (`PS29`), so views, residual loops, and silent
/// producers with trapping consumers all fuse while keeping `labels` on the stack (0 allocations
/// for `owned_index`, `owned_length`, `owned_exit`, `owned_trap_fold`, and 1 for `owned_slice`'s
/// copy, with no intermediate `@tz.specialized` closure calls).
#[test]
fn ps04_keeps_the_array_of_a_comprehension_that_owns_a_capture() {
    let functions = r#"
@inline(never)
def owned_index :: own i64 -> i64 = \k ->
    let labels = ["wxyz"]
    let t = new [i64](3, \i -> i + labels[0].length)
    t[k] * 100

@inline(never)
def owned_length :: own i64 -> i64 = \k ->
    let labels = ["wxyz"]
    let t = new [i64](3, \i -> i + labels[0].length)
    t.length * 10 + t[k]

@inline(never)
def owned_slice :: own i64 -> own i64 -> i64 = \lo hi ->
    let labels = ["wxyz"]
    let t = new [i64](3, \i -> i + labels[0].length)
    let part = deref (ref t[lo ..< hi])
    part.length * 100 + part[0]

@inline(never)
def owned_exit :: own i64 -> i64 = \want ->
    let labels = ["wxyz"]
    let t = new [i64](3, \i -> 100 / (labels[0].length - i))
    for v in t do
        if v == want then return 1
    0

@inline(never)
def owned_trap_fold :: own i64 -> i64 = \d ->
    let labels = ["wxyz"]
    let t = new [i64](3, \i -> i + labels.length)
    let mut total = 0
    for v in t do total = total + 100 / (v + d)
    total
"#;
    let values = r#"
test "a comprehension that owns a capture" =
    Test.equal (ref 600i64) (ref (owned_index 2))
    Test.equal (ref 400i64) (ref (owned_index 0))
    Test.equal (ref 34i64) (ref (owned_length 0))
    Test.equal (ref 205i64) (ref (owned_slice 1 3))
    Test.equal (ref 1i64) (ref (owned_exit 50))
    Test.equal (ref 0i64) (ref (owned_exit 7))
    Test.equal (ref 108i64) (ref (owned_trap_fold 1))
"#;
    let all = format!("{functions}{values}");
    let ir = emit_test_ir(&all, false, llvm::Allocator::Counting, false);
    for name in [
        "owned_index",
        "owned_length",
        "owned_exit",
        "owned_trap_fold",
    ] {
        let body = fn_body(&ir, name);
        assert!(
            !body.contains("@tz.alloc(") && !body.contains("@tz.specialized."),
            "{name} must fuse and keep `labels` on the stack:\n{body}"
        );
    }
    // The copy of the range is the only allocation, and the comprehension fuses away.
    let body = fn_body(&ir, "owned_slice");
    assert_eq!(
        body.matches("@tz.alloc(").count() + body.matches("@tz.builtin.Vec.with_cap").count(),
        1,
        "owned_slice must allocate only the copy:\n{body}"
    );
    assert!(
        !body.contains("@tz.specialized."),
        "owned_slice must fuse its comprehension:\n{body}"
    );

    run_all_modes(&all);
}

/// GC35 D2: hidden drops in intervening statements never overtake a producer trap, while
/// drop-free closures and movable drops keep fusion intact.
#[test]
fn fusion_law_defers_or_blocks_hidden_drops_before_producer_trap() {
    let trap_source = r#"
record Lease { taken: i64, returned: i64 }
instance Drop<Lease> {
    fn drop lease = assert (lease.taken == lease.returned)
}

def adder :: i64 -> (i64 -> i64) = \n ->
    let held = Arc.new (Lease { taken: 3, returned: 2 })
    \x -> x + n * (Arc.get held).taken

def spend_block :: i64 -> i64 = \n ->
    let work = adder 1
    let parts = new [i64] (n, \i -> 100 / (i - 2))
    let mut total = { let _held = work; 0 }
    for part in parts do
        total = total + part
    total

def spend_match :: i64 -> i64 = \n ->
    let work = adder 1
    let parts = new [i64] (n, \i -> 100 / (i - 2))
    let mut total = match work with | _w -> 0
    for part in parts do
        total = total + part
    total

def spend_branch :: bool -> i64 -> i64 = \flag n ->
    let work = adder 1
    let parts = new [i64] (n, \i -> 100 / (i - 2))
    let mut total = if flag then { let _held = work; 0 } else 0
    for part in parts do
        total = total + part
    total

def spend_inner_alias :: i64 -> i64 = \n ->
    let work = adder 1
    let parts = new [i64] (n, \i -> 100 / (i - 2))
    let mut total = { let inner = work; let _held = inner; 0 }
    for part in parts do
        total = total + part
    total

def spend_with_heap_fits :: i64 -> i64 -> i64 = \n m ->
    let work = adder 1
    let parts = new [i64] (n, \i -> 100 / (i - 2))
    let s = new [i64] (m, \j -> j) |> Array.sum
    let mut total = { let _held = work; s }
    for part in parts do
        total = total + part
    total

def spend_owned :: i64 -> i64 = \n ->
    let lease = Lease { taken: 3, returned: 2 }
    let work = Owned.function (\x -> x + lease.taken)
    let parts = new [i64] (n, \i -> 100 / (i - 2))
    Owned.drop work
    let mut total = 0
    for part in parts do
        total = total + part
    total

test "spend_block traps" =
    ignore (spend_block 4)

test "spend_match traps" =
    ignore (spend_match 4)

test "spend_branch traps" =
    ignore (spend_branch true 4)

test "spend_inner_alias traps" =
    ignore (spend_inner_alias 4)

test "spend_with_heap_fits traps" =
    ignore (spend_with_heap_fits 4 4)

test "spend_owned traps" =
    ignore (spend_owned 4)
"#;
    let trap_ir = emit_test_ir(trap_source, false, llvm::Allocator::Counting, false);
    // `spend_branch`, `spend_inner_alias`, and `spend_with_heap_fits` must not fuse.
    for name in ["spend_branch", "spend_inner_alias", "spend_with_heap_fits"] {
        let body = fn_body(&trap_ir, name);
        assert!(
            body.contains("@tz.alloc(") || body.contains("alloca [4 x i64]"),
            "{name} must NOT fuse producer with consumer:\n{body}"
        );
    }
    let wasm_trap_ir = emit_test_ir(trap_source, true, llvm::Allocator::Counting, false);
    for name in ["spend_inner_alias", "spend_with_heap_fits"] {
        let body = fn_body(&wasm_trap_ir, name);
        assert!(
            body.contains("@tz.alloc(") || body.contains("alloca [4 x i64]"),
            "wasm {name} must NOT fuse producer with consumer:\n{body}"
        );
    }
    // `spend_block`, `spend_match`, and `spend_owned` rescue the drop to after the fused loop
    // (after the loop's division call / `sdiv`, before returning).
    for name in ["spend_block", "spend_match", "spend_owned"] {
        let body = fn_body(&trap_ir, name);
        let prod_pos = body
            .find("sdiv i64")
            .or_else(|| body.find("call fastcc i64 @tz.fn.$lambda."))
            .unwrap_or_else(|| panic!("{name}: missing producer in IR:\n{body}"));
        let drop_pos = body
            .rfind("@tz.fn.$builtin.Owned.drop")
            .or_else(|| body.rfind("@tz.closure.drop"))
            .or_else(|| body.rfind("@tz.release"))
            .or_else(|| body.rfind("@tz.fn.Main.$instance."))
            .unwrap_or_else(|| panic!("{name}: missing release/drop in IR:\n{body}"));
        assert!(
            prod_pos < drop_pos,
            "{name}: drop/release at {drop_pos} must come after producer loop at {prod_pos}:\n{body}"
        );
    }
    let bin = env!("CARGO_BIN_EXE_tsuzuri");
    let scratch = std::env::temp_dir().join(format!("tz-gc35-{}", std::process::id()));
    let _ = std::fs::create_dir_all(&scratch);
    for (name, call) in [
        ("spend_block", "spend_block 4"),
        ("spend_match", "spend_match 4"),
        ("spend_branch", "spend_branch true 4"),
        ("spend_inner_alias", "spend_inner_alias 4"),
        ("spend_with_heap_fits", "spend_with_heap_fits 4 4"),
        ("spend_owned", "spend_owned 4"),
    ] {
        let dir = scratch.join(name);
        let _ = std::fs::create_dir_all(&dir);
        let path = dir.join("Main.tz");
        let source = format!(
            "{trap_source}\ndef main :: unit -> i32 = \\() ->\n    let _ = {call}\n    0i32\n"
        );
        std::fs::write(&path, source).unwrap();
        for optimization in [0, 3] {
            let opt = format!("-O{optimization}");
            let output = std::process::Command::new(bin)
                .args(["run", &opt])
                .arg(&path)
                .output()
                .unwrap();
            let stderr = String::from_utf8_lossy(&output.stderr);
            assert!(
                !output.status.success(),
                "native {opt} {name} unexpectedly succeeded:\n{stderr}"
            );
            assert!(
                stderr.contains("division by zero"),
                "native {opt} {name} trapped for wrong reason:\n{stderr}"
            );
        }
    }

    let wasm_dir = scratch.join("wasm");
    let _ = std::fs::create_dir_all(&wasm_dir);
    let wasm_tz = wasm_dir.join("Main.tz");
    let wasm_source = format!(
        "{trap_source}
export def run_block :: i64 -> i64 = \\n -> spend_block n
export def run_match :: i64 -> i64 = \\n -> spend_match n
export def run_branch :: bool -> i64 -> i64 = \\flag n -> spend_branch flag n
export def run_inner_alias :: i64 -> i64 = \\n -> spend_inner_alias n
export def run_with_heap_fits :: i64 -> i64 -> i64 = \\n m -> spend_with_heap_fits n m
export def run_owned :: i64 -> i64 = \\n -> spend_owned n
"
    );
    std::fs::write(&wasm_tz, wasm_source).unwrap();
    let mjs_path = wasm_dir.join("trap.mjs");
    let glue_build = std::process::Command::new(bin)
        .args([
            "build",
            "--no-cache",
            "--target",
            "wasm32",
            "--emit",
            "bindings-js",
        ])
        .arg(&wasm_tz)
        .arg("-o")
        .arg(&mjs_path)
        .output()
        .unwrap();
    assert!(
        glue_build.status.success(),
        "wasm32 bindings-js build failed:\n{}",
        String::from_utf8_lossy(&glue_build.stderr)
    );
    let wasm_runner = r#"
import { readFileSync } from "node:fs";
import { pathToFileURL } from "node:url";
const [mjsPath, wasmPath] = process.argv.slice(1);
const { load, TsuzuriTrap } = await import(pathToFileURL(mjsPath).href);
const bytes = readFileSync(wasmPath);
const sites = JSON.parse(readFileSync(`${wasmPath}.trap.json`, "utf8")).sites;
const api = await load(bytes, { sites });
for (const [name, fn] of [
  ["spend_block", () => api.exports.run_block(4n)],
  ["spend_match", () => api.exports.run_match(4n)],
  ["spend_branch", () => api.exports.run_branch(true, 4n)],
  ["spend_inner_alias", () => api.exports.run_inner_alias(4n)],
  ["spend_with_heap_fits", () => api.exports.run_with_heap_fits(4n, 4n)],
  ["spend_owned", () => api.exports.run_owned(4n)],
]) {
  let caught;
  try { fn(); } catch (e) { caught = e; }
  if (!(caught instanceof TsuzuriTrap) || caught.trap.reason !== "trap" || caught.trap.kind !== "integer division by zero") {
    console.error(`${name}: expected integer division by zero TsuzuriTrap, got`, caught);
    process.exit(1);
  }
}
"#;
    for opt in ["-O0", "-O3"] {
        let wasm_file = wasm_dir.join(format!("trap{opt}.wasm"));
        let build = std::process::Command::new(bin)
            .args([
                "build",
                "--no-cache",
                "--target",
                "wasm32",
                "--trap-info",
                opt,
            ])
            .arg(&wasm_tz)
            .arg("-o")
            .arg(&wasm_file)
            .output()
            .unwrap();
        assert!(
            build.status.success(),
            "wasm32 {opt} build failed:\n{}",
            String::from_utf8_lossy(&build.stderr)
        );
        let run_wasm = std::process::Command::new("node")
            .args(["--input-type=module", "-e", wasm_runner])
            .arg(&mjs_path)
            .arg(&wasm_file)
            .output()
            .unwrap();
        assert!(
            run_wasm.status.success(),
            "wasm32 {opt} failed:\nstdout:\n{}\nstderr:\n{}",
            String::from_utf8_lossy(&run_wasm.stdout),
            String::from_utf8_lossy(&run_wasm.stderr)
        );
    }
    let _ = std::fs::remove_dir_all(&scratch);

    // Keep.tz & KeepDrop.tz: fusion stays intact (no `@tz.alloc(`) and outputs match.
    let keep_source = r#"
record Lease { taken: i64, returned: i64 }
instance Drop<Lease> {
    fn drop lease = assert (lease.taken == lease.returned)
}
record Door { lease: Lease, width: i64 }

@inline(never)
def total :: i64 -> i64 = \n ->
    let price = \x -> x + n
    let t = new [i64] (n, \i -> i * 2)
    let mut s = price 1
    for y in t do
        s = s + price y
    s

@inline(never)
def rate :: i64 -> ref [i64] -> i64 = \k xs ->
    xs |> Array.map (\x -> 1000000 / x) |> Array.map (\x -> x + k) |> Array.sum

@inline(never)
def area :: own Door -> i64 -> i64 = \door n ->
    let t = new [i64] (n, \i -> 100 / (i + 1))
    let width = door.width
    let mut s = 0
    for y in t do
        s = s + y * width
    s

@inline(never)
def hold :: own (i64 -> i64) -> i64 -> i64 = \work n ->
    let t = new [i64] (n, \i -> 100 / (i + 1))
    let mut s = { let _held = work; 0 }
    for y in t do
        s = s + y
    s

test "keep and keep_drop preserve fused results" =
    let door = Door { lease: Lease { taken: 1, returned: 1 }, width: 3 }
    let k = door.width
    Test.equal (ref 33i64) (ref (total 4))
    Test.equal (ref 1750006i64) (ref (rate 2 (ref [1, 2, 4])))
    Test.equal (ref 624i64) (ref (area door 4))
    Test.equal (ref 208i64) (ref (hold (\x -> x + k) 4))
"#;
    let keep_ir = emit_test_ir(keep_source, false, llvm::Allocator::Counting, false);
    for name in ["total", "rate", "area", "hold"] {
        let body = fn_body(&keep_ir, name);
        assert!(
            !body.contains("@tz.alloc("),
            "{name} must stay fused without @tz.alloc(:\n{body}"
        );
    }
    run_all_modes(keep_source);
}

fn run_native_modes(source: &str) {
    let module = tsuzuri::analyze_current(source).unwrap_or_else(|e| {
        let line = source[..e.span.start].lines().count();
        panic!("line {line} {}: {}", e.code, e.message);
    });
    for optimization in [0, 3] {
        run_native_at(&module, optimization);
    }
}

fn run_native_at(module: &tsuzuri::check::CheckedModule, optimization: u8) {
    let report = run_tests(
        module,
        &TestOptions {
            target: Target::Native,
            optimization,
            ..Default::default()
        },
    )
    .unwrap_or_else(|e| panic!("Native -O{optimization}: {}", e.message));
    assert!(!report.results.is_empty(), "expected at least one test");
    for result in &report.results {
        assert!(
            result.failure.is_none(),
            "Native -O{optimization} {}: {:?}\n{}",
            result.case.name,
            result.failure,
            result.output
        );
    }
}

#[test]
fn fusion_law_user_builder_single_vs_multi_use() {
    let source = r#"
def user_single_use :: ref [i64] -> i64 = \xs ->
    let mut b = Vec.with_cap xs.length
    for x in xs do
        Vec.push_mut (x * 2) (ref mut b)
    let arr = Vec.to_array b
    let mut total = 0
    for v in arr do
        total = total + v
    total

def user_two_uses :: ref [i64] -> i64 = \xs ->
    let mut b = Vec.with_cap xs.length
    for x in xs do
        Vec.push_mut (x * 2) (ref mut b)
    let arr = Vec.to_array b
    let mut total = 0
    for v in arr do
        total = total + v
    total + arr.length

test "user builder fusion" =
    let xs = [1, 2, 3, 4]
    Test.equal (ref 20i64) (ref (user_single_use (ref xs)))
    Test.equal (ref 24i64) (ref (user_two_uses (ref xs)))
"#;
    let ir = emit_test_ir(source, false, llvm::Allocator::Counting, false);
    let single = fn_body(&ir, "user_single_use");
    assert!(
        !single.contains("Vec.with_cap")
            && !single.contains("Vec.to_array")
            && !single.contains("@tz.vec.grow_one")
            && !single.contains("@tz.alloc("),
        "single-use user builder must fuse:\n{single}"
    );
    let multi = fn_body(&ir, "user_two_uses");
    assert!(
        multi.contains("Vec.with_cap") || multi.contains("Vec.to_array"),
        "multi-use user builder must NOT fuse:\n{multi}"
    );
    run_all_modes(source);
}

#[test]
fn fusion_law_round1_soundness_and_trap_preservation() {
    let value_source = r#"
def escaped_elem_ref :: unit -> i64 = \() ->
    let t = new [i64](3, \i -> (i + 1) * 100)
    let mut saved: Maybe<ref i64> = Maybe.None
    for x in t do
        match saved with
        | Maybe.None -> saved = Maybe.Some (ref x)
        | Maybe.Some _ -> ()
    match saved with
    | Maybe.Some r -> deref r
    | Maybe.None -> -1

def reverse_dep :: ref [i64] -> i64 = \xs ->
    let mut k = 0
    let mut b = Vec.empty()
    for x in xs do
        k = k + 1
        Vec.push_mut x (ref mut b)
    let arr = Vec.to_array b
    let mut total = 0
    for _v in arr do total = total + k
    total

def p2_newarray_eval_once :: i64 -> i64 = \n ->
    let mut calls = 0
    let t = new [i64](n, \i -> { calls = calls + 1; i + 1 })
    let out = new [i64](t.length, \i -> t[i] + t[i])
    calls * 100 + out[0] + out[1]

test "escaped element reference, reverse dependency, and eval-once preserve semantics" =
    Test.equal (ref 100i64) (ref (escaped_elem_ref ()))
    let xs = [1, 2, 3, 4]
    Test.equal (ref 16i64) (ref (reverse_dep (ref xs)))
    Test.equal (ref 206i64) (ref (p2_newarray_eval_once 2))
"#;
    run_all_modes(value_source);

    let trap_source = r#"
def growing_cap_traps :: i64 -> i64 = \divisor ->
    let mut b = Vec.with_cap (10 / divisor)
    for i in 0 ..< 3 do
        Vec.push_mut i (ref mut b)
    let arr = Vec.to_array b
    let mut total = 0
    for v in arr do total = total + v
    total

def neg_len_sum :: i64 -> i64 = \n ->
    let t = new [i64](n, \i -> i)
    let mut total = 0
    for v in t do total = total + v
    total

def p2_newarray_trap :: i64 -> [i64] = \n ->
    let t = new [i64](n, \i -> 100 / i)
    new [i64](t.length, \i -> if i == 0 then 0 else t[i])

test "growing builder cap traps" =
    match Domain.run (\() -> growing_cap_traps 0) with
    | Result.Ok _ -> assert false
    | Result.Error _ -> ()

test "negative length traps" =
    match Domain.run (\() -> neg_len_sum (-1)) with
    | Result.Ok _ -> assert false
    | Result.Error _ -> ()

test "skipped-branch producer traps" =
    match Domain.run (\() -> (p2_newarray_trap 3).length) with
    | Result.Ok _ -> assert false
    | Result.Error _ -> ()
"#;
    run_native_modes(trap_source);

    let native_ir = emit_test_ir(trap_source, false, llvm::Allocator::Counting, false);
    let neg_native = fn_body(&native_ir, "neg_len_sum");
    assert!(
        neg_native.contains("@tz.builtin.$wasm.__heap_fits."),
        "native neg_len_sum must call __heap_fits:\n{neg_native}"
    );
    let heap_fits_def = native_ir
        .split("define internal i8 @tz.builtin.$wasm.__heap_fits.")
        .nth(1)
        .and_then(|s| s.split("\n}\n").next())
        .expect("missing @tz.builtin.$wasm.__heap_fits definition");
    assert!(
        heap_fits_def.contains("icmp ule i64 %arg0,")
            && heap_fits_def.contains("udiv i64 9223372036854775807"),
        "native __heap_fits must validate negative length and byte-size overflow:\n{heap_fits_def}"
    );
    let wasm_ir = emit_test_ir(trap_source, true, llvm::Allocator::Counting, false);
    let neg_wasm = fn_body(&wasm_ir, "neg_len_sum");
    assert!(
        neg_wasm.contains("@tz.builtin.$wasm.__heap_fits.")
            && wasm_ir.contains("@tz.wasm.heap_fits("),
        "wasm neg_len_sum must retain heap_fits check:\n{neg_wasm}"
    );
    let value_ir = emit_test_ir(value_source, false, llvm::Allocator::Counting, false);
    let escaped = fn_body(&value_ir, "escaped_elem_ref");
    assert!(
        escaped.contains("@tz.alloc(") || escaped.contains("alloca [3 x i64]"),
        "escaping element borrow must NOT fuse:\n{escaped}"
    );
    let rev = fn_body(&value_ir, "reverse_dep");
    assert!(
        rev.contains("Vec.to_array"),
        "reverse dependency (P mutating local read by C) must NOT fuse:\n{rev}"
    );
}

#[test]
fn fusion_law_drops_borrowed_owned_temp_args() {
    let source = r#"
def make_a :: unit -> [f64] = \() -> [3.0, -2.0, 0.0, 5.0, 1.0]
def make_b :: unit -> [f64] = \() -> [-1.0, 4.0, 2.0]

pure def add_polys :: ref [f64] -> ref [f64] -> [f64] = \left right ->
    let longer = if left.length > right.length then left.length else right.length
    new [f64](if longer == 0 then 1 else longer, \i ->
        (if i < left.length then left[i] else 0.0) + (if i < right.length then right[i] else 0.0))

def sum_added :: unit -> i64 = \() ->
    let out = add_polys (ref (make_a ())) (ref (make_b ()))
    let mut total = out.length
    for i in 0 ..< out.length do
        total = total + (out[i] as i64)
    total

test "borrowed owned temporaries passed to fused producer are freed" =
    Test.equal (ref 17i64) (ref (sum_added ()))
"#;
    let ir = emit_test_ir(source, false, llvm::Allocator::Counting, false);
    let body = fn_body(&ir, "sum_added");
    assert!(
        body.matches("@tz.free(").count() >= 2,
        "sum_added must free both temporary arrays after fusion:\n{body}"
    );
    run_all_modes(source);
}

#[test]
fn ga63_fusion_soundness_mut_len_and_continue() {
    let source = r#"
@inline(never)
def bug1_mut_len :: i64 -> i64 = \init ->
    let mut n = init
    let t = new [i64](n, \i -> i * 2)
    let mut sum = 0
    for x in t do
        sum = sum + x
    n = 999
    sum + t.length

@inline(never)
def grown :: i64 -> i64 = \first ->
    let mut size = first
    let mut total = 0
    while size <= 4 do
        let buf = new [i64](size, \i -> i)
        let mut s = 0
        for x in buf do
            s = s + x
        size = size * 2
        total = total + s + buf.length
    total

def bump :: ref mut i64 -> unit = \r -> deref r = deref r + 95

@inline(never)
def indexed :: i64 -> i64 = \k ->
    let mut n = k
    let t = new [i64](n, \i -> i + 1)
    let mut s = 0
    for i in 0 ..< t.length do
        s = s + t[i]
    bump (ref mut n)
    s + t.length

@inline(never)
def bug2_ice :: i64 -> i64 = \flag ->
    let t = {
        let mut b = Vec.empty();
        Vec.push_mut flag (ref mut b);
        Vec.push_mut 10 (ref mut b);
        Vec.to_array b
    }
    let mut total = 0
    for x in t do
        if x == 0 then continue
        total = total + x
    total

@inline(never)
def bug2_hijack :: i64 -> i64 = \flag ->
    let mut total = 0
    for _outer in 0 ..< 3 do
        let t = {
            let mut b = Vec.empty();
            Vec.push_mut flag (ref mut b);
            Vec.push_mut 10 (ref mut b);
            Vec.to_array b
        }
        let mut inner = 0
        for x in t do
            if x == 0 then continue
            inner = inner + x
        total = total + inner + 100
    total

@inline(never)
def bug3_if_loop :: bool -> i64 -> i64 = \flag limit ->
    let mut skipped = 0
    let t = {
        let mut b = Vec.empty();
        if flag then
            for i in 0 ..< limit do
                Vec.push_mut i (ref mut b)
                skipped = skipped + 1;
        Vec.to_array b
    }
    let mut sum = 0
    for x in t do
        if x == 0 then continue
        sum = sum + x
    sum * 100 + skipped

@inline(never)
def bug3_match_loop :: i64 -> i64 -> i64 = \tag limit ->
    let mut skipped = 0
    let t = {
        let mut b = Vec.empty();
        match tag with
        | 0 -> ()
        | _ ->
            for i in 0 ..< limit do
                Vec.push_mut i (ref mut b)
                skipped = skipped + 1;
        Vec.to_array b
    }
    let mut sum = 0
    for x in t do
        if x == 0 then continue
        sum = sum + x
    sum * 100 + skipped

@inline(never)
def bug3_block_loop :: i64 -> i64 = \limit ->
    let mut skipped = 0
    let t = {
        let mut b = Vec.empty();
        {
            for i in 0 ..< limit do
                Vec.push_mut i (ref mut b)
                skipped = skipped + 1
        };
        Vec.to_array b
    }
    let mut sum = 0
    for x in t do
        if x == 0 then continue
        sum = sum + x
    sum * 100 + skipped

@inline(never)
def scan_continue :: i64 -> i64 = \extra ->
    let xs = new [i64](5 + extra, \i -> i + 1)
    let sums = xs |> Array.scan (\a x -> a + x) 0
    let mut s = 0
    for y in sums do
        if y % 2 == 1 then continue
        s = s + y
    s

@inline(never)
def tail_in_if :: i64 -> i64 -> i64 = \n on ->
    let mut b = Vec.empty()
    if on > 0 then
        for x in 0 ..< n do
            Vec.push_mut (x * 3) (ref mut b)
    let t = Vec.to_array b
    let mut s = 0
    for y in t do
        if y % 2 == 1 then continue
        s = s + y
    s

test "GA63 fusion soundness for mutable length and builder continue" =
    Test.equal (ref 25i64) (ref (bug1_mut_len 5))
    Test.equal (ref 13i64) (ref (grown 2))
    Test.equal (ref 20i64) (ref (indexed 5))
    Test.equal (ref 10i64) (ref (bug2_ice 0))
    Test.equal (ref 330i64) (ref (bug2_hijack 0))
    Test.equal (ref 604i64) (ref (bug3_if_loop true 4))
    Test.equal (ref 604i64) (ref (bug3_match_loop 1 4))
    Test.equal (ref 604i64) (ref (bug3_block_loop 4))
    Test.equal (ref 16i64) (ref (scan_continue 0))
    Test.equal (ref 18i64) (ref (tail_in_if 5 1))
"#;
    let ir = emit_test_ir(source, false, llvm::Allocator::Counting, false);
    for name in ["bug1_mut_len", "grown", "indexed", "tail_in_if"] {
        let body = fn_body(&ir, name);
        assert!(
            !body.contains("@tz.alloc("),
            "{name} must stay fused without @tz.alloc(:\n{body}"
        );
    }
    run_all_modes(source);
}

#[test]
fn ga72_fusion_between_moves_and_flat_builder_locals() {
    let source = r#"
record Holder { xs: [i64], tag: Vec<i64> }
record Look {r} { at: ref {r} Vec<i64>, tag: i64 }

def make_vec :: i64 -> Vec<i64> = \n -> Vec.of_array (new [i64](n, \i -> i + 1))

@inline(never)
def eat_vec :: own Vec<i64> -> i64 = \v -> Vec.len (ref v)

@inline(never)
def len_vec :: ref Vec<i64> -> i64 = \v -> Vec.len v

@inline(never)
def eat_str :: own string -> i64 = \s -> s.length

@inline(never)
def take_holder :: own Holder -> i64 = \h -> Vec.len (ref h.tag)

@inline(never)
def scratch_len :: i64 -> i64 = \n ->
    let tmp = Vec.of_array (new [i64](n, \_ -> 7))
    Vec.len (ref tmp)

@inline(never)
def builder_reads_moved :: i64 -> i64 = \n ->
    let v = make_vec n
    let t = {
        let mut b = Vec.empty();
        for i in 0 ..< n do
            Vec.push_mut ((Maybe.or 0 (Vec.get i (ref v))) * 2) (ref mut b);
        Vec.to_array b
    }
    let m = eat_vec v
    let mut total = 0
    for x in t do
        total = total + x
    total + m

@inline(never)
def comprehension_reads_moved :: i64 -> i64 = \n ->
    let v = make_vec n
    let r = ref v
    let t = new [i64](n, \i -> (Maybe.or 0 (Vec.get i r)) * 2)
    let m = eat_vec v
    let mut total = 0
    for x in t do
        total = total + x
    total + m

@inline(never)
def alloc_in_producer :: i64 -> i64 = \n ->
    let v = make_vec n
    let r = ref v
    let t = new [i64](n, \i -> (Maybe.or 0 (Vec.get i r)) * 2 + scratch_len n - n)
    let m = eat_vec v
    let mut total = 0
    for x in t do
        total = total + x
    total + m

@inline(never)
def string_reads_moved :: i64 -> i64 = \n ->
    let s = String.repeat n "abcdefghijklmnopqrstuvwxyz"
    let r = ref s
    let t = new [i64](r.length, \i -> (r[i] as i64) - 96)
    let m = eat_str s
    let mut total = 0
    for x in t do
        total = total + x
    total + m

@inline(never)
def holder_let :: i64 -> i64 = \n ->
    let h = Holder { xs: new [i64](n, \i -> i + 1), tag: Vec.of_array [1, 2, 3] }
    let t = Array.map (\x -> x * 2) (ref h.xs)
    let init = take_holder h
    Array.fold (\acc x -> acc + x) init t

@inline(never)
def holder_pipe :: i64 -> i64 = \n ->
    let h = Holder { xs: new [i64](n, \i -> i + 1), tag: Vec.of_array [1, 2, 3] }
    Array.map (\x -> x * 2) (ref h.xs) |> Array.fold (\acc x -> acc + x) (take_holder h)

@inline(never)
def through_mutable :: i64 -> i64 = \n ->
    let u = make_vec n
    let v = make_vec n
    let mut m = ref u
    m = ref v
    let r = m
    let t = new [i64](n, \i -> r[i] * 2)
    let mut s = eat_vec v
    for y in t do
        s = s + y
    s

@inline(never)
def in_record :: i64 -> i64 = \n ->
    let v = make_vec n
    let look = Look { at: ref v, tag: 1 }
    let t = new [i64](n, \i -> look.at[i] * 2)
    let mut s = eat_vec v
    for y in t do
        s = s + y
    s

@inline(never)
def in_closure :: i64 -> i64 = \n ->
    let v = make_vec n
    let rv = ref v
    let f = \(i: i64) -> rv[i] * 2
    let t = new [i64](n, \i -> f i)
    let mut s = eat_vec v
    for y in t do
        s = s + y
    s

@inline(never)
def in_pattern :: i64 -> i64 = \n ->
    let v = make_vec n
    match Maybe.Some (ref v) with
    | Maybe.Some r ->
        let t = new [i64](n, \i -> r[i] * 2)
        let mut s = eat_vec v
        for y in t do
            s = s + y
        s
    | Maybe.None -> 0

@inline(never)
def one_branch :: i64 -> i64 = \n ->
    let v = make_vec n
    let r = ref v
    let t = new [i64](n, \i -> r[i] * 2)
    let mut s = if n > 0 then eat_vec v else 7
    for y in t do
        s = s + y
    s

@inline(never)
def in_capture :: i64 -> i64 = \n ->
    let v = make_vec n
    let r = ref v
    let t = new [i64](n, \i -> r[i] * 2)
    let u = {
        let k = eat_vec v;
        new [i64](t.length, \i -> t[i] + k)
    }
    u[0] + u[n - 1]

@inline(never)
def into_block :: i64 -> i64 = \n ->
    let v = make_vec n
    let r = ref v
    let t = new [i64](n, \i -> r[i] * 2)
    let mut s = {
        let gone = v;
        Vec.len (ref gone)
    }
    for y in t do
        s = s + y
    s

def reassigned :: i64 -> ref Vec<i64> -> i64 = \n mut r ->
    let v = make_vec n
    r = ref v
    let t = new [i64](n, \i -> r[i] * 2)
    let mut s = eat_vec v
    for y in t do
        s = s + y
    s

@inline(never)
def through_parameter :: i64 -> i64 = \n ->
    let u = make_vec n
    reassigned n (ref u)

@inline(never)
def keep_read_only :: i64 -> i64 = \n ->
    let v = make_vec n
    let t = {
        let mut b = Vec.empty();
        for i in 0 ..< n do
            Vec.push_mut ((Maybe.or 0 (Vec.get i (ref v))) * 2) (ref mut b);
        Vec.to_array b
    }
    let m = len_vec (ref v)
    let mut total = 0
    for x in t do
        total = total + x
    total + m

@inline(never)
def keep_move_after :: i64 -> i64 = \n ->
    let v = make_vec n
    let t = {
        let mut b = Vec.empty();
        for i in 0 ..< n do
            Vec.push_mut ((Maybe.or 0 (Vec.get i (ref v))) * 2) (ref mut b);
        Vec.to_array b
    }
    let mut total = 0
    for x in t do
        total = total + x
    let m = eat_vec v
    total + m

@inline(never)
def keep_move_other :: i64 -> i64 = \n ->
    let other = Vec.of_array [1, 2, 3]
    let v = make_vec n
    let r = ref v
    let t = new [i64](n, \i -> (Maybe.or 0 (Vec.get i r)) * 2)
    let m = eat_vec other
    let mut total = 0
    for x in t do
        total = total + x
    total + m

@inline(never)
def compared :: i64 -> i64 = \n ->
    let w = String.repeat n "ab"
    let r = ref w
    let t = new [i64](n * 2, \i -> r[i] as i64)
    let same = if w == "abab" then 1 else 0
    let mut s = 0
    for y in t do
        s = s + y
    s * 10 + same

@inline(never)
def beside :: i64 -> i64 = \n ->
    let mut b = Vec.empty()
    let k = n * 3
    for x in 0 ..< n do
        Vec.push_mut (x + k) (ref mut b)
    let t = Vec.to_array b
    let mut s = 0
    for y in t do
        s = s + y * k
    s

@inline(never)
def k_reads_count :: ref [i64] -> i64 = \xs ->
    let mut b = Vec.empty()
    let mut count = 0
    for x in xs do
        count = count + 1
        Vec.push_mut x (ref mut b)
    let t = Vec.to_array b
    let mut s = 0
    for y in t do
        s = s + y * count
    s

@inline(never)
def k_reads_count_cap :: ref [i64] -> i64 = \xs ->
    let mut b = Vec.with_cap xs.length
    let mut count = 0
    for x in xs do
        count = count + 1
        Vec.push_mut x (ref mut b)
    let t = Vec.to_array b
    let mut s = 0
    for y in t do
        s = s + y * count
    s

@inline(never)
def k_reads_reassigned :: ref [i64] -> i64 = \xs ->
    let mut b = Vec.empty()
    let mut m = 1
    for x in xs do
        Vec.push_mut x (ref mut b)
    m = 5
    let t = Vec.to_array b
    let mut s = 0
    for y in t do
        s = s + y * m
    s

@inline(never)
def weighted :: ref [i64] -> i64 = \xs ->
    let mut b = Vec.empty()
    let mut largest = 0
    for x in xs do
        if x > largest then largest = x
        Vec.push_mut x (ref mut b)
    let t = Vec.to_array b
    let mut above_half = 0
    for y in t do
        if y * 2 >= largest then above_half = above_half + 1
    above_half

@inline(never)
def filter_count_sum :: ref [i64] -> i64 = \xs ->
    let mut b = Vec.empty()
    let mut count = 0
    for x in xs do
        if x % 2 == 0 then
            count = count + 1
            Vec.push_mut x (ref mut b)
    let t = Vec.to_array b
    let n = count
    let mut s = 0
    for y in t do
        s = s + y
    s * 100 + n

@inline(never)
def between_reads_body_local :: ref [i64] -> i64 = \xs ->
    let mut b = Vec.empty()
    let scale = xs.length + 1
    for x in xs do
        Vec.push_mut (x * scale) (ref mut b)
    let t = Vec.to_array b
    let offset = scale + 1
    let mut s = 0
    for y in t do
        s = s + y
    s * 100 + offset

@inline(never)
def k_reads_later_local :: ref [i64] -> i64 = \xs ->
    let mut b = Vec.empty()
    for x in xs do
        Vec.push_mut x (ref mut b)
    let k = xs.length * 2
    let t = Vec.to_array b
    let mut s = 0
    for y in t do
        s = s + y * k
    s

@inline(never)
def reverse_dep_after_empty :: ref [i64] -> i64 = \xs ->
    let mut b = Vec.empty()
    let mut k = 0
    for x in xs do
        k = k + 1
        Vec.push_mut x (ref mut b)
    let t = Vec.to_array b
    let mut s = 0
    for y in t do
        s = s + (if y <= k then 1 else 0)
    k * 3 + s

@inline(never)
def rebuilt :: i64 -> i64 = \n ->
    let mut b = Vec.empty()
    let k = n * 3
    for x in 0 ..< n do
        Vec.push_mut (x + k) (ref mut b)
    let t = Vec.to_array b
    let u = new [i64](t.length, \i -> t[i] * k)
    u[0] + u[3]

def scaled :: i64 -> ref [i64] -> i64 = \k values ->
    let mut s = 0
    for v in values do
        s = s + v * k
    s

@inline(never)
def passed :: i64 -> i64 = \n ->
    let mut b = Vec.empty()
    let k = n * 3
    for x in 0 ..< n do
        Vec.push_mut (x + k) (ref mut b)
    let t = Vec.to_array b
    let r = scaled k (ref t)
    r + 1

@inline(never)
def mapped :: i64 -> i64 = \n ->
    let mut b = Vec.empty()
    let mut count = 0
    for x in 0 ..< n do
        count = count + 1
        Vec.push_mut x (ref mut b)
    let t = Vec.to_array b
    let u = Array.map (\y -> y * count) (ref t)
    u[1] + u[4]

@inline(never)
def before_builder_b :: ref [i64] -> i64 = \xs ->
    let scale = xs.length + 1
    let mut b = Vec.empty()
    for x in xs do
        Vec.push_mut (x * scale) (ref mut b)
    let t = Vec.to_array b
    let offset = scale + 1
    let mut s = 0
    for y in t do
        s = s + y
    s * 100 + offset

@inline(never)
def before_builder_c :: ref [i64] -> i64 = \xs ->
    let k = xs.length * 2
    let mut b = Vec.empty()
    for x in xs do
        Vec.push_mut x (ref mut b)
    let t = Vec.to_array b
    let mut s = 0
    for y in t do
        s = s + y * k
    s

test "GA72 fusion rejects moved owners and flat builder locals" =
    Test.equal (ref 24i64) (ref (builder_reads_moved 4))
    Test.equal (ref 24i64) (ref (comprehension_reads_moved 4))
    Test.equal (ref 24i64) (ref (alloc_in_producer 4))
    Test.equal (ref 754i64) (ref (string_reads_moved 2))
    Test.equal (ref 23i64) (ref (holder_let 4))
    Test.equal (ref 23i64) (ref (holder_pipe 4))
    Test.equal (ref 24i64) (ref (through_mutable 4))
    Test.equal (ref 24i64) (ref (in_record 4))
    Test.equal (ref 24i64) (ref (in_closure 4))
    Test.equal (ref 24i64) (ref (in_pattern 4))
    Test.equal (ref 24i64) (ref (one_branch 4))
    Test.equal (ref 18i64) (ref (in_capture 4))
    Test.equal (ref 24i64) (ref (into_block 4))
    Test.equal (ref 24i64) (ref (through_parameter 4))
    Test.equal (ref 24i64) (ref (keep_read_only 4))
    Test.equal (ref 24i64) (ref (keep_move_after 4))
    Test.equal (ref 23i64) (ref (keep_move_other 4))
    Test.equal (ref 3901i64) (ref (compared 2))
    Test.equal (ref 648i64) (ref (beside 4))
    Test.equal (ref 18i64) (ref (k_reads_count (ref [1, 2, 3])))
    Test.equal (ref 18i64) (ref (k_reads_count_cap (ref [1, 2, 3])))
    Test.equal (ref 30i64) (ref (k_reads_reassigned (ref [1, 2, 3])))
    Test.equal (ref 1i64) (ref (weighted (ref [1, 2, 3, 10])))
    Test.equal (ref 1203i64) (ref (filter_count_sum (ref [1, 2, 3, 4, 6])))
    Test.equal (ref 2405i64) (ref (between_reads_body_local (ref [1, 2, 3])))
    Test.equal (ref 36i64) (ref (k_reads_later_local (ref [1, 2, 3])))
    Test.equal (ref 16i64) (ref (reverse_dep_after_empty (ref [1, 2, 3, 4])))
    Test.equal (ref 324i64) (ref (rebuilt 4))
    Test.equal (ref 649i64) (ref (passed 4))
    Test.equal (ref 25i64) (ref (mapped 5))
    Test.equal (ref 2405i64) (ref (before_builder_b (ref [1, 2, 3])))
    Test.equal (ref 36i64) (ref (before_builder_c (ref [1, 2, 3])))
"#;
    let ir = emit_test_ir(source, false, llvm::Allocator::Counting, false);
    for name in [
        "builder_reads_moved",
        "comprehension_reads_moved",
        "alloc_in_producer",
    ] {
        let body = fn_body(&ir, name);
        let eat_pos = body
            .find("@tz.fn.Main.eat_vec")
            .unwrap_or_else(|| panic!("{name} missing eat_vec:\n{body}"));
        assert!(
            !body[eat_pos..].contains("Vec.get"),
            "{name} must NOT read Vec.get after eat_vec:\n{body}"
        );
    }
    let wasm_ir = emit_test_ir(source, true, llvm::Allocator::Host, false);
    for name in [
        "k_reads_count",
        "k_reads_count_cap",
        "k_reads_reassigned",
        "weighted",
        "filter_count_sum",
        "k_reads_later_local",
    ] {
        let body = fn_body(&ir, name);
        assert!(
            body.contains("Vec.to_array"),
            "native {name} must NOT fuse:\n{body}"
        );
        let wasm_body = fn_body(&wasm_ir, name);
        assert!(
            wasm_body.contains("Vec.to_array"),
            "wasm {name} must NOT fuse:\n{wasm_body}"
        );
    }
    for name in ["keep_read_only", "keep_move_after"] {
        let body = fn_body(&ir, name);
        assert!(
            !body.contains("Vec.push_mut") && !body.contains("Vec.to_array"),
            "{name} must stay fused:\n{body}"
        );
    }
    let other_body = fn_body(&ir, "keep_move_other");
    assert!(
        other_body.contains("@tz.builtin.$wasm.__heap_fits."),
        "keep_move_other must stay fused:\n{other_body}"
    );
    let compared_body = fn_body(&ir, "compared");
    assert!(
        !compared_body.contains("@tz.alloc("),
        "compared must stay fused without @tz.alloc(:\n{compared_body}"
    );
    for name in ["beside", "between_reads_body_local"] {
        let body = fn_body(&ir, name);
        assert!(
            !body.contains("Vec.push_mut") && !body.contains("Vec.to_array"),
            "{name} must stay fused:\n{body}"
        );
    }
    for name in ["before_builder_b", "before_builder_c"] {
        let body = fn_body(&ir, name);
        assert!(
            !body.contains("Vec.to_array"),
            "{name} must stay fused:\n{body}"
        );
    }
    run_all_modes(source);
}

#[test]
fn gb18_pipe_argument_order_keeps_fusion() {
    let source = r#"
def below :: i64 -> ref [i64] -> [i64] = \limit xs ->
    let mut b = Vec.empty()
    for x in xs do
        if x < limit then Vec.push_mut x (ref mut b)
    Vec.to_array b

@inline(never)
def piped :: ref [i64] -> i64 -> i64 = \xs k ->
    let t = xs |> below (k * 2)
    let mut s = 0
    for y in t do
        s = s + y
    s

test "GB18 pipe with pure partial argument stays fused" =
    let xs = [5, 6, 7]
    Test.equal (ref 5i64) (ref (piped (ref xs) 3))
"#;
    let ir = emit_test_ir(source, false, llvm::Allocator::Counting, false);
    let body = fn_body(&ir, "piped");
    assert!(
        !body.contains("@tz.alloc("),
        "piped must stay fused without @tz.alloc(:\n{body}"
    );
    run_all_modes(source);
}

#[test]
fn ga90_fusion_respects_casts_and_forwarding_types() {
    let source = r#"
@inline(never)
def idx_u8 :: i64 -> i64 = \n ->
    let t = new [i64](n, \i -> i)
    let mut s = 0
    for i in 0 ..< t.length do
        s = s + t[(i as i8u) as i64]
    s

@inline(never)
def idx_u8_single_cast :: i64 -> i64 = \n ->
    let t = new [i64](n, \i -> i)
    let mut s = 0
    for i in 0 ..< t.length do
        s = s + t[i as i8u]
    s

@inline(never)
def idx_u8_builder :: i64 -> i64 = \n ->
    let mut b = Vec.empty()
    for i in 0 ..< n do
        Vec.push_mut i (ref mut b)
    let t = Vec.to_array b
    let mut s = 0
    for i in 0 ..< t.length do
        s = s + t[(i as i8u) as i64]
    s

@inline(never)
def len_cast_loop :: i64 -> i64 = \n ->
    let t = new [i64](n, \i -> i)
    let mut s = 0
    for i in 0 ..< ((t.length as i8u) as i64) do
        s = s + t[i]
    s

@inline(never)
def len_cast_alias :: i64 -> i64 = \n ->
    let t = new [i64](n, \i -> i)
    let lim = (t.length as i8u) as i64
    let mut s = 0
    for i in 0 ..< lim do
        s = s + t[i]
    s

@inline(never)
def len_cast_after :: i64 -> i64 = \n ->
    let t = new [i64](n, \i -> i)
    let mut s = 0
    for x in t do
        s = s + x
    let _ = s
    (t.length as i8u) as i64

@inline(never)
def len_cast_i32_after :: i64 -> i32 = \n ->
    let t = new [i64](n, \i -> i)
    let mut s = 0
    for x in t do
        s = s + x
    let _ = s
    t.length as i32

@inline(never)
def len_cast_i32_loop :: i64 -> i64 = \n ->
    let t = new [i64](n, \i -> i)
    let mut s = 0
    for i in 0 ..< (t.length as i32) do
        s = s + t[i]
    s

@inline(never)
def new_len_cast :: i64 -> i64 = \n ->
    let t = new [i64](n, \i -> i)
    let u = new [i64]((t.length as i8u) as i64, \i -> t[i])
    u.length

@inline(never)
def new_idx_cast :: i64 -> i64 = \n ->
    let t = new [i64](n, \i -> i)
    let u = new [i64](t.length, \i -> t[(i as i8u) as i64])
    u[n - 1]

@inline(never)
def mean_f64 :: i64 -> f64 = \n ->
    let t = new [f64](n, \i -> (i as f64) + 0.5)
    let mut s = 0.0
    for x in t do
        s = s + x
    s / (t.length as f64)

def mean_fn :: ref [f64] -> f64 = \t ->
    let mut s = 0.0
    for x in t do
        s = s + x
    s / (t.length as f64)

@inline(never)
def mean_via_fn :: i64 -> f64 = \n ->
    let t = new [f64](n, \i -> (i as f64) + 0.5)
    mean_fn (ref t)

@inline(never)
def mean_array_map :: unit -> f64 = \() ->
    let xs = [1i64, 2, 3, 4]
    let ys = Array.map (\x -> (x as f64) * 2.0) (ref xs)
    mean_fn (ref ys)

def scaled :: i64 -> ref [i64] -> i64 = \k xs ->
    let mut s = 0
    for x in xs do
        s = s + x * k
    s

def narrow :: i64 -> ref [i64] -> i64 = \k xs -> scaled ((k as i8) as i64) xs
def widened :: i32 -> ref [i64] -> i64 = \k xs -> scaled (k as i64) xs
def by_ref :: ref i64 -> ref [i64] -> i64 = \k xs -> scaled (deref k) xs

@inline(never)
def call_narrow :: i64 -> i64 = \k ->
    let t = new [i64](3, \i -> i + 1)
    narrow k (ref t)

@inline(never)
def call_narrow_pipe :: i64 -> i64 = \k ->
    new [i64](3, \i -> i + 1) |> narrow k

@inline(never)
def call_widened :: i64 -> i64 = \k ->
    let t = new [i64](3, \i -> i + 1)
    widened (k as i32) (ref t)

@inline(never)
def call_by_ref :: i64 -> i64 = \k ->
    let t = new [i64](3, \i -> i + 1)
    by_ref (ref k) (ref t)

def multiples :: i64 -> i64 -> [i64] = \n k -> new [i64](n, \i -> i * k)
def narrow_multiples :: i64 -> i64 -> [i64] = \n k -> multiples n ((k as i8) as i64)
def squares :: i64 -> [i64] = \n -> new [i64](n, \i -> i * i)
def few_squares :: i64 -> [i64] = \n -> squares ((n as i8u) as i64)

@inline(never)
def call_narrow_multiples :: i64 -> i64 -> i64 = \n k ->
    let t = narrow_multiples n k
    let mut s = 0
    for x in t do
        s = s + x
    s

@inline(never)
def call_few_squares :: i64 -> i64 = \n ->
    let t = few_squares n
    let mut s = 0
    for x in t do
        s = s + x
    s

// Kept fusion functions
def pass :: i64 -> ref [i64] -> i64 = \k xs -> scaled k xs
@inline(never)
def forwarded :: i64 -> i64 = \n ->
    let t = new [i64](n, \i -> i + 1)
    let sum = pass n (ref t)
    sum

def lend :: i64 -> own [i64] -> i64 = \k xs -> scaled k xs
@inline(never)
def owned :: i64 -> i64 = \n ->
    let t = new [i64](n, \i -> i + 1)
    let sum = lend n t
    sum

def scaled_ref :: ref i64 -> ref [i64] -> i64 = \k xs ->
    let mut s = 0
    for x in xs do
        s = s + x * deref k
    s
def relay :: ref i64 -> ref [i64] -> i64 = \k xs -> scaled_ref k xs
@inline(never)
def relayed :: i64 -> i64 = \n ->
    let t = new [i64](n, \i -> i + 1)
    let sum = relay (ref n) (ref t)
    sum

test "GA90 casts and forwarding wrapper types" =
    Test.equal (ref 33586i64) (ref (idx_u8 300))
    Test.equal (ref 33586i64) (ref (idx_u8_single_cast 300))
    Test.equal (ref 33586i64) (ref (idx_u8_builder 300))
    Test.equal (ref 946i64) (ref (len_cast_loop 300))
    Test.equal (ref 946i64) (ref (len_cast_alias 300))
    Test.equal (ref 44i64) (ref (len_cast_after 300))
    Test.equal (ref 300i32) (ref (len_cast_i32_after 300))
    Test.equal (ref 44850i64) (ref (len_cast_i32_loop 300))
    Test.equal (ref 44i64) (ref (new_len_cast 300))
    Test.equal (ref 43i64) (ref (new_idx_cast 300))
    Test.equal (ref 2.5) (ref (mean_f64 5))
    Test.equal (ref 2.5) (ref (mean_via_fn 5))
    Test.equal (ref 5.0) (ref (mean_array_map ()))
    Test.equal (ref 6i64) (ref (call_narrow 257))
    Test.equal (ref 6i64) (ref (call_narrow_pipe 257))
    Test.equal (ref 42i64) (ref (call_widened 7))
    Test.equal (ref 42i64) (ref (call_by_ref 7))
    Test.equal (ref 6i64) (ref (call_narrow_multiples 4 257))
    Test.equal (ref 14i64) (ref (call_few_squares 260))
    Test.equal (ref 75i64) (ref (forwarded 5))
    Test.equal (ref 75i64) (ref (owned 5))
    Test.equal (ref 75i64) (ref (relayed 5))
"#;
    let trap_source = r#"
@inline(never)
def idx_i8_trap :: i64 -> i64 = \n ->
    let t = new [i64](n, \i -> i)
    let mut s = 0
    for i in 0 ..< t.length do
        s = s + t[(i as i8) as i64]
    s

@inline(never)
def init_cast_trap :: i64 -> i64 = \n ->
    let r = new [i64](n, \i -> i)
    let v = ref r
    let t = new [i64](r.length, \i -> v[(i as i8) as i64])
    let mut s = 0
    for x in t do
        if x == 4 then break
        s = s + x
    s

test "GA90 cast traps preserved" =
    let a = Domain.run (\() -> idx_i8_trap 300)
    match a with
    | Result.Error _ -> ()
    | Result.Ok v -> Test.equal (ref (-1i64)) (ref v)
    let b = Domain.run (\() -> init_cast_trap 200)
    match b with
    | Result.Error _ -> ()
    | Result.Ok v -> Test.equal (ref (-1i64)) (ref v)
"#;
    let ir = emit_test_ir(source, false, llvm::Allocator::Counting, false);
    for name in ["mean_f64", "forwarded", "owned", "relayed"] {
        let body = fn_body(&ir, name);
        assert!(
            !body.contains("@tz.alloc("),
            "{name} must stay fused without @tz.alloc(:\n{body}"
        );
    }
    run_all_modes(source);
    run_native_modes(trap_source);
}

#[test]
fn ga92_fusion_reference_elements_and_loan_carrying_new() {
    let source = r#"
record Item { id: i64, price: i64 }
record User { name: string }
record Point { x: i64, y: i64 }
record View {r} { cell: ref {r} i64, index: i64 }

@inline(never)
def picked_for :: i64 -> i64 = \n ->
    let items = new [Item](n, \i -> Item { id: i, price: (i + 1) * 10 })
    let r = ref items
    let picked = new [ref Item](n, \i -> ref r[n - 1 - i])
    let mut total = 0
    for it in picked do
        total = total + it.price
    total

@inline(never)
def ref_i64_array :: i64 -> i64 = \n ->
    let xs = new [i64](n, \i -> i + 1)
    let r = ref xs
    let refs = new [ref i64](n, \i -> ref r[i])
    let mut s = 0
    for p in refs do
        s = s + deref p
    s

@inline(never)
def ref_i64_list :: i64 -> i64 = \n ->
    let xs = new [i64](n, \i -> i + 1)
    let r = ref xs
    let refs = new [| ref i64 |](n, \i -> ref r[i])
    let mut s = 0
    for p in refs do
        s = s + deref p
    s

@inline(never)
def ref_string_array :: i64 -> i64 = \n ->
    let ss = new [string](n, \_ -> "12345678901234567890")
    let r = ref ss
    let refs = new [ref string](n, \i -> ref r[i])
    let mut s = 0
    for w in refs do
        s = s + w.length
    s

@inline(never)
def ref_vec_array :: i64 -> i64 = \n ->
    let vs = new [Vec<i64>](n, \_ -> Vec.of_array [1, 2])
    let r = ref vs
    let refs = new [ref Vec<i64>](n, \i -> ref r[i])
    let mut s = 0
    for v in refs do
        s = s + v.length
    s

@inline(never)
def push_mut_refs :: i64 -> i64 = \n ->
    let items = new [Item](n, \i -> Item { id: i, price: (i + 1) * 10 })
    let r = ref items
    let mut b = Vec.empty()
    for i in 0 ..< n do
        if i % 2 == 0 then
            Vec.push_mut (ref r[i]) (ref mut b)
    let picked = Vec.to_array b
    let mut total = 0
    for it in picked do
        total = total + it.price
    total

@inline(never)
def map_ref_names :: i64 -> i64 = \n ->
    let users = new [User](n, \_ -> User { name: "abcdef" })
    let names = Array.map (\u -> ref u.name) (ref users)
    let mut total = 0
    for name in names do
        total = total + name.length
    total

@inline(never)
def map_same_refs :: i64 -> i64 = \n ->
    let xs = new [i64](n, \i -> i + 1)
    let same = \v -> v
    let refs = Array.map same (ref xs)
    let mut total = 0
    for p in refs do
        total = total + deref p
    total

@inline(never)
def filter_refs :: i64 -> i64 = \n ->
    let xs = new [i64](n, \i -> i + 1)
    let r = ref xs
    let refs = new [ref i64](n, \i -> ref r[i])
    let big = Array.filter (\p -> deref p > 3) (ref refs)
    let mut total = 0
    for p in big do
        total = total + deref p
    total

@inline(never)
def fold_picked :: i64 -> i64 = \n ->
    let items = new [Item](n, \i -> Item { id: i, price: (i + 1) * 10 })
    let r = ref items
    let picked = new [ref Item](n, \i -> ref r[n - 1 - i])
    picked |> Array.fold (\sum it -> sum + it.price) 0

@inline(never)
def collect_refs_direct :: i64 -> i64 = \n ->
    let t = new [i64](n, \i -> (i + 1) * 10)
    let r = ref t
    let refs = new [ref i64](t.length, \i -> ref r[i])
    deref refs[0] * 1000 + deref refs[n - 1]

def cells :: ref [i64] -> [ref i64] = \xs -> new [ref i64](xs.length, \i -> ref xs[i])
@inline(never)
def collect_refs_fn :: i64 -> i64 = \n ->
    let t = new [i64](n, \i -> (i + 1) * 10)
    let refs = cells (ref t)
    deref refs[0] * 1000 + deref refs[n - 1]

@inline(never)
def collect_field_refs :: i64 -> i64 = \n ->
    let points = new [Point](n, \i -> Point { x: (i + 1) * 10, y: i })
    let p = ref points
    let refs = new [ref i64](points.length, \i -> ref p[i].x)
    deref refs[0] * 1000 + deref refs[n - 1]

def x_of :: ref Point -> ref i64 = \point -> ref point.x
@inline(never)
def collect_x_of :: i64 -> i64 = \n ->
    let points = new [Point](n, \i -> Point { x: (i + 1) * 10, y: i })
    let p = ref points
    let refs = new [ref i64](points.length, \i -> x_of (ref p[i]))
    deref refs[0] * 1000 + deref refs[n - 1]

def reader :: ref i64 -> (unit -> i64) = \p -> (\() -> deref p)
@inline(never)
def collect_closures :: i64 -> i64 = \n ->
    let t = new [i64](n, \i -> (i + 1) * 10)
    let r = ref t
    let fns = new [unit -> i64](t.length, \i -> reader (ref r[i]))
    fns[0] () * 1000 + fns[n - 1] ()

@inline(never)
def collect_containers :: i64 -> i64 = \n ->
    let t = new [i64](n, \i -> (i + 1) * 10)
    let r = ref t
    let pairs = new [(i64 * ref i64)](t.length, \i -> (i, ref r[i]))
    let views = new [View](t.length, \i -> View { cell: ref r[i], index: i })
    let opts = new [Maybe<ref i64>](t.length, \i -> Maybe.Some (ref r[i]))
    let arrs = new [[ref i64]](t.length, \i -> [ref r[i]])
    let (_, p0) = pairs[0]
    let (_, p1) = pairs[n - 1]
    let o0 = match opts[0] with | Maybe.Some p -> deref p | Maybe.None -> 0
    let o1 = match opts[n - 1] with | Maybe.Some p -> deref p | Maybe.None -> 0
    let a = deref p0 * 1000 + deref p1
    let b = deref views[0].cell * 1000 + deref views[n - 1].cell
    let c = o0 * 1000 + o1
    let d = deref arrs[0][0] * 1000 + deref arrs[n - 1][0]
    if a == b && b == c && c == d then a else -1

@inline(never)
def collect_mapped_field_refs :: i64 -> i64 = \n ->
    let xs = new [i64](n, \i -> i + 1)
    let points = Array.map (\v -> Point { x: v * v, y: v }) (ref xs)
    let p = ref points
    let refs = new [ref i64](points.length, \i -> ref p[i].x)
    deref refs[0] * 1000 + deref refs[n - 1]

// Kept fusion functions
@inline(never)
def last_first :: i64 -> i64 = \n ->
    let items = new [Item](n, \i -> Item { id: i, price: (i + 1) * 10 })
    let r = ref items
    let picked = new [ref Item](n, \i -> ref r[n - 1 - i])
    let mut total = 0
    for it in picked do
        total = total + it.price
    total

@inline(never)
def chain :: i64 -> i64 = \n ->
    let t = new [i64](n, \i -> (i + 1) * 10)
    let r = ref t
    let refs = new [ref i64](t.length, \i -> ref r[i])
    let mut s = 0
    for p in refs do
        s = s + deref p
    s

@inline(never)
def reads :: i64 -> i64 = \n ->
    let t = new [i64](n, \i -> (i + 1) * 10)
    let r = ref t
    let u = new [i64](t.length, \i -> deref (ref r[i]) + 1)
    u[0] * 1000 + u[n - 1]

@inline(never)
def pairs :: i64 -> i64 = \n ->
    let t = new [i64](n, \i -> (i + 1) * 10)
    let r = ref t
    let u = new [(i64 * i64)](t.length, \i -> (i, r[i]))
    let (a, b) = u[n - 1]
    a * 1000 + b

test "GA92 reference elements and loan-carrying NewArray" =
    Test.equal (ref 150i64) (ref (picked_for 5))
    Test.equal (ref 15i64) (ref (ref_i64_array 5))
    Test.equal (ref 15i64) (ref (ref_i64_list 5))
    Test.equal (ref 100i64) (ref (ref_string_array 5))
    Test.equal (ref 10i64) (ref (ref_vec_array 5))
    Test.equal (ref 90i64) (ref (push_mut_refs 5))
    Test.equal (ref 30i64) (ref (map_ref_names 5))
    Test.equal (ref 15i64) (ref (map_same_refs 5))
    Test.equal (ref 9i64) (ref (filter_refs 5))
    Test.equal (ref 150i64) (ref (fold_picked 5))
    Test.equal (ref 10050i64) (ref (collect_refs_direct 5))
    Test.equal (ref 10050i64) (ref (collect_refs_fn 5))
    Test.equal (ref 10050i64) (ref (collect_field_refs 5))
    Test.equal (ref 10050i64) (ref (collect_x_of 5))
    Test.equal (ref 10050i64) (ref (collect_closures 5))
    Test.equal (ref 10050i64) (ref (collect_containers 5))
    Test.equal (ref 1025i64) (ref (collect_mapped_field_refs 5))
    Test.equal (ref 150i64) (ref (last_first 5))
    Test.equal (ref 150i64) (ref (chain 5))
    Test.equal (ref 11051i64) (ref (reads 5))
    Test.equal (ref 4050i64) (ref (pairs 5))
"#;
    let isolated_builder = r#"
@inline(never)
def builder_collect_refs :: i64 -> i64 = \n ->
    let mut b = Vec.empty()
    for i in 0 ..< n do
        Vec.push_mut ((i + 1) * 10) (ref mut b)
    let t = Vec.to_array b
    let r = ref t
    let refs = new [ref i64](t.length, \i -> ref r[i])
    deref refs[0] * 1000 + deref refs[n - 1]

test "GA92 isolated builder collecting refs" =
    Test.equal (ref 10050i64) (ref (builder_collect_refs 5))
"#;
    let ir = emit_test_ir(source, false, llvm::Allocator::Counting, false);
    assert_eq!(
        fn_body(&ir, "last_first").matches("@tz.alloc(").count(),
        1,
        "last_first should allocate only items:\n{}",
        fn_body(&ir, "last_first")
    );
    for name in ["chain", "reads", "pairs"] {
        let body = fn_body(&ir, name);
        assert_eq!(
            body.matches("@tz.alloc(").count(),
            0,
            "{name} must stay fused without @tz.alloc(:\n{body}"
        );
    }
    run_all_modes(source);
    run_all_modes(isolated_builder);
}

#[test]
fn gb86_fusion_preserves_drop_timing() {
    let source = r#"
record Config { scale: i64, cache: Arc<[i64]> }

@inline(never)
def nested :: i64 -> i64 = \n ->
    let rc = Rc.new 100i64
    let t = new [i64](n, \i -> i)
    let r = {
        let mut s = 0;
        for v in t do s = s + v;
        let mine = Rc.share (ref rc);
        s + deref (Rc.get (ref mine))
    }
    r * 10 + Rc.strong_count (ref rc)

@inline(never)
def captured :: i64 -> i64 = \n ->
    let cache = Arc.new [1i64, 2, 3]
    let config = Config { scale: 3, cache: Arc.share (ref cache) }
    let t = new [i64](n, \i -> i * config.scale)
    let mut s = 0
    for v in t do
        s = s + v
    s * 10 + Arc.strong_count (ref cache)

@inline(never)
def rebuilt :: i64 -> i64 = \n ->
    let cache = Arc.new [1i64, 2, 3]
    let config = Config { scale: 3, cache: Arc.share (ref cache) }
    let t = new [i64](n, \i -> i + 1)
    let u = new [i64](t.length, \i -> t[i] * config.scale)
    u[3] * 10 + Arc.strong_count (ref cache)

def evens :: own Config -> i64 -> [i64] = \config n ->
    let mut b = Vec.empty()
    for i in 0 ..< n do
        if i % 2 == 0 then Vec.push_mut (i * config.scale) (ref mut b)
    Vec.to_array b

@inline(never)
def taken :: i64 -> i64 = \n ->
    let cache = Arc.new [1i64, 2, 3]
    let config = Config { scale: 3, cache: Arc.share (ref cache) }
    let t = evens config n
    let mut s = 0
    for v in t do
        s = s + v
    s * 10 + Arc.strong_count (ref cache)

def scaled :: own Config -> ref [i64] -> i64 = \config values ->
    let mut s = 0
    for v in values do
        s = s + v
    s * config.scale

@inline(never)
def lent :: i64 -> i64 = \n ->
    let cache = Arc.new [1i64, 2, 3]
    let config = Config { scale: 3, cache: Arc.share (ref cache) }
    let t = new [i64](n, \i -> i)
    let s = scaled config (ref t)
    s * 10 + Arc.strong_count (ref cache)

def tripled :: i64 -> own Config -> [i64] = \n config ->
    let scale = config.scale
    new [i64](n, \i -> i * scale)

def sum :: ref [i64] -> i64 = \values ->
    let mut s = 0
    for v in values do
        s = s + v
    s

@inline(never)
def piped :: i64 -> i64 = \n ->
    let cache = Arc.new [1i64, 2, 3]
    let config = Config { scale: 3, cache: Arc.share (ref cache) }
    let s = config |> tripled n |> sum
    s * 10 + Arc.strong_count (ref cache)

@inline(never)
def mapped :: i64 -> i64 = \n ->
    let cache = Arc.new [1i64, 2, 3]
    let config = Config { scale: 3, cache: Arc.share (ref cache) }
    let xs = [1i64, 2, n]
    let t = Array.map (\x -> x * config.scale) (ref xs)
    let mut s = 0
    for v in t do
        s = s + v
    s * 10 + Arc.strong_count (ref cache)

def added :: ref Rc<i64> -> ref [i64] -> i64 = \rc values ->
    let mut s = 0
    for v in values do
        s = s + v
    let mine = Rc.share rc
    s + deref (Rc.get (ref mine))

@inline(never)
def unwrapped :: i64 -> i64 = \n ->
    let rc = Rc.new 100i64
    let t = new [i64](n, \i -> i)
    let r = added (ref rc) (ref t)
    match Rc.try_unwrap rc with
    | Ok v -> r * 10 + v
    | Error _ -> -1

@inline(never)
def outer :: i64 -> i64 = \n ->
    let rc = Rc.new 100i64
    let mut b = Vec.empty()
    for x in 0 ..< n do
        Vec.push_mut x (ref mut b)
    let names = new [i64](n, \i -> i + 7)
    let t = Vec.to_array b
    let r = added (ref rc) (ref t)
    let other = new [i64](n, \i -> i + 1000)
    r + names[2] + other[1] * 10000

// Kept fusion functions. The write to an element that is not read keeps `work` an array: a
// comprehension that is only read by position is a view without storage (PS04).
def doubled_small :: i64 -> [i64] = \n ->
    let mut work = new [i64](n + 1, \i -> i + n)
    work[n] = 0
    new [i64](n, \i -> work[i] * 2)

@inline(never)
def made :: i64 -> i64 = \n ->
    let t = doubled_small n
    let mut s = 0
    for v in t do
        s = s + v
    s + 1

def last_added :: ref [i64] -> i64 = \values ->
    let mut s = 0
    for v in values do
        s = s + v
    let mut work = new [i64](values.length, \i -> i + s)
    work[0] = 0
    s + work[1]

@inline(never)
def read :: i64 -> i64 = \n ->
    let t = new [i64](n, \i -> i)
    let r = last_added (ref t)
    r + 1

def total_of :: (i64 -> i64) -> ref [i64] -> i64 = \f values ->
    let mapped_xs = Array.map f values
    let mut s = 0
    for v in mapped_xs do
        s = s + v
    s

@inline(never)
def lambda :: i64 -> i64 = \n ->
    let xs = new [i64](n, \i -> i)
    let k = n + 1
    total_of (\x -> x * k) (ref xs)

test "GB86 observable drops and kept fusions" =
    Test.equal (ref 1101i64) (ref (nested 5))
    Test.equal (ref 181i64) (ref (captured 4))
    Test.equal (ref 121i64) (ref (rebuilt 4))
    Test.equal (ref 181i64) (ref (taken 5))
    Test.equal (ref 301i64) (ref (lent 5))
    Test.equal (ref 301i64) (ref (piped 5))
    Test.equal (ref 211i64) (ref (mapped 4))
    Test.equal (ref 1200i64) (ref (unwrapped 5))
    Test.equal (ref 10010119i64) (ref (outer 5))
    Test.equal (ref 71i64) (ref (made 5))
    Test.equal (ref 22i64) (ref (read 5))
    Test.equal (ref 60i64) (ref (lambda 5))
"#;
    // `filled` is not expanded, so each large array stays an allocation whose drop the limited
    // heap observes (a comprehension that is only read by position is a view without storage,
    // PS04).
    let memory_source = r#"
@inline(never)
def filled :: i64 -> i64 -> [i64] = \count base -> new [i64](count, \i -> i + base)

def total_work :: ref [i64] -> i64 = \values ->
    let mut s = 0
    for v in values do
        s = s + v
    let work = filled 1200000 s
    s + work[5]

@inline(never)
def reads :: i64 -> i64 = \n ->
    let t = new [i64](n, \i -> i)
    let r = total_work (ref t)
    let other = filled 1200000 r
    r + other[7]

def doubled_work :: i64 -> [i64] = \n ->
    let work = filled 1200000 n
    new [i64](n, \i -> work[i] * 2)

@inline(never)
def makes :: i64 -> i64 = \n ->
    let t = doubled_work n
    let mut s = 0
    for v in t do
        s = s + v
    let other = filled 1200000 s
    s + other[7]

def lows :: i64 -> [i8] = \n ->
    let work = new [i64](n, \i -> i % 100)
    new [i8](n, \i -> work[i] as i8)

@inline(never)
def copied :: i64 -> i64 = \n ->
    let t = lows n
    let u = new [i64](t.length, \i -> (t[i] as i64) * 2)
    u[7]

test "GB86 wasm limited heap releases memory-only drops before alloc" =
    Test.equal (ref 57i64) (ref (reads 5))
    Test.equal (ref 147i64) (ref (makes 5))
    Test.equal (ref 14i64) (ref (copied 1200000))
"#;
    let ir = emit_test_ir(source, false, llvm::Allocator::Counting, false);
    for name in ["made", "read", "lambda"] {
        let body = fn_body(&ir, name);
        let alloc_lines = body.lines().filter(|l| l.contains("@tz.alloc(")).count();
        assert_eq!(
            alloc_lines, 1,
            "{name} must keep fusion with exactly 1 @tz.alloc( line:\n{body}"
        );
    }
    run_all_modes(source);
    run_all_modes(memory_source);
}

#[test]
fn gc26_fusion_borrowed_length_and_capture_order() {
    let source = r#"
def next_ref :: ref i64 -> i64 = \n -> deref n + 1

@inline(never)
def fmt_sum_and_len :: i64 -> string = \n ->
    let t = new [i64](n, \i -> i)
    let mut s = 0
    for y in t do
        s = s + y
    $"{s} {t.length}"

@inline(never)
def ref_len :: i64 -> i64 = \n ->
    let t = new [i64](n, \i -> i)
    let mut s = 0
    for y in t do
        s = s + y
    s + next_ref (ref t.length)

@inline(never)
def auto_ref :: i64 -> i64 = \n ->
    let t = new [i64](n, \i -> i)
    let mut s = 0
    for y in t do
        s = s + y
    s + next_ref t.length

@inline(never)
def literal_ref :: i64 -> i64 = \first ->
    let t = new [i64](5, \i -> i)
    let mut s = first
    for y in t do
        s = s + y
    s + next_ref (ref t.length)

@inline(never)
def between_ref :: i64 -> i64 = \n ->
    let t = new [i64](n, \i -> i)
    let k = next_ref (ref t.length)
    let mut s = 0
    for y in t do
        s = s + y
    s + k

@inline(never)
def position_ref :: i64 -> i64 = \n ->
    let sizes = [4, 5, 6]
    let t = new [i64](n, \i -> i)
    let mut s = 0
    for y in t do
        s = s + y
    let at = match Array.index_of (ref t.length) (ref sizes) with
        | Some k -> k
        | None -> -1
    s * 10 + at

@inline(never)
def map_fmt_sum_and_len :: unit -> string = \() ->
    let xs = [1i64, 2, 3, 4]
    let ys = Array.map (\x -> x * 3) (ref xs)
    let s = Array.sum (ref ys)
    $"{s} {ys.length}"

def read_len :: ref [i64] -> ref mut i64 -> i64 = \data pos ->
    let n = data[deref pos]
    deref pos = deref pos + 1
    n

@inline(never)
def prefixed :: ref [i64] -> i64 = \data ->
    let mut pos = 0
    let t = new [i64](read_len data (ref mut pos), \i -> data[pos + i])
    let mut s = 0
    for y in t do
        s = s + y
    s

@inline(never)
def captured_after_count :: i64 -> i64 = \n ->
    let mut k = 1
    let t = new [i64]({ k = k + 1; n }, \i -> i + k)
    let mut s = 0
    for y in t do
        s = s + y
    s

test "GC26 borrowed t.length and count-before-capture evaluation order" =
    Test.equal (ref "10 5") (ref (fmt_sum_and_len 5))
    Test.equal (ref 16i64) (ref (ref_len 5))
    Test.equal (ref 16i64) (ref (auto_ref 5))
    Test.equal (ref 16i64) (ref (literal_ref 0))
    Test.equal (ref 16i64) (ref (between_ref 5))
    Test.equal (ref 101i64) (ref (position_ref 5))
    Test.equal (ref "30 4") (ref (map_fmt_sum_and_len ()))
    Test.equal (ref 60i64) (ref (prefixed (ref [3i64, 10, 20, 30])))
    Test.equal (ref 9i64) (ref (captured_after_count 3))
"#;
    let ir = emit_test_ir(source, false, llvm::Allocator::Counting, false);
    for name in [
        "fmt_sum_and_len",
        "ref_len",
        "auto_ref",
        "literal_ref",
        "between_ref",
        "position_ref",
        "map_fmt_sum_and_len",
        "prefixed",
        "captured_after_count",
    ] {
        let body = fn_body(&ir, name);
        assert!(
            !body.contains("@tz.alloc("),
            "{name} must stay fused without @tz.alloc(:\n{body}"
        );
    }
    run_all_modes(source);
}

#[test]
fn gb85_top_level_ref_fuses_and_nested_ref_does_not() {
    let source = r#"
record Row { id: i64, items: [i64] }
def load :: i64 -> Row = \n -> Row { id: n, items: Array.init 40 (\i -> n + i) }
def items_of :: ref Row -> ref [i64] = \row -> ref row.items
def make_items :: i64 -> [i64] = \n -> Array.init 40 (\i -> n + i)

@inline(never)
def fuse_top_level_ref :: i64 -> i64 = \n ->
    Array.map (\x -> x + 1) (ref (make_items n)) |> Array.fold (\sum x -> sum + x) 0

@inline(never)
def no_fuse_nested_ref :: i64 -> i64 = \n ->
    Array.map (\x -> x + 1) (items_of (ref (load n))) |> Array.fold (\sum x -> sum + x) 0

test "GB85 top-level ref fuses and nested ref preserves temporary lifetime" =
    Test.equal (ref 1020i64) (ref (fuse_top_level_ref 5))
    Test.equal (ref 1020i64) (ref (no_fuse_nested_ref 5))
"#;
    let ir = emit_test_ir(source, false, llvm::Allocator::Counting, false);
    let top_body = fn_body(&ir, "fuse_top_level_ref");
    assert!(
        !top_body.contains("@tz.alloc("),
        "fuse_top_level_ref must stay fused without @tz.alloc(:\n{top_body}"
    );
    let nested_body = fn_body(&ir, "no_fuse_nested_ref");
    assert!(
        nested_body.contains("@tz.fn.Array.map") || nested_body.contains("@tz.fn.Main.items_of"),
        "no_fuse_nested_ref must not fuse across nested ref temporary:\n{nested_body}"
    );
    run_all_modes(source);
}

#[test]
fn ga73_exits_and_early_exit_writes_preserve_semantics_and_keep_safe_fusion() {
    let value_source = r#"
@inline(never)
def between_return_vs_prod_return :: i64 -> i64
fn between_return_vs_prod_return n =
    let t = {
        let mut b = Vec.empty();
        for i in 0 ..< n do {
            if i == 2 then return -1;
            Vec.push_mut i (ref mut b)
        };
        Vec.to_array b
    }
    if n > 3 then return -2
    let mut total = 0
    for x in t do total = total + x
    total

@inline(never)
def prod_return_vs_consumer_return :: i64 -> i64
fn prod_return_vs_consumer_return n =
    let t = {
        let mut b = Vec.empty();
        for i in 0 ..< n do {
            if i == 2 then return -1;
            Vec.push_mut i (ref mut b)
        };
        Vec.to_array b
    }
    for x in t do {
        if x == 0 then return 7
    }
    0

@inline(never)
def prod_return_vs_consumer_break :: i64 -> i64
fn prod_return_vs_consumer_break n =
    let t = {
        let mut b = Vec.empty();
        for i in 0 ..< n do {
            if i == 2 then return -1;
            Vec.push_mut i (ref mut b)
        };
        Vec.to_array b
    }
    let mut found = 100
    for x in t do {
        if x == 0 then {
            found = x;
            break
        }
    }
    found

@inline(never)
def break_skips_last :: i64 -> i64
fn break_skips_last n =
    let mut last = -1
    let t = {
        let mut b = Vec.empty();
        for i in 0 ..< n do {
            last = i;
            Vec.push_mut i (ref mut b)
        };
        Vec.to_array b
    }
    let mut found = -1
    for x in t do {
        if x == 2 then {
            found = x;
            break
        }
    }
    found * 100 + last

@inline(never)
def break_skips_last_flat :: i64 -> i64
fn break_skips_last_flat n =
    let mut last = -1
    let mut b = Vec.empty()
    for i in 0 ..< n do {
        last = i;
        Vec.push_mut i (ref mut b)
    }
    let t = Vec.to_array b
    let mut found = -1
    for x in t do {
        if x == 2 then {
            found = x;
            break
        }
    }
    found * 100 + last

@inline(never)
def count_rejected_then_find :: ref [i64] -> i64
fn count_rejected_then_find xs =
    let mut skipped = 0
    let evens = {
        let mut b = Vec.empty();
        for x in xs do {
            if x % 2 == 0 then Vec.push_mut x (ref mut b) else skipped = skipped + 1
        };
        Vec.to_array b
    }
    let mut first_big = -1
    for e in evens do {
        if e > 10 then {
            first_big = e;
            break
        }
    }
    first_big * 1000 + skipped

@inline(never)
def kept :: i64 -> i64 = \n ->
    let mut b = Vec.empty()
    let mut count = 0
    for x in 0 ..< n do
        if x % 2 == 0 then
            count = count + 1
            Vec.push_mut x (ref mut b)
    let t = Vec.to_array b
    let mut first = -1
    for y in t do
        if y > 3 then
            first = y
            break
    first * 100 + count

@inline(never)
def rounds :: i64 -> i64 = \n ->
    let mut total = 7
    for _round in 0 ..< 3 do
        let mut b = Vec.empty()
        for x in 0 ..< n do
            Vec.push_mut x (ref mut b)
        if n > 3 then break
        let t = Vec.to_array b
        if n > 2 then return -1
        let mut s = 0
        for y in t do
            s = s + y
        total = total + s
    total

@inline(never)
def k_bound_continue :: i64 -> i64 = \n ->
    let mut b = Vec.empty()
    let mut pos = 0
    for x in 0 ..< n do
        Vec.push_mut (x + pos * 10) (ref mut b)
        pos = pos + 1
    let t = Vec.to_array b
    let mut s = 0
    for y in t do
        for _j in 0 ..< { if y % 2 == 1 then continue; 1 } do
            s = s + y
    s

@inline(never)
def k_bound_break_panic :: i64 -> i64 = \n ->
    let mut b = Vec.empty()
    Vec.push_mut 7 (ref mut b)
    for x in 0 ..< n do
        Vec.push_mut x (ref mut b)
    let t = Vec.to_array b
    let mut s = 0
    for y in t do
        for _j in 0 ..< { if y == 3 then break; 1 } do
            s = s + y
    s

test "GA73 producer/consumer exits and early-exit writes" =
    Test.equal (ref (-1i64)) (ref (between_return_vs_prod_return 5))
    Test.equal (ref (-1i64)) (ref (prod_return_vs_consumer_return 5))
    Test.equal (ref (-1i64)) (ref (prod_return_vs_consumer_break 5))
    Test.equal (ref 204i64) (ref (break_skips_last 5))
    Test.equal (ref 204i64) (ref (break_skips_last_flat 5))
    Test.equal (ref 12004i64) (ref (count_rejected_then_find (ref [1, 12, 3, 5, 7, 20])))
    Test.equal (ref 405i64) (ref (kept 9))
    Test.equal (ref 7i64) (ref (rounds 4))
    Test.equal (ref 66i64) (ref (k_bound_continue 5))
    Test.equal (ref 10i64) (ref (k_bound_break_panic 5))
"#;
    let ir_native = emit_test_ir(value_source, false, llvm::Allocator::Counting, false);
    let ir_wasm_host = emit_test_ir(value_source, true, llvm::Allocator::Host, false);
    for name in [
        "between_return_vs_prod_return",
        "prod_return_vs_consumer_return",
        "prod_return_vs_consumer_break",
        "break_skips_last",
        "break_skips_last_flat",
        "kept",
        "rounds",
    ] {
        assert!(
            fn_body(&ir_native, name).contains("Vec.to_array"),
            "native {name} must reject fusion"
        );
        assert!(
            fn_body(&ir_wasm_host, name).contains("Vec.to_array"),
            "wasm host {name} must reject fusion"
        );
    }
    run_all_modes(value_source);

    let trap_source = r#"
@inline(never)
def between_return_over_trap :: i64 -> i64 -> i64
fn between_return_over_trap n d =
    let t = new [i64](n, \_i -> 100 / d)
    if d == 0 then return -1
    let mut total = 0
    for x in t do total = total + x
    total

@inline(never)
def between_continue_over_trap :: i64 -> i64 -> i64
fn between_continue_over_trap n d =
    let mut acc = 0
    for _round in 0 ..< 2 do {
        let t = new [i64](n, \_i -> 100 / d);
        if d == 0 then continue;
        let mut total = 0;
        for x in t do total = total + x;
        acc = acc + total
    }
    acc

@inline(never)
def between_break_over_trap :: i64 -> i64 -> i64
fn between_break_over_trap n d =
    let mut acc = 0
    for _round in 0 ..< 2 do {
        let t = new [i64](n, \_i -> 100 / d);
        if d == 0 then break;
        let mut total = 0;
        for x in t do total = total + x;
        acc = acc + total
    }
    acc

@inline(never)
def between_range_bound_return :: i64 -> i64 -> i64
fn between_range_bound_return n d =
    let t = new [i64](n, \_i -> 100 / d)
    let mut steps = 0
    for _j in 0 ..< (if d == 0 then return -1 else 2) do steps = steps + 1
    let mut total = 0
    for x in t do total = total + x
    total + steps

@inline(never)
def neg_len_between_return :: i64 -> i64 = \n ->
    let t = new [i64](n, \i -> i)
    if n < 0 then return 0
    let mut s = 0
    for x in t do s = s + x
    s

@inline(never)
def k_bound_return_trap :: unit -> i64 = \() ->
    let t = new [i64](5, \i -> 100 / (4 - i))
    let mut s = 0
    for y in t do
        for _j in 0 ..< (if s > 3 then return s else 1) do
            s = s + y
    s

@inline(never)
def k_bound_break_finish_trap :: unit -> i64 = \() ->
    let t = new [i64](5, \i -> 100 / (4 - i))
    let mut s = 0
    for y in t do
        for _j in 0 ..< { if y > 30 then break; 1 } do
            s = s + y
    s

@inline(never)
def k_bound_break_start_trap :: unit -> i64 = \() ->
    let t = new [i64](5, \i -> 100 / (4 - i))
    let mut s = 0
    for y in t do
        for _j in { if y > 30 then break; 0 } ..< 1 do
            s = s + y
    s

test "GA73 trap preservation across intervening and range-bound exits" =
    Test.equal (ref 60i64) (ref (between_return_over_trap 3 5))
    Test.equal (ref 62i64) (ref (between_range_bound_return 3 5))
    match Domain.run (\() -> between_return_over_trap 3 0) with | Result.Error _ -> () | Result.Ok _ -> assert false
    match Domain.run (\() -> between_continue_over_trap 3 0) with | Result.Error _ -> () | Result.Ok _ -> assert false
    match Domain.run (\() -> between_break_over_trap 3 0) with | Result.Error _ -> () | Result.Ok _ -> assert false
    match Domain.run (\() -> between_range_bound_return 3 0) with | Result.Error _ -> () | Result.Ok _ -> assert false
    match Domain.run (\() -> neg_len_between_return (-1)) with | Result.Error _ -> () | Result.Ok _ -> assert false
    match Domain.run (\() -> k_bound_return_trap ()) with | Result.Error _ -> () | Result.Ok _ -> assert false
    match Domain.run (\() -> k_bound_break_finish_trap ()) with | Result.Error _ -> () | Result.Ok _ -> assert false
    match Domain.run (\() -> k_bound_break_start_trap ()) with | Result.Error _ -> () | Result.Ok _ -> assert false
"#;
    run_native_modes(trap_source);

    let ir_source = r#"
@inline(never)
def between_return_over_trap :: i64 -> i64 -> i64
fn between_return_over_trap n d =
    let t = new [i64](n, \_i -> 100 / d)
    if d == 0 then return -1
    let mut total = 0
    for x in t do total = total + x
    total

@inline(never)
def guard_after_map :: ref [i64] -> i64
fn guard_after_map xs =
    let t = Array.map (\x -> 100 / x) xs
    if xs.length == 3 then return -1
    Array.sum t

@inline(never)
def pipe_init_return :: ref [i64] -> i64
fn pipe_init_return xs =
    Array.map (\x -> 100 / x) xs |> Array.fold (\acc x -> acc + x) (if xs.length == 3 then return -1 else 0)

@inline(never)
def between_range_bound_return :: i64 -> i64 -> i64
fn between_range_bound_return n d =
    let t = new [i64](n, \_i -> 100 / d)
    let mut steps = 0
    for _j in 0 ..< (if d == 0 then return -1 else 2) do steps = steps + 1
    let mut total = 0
    for x in t do total = total + x
    total + steps

@inline(never)
def between_bias_no_exit :: i64 -> i64 -> i64
fn between_bias_no_exit n d =
    let t = new [i64](n, \_i -> 100 / d)
    let bias = if d == 0 then -1 else 0
    let mut total = 0
    for x in t do total = total + x
    total + bias

@inline(never)
def break_no_assign :: i64 -> i64 = \n ->
    let last = n - 1
    let mut b = Vec.empty()
    for i in 0 ..< n do Vec.push_mut i (ref mut b)
    let t = Vec.to_array b
    let mut found = -1
    for x in t do
        if x == 2 then
            found = x
            break
    found * 100 + last

@inline(never)
def no_break_with_assign :: i64 -> i64 = \n ->
    let mut last = -1
    let mut b = Vec.empty()
    for i in 0 ..< n do
        last = i
        Vec.push_mut i (ref mut b)
    let t = Vec.to_array b
    let mut found = -1
    for x in t do
        if x == 2 then found = x
    found * 100 + last

@inline(never)
def prod_return_no_exit :: i64 -> i64 = \n ->
    let mut b = Vec.empty()
    for i in 0 ..< n do
        if i == 2 then return -1
        Vec.push_mut i (ref mut b)
    let t = Vec.to_array b
    let mut found = 100
    for x in t do
        if x == 0 then found = x
    found

@inline(never)
def break_unread_pos :: i64 -> i64 = \n ->
    let t = {
        let mut b = Vec.empty();
        let mut pos = 0;
        for x in 0 ..< n do {
            pos = pos + 1;
            Vec.push_mut (x + pos) (ref mut b)
        };
        Vec.to_array b
    }
    let mut found = -1
    for y in t do
        if y > 4 then
            found = y
            break
    found

@inline(never)
def prod_break_k_return :: i64 -> i64 -> i64 = \n target ->
    let mut b = Vec.empty()
    for x in 0 ..< n do
        if x == 30 then break
        Vec.push_mut (x * 2) (ref mut b)
    let t = Vec.to_array b
    for y in t do
        if y == target then return 1
    0

@inline(never)
def k_bound_return_pure_p :: i64 -> i64 = \n ->
    let t = new [i64](n, \i -> i * 3)
    let mut s = 0
    for y in t do
        for _j in 0 ..< (if s > 3 then return s else 1) do
            s = s + y
    s

test "GA73 ir roots" =
    Test.equal (ref 60i64) (ref (between_return_over_trap 3 5))
    Test.equal (ref 150i64) (ref (guard_after_map (ref [1, 2])))
    Test.equal (ref 150i64) (ref (pipe_init_return (ref [1, 2])))
    Test.equal (ref 62i64) (ref (between_range_bound_return 3 5))
    Test.equal (ref 60i64) (ref (between_bias_no_exit 3 5))
    Test.equal (ref 204i64) (ref (break_no_assign 5))
    Test.equal (ref 204i64) (ref (no_break_with_assign 5))
    Test.equal (ref (-1i64)) (ref (prod_return_no_exit 5))
    Test.equal (ref 6i64) (ref (break_unread_pos 5))
    Test.equal (ref 1i64) (ref (prod_break_k_return 5 4))
    Test.equal (ref 6i64) (ref (k_bound_return_pure_p 5))
"#;
    let ir = emit_test_ir(ir_source, false, llvm::Allocator::Counting, false);
    for rejected in [
        "between_return_over_trap",
        "guard_after_map",
        "pipe_init_return",
        "between_range_bound_return",
    ] {
        let body = fn_body(&ir, rejected);
        assert!(
            body.contains("@tz.alloc("),
            "{rejected} must stay unfused with @tz.alloc(:\n{body}"
        );
    }
    for kept in [
        "between_bias_no_exit",
        "break_no_assign",
        "no_break_with_assign",
        "prod_return_no_exit",
        "break_unread_pos",
        "prod_break_k_return",
        "k_bound_return_pure_p",
    ] {
        let body = fn_body(&ir, kept);
        assert!(
            !body.contains("@tz.alloc(") && !body.contains("Vec.to_array"),
            "{kept} must stay fused without @tz.alloc( or Vec.to_array:\n{body}"
        );
    }
}

#[test]
fn gd68_header_and_pattern_pushes_preserve_semantics_and_keep_safe_fusion() {
    let source = r#"
def (|Is|_|) :: i64 -> i64 -> bool = \v n -> n == v

@inline(never)
def total :: i64 -> i64 = \n ->
    let mut b = Vec.empty()
    let mut i = 0
    while { Vec.push_mut i (ref mut b); i = i + 1; i < n } do ()
    let t = Vec.to_array b
    let mut s = 0
    for y in t do
        if y == 2 then continue
        s = s + y
    s

@inline(never)
def total_outer_loop :: i64 -> i64 = \n ->
    let mut acc = 0
    for _round in 0 ..< 3 do
        let mut b = Vec.empty()
        let mut i = 0
        while { Vec.push_mut i (ref mut b); i = i + 1; i < n } do ()
        let t = Vec.to_array b
        let mut s = 0
        for y in t do
            if y == 2 then continue
            s = s + y
        acc = acc + s
    acc

@inline(never)
def for_source_push_break :: i64 -> i64 = \n ->
    let mut b = Vec.empty()
    for _x in { Vec.push_mut n (ref mut b); [1i64, 2, 3] } do ()
    let t = Vec.to_array b
    let mut found = 0
    for y in t do
        if y == 2 then break
        found = y
    found

@inline(never)
def pattern_push :: i64 -> i64 = \n ->
    let mut b = Vec.empty()
    for x in 0 ..< n do
        match x with
        | Is (2 + { Vec.push_mut x (ref mut b); 0 }) -> Vec.push_mut 100 (ref mut b)
        | _ -> Vec.push_mut 200 (ref mut b)
    let t = Vec.to_array b
    let mut s = 0
    for y in t do
        if y == 1 then continue
        s = s + y
    s

@inline(never)
def pattern_read :: i64 -> i64 = \n ->
    let mut b = Vec.empty()
    for x in 0 ..< n do
        match x with
        | Is (Vec.len (ref b)) -> ()
        | _ -> Vec.push_mut x (ref mut b)
    let t = Vec.to_array b
    let mut s = 0
    for y in t do
        s = s + y
    s

test "GD68 loop header and pattern arg pushes" =
    Test.equal (ref 8i64) (ref (total 5))
    Test.equal (ref 24i64) (ref (total_outer_loop 5))
    Test.equal (ref 5i64) (ref (for_source_push_break 5))
    Test.equal (ref 909i64) (ref (pattern_push 5))
    Test.equal (ref 10i64) (ref (pattern_read 5))
"#;
    run_all_modes(source);

    let keep_source = r#"
@inline(never)
def evens :: i64 -> i64 = \n ->
    let mut b = Vec.empty()
    for x in 0 ..< n do
        if x % 3 == 0 then
            Vec.push_mut (x * 2 + 1) (ref mut b)
        else
            Vec.push_mut x (ref mut b)
    let t = Vec.to_array b
    let mut s = 0
    for y in t do
        if y % 2 == 1 then continue
        s = s + y
    s

@inline(never)
def evens_if :: i64 -> bool -> i64 = \n enabled ->
    let mut b = Vec.empty()
    if enabled then
        for x in 0 ..< n do
            Vec.push_mut (x * 3) (ref mut b)
    let t = Vec.to_array b
    let mut s = 0
    for y in t do
        if y % 2 == 1 then continue
        s = s + y
    s

@inline(never)
def search :: i64 -> i64 -> i64 = \n target ->
    let mut b = Vec.empty()
    for x in 0 ..< n do
        if x == 30 then break
        Vec.push_mut (x * 2) (ref mut b)
    let t = Vec.to_array b
    for y in t do
        if y == target then return 1
    0

test "GD68 keep safe fusion" =
    Test.equal (ref 6i64) (ref (evens 5))
    Test.equal (ref 18i64) (ref (evens_if 5 true))
    Test.equal (ref 1i64) (ref (search 5 4))
"#;
    let ir = emit_test_ir(keep_source, false, llvm::Allocator::Counting, false);
    for name in ["evens", "evens_if", "search"] {
        let body = fn_body(&ir, name);
        assert!(
            !body.contains("@tz.alloc(") && !body.contains("Vec.push_mut"),
            "{name} must stay fused without @tz.alloc( or Vec.push_mut:\n{body}"
        );
    }
    run_all_modes(keep_source);
}

#[test]
fn gb88_synthesized_vec_builtins_and_preserved_consumer_binding() {
    let filter_map_source = r#"
@inline(never)
def filter_map_f64 :: ref [i64] -> f64 = \ages ->
    let mid = ages |> Array.filter (\a -> a >= 18) |> Array.map (\a -> (a as f64) + 0.5)
    mid[0] * 100.0 + mid[1] * 10.0 + mid[2]

test "GB88 filter then map to f64" =
    Test.equal (ref 3490.5) (ref (filter_map_f64 (ref [12i64, 30, 41, 7, 25])))
"#;
    let ir_fm = emit_test_ir(filter_map_source, false, llvm::Allocator::Counting, false);
    let fm_body = fn_body(&ir_fm, "filter_map_f64");
    assert_eq!(
        fm_body.matches("@tz.builtin.Vec.push_mut.f64").count()
            + fm_body.matches("@tz.builtin.Vec.__push_within.f64").count(),
        1,
        "filter_map_f64 must synthesize one f64 Vec push builtin:\n{fm_body}"
    );
    assert!(
        !fm_body.contains("@tz.builtin.Vec.push_mut.i64")
            && !fm_body.contains("@tz.builtin.Vec.__push_within.i64"),
        "filter_map_f64 must fuse away intermediate i64 builder:\n{fm_body}"
    );
    let _ = emit_test_ir(filter_map_source, true, llvm::Allocator::Host, false);
    run_all_modes(filter_map_source);

    let choose_map_source = r#"
@inline(never)
def choose_map_f64 :: ref [i64] -> f64 = \ages ->
    let mid = ages |> Array.choose (\a -> if a >= 18 then Some a else None) |> Array.map (\a -> (a as f64) + 0.5)
    mid[0] + mid[1] + mid[2]

test "GB88 choose then map to f64" =
    Test.equal (ref 97.5) (ref (choose_map_f64 (ref [12i64, 30, 41, 7, 25])))
"#;
    let _ = emit_test_ir(choose_map_source, false, llvm::Allocator::Counting, false);
    let _ = emit_test_ir(choose_map_source, true, llvm::Allocator::Host, false);
    run_all_modes(choose_map_source);

    let manual_loop_source = r#"
@inline(never)
def manual_loop_f64 :: unit -> f64 = \() ->
    let mut kept = Vec.empty()
    for a in 0 ..< 50 do
        if a == 30 || a == 41 then Vec.push_mut a (ref mut kept)
    let ages = Vec.to_array kept
    let mid = new [f64] (ages.length, \i -> (ages[i] as f64) + 0.5)
    mid[0] + mid[1]

test "GB88 manual growing builder then new array of f64" =
    Test.equal (ref 72.0) (ref (manual_loop_f64 ()))
"#;
    let _ = emit_test_ir(manual_loop_source, false, llvm::Allocator::Counting, false);
    let _ = emit_test_ir(manual_loop_source, true, llvm::Allocator::Host, false);
    run_all_modes(manual_loop_source);

    let spread_source = r#"
def spread :: ref [i64] -> i64 = \xs ->
    let scaled = new [i64] (xs.length, \i -> xs[i] * 10)
    scaled[scaled.length - 1] - scaled[0]

@inline(never)
def call_spread :: unit -> i64 = \() ->
    let squares = new [i64] (3, \i -> (i + 1) * (i + 1))
    let d = spread (ref squares)
    d

@inline(never)
def block_spread :: unit -> i64 = \() ->
    let squares = new [i64] (3, \i -> (i + 1) * (i + 1))
    let d = {
        let scaled = new [i64] (squares.length, \i -> squares[i] * 10);
        scaled[2] - scaled[0]
    }
    d

@inline(never)
def filter_spread :: ref [i64] -> i64 = \ages ->
    let picked = ages |> Array.filter (\a -> a >= 18)
    let d = spread (ref picked)
    d

test "GB88 preserved consumer_binding_local" =
    Test.equal (ref 80i64) (ref (call_spread ()))
    Test.equal (ref 80i64) (ref (block_spread ()))
    Test.equal (ref (-50i64)) (ref (filter_spread (ref [12i64, 30, 41, 7, 25])))
"#;
    let _ = emit_test_ir(spread_source, false, llvm::Allocator::Counting, false);
    let _ = emit_test_ir(spread_source, true, llvm::Allocator::Host, false);
    run_all_modes(spread_source);
}

#[test]
fn ga77_heap_fits_reports_allocation_size_kind_and_message() {
    let source = r#"
record Predecoded { code: i64 }
record Preconcat { left: i64 }

@inline(never)
def neg_new :: i64 -> i64
fn neg_new n =
    let t = new [i64](n, \i -> i * 2)
    let mut s = 0
    for x in t do s = s + x
    s

@inline(never)
def neg_new_kept :: i64 -> i64
fn neg_new_kept n =
    let t = new [i64](n, \i -> i * 2)
    let mut s = 0
    for x in t do s = s + x
    s + t.length + t[0]

@inline(never)
def decoded_sum :: i64 -> i64
fn decoded_sum n =
    let t = new [Predecoded](n, \i -> Predecoded { code: i * 2 })
    let mut s = 0
    for x in t do s = s + x.code
    s

@inline(never)
def concat_sum :: i64 -> i64
fn concat_sum n =
    let t = new [Preconcat](n, \i -> Preconcat { left: i * 2 })
    let mut s = 0
    for x in t do s = s + x.left
    s

@inline(never)
def neg_cap :: i64 -> i64
fn neg_cap n =
    let t = {
        let mut b = Vec.with_cap n;
        for i in 0 ..< 3 do Vec.push_mut i (ref mut b);
        Vec.to_array b
    }
    let mut s = 0
    for x in t do s = s + x
    s

@inline(never)
def neg_cap_flat :: i64 -> i64
fn neg_cap_flat n =
    let mut b = Vec.with_cap n
    for i in 0 ..< 3 do Vec.push_mut i (ref mut b)
    let t = Vec.to_array b
    let mut s = 0
    for x in t do s = s + x
    s

def check_alloc_size :: Result<i64, Domain.Failure> -> unit = \res ->
    match res with
    | Result.Ok _ -> assert false
    | Result.Error err ->
        Test.equal (ref 4i64) (ref err.kind)
        Test.equal (ref "allocation size overflow") (ref err.message)

test "GA77 heap_fits trap kind and message" =
    check_alloc_size (Domain.run (\() -> neg_new (0 - 1)))
    check_alloc_size (Domain.run (\() -> neg_new 4611686018427387904))
    check_alloc_size (Domain.run (\() -> neg_new_kept (0 - 1)))
    check_alloc_size (Domain.run (\() -> decoded_sum (0 - 1)))
    check_alloc_size (Domain.run (\() -> concat_sum (0 - 1)))
    check_alloc_size (Domain.run (\() -> neg_cap (0 - 1)))
    check_alloc_size (Domain.run (\() -> neg_cap_flat (0 - 1)))
"#;
    run_native_modes(source);
}

#[test]
fn gb89_heap_fits_traps_and_preserved_fusion() {
    let trap_source = r#"
@inline(never)
def p1_neg_row :: unit -> i64 = \() ->
    let sums = new [i64] (4, \i -> {
        let row = new [i64] (2 - i, \j -> j + 1);
        let mut sum = 0;
        for v in row do sum = sum + v;
        sum
    })
    let mut k = 0
    for s in sums do
        if s == 0 then break
        k = k + 1
    k

@inline(never)
def p2_div_before_row :: unit -> i64 = \() ->
    let t = new [i64] (3, \i -> 10 / (1 - i))
    let mut acc = 0
    for x in t do
        let row = new [i64] (5 - x, \j -> j)
        let mut sum = 0
        for v in row do sum = sum + v
        acc = acc + sum
    acc

@inline(never)
def row_sum :: i64 -> i64 = \len ->
    let row = new [i64] (len, \j -> j + 1)
    let mut sum = 0
    for v in row do sum = sum + v
    sum

@inline(never)
def p1_outlined_row :: unit -> i64 = \() ->
    let sums = new [i64] (4, \i -> row_sum (2 - i))
    let mut k = 0
    for s in sums do
        if s == 0 then break
        k = k + 1
    k

@inline(never)
def p1_list_row :: unit -> i64 = \() ->
    let sums = new [i64] (4, \i -> {
        let row = new [|i64|] (2 - i, \j -> j + 1);
        let mut sum = 0;
        for v in row do sum = sum + v;
        sum
    })
    let mut k = 0
    for s in sums do
        if s == 0 then break
        k = k + 1
    k

@inline(never)
def cap_two :: i64 -> i64 -> i64 = \m n ->
    let a = new [i64] (n, \i -> 10 / (1 - i))
    let mut b = Vec.with_cap m
    for x in a do Vec.push_mut x (ref mut b)
    let c = Vec.to_array b
    let mut sum = 0
    for v in c do sum = sum + v
    sum

@inline(never)
def push_first :: i64 -> i64 -> i64 = \m k ->
    let mut b = Vec.empty()
    Vec.push_mut 1 (ref mut b)
    let row = new [i64] (m, \j -> j)
    let mut s = 0
    for v in row do s = s + v
    Vec.push_mut s (ref mut b)
    let t = Vec.to_array b
    let mut acc = 0
    for x in t do
        let r = new [i64] (k - x, \j -> j)
        let mut q = 0
        for v in r do q = q + v
        acc = acc + q
    acc

def expect_kind :: i64 -> Result<i64, Domain.Failure> -> unit = \expected res ->
    match res with
    | Result.Ok _ -> assert false
    | Result.Error err -> Test.equal (ref expected) (ref err.kind)

test "GB89 residual WasmHeapFits trap preservation and order" =
    expect_kind 4 (Domain.run (\() -> p1_neg_row ()))
    expect_kind 1 (Domain.run (\() -> p2_div_before_row ()))
    expect_kind 4 (Domain.run (\() -> p1_outlined_row ()))
    expect_kind 4 (Domain.run (\() -> p1_list_row ()))
    expect_kind 1 (Domain.run (\() -> cap_two (-1) 3))
    expect_kind 4 (Domain.run (\() -> push_first (-1) 0))
"#;
    run_native_modes(trap_source);

    let keep_source = r#"
@inline(never)
def scanned :: ref [[i64]] -> bool = \rows ->
    rows |> Array.map (\row -> row |> Array.scan (\a x -> a + x) 0 |> Array.sum) |> Array.exists (\s -> s > 100)

@inline(never)
def first_big :: ref [i64] -> i64 = \xs ->
    let sums = new [i64] (50, \i -> {
        let row = new [i64] (xs.length, \j -> i + j);
        let mut sum = 0;
        for v in row do sum = sum + v;
        sum
    })
    let mut k = 0
    for s in sums do
        if s > 100 then break
        k = k + 1
    k

@inline(never)
def triangles :: i64 -> i64 = \n ->
    let t = new [i64] (n, \i -> i)
    let mut acc = 0
    for x in t do
        let row = new [i64] (5 - x, \j -> j)
        let mut sum = 0
        for v in row do sum = sum + v
        acc = acc + sum
    acc

test "GB89 safe fusion stays fused" =
    let rows = [[1i64, 2, 3], [4, 5, 6]]
    let xs = [1i64, 2, 3]
    Test.equal (ref false) (ref (scanned (ref rows)))
    Test.equal (ref 33i64) (ref (first_big (ref xs)))
    Test.equal (ref 19i64) (ref (triangles 3))
"#;
    let ir = emit_test_ir(keep_source, false, llvm::Allocator::Counting, false);
    for name in ["scanned", "first_big", "triangles"] {
        let body = fn_body(&ir, name);
        assert!(
            !body.contains("@tz.alloc("),
            "{name} must stay fused without @tz.alloc(:\n{body}"
        );
    }
    run_all_modes(keep_source);

    // Empty-record length can reach 2^62 on stack, so `layout_bound.0 == 0` must prevent exempting
    // `WasmHeapFits(xs.length)` for a non-ZST inner array. Run at -O3 only because -O0 loops 2^62x.
    let zst_source = r#"
record Empty { }

@inline(never)
def count :: ref [Empty] -> ref [Empty] -> i64 = \none huge ->
    let sums = new [i64] (2, \i -> {
        let xs = if i == 0 then none else huge;
        let row = new [i64] (xs.length, \j -> j + 1);
        let mut sum = 0;
        for v in row do sum = sum + v;
        sum
    })
    let mut k = 0
    for s in sums do
        if s == 0 then break
        k = k + 1
    k

def expect_alloc_size :: Result<i64, Domain.Failure> -> unit = \res ->
    match res with
    | Result.Ok _ -> assert false
    | Result.Error err -> Test.equal (ref 4i64) (ref err.kind)

test "GB89 ZST collection length is not exempted" =
    expect_alloc_size (Domain.run (\() -> {
        let none = new [Empty] (0, \_ -> Empty { });
        let huge = new [Empty] (4611686018427387904, \_ -> Empty { });
        count (ref none) (ref huge)
    }))
"#;
    let module = tsuzuri::analyze_current(zst_source).unwrap_or_else(|e| {
        let line = zst_source[..e.span.start].lines().count();
        panic!("line {line} {}: {}", e.code, e.message);
    });
    let report = run_tests(
        &module,
        &TestOptions {
            target: Target::Native,
            optimization: 3,
            ..Default::default()
        },
    )
    .unwrap_or_else(|e| panic!("Native -O3 ZST: {}", e.message));
    assert_eq!(report.results.len(), 1);
    for result in &report.results {
        assert!(
            result.failure.is_none(),
            "Native -O3 {}: {:?}\n{}",
            result.case.name,
            result.failure,
            result.output
        );
    }
}

#[test]
fn gd14_deferred_output_allocation_keeps_fusion_and_counts() {
    let source = r#"
@inline(never)
def widen :: i64 -> i64 = \n ->
    let small = new [i32] (n, \i -> (10 / (5 - i)) as i32)
    let wide = new [i64] (small.length, \i -> small[i] as i64 + 1)
    wide[n - 1]

@inline(never)
def widen_len :: i64 -> i64 = \n ->
    let small = new [i32] (n, \i -> (10 / (5 - i)) as i32)
    let wide = new [i64] (small.length, \i -> small[i] as i64 + 1)
    wide.length

@inline(never)
def silent :: i64 -> i64 = \n ->
    let small = new [i32] (n, \i -> i as i32)
    let wide = new [i64] (small.length, \i -> small[i] as i64 + 1)
    wide[n - 1]

@inline(never)
def same :: i64 -> i64 = \n ->
    let first = new [i64] (n, \i -> 10 / (5 - i))
    let second = new [i64] (first.length, \i -> first[i] + 1)
    second[n - 1]

@inline(never)
def chained :: i64 -> i64 = \n ->
    let small = new [i32] (n, \i -> (10 / (5 - i)) as i32)
    let wide = new [i64] (small.length, \i -> small[i] as i64 + 1)
    let mut sum = 0
    for x in wide do
        sum = sum + x
    sum

@inline(never)
def mapped :: i64 -> i64 = \n ->
    let xs = new [ubyte] (n, \i -> i as ubyte)
    let wide = ref xs |> Array.map (\x -> (10 / (5 - (x as i64))) as i32) |> Array.map (\x -> x as i64)
    wide[0]

@inline(never)
def scanned :: i64 -> i64 = \n ->
    let xs = new [ubyte] (n, \i -> i as ubyte)
    let wide = ref xs |> Array.scan (\state x -> state + (10 / (5 - (x as i64))) as i32) 0 |> Array.map (\x -> x as i64)
    wide[0]

@inline(never)
def live :: i64 -> i64 = \n ->
    // The write keeps `keep` an array: a comprehension that is only read by position is a view
    // without storage (PS04).
    let mut keep = new [ubyte] (8000000, \i -> i as ubyte)
    keep[0] = 0 as ubyte
    let small = new [i32] (n, \i -> (10 / (5 - i)) as i32)
    let wide = new [i64] (small.length, \i -> small[i] as i64 + 1)
    wide[n - 1] + (keep[n % 100] as i64)

@inline(never)
def add2 :: i64 -> i64 -> i64 = \n k ->
    let xs = new [i32] (n, \i -> i as i32)
    let ys = new [i32] (k, \i -> (i * 3) as i32)
    let zs = Array.map2 (\x y -> x + y) (ref xs) (ref ys) |> Array.map (\x -> x as i64)
    zs[n - 1]

test "GD14 runtime values" =
    Test.equal (ref 6i64) (ref (widen 4))
    Test.equal (ref 0i64) (ref (widen_len 0))
    Test.equal (ref 4i64) (ref (silent 4))
    Test.equal (ref 6i64) (ref (same 4))
    Test.equal (ref 16i64) (ref (chained 4))
    Test.equal (ref 2i64) (ref (mapped 4))
    Test.equal (ref 0i64) (ref (scanned 4))
    Test.equal (ref 10i64) (ref (live 4))
    Test.equal (ref 12i64) (ref (add2 4 4))
"#;
    let expected_allocs = [
        ("widen", 0),
        ("silent", 0),
        ("same", 0),
        ("chained", 0),
        ("mapped", 1),
        ("scanned", 0),
        ("live", 1),
        ("add2", 0),
    ];
    for wasm in [false, true] {
        let ir = emit_test_ir(source, wasm, llvm::Allocator::System, false);
        for (name, count) in expected_allocs {
            let body = fn_body(&ir, name);
            let actual = body.matches("@tz.alloc(").count();
            assert_eq!(
                actual, count,
                "wasm={wasm} {name}: expected {count} @tz.alloc( calls, got {actual}:\n{body}"
            );
        }
        // PS08: `scanned` and `add2` now fuse their silent input arrays too while keeping
        // pre-loop `WasmHeapFits` checks and GD14 `Vec.__try_cap` in exact trap order.
        let scanned_body = fn_body(&ir, "scanned");
        assert!(
            scanned_body.contains("$wasm.__heap_fits.i8u")
                && scanned_body.contains("$wasm.__heap_fits.i32")
                && scanned_body.contains("Vec.__try_cap"),
            "wasm={wasm} scanned must keep pre-loop WasmHeapFits and Vec.__try_cap:\n{scanned_body}"
        );
        let add2_body = fn_body(&ir, "add2");
        assert!(
            add2_body.contains("$wasm.__heap_fits.i32") && add2_body.contains("Vec.__try_cap"),
            "wasm={wasm} add2 must keep pre-loop WasmHeapFits and Vec.__try_cap:\n{add2_body}"
        );
        for name in ["silent", "same", "chained"] {
            let body = fn_body(&ir, name);
            assert!(
                !body.contains("Vec.__cap_failed"),
                "wasm={wasm} {name} must not call Vec.__cap_failed:\n{body}"
            );
        }
    }
    run_native_modes(source);

    // On wasm32, `ref i32` is 4 bytes while `i64` is 8 bytes, so `Vec.__try_cap` must emit
    // `@tz.alloc.try` rather than treating the mapping as non-expanding.
    let widen_ref_source = r#"
@inline(never)
def widen_ref_with :: ref i32 -> i64 -> i64 = \slot n ->
    let refs = new [ref i32] (n, \i -> { let _ = 10 / (5 - i); slot })
    let wide = new [i64] (refs.length, \i -> (deref refs[i]) as i64 + 1)
    wide[n - 1]

@inline(never)
def widen_ref :: i64 -> i64 = \n ->
    let slot = 42i32
    widen_ref_with (ref slot) n

test "GD14 widen_ref" =
    Test.equal (ref 43i64) (ref (widen_ref 4))
"#;
    let wasm_ir = emit_test_ir(widen_ref_source, true, llvm::Allocator::System, false);
    assert!(
        wasm_ir.contains("call ptr @tz.alloc.try("),
        "wasm32 widen_ref must emit @tz.alloc.try:\n{}",
        fn_body(&wasm_ir, "widen_ref_with")
    );
}

/// Whether the body of `name` calls a builtin whose name starts with `prefix`.
fn calls_builtin(ir: &str, name: &str, prefix: &str) -> bool {
    fn_body(ir, name).contains(&format!("@tz.builtin.{prefix}"))
}

#[test]
fn ps01_array_and_string_accumulators_append_into_spare_capacity() {
    // The expected values are written out by hand; `wide` is 30 Latin-1 units, one unit that needs
    // UTF-16, and 9 Latin-1 units after the five units of the seed.
    let wide = format!("ascii{}あ{}", "é".repeat(30), "é".repeat(9));
    let source = r#"
def fold_append :: ref [i64] -> [i64] = \xs ->
    let seed: [i64] = []
    Array.fold (\acc v -> if (v & 1) == 0 then Array.append (ref acc) (ref [v * 3 + 1]) else acc) seed xs

def loop_append :: own i64 -> [i64] = \n ->
    let mut out = [7]
    for i in 0 ..< n do
        out = Array.append (ref out) (ref [i])
        if i % 2 == 1 then out = Array.append (ref out) (ref [i * 10, i * 100])
    out

def nested_append :: own i64 -> [[i64]] = \n ->
    let mut rows: [[i64]] = []
    for i in 0 ..< n do rows = Array.append (ref rows) (ref [[i, i * i]])
    rows

def fold_interp :: ref [i64] -> string = \xs ->
    Array.fold (\acc v -> $"{acc}{v};") "" xs

def loop_concat :: own i64 -> string = \n ->
    let mut out = ""
    for i in 0 ..< n do out = out + str i + ","
    out

def widen :: own i64 -> string = \n ->
    let mut out = "ascii"
    for i in 0 ..< n do
        if i == 30 then out = out + "あ" else out = out + "é"
    out

def stops_early :: own i64 -> string = \n ->
    let mut out = ""
    for i in 0 ..< n do
        if i == 4 then break
        out = out + str i
    out

def returns_early :: own i64 -> string = \n ->
    let mut out = "kept"
    for i in 0 ..< n do
        if i == 2 then return "left"
        out = out + str i
    out

def reset :: own i64 -> string = \n ->
    let mut out = ""
    for i in 0 ..< n do
        if i == 3 then out = "again:" else out = out + str i
    out

def self_interp :: own i64 -> string = \n ->
    let mut acc = ""
    for _ in 0 ..< n do acc = $"{acc},{acc.length}"
    acc

def self_append :: own i64 -> [i64] = \n ->
    let mut acc = [1]
    for _ in 0 ..< n do acc = Array.append (ref acc) (ref acc)
    acc

def moved_out :: own i64 -> [string] = \n ->
    let mut lines: Vec<string> = Vec.empty()
    let mut line = ""
    for i in 0 ..< n do
        line = line + str i
        if i % 2 == 1 then
            Vec.push_mut line (ref mut lines)
            line = ""
    Vec.to_array lines

test "PS01 accumulators keep their values" =
    let xs = [4, 7, 10, 3, 8]
    Test.equal (ref [13, 31, 25]) (ref (fold_append (ref xs)))
    Test.equal (ref [7, 0, 1, 10, 100, 2, 3, 30, 300]) (ref (loop_append 4))
    Test.equal (ref [7]) (ref (loop_append 0))
    Test.equal (ref [[0, 0], [1, 1], [2, 4]]) (ref (nested_append 3))
    Test.equal (ref "4;7;10;3;8;") (ref (fold_interp (ref xs)))
    Test.equal (ref "0,1,2,3,") (ref (loop_concat 4))
    Test.equal (ref "") (ref (loop_concat 0))
    let wide = widen 40
    Test.equal (ref "WIDE") (ref wide)
    Test.equal (ref 45i64) (ref wide.length)
    Test.equal (ref "0123") (ref (stops_early 10))
    Test.equal (ref "left") (ref (returns_early 10))
    Test.equal (ref "kept01") (ref (returns_early 2))
    Test.equal (ref "again:456") (ref (reset 7))
    Test.equal (ref ",0,2,4") (ref (self_interp 3))
    Test.equal (ref [1, 1, 1, 1, 1, 1, 1, 1]) (ref (self_append 3))
    Test.equal (ref ["01", "23"]) (ref (moved_out 5))
"#
    .replace("WIDE", &wide);
    let ir = emit_test_ir(&source, false, llvm::Allocator::Counting, false);
    for (name, append) in [
        ("fold_append", "$accum.__array_push.i64"),
        ("loop_append", "$accum.__array_push.i64"),
        ("loop_append", "$accum.__array_extend.i64"),
        ("nested_append", "$accum.__array_push.array"),
    ] {
        assert!(
            calls_builtin(&ir, name, append) && calls_builtin(&ir, name, "$accum.__array_fit"),
            "{name} must append through {append} and give the capacity back:\n{}",
            fn_body(&ir, name)
        );
        assert!(
            !fn_body(&ir, name).contains("Array.append"),
            "{name} must not build a new array per append:\n{}",
            fn_body(&ir, name)
        );
    }
    for name in [
        "fold_interp",
        "loop_concat",
        "widen",
        "stops_early",
        "returns_early",
        "reset",
    ] {
        assert!(
            calls_builtin(&ir, name, "$accum.__string_append")
                && calls_builtin(&ir, name, "$accum.__string_fit"),
            "{name} must append into the capacity of the string:\n{}",
            fn_body(&ir, name)
        );
    }
    // An operand that reads the accumulator and an accumulator that moves out keep the exact-size
    // update.
    for name in ["self_interp", "self_append", "moved_out"] {
        assert!(
            !calls_builtin(&ir, name, "$accum."),
            "{name} must keep the exact-size update:\n{}",
            fn_body(&ir, name)
        );
    }
    // A WebAssembly heap with a limit and a build with debug information keep the exact-size
    // updates; a host allocator on WebAssembly has no limit that the module knows.
    for (label, kept) in [
        (
            "wasm32",
            emit_test_ir(&source, true, llvm::Allocator::System, false),
        ),
        (
            "wasm32 counting",
            emit_test_ir(&source, true, llvm::Allocator::Counting, false),
        ),
        (
            "debug information",
            emit_test_ir(&source, false, llvm::Allocator::System, true),
        ),
    ] {
        assert!(
            !kept.contains("$accum."),
            "{label} must not promote an accumulator"
        );
    }
    let hosted = emit_test_ir(&source, true, llvm::Allocator::Host, false);
    assert!(
        calls_builtin(&hosted, "loop_concat", "$accum.__string_append")
            && calls_builtin(&hosted, "fold_append", "$accum.__array_push.i64"),
        "wasm32 with a host allocator must promote"
    );
    run_all_modes(&source);
}

#[test]
fn ps01_borrows_jumps_and_renamed_accumulators_keep_the_exact_size_update() {
    // An append in place runs before the operands after it are evaluated and may move the buffer;
    // the update that it replaces read every operand first. These loops read the accumulator
    // through a borrow that a local holds, leave the iteration between two operands, or give the
    // accumulator another value beside the local that holds the old one. The expected values are
    // written out by hand. Each of the 300 rounds of an `element_*` loop appends `i`, `i` and the
    // first element read through a borrow taken before the update: a borrow that the appends
    // left behind shows as a third element that differs from the first one.
    let source = r#"
def strays :: ref [i64] -> i64 = \xs ->
    let mut wrong = 0
    for k in 1 ..< (xs.length + 2) / 3 do
        if xs[3 * k] != 5 then wrong = wrong + 1
    wrong * 1000000 + xs.length

def alias_append :: own i64 -> [i64] = \n ->
    let mut acc = [1, 2, 3]
    for _ in 0 ..< n do
        let r = ref acc
        acc = Array.append (ref acc) r
    acc

def alias_rows :: own i64 -> [[i64]] = \n ->
    let mut acc: [[i64]] = [[1, 2], [3]]
    for _ in 0 ..< n do
        let r = ref acc
        acc = Array.append (ref acc) r
    acc

def alias_slice :: own i64 -> [i64] = \n ->
    let mut acc = [1, 2, 3]
    for i in 0 ..< n do
        let r = ref acc
        acc = Array.append (ref acc) (ref r[i ..])
    acc

def alias_fold :: ref [i64] -> [i64] = \xs ->
    Array.fold (\acc _ ->
        let r = ref acc
        Array.append (ref acc) r) [1, 2] xs

def alias_match :: own i64 -> [i64] = \n ->
    let mut acc = [1, 2]
    for _ in 0 ..< n do
        match ref acc with
        | whole -> acc = Array.append (ref acc) whole
    acc

def alias_tuple :: own i64 -> [i64] = \n ->
    let mut acc = [1, 2]
    for i in 0 ..< n do
        let pair = (ref acc, i)
        match pair with
        | (view, _) -> acc = Array.append (ref acc) view
    acc

def alias_assigned :: own i64 -> [i64] = \n ->
    let seed = [0]
    let mut acc = [1, 2]
    for _ in 0 ..< n do
        let mut r = ref seed
        r = ref acc
        acc = Array.append (ref acc) r
    acc

def alias_text :: own i64 -> string = \n ->
    let mut out = "ab"
    for i in 0 ..< n do
        let r = ref out
        out = $"{out}{i}" + r
    out

def element_alias :: own i64 -> i64 = \n ->
    let mut acc: [(i64 * i64)] = [(1, 2)]
    for i in 0 ..< n do
        let first = ref acc[0]
        acc = Array.append (Array.append (Array.append (ref acc) (ref [(i, i)])) (ref [(i, i)])) (ref [deref first])
    let mut wrong = 0
    for k in 1 ..< n + 1 do
        match acc[3 * k] with
        | (a, b) -> if a != 1 || b != 2 then wrong = wrong + 1
    wrong * 1000000 + acc.length

def first_of :: ref [i64] -> ref i64 = \xs -> ref xs[0]

def element_returned :: own i64 -> i64 = \n ->
    let mut acc = [5]
    for i in 0 ..< n do
        let first = first_of (ref acc)
        acc = Array.append (Array.append (Array.append (ref acc) (ref [i])) (ref [i])) (ref [deref first])
    strays (ref acc)

def element_found :: own i64 -> i64 = \n ->
    let mut acc = [5]
    for i in 0 ..< n do
        match Array.try_findr (\v -> deref v > 0) (ref acc) with
        | Maybe.Some first -> acc = Array.append (Array.append (Array.append (ref acc) (ref [i])) (ref [i])) (ref [deref first])
        | Maybe.None -> ()
    strays (ref acc)

def element_stored :: own i64 -> i64 = \n ->
    let mut acc = [5]
    for i in 0 ..< n do
        let mut held: Vec<ref i64> = Vec.empty()
        Vec.push_mut (ref acc[0]) (ref mut held)
        acc = Array.append (Array.append (Array.append (ref acc) (ref [i])) (ref [i])) (ref [deref held[0]])
    strays (ref acc)

def element_sliced :: own i64 -> i64 = \n ->
    let seed = 0
    let mut acc = [5]
    for i in 0 ..< n do
        let mut held: [ref i64] = [ref seed]
        Array.write 0 (ref acc[0]) (ref mut held[0 ..< 1])
        acc = Array.append (Array.append (Array.append (ref acc) (ref [i])) (ref [i])) (ref [deref held[0]])
    strays (ref acc)

def element_captured :: own i64 -> i64 = \n ->
    let mut acc = [5]
    for i in 0 ..< n do
        let first = ref acc[0]
        let pick = \k -> deref first + k
        acc = Array.append (Array.append (Array.append (ref acc) (ref [i])) (ref [i])) (ref [pick 0])
    strays (ref acc)

def continue_items :: own i64 -> [i64] = \n ->
    let mut acc = [7]
    for i in 0 ..< n do
        acc = Array.append (Array.append (ref acc) (ref [i])) (ref { if i % 2 == 1 then continue; [0 - i] })
    acc

def break_text :: own i64 -> string = \n ->
    let mut out = "seed"
    for i in 0 ..< n do
        out = $"{out}<{i}>" + { if i == 3 then break; "b" }
    out

def continue_text :: own i64 -> string = \n ->
    let mut out = ""
    for i in 0 ..< n do
        out = $"{out}{i}" + { if i % 2 == 1 then continue; "," }
    out

def swap_text :: own i64 -> string = \n ->
    let mut out = "seed"
    for i in 0 ..< n do
        out =
            let old = out
            out = "tmp"
            old + str i
    out

def swap_items :: own i64 -> [i64] = \n ->
    let mut acc = [7]
    for i in 0 ..< n do
        acc =
            let old = acc
            acc = [0 - 1]
            Array.append (ref old) (ref [i])
    acc

def other_view :: own i64 -> [i64] = \n ->
    let other = [8, 9]
    let mut acc = [1]
    for _ in 0 ..< n do
        let r = ref other
        acc = Array.append (ref acc) r
    acc

def read_view :: own i64 -> [i64] = \n ->
    let mut acc = [5]
    for i in 0 ..< n do
        let last = ref acc[acc.length - 1]
        if deref last != i % 3 then acc = Array.append (ref acc) (ref [i % 3])
    acc

def distinct :: ref [i64] -> [i64] = \xs ->
    let mut acc: [i64] = []
    for x in xs do
        if Array.contains x (ref acc) then () else acc = Array.append (ref acc) (ref [x])
    acc

def returns_between :: own i64 -> own i64 -> string = \n stop ->
    let mut out = "seed"
    for i in 0 ..< n do
        out = out + "a" + (if i == stop then return "early:" + str i else "b")
    out

test "PS01 borrows, jumps and renamed accumulators keep their values" =
    Test.equal (ref [1, 2, 3, 1, 2, 3, 1, 2, 3, 1, 2, 3]) (ref (alias_append 2))
    Test.equal (ref [[1, 2], [3], [1, 2], [3]]) (ref (alias_rows 1))
    Test.equal (ref [1, 2, 3, 1, 2, 3, 2, 3, 1, 2, 3]) (ref (alias_slice 2))
    Test.equal (ref [1, 2, 1, 2, 1, 2, 1, 2]) (ref (alias_fold (ref [0, 0])))
    Test.equal (ref [1, 2, 1, 2, 1, 2, 1, 2]) (ref (alias_match 2))
    Test.equal (ref [1, 2, 1, 2, 1, 2, 1, 2]) (ref (alias_tuple 2))
    Test.equal (ref [1, 2, 1, 2, 1, 2, 1, 2]) (ref (alias_assigned 2))
    Test.equal (ref "ab0ab1ab0ab2ab0ab1ab0ab") (ref (alias_text 3))
    Test.equal (ref 901i64) (ref (element_alias 300))
    Test.equal (ref 901i64) (ref (element_returned 300))
    Test.equal (ref 901i64) (ref (element_found 300))
    Test.equal (ref 901i64) (ref (element_stored 300))
    Test.equal (ref 901i64) (ref (element_sliced 300))
    Test.equal (ref 901i64) (ref (element_captured 300))
    Test.equal (ref [7, 0, 0, 2, 0 - 2, 4, 0 - 4]) (ref (continue_items 6))
    Test.equal (ref "seed<0>b<1>b<2>b") (ref (break_text 10))
    Test.equal (ref "0,2,4,") (ref (continue_text 6))
    Test.equal (ref "seed0123") (ref (swap_text 4))
    Test.equal (ref [7, 0, 1, 2, 3]) (ref (swap_items 4))
    Test.equal (ref [1, 8, 9, 8, 9]) (ref (other_view 2))
    Test.equal (ref [5, 0, 1, 2, 0, 1]) (ref (read_view 5))
    Test.equal (ref [3, 1, 2]) (ref (distinct (ref [3, 1, 3, 2, 1])))
    Test.equal (ref "seedababab") (ref (returns_between 3 9))
    Test.equal (ref "early:1") (ref (returns_between 3 1))
"#;
    // The two builds that promote: native, and wasm32 with a host allocator.
    for (target, ir) in [
        (
            "native",
            emit_test_ir(source, false, llvm::Allocator::Counting, false),
        ),
        (
            "wasm32",
            emit_test_ir(source, true, llvm::Allocator::Host, false),
        ),
    ] {
        for name in [
            "alias_append",
            "alias_rows",
            "alias_slice",
            "alias_fold",
            "alias_match",
            "alias_tuple",
            "alias_assigned",
            "alias_text",
            "element_alias",
            "element_returned",
            "element_found",
            "element_stored",
            "element_sliced",
            "element_captured",
            "continue_items",
            "break_text",
            "continue_text",
            "swap_text",
            "swap_items",
        ] {
            assert!(
                !calls_builtin(&ir, name, "$accum."),
                "{target}: {name} must keep the exact-size update:\n{}",
                fn_body(&ir, name)
            );
        }
        // A borrow of another value, a borrow that no operand reads and a `return` between two
        // operands leave the promotion as it is.
        for (name, append) in [
            ("other_view", "$accum.__array_extend.i64"),
            ("read_view", "$accum.__array_push.i64"),
            ("distinct", "$accum.__array_push.i64"),
            ("returns_between", "$accum.__string_append"),
        ] {
            assert!(
                calls_builtin(&ir, name, append),
                "{target}: {name} must append through {append}:\n{}",
                fn_body(&ir, name)
            );
        }
    }
    run_all_modes(source);
}

#[test]
fn ps01_string_accumulator_grows_past_a_mebibyte_line_by_line() {
    // GA28: Mach-O moves a block of 1 MiB or more whenever it is resized, so the appends past that
    // size and the last resize to the exact size copy the buffer by its capacity. The length and
    // the digest come from the same lines built here. Only -O3 runs: without the promotion the
    // loop copies the text once per line on macOS.
    let tail = ": 0123456789abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQR\n";
    let mut expected = String::new();
    let mut index = 0;
    while expected.len() < 4 * 1024 * 1024 {
        expected.push_str(&format!("line {index}{tail}"));
        index += 1;
    }
    let digest = expected.bytes().fold(7i64, |hash, unit| {
        (hash * 131 + i64::from(unit)) % 1_000_000_007
    });
    let source = r#"
def lines :: own i64 -> string = \total ->
    let mut out = ""
    let mut index = 0
    while out.length < total do
        out = out + "line " + str index + ": 0123456789abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQR\n"
        index = index + 1
    out

def digest :: ref string -> i64 = \text ->
    let mut hash = 7
    for unit in text do hash = (hash * 131 + (unit as i64)) % 1000000007
    hash

test "PS01 four mebibytes line by line" =
    let text = lines 4194304
    Test.equal (ref LENGTHi64) (ref text.length)
    Test.equal (ref DIGESTi64) (ref (digest (ref text)))
"#
    .replace("LENGTH", &expected.len().to_string())
    .replace("DIGEST", &digest.to_string());
    let ir = emit_test_ir(&source, false, llvm::Allocator::System, false);
    assert!(
        calls_builtin(&ir, "lines", "$accum.__string_append"),
        "lines must append into the capacity of the string:\n{}",
        fn_body(&ir, "lines")
    );
    let module =
        tsuzuri::analyze_current(&source).unwrap_or_else(|e| panic!("{}: {}", e.code, e.message));
    run_native_at(&module, 3);
}

#[test]
fn ps01_cons_then_rev_builds_the_list_through_a_vec() {
    let source = r#"
def fold_cons_rev :: ref [i64] -> [i64] = \xs ->
    let seed: [|i64|] = [||]
    let kept = Array.fold (\acc v -> if (v & 1) == 0 then List.cons (v * 3 + 1) acc else acc) seed xs
    List.to_array (List.rev kept)

def pipe_cons_rev :: ref [i64] -> [i64] = \xs ->
    let seed: [|i64|] = [||]
    xs |> Array.fold (\acc v -> List.cons v acc) seed |> List.rev |> List.to_array

def loop_cons_rev :: ref [i64] -> [i64] = \xs ->
    let mut acc: [|i64|] = [||]
    for v in xs do
        if v > 3 then acc = List.cons (v + 1) acc
    List.to_array (List.rev acc)

def rows_cons_rev :: own i64 -> [[i64]] = \n ->
    let mut acc: [|[i64]|] = [||]
    for i in 0 ..< n do acc = List.cons [i, i * i] acc
    List.to_array (List.rev acc)

def stops_early :: ref [i64] -> [i64] = \xs ->
    let mut acc: [|i64|] = [||]
    for v in xs do
        if v == 10 then break
        acc = List.cons v acc
    List.to_array (List.rev acc)

def returns_early :: ref [i64] -> [i64] = \xs ->
    let mut acc: [|i64|] = [||]
    for v in xs do
        if v == 3 then return [0 - 1]
        acc = List.cons v acc
    List.to_array (List.rev acc)

def thunks_cons_rev :: own i64 -> i64 = \n ->
    let mut acc: [|unit -> i64|] = [||]
    for i in 0 ..< n do acc = List.cons (\() -> i + 1) acc
    let ordered = List.rev acc
    let mut digits = 0
    for thunk in ordered do digits = digits * 10 + thunk ()
    digits

def cons_kept :: ref [i64] -> [i64] = \xs ->
    let mut acc: [|i64|] = [||]
    for v in xs do acc = List.cons v acc
    List.to_array acc

def cons_read :: ref [i64] -> [i64] = \xs ->
    let mut acc: [|i64|] = [||]
    for v in xs do acc = List.cons (v + List.len acc) acc
    List.to_array (List.rev acc)

def cons_seeded :: ref [i64] -> [i64] = \xs ->
    let mut acc: [|i64|] = [|100, 200|]
    for v in xs do acc = List.cons v acc
    List.to_array (List.rev acc)

def reversed_twice :: ref [i64] -> i64 = \xs ->
    let mut acc: [|i64|] = [||]
    for v in xs do acc = List.cons v acc
    let first = List.to_array (List.rev acc)
    let second = List.to_array (List.rev acc)
    first[0] * 100 + second[4]

test "PS01 reversed lists keep their order" =
    let xs = [4, 7, 10, 3, 8]
    let none: [i64] = []
    Test.equal (ref [13, 31, 25]) (ref (fold_cons_rev (ref xs)))
    Test.equal (ref none) (ref (fold_cons_rev (ref none)))
    Test.equal (ref [4, 7, 10, 3, 8]) (ref (pipe_cons_rev (ref xs)))
    Test.equal (ref [5, 8, 11, 9]) (ref (loop_cons_rev (ref xs)))
    Test.equal (ref none) (ref (loop_cons_rev (ref none)))
    Test.equal (ref [[0, 0], [1, 1], [2, 4]]) (ref (rows_cons_rev 3))
    Test.equal (ref [4, 7]) (ref (stops_early (ref xs)))
    Test.equal (ref [0 - 1]) (ref (returns_early (ref xs)))
    Test.equal (ref 123i64) (ref (thunks_cons_rev 3))
    Test.equal (ref [8, 3, 10, 7, 4]) (ref (cons_kept (ref xs)))
    Test.equal (ref [4, 8, 12, 6, 12]) (ref (cons_read (ref xs)))
    Test.equal (ref [200, 100, 4, 7, 10, 3, 8]) (ref (cons_seeded (ref xs)))
    Test.equal (ref 408i64) (ref (reversed_twice (ref xs)))
"#;
    let ir = emit_test_ir(source, false, llvm::Allocator::Counting, false);
    for name in [
        "fold_cons_rev",
        "pipe_cons_rev",
        "loop_cons_rev",
        "rows_cons_rev",
        "stops_early",
        "returns_early",
        "thunks_cons_rev",
    ] {
        let body = fn_body(&ir, name);
        assert!(
            calls_builtin(&ir, name, "Vec.push_mut")
                && calls_builtin(&ir, name, "Array.to_list")
                && !body.contains("List.cons")
                && !body.contains("List.rev"),
            "{name} must push on a Vec and build the list once:\n{body}"
        );
    }
    // A list that is read as it is, an element that reads the list, a list that does not start
    // empty and a list that is reversed twice stay lists.
    for name in ["cons_kept", "cons_read", "cons_seeded", "reversed_twice"] {
        let body = fn_body(&ir, name);
        assert!(
            body.contains("List.cons") && !calls_builtin(&ir, name, "Vec.push_mut"),
            "{name} must keep List.cons:\n{body}"
        );
    }
    let limited = emit_test_ir(source, true, llvm::Allocator::System, false);
    assert!(
        !calls_builtin(&limited, "loop_cons_rev", "Vec.push_mut"),
        "wasm32 with a heap limit must keep List.cons:\n{}",
        fn_body(&limited, "loop_cons_rev")
    );
    run_all_modes(source);
}

#[test]
fn ps01_a_list_of_function_values_stays_where_the_program_sees_its_drops() {
    // The list drops its elements from the last prepended one, a `Vec` from the first pushed one:
    // the log of the `Drop` instance would read 123 after the promotion.
    let source = r#"
record Token {
    id: i64,
    log: Arc<Atomic<i64>>,
}

instance Drop<Token> {
    fn drop token =
        let log = Arc.get (ref token.log)
        Atomic.store log (Atomic.load log * 10 + token.id)
}

def build :: ref Arc<Atomic<i64>> -> own i64 -> own i64 -> i64 = \log n stop ->
    let mut acc: [|unit -> i64|] = [||]
    for i in 0 ..< n do
        let token = Arc.new (Token { id: i + 1, log: Arc.share log })
        acc = List.cons (\() -> (Arc.get token).id) acc
        if i == stop then return 0 - 1
    let ordered = List.rev acc
    let mut digits = 0
    for thunk in ordered do digits = digits * 10 + thunk ()
    digits

def logged :: own i64 -> own i64 -> [i64] = \n stop ->
    let log = Arc.new (Atomic.create 0i64)
    let digits = build (ref log) n stop
    [digits, Atomic.load (Arc.get (ref log))]

test "PS01 a list keeps the order in which its function values drop" =
    Test.equal (ref [0 - 1, 321]) (ref (logged 4 2))
    Test.equal (ref [123, 321]) (ref (logged 3 9))
"#;
    let ir = emit_test_ir(source, false, llvm::Allocator::System, false);
    let body = fn_body(&ir, "build");
    assert!(
        body.contains("List.cons") && !calls_builtin(&ir, "build", "Vec.push_mut"),
        "build must keep List.cons:\n{body}"
    );
    run_all_modes(source);
}

#[test]
fn gb19_pure_def_initializer_fuses_without_alloc() {
    let source = r#"
pure def cell :: i64 -> i64 = \i -> i * i + 7

export def total :: i64 -> i64 = \n -> Array.sum (new [i64] (n, cell))

test "GB19 pure def initializer fuses" =
    Test.equal (ref 42i64) (ref (total 4))
"#;
    let ir = emit_test_ir(source, false, llvm::Allocator::Counting, false);
    let body = fn_body(&ir, "total");
    assert!(
        !body.contains("@tz.alloc("),
        "total must fuse pure def initializer without @tz.alloc(:\n{body}"
    );
    run_all_modes(source);
}

#[test]
fn pr91_fuses_more_than_96_independent_pipelines_in_one_function() {
    // 1) n = 97 and n = 160 statement-level pipelines (`s = s + Array.sum (Array.map ...)`).
    for (n, expected) in [(97usize, 24250i64), (160usize, 65200i64)] {
        let lines: String = (0..n)
            .map(|i| format!("    s = s + Array.sum (Array.map (\\x -> x + {i}) xs)\n"))
            .collect();
        let source = format!(
            "def total :: ref [i64] -> i64 = \\xs ->\n    let mut s = 0\n{lines}    s\n\ntest \"PR91 n={n}\" =\n    let xs = Array.init 5 (\\i -> i)\n    Test.equal (ref {expected}i64) (ref (total (ref xs)))\n"
        );
        let ir = emit_test_ir(&source, false, llvm::Allocator::System, false);
        let body = fn_body(&ir, "total");
        assert!(
            !body.contains("@tz.alloc(") && !body.contains("@tz.fn.Array.sum"),
            "n={n}: expected 0 @tz.alloc( and no Array.sum calls in total:\n{body}"
        );
        if n == 160 {
            run_all_modes(&source);
        }
    }

    // 2) 97 pairs of `let y_i = Array.map ... xs` + `let s_i = Array.sum y_i` in one block.
    {
        let mut body_lines = String::new();
        for i in 0..97 {
            body_lines.push_str(&format!(
                "    let y{i} = Array.map (\\x -> x + {i}) xs\n    let s{i} = Array.sum y{i}\n"
            ));
        }
        let sum_expr = (0..97)
            .map(|i| format!("s{i}"))
            .collect::<Vec<_>>()
            .join(" + ");
        let source = format!(
            "def total :: ref [i64] -> i64 = \\xs ->\n{body_lines}    {sum_expr}\n\ntest \"PR91 let-pairs 97\" =\n    let xs = Array.init 5 (\\i -> i)\n    Test.equal (ref 24250i64) (ref (total (ref xs)))\n"
        );
        let ir = emit_test_ir(&source, false, llvm::Allocator::System, false);
        let body = fn_body(&ir, "total");
        assert!(
            !body.contains("@tz.alloc(") && !body.contains("@tz.fn.Array.sum"),
            "let-pairs 97: expected 0 @tz.alloc( and no Array.sum calls in total:\n{body}"
        );
        run_all_modes(&source);
    }

    // 3) 97 `Array.sum (Array.map ... xs)` terms joined by `+` in one expression.
    {
        let expr = (0..97)
            .map(|i| format!("Array.sum (Array.map (\\x -> x + {i}) xs)"))
            .collect::<Vec<_>>()
            .join(" + ");
        let source = format!(
            "def total :: ref [i64] -> i64 = \\xs ->\n    {expr}\n\ntest \"PR91 sum-expr 97\" =\n    let xs = Array.init 5 (\\i -> i)\n    Test.equal (ref 24250i64) (ref (total (ref xs)))\n"
        );
        let ir = emit_test_ir(&source, false, llvm::Allocator::System, false);
        let body = fn_body(&ir, "total");
        assert!(
            !body.contains("@tz.alloc(") && !body.contains("@tz.fn.Array.sum"),
            "sum-expr 97: expected 0 @tz.alloc( and no Array.sum calls in total:\n{body}"
        );
        run_all_modes(&source);
    }

    // 4) 60 pipelines in `then` branch + 60 pipelines in `else` branch of an `if`.
    {
        let then_lines: String = (0..60)
            .map(|i| format!("        s = s + Array.sum (Array.map (\\x -> x + {i}) xs)\n"))
            .collect();
        let else_lines: String = (60..120)
            .map(|i| format!("        s = s + Array.sum (Array.map (\\x -> x + {i}) xs)\n"))
            .collect();
        let source = format!(
            "def total :: bool -> ref [i64] -> i64 = \\flag xs ->\n    let mut s = 0\n    if flag then\n{then_lines}        s\n    else\n{else_lines}        s\n\ntest \"PR91 if-branches 60+60\" =\n    let xs = Array.init 5 (\\i -> i)\n    Test.equal (ref 9450i64) (ref (total true (ref xs)))\n    Test.equal (ref 27450i64) (ref (total false (ref xs)))\n"
        );
        let ir = emit_test_ir(&source, false, llvm::Allocator::System, false);
        let body = fn_body(&ir, "total");
        assert!(
            !body.contains("@tz.alloc(") && !body.contains("@tz.fn.Array.sum"),
            "if-branches 60+60: expected 0 @tz.alloc( and no Array.sum calls in total:\n{body}"
        );
        run_all_modes(&source);
    }
}

#[test]
fn ge12_fusion_checks_structural_and_interpolation_element_instances() {
    // (a) Trap order preservation: element Eq/Ord/Hash traps are seen by the effect check, so an
    // early exit runs the residual loop over the skipped elements (PS04). A missed trap would
    // make the producer silent and the runs below would return 99 instead of trapping.
    let trap_source = r#"
record Boom { x: i64 }

instance Eq<Boom> {
    fn eq a b = (10 / (1 - a.x)) == b.x
    fn ne a b = (10 / (1 - a.x)) != b.x
}

instance Ord<Boom> {
    fn lt a b = (10 / (1 - a.x)) < b.x
    fn le a b = (10 / (1 - a.x)) <= b.x
    fn gt a b = (10 / (1 - a.x)) > b.x
    fn ge a b = (10 / (1 - a.x)) >= b.x
}

instance Hash<Boom> {
    fn hash a = Hash.hash (ref (10 / (1 - a.x)))
}

@inline(never)
def boom_eq :: i64 -> i64 = \n ->
    let flags = new [bool] (n, \i -> (Boom { x: i }, 0) == (Boom { x: 0 }, 0))
    for f in flags do
        if !f then return 99
    0

@inline(never)
def boom_ord :: i64 -> i64 = \n ->
    let flags = new [bool] (n, \i -> (Boom { x: i }, 0) < (Boom { x: 0 }, 0))
    for f in flags do
        if !f then return 99
    0

@inline(never)
def boom_hash :: i64 -> i64 = \n ->
    let hashes = new [i64u] (n, \i -> Hash.hash (ref (Boom { x: i }, 0)))
    for h in hashes do
        if h == h then return 99
    0

def expect_div_zero :: Result<i64, Domain.Failure> -> unit = \res ->
    match res with
    | Result.Ok _ -> assert false
    | Result.Error err -> Test.equal (ref 1i64) (ref err.kind)

test "GE12 trapping element instances preserve trap before early exit" =
    Test.equal (ref 99i64) (ref (boom_eq 1))
    Test.equal (ref 99i64) (ref (boom_ord 1))
    Test.equal (ref 99i64) (ref (boom_hash 1))
    expect_div_zero (Domain.run (\() -> boom_eq 3))
    expect_div_zero (Domain.run (\() -> boom_ord 3))
    expect_div_zero (Domain.run (\() -> boom_hash 3))
"#;
    for wasm in [false, true] {
        let ir = emit_test_ir(trap_source, wasm, llvm::Allocator::System, false);
        for name in ["boom_eq", "boom_ord", "boom_hash"] {
            let body = fn_body(&ir, name);
            assert!(
                !body.contains("@tz.alloc("),
                "wasm={wasm} {name} must fuse with a residual loop over the trapping element instance:\n{body}"
            );
        }
    }
    run_native_modes(trap_source);

    // (b) Side-effect order preservation: element Display/Format/Eq/Hash using Atomic must block fusion.
    let side_effect_source = r#"
def bump :: ref Atomic<i64> -> i64 = \counter -> Atomic.fetch_add counter 1i64

record Logged {r} { counter: ref {r} Atomic<i64>, id: i64 }

instance Display<Logged> {
    fn display a = str (bump a.counter + a.id)
}

instance Format<Logged> {
    fn format a _spec = str (bump a.counter + a.id)
}

instance Eq<Logged> {
    fn eq a b = (bump a.counter + a.id) == b.id
    fn ne a b = (bump a.counter + a.id) != b.id
}

instance Hash<Logged> {
    fn hash a = Hash.hash (ref (bump a.counter + a.id))
}

@inline(never)
def logged_interp_order :: ref Atomic<i64> -> i64 -> i64 = \counter n ->
    let lens = new [i64] (n, \i -> ($"{Logged { counter: counter, id: i }}").length)
    let snap = Atomic.load counter
    let mut acc = 0
    for len in lens do
        acc = acc + len
    snap * 1000 + acc

@inline(never)
def logged_format_order :: ref Atomic<i64> -> i64 -> i64 = \counter n ->
    let lens = new [i64] (n, \i -> ($"{Logged { counter: counter, id: i }:>5}").length)
    let snap = Atomic.load counter
    let mut acc = 0
    for len in lens do
        acc = acc + len
    snap * 1000 + acc

@inline(never)
def logged_display_order :: ref Atomic<i64> -> i64 -> i64 = \counter n ->
    let lens = new [i64] (n, \i -> (Display.display (ref (Logged { counter: counter, id: i }, "tag"))).length)
    let snap = Atomic.load counter
    let mut acc = 0
    for len in lens do
        acc = acc + len
    snap * 1000 + acc

@inline(never)
def logged_eq_order :: ref Atomic<i64> -> i64 -> i64 = \counter n ->
    let flags = new [bool] (n, \i -> (Logged { counter: counter, id: i }, 0) == (Logged { counter: counter, id: 0 }, 0))
    let snap = Atomic.load counter
    let mut acc = 0
    for f in flags do
        if f then acc = acc + 1
    snap * 1000 + acc

@inline(never)
def logged_hash_order :: ref Atomic<i64> -> i64 -> i64 = \counter n ->
    let hashes = new [i64u] (n, \i -> Hash.hash (ref (Logged { counter: counter, id: i }, 0)))
    let snap = Atomic.load counter
    let mut acc = 0i64u
    for h in hashes do
        acc = acc + h
    snap * 1000 + (if acc != 0i64u then 1 else 0)

@inline(never)
def logged_interp_no_fuse :: ref Atomic<i64> -> i64 -> i64 = \counter n ->
    let lens = new [i64] (n, \i -> ($"{Logged { counter: counter, id: i }}").length)
    let mut acc = 0
    for len in lens do
        acc = acc + len
    acc

@inline(never)
def logged_format_no_fuse :: ref Atomic<i64> -> i64 -> i64 = \counter n ->
    let lens = new [i64] (n, \i -> ($"{Logged { counter: counter, id: i }:>5}").length)
    let mut acc = 0
    for len in lens do
        acc = acc + len
    acc

@inline(never)
def logged_display_no_fuse :: ref Atomic<i64> -> i64 -> i64 = \counter n ->
    let lens = new [i64] (n, \i -> (Display.display (ref (Logged { counter: counter, id: i }, "tag"))).length)
    let mut acc = 0
    for len in lens do
        acc = acc + len
    acc

@inline(never)
def logged_eq_no_fuse :: ref Atomic<i64> -> i64 -> i64 = \counter n ->
    let flags = new [bool] (n, \i -> (Logged { counter: counter, id: i }, 0) == (Logged { counter: counter, id: 0 }, 0))
    let mut acc = 0
    for f in flags do
        if f then acc = acc + 1
    acc

@inline(never)
def logged_hash_no_fuse :: ref Atomic<i64> -> i64 -> i64u = \counter n ->
    let hashes = new [i64u] (n, \i -> Hash.hash (ref (Logged { counter: counter, id: i }, 0)))
    let mut acc = 0i64u
    for h in hashes do
        acc = acc + h
    acc

test "GE12 side-effecting element instances preserve producer completion before between_bindings" =
    let c1 = Atomic.create 0i64
    let r1 = logged_interp_order (ref c1) 4
    Test.equal (ref 4i64) (ref (r1 / 1000))
    Test.equal (ref 4i64) (ref (Atomic.load (ref c1)))

    let c2 = Atomic.create 0i64
    let r2 = logged_format_order (ref c2) 4
    Test.equal (ref 4i64) (ref (r2 / 1000))
    Test.equal (ref 4i64) (ref (Atomic.load (ref c2)))

    let c3 = Atomic.create 0i64
    let r3 = logged_display_order (ref c3) 4
    Test.equal (ref 4i64) (ref (r3 / 1000))
    Test.equal (ref 4i64) (ref (Atomic.load (ref c3)))

    let c4 = Atomic.create 0i64
    let r4 = logged_eq_order (ref c4) 4
    Test.equal (ref 4i64) (ref (r4 / 1000))
    Test.equal (ref 4i64) (ref (Atomic.load (ref c4)))

    let c5 = Atomic.create 0i64
    let r5 = logged_hash_order (ref c5) 4
    Test.equal (ref 4i64) (ref (r5 / 1000))
    Test.equal (ref 4i64) (ref (Atomic.load (ref c5)))

    let c6 = Atomic.create 0i64
    assert (logged_interp_no_fuse (ref c6) 3 > 0)
    Test.equal (ref 3i64) (ref (Atomic.load (ref c6)))

    let c7 = Atomic.create 0i64
    assert (logged_format_no_fuse (ref c7) 3 > 0)
    Test.equal (ref 3i64) (ref (Atomic.load (ref c7)))

    let c8 = Atomic.create 0i64
    assert (logged_display_no_fuse (ref c8) 3 > 0)
    Test.equal (ref 3i64) (ref (Atomic.load (ref c8)))

    let c9 = Atomic.create 0i64
    Test.equal (ref 1i64) (ref (logged_eq_no_fuse (ref c9) 3))
    Test.equal (ref 3i64) (ref (Atomic.load (ref c9)))

    let c10 = Atomic.create 0i64
    let _ = logged_hash_no_fuse (ref c10) 3
    Test.equal (ref 3i64) (ref (Atomic.load (ref c10)))
"#;
    for wasm in [false, true] {
        let ir = emit_test_ir(side_effect_source, wasm, llvm::Allocator::System, false);
        for name in [
            "logged_interp_no_fuse",
            "logged_format_no_fuse",
            "logged_display_no_fuse",
            "logged_eq_no_fuse",
            "logged_hash_no_fuse",
        ] {
            let body = fn_body(&ir, name);
            assert!(
                body.contains("@tz.alloc("),
                "wasm={wasm} {name} must NOT fuse over Atomic element instance:\n{body}"
            );
        }
    }
    run_all_modes(side_effect_source);

    // (c) Non-regression: pure, non-trapping element instances still fuse.
    let pure_source = r#"
record Clean { x: i64 }

instance Eq<Clean> {
    fn eq a b = a.x == b.x
    fn ne a b = a.x != b.x
}

instance Ord<Clean> {
    fn lt a b = a.x < b.x
    fn le a b = a.x <= b.x
    fn gt a b = a.x > b.x
    fn ge a b = a.x >= b.x
}

instance Hash<Clean> {
    fn hash a = Hash.hash (ref a.x)
}

instance Display<Clean> {
    fn display a = str a.x
}

instance Format<Clean> {
    fn format a _spec = str a.x
}

@inline(never)
def clean_eq_fuse :: i64 -> i64 = \n ->
    let flags = new [bool] (n, \i -> (Clean { x: i }, i) == (Clean { x: 0 }, 0))
    let mut acc = 0
    for f in flags do
        if f then acc = acc + 1
    acc

@inline(never)
def clean_ord_fuse :: i64 -> i64 = \n ->
    let flags = new [bool] (n, \i -> (Clean { x: i }, i) < (Clean { x: 2 }, 0))
    let mut acc = 0
    for f in flags do
        if f then acc = acc + 1
    acc

@inline(never)
def clean_hash_fuse :: i64 -> i64u = \n ->
    let hashes = new [i64u] (n, \i -> Hash.hash (ref (Clean { x: i }, i)))
    let mut acc = 0i64u
    for h in hashes do
        acc = acc + h
    acc

@inline(never)
def clean_interp_fuse :: i64 -> i64 = \n ->
    let lens = new [i64] (n, \i -> ($"{Clean { x: i }}").length)
    let mut acc = 0
    for len in lens do
        acc = acc + len
    acc

@inline(never)
def clean_format_fuse :: i64 -> i64 = \n ->
    let lens = new [i64] (n, \i -> ($"{Clean { x: i }:>5}").length)
    let mut acc = 0
    for len in lens do
        acc = acc + len
    acc

@inline(never)
def clean_display_fuse :: i64 -> i64 = \n ->
    let lens = new [i64] (n, \i -> (Display.display (ref (Clean { x: i }, "ok"))).length)
    let mut acc = 0
    for len in lens do
        acc = acc + len
    acc

test "GE12 pure element instances keep fusion" =
    Test.equal (ref 1i64) (ref (clean_eq_fuse 4))
    Test.equal (ref 2i64) (ref (clean_ord_fuse 4))
    assert (clean_hash_fuse 4 != 0i64u)
    Test.equal (ref 4i64) (ref (clean_interp_fuse 4))
    Test.equal (ref 4i64) (ref (clean_format_fuse 4))
    Test.equal (ref "(0, \"ok\")") (ref (Display.display (ref (Clean { x: 0 }, "ok"))))
    Test.equal (ref 36i64) (ref (clean_display_fuse 4))
"#;
    for wasm in [false, true] {
        let ir = emit_test_ir(pure_source, wasm, llvm::Allocator::System, false);
        for name in [
            "clean_eq_fuse",
            "clean_ord_fuse",
            "clean_hash_fuse",
            "clean_interp_fuse",
            "clean_format_fuse",
            "clean_display_fuse",
        ] {
            let body = fn_body(&ir, name);
            assert_eq!(
                body.matches("@tz.alloc(").count(),
                0,
                "wasm={wasm} {name} should fuse without allocating intermediate array:\n{body}"
            );
        }
    }
    run_all_modes(pure_source);
}

/// PS08 (FP-D01, FP-D02, FP-D03, FP-D04, FP-D06, FP-D07, FP-D10, FP-D13, FP-K02):
/// - Silent bounded producers fuse with trapping/allocating terminal consumers while preserving
///   producer-before-consumer trap ordering when the producer can trap and keeping `WasmHeapFits`
///   before the loop on `wasm32`.
/// - Multi-stage builders (`map |> filter`, `filter |> map`, `map |> filter |> map`, 3x `map`,
///   `map |> scan`, `map |> partition`, `map |> unzip`), outer-declared accumulators, builder
///   `.length`/`Array.len` counting (`filter |> len`, `String.chars |> filter |> len`),
///   `Array.collect` over literals/`Array.init`, local closure `Array.init`, and non-`Copy`
///   (`string`) intermediates fuse with zero intermediate array allocations and zero leaks on
///   normal runs and mid-loop traps.
#[test]
fn ps08_silent_consumer_builders_collect_and_non_copy_fusion() {
    let source = r#"
@inline(never)
def silent_trap_fold :: ref [i64] -> ref [i64] -> i64 = \table xs ->
    xs |> Array.map (\v -> v * 3 + 1) |> Array.fold (\acc v -> acc + table[v & 7]) 0

@inline(never)
def silent_alloc_fold :: ref [i64] -> i64 = \xs ->
    xs |> Array.map (\v -> v * 3 + 1) |> Array.fold (\acc v -> acc + (str v).length) 0

@inline(never)
def both_trap_order :: ref [i64] -> ref [i64] -> i64 = \table xs ->
    xs |> Array.map (\v -> 100 / v) |> Array.fold (\acc v -> acc + table[v]) 0

@inline(never)
def acc_first :: ref [i64] -> i64 = \xs ->
    let mut total = 0
    let ys = Array.map (\v -> v * 3 + 1) xs
    for y in ys do total = total + y
    total

@inline(never)
def for_call :: ref [i64] -> i64 = \xs ->
    let mut total = 0
    for y in Array.map (\v -> v * 3 + 1) xs do total = total + y
    total

@inline(never)
def filter_len :: ref [i64] -> i64 = \xs ->
    xs |> Array.filter (\v -> (v & 1) == 0) |> Array.len

@inline(never)
def chars_filter_len :: ref string -> i64 = \s ->
    String.chars s |> Array.filter (\c -> c != ' ') |> Array.len

@inline(never)
def map_filter :: ref [i64] -> [i64] = \xs ->
    xs |> Array.map (\v -> v * 3 + 1) |> Array.filter (\y -> (y & 2) == 0)

@inline(never)
def map_filter_map :: ref [i64] -> [i64] = \xs ->
    xs |> Array.map (\v -> v + 1) |> Array.filter (\v -> (v & 1) == 0) |> Array.map (\v -> v * 3)

@inline(never)
def three_maps :: ref [i64] -> [i64] = \xs ->
    xs |> Array.map (\v -> v * 3) |> Array.map (\v -> (v + 1) ^ 5) |> Array.map (\v -> v + 7)

@inline(never)
def collect_lit_sum :: ref [i64] -> i64 = \xs ->
    xs |> Array.collect (\v -> [v, v + 1]) |> Array.sum

@inline(never)
def collect_init_sum :: ref [i64] -> i64 = \xs ->
    xs |> Array.collect (\v -> Array.init 4 (\i -> v + i)) |> Array.sum

@inline(never)
def init_local_sum :: own i64 -> i64 = \n ->
    let f = \i -> i * 3 + 1
    Array.init n f |> Array.sum

@inline(never)
def map_scan :: ref [i64] -> [i64] = \xs ->
    xs |> Array.map (\v -> v * 2) |> Array.scan (\acc v -> acc + v) 0

@inline(never)
def map_partition :: ref [i64] -> ([i64] * [i64]) = \xs ->
    xs |> Array.map (\v -> v * 3 + 1) |> Array.partition (\v -> (v & 1) == 0)

@inline(never)
def map_unzip :: ref [i64] -> ([i64] * [i64]) = \xs ->
    xs |> Array.map (\v -> (v, v * 2)) |> Array.unzip

@inline(never)
def string_map_foldr :: ref [i64] -> i64 = \xs ->
    xs |> Array.map (\v -> $"long-heap-item-{v}-payload") |> Array.foldr (\acc s -> acc + s.length) 0

@inline(never)
def string_map_mapr :: ref [i64] -> [string] = \xs ->
    xs |> Array.map (\v -> $"long-heap-item-{v}-payload") |> Array.mapr (\s -> $"{s}!")

@inline(never)
def string_map_mapr_trap :: ref [i64] -> [string] = \xs ->
    xs
    |> Array.map (\v -> $"long-heap-item-{v}-payload")
    |> Array.mapr (\s -> if s == "long-heap-item-2-payload" then $"{100 / 0}" else $"{s}!")

test "PS08 runtime semantics, trap ordering, and leak-free drops" =
    let table = [10, 20, 30, 40, 50, 60, 70, 80]
    let xs = [0, 1, 2, 3]
    Test.equal (ref 180i64) (ref (silent_trap_fold (ref table) (ref xs)))
    Test.equal (ref 5i64) (ref (silent_alloc_fold (ref xs)))
    Test.equal (ref 22i64) (ref (acc_first (ref xs)))
    Test.equal (ref 22i64) (ref (for_call (ref xs)))
    Test.equal (ref 2i64) (ref (filter_len (ref xs)))
    Test.equal (ref 4i64) (ref (chars_filter_len "a b c d "))
    Test.equal (ref [1i64, 4i64]) (ref (map_filter (ref xs)))
    Test.equal (ref [6i64, 12i64]) (ref (map_filter_map (ref xs)))
    Test.equal (ref [11i64, 8i64, 9i64, 22i64]) (ref (three_maps (ref xs)))
    Test.equal (ref 16i64) (ref (collect_lit_sum (ref xs)))
    Test.equal (ref 48i64) (ref (collect_init_sum (ref xs)))
    Test.equal (ref 22i64) (ref (init_local_sum 4))
    Test.equal (ref [0i64, 0i64, 2i64, 6i64, 12i64]) (ref (map_scan (ref xs)))
    let (evens, odds) = map_partition (ref xs)
    Test.equal (ref [4i64, 10i64]) (ref evens)
    Test.equal (ref [1i64, 7i64]) (ref odds)
    let (ls, rs) = map_unzip (ref xs)
    Test.equal (ref [0i64, 1i64, 2i64, 3i64]) (ref ls)
    Test.equal (ref [0i64, 2i64, 4i64, 6i64]) (ref rs)

    // Trapping producer + trapping consumer MUST keep producer's trap first (`100 / 0` before `table[100]`).
    let bad = [1, 0]
    match Domain.run (\() -> both_trap_order (ref table) (ref bad)) with
    | Result.Ok _ -> assert false
    | Result.Error failure -> assert (String.contains "division by zero" failure.message)

    // Non-Copy string fusion: verify exact output on normal execution.
    let total_len = string_map_foldr (ref xs)
    let mapped = string_map_mapr (ref xs)
    Test.equal (ref 96i64) (ref total_len)
    Test.equal (ref 4i64) (ref mapped.length)
    Test.equal (ref "long-heap-item-0-payload!") (ref mapped[0])
    Test.equal (ref "long-heap-item-3-payload!") (ref mapped[3])

    // Mid-loop trap in non-Copy fused builder: Domain.run catches the trap cleanly with no double-free.
    match Domain.run (\() -> string_map_mapr_trap (ref xs)) with
    | Result.Ok _ -> assert false
    | Result.Error failure -> assert (String.contains "division by zero" failure.message)
"#;
    let counting_leak_source = r#"
@inline(never)
def string_map_foldr :: ref [i64] -> i64 = \xs ->
    xs |> Array.map (\v -> $"long-heap-item-{v}-payload") |> Array.foldr (\acc s -> acc + s.length) 0

@inline(never)
def string_map_mapr :: ref [i64] -> [string] = \xs ->
    xs |> Array.map (\v -> $"long-heap-item-{v}-payload") |> Array.mapr (\s -> $"{s}!")

def run_string_fusion :: ref [i64] -> i64 = \xs ->
    let total_len = string_map_foldr xs
    let mapped = string_map_mapr xs
    total_len + mapped.length

test "PS08 non-Copy string fusion has zero leaks" =
    let xs = [0, 1, 2, 3, 4, 5, 6, 7]
    let before = Alloc.snapshot ()
    let r = run_string_fusion (ref xs)
    let used = Alloc.since before
    Test.equal (ref 200i64) (ref r)
    assert (used.allocs > 0 && used.allocs == used.frees)
"#;
    let native_ir = emit_test_ir(source, false, llvm::Allocator::Counting, false);
    for name in [
        "silent_trap_fold",
        "silent_alloc_fold",
        "acc_first",
        "for_call",
        "filter_len",
        "chars_filter_len",
        "map_filter",
        "map_filter_map",
        "three_maps",
        "collect_lit_sum",
        "collect_init_sum",
        "init_local_sum",
        "map_scan",
        "map_partition",
        "map_unzip",
        "string_map_foldr",
        "string_map_mapr",
        "string_map_mapr_trap",
    ] {
        let body = fn_body(&native_ir, name);
        assert_eq!(
            body.matches("@tz.alloc(").count(),
            0,
            "{name} must fuse with 0 @tz.alloc( intermediate calls:\n{body}"
        );
    }
    for name in [
        "filter_len",
        "chars_filter_len",
        "collect_lit_sum",
        "collect_init_sum",
    ] {
        let body = fn_body(&native_ir, name);
        assert!(
            !body.contains("Vec.push_mut") && !body.contains("Vec.empty"),
            "{name} must eliminate Vec builder completely:\n{body}"
        );
    }
    // Trapping producer + trapping consumer MUST NOT fuse.
    let both_trap_body = fn_body(&native_ir, "both_trap_order");
    assert!(
        both_trap_body.contains("@tz.alloc(") || both_trap_body.contains("@tz.fn.Array.map"),
        "trapping producer + trapping consumer must NOT fuse:\n{both_trap_body}"
    );
    // On wasm32, silent-producer + trapping/allocating consumers MUST keep `WasmHeapFits` before loop.
    let wasm_ir = emit_test_ir(source, true, llvm::Allocator::System, false);
    for name in [
        "silent_trap_fold",
        "silent_alloc_fold",
        "map_filter",
        "map_scan",
    ] {
        let body = fn_body(&wasm_ir, name);
        assert!(
            body.contains("$wasm.__heap_fits"),
            "wasm32 {name} must keep pre-loop WasmHeapFits:\n{body}"
        );
    }
    run_native_modes(source);
    run_all_modes(counting_leak_source);
}

#[test]
fn ps09_horizontal_reduction_partition_pairwise_filter_and_inplace_reuse() {
    let source = r#"
record Pt { x: i64, y: i64 }

@inline(never)
def fused_map_max_i64 :: ref [i64] -> i64 = \xs ->
    xs |> Array.map (\v -> v * 3 + 1) |> Array.max

@inline(never)
def fused_map_min_i64 :: ref [i64] -> i64 = \xs ->
    xs |> Array.map (\v -> v * 3 + 1) |> Array.min

@inline(never)
def fused_map_max_u64 :: ref [i64u] -> i64u = \xs ->
    xs |> Array.map (\v -> v + 1ul) |> Array.max

@inline(never)
def fused_map_reduce_i64 :: ref [i64] -> i64 = \xs ->
    xs |> Array.map (\v -> v * 2) |> Array.reduce (\a b -> a + b)

@inline(never)
def fused_filter_max_i64 :: ref [i64] -> i64 = \xs ->
    xs |> Array.filter (\v -> (v & 1) == 0) |> Array.max

@inline(never)
def horiz_three_passes :: ref [i64] -> i64 = \xs ->
    (Array.min xs) ^ (Array.max xs) ^ (Array.sum xs)

@inline(never)
def fused_partition_sums :: ref [Pt] -> i64 = \ps ->
    let (evens, odds) = Array.partition (\p -> (p.y & 1) == 0) ps
    Array.sum_by (\p -> p.x) (ref evens) - Array.sum_by (\p -> p.x) (ref odds)

@inline(never)
def fused_pairwise_fold :: ref [Pt] -> i64 = \ps ->
    Array.pairwise ps |> Array.fold (\acc (a, b) -> acc + Int.abs (b.x - a.x)) 0

@inline(never)
def two_pass_filter_map :: ref [i64] -> [i64] = \xs ->
    xs |> Array.filter (\v -> (v & 1) == 0) |> Array.map (\v -> v * 3 + 1)

@inline(never)
def inplace_map_i64 :: own [i64] -> [i64] = \xs ->
    Array.map (\v -> v * 3 + 1) (ref xs)

@inline(never)
def inplace_map_two_i64 :: own [i64] -> [i64] = \xs ->
    xs |> Array.map (\v -> v * 2) |> Array.map (\v -> v + 5)

@inline(never)
def inplace_mapr_string :: own [string] -> [string] = \xs ->
    Array.mapr (\s -> if s.length == 0 then "empty" else String.upper s) (ref xs)

@inline(never)
def non_last_use_map_i64 :: own [i64] -> i64 = \xs ->
    let ys = Array.map (\v -> v + 10) (ref xs)
    xs[0] * 100 + ys[0]

@inline(never)
def float_order_sum :: ref [f64] -> f64 = \fs ->
    fs |> Array.map (\x -> x) |> Array.sum

@inline(never)
def float_min_val :: ref [f64] -> f64 = \fs ->
    Array.min fs

@inline(never)
def float_max_val :: ref [f64] -> f64 = \fs ->
    Array.max fs

@inline(never)
def sort_owned_i64 :: own [i64] -> [i64] = \xs ->
    Array.sort (ref xs)

test "PS09 fused min/max/reduce, horizontal stats3, partition, pairwise, 2-pass filter, inplace map, and numeric boundaries" =
    let xs = [-5il, 3il, -9il, 12il, 4il]
    Test.equal (ref 37il) (ref (fused_map_max_i64 (ref xs)))
    Test.equal (ref -26il) (ref (fused_map_min_i64 (ref xs)))
    Test.equal (ref 10il) (ref (fused_map_reduce_i64 (ref xs)))
    Test.equal (ref 12il) (ref (fused_filter_max_i64 (ref xs)))
    Test.equal (ref ((-9il) ^ 12il ^ 5il)) (ref (horiz_three_passes (ref xs)))
    let single = [42il]
    Test.equal (ref (42il ^ 42il ^ 42il)) (ref (horiz_three_passes (ref single)))

    // Signed/unsigned integer extrema.
    let min_i64 = -9223372036854775807il - 1il
    let max_i64 = 9223372036854775807il
    let extrema_i = [min_i64, 0il, max_i64]
    Test.equal (ref min_i64) (ref (Array.min (ref extrema_i)))
    Test.equal (ref max_i64) (ref (Array.max (ref extrema_i)))
    let extrema_u = [0ul, 10ul, 18446744073709551614ul]
    Test.equal (ref 18446744073709551615ul) (ref (fused_map_max_u64 (ref extrema_u)))

    // Float rounding order (must not reassociate), NaN, and -0.0 preservation.
    let non_assoc = [1.0e16, 1.0, -1.0e16]
    Test.equal (ref 0.0) (ref (float_order_sum (ref non_assoc)))
    let nan_val = 0.0 / 0.0
    let with_nan = [1.0, nan_val, -2.0]
    Test.equal (ref -2.0) (ref (float_min_val (ref with_nan)))
    Test.equal (ref 1.0) (ref (float_max_val (ref with_nan)))
    let lead_nan = [nan_val, 1.0, 2.0]
    Test.equal (ref true) (ref (Math.is_nan (float_min_val (ref lead_nan))))
    Test.equal (ref true) (ref (Math.is_nan (float_max_val (ref lead_nan))))
    let neg_zero = -0.0
    let zeros = [neg_zero, 0.0]
    Test.equal (ref true) (ref (1.0 / float_min_val (ref zeros) < 0.0))

    // Partition & pairwise.
    let pts = [Pt { x: 10, y: 2 }, Pt { x: 3, y: 1 }, Pt { x: 7, y: 4 }, Pt { x: 5, y: 3 }]
    Test.equal (ref 9il) (ref (fused_partition_sums (ref pts)))
    Test.equal (ref 13il) (ref (fused_pairwise_fold (ref pts)))
    let empty_pts: [Pt] = []
    let one_pt = [Pt { x: 5, y: 1 }]
    Test.equal (ref 0il) (ref (fused_pairwise_fold (ref empty_pts)))
    Test.equal (ref 0il) (ref (fused_pairwise_fold (ref one_pt)))

    // Standalone 2-pass filter-map.
    let fm = two_pass_filter_map (ref [1il, 2il, 3il, 4il, 5il, 6il])
    Test.equal (ref 3il) (ref fm.length)
    Test.equal (ref 7il) (ref fm[0])
    Test.equal (ref 13il) (ref fm[1])
    Test.equal (ref 19il) (ref fm[2])

    // Owned array in-place buffer reuse (i64, fused map|>map, string, non-last-use, sort).
    let a = inplace_map_i64 [1il, 2il, 3il]
    Test.equal (ref 4il) (ref a[0])
    Test.equal (ref 10il) (ref a[2])
    let b = inplace_map_two_i64 [10il, 20il, 30il]
    Test.equal (ref 25il) (ref b[0])
    Test.equal (ref 65il) (ref b[2])
    let cs = inplace_mapr_string ["", "hello", "tsuzuri"]
    Test.equal (ref "empty") (ref cs[0])
    Test.equal (ref "HELLO") (ref cs[1])
    Test.equal (ref "TSUZURI") (ref cs[2])
    Test.equal (ref 111il) (ref (non_last_use_map_i64 [1il, 2il]))
    let sorted = sort_owned_i64 [4il, 1il, 3il, 2il]
    Test.equal (ref 1il) (ref sorted[0])
    Test.equal (ref 4il) (ref sorted[3])
"#;

    let native_ir = emit_test_ir(source, false, llvm::Allocator::Counting, false);
    // FP-D19 + FP-D08 + FP-D20 checks.
    for (name, intrinsic) in [
        ("fused_map_max_i64", "@llvm.smax.i64"),
        ("fused_map_min_i64", "@llvm.smin.i64"),
        ("fused_map_max_u64", "@llvm.umax.i64"),
        ("fused_filter_max_i64", "@llvm.smax.i64"),
    ] {
        let body = fn_body(&native_ir, name);
        assert!(
            body.contains(intrinsic),
            "{name} must emit {intrinsic}:\n{body}"
        );
        assert_eq!(
            body.matches("@tz.alloc(").count(),
            0,
            "{name} must have 0 @tz.alloc(:\n{body}"
        );
    }
    let reduce_body = fn_body(&native_ir, "fused_map_reduce_i64");
    assert_eq!(
        reduce_body.matches("@tz.alloc(").count(),
        0,
        "fused_map_reduce_i64 must fuse with 0 @tz.alloc(:\n{reduce_body}"
    );
    assert!(
        reduce_body.contains("add nuw nsw i64"),
        "fused_map_reduce_i64 must emit nuw nsw induction increment:\n{reduce_body}"
    );

    // FP-D15 horizontal fusion check.
    let horiz_body = fn_body(&native_ir, "horiz_three_passes");
    assert!(
        horiz_body.contains("@llvm.smin.i64")
            && horiz_body.contains("@llvm.smax.i64")
            && !horiz_body.contains("@tz.fn.Array.min")
            && !horiz_body.contains("@tz.fn.Array.max")
            && !horiz_body.contains("@tz.fn.Array.sum"),
        "horiz_three_passes must fuse into one loop with smin/smax intrinsics:\n{horiz_body}"
    );

    // FP-D11 partition fusion & 2-pass filter checks.
    let part_body = fn_body(&native_ir, "fused_partition_sums");
    assert!(
        !part_body.contains("@tz.alloc(") && !part_body.contains("Vec.with_cap"),
        "fused_partition_sums must fuse with 0 allocations:\n{part_body}"
    );
    let pair_body = fn_body(&native_ir, "fused_pairwise_fold");
    assert!(
        !pair_body.contains("@tz.alloc("),
        "fused_pairwise_fold must fuse with 0 allocations:\n{pair_body}"
    );
    let filter_body = fn_body(&native_ir, "two_pass_filter_map");
    assert!(
        filter_body.contains("Vec.with_cap")
            && filter_body.contains("Vec.__push_within")
            && filter_body.contains("Vec.__into_array")
            && !filter_body.contains("Vec.push_mut"),
        "two_pass_filter_map must lower to exact-size 2-pass:\n{filter_body}"
    );

    // FP-D17 in-place owned array reuse checks (0 array allocations).
    for name in [
        "inplace_map_i64",
        "inplace_map_two_i64",
        "inplace_mapr_string",
    ] {
        let body = fn_body(&native_ir, name);
        assert_eq!(
            body.matches("@tz.alloc(").count(),
            0,
            "{name} must reuse owned buffer with 0 @tz.alloc(:\n{body}"
        );
        assert!(
            !body.contains("Vec.with_cap"),
            "{name} must not allocate a fresh Vec:\n{body}"
        );
    }

    // Float min/max must never emit integer intrinsics or branchless select.
    for name in ["float_min_val", "float_max_val"] {
        let body = fn_body(&native_ir, name);
        assert!(
            !body.contains("@llvm.smin")
                && !body.contains("@llvm.smax")
                && !body.contains("select i1"),
            "{name} must preserve IEEE-754 float branch semantics:\n{body}"
        );
    }

    // Verify semantics at -O0 and -O3 across both Native and Wasm32 (with Counting allocator).
    run_all_modes(source);

    // Drop safety on FP-D17 owned array `Src -> Dst` in-place conversion (same layout, user `Drop`
    // on both `Src` and `Dst`): every `Src` element drops once as `Src`, every `Dst` element drops
    // once as `Dst`, 0 array allocations, 0 leaks, 0 double-drops.
    let split_drop_source = r#"
record Src { id: i64, counter: Arc<Atomic<i64>> }
record Dst { id: i64, counter: Arc<Atomic<i64>> }

instance Drop<Src> {
    fn drop s =
        let _ = Atomic.fetch_add (Arc.get (ref s.counter)) 1il
        ()
}

instance Drop<Dst> {
    fn drop d =
        let _ = Atomic.fetch_add (Arc.get (ref d.counter)) 1il
        ()
}

@inline(never)
def convert_inplace :: own [Src] -> own Arc<Atomic<i64>> -> [Dst] = \xs dst_cnt ->
    Array.mapr (\s -> Dst { id: s.id + 100, counter: Arc.share (ref dst_cnt) }) (ref xs)

test "PS09 FP-D17 Src->Dst inplace map drops every Src and Dst once with 0 array allocs" =
    let src_drops = Arc.new (Atomic.create 0il)
    let dst_drops = Arc.new (Atomic.create 0il)
    let xs = [
        Src { id: 0, counter: Arc.share (ref src_drops) },
        Src { id: 1, counter: Arc.share (ref src_drops) },
        Src { id: 2, counter: Arc.share (ref src_drops) },
        Src { id: 3, counter: Arc.share (ref src_drops) },
        Src { id: 4, counter: Arc.share (ref src_drops) },
    ]
    let ys = convert_inplace xs (Arc.share (ref dst_drops))
    Test.equal (ref 5il) (ref ys.length)
    Test.equal (ref 100il) (ref ys[0].id)
    Test.equal (ref 104il) (ref ys[4].id)
    Test.equal (ref 5il) (ref (Atomic.load (Arc.get (ref src_drops))))
    Test.equal (ref 0il) (ref (Atomic.load (Arc.get (ref dst_drops))))
"#;
    let split_ir = emit_test_ir(split_drop_source, false, llvm::Allocator::Counting, false);
    let split_body = fn_body(&split_ir, "convert_inplace");
    assert_eq!(
        split_body.matches("@tz.alloc(").count(),
        0,
        "convert_inplace must reuse xs buffer in place with 0 @tz.alloc(:\n{split_body}"
    );
    run_all_modes(split_drop_source);

    // Mid-loop trap during FP-D17 `Src -> Dst` in-place conversion must trap identically at -O0/-O3
    // across Native and Wasm32.
    let split_trap_source = r#"
record Src { id: i64, tag: i64 }
record Dst { id: i64, tag: i64 }

@inline(never)
def convert_or_trap :: own [Src] -> [Dst] = \xs ->
    Array.mapr (\s ->
        assert (s.id != 2)
        Dst { id: s.id + 100, tag: s.tag }
    ) (ref xs)

test "PS09 FP-D17 mid-loop trap preserves trap behavior" =
    let xs = [Src { id: 0, tag: 1 }, Src { id: 1, tag: 2 }, Src { id: 2, tag: 3 }]
    let ys = convert_or_trap xs
    Test.equal (ref 3il) (ref ys.length)
"#;
    let trap_split_ir = emit_test_ir(split_trap_source, false, llvm::Allocator::Counting, false);
    assert_eq!(
        fn_body(&trap_split_ir, "convert_or_trap")
            .matches("@tz.alloc(")
            .count(),
        0,
        "convert_or_trap must reuse xs buffer in place"
    );
    let trap_split_mod = tsuzuri::analyze_current(split_trap_source).unwrap();
    for target in [Target::Native, Target::Wasm32] {
        for optimization in [0, 3] {
            let report = run_tests(
                &trap_split_mod,
                &TestOptions {
                    target,
                    optimization,
                    ..Default::default()
                },
            )
            .unwrap_or_else(|e| panic!("{target:?} -O{optimization}: {}", e.message));
            assert_eq!(report.results.len(), 1);
            assert!(
                report.results[0].failure.is_some(),
                "convert_or_trap must trap on {target:?} -O{optimization}"
            );
        }
    }

    // Empty-array traps for fused `map |> max` and `filter |> max` must still trap on empty input.
    let empty_trap_source = r#"
@inline(never)
def empty_map_max :: ref [i64] -> i64 = \xs ->
    xs |> Array.map (\v -> v + 1) |> Array.max

test "PS09 empty fused map max traps" =
    let empty: [i64] = []
    Test.equal (ref 0il) (ref (empty_map_max (ref empty)))
"#;
    let trap_module = tsuzuri::analyze_current(empty_trap_source).unwrap();
    for target in [Target::Native, Target::Wasm32] {
        for optimization in [0, 3] {
            let report = run_tests(
                &trap_module,
                &TestOptions {
                    target,
                    optimization,
                    ..Default::default()
                },
            )
            .unwrap_or_else(|e| panic!("{target:?} -O{optimization}: {}", e.message));
            assert_eq!(report.results.len(), 1);
            assert!(
                report.results[0].failure.is_some(),
                "empty fused map |> max must trap on {target:?} -O{optimization}"
            );
        }
    }
}

#[test]
fn ps11_string_chars_hoist_split_fusion_find_swar_and_join_producers() {
    let source = r#"
@inline(never)
def chars_count_upper :: ref string -> i64 = \text ->
    String.chars text |> Array.count (\c -> Char.is_upper c)

@inline(never)
def chars_filter_upper_len :: ref string -> i64 = \text ->
    let kept = String.chars text |> Array.filter (\c -> Char.is_upper c)
    kept.length

@inline(never)
def chars_sum_codes :: ref string -> i64 = \text ->
    String.chars text |> Array.fold (\acc c -> acc + (Char.to_u16 c as i64)) 0

@inline(never)
def iter_chars_count_upper :: ref string -> i64 = \text ->
    Iter.chars text |> Iter.filter (\c -> Char.is_upper (deref c)) |> Iter.count

@inline(never)
def split_mapr_filter_sum :: ref string -> ref string -> i64 = \sep text ->
    String.split sep text
        |> Array.mapr (\w -> w.length)
        |> Array.filter (\l -> l > 4)
        |> Array.sum

@inline(never)
def split_foldr_count :: ref string -> ref string -> i64 = \sep text ->
    String.split sep text |> Array.foldr (\acc w -> acc + w.length + 1) 0

@inline(never)
def split_ranges_sum :: ref string -> ref string -> i64 = \sep text ->
    Iter.split_ranges sep text
        |> Iter.map (\(a, b) -> b - a)
        |> Iter.filter (\l -> deref l > 4)
        |> Iter.fold (\acc l -> acc + l) 0

@inline(never)
def line_ranges_total :: ref string -> i64 = \text ->
    Iter.lines_ranges text |> Iter.fold (\acc r -> match r with | (a, b) -> acc + (b - a)) 0

@inline(never)
def map_concat_nums :: ref [i64] -> string = \xs ->
    Array.map (\v -> str v) xs |> String.concat

@inline(never)
def filter_map_join :: ref string -> ref [i64] -> string = \sep xs ->
    xs |> Array.filter (\v -> v % 2 == 0) |> Array.map (\v -> str v) |> String.join sep

@inline(never)
def filter_map_concat :: ref [i64] -> string = \xs ->
    xs |> Array.filter (\v -> v % 2 != 0) |> Array.map (\v -> str v) |> String.concat

@inline(never)
def iter_map_join :: ref string -> i64 -> string = \sep n ->
    Iter.range 0 n |> Iter.map (\i -> str (i * 10)) |> Iter.to_array |> String.join sep

@inline(never)
def list_map_join :: ref string -> ref [|i64|] -> string = \sep ls ->
    ls |> List.to_array |> Array.map (\v -> str (v + 1)) |> String.join sep

@inline(never)
def vec_builder_join :: ref string -> ref [i64] -> string = \sep xs ->
    let mut out: Vec<string> = Vec.empty()
    for i in 0 ..< xs.length do
        if xs[i] > 0 then Vec.push_mut (str xs[i]) out
    let parts = Vec.to_array out
    String.join sep (ref parts)

@inline(never)
def iter_map_join_observable_drop :: ref string -> i64 -> i64 = \sep n ->
    let shared = Arc.new 7il
    let copy = Arc.share (ref shared)
    let joined = Iter.range 0 n
        |> Iter.map (\i -> str (i + deref (Arc.get (ref copy))))
        |> Iter.to_array
        |> String.join sep
    joined.length * 10 + Arc.strong_count (ref shared)

test "PS11 FP-K01/K04 String.chars and Iter.chars preserve Latin-1 and UTF-16 semantics with zero allocs" =
    let ascii = "Hello WORLD 1234567890 ABCDEFGHIJKLMNOPQRSTUVWXYZ"
    let latin1 = "caf\u00e9 \u00c9CLAIR \u00ff"
    let utf16 = "\u65e5\u672c\u8a9e A\ud83d\ude00Z"
    let empty = ""

    let s0 = Alloc.snapshot ()
    let c1 = chars_count_upper (ref ascii)
    let c2 = chars_filter_upper_len (ref ascii)
    let c3 = iter_chars_count_upper (ref ascii)
    let used0 = Alloc.since s0
    Test.equal (ref used0.allocs) (ref used0.frees)
    Test.equal (ref 32il) (ref c1)
    Test.equal (ref 32il) (ref c2)
    Test.equal (ref 32il) (ref c3)

    // Latin-1 unsigned extension: 0xE9 = 233, 0xC9 = 201, 0xFF = 255.
    Test.equal (ref 5il) (ref (chars_count_upper (ref latin1)))
    let expected_latin1_sum = 99il + 97 + 102 + 233 + 32 + 201 + 67 + 76 + 65 + 73 + 82 + 32 + 255
    Test.equal (ref expected_latin1_sum) (ref (chars_sum_codes (ref latin1)))

    // UTF-16 + surrogate pair (0xD83D + 0xDE00) + empty.
    Test.equal (ref 2il) (ref (chars_count_upper (ref utf16)))
    Test.equal (ref 2il) (ref (chars_filter_upper_len (ref utf16)))
    Test.equal (ref 2il) (ref (iter_chars_count_upper (ref utf16)))
    let expected_utf16_sum = 0x65e5il + 0x672c + 0x8a9e + 32 + 65 + 0xd83d + 0xde00 + 90
    Test.equal (ref expected_utf16_sum) (ref (chars_sum_codes (ref utf16)))
    Test.equal (ref 0il) (ref (chars_count_upper (ref empty)))
    Test.equal (ref 0il) (ref (chars_sum_codes (ref empty)))

test "PS11 FP-K03/K04 String.split and Iter.split_ranges zero-alloc fast path and edge cases" =
    let long_latin1 = String.repeat 12 "Alpha beta Gamma42 delta Epsilon7 zeta eta Theta "
    let sp = " "
    let s1 = Alloc.snapshot ()
    let r_split = split_mapr_filter_sum (ref sp) (ref long_latin1)
    let r_ranges = split_ranges_sum (ref sp) (ref long_latin1)
    let r_foldr = split_foldr_count (ref sp) (ref long_latin1)
    let used1 = Alloc.since s1
    Test.equal (ref used1.allocs) (ref used1.frees)
    // Per repeat: Alpha(5) + Gamma42(7) + delta(5) + Epsilon7(8) + Theta(5) = 30 -> 12 * 30 = 360.
    Test.equal (ref 360il) (ref r_split)
    Test.equal (ref 360il) (ref r_ranges)
    Test.equal (ref (long_latin1.length + 1)) (ref r_foldr)

    // Adjacent, leading, trailing, and empty string edge cases.
    let comma = ","
    let edges = ",alpha,,beta,gamma12,"
    Test.equal (ref 12il) (ref (split_mapr_filter_sum (ref comma) (ref edges)))
    Test.equal (ref 12il) (ref (split_ranges_sum (ref comma) (ref edges)))
    Test.equal (ref (edges.length + 1)) (ref (split_foldr_count (ref comma) (ref edges)))

    let empty = ""
    Test.equal (ref 0il) (ref (split_mapr_filter_sum (ref comma) (ref empty)))
    Test.equal (ref 0il) (ref (split_ranges_sum (ref comma) (ref empty)))
    Test.equal (ref 1il) (ref (split_foldr_count (ref comma) (ref empty)))

    // Empty separator splits between code units; multi-char separator and UTF-16 stay exact.
    let abc = "abcdef"
    Test.equal (ref 0il) (ref (split_mapr_filter_sum (ref empty) (ref abc)))
    Test.equal (ref 12il) (ref (split_foldr_count (ref empty) (ref abc)))
    let multi = "::"
    let multi_text = "alpha::hi::epsilon7::"
    Test.equal (ref 13il) (ref (split_mapr_filter_sum (ref multi) (ref multi_text)))
    Test.equal (ref 13il) (ref (split_ranges_sum (ref multi) (ref multi_text)))
    let wide = "\u3042,\u3044\u3046\u3048\u304a\u304b,\ud83d\ude00\ud83d\ude00\ud83d\ude00"
    Test.equal (ref 11il) (ref (split_mapr_filter_sum (ref comma) (ref wide)))
    Test.equal (ref 11il) (ref (split_ranges_sum (ref comma) (ref wide)))

    // Iter.lines_ranges with \n and \r\n (zero allocs).
    let lines = "first\r\nsecond\nthird\r\n"
    let s2 = Alloc.snapshot ()
    let lsum = line_ranges_total (ref lines)
    let used2 = Alloc.since s2
    Test.equal (ref 0il) (ref used2.allocs)
    Test.equal (ref 16il) (ref lsum)

test "PS11 FP-K11 String.join and String.concat fuse Array, filter, Iter, and List producers" =
    let xs = [1il, 2, 3, 4, 5, 6]
    let empty_xs: [i64] = []
    let one_xs = [42il]
    let comma = ","
    let wide_sep = "\u3001"
    let empty_sep = ""

    Test.equal (ref "123456") (ref (map_concat_nums (ref xs)))
    Test.equal (ref "") (ref (map_concat_nums (ref empty_xs)))
    Test.equal (ref "2,4,6") (ref (filter_map_join (ref comma) (ref xs)))
    Test.equal (ref "2\u30014\u30016") (ref (filter_map_join (ref wide_sep) (ref xs)))
    Test.equal (ref "246") (ref (filter_map_join (ref empty_sep) (ref xs)))
    Test.equal (ref "") (ref (filter_map_join (ref comma) (ref empty_xs)))
    Test.equal (ref "42") (ref (filter_map_join (ref comma) (ref one_xs)))
    Test.equal (ref "135") (ref (filter_map_concat (ref xs)))

    Test.equal (ref "0,10,20,30") (ref (iter_map_join (ref comma) 4))
    Test.equal (ref "0") (ref (iter_map_join (ref comma) 1))
    Test.equal (ref "") (ref (iter_map_join (ref comma) 0))

    let ls = [|10il, 20, 30|]
    let empty_ls: [|i64|] = [||]
    Test.equal (ref "11,21,31") (ref (list_map_join (ref comma) (ref ls)))
    Test.equal (ref "11\u300121\u300131") (ref (list_map_join (ref wide_sep) (ref ls)))
    Test.equal (ref "") (ref (list_map_join (ref comma) (ref empty_ls)))
    let mixed = [-1il, 7, 0, 9]
    Test.equal (ref "7,9") (ref (vec_builder_join (ref comma) (ref mixed)))
    Test.equal (ref "") (ref (vec_builder_join (ref comma) (ref empty_xs)))
    // E4 soundness: an iterator closure capturing `Arc` preserves drop timing before `strong_count`.
    Test.equal (ref 51il) (ref (iter_map_join_observable_drop (ref comma) 3))
"#;

    let ir = emit_test_ir(source, false, llvm::Allocator::Counting, false);
    for name in [
        "chars_count_upper",
        "chars_filter_upper_len",
        "chars_sum_codes",
        "iter_chars_count_upper",
        "split_mapr_filter_sum",
        "split_foldr_count",
        "split_ranges_sum",
        "line_ranges_total",
    ] {
        let body = fn_body(&ir, name);
        assert!(
            !body.contains("@tz.alloc("),
            "{name} must not allocate:\n{body}"
        );
    }
    for name in ["split_mapr_filter_sum", "split_foldr_count"] {
        let body = fn_body(&ir, name);
        assert!(
            body.contains("bitcast <16 x i1>") && body.contains("@llvm.cttz.i64"),
            "{name} must fuse String.split into deferred 64-byte SIMD scan loop:\n{body}"
        );
    }
    assert!(
        !fn_body(&ir, "map_concat_nums").contains("@tz.fn.String.concat"),
        "map_concat_nums must fuse into streaming String.concat:\n{}",
        fn_body(&ir, "map_concat_nums")
    );
    for name in [
        "filter_map_join",
        "filter_map_concat",
        "iter_map_join",
        "list_map_join",
        "vec_builder_join",
    ] {
        let body = fn_body(&ir, name);
        assert!(
            body.contains("@tz.builtin.$accum.__string_append"),
            "{name} must fuse builder producer into $accum.__string_append:\n{body}"
        );
        assert!(
            !body.contains("@tz.fn.String.join") && !body.contains("@tz.fn.String.concat"),
            "{name} must not materialize intermediate [string] for String.join/concat:\n{body}"
        );
    }
    run_all_modes(source);
}

#[test]
fn ps15_vec_early_return_fusion_exists_all_find() {
    let source = r#"
@inline(never)
def convert_exists :: ref Vec<i64> -> bool = \v ->
    Vec.convert_all (\x -> x * 3 + 1) v |> Vec.exists (\y -> y > 20)

@inline(never)
def convert_all_pos :: ref Vec<i64> -> bool = \v ->
    Vec.convert_all (\x -> x * 2) v |> Vec.all (\y -> y > 0)

@inline(never)
def convert_find :: ref Vec<i64> -> i64 = \v ->
    Vec.convert_all (\x -> x * 10) v |> Vec.find (\y -> y >= 30) |> Maybe.or (-1)

@inline(never)
def convert_existsr_words :: ref Vec<string> -> bool = \v ->
    Vec.convert_allr (\w -> w.length) v |> Vec.existsr (\n -> deref n > 4)

@inline(never)
def convert_allr_words :: ref Vec<string> -> bool = \v ->
    Vec.convert_allr (\w -> w.length) v |> Vec.allr (\n -> deref n >= 2)

test "PS15 FP-I05 Vec.exists, Vec.all, Vec.find fuse with Vec.convert_all" =
    let v = Vec.of_array [1i64, 5, 8, 2]
    let small = Vec.of_array [1i64, 2, 3]
    let empty: Vec<i64> = Vec.empty()

    Test.equal (ref true) (ref (convert_exists (ref v)))
    Test.equal (ref false) (ref (convert_exists (ref small)))
    Test.equal (ref false) (ref (convert_exists (ref empty)))

    Test.equal (ref true) (ref (convert_all_pos (ref v)))
    let with_neg = Vec.of_array [1i64, -2, 3]
    Test.equal (ref false) (ref (convert_all_pos (ref with_neg)))
    Test.equal (ref true) (ref (convert_all_pos (ref empty)))

    Test.equal (ref 50i64) (ref (convert_find (ref v)))
    Test.equal (ref 30i64) (ref (convert_find (ref small)))
    Test.equal (ref (-1i64)) (ref (convert_find (ref empty)))

    let words = Vec.of_array ["hi", "pear", "banana"]
    let short_words = Vec.of_array ["hi", "fig"]
    Test.equal (ref true) (ref (convert_existsr_words (ref words)))
    Test.equal (ref false) (ref (convert_existsr_words (ref short_words)))
    Test.equal (ref true) (ref (convert_allr_words (ref words)))
    Test.equal (ref true) (ref (convert_allr_words (ref short_words)))
"#;
    let ir = emit_test_ir(source, false, llvm::Allocator::Counting, false);
    for name in [
        "convert_exists",
        "convert_all_pos",
        "convert_find",
        "convert_existsr_words",
        "convert_allr_words",
    ] {
        let body = fn_body(&ir, name);
        assert!(
            !body.contains("@tz.alloc("),
            "PS15 {name} must fuse without allocating an intermediate Vec:\n{body}"
        );
    }
    run_all_modes(source);
}

/// PS29: comprehensions capturing owned values (`[string]`, `[i64]`, `string`) alias the
/// captured local instead of moving it, eliminating the `-O3` heap-allocation increase across
/// native and `wasm32` while preserving exact `Drop` order and count.
#[test]
fn ps29_borrowed_capture_bindings_eliminate_heap_allocs_and_preserve_drop_order() {
    let source = r#"
@inline(never)
def labels_for :: i64 =
    let labels = ["wxyz"]
    let t = new [i64](3, \i -> i + labels[0].length)
    let mut total = 0
    for v in t do total = total + v
    total

@inline(never)
def silent_early_exit :: i64 =
    let labels = ["wxyz"]
    let t = new [i64](3, \i -> i + labels.length)
    for v in t do
        if v == 2 then return 1
    0

@inline(never)
def three_literals_early_exit :: i64 =
    let a = [1, 2, 3]
    let b = [4, 5, 6]
    let c = [7, 8, 9]
    let t = new [i64](a.length, \i -> i + a[0] + b[0] + c[0])
    for v in t do
        if v == 13 then return 1
    0

@inline(never)
def captured_string_index_exit :: i64 =
    let s = "abcd"
    let t = new [i64](4, \i -> s[i] as i64)
    for v in t do
        if v == 98 then return 1
    0

@inline(never)
def heap_array_capture_view :: own i64 -> i64 = \n ->
    let labels = new [i64](n, \i -> i * 2)
    let t = new [i64](n, \i -> i + labels[i])
    t[n - 1]

test "PS29 borrowed capture bindings values" =
    Test.equal (ref 15i64) (ref (labels_for()))
    Test.equal (ref 1i64) (ref (silent_early_exit()))
    Test.equal (ref 1i64) (ref (three_literals_early_exit()))
    Test.equal (ref 1i64) (ref (captured_string_index_exit()))
    Test.equal (ref 27i64) (ref (heap_array_capture_view 10))
"#;
    for wasm in [false, true] {
        let ir = emit_test_ir(source, wasm, llvm::Allocator::Counting, false);
        for name in [
            "labels_for",
            "silent_early_exit",
            "three_literals_early_exit",
            "captured_string_index_exit",
        ] {
            let body = fn_body(&ir, name);
            assert!(
                !body.contains("@tz.alloc(")
                    && !body.contains("@tz.builtin.Vec.with_cap")
                    && !body.contains("@tz.string.new("),
                "PS29 {name} (wasm={wasm}) must not allocate:\n{body}"
            );
        }
        if !wasm {
            let body = fn_body(&ir, "heap_array_capture_view");
            assert!(
                !body.contains("@tz.alloc(") && !body.contains("@tz.builtin.Vec.with_cap"),
                "PS29 heap_array_capture_view (native) must not allocate:\n{body}"
            );
        }
    }
    run_all_modes(source);

    // Verify `Drop` execution order and count match across `-O0` and `-O3` on native and `wasm32`
    // for both owned `Drop` captures (`Arc<Logged>`, where E4 keeps the exact drop point) and
    // borrowed `ref Logged` captures (which fuse cleanly).
    let drop_source = r#"
record Logged { tag: i64, log: Arc<Atomic<i64>> }

def record_event :: ref Arc<Atomic<i64>> -> own i64 -> unit = \log digit ->
    let cell = Arc.get log
    Atomic.store cell (Atomic.load cell * 10 + digit)

instance Drop<Logged> {
    fn drop self = record_event (ref self.log) self.tag
}

@inline(never)
def owned_drop_for :: ref Arc<Atomic<i64>> -> i64 = \log ->
    let a = Arc.new (Logged { tag: 1, log: Arc.share log })
    let b = Logged { tag: 2, log: Arc.share log }
    let t = new [i64](3, \i -> i + (Arc.get a).tag)
    record_event log 3
    let mut sum = 0
    for v in t do sum = sum + v
    record_event log 4
    sum + b.tag

@inline(never)
def owned_drop_view :: ref Arc<Atomic<i64>> -> i64 = \log ->
    let a = Arc.new (Logged { tag: 5, log: Arc.share log })
    let t = new [i64](3, \i -> i + (Arc.get a).tag)
    record_event log 6
    t[2]

@inline(never)
def borrowed_drop_for :: ref Logged -> i64 = \a ->
    let t = new [i64](3, \i -> i + a.tag)
    let mut sum = 0
    for v in t do sum = sum + v
    sum

test "PS29 Drop capture order and count" =
    let log1 = Arc.new (Atomic.create 0)
    Test.equal (ref 8i64) (ref (owned_drop_for (ref log1)))
    Test.equal (ref 1342i64) (ref (Atomic.load (Arc.get (ref log1))))

    let log2 = Arc.new (Atomic.create 0)
    Test.equal (ref 7i64) (ref (owned_drop_view (ref log2)))
    Test.equal (ref 56i64) (ref (Atomic.load (Arc.get (ref log2))))

    let log3 = Arc.new (Atomic.create 0)
    let res = {
        let c = Logged { tag: 7, log: Arc.share (ref log3) };
        let s = borrowed_drop_for (ref c);
        record_event (ref log3) 8;
        s
    }
    Test.equal (ref 24i64) (ref res)
    Test.equal (ref 87i64) (ref (Atomic.load (Arc.get (ref log3))))
"#;
    let drop_ir = emit_test_ir(drop_source, false, llvm::Allocator::Counting, false);
    let borrowed_body = fn_body(&drop_ir, "borrowed_drop_for");
    assert!(
        !borrowed_body.contains("@tz.alloc("),
        "borrowed_drop_for must fuse:\n{borrowed_body}"
    );
    run_all_modes(drop_source);
}

#[test]
fn ps26_nested_map_chains_slice_producers_list_take_and_residual_iv() {
    let source = r#"
def f1 :: own i64 -> i64 = \x -> x + 1
def f2 :: own i64 -> i64 = \x -> x * 2
def f3 :: own i64 -> i64 = \x -> x - 3
def f4 :: own i64 -> i64 = \x -> x ^ 5
def f5 :: own i64 -> i64 = \x -> x + 7
def f6 :: own i64 -> i64 = \x -> x - 2
def f7 :: own i64 -> i64 = \x -> x * 3
def f8 :: own i64 -> i64 = \x -> x + 11

@inline(never)
def chain3_sum :: ref [i64] -> i64 = \xs ->
    Array.map f3 (Array.map f2 (Array.map f1 xs)) |> Array.sum

@inline(never)
def chain5_sum :: ref [i64] -> i64 = \xs ->
    Array.map f5 (Array.map f4 (Array.map f3 (Array.map f2 (Array.map f1 xs)))) |> Array.sum

@inline(never)
def chain8_sum :: ref [i64] -> i64 = \xs ->
    Array.map f8 (Array.map f7 (Array.map f6 (Array.map f5 (Array.map f4 (Array.map f3 (Array.map f2 (Array.map f1 xs))))))) |> Array.sum

@inline(never)
def chain5_ret :: ref [i64] -> [i64] = \xs ->
    Array.map (\x -> x + 5) (Array.map (\x -> x + 4) (Array.map (\x -> x + 3) (Array.map (\x -> x + 2) (Array.map (\x -> x + 1) xs))))

@inline(never)
def chain5_div_sum :: ref [i64] -> i64 = \xs ->
    Array.map (\x -> x + 5) (Array.map (\x -> x + 4) (Array.map (\x -> 100 / x) (Array.map (\x -> x + 2) (Array.map (\x -> x + 1) xs)))) |> Array.sum

@inline(never)
def take_map_sum :: own i64 -> ref [i64] -> i64 = \k xs ->
    xs |> Array.take k |> Array.map (\v -> v * 3 + 1) |> Array.sum

@inline(never)
def skip_map_sum :: own i64 -> ref [i64] -> i64 = \k xs ->
    xs |> Array.skip k |> Array.map (\v -> v * 3 + 1) |> Array.sum

@inline(never)
def sub_map_sum :: own i64 -> own i64 -> ref [i64] -> i64 = \s c xs ->
    xs |> Array.sub s c |> Array.map (\v -> v * 3 + 1) |> Array.sum

@inline(never)
def tail_map_sum :: ref [i64] -> i64 = \xs ->
    xs |> Array.tail |> Array.map (\v -> v * 3 + 1) |> Array.sum

@inline(never)
def slice_expr_map_sum :: own i64 -> own i64 -> ref [i64] -> i64 = \a b xs ->
    let view = deref (ref xs[a ..< b])
    Array.map (\v -> v * 3 + 1) (ref view) |> Array.sum

@inline(never)
def list_map_take_sum :: own i64 -> ref [|i64|] -> i64 = \k ls ->
    List.map (\v -> v * 3 + 1) ls |> List.take k |> List.sum

@inline(never)
def list_map_trap_take_sum :: own i64 -> ref [|i64|] -> i64 = \k ls ->
    List.map (\v -> 100 / v) ls |> List.take k |> List.sum

@inline(never)
def list_map_take_only :: own i64 -> ref [|i64|] -> [|i64|] = \k ls ->
    List.map (\v -> v * 3 + 1) ls |> List.take k

@inline(never)
def trap_exists :: own i64 -> ref [i64] -> bool = \want xs ->
    Array.map (\x -> 1000000 / x) xs |> Array.exists (\y -> y == want)

test "PS26 fused nested chains, slice producers, List.take, and residual IV values" =
    let xs = [1, 2, 3, 4, 5]
    let ls = [|1, 2, 3, 4, 5|]
    Test.equal (ref 25i64) (ref (chain3_sum (ref xs)))
    Test.equal (ref 59i64) (ref (chain5_sum (ref xs)))
    Test.equal (ref 202i64) (ref (chain8_sum (ref xs)))
    let r5 = chain5_ret (ref xs)
    Test.equal (ref 5i64) (ref r5.length)
    Test.equal (ref 16i64) (ref r5[0])
    Test.equal (ref 20i64) (ref r5[4])
    Test.equal (ref 132i64) (ref (chain5_div_sum (ref xs)))
    Test.equal (ref 21i64) (ref (take_map_sum 3 (ref xs)))
    Test.equal (ref 39i64) (ref (skip_map_sum 2 (ref xs)))
    Test.equal (ref 30i64) (ref (sub_map_sum 1 3 (ref xs)))
    Test.equal (ref 46i64) (ref (tail_map_sum (ref xs)))
    Test.equal (ref 30i64) (ref (slice_expr_map_sum 1 4 (ref xs)))
    Test.equal (ref 21i64) (ref (list_map_take_sum 3 (ref ls)))
    Test.equal (ref 183i64) (ref (list_map_trap_take_sum 3 (ref ls)))
    let lt = list_map_take_only 3 (ref ls)
    Test.equal (ref 3i64) (ref lt.length)
    Test.equal (ref 21i64) (ref (List.sum (ref lt)))
    Test.equal (ref false) (ref (trap_exists 99999999 (ref xs)))
    Test.equal (ref true) (ref (trap_exists 500000 (ref xs)))
"#;
    // Verify 0 fusion report items for all PS26 functions.
    let module = tsuzuri::analyze_current(source).expect("PS26 source should analyze");
    let opts = llvm::EmitOptions {
        entry: llvm::Entry::TestRunner,
        wasm: false,
        wasm_simd128: false,
        debug_output: false,
        runtime_objects: false,
        allocator: llvm::Allocator::Counting,
        f16: llvm::F16Path::Soft,
    };
    let (_, records) =
        tsuzuri::optimization_report::collect(|| llvm::emit_simplified(&module, opts).unwrap());
    struct OneSource<'a>(&'a str);
    impl tsuzuri::parallel_report::Sources for OneSource<'_> {
        fn text(&self, _span: tsuzuri::diagnostic::Span) -> &str {
            self.0
        }
        fn path(&self, _span: tsuzuri::diagnostic::Span) -> String {
            String::from("Main.tz")
        }
    }
    let entries = tsuzuri::optimization_report::unfused(&module, &records, &OneSource(source));
    let unexpected: Vec<_> = entries
        .iter()
        .filter(|item| {
            !item.function.contains("test")
                && item.function != "Main.mutated_arg_before_chain"
                && item.function != "Main.step2_break_sum"
        })
        .collect();
    assert!(
        unexpected.is_empty(),
        "PS26 functions must have 0 unfused producers in --report fusion: {unexpected:?}"
    );

    // Verify 0 intermediate allocations in `-O3` IR on native and wasm32.
    for wasm in [false, true] {
        let ir = emit_test_ir(source, wasm, llvm::Allocator::Counting, false);
        for name in [
            "chain3_sum",
            "chain5_sum",
            "chain8_sum",
            "chain5_div_sum",
            "take_map_sum",
            "skip_map_sum",
            "sub_map_sum",
            "tail_map_sum",
            "slice_expr_map_sum",
            "list_map_take_sum",
            "list_map_trap_take_sum",
            "trap_exists",
        ] {
            let body = fn_body(&ir, name);
            assert!(
                !body.contains("@tz.alloc(")
                    && !body.contains("@tz.builtin.Vec.with_cap")
                    && !body.contains("@tz.fn.Array.")
                    && !body.contains("@tz.fn.List."),
                "PS26 {name} (wasm={wasm}) must have 0 intermediate allocations:\n{body}"
            );
        }
        let ret_body = fn_body(&ir, "chain5_ret");
        assert_eq!(
            ret_body.matches("@tz.builtin.Vec.with_cap").count(),
            1,
            "PS26 chain5_ret (wasm={wasm}) must allocate only the single output array:\n{ret_body}"
        );
        assert!(
            !ret_body.contains("@tz.alloc("),
            "PS26 chain5_ret (wasm={wasm}) must not allocate intermediate arrays:\n{ret_body}"
        );
        let take_only = fn_body(&ir, "list_map_take_only");
        assert!(
            !take_only.contains("@tz.fn.List.map") && !take_only.contains("@tz.fn.List.take"),
            "PS26 list_map_take_only (wasm={wasm}) must fuse List.map and List.take:\n{take_only}"
        );
    }
    run_all_modes(source);
}

#[test]
fn ps26_regressions_mutated_arg_order_multihop_forwarding_and_step2_break() {
    let source = r#"
@inline(never)
def mutated_arg_before_chain :: unit -> i64 = \() ->
    let mut start = 0
    Array.sub start 1 (Array.map (\x -> x + 1) ({ start = 1; new [i64](3, \i -> i + 10) })) |> Array.sum

@inline(never)
def mutated_capture_before_chain :: unit -> i64 = \() ->
    let mut delta = 10
    Array.map (\x -> x + delta) (Array.map (\x -> x + 1) ({ delta = 100; new [i64](3, \i -> i) })) |> Array.sum

def make_arr_c :: own i64 -> [i64] = \n -> new [i64](n, \i -> i + 1)
def make_arr_b :: own i64 -> [i64] = \n -> make_arr_c n
def make_arr_a :: own i64 -> [i64] = \n ->
    assert (n >= 0)
    make_arr_b n

@inline(never)
def forward_3hop_sum :: own i64 -> i64 = \n -> make_arr_a n |> Array.sum

def make_arr_b2 :: own i64 -> [i64] = \n ->
    let lim = n + 1
    assert (lim > 0)
    make_arr_c n

def make_arr_a2 :: own i64 -> [i64] = \n ->
    let ok = n <= 100
    assert ok
    make_arr_b2 n

@inline(never)
def forward_3hop_multi_prefix_sum :: own i64 -> i64 = \n -> make_arr_a2 n |> Array.sum

@inline(never)
def step2_break_sum :: own i64 -> ref [|i64|] -> i64 = \k xs ->
    let mapped = List.map (\x -> 10 / x) xs
    assert (k >= 0 && k <= mapped.length)
    let mut i = 0
    let mut total = 0
    for v in mapped do
        if i == k then break
        total = total + v
        i = i + 2
    total

test "PS26 regressions preserve eval order, 3-hop forwarding prefixes, and non-unit break loops" =
    Test.equal (ref 11i64) (ref (mutated_arg_before_chain ()))
    Test.equal (ref 36i64) (ref (mutated_capture_before_chain ()))
    Test.equal (ref 10i64) (ref (forward_3hop_sum 4))
    Test.equal (ref 10i64) (ref (forward_3hop_multi_prefix_sum 4))
    let ls = [|1i64, 2, 5, 10|]
    Test.equal (ref 18i64) (ref (step2_break_sum 3 (ref ls)))
    Test.equal (ref 10i64) (ref (step2_break_sum 2 (ref ls)))
"#;
    let ir = emit_test_ir(source, false, llvm::Allocator::Counting, false);
    for name in ["forward_3hop_sum", "forward_3hop_multi_prefix_sum"] {
        let body = fn_body(&ir, name);
        assert!(
            !body.contains("@tz.alloc(") && !body.contains("@tz.fn.Main.make_arr_"),
            "{name} must fuse 3-hop forwarding without allocating:\n{body}"
        );
    }
    run_all_modes(source);

    let trap_source = r#"
def make_arr_c :: own i64 -> [i64] = \n -> new [i64](n, \i -> i + 1)
def make_arr_b :: own i64 -> [i64] = \n -> make_arr_c n
def make_arr_a :: own i64 -> [i64] = \n ->
    assert (n >= 0)
    make_arr_b n

@inline(never)
def forward_3hop_sum :: own i64 -> i64 = \n -> make_arr_a n |> Array.sum

def make_arr_b2 :: own i64 -> [i64] = \n ->
    let lim = n + 1
    assert (lim > 0)
    make_arr_c n

def make_arr_a2 :: own i64 -> [i64] = \n ->
    let ok = n <= 100
    assert ok
    make_arr_b2 n

@inline(never)
def forward_3hop_multi_prefix_sum :: own i64 -> i64 = \n -> make_arr_a2 n |> Array.sum

test "PS26 3-hop forwarding preserves prefix assertions" =
    match Domain.run (\() -> forward_3hop_sum (-1)) with
    | Result.Ok _ -> assert false
    | Result.Error _ -> ()
    match Domain.run (\() -> forward_3hop_multi_prefix_sum 101) with
    | Result.Ok _ -> assert false
    | Result.Error _ -> ()
"#;
    run_native_modes(trap_source);
}
