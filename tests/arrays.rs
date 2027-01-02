use tsuzuri::driver::{Target, TestOptions, run_tests};
use tsuzuri::{analyze, analyze_modules, llvm};

use crate::common::{CODE, platform};

fn accepts(source: &str) {
    let module = analyze(source)
        .unwrap_or_else(|error| panic!("{source}\n{}: {}", error.code, error.message));
    let ir = llvm::emit(&module, llvm::Entry::Library).unwrap();
    assert_eq!(ir, llvm::emit(&module, llvm::Entry::Library).unwrap());
}

fn rejects(source: &str, code: &str) {
    let error = analyze(source).expect_err(source);
    assert_eq!(error.code, code, "{source}\n{}", error.message);
}

#[test]
fn array_types_do_not_depend_on_length() {
    for source in [
        "def choose :: bool -> [i32]\nfn choose b = if b { [] } else { [1, 2, 3] }",
        "def size :: [i64] -> i64\nfn size xs = xs.length\nsize [1] + size [2, 3]",
        "record R { xs: [i32] }\ndef f :: bool -> R\nfn f b = R { xs: if b { [1] } else { [2, 3] } }",
        "def f :: [[i32]]\nfn f = [[], [1], [2, 3]]",
        "def f :: i64 -> [i32]\nfn f n = new [i32](n, i -> i as i32)",
        "def make :: i64 -> (i64 -> 'a) -> ['a]\nfn make n f = new ['a](n, f)",
        "def f :: i64 -> [i64 -> i64]\nfn f n = new [i64 -> i64](n, i -> x -> i + x)",
        "def f :: i64 -> [string]\nfn f n = { let s = \"owned\"; new [string](n, i -> s) }",
        "def f :: i64 -> [[i32]]\nfn f n = new [[i32]](n, i -> new [i32](i, j -> j as i32))",
        "def size :: [i64] -> i64\nfn size xs = xs.length\nsize new [i64](3, i -> i)",
        "def f :: i64\nfn f = { let mut a = [1]; let b = a; a = [2, 3]; b[0] + a.length }",
        "def f :: &[i64] -> i64\nfn f xs = xs[0] + xs.length",
        // A length and an index take any integer type.
        "def f :: i32 -> [i64]\nfn f n = new [i64](n, i -> i)",
        "def f :: i8u -> [i64]\nfn f n = new [i64](n, i -> i)",
        "def f :: i128 -> [i64]\nfn f n = new [i64](n, i -> i)",
        "def f :: &[i64] -> i8 -> i16u -> i128u -> i64\nfn f xs a b c = xs[a] + xs[b] + xs[c]",
        "def f :: &[i64] -> i32 -> i64u -> i64\nfn f xs a b = (ref xs[a..b]).length",
    ] {
        accepts(source);
    }
    let values = vec!["1"; 1025].join(", ");
    accepts(&format!("def f :: [i64]\nfn f = [{values}]"));
}

#[test]
fn array_constructors_require_a_length_and_typed_initializer() {
    for (source, code) in [
        ("new i64(3, i -> i)", "E0002"),
        ("new [i64](3)", "E0002"),
        ("new [i64](3, i -> i, 4)", "E0002"),
        ("new [i64](true, i -> i)", "E1003"),
        ("new [i64](3.0, i -> i)", "E1003"),
        ("let xs = [1i64]\nxs[1.5]", "E1003"),
        ("let xs = [1i64]\nxs[true]", "E1003"),
        ("let xs = [1i64]\nxs['a']", "E1003"),
        ("let xs = [1i64]\n(ref xs[0..1.0]).length", "E1003"),
        ("new [i32](3, i -> i)", "E1003"),
        ("new [i64](3, 0)", "E1003"),
        ("new [i64](3, i -> true)", "E1003"),
        ("new [Missing](3, i -> i)", "E1004"),
        ("def f :: [i32]\nfn f = new [i64](3, i -> i)", "E1003"),
        ("export def f :: [i32] -> i64\nfn f a = a.length", "E1008"),
    ] {
        rejects(source, code);
    }
}

#[test]
fn arrays_remain_immutable_and_owned() {
    for (source, code) in [
        ("let mut a = new [i64](3, i -> i)\na[0] = 1", "E1012"),
        ("let mut a = new [i64](3, i -> i)\na.length = 1", "E1012"),
        ("let mut a = new [i64](3, i -> i)\n&mut a[0]", "E1014"),
        (
            "def f :: &mut [i64] -> unit\nfn f a = { a[0] = 1; }",
            "E1012",
        ),
        (
            "let a = new [string](3, i -> \"x\")\nlet b = a\na.length",
            "E1012",
        ),
        ("let a = new [string](3, i -> \"x\")\na[0]", "E1012"),
        ("new [string](3, i -> \"x\")[0]", "E1012"),
        (
            "let a = new [string](3, i -> \"x\")\nlet r = &a[0]\nlet b = a\nr.length",
            "E1014",
        ),
        (
            "def f :: i64\nfn f = { let mut a = [1]; let r = &a[0]; a = [2, 3]; *r }",
            "E1014",
        ),
        ("let mut a = [1]\na[{ a = [2, 3]; 0 }]", "E1014"),
    ] {
        rejects(source, code);
    }
    accepts(
        "def replace :: &mut [string] -> unit
         fn replace a = { *a = new [string](3, i -> \"x\"); }
         def f :: i64
         fn f = { let mut a = [\"old\"]; replace (&mut a); a.length }",
    );
}

#[test]
fn generated_arrays_preserve_borrow_lifetimes() {
    accepts(
        "def refs :: &string -> i64 -> [&string]
         fn refs s n = new [&string](n, i -> s)
         def f :: i64
         fn f = { let s = \"hello\"; let a = refs (&s) 2; a[0].length }",
    );
    for (source, code) in [
        (
            "def f :: [&string]\nfn f = { let s = \"x\"; let r = &s; new [&string](2, i -> r) }",
            "E1013",
        ),
        (
            "def f :: i64\nfn f = {
                let mut s = \"x\"; let r = &s;
                let a = new [&string](2, i -> r); let b = a;
                s = \"changed\"; b[0].length
             }",
            "E1014",
        ),
        (
            "def f :: i64\nfn f = {
                let mut s = \"x\"; let r = &s;
                let a = new [unit -> i64](2, i -> u -> r.length);
                let b = a; s = \"changed\"; b[0] ()
             }",
            "E1014",
        ),
        (
            "def f :: i64\nfn f = { let mut n = 0; let r = &mut n; let a = new [&mut i64](2, i -> r); a.length }",
            "E1005",
        ),
    ] {
        rejects(source, code);
    }
}

#[test]
fn arrays_cannot_store_mutable_references() {
    for source in [
        "let mut n = 0\nlet a = [&mut n]\n*a[0] = 1",
        "let mut n = 0\nlet r = &mut n\nlet a = [&r]\n**a[0] = 1",
        "def wrap :: 'a -> ['a]\nfn wrap x = [x]\nlet mut n = 0\nlet a = wrap (&mut n)\n*a[0] = 1",
        "def f :: [&mut i64] -> unit\nfn f a = { *a[0] = 1; }",
        "def f :: [& &mut i64] -> unit\nfn f a = {}",
        "def f :: [[&mut i64]] -> unit\nfn f a = {}",
        "def f :: i64 -> [&mut i64]\nfn f n = new [&mut i64](n, i -> { let mut x = i; &mut x })",
    ] {
        rejects(source, "E1005");
    }
    accepts("def f :: [&mut i64 -> unit]\nfn f = [x -> { *x = 1; }]");
    for source in [
        "let mut a = [[1]]\na[0][0] = 2",
        "record R { x: i64 }\nlet mut a = [R { x: 1 }]\na[0].x = 2",
    ] {
        rejects(source, "E1012");
    }
}

#[test]
fn dynamic_arrays_cross_modules_and_specialize_only_on_element_types() {
    let module = analyze_modules(&[
        (
            "Arrays",
            "def identity :: ['a] -> ['a]\nfn identity a = a
             def generate :: i64 -> (i64 -> 'a) -> ['a]\nfn generate n f = new ['a](n, f)",
        ),
        (
            "Main",
            "let a = Arrays.identity [1i32]
             let b = Arrays.identity [2i32, 3]
             let c = Arrays.identity (Arrays.generate 5 (i -> i as i32))
             a.length + b.length + c.length",
        ),
    ])
    .unwrap();
    assert_eq!(
        module
            .functions
            .iter()
            .filter(|function| function.module == "Arrays" && function.name.starts_with("identity"))
            .count(),
        1
    );
    llvm::emit(&module, llvm::Entry::Console).unwrap();
}

#[test]
fn runtime_fixture_lowers_for_both_targets() {
    let module = analyze(include_str!("fixtures/arrays/Arrays.tz")).unwrap();
    for wasm in [false, true] {
        let ir = llvm::emit_target(&module, llvm::Entry::Library, wasm).unwrap();
        assert!(ir.contains("%tz.array = type { ptr, i64 }"));
        for body in ir.split("define ").skip(1) {
            let body = body.split("\n}").next().unwrap();
            if let Some((_, after_loop)) = body.split_once("\nloop:\n") {
                assert!(!after_loop.contains(" alloca "), "{body}");
            }
        }
    }
}

/// PR13: all-bits-zero `NewArray` / `Array.zero_create` lowers directly to `@tz.calloc` and
/// uniform non-zero byte fills lower to `@llvm.memset`, across all targets and allocators.
#[test]
fn zero_init_and_uniform_byte_arrays_lower_to_calloc_and_memset() {
    let source = "\
record FlatPair { a: i32u, b: i32u } deriving (Default)

export def zero_u8 :: i64 -> i64
fn zero_u8 n =
    let xs: [ubyte] = Array.zero_create n
    if n > 0 then xs[0] as i64 else xs.length

export def zero_i64 :: i64 -> i64
fn zero_i64 n =
    let xs = new [i64](n, \\_ -> 0)
    if n > 0 then xs[0] else xs.length

export def zero_pos_f64 :: i64 -> f64
fn zero_pos_f64 n =
    let xs = new [f64](n, \\_ -> 0.0)
    if n > 0 then xs[0] else 0.0

export def zero_pair :: i64 -> i64
fn zero_pair n =
    let xs: [FlatPair] = Array.zero_create n
    if n > 0 then xs[0].a as i64 else xs.length

export def zero_tuple :: i64 -> i64
fn zero_tuple n =
    let xs: [(i64 * f64)] = Array.zero_create n
    if n > 0 then match xs[0] with | (a, _) -> a else xs.length

export def fill_ff :: i64 -> i64
fn fill_ff n =
    let xs = new [ubyte](n, \\_ -> 0xFFubyte)
    if n > 0 then xs[0] as i64 else xs.length

export def fill_true :: i64 -> i64
fn fill_true n =
    let xs = new [bool](n, \\_ -> true)
    if n > 0 then (if xs[0] then 1 else 0) else 0

export def fill_neg1_i8 :: i64 -> i64
fn fill_neg1_i8 n =
    let xs = new [i8](n, \\_ -> -1i8)
    if n > 0 then xs[0] as i64 else xs.length
";
    let module = analyze(source).unwrap();
    let fn_body = |ir: &str, name: &str| -> String {
        let marker = format!("@tz.fn.Main.{name}(");
        let start = ir.find(&marker).unwrap_or_else(|| panic!("{name} missing"));
        let line_start = ir[..start].rfind('\n').map_or(0, |i| i + 1);
        let end = ir[start..]
            .find("\n}\n")
            .map_or(ir.len(), |i| start + i + 3);
        ir[line_start..end].to_owned()
    };
    for (wasm, allocator) in [
        (false, llvm::Allocator::System),
        (false, llvm::Allocator::Small),
        (false, llvm::Allocator::Counting),
        (false, llvm::Allocator::Host),
        (true, llvm::Allocator::System),
        (true, llvm::Allocator::Counting),
        (true, llvm::Allocator::Host),
    ] {
        let opts = llvm::EmitOptions {
            entry: llvm::Entry::Library,
            wasm,
            wasm_simd128: false,
            debug_output: false,
            runtime_objects: false,
            allocator,
            f16: llvm::F16Path::Soft,
        };
        let ir = llvm::emit_with_options(&module, opts).unwrap();
        assert_eq!(
            ir,
            llvm::emit_with_options(&module, opts).unwrap(),
            "deterministic IR (wasm={wasm}, allocator={allocator:?})"
        );
        assert!(
            ir.contains("define internal ") && ir.contains("@tz.calloc(i64 %size)"),
            "wasm={wasm}, allocator={allocator:?}"
        );
        assert!(
            llvm::duplicate_declarations(&ir).is_empty(),
            "no duplicate declarations (wasm={wasm}, allocator={allocator:?}): {:?}",
            llvm::duplicate_declarations(&ir)
        );
        for name in ["zero_i64", "zero_pos_f64"] {
            let body = fn_body(&ir, name);
            assert!(
                body.contains("call ptr @tz.calloc("),
                "{name} (wasm={wasm}):\n{body}"
            );
            assert!(
                body.matches(" phi ").count() <= 1,
                "{name} must have no init loop:\n{body}"
            );
        }
        let memset_intrinsic = if wasm {
            "@llvm.memset.p0.i32("
        } else {
            "@llvm.memset.p0.i64("
        };
        for name in ["fill_ff", "fill_true", "fill_neg1_i8"] {
            let body = fn_body(&ir, name);
            assert!(
                body.contains(memset_intrinsic),
                "{name} (wasm={wasm}):\n{body}"
            );
            assert!(
                body.matches(" phi ").count() <= 1,
                "{name} must have no init loop:\n{body}"
            );
        }
        if allocator == llvm::Allocator::Host {
            assert!(
                !ir.contains("declare ptr @calloc("),
                "host allocator must not declare libc calloc"
            );
        }
    }
}

/// PR13 boundary semantics: `-0.0`, `r64` (`Default` = `{0, 1}`), records with user `Drop`,
/// index-dependent lambdas, and `extern "calloc"` coexistence must preserve exact semantics.
#[test]
fn non_zero_bit_patterns_and_index_initializers_keep_store_loop() {
    let source = "\
extern def drop_sink :: i64 -> unit
record Guarded { x: i64 }
instance Drop<Guarded> { fn drop v = drop_sink v.x }

export def neg_zero_f64 :: i64 -> f64
fn neg_zero_f64 n =
    let xs = new [f64](n, \\_ -> -0.0)
    1.0 / xs[0]

export def neg_zero_f32 :: i64 -> f32
fn neg_zero_f32 n =
    let xs = new [f32](n, \\_ -> -0.0f32)
    1.0f32 / xs[0]

export def zero_r64 :: i64 -> i64
fn zero_r64 n =
    let xs: [r64] = Array.zero_create n
    if n > 0 && xs[0] == 0r64 then 1 else 0

export def indexed :: i64 -> i64
fn indexed n =
    let xs = new [i64](n, \\i -> i)
    if n > 0 then xs[n - 1] else 0

export def guarded :: i64 -> i64
fn guarded n =
    let xs = new [Guarded](n, \\_ -> Guarded { x: 0 })
    xs.length
";
    let module = analyze(source).unwrap();
    for wasm in [false, true] {
        let ir = llvm::emit_target(&module, llvm::Entry::Library, wasm).unwrap();
        assert!(
            !ir.contains("@tz.calloc("),
            "none of these cases may use @tz.calloc (wasm={wasm})\n{ir}"
        );
        assert!(
            !ir.contains("@llvm.memset."),
            "none of these cases may use @llvm.memset (wasm={wasm})\n{ir}"
        );
    }

    // Coexistence with an explicit `extern "calloc"` must avoid conflicting `@calloc` declarations.
    let extern_calloc = "\
@trusted
extern \"calloc\" def c_calloc :: i64u -> i64u -> i64

export def both :: i64 -> i64
fn both n =
    let xs: [ubyte] = Array.zero_create n
    let _p = c_calloc 1 8
    xs.length
";
    let module = analyze(extern_calloc).unwrap();
    let ir = llvm::emit(&module, llvm::Entry::Library).unwrap();
    assert!(
        llvm::duplicate_declarations(&ir).is_empty(),
        "duplicate declarations: {:?}",
        llvm::duplicate_declarations(&ir)
    );
    assert!(ir.contains("define internal ptr @tz.calloc(i64 %size)"));
    assert!(ir.contains("declare i64 @calloc(i64, i64)"));
    assert!(!ir.contains("declare ptr @calloc(i64, i64)"));
}

/// PR34: comparator-based stable sorts (`Array.sort_with`, `Array.__sort_with`, `Array.sort_by`)
/// specialize known comparators and do not heap-allocate per comparison on native or WebAssembly at
/// `-O0` or `-O3`, while preserving stability, NaN-last ordering, `Copy + Drop` elements, curried
/// factory comparators, and dynamic comparators.
#[test]
fn sort_with_and_sort_by_do_not_allocate_per_comparison() {
    let source = r#"def make_i64_input :: own i64 -> [i64]
fn make_i64_input n =
    new [i64](n, \i -> ((i * 2654435761i64) ^ (i * 40503i64)) % 100000i64)

def make_table :: own i64 -> Vec<(string * i64)>
fn make_table n =
    let mut tbl: Vec<(string * i64)> = Vec.with_cap n
    for i in 0i64 ..< n do
        let k = ((i * 2654435761i64) ^ (i * 40503i64)) % 100000i64
        tbl = Vec.push_owned ($"key_{k}_{i}", i) tbl
    tbl

def cmp_tbl_ref :: ref Vec<(string * i64)> -> ref i64 -> ref i64 -> i64
fn cmp_tbl_ref tbl l r =
    match Vec.at (deref l) tbl with
    | (a, _) ->
        match Vec.at (deref r) tbl with
        | (b, _) -> String.compare a b

def cmp_tbl_val :: ref Vec<(string * i64)> -> own i64 -> own i64 -> i64
fn cmp_tbl_val tbl a b =
    match Vec.at a tbl with
    | (x, _) ->
        match Vec.at b tbl with
        | (y, _) -> String.compare x y

def is_sorted_i64 :: ref [i64] -> bool
fn is_sorted_i64 xs =
    let mut ok = true
    for i in 1i64 ..< xs.length do
        if xs[i - 1] > xs[i] then ok = false
    ok

def is_sorted_by_tbl :: ref Vec<(string * i64)> -> ref [i64] -> bool
fn is_sorted_by_tbl tbl order =
    let mut ok = true
    for i in 1i64 ..< order.length do
        if cmp_tbl_val tbl order[i - 1] order[i] > 0 then ok = false
    ok

def is_stable_pairs :: ref [(i64 * i64)] -> bool
fn is_stable_pairs arr =
    let mut ok = arr.length == 1000
    for i in 1i64 ..< arr.length do
        match (arr[i - 1], arr[i]) with
        | ((k0, o0), (k1, o1)) -> if !(k0 < k1 || (k0 == k1 && o0 < o1)) then ok = false
    ok

def make_curried_cmp :: own i64 -> (i64 -> i64)
fn make_curried_cmp a =
    let doubled = a * 2
    \b -> doubled - b * 2

test "Array.sort_with on 1000 i64 allocates only output copy and scratch" =
    let input = make_i64_input 1000
    let start = Alloc.snapshot ()
    let sorted = Array.sort_with (\a b -> a - b) (ref input)
    let used = Alloc.since start
    // PM33: `input` is dead after `Array.sort_with`, so its buffer is stolen (1 scratch alloc).
    Test.is_true (used.allocs == 1 && used.reallocs == 0 && sorted.length == 1000 && is_sorted_i64 (ref sorted))

test "Array.__sort_with on 1000 i64 and 8-element temporary input has constant allocations" =
    let input = make_i64_input 1000
    let s1 = Alloc.snapshot ()
    let r1 = Array.__sort_with (\l r -> if deref r < deref l then 1i64 else 0i64) (ref input)
    let u1 = Alloc.since s1
    let s2 = Alloc.snapshot ()
    let tmp = new [i64](8, \i -> 8 - i)
    let r2 = Array.__sort_with (\l r -> if deref r < deref l then 1i64 else 0i64) (ref tmp)
    let u2 = Alloc.since s2
    // PM33: `input` (1000) is stolen (1 scratch alloc); `tmp` (8 <= 16) needs no merge scratch (1 output alloc).
    Test.is_true (u1.allocs == 1 && u1.reallocs == 0 && is_sorted_i64 (ref r1) && u2.allocs == 1 && r2[0] == 1 && r2[7] == 8)

test "capturing ref Vec<(string * i64)> comparator allocates only output copy and scratch" =
    let tbl = make_table 1000
    let idx = new [i64](1000, \i -> i)
    let tbl_ref = ref tbl
    let s1 = Alloc.snapshot ()
    let r1 = Array.__sort_with (\l r -> cmp_tbl_ref tbl_ref l r) (ref idx)
    let u1 = Alloc.since s1
    let s2 = Alloc.snapshot ()
    let r2 = Array.sort_with (\a b -> cmp_tbl_val tbl_ref a b) (ref idx)
    let u2 = Alloc.since s2
    let mut same = r1.length == 1000 && r2.length == 1000
    for i in 0i64 ..< 1000 do
        if r1[i] != r2[i] then same = false
    // PM33: `idx` is still live for `r2` during `r1` (2 allocs), then stolen on last-use `r2` (1 alloc).
    Test.is_true (u1.allocs == 2 && u1.reallocs == 0 && u2.allocs == 1 && u2.reallocs == 0 && same && is_sorted_by_tbl tbl_ref (ref r2))

test "Array.sort_by with integer and string keys does not allocate per comparison" =
    let input = make_i64_input 1000
    let s1 = Alloc.snapshot ()
    let r1 = Array.sort_by (\x -> x % 97) (ref input)
    let u1 = Alloc.since s1
    let mut ok1 = r1.length == 1000
    for i in 1i64 ..< 1000 do
        if (r1[i - 1] % 97) > (r1[i] % 97) then ok1 = false
    let tbl = make_table 1000
    let idx = new [i64](1000, \i -> i)
    let tbl_ref = ref tbl
    let s2 = Alloc.snapshot ()
    let r2 = Array.sort_by (\i -> match Vec.at i tbl_ref with | (k, _) -> String.trim k) (ref idx)
    let u2 = Alloc.since s2
    // PM33: 4 constant structural allocations (keys vec, indices stolen in-place, scratch, output)
    // + 1000 projected strings (0 heap allocs per short key with PM16 inline SSO on 64-bit targets,
    // 1000 heap allocs on wasm32).
    Test.is_true (u1.allocs == 4 && ok1 && (u2.allocs == 4 || u2.allocs == 1004) && is_sorted_by_tbl tbl_ref (ref r2))

test "owned Drop capture, Copy+Drop elements, NaN, curried factory, and dynamic comparator" =
    let tag = "offset"
    let input = make_i64_input 200
    let s1 = Alloc.snapshot ()
    let r1 = Array.sort_with (\a b -> (a + tag.length) - (b + tag.length)) (ref input)
    let u1 = Alloc.since s1
    let fn_pairs = new [(i64 * (i64 -> i64))](8, \i -> ((8 - i) % 4, \x -> x + i))
    let sorted_pairs = Array.sort_with (\l r -> match (l, r) with | ((kl, _), (kr, _)) -> kl - kr) (ref fn_pairs)
    let p0_ok = match sorted_pairs[0] with | (k, f) -> k == 0 && f 0 == 0
    let p1_ok = match sorted_pairs[1] with | (k, f) -> k == 0 && f 0 == 4
    let pairs_ok = p0_ok && p1_ok
    let nan = 0.0 / 0.0
    let floats = [3.0, nan, 1.0, nan, 2.0]
    let sf = Array.sort_with (\a b -> if a < b then -1 elif a > b then 1 else 0) (ref floats)
    let nan_ok = sf[0] == 1.0 && sf[1] == 2.0 && sf[2] == 3.0 && sf[3] != sf[3] && sf[4] != sf[4]
    let curried_in = [5, 1, 4, 2, 3]
    let curried = Array.sort_with make_curried_cmp (ref curried_in)
    let curried_ok = curried[0] == 1 && curried[4] == 5
    let flag = input.length > 10
    let dyn_cmp: ref i64 -> ref i64 -> i64 =
        if flag then (\l r -> if deref r < deref l then 1i64 else 0i64)
        else (\l r -> if deref l < deref r then 1i64 else 0i64)
    let r2 = Array.__sort_with dyn_cmp (ref input)
    Test.is_true (u1.allocs == 2 && is_sorted_i64 (ref r1) && pairs_ok && nan_ok && curried_ok && is_sorted_i64 (ref r2))

test "stability preserves original order for equal keys across 1000 elements" =
    let pairs = new [(i64 * i64)](1000, \i -> ((i * 37) % 13, i))
    let r1 = Array.sort_with (\a b -> match (a, b) with | ((ka, _), (kb, _)) -> ka - kb) (ref pairs)
    let r2 = Array.sort_by (\p -> match p with | (k, _) -> k) (ref pairs)
    let r3 = Array.__sort_with (\l r -> match (deref l, deref r) with | ((kl, _), (kr, _)) -> kl - kr) (ref pairs)
    Test.is_true (is_stable_pairs (ref r1) && is_stable_pairs (ref r2) && is_stable_pairs (ref r3))
"#;
    let module =
        analyze(source).unwrap_or_else(|error| panic!("{}: {}", error.code, error.message));
    for wasm in [false, true] {
        let ir = llvm::emit_target(&module, llvm::Entry::Library, wasm).unwrap();
        assert_eq!(
            ir,
            llvm::emit_target(&module, llvm::Entry::Library, wasm).unwrap()
        );
    }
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
            .unwrap_or_else(|error| panic!("{}: {}", error.code, error.message));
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

/// PR34: comparator and projection traps propagate identically on native and WebAssembly at `-O0`
/// and `-O3` through the specialized sort paths.
#[test]
fn sort_with_comparator_traps_propagate_on_native_and_wasm() {
    let source = r#"test "Array.sort_with comparator trap propagates" =
    let xs = [3, 1, 42, 2]
    let r = Array.sort_with (\a b -> { assert (a != 42 && b != 42); a - b }) (ref xs)
    Test.is_true (r.length == 4)

test "Array.__sort_with capturing comparator trap propagates" =
    let limit = 42
    let xs = [3, 1, 42, 2]
    let r = Array.__sort_with (\l r -> { assert (deref l != limit && deref r != limit); deref l - deref r }) (ref xs)
    Test.is_true (r.length == 4)

test "Array.sort_by projection trap propagates" =
    let xs = [3, 1, 42, 2]
    let r = Array.sort_by (\x -> { assert (x != 42); x }) (ref xs)
    Test.is_true (r.length == 4)
"#;
    let module =
        analyze(source).unwrap_or_else(|error| panic!("{}: {}", error.code, error.message));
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
            .unwrap_or_else(|error| panic!("{}: {}", error.code, error.message));
            assert_eq!(report.results.len(), 3);
            for result in &report.results {
                assert!(
                    result.failure.is_some(),
                    "{target:?} -O{optimization} {} should have trapped",
                    result.case.name
                );
            }
        }
    }
}

/// PR37: `stable_array_sort` omits per-element `zeroinitializer` stores, lowers `move_array_run`
/// to `@llvm.memcpy`, and runs stable small-run insertion sort across all run boundaries on
/// native and WebAssembly at `-O0` and `-O3` without leaking owned elements or altering NaN order.
#[test]
fn stable_sort_small_runs_boundary_stability_owned_leaks_and_nan() {
    let source = r#"record Item { key: i64, id: i64 }

def cmp_item :: own Item -> own Item -> i64
fn cmp_item l r = if l.key < r.key then -1 else if l.key > r.key then 1 else 0

def check_stable :: ref [Item] -> bool
fn check_stable xs =
    let mut ok = true
    for i in 1i64 ..< xs.length do
        let prev = xs[i - 1]
        let curr = xs[i]
        if !(prev.key < curr.key || (prev.key == curr.key && prev.id < curr.id)) then ok = false
    ok

def check_size :: own i64 -> bool
fn check_size n =
    let rev = new [Item](n, \i -> Item { key: (n - i) % 7, id: i })
    let asc = new [Item](n, \i -> Item { key: i / 3, id: i })
    let eq = new [Item](n, \i -> Item { key: 5, id: i })
    let rnd = new [Item](n, \i -> Item { key: ((i * 2654435761i64) ^ (i * 40503i64)) % 11, id: i })
    let s1 = Array.sort_with cmp_item (ref rev)
    let s2 = Array.sort_with cmp_item (ref asc)
    let s3 = Array.sort_with cmp_item (ref eq)
    let s4 = Array.sort_with cmp_item (ref rnd)
    let s5 = Array.__sort_with (\l r -> cmp_item (deref l) (deref r)) (ref rnd)
    let mut same = s4.length == n && s5.length == n
    for i in 0i64 ..< n do
        if s4[i].key != s5[i].key || s4[i].id != s5[i].id then same = false
    s1.length == n && s2.length == n && s3.length == n && same
        && check_stable (ref s1) && check_stable (ref s2) && check_stable (ref s3) && check_stable (ref s4)

def sort_owned_closures :: own i64 -> bool
fn sort_owned_closures n =
    let fns = new [(i64 * (i64 -> i64))](n, \i -> ((n - i) % 7, \x -> x + i))
    let sorted = Array.sort_with (\l r ->
        match (l, r) with
        | ((lk, _), (rk, _)) -> lk - rk) (ref fns)
    let mut ok = sorted.length == n
    for i in 1i64 ..< n do
        match (sorted[i - 1], sorted[i]) with
        | ((pk, pf), (ck, cf)) ->
            if !(pk < ck || (pk == ck && pf 0 < cf 0)) then ok = false
    ok

def sort_nested_arrays :: own i64 -> bool
fn sort_nested_arrays n =
    let rows = new [[i64]](n, \i -> [(n - i) % 5, i])
    let sorted = Array.__sort_with (\l r -> l[0] - r[0]) (ref rows)
    let mut ok = sorted.length == n
    for i in 1i64 ..< n do
        let p = sorted[i - 1][0] - sorted[i][0]
        if p > 0 then ok = false
        if p == 0 && sorted[i - 1][1] >= sorted[i][1] then ok = false
    ok

def sort_owned_vec_strings :: own i64 -> bool
fn sort_owned_vec_strings n =
    let mut words: Vec<string> = Vec.with_cap n
    for i in 0i64 ..< n do
        words = Vec.push_owned ($"k_{(n - i) % 7}_id_{1000 + i}") words
    words = Vec.sort_withr (\l r -> String.compare l r) words
    let mut ok = Vec.len (ref words) == n
    for i in 1i64 ..< n do
        if String.compare (Vec.at (i - 1) (ref words)) (Vec.at i (ref words)) > 0 then ok = false
    ok

test "stability across insertion-sort and merge-pass boundary sizes" =
    let sizes = [0i64, 1, 2, 15, 16, 17, 23, 24, 25, 1000]
    let mut ok = true
    for n in sizes do
        if !check_size n then ok = false
    Test.is_true ok

test "owned closures, nested arrays, and string vecs sort stably with zero heap leaks" =
    let sizes = [0i64, 1, 2, 15, 16, 17, 23, 24, 25, 100]
    let start = Alloc.snapshot ()
    let mut ok = true
    for n in sizes do
        if !sort_owned_closures n then ok = false
        if !sort_nested_arrays n then ok = false
        if !sort_owned_vec_strings n then ok = false
    let used = Alloc.since start
    Test.is_true (ok && used.allocs > 0 && used.allocs == used.frees)

test "f64 NaN and signed zero ordering across boundary sizes" =
    let nan = 0.0 / 0.0
    let mut ok = true
    for n in [0i64, 1, 2, 15, 16, 17, 24, 25] do
        let xs = new [f64](n, \i ->
            if i % 5 == 0 then nan
            elif i % 5 == 1 then -0.0
            elif i % 5 == 2 then 0.0
            elif i % 5 == 3 then -((i as f64) + 1.0)
            else (i as f64) + 1.0)
        let sorted = Array.sort_with (\a b -> if a < b then -1 elif a > b then 1 else 0) (ref xs)
        if sorted.length != n then ok = false
        let mut seen_nan = false
        let mut neg_zeros = 0i64
        let mut pos_zeros = 0i64
        let mut first_zero_is_neg = true
        for i in 0i64 ..< n do
            let v = sorted[i]
            if v != v then seen_nan = true
            else
                if seen_nan then ok = false
                if i > 0 && sorted[i - 1] == sorted[i - 1] && sorted[i - 1] > v then ok = false
                if v == 0.0 then
                    if 1.0 / v < 0.0 then
                        neg_zeros = neg_zeros + 1
                    else
                        if neg_zeros == 0 && pos_zeros == 0 then first_zero_is_neg = false
                        pos_zeros = pos_zeros + 1
        if n >= 3 && (!first_zero_is_neg || neg_zeros == 0 || pos_zeros == 0) then ok = false
    Test.is_true ok
"#;
    let module =
        analyze(source).unwrap_or_else(|error| panic!("{}: {}", error.code, error.message));
    for wasm in [false, true] {
        let ir = llvm::emit_target(&module, llvm::Entry::Library, wasm).unwrap();
        assert_eq!(
            ir,
            llvm::emit_target(&module, llvm::Entry::Library, wasm).unwrap()
        );
        // `check_size` lowers via `stable_array_sort` with `@llvm.memcpy` tail runs, natural
        // element alignment (`align 8`), and no `zeroinitializer` element-clear stores.
        let memcpy = if wasm {
            "@llvm.memcpy.p0.p0.i32("
        } else {
            "@llvm.memcpy.p0.p0.i64("
        };
        assert!(
            ir.contains(memcpy),
            "expected {memcpy} in sort IR (wasm={wasm})"
        );
        assert!(
            !ir.contains("store %tz.record.Main.Item zeroinitializer"),
            "unexpected zeroinitializer store in Item sort IR (wasm={wasm})"
        );
        assert!(
            ir.contains("store %tz.record.Main.Item ") && ir.contains(", align 8"),
            "expected aligned Item stores in sort IR (wasm={wasm})"
        );
    }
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
            .unwrap_or_else(|error| panic!("{}: {}", error.code, error.message));
            assert_eq!(report.results.len(), 3);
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

#[test]
fn pr39_array_fold_and_fold_owned_direct_call_zero_allocs() {
    let source = r#"def top_step :: own i64 -> own i64 -> i64 = \acc x -> acc * 10 + x

def scaled_step :: own i64 -> own i64 -> own i64 -> i64 = \scale acc x -> acc + scale * x

test "Array.fold and Array.fold_owned direct and pipe calls make zero closure allocations" =
    let empty: [i64] = []
    let one = [7i64]
    let many = [1i64, 2, 3, 4, 5]
    let weights = [10i64, 20, 30, 40, 50, 60]
    let tag1 = "captured_non_sso_string_payload_12345"
    let tag2 = "captured_non_sso_string_payload_67890"
    let wref = ref weights
    let tref = ref tag2
    let k = 3i64
    let s0 = Alloc.snapshot ()
    let a0 = Array.fold top_step 99 (ref empty)
    let a1 = Array.fold_owned top_step 4 (ref one)
    let a2 = Array.fold (\acc x -> acc * 10 + x) 0 (ref many)
    let a3 = Array.fold_owned (\acc x -> acc + k * x + wref[x] + (ref tag1).length) 0 (ref many)
    let a4 = Array.fold (scaled_step 5) 0 (ref many)
    let a5 = (ref many) |> Array.fold (\acc x -> acc * 10 + x + k) 0
    let a6 = [2i64, 4, 6] |> Array.fold_owned (\acc x -> acc + wref[x / 2] + k) 0
    let a7 = Array.foldr (\acc x -> acc + deref x + tref.length) 0 (ref many)
    let a8 = (ref many) |> Array.foldr (\acc x -> acc * 10 + deref x) 0
    let a9 = Array.fold_back (\x acc -> acc * 10 + x) 0 (ref many)
    let a10 = (ref many) |> Array.fold_back_owned (\x acc -> acc * 10 + x + k) 0
    let a11 = Array.foldr_back (\x acc -> acc * 10 + deref x) 0 (ref many)
    let stats = Alloc.since s0
    Test.equal (ref 99i64) (ref a0)
    Test.equal (ref 47i64) (ref a1)
    Test.equal (ref 12345i64) (ref a2)
    Test.equal (ref 430i64) (ref a3)
    Test.equal (ref 75i64) (ref a4)
    Test.equal (ref 45678i64) (ref a5)
    Test.equal (ref 99i64) (ref a6)
    Test.equal (ref 200i64) (ref a7)
    Test.equal (ref 12345i64) (ref a8)
    Test.equal (ref 54321i64) (ref a9)
    Test.equal (ref 87654i64) (ref a10)
    Test.equal (ref 54321i64) (ref a11)
    Test.equal (ref 0i64) (ref stats.allocs)
    Test.equal (ref 0i64) (ref stats.frees)

def run_owned_folds :: ref string -> ref [i64] -> ref [i64] -> ref [i64] -> bool = \base empty one many ->
    let r_empty = Array.fold_owned (\acc _x -> acc + "z") (base + "init") empty
    let r_one = Array.fold_owned (\acc x -> if x == 1 then base + "replaced_long_payload" else acc) (base + "first") one
    let r_many = many |> Array.fold_owned (\acc x -> acc + "_" + str x) (base + "seq")
    r_empty == "0123456789abcdef_0123456789abcdef_init"
        && r_one == "0123456789abcdef_0123456789abcdef_replaced_long_payload"
        && r_many == "0123456789abcdef_0123456789abcdef_seq_1_2_3_4"

test "Array.fold_owned with owned heap string state drops every intermediate accumulator" =
    let empty: [i64] = []
    let one = [1i64]
    let many = [1i64, 2, 3, 4]
    let base = "0123456789abcdef_0123456789abcdef_"
    let s0 = Alloc.snapshot ()
    let ok = run_owned_folds (ref base) (ref empty) (ref one) (ref many)
    let stats = Alloc.since s0
    Test.is_true ok
    Test.is_true (stats.allocs > 0)
    Test.equal (ref stats.allocs) (ref stats.frees)
"#;
    let module = analyze(source).unwrap_or_else(|e| panic!("{}: {}", e.code, e.message));
    for wasm in [false, true] {
        let ir = llvm::emit_target(&module, llvm::Entry::Library, wasm).unwrap();
        assert_eq!(
            ir,
            llvm::emit_target(&module, llvm::Entry::Library, wasm).unwrap()
        );
        for line in ir.lines() {
            if line.contains("call ") {
                assert!(
                    !line.contains("@tz.fn.Array.fold") && !line.contains("@tz.apply."),
                    "expected inline direct fold loop without Array.fold/curried apply calls (wasm={wasm}): {line}"
                );
            }
        }
    }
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
}

#[test]
fn pr39_array_fold_pipeline_falls_back_cleanly_past_specialization_limit() {
    use std::fmt::Write as _;
    let mut source = String::from(
        "def bump_and_slice :: ref mut i64 -> [i64] = \\calls ->\n    deref calls = deref calls + 1\n    [1i64, 2]\n\n",
    );
    for idx in 0..1026 {
        let _ = writeln!(
            source,
            "def f_{idx} :: own i64 -> own i64 -> own i64 -> i64 = \\k acc x -> acc + k * x + {idx}"
        );
    }
    source.push_str(
        "test \"capturing fold pipelines past 1024 specializations fall back without double-evaluating subject\" =\n    let mut calls = 0i64\n    let k = 3i64\n    let mut total = 0i64\n",
    );
    let mut expected_total = 0i64;
    for idx in 0..1026i64 {
        let _ = writeln!(
            source,
            "    total = total + (bump_and_slice (ref mut calls) |> Array.fold_owned (f_{idx} k) 0)"
        );
        expected_total += 3 * (1 + 2) + 2 * idx;
    }
    let _ = writeln!(source, "    Test.equal (ref 1026i64) (ref calls)");
    let _ = writeln!(
        source,
        "    Test.equal (ref {expected_total}i64) (ref total)"
    );

    let module = analyze(&source).unwrap_or_else(|e| panic!("{}: {}", e.code, e.message));
    let report = run_tests(
        &module,
        &TestOptions {
            target: Target::Native,
            optimization: 0,
            ..Default::default()
        },
    )
    .unwrap_or_else(|e| panic!("Native -O0: {}", e.message));
    assert_eq!(report.results.len(), 1);
    assert!(
        report.results[0].failure.is_none(),
        "{:?}\n{}",
        report.results[0].failure,
        report.results[0].output
    );
}

#[test]
fn pr43_direct_array_map_and_effect_proven_map_fold_stream_fusion() {
    let source = r#"
def fold_step :: own i64u -> own i64u -> i64u = \total value ->
    (total ^ value) * 1099511628211i64u

def closure_pipeline_kernel :: own i64 -> own i64u -> (i64u * i64 * i64 * i64)
fn closure_pipeline_kernel size seed =
    let functions = new [i64u -> i64u](4, \key -> \value -> value * 6364136223846793005i64u + (seed ^ key as i64u))
    let pipeline = ref functions
    let values = new [i64u](size, \index -> seed + index as i64u)
    let start = Alloc.snapshot ()
    let mapped = Array.map_owned (\value -> pipeline[(value & 3) as i64] value) (ref values)
    let acc = Array.fold_owned (\total value -> if (value & 1) == 0 then fold_step total value else total) 0i64u (ref mapped)
    let used = Alloc.since start
    let _keep = values.length
    (acc, used.allocs, used.frees, used.bytes)

test "1. nested and piped map -> fold fusion" =
    let empty: [i64] = []
    let xs = new [i64](128, \i -> i + 1)
    let k = 7i64
    let s0 = Alloc.snapshot ()
    let f_empty = Array.fold_owned (\acc x -> acc + x) 42i64 (ref (Array.map_owned (\x -> x * 3) (ref empty)))
    let f_nested = Array.fold_owned (\acc x -> acc + x) 0i64 (ref (Array.map_owned (\x -> x * 2 + k) (ref xs)))
    let f_piped = (ref xs) |> Array.map (\x -> x * 3) |> Array.fold_owned (\acc x -> acc + x) 0i64
    let f_mapr = (ref xs) |> Array.mapr (\x -> deref x * 3) |> Array.fold_owned (\acc x -> acc + x) 0i64
    let f_mapi = (ref xs) |> Array.mapi_owned (\i x -> i * 10 + x) |> Array.foldr (\acc x -> acc + deref x) 0i64
    let f_mapir = Array.fold_owned (\acc x -> acc + x) 0i64 (ref (Array.mapir (\i x -> i + deref x + k) (ref xs)))
    let s_let = Array.map_owned (\x -> x * x) (ref xs)
    let f_let = Array.fold_owned (\acc x -> acc + x) 0i64 (ref s_let)
    let fused_stats = Alloc.since s0
    let _keep = xs.length + empty.length
    Test.equal (ref 0i64) (ref fused_stats.allocs)
    Test.equal (ref 0i64) (ref fused_stats.bytes)
    Test.equal (ref 42i64) (ref f_empty)
    Test.equal (ref (2 * 8256 + 128 * 7)) (ref f_nested)
    Test.equal (ref (3 * 8256)) (ref f_piped)
    Test.equal (ref (3 * 8256)) (ref f_mapr)
    Test.equal (ref (10 * 8128 + 8256)) (ref f_mapi)
    Test.equal (ref (8128 + 8256 + 128 * 7)) (ref f_mapir)
    Test.equal (ref 707264i64) (ref f_let)

test "2. closure_pipeline_kernel fusion" =
    let (cp0, cp0_allocs, _cp0_frees, cp0_bytes) = closure_pipeline_kernel 0 12346i64u
    let (cp_odd, odd_allocs, odd_frees, odd_bytes) = closure_pipeline_kernel 1000 12345i64u
    let (cp1000, cp1000_allocs, cp1000_frees, cp1000_bytes) = closure_pipeline_kernel 1000 12346i64u
    Test.equal (ref 0i64u) (ref cp0)
    Test.equal (ref 0i64) (ref cp0_allocs)
    Test.equal (ref 0i64) (ref cp0_bytes)
    Test.equal (ref 0i64u) (ref cp_odd)
    Test.equal (ref 0i64) (ref odd_allocs)
    Test.equal (ref 0i64) (ref odd_frees)
    Test.equal (ref 0i64) (ref odd_bytes)
    Test.is_true (cp1000 != 0i64u)
    Test.equal (ref 0i64) (ref cp1000_allocs)
    Test.equal (ref 0i64) (ref cp1000_frees)
    Test.equal (ref 0i64) (ref cp1000_bytes)

test "3. standalone Array.map* scalar and owned string" =
    let xs = new [i64](128, \i -> i + 1)
    let k = 7i64
    let s1 = Alloc.snapshot ()
    let ys = Array.map_owned (\x -> x + k) (ref xs)
    let map_stats = Alloc.since s1
    let _keep = xs.length
    Test.equal (ref 1i64) (ref map_stats.allocs)
    Test.equal (ref 1024i64) (ref map_stats.bytes)
    Test.equal (ref 8i64) (ref ys[0])
    Test.equal (ref 135i64) (ref ys[127])
    let long_prefix = "0123456789abcdef_0123456789abcdef_"
    let pref = ref long_prefix
    let run_str_maps = \() ->
        let words = Array.map_owned (\x -> pref + str x) (ref [10i64, 20, 30])
        let tagged = Array.mapir (\i w -> $"{i}:{w}") (ref words)
        tagged[0].length + tagged[2].length
    let (str_stats, str_len) = Alloc.measure run_str_maps
    Test.equal (ref str_stats.allocs) (ref str_stats.frees)
    Test.equal (ref 76i64) (ref str_len)

test "a trapping folder fuses over a silent map and keeps the array of a trapping map" =
    let xs_ok = new [i64](10, \i -> i + 1)
    // A silent map has no trap that the folder could overtake (PS04).
    let s0 = Alloc.snapshot ()
    let mapped_ok = Array.map_owned (\x -> x * 2) (ref xs_ok)
    let div_sum = Array.fold_owned (\acc x -> acc + 1000 / x) 0i64 (ref mapped_ok)
    let used_ok = Alloc.since s0
    Test.equal (ref 0i64) (ref used_ok.allocs)
    Test.equal (ref 0i64) (ref used_ok.bytes)
    Test.equal (ref 1462i64) (ref div_sum)
    // 2000 / x = [2000, 1000, 666, 500, 400, 333, 285, 250, 222, 200], and 1000 / v sums to 25.
    let s1 = Alloc.snapshot ()
    let mapped_trap = Array.map_owned (\x -> 2000 / x) (ref xs_ok)
    let trap_sum = Array.fold_owned (\acc x -> acc + 1000 / x) 0i64 (ref mapped_trap)
    let used_trap = Alloc.since s1
    Test.equal (ref 1i64) (ref used_trap.allocs)
    Test.equal (ref 80i64) (ref used_trap.bytes)
    Test.equal (ref 25i64) (ref trap_sum)
"#;
    let module = analyze(source).unwrap_or_else(|e| panic!("{}: {}", e.code, e.message));
    for wasm in [false, true] {
        let emit_opts = llvm::EmitOptions {
            entry: llvm::Entry::TestRunner,
            wasm,
            wasm_simd128: false,
            debug_output: false,
            runtime_objects: false,
            allocator: llvm::Allocator::Counting,
            f16: llvm::F16Path::Soft,
        };
        let ir = llvm::emit_simplified(&module, emit_opts).unwrap();
        assert_eq!(ir, llvm::emit_simplified(&module, emit_opts).unwrap());
        let cp_body = ir
            .split("@tz.fn.Main.closure_pipeline_kernel(")
            .nth(1)
            .unwrap()
            .split("\n}\n")
            .next()
            .unwrap();
        assert!(
            !cp_body.contains("@tz.fn.Array.map") && !cp_body.contains("@tz.fn.Array.fold"),
            "closure_pipeline_kernel should inline-fuse map+fold (wasm={wasm}):\n{cp_body}"
        );
        assert_eq!(
            cp_body.matches("@tz.alloc(").count(),
            1,
            "closure_pipeline_kernel should allocate only `values`, with zero intermediate `mapped` allocation (wasm={wasm}):\n{cp_body}"
        );
    }
    for target in [Target::Native, Target::Wasm32] {
        // Zero-allocation stream fusion runs with typed-AST simplification (`-O1`..`-O3`, PR70/PR71).
        for optimization in [3] {
            let report = run_tests(
                &module,
                &TestOptions {
                    target,
                    optimization,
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

    // Separate Domain.run test (tracked trap allocator) proving exact trap order when `g` can trap,
    // plus partial prefix cleanup when `Array.map_owned` traps midway producing owned heap strings.
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    {
        let trap_order_source = r#"
test "map traps at index 1 before trapping fold runs on index 0, and owned string map cleans up on trap" =
    let outcome = Domain.run (\() ->
        let xs = [0i64, 99]
        let mapped = Array.map_owned (\x -> { assert (x != 99); x }) (ref xs)
        Array.fold_owned (\acc x -> acc + 100 / x) 0i64 (ref mapped))
    match outcome with
    | Result.Ok _ -> Test.is_true false
    | Result.Error err ->
        Test.is_true (String.contains "assert" (ref err.message))
        Test.is_true (!(String.contains "division" (ref err.message)))

    let str_trap = Domain.run (\() ->
        let xs = [1i64, 2, 3, 4]
        let words = Array.map_owned (\x ->
            assert (x != 3)
            "0123456789abcdef_0123456789abcdef_" + str x) (ref xs)
        words.length)
    match str_trap with
    | Result.Ok _ -> Test.is_true false
    | Result.Error err -> Test.is_true (String.contains "assert" (ref err.message))
"#;
        let trap_mod =
            analyze(trap_order_source).unwrap_or_else(|e| panic!("{}: {}", e.code, e.message));
        for optimization in [0, 3] {
            let report = run_tests(
                &trap_mod,
                &TestOptions {
                    target: Target::Native,
                    optimization,
                    ..Default::default()
                },
            )
            .unwrap_or_else(|e| panic!("Native -O{optimization}: {}", e.message));
            assert_eq!(report.results.len(), 1);
            assert!(
                report.results[0].failure.is_none(),
                "Native -O{optimization}: {:?}\n{}",
                report.results[0].failure,
                report.results[0].output
            );
        }
    }

    // PR #312 review regressions:
    // 1. `Array.foldr` whose accumulator carries a loan (`Maybe<ref i64>`) must NOT fuse into a
    //    single overwritten `mapped_ref_slot` (must keep the heap array alive so the returned
    //    element reference points at element 0's mapped value `100`, not the last iteration's `300`).
    // 2. Folder containing string `+` (e.g. `((ref a) + (ref b)).length`) can allocate/trap and
    //    must NOT reorder ahead of a trapping map callback.
    let review_source = r#"
test "foldr loan-carrying state and string concat in folder preserve soundness" =
    let src = [10i64, 20, 30]
    let mapped = Array.map (\x -> x * 10) (ref src)
    let first_ref = Array.foldr (\acc (elem: ref i64) ->
        match acc with
        | Maybe.Some r -> Maybe.Some r
        | Maybe.None -> Maybe.Some elem) Maybe.None (ref mapped)
    match first_ref with
    | Maybe.Some r -> Test.equal (ref 100i64) r
    | Maybe.None -> Test.is_true false

    let prefix = "hello"
    let suffix = "world"
    let sum = Array.fold (\acc x -> acc + x + ((ref prefix) + (ref suffix)).length) 0i64 (ref (Array.map (\x -> x + 1) (ref src)))
    Test.equal (ref 93i64) (ref sum)
"#;
    let review_mod = analyze(review_source).unwrap_or_else(|e| panic!("{}: {}", e.code, e.message));
    for target in [Target::Native, Target::Wasm32] {
        for optimization in [0, 3] {
            let report = run_tests(
                &review_mod,
                &TestOptions {
                    target,
                    optimization,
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

/// The emitter runs a map in the loop of the fold after it, so it reads the function and the input of
/// the map before the first value of the fold. That value may take either: it gets a copy of the
/// function, and a map whose input it takes keeps a loop of its own.
#[test]
fn the_first_value_of_a_fold_leaves_what_the_map_reads() {
    let source = r#"
record Named { name: string, data: [i64] }
@inline(never)
def kept :: own [i64] -> [i64] = \items -> items
@inline(never)
def name_length :: own Named -> i64 = \n -> n.name.length
def maps_function :: i64 -> i64 = \n ->
    let items = kept [n, n + 1, n + 2, n + 3]
    let inputs = kept [1, 2, 3, 4]
    let f = \x -> items[x % 4] + 10 * x
    let mapped = Array.map_owned f (ref inputs)
    Array.fold_owned (\sum x -> sum * 3 + x) ({ let taken = f; 5 }) (ref mapped)
def piped_function :: i64 -> i64 = \n ->
    let items = kept [n, n + 1, n + 2, n + 3]
    let inputs = kept [1, 2, 3, 4]
    let f = \x -> items[x % 4] + 10 * x
    (ref inputs) |> Array.map_owned f |> Array.fold_owned (\sum x -> sum * 3 + x) ({ let taken = f; 5 })
def maps_input :: own Named -> i64 = \n ->
    let mapped = Array.map_owned (\x -> x * 2) (ref n.data)
    Array.fold_owned (\sum x -> sum * 3 + x) (name_length n) (ref mapped)
def filters_input :: own Named -> i64 = \n ->
    let mapped = Array.map_owned (\x -> x * 2) (ref n.data)
    let some = Array.filter (\x -> x > 9) (ref mapped)
    Array.fold_owned (\sum x -> sum * 3 + x) (name_length n) (ref some)
def folder_takes_input :: own Named -> i64 = \n ->
    let mapped = Array.map_owned (\x -> x * 2) (ref n.data)
    Array.fold_owned (\sum x -> sum * 3 + x + n.name.length) 0 (ref mapped)
def named :: unit -> Named = \() ->
    Named { name: $"a name that does not fit in a short string {4}", data: kept [4, 8] }

test "values" =
    let start = Alloc.snapshot ()
    let functions = (maps_function 4, piped_function 4)
    let inputs = (maps_input (named ()), filters_input (named ()), folder_takes_input (named ()))
    let used = Alloc.since start
    // [15, 26, 37, 44] from 5: 30, 116, 385, 1199.
    assert (functions == (1199, 1199))
    // The name has 44 letters. [8, 16] from 44: 140, 436; [16] from 44: 148; [52, 60] from 0: 52, 216.
    assert (inputs == (436, 148, 216))
    assert (used.allocs == used.frees)
"#;
    let module = analyze(source).unwrap_or_else(|e| panic!("{}: {}", e.code, e.message));
    for (wasm, windows) in CODE {
        let _platform = platform(windows);
        let ir = llvm::emit_simplified(
            &module,
            llvm::EmitOptions {
                entry: llvm::Entry::Library,
                wasm,
                wasm_simd128: false,
                debug_output: false,
                runtime_objects: false,
                allocator: llvm::Allocator::System,
                f16: llvm::F16Path::Soft,
            },
        )
        .unwrap();
        for (name, clones, loops) in [
            ("maps_function", 0, 1),
            ("piped_function", 0, 1),
            ("maps_input", 0, 2),
            ("folder_takes_input", 0, 1),
        ] {
            let body = ir.split(&format!("@tz.fn.Main.{name}(")).nth(1).unwrap();
            let body = body.split("\n}\n").next().unwrap();
            let context = format!("{name} wasm={wasm} windows={windows}\n{body}");
            assert_eq!(
                body.matches("@tz.closure.clone(").count(),
                clones,
                "{context}"
            );
            assert_eq!(body.matches(" = phi i64 [ 0, ").count(), loops, "{context}");
        }
    }
    for target in [Target::Native, Target::Wasm32] {
        for optimization in [0, 3] {
            let options = TestOptions {
                target,
                optimization,
                ..Default::default()
            };
            let report = run_tests(&module, &options)
                .unwrap_or_else(|e| panic!("{target:?} -O{optimization}: {}", e.message));
            let result = &report.results[0];
            assert!(
                result.failure.is_none(),
                "{target:?} -O{optimization}: {:?}\n{}",
                result.failure,
                result.output
            );
        }
    }
}

#[test]
fn pr52_named_function_read_callback_adapter() {
    let source = r#"
def fold_own :: own i64 -> own i64 -> i64 = \total value -> total + value * 3
def pick_second :: own 'a -> own 'a -> 'a = \_ b -> b
def add_gen :: Add<'a> => own 'a -> own 'a -> 'a = \a b -> a + b
def fold_own_i32 :: own i32 -> own i32 -> i32 = \total value -> total + value * 3i32
def fold_ref :: own i64 -> ref i64 -> i64 = \total value -> total + deref value * 3
def double_own :: own i64 -> i64 = \value -> value * 2
def ignore_iteri :: own i64 -> own i64 -> unit = \_ _ -> ()
def fold_with :: own i64 -> own i64 -> own i64 -> i64 = \k total value -> total + value * k

def named_adapter_kernel :: own i64 -> (i64 * i64)
fn named_adapter_kernel n =
    let xs = new [i64](n, \i -> i + 1)
    let a = (ref xs) |> Array.map double_own |> Array.fold fold_own 0i64
    let b = Array.fold Int.max 0i64 (ref xs)
    (a, b)

test "1. named function read callbacks allocate zero times and match lambdas" =
    let xs = new [i64](128, \i -> i + 1)
    let ys = new [|i64|](128, \i -> i + 1)
    let ys32 = new [|i32|](128, \i -> (i + 1) as i32)
    let mut iteri_sum = 0i64
    let s0 = Alloc.snapshot ()
    let r_lam = (ref xs) |> Array.map (\x -> x * 2) |> Array.fold (\t v -> t + v * 3) 0i64
    let r_pipe = (ref xs) |> Array.map (\x -> x * 2) |> Array.fold fold_own 0i64
    let r_pipe_both = (ref xs) |> Array.map double_own |> Array.fold fold_own 0i64
    let r_nest = Array.fold fold_own 0i64 (ref (Array.map (\x -> x * 2) (ref xs)))
    let r_ref = (ref xs) |> Array.map (\x -> x * 2) |> Array.fold fold_ref 0i64
    let r_owned = (ref xs) |> Array.map (\x -> x * 2) |> Array.fold_owned fold_own 0i64
    let r_max_named = Array.fold Int.max 0i64 (ref xs)
    let r_max_lam = Array.fold (\m v -> Int.max m v) 0i64 (ref xs)
    let r_gen_last = Array.fold pick_second 0i64 (ref xs)
    let r_gen_fold = Array.fold add_gen 0i64 (ref xs)
    let r_gen_pipe = (ref xs) |> Array.map double_own |> Array.fold add_gen 0i64
    let r_list32_named = List.fold fold_own_i32 0i32 (ref ys32)
    let r_list32_lam = List.fold (\t v -> t + v * 3i32) 0i32 (ref ys32)
    Array.iteri ignore_iteri (ref xs)
    Array.iteri (\i v -> { iteri_sum = iteri_sum + i + v; () }) (ref xs)
    let u0 = Alloc.since s0
    let s_ln = Alloc.snapshot ()
    let r_list_named = List.fold fold_own 0i64 (ref ys)
    let u_ln = Alloc.since s_ln
    let s_gl = Alloc.snapshot ()
    let r_gen_list = List.fold add_gen 0i64 (ref ys)
    let u_gl = Alloc.since s_gl
    let s_ll = Alloc.snapshot ()
    let r_list_lam = List.fold (\t v -> t + v * 3) 0i64 (ref ys)
    let u_ll = Alloc.since s_ll
    let _keep = xs.length + ys.length + ys32.length
    Test.equal (ref 0i64) (ref u0.allocs)
    Test.equal (ref 0i64) (ref u0.bytes)
    Test.equal (ref u_ll.allocs) (ref u_ln.allocs)
    Test.equal (ref u_ll.bytes) (ref u_ln.bytes)
    Test.equal (ref u_ll.allocs) (ref u_gl.allocs)
    Test.equal (ref u_ll.bytes) (ref u_gl.bytes)
    Test.equal (ref r_lam) (ref r_pipe)
    Test.equal (ref r_lam) (ref r_pipe_both)
    Test.equal (ref r_lam) (ref r_nest)
    Test.equal (ref r_lam) (ref r_ref)
    Test.equal (ref r_lam) (ref r_owned)
    Test.equal (ref r_max_lam) (ref r_max_named)
    Test.equal (ref 128i64) (ref r_gen_last)
    Test.equal (ref 8256i64) (ref r_gen_fold)
    Test.equal (ref 16512i64) (ref r_gen_pipe)
    Test.equal (ref 8256i64) (ref r_gen_list)
    Test.equal (ref r_list32_lam) (ref r_list32_named)
    Test.equal (ref r_list_lam) (ref r_list_named)
    Test.equal (ref (8128i64 + 8256i64)) (ref iteri_sum)

test "2. non-function-ref callbacks still evaluate construction once and match results" =
    let (ka, kb) = named_adapter_kernel 16
    Test.equal (ref 816i64) (ref ka)
    Test.equal (ref 16i64) (ref kb)
    let xs = new [i64](16, \i -> i + 1)
    let k = 3i64
    let local_fn: i64 -> i64 -> i64 = \t v -> t + v * k
    let partial_fn = fold_with k
    let mut make_calls = 0i64
    let r_local = Array.fold local_fn 0i64 (ref xs)
    let r_partial = Array.fold partial_fn 0i64 (ref xs)
    let r_made = Array.fold ({ make_calls = make_calls + 1; fold_own }) 0i64 (ref xs)
    let _keep = xs.length
    Test.equal (ref 408i64) (ref r_local)
    Test.equal (ref 408i64) (ref r_partial)
    Test.equal (ref 408i64) (ref r_made)
    Test.equal (ref 1i64) (ref make_calls)
"#;
    let module = tsuzuri::analyze_current(source).unwrap_or_else(|e| {
        let line = source[..e.span.start].lines().count();
        panic!("line {line} {}: {}", e.code, e.message);
    });
    for wasm in [false, true] {
        let emit_opts = llvm::EmitOptions {
            entry: llvm::Entry::TestRunner,
            wasm,
            wasm_simd128: false,
            debug_output: false,
            runtime_objects: false,
            allocator: llvm::Allocator::Counting,
            f16: llvm::F16Path::Soft,
        };
        let ir = llvm::emit_simplified(&module, emit_opts).unwrap();
        assert_eq!(ir, llvm::emit_simplified(&module, emit_opts).unwrap());
        let kernel = ir
            .split("@tz.fn.Main.named_adapter_kernel(")
            .nth(1)
            .unwrap()
            .split("\n}\n")
            .next()
            .unwrap();
        assert_eq!(
            kernel.matches("@tz.alloc(").count(),
            1,
            "named_adapter_kernel should allocate only `xs`, zero adapter/intermediate allocs (wasm={wasm}):\n{kernel}"
        );
        assert!(
            !kernel.contains("@tz.closure.drop") && !kernel.contains("@tz.desc."),
            "named_adapter_kernel should have no closure drop or curried descriptor (wasm={wasm}):\n{kernel}"
        );
    }
    for target in [Target::Native, Target::Wasm32] {
        // Zero-allocation stream fusion runs with typed-AST simplification (`-O1`..`-O3`, PR70/PR71).
        for optimization in [3] {
            let report = run_tests(
                &module,
                &TestOptions {
                    target,
                    optimization,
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
        .unwrap_or_else(|e| panic!("Fast -O0: {}", e.message));
        assert_eq!(report.results.len(), 2);
        for result in &report.results {
            // `test "1."` asserts zero intermediate allocations from PR70/PR71 stream fusion,
            // which runs at `-O1`..`-O3` (`simplify`); `-O0` Fast backend skips simplification.
            if result.case.name.starts_with("1. ") {
                continue;
            }
            assert!(
                result.failure.is_none(),
                "Fast -O0 {}: {:?}\n{}",
                result.case.name,
                result.failure,
                result.output
            );
        }
    }
}

#[test]
fn pr52_multi_stage_array_pipeline_fusion() {
    let source = r#"
def step_fold :: own i64 -> own i64 -> i64 = \acc x -> acc * 31 + x

def filter_pipeline_kernel :: own i64 -> i64
fn filter_pipeline_kernel n =
    let xs = new [i64](n, \i -> i + 1)
    (ref xs) |> Array.map (\x -> x * 3 + 1) |> Array.filter (\x -> x % 2 == 0) |> Array.fold (\acc x -> step_fold acc x) 0i64

def map_map_kernel :: own i64 -> i64
fn map_map_kernel n =
    let xs = new [i64](n, \i -> i + 1)
    (ref xs) |> Array.map (\x -> x * 2) |> Array.map (\x -> x + 5) |> Array.fold (\acc x -> acc + x) 0i64

test "1. multi-stage shapes, indices, empty/all-drop/all-keep, dropping source, let chains" =
    Test.is_true (filter_pipeline_kernel 16 != 0)
    Test.equal (ref 352i64) (ref (map_map_kernel 16))
    let empty: [i64] = []
    let xs = new [i64](64, \i -> i + 1)
    let words = new [string](6, \i -> "0123456789abcdef_0123456789abcdef_" + str (i * 10))
    let k = 5i64

    // Empty, all-dropped, all-kept
    let r_empty = (ref empty) |> Array.map (\x -> x * 2) |> Array.filter (\x -> x > 0) |> Array.fold (\a x -> a + x) 99i64
    let r_none = (ref xs) |> Array.filter (\x -> x < 0) |> Array.fold (\a x -> a + x) 77i64
    let r_all = (ref xs) |> Array.where (\x -> x > 0) |> Array.fold (\a x -> a + x) 0i64

    // Shapes: filter->fold, map->filter->fold, filter->map->fold, map->map->fold, map->filter->map->fold
    let r_f_fold = Array.fold (\a x -> a + x) 0i64 (ref (Array.filter (\x -> x % 2 == 0) (ref xs)))
    let r_mf_pipe = (ref xs) |> Array.map (\x -> x * 2 + 1) |> Array.filter (\x -> x % 3 == 0) |> Array.fold (\a x -> a + x) 0i64
    let r_mf_nest = Array.foldr (\a x -> a + deref x) 0i64 (ref (Array.where (\x -> x % 3 == 0) (ref (Array.map_owned (\x -> x * 2 + 1) (ref xs)))))
    let r_mf_mixed = Array.fold (\a x -> a + x) 0i64 (ref ((ref xs) |> Array.map (\x -> x * 2 + 1) |> Array.filter (\x -> x % 3 == 0)))
    let r_fm = (ref xs) |> Array.filter (\x -> x % 4 == 0) |> Array.map (\x -> x * 10 + k) |> Array.fold (\a x -> a + x) 0i64
    let r_mm = (ref xs) |> Array.map (\x -> x + 1) |> Array.map_owned (\x -> x * 2) |> Array.fold_owned (\a x -> a + x) 0i64
    let r_mfm = (ref xs) |> Array.map (\x -> x + 2) |> Array.filter (\x -> x % 2 == 0) |> Array.map (\x -> x * 3) |> Array.fold (\a x -> a + x) 0i64

    // Post-filter mapi / mapir indices must restart from 0 for filtered elements
    let small = [10i64, 15, 20, 25, 30, 35, 40]
    let r_mapi = (ref small) |> Array.filter (\x -> x % 10 == 0) |> Array.mapi (\i x -> i * 1000 + x) |> Array.fold (\a x -> a + x) 0i64
    let r_mapir = (ref small) |> Array.where (\x -> x % 10 == 0) |> Array.mapir (\i x -> i * 1000 + deref x) |> Array.fold (\a x -> a + x) 0i64
    // Double filter -> mapi
    let r_ff_mapi = (ref small) |> Array.filter (\x -> x % 10 == 0) |> Array.filter (\x -> x >= 20) |> Array.mapi (\i x -> i * 100 + x) |> Array.fold (\a x -> a + x) 0i64

    // Dropping source element (string) -> map -> filter -> fold
    let r_str = (ref words) |> Array.map (\s -> s.length) |> Array.filter (\len -> len % 2 == 0) |> Array.fold (\a x -> a + x) 0i64

    // Phase 2: single-use let chains and mixed let + inline
    let a1 = Array.map (\x -> x * 2 + 1) (ref xs)
    let b1 = Array.filter (\x -> x % 3 == 0) (ref a1)
    let r_let_chain = Array.fold (\a x -> a + x) 0i64 (ref b1)

    let a2 = (ref xs) |> Array.map (\x -> x + 1)
    let b2 = Array.map (\x -> x * 2) (ref a2)
    let r_let_mm = Array.fold (\a x -> a + x) 0i64 (ref b2)

    let a3 = Array.filter (\x -> x % 4 == 0) (ref xs)
    let r_let_mixed = Array.fold (\a x -> a + x) 0i64 (ref (Array.map (\x -> x * 10 + k) (ref a3)))

    let _keep = xs.length + empty.length + small.length + words.length
    Test.equal (ref 99i64) (ref r_empty)
    Test.equal (ref 77i64) (ref r_none)
    Test.equal (ref 2080i64) (ref r_all)
    Test.equal (ref 1056i64) (ref r_f_fold)
    Test.equal (ref r_mf_pipe) (ref r_mf_nest)
    Test.equal (ref r_mf_pipe) (ref r_mf_mixed)
    Test.equal (ref r_mf_pipe) (ref r_let_chain)
    Test.equal (ref 5520i64) (ref r_fm)
    Test.equal (ref r_fm) (ref r_let_mixed)
    Test.equal (ref 4288i64) (ref r_mm)
    Test.equal (ref r_mm) (ref r_let_mm)
    Test.equal (ref 3360i64) (ref r_mfm)
    // small filtered (%10==0) -> [10, 20, 30, 40], mapi -> [10, 1020, 2030, 3040], sum = 6100
    Test.equal (ref 6100i64) (ref r_mapi)
    Test.equal (ref 6100i64) (ref r_mapir)
    // double filtered -> [20, 30, 40], mapi -> [20, 130, 240], sum = 390
    Test.equal (ref 390i64) (ref r_ff_mapi)
    // words: i=0 -> "0123...0" len 35 (odd), i=1..5 -> "0123...10..50" len 36 (even), 5 * 36 = 180
    Test.equal (ref 180i64) (ref r_str)

test "2. map->map->fold has zero intermediate allocations on both native and wasm" =
    let xs = new [i64](128, \i -> i + 1)
    let s0 = Alloc.snapshot ()
    let r1 = (ref xs) |> Array.map (\x -> x * 2) |> Array.map (\x -> x + 3) |> Array.fold (\a x -> a + x) 0i64
    let a = Array.map (\x -> x * 2) (ref xs)
    let b = Array.map (\x -> x + 3) (ref a)
    let r2 = Array.fold (\acc x -> acc + x) 0i64 (ref b)
    let u = Alloc.since s0
    let _keep = xs.length
    Test.equal (ref 0i64) (ref u.allocs)
    Test.equal (ref 0i64) (ref u.bytes)
    Test.equal (ref r1) (ref r2)

test "3. non-fused chains preserve results and allocate expected intermediates" =
    let xs = new [i64](10, \i -> i + 1)
    // Trapping predicate: filter cannot fuse with a preceding map that traps (D4 keeps map unfused)
    let s1 = Alloc.snapshot ()
    let r_trap_pred = (ref xs) |> Array.map (\x -> 100 / x) |> Array.filter (\x -> 100 / x > 5) |> Array.fold (\a x -> a + x) 0i64
    let u1 = Alloc.since s1
    Test.is_true (u1.allocs >= 1)
    // mapped = [100,50,33,25,20,16,14,12,11,10], 100/x > 5 keeps x <= 16 -> [16,14,12,11,10], sum = 63
    Test.equal (ref 63i64) (ref r_trap_pred)
    // A silent map has no trap that the predicate could overtake, so the map fuses (PS04)
    let r_silent_map = (ref xs) |> Array.map (\x -> x * 2) |> Array.filter (\x -> 100 / x > 5) |> Array.fold (\a x -> a + x) 0i64
    // mapped = [2,4,6,8,10,12,14,16,18,20], 100/x > 5 keeps x <= 16 -> [2,4,6,8,10,12,14,16], sum = 72
    Test.equal (ref 72i64) (ref r_silent_map)

    // PS08 (FP-D10): non-Copy string elements without user Drop now fuse cleanly with zero leaks.
    let s2 = Alloc.snapshot ()
    let r_drop_mid = (ref xs) |> Array.map (\x -> "0123456789abcdef_0123456789abcdef_" + str x) |> Array.map (\s -> s.length) |> Array.fold (\a x -> a + x) 0i64
    let u2 = Alloc.since s2
    Test.equal (ref u2.allocs) (ref u2.frees)
    Test.equal (ref 351i64) (ref r_drop_mid)

    // Impure (Debug.trace) filter does not fuse at all
    let s3 = Alloc.snapshot ()
    let r_debug = (ref xs) |> Array.map (\x -> x + 1) |> Array.filter (\x -> { Debug.trace "p"; x % 2 == 0 }) |> Array.fold (\a x -> a + x) 0i64
    let u3 = Alloc.since s3
    Test.is_true (u3.allocs >= 2)
    Test.equal (ref 30i64) (ref r_debug)
    let _keep = xs.length
"#;
    let module =
        tsuzuri::analyze_current(source).unwrap_or_else(|e| panic!("{}: {}", e.code, e.message));

    // Separate module without `Alloc.*` so we can inspect `--allocator host` WASM IR as well.
    let ir_source = r#"
def step_fold :: own i64 -> own i64 -> i64 = \acc x -> acc * 31 + x

def filter_pipeline_kernel :: own i64 -> i64
fn filter_pipeline_kernel n =
    let xs = new [i64](n, \i -> i + 1)
    (ref xs) |> Array.map (\x -> x * 3 + 1) |> Array.filter (\x -> x % 2 == 0) |> Array.fold (\acc x -> step_fold acc x) 0i64

def map_map_kernel :: own i64 -> i64
fn map_map_kernel n =
    let xs = new [i64](n, \i -> i + 1)
    (ref xs) |> Array.map (\x -> x * 2) |> Array.map (\x -> x + 5) |> Array.fold (\acc x -> acc + x) 0i64

def main :: unit -> i32 = \() ->
    let _a = filter_pipeline_kernel 16
    let _b = map_map_kernel 16
    0i32
"#;
    let ir_module =
        tsuzuri::analyze_current(ir_source).unwrap_or_else(|e| panic!("{}: {}", e.code, e.message));

    // Native + WASM Host IR: filter_pipeline_kernel and map_map_kernel fuse completely
    for (wasm, allocator) in [
        (false, llvm::Allocator::System),
        (true, llvm::Allocator::Host),
    ] {
        let emit_opts = llvm::EmitOptions {
            entry: llvm::Entry::Console,
            wasm,
            wasm_simd128: false,
            debug_output: false,
            runtime_objects: false,
            allocator,
            f16: llvm::F16Path::Soft,
        };
        let ir = llvm::emit_simplified(&ir_module, emit_opts).unwrap();
        assert_eq!(ir, llvm::emit_simplified(&ir_module, emit_opts).unwrap());
        for kernel_name in ["filter_pipeline_kernel", "map_map_kernel"] {
            let body = ir
                .split(&format!("@tz.fn.Main.{kernel_name}("))
                .nth(1)
                .unwrap()
                .split("\n}\n")
                .next()
                .unwrap();
            assert!(
                body.matches("@tz.alloc(").count() <= 1,
                "{kernel_name} should allocate at most source `xs` (0 when fused into `new` too) (wasm={wasm}, allocator={allocator:?}):\n{body}"
            );
            assert!(
                !body.contains("@tz.desc.Array.")
                    && !body.contains("@tz.fn.Array.")
                    && !body.contains("@tz.fn.Vec.")
                    && !body.contains("call %tz.closure "),
                "{kernel_name} should have no Array/Vec calls or indirect closure calls (wasm={wasm}, allocator={allocator:?}):\n{body}"
            );
        }
    }

    // WASM limited heap (D2 + PS08): `Array.map |> Array.filter` fuses with a pre-loop
    // `WasmHeapFits` check while the growing `filter` builder (`Vec.push_mut` / `Vec.to_array`)
    // is NOT eliminated (E7); `map_map_kernel` fuses with 2 `heap_fits` checks.
    {
        let wasm_limited = llvm::EmitOptions {
            entry: llvm::Entry::Console,
            wasm: true,
            wasm_simd128: false,
            debug_output: false,
            runtime_objects: false,
            allocator: llvm::Allocator::Counting,
            f16: llvm::F16Path::Soft,
        };
        let ir = llvm::emit_simplified(&ir_module, wasm_limited).unwrap();
        let fp_body = ir
            .split("@tz.fn.Main.filter_pipeline_kernel(")
            .nth(1)
            .unwrap()
            .split("\n}\n")
            .next()
            .unwrap();
        assert!(
            fp_body.contains("@tz.builtin.$wasm.__heap_fits.")
                && fp_body.contains("@tz.fn.$builtin.Vec.push_mut.")
                && fp_body.contains("@tz.fn.$builtin.Vec.to_array."),
            "WASM limited heap must keep pre-loop heap_fits and growing Vec builder in filter_pipeline_kernel:\n{fp_body}"
        );
        let mm_body = ir
            .split("@tz.fn.Main.map_map_kernel(")
            .nth(1)
            .unwrap()
            .split("\n}\n")
            .next()
            .unwrap();
        assert!(
            mm_body.matches("@tz.alloc(").count() <= 1,
            "WASM limited heap should still fuse map_map_kernel (0 when fused into `new` too):\n{mm_body}"
        );
        let heap_fits = mm_body.matches("@tz.wasm.heap_fits(").count()
            + mm_body.matches("@tz.builtin.$wasm.__heap_fits.").count();
        assert!(
            heap_fits >= 2,
            "WASM limited heap must emit heap_fits for both map stages:\n{mm_body}"
        );
    }

    // `-g` (debug info): must NOT fuse
    {
        let dbg_opts = llvm::EmitOptions {
            entry: llvm::Entry::Console,
            wasm: false,
            wasm_simd128: false,
            debug_output: false,
            runtime_objects: false,
            allocator: llvm::Allocator::System,
            f16: llvm::F16Path::Soft,
        };
        let ir = llvm::emit_with_debug_info(
            &ir_module,
            dbg_opts,
            &[tsuzuri::trap::TrapSource {
                path: "Main.tz",
                text: ir_source,
            }],
            false,
            false,
        )
        .unwrap()
        .ir;
        let fp_body = ir
            .split("@tz.fn.Main.filter_pipeline_kernel(")
            .nth(1)
            .unwrap()
            .split("\n}\n")
            .next()
            .unwrap();
        assert!(
            fp_body.matches("@tz.specialized.").count() >= 3
                || (fp_body.matches("@tz.alloc(").count() >= 2
                    && (fp_body.contains("@tz.desc.Array.") || fp_body.contains("@tz.fn.Array."))),
            "-g debug build must NOT fuse filter_pipeline_kernel:\n{fp_body}"
        );
    }

    // Native + Wasm32 × -O0/-O3 execution
    for target in [Target::Native, Target::Wasm32] {
        // Zero-allocation stream fusion runs with typed-AST simplification (`-O1`..`-O3`, PR70/PR71).
        for optimization in [3] {
            let report = run_tests(
                &module,
                &TestOptions {
                    target,
                    optimization,
                    ..Default::default()
                },
            )
            .unwrap_or_else(|e| panic!("{target:?} -O{optimization}: {}", e.message));
            assert_eq!(report.results.len(), 3);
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

    // Native-only zero-allocation assertion for filter chains & D4 partial suffix fusion
    // (WASM `Alloc` tests use counting limited heap where filter chains stay unfused per D2)
    let native_alloc_source = r#"
test "native filter chains allocate zero times and D4 partial fusion allocates only unfused prefix" =
    let xs = new [i64](128, \i -> i + 1)
    let s0 = Alloc.snapshot ()
    let r1 = (ref xs) |> Array.map (\x -> x * 3 + 1) |> Array.filter (\x -> x % 2 == 0) |> Array.fold (\a x -> a + x) 0i64
    let r2 = (ref xs) |> Array.filter (\x -> x % 2 == 0) |> Array.mapi (\i x -> i + x) |> Array.fold (\a x -> a + x) 0i64
    let a = Array.map (\x -> x * 3 + 1) (ref xs)
    let b = Array.filter (\x -> x % 2 == 0) (ref a)
    let r3 = Array.fold (\acc x -> acc + x) 0i64 (ref b)
    let u0 = Alloc.since s0
    Test.equal (ref 0i64) (ref u0.allocs)
    Test.equal (ref 0i64) (ref u0.bytes)
    Test.equal (ref r1) (ref r3)
    Test.is_true (r2 > 0)

    // D4 partial fusion: head map has Debug.trace (impure), suffix filter |> fold still fuses
    let s1 = Alloc.snapshot ()
    let r_partial = (ref xs)
        |> Array.map (\x -> { if x < 0 then { let _ = Debug.trace "m"; () } else (); x * 2 })
        |> Array.filter (\x -> x % 4 == 0)
        |> Array.fold (\acc x -> acc + x) 0i64
    let u1 = Alloc.since s1
    // Only the impure map's 128 * 8 = 1024-byte intermediate array is allocated; filter |> fold adds 0.
    Test.equal (ref 1i64) (ref u1.allocs)
    Test.equal (ref 1024i64) (ref u1.bytes)
    Test.equal (ref 8320i64) (ref r_partial)

    // A trapping predicate fuses with a silent map, which has no trap to overtake (PS04).
    // mapped = 2, 4 .. 256, and 1000 / x > 5 keeps x <= 166: 2 + 4 + .. + 166 = 6972.
    let s2 = Alloc.snapshot ()
    let r_trap_pred = (ref xs) |> Array.map (\x -> x * 2) |> Array.filter (\x -> 1000 / x > 5) |> Array.fold (\a x -> a + x) 0i64
    let u2 = Alloc.since s2
    Test.equal (ref 0i64) (ref u2.allocs)
    Test.equal (ref 6972i64) (ref r_trap_pred)
    let _keep = xs.length
"#;
    let native_alloc_mod = tsuzuri::analyze_current(native_alloc_source)
        .unwrap_or_else(|e| panic!("{}: {}", e.code, e.message));
    // Zero-allocation stream fusion runs with typed-AST simplification (`-O1`..`-O3`, PR70/PR71).
    let optimization = 3;
    let report = run_tests(
        &native_alloc_mod,
        &TestOptions {
            target: Target::Native,
            optimization,
            ..Default::default()
        },
    )
    .unwrap_or_else(|e| panic!("Native -O{optimization}: {}", e.message));
    assert_eq!(report.results.len(), 1);
    assert!(
        report.results[0].failure.is_none(),
        "Native -O{optimization}: {:?}\n{}",
        report.results[0].failure,
        report.results[0].output
    );

    // `--overflow-report` keeps overflowing stages unfused so report order is preserved
    // (native allocation count > 0 for the overflowing `map`/`fold` boundary; PB60 light simplify
    // in `-O0` `tsuzuri test` still fuses the non-overflowing `filter` stage safely).
    {
        let overflow_source = r#"
test "overflow-report disables pipeline fusion" =
    let xs = new [i64](16, \i -> i + 1)
    let s0 = Alloc.snapshot ()
    let r = (ref xs) |> Array.map (\x -> x * 2) |> Array.filter (\x -> x % 4 == 0) |> Array.fold (\a x -> a + x) 0i64
    let u = Alloc.since s0
    let _keep = xs.length
    Test.is_true (u.allocs >= 1)
    Test.equal (ref 144i64) (ref r)
"#;
        let overflow_mod = tsuzuri::analyze_current(overflow_source)
            .unwrap_or_else(|e| panic!("{}: {}", e.code, e.message));
        let report = run_tests(
            &overflow_mod,
            &TestOptions {
                target: Target::Native,
                optimization: 0,
                overflow: Some(tsuzuri::driver::OverflowTests {
                    fail: false,
                    sources: vec![tsuzuri::overflow::Source {
                        path: "Main.tz".to_owned(),
                        text: overflow_source.to_owned(),
                        reported: true,
                    }],
                }),
                ..Default::default()
            },
        )
        .unwrap_or_else(|e| panic!("OverflowReport: {}", e.message));
        assert_eq!(report.results.len(), 1);
        assert!(
            report.results[0].failure.is_none(),
            "OverflowReport: {:?}\n{}",
            report.results[0].failure,
            report.results[0].output
        );
    }

    // Fast backend (`Backend::Fast`) at -O0 (skip zero-alloc fusion assertions, which run at `-O1`..`-O3`)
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
        .unwrap_or_else(|e| panic!("Fast -O0: {}", e.message));
        for result in &report.results {
            if result.case.name.starts_with("2. ") {
                continue;
            }
            assert!(
                result.failure.is_none(),
                "Fast -O0 {}: {:?}\n{}",
                result.case.name,
                result.failure,
                result.output
            );
        }
    }

    // WASM limited heap (D2 / F11): 2nd intermediate map array exceeding 16 MiB still traps
    {
        let f11_source = r#"
test "wasm limited heap traps when 2nd fused map intermediate exceeds 16 MiB" =
    let xs = new [i8](2200000, \_ -> 1i8)
    let r = (ref xs) |> Array.map (\x -> x + 1i8) |> Array.map (\x -> x as i64) |> Array.fold (\a x -> a + x) 0i64
    Test.is_true (r > 0)
"#;
        let f11_mod = tsuzuri::analyze_current(f11_source)
            .unwrap_or_else(|e| panic!("{}: {}", e.code, e.message));
        let report = run_tests(
            &f11_mod,
            &TestOptions {
                target: Target::Wasm32,
                optimization: 3,
                ..Default::default()
            },
        )
        .unwrap_or_else(|e| panic!("Wasm32 F11: {}", e.message));
        assert_eq!(report.results.len(), 1);
        assert!(
            report.results[0].failure.is_some(),
            "Wasm32 limited heap should trap on 2nd map > 16 MiB"
        );
    }

    // Trap order (`Domain.run`, macOS/Linux):
    // 1. Head traps at index 1 while later filter would trap at index 0 -> unfused prefix preserves assert trap.
    // 2. Head traps at index 1 while later filter is pure -> fused chain preserves assert trap.
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    {
        let trap_order_source = r#"
test "multi-stage trap order preserved for trapping and pure later stages" =
    let outcome_unfused = Domain.run (\() ->
        let xs = [0i64, 99]
        (ref xs)
            |> Array.map (\x -> { assert (x != 99); x })
            |> Array.filter (\x -> 100 / x > 0)
            |> Array.fold (\acc x -> acc + x) 0i64)
    match outcome_unfused with
    | Result.Ok _ -> Test.is_true false
    | Result.Error err ->
        Test.is_true (String.contains "assert" (ref err.message))
        Test.is_true (!(String.contains "division" (ref err.message)))

    let outcome_fused = Domain.run (\() ->
        let xs = [0i64, 99]
        (ref xs)
            |> Array.map (\x -> { assert (x != 99); x + 1 })
            |> Array.filter (\x -> x % 2 == 0)
            |> Array.fold (\acc x -> acc + x) 0i64)
    match outcome_fused with
    | Result.Ok _ -> Test.is_true false
    | Result.Error err ->
        Test.is_true (String.contains "assert" (ref err.message))
"#;
        let trap_mod = tsuzuri::analyze_current(trap_order_source)
            .unwrap_or_else(|e| panic!("{}: {}", e.code, e.message));
        for optimization in [0, 3] {
            let report = run_tests(
                &trap_mod,
                &TestOptions {
                    target: Target::Native,
                    optimization,
                    ..Default::default()
                },
            )
            .unwrap_or_else(|e| panic!("Native -O{optimization}: {}", e.message));
            assert_eq!(report.results.len(), 1);
            assert!(
                report.results[0].failure.is_none(),
                "Native -O{optimization}: {:?}\n{}",
                report.results[0].failure,
                report.results[0].output
            );
        }
    }
}

#[test]
fn pm33_sort_buffer_theft_and_single_scratch_mut_sort() {
    let source = r#"record Item { key: i64, id: i64 }

def cmp_item :: own Item -> own Item -> i64
fn cmp_item a b = a.key - b.key

def make_items :: own i64 -> [Item]
fn make_items n = new [Item](n, \i -> Item { key: ((i * 37 + 11) % 29), id: i })

def is_stable_items :: ref [Item] -> own i64 -> bool
fn is_stable_items arr n =
    let mut ok = arr.length == n
    for i in 1i64 ..< arr.length do
        let a = arr[i - 1]
        let b = arr[i]
        if !(a.key < b.key || (a.key == b.key && a.id < b.id)) then ok = false
    ok

test "1. last-use local, rvalue, and pipeline Array.sort_with steal input buffer (2 total allocs)" =
    let s0 = Alloc.snapshot ()
    let ok_direct = (\() ->
        let items = make_items 200
        let sorted = Array.sort_with cmp_item (ref items)
        is_stable_items (ref sorted) 200
    ) ()
    let u0 = Alloc.since s0
    Test.is_true ok_direct
    Test.equal (ref 2i64) (ref u0.allocs)
    Test.equal (ref 2i64) (ref u0.frees)
    Test.equal (ref (200i64 * 16 * 2)) (ref u0.bytes)

    let s1 = Alloc.snapshot ()
    let ok_pipe = (\() ->
        let items = make_items 200
        let sorted = items |> Array.sort_with cmp_item
        is_stable_items (ref sorted) 200
    ) ()
    let u1 = Alloc.since s1
    Test.is_true ok_pipe
    Test.equal (ref 2i64) (ref u1.allocs)
    Test.equal (ref 2i64) (ref u1.frees)

    let s2 = Alloc.snapshot ()
    let ok_rvalue = (\() ->
        let sorted = Array.sort_with cmp_item (make_items 200)
        is_stable_items (ref sorted) 200
    ) ()
    let u2 = Alloc.since s2
    Test.is_true ok_rvalue
    Test.equal (ref 2i64) (ref u2.allocs)
    Test.equal (ref 2i64) (ref u2.frees)

test "2. non-stealable cases preserve original array and avoid double-free or invalid free" =
    // (a) input read after sort
    let items = make_items 64
    let orig0 = items[0].key
    let s_live = Alloc.snapshot ()
    let sorted = Array.sort_with cmp_item (ref items)
    let u_live = Alloc.since s_live
    Test.is_true (is_stable_items (ref sorted) 64 && items[0].key == orig0 && items.length == 64)
    Test.equal (ref 2i64) (ref u_live.allocs)

    // (b) comparator captures input
    let cap_items = make_items 64
    let cap0 = cap_items[0].key
    let s_cap = Alloc.snapshot ()
    let cap_sorted = Array.sort_with (\a b -> (a.key + cap_items[0].key) - (b.key + cap_items[0].key)) (ref cap_items)
    let u_cap = Alloc.since s_cap
    Test.is_true (is_stable_items (ref cap_sorted) 64 && cap_items[0].key == cap0)
    Test.equal (ref 2i64) (ref u_cap.allocs)

    // (c) Frame::Array stack-allocated small array and static constant literal
    let stack_arr = new [i64](8, \i -> 8 - i)
    let sorted_stack = Array.sort_with (\a b -> a - b) (ref stack_arr)
    let sorted_lit = Array.sort_with (\a b -> a - b) [5i64, 1, 4, 2, 3]
    Test.is_true (sorted_stack[0] == 1 && sorted_stack[7] == 8 && sorted_lit[0] == 1 && sorted_lit[4] == 5)

    // (d) loop reuse keeps input intact across iterations
    let loop_items = make_items 40
    let mut loop_ok = true
    for _ in 0i64 ..< 3 do
        let r = Array.sort_with cmp_item (ref loop_items)
        if !is_stable_items (ref r) 40 || loop_items[0].key != 11 then loop_ok = false
    Test.is_true loop_ok

    // (e) conditional branch stealing on one branch only
    let s_br = Alloc.snapshot ()
    let br_ok = (\() ->
        let mut ok = true
        for pick in [true, false] do
            let xs = make_items 40
            let out = if pick then Array.sort_with cmp_item (ref xs) else make_items 40
            if out.length != 40 then ok = false
        ok
    ) ()
    let u_br = Alloc.since s_br
    Test.is_true br_ok
    Test.equal (ref u_br.allocs) (ref u_br.frees)

test "3. needs_drop (Copy + Drop) elements have balanced allocs and zero double-free on steal and mut sort" =
    let s0 = Alloc.snapshot ()
    let ok = (\() ->
        let rows = new [[i64]](40, \i -> [((40 - i) % 11), i])
        let sorted = Array.sort_with (\a b -> a[0] - b[0]) (ref rows)
        let mut mut_rows = new [[i64]](40, \i -> [((40 - i) % 11), i])
        Array.sort_with_mut (\a b -> a[0] - b[0]) (ref mut mut_rows)
        let mut by_rows = new [[i64]](40, \i -> [((40 - i) % 11), i])
        Array.sort_by_mut (\r -> r[0]) (ref mut by_rows)
        let mut same = sorted.length == 40 && mut_rows.length == 40 && by_rows.length == 40
        for i in 0i64 ..< 40 do
            if sorted[i][0] != mut_rows[i][0] || sorted[i][1] != mut_rows[i][1] then same = false
            if sorted[i][0] != by_rows[i][0] || sorted[i][1] != by_rows[i][1] then same = false
        same
    ) ()
    let u0 = Alloc.since s0
    Test.is_true ok
    Test.equal (ref u0.allocs) (ref u0.frees)

test "4. Array.sort_with_mut uses 1n scratch (0 for <= 16) and Array.sort_by_mut uses zero element buffer across odd/even passes and subslices" =
    // Odd and even merge pass counts: 0, 1, 16 (0 passes), 17, 32 (1 pass -> odd copy-back),
    // 33, 64 (2 passes -> even no copy-back), 65, 200 (4 passes -> even)
    for n in [0i64, 1, 16, 17, 32, 33, 64, 65, 200] do
        let mut a = make_items n
        let s_m = Alloc.snapshot ()
        Array.sort_with_mut cmp_item (ref mut a)
        let u_m = Alloc.since s_m
        Test.is_true (is_stable_items (ref a) n)
        let expect_allocs = if n > 16 then 1i64 else 0i64
        Test.equal (ref expect_allocs) (ref u_m.allocs)
        Test.equal (ref expect_allocs) (ref u_m.frees)
        if n > 16 then Test.equal (ref (n * 16)) (ref u_m.bytes)

        let mut b = make_items n
        let s_b = Alloc.snapshot ()
        Array.sort_by_mut (\it -> it.key) (ref mut b)
        let u_b = Alloc.since s_b
        Test.is_true (is_stable_items (ref b) n)
        Test.equal (ref u_b.allocs) (ref u_b.frees)
        if n > 16 then
            // 3 allocs: keys [i64] + indices [i64] + scratch [i64] (0 Item buffer allocations!)
            Test.equal (ref 3i64) (ref u_b.allocs)

    // Subslice sorting leaves elements outside the slice untouched
    let mut sub_a = [99i64, 98, 5, 1, 4, 2, 3, 97]
    Array.sort_with_mut (\x y -> x - y) (ref mut sub_a[2 ..< 7])
    Test.equal (ref [99i64, 98, 1, 2, 3, 4, 5, 97]) (ref sub_a)

    let mut sub_b = [99i64, 98, 25, 11, 34, 22, 13, 97]
    Array.sort_by_mut (\x -> x % 10) (ref mut sub_b[2 ..< 7])
    Test.equal (ref [99i64, 98, 11, 22, 13, 34, 25, 97]) (ref sub_b)

    // Pipeline form of sort_with_mut
    let mut piped = make_items 40
    let s_p = Alloc.snapshot ()
    (ref mut piped) |> Array.sort_with_mut cmp_item
    let u_p = Alloc.since s_p
    Test.is_true (is_stable_items (ref piped) 40)
    Test.equal (ref 1i64) (ref u_p.allocs)
    Test.equal (ref 1i64) (ref u_p.frees)
"#;
    let module = analyze(source).unwrap_or_else(|e| panic!("{}: {}", e.code, e.message));
    for target in [Target::Native, Target::Wasm32] {
        for optimization in [0, 3] {
            let report = run_tests(
                &module,
                &TestOptions {
                    target,
                    optimization,
                    wasm_max_memory: (target == Target::Wasm32).then_some(32 * 1024 * 1024),
                    ..Default::default()
                },
            )
            .unwrap_or_else(|e| panic!("{target:?} -O{optimization}: {}", e.message));
            assert_eq!(report.results.len(), 4, "{target:?} -O{optimization}");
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

#[test]
fn pm33_two_arg_forwarding_cycles_do_not_overflow_compiler_stack() {
    let source = r#"
def rec spin :: i64 -> i64 -> i64 = \a b -> spin a b
def rec ping :: i64 -> i64 -> i64 = \a b -> pong a b
and pong :: i64 -> i64 -> i64 = \a b -> ping a b

export def use_cycles :: i64 -> i64 = \n ->
    if n < 0 then spin n 1 else if n > 1000 then ping n 2 else n + 1
"#;
    let module = analyze(source).unwrap_or_else(|e| panic!("{}: {}", e.code, e.message));
    for wasm in [false, true] {
        let ir = llvm::emit_target(&module, llvm::Entry::Library, wasm).unwrap();
        assert!(ir.contains("use_cycles"), "wasm={wasm}");
    }
}

#[test]
fn pm33_owning_forwarding_wrapper_does_not_leak_consumed_input() {
    let source = r#"
@inline(never)
def sorted_owned :: own (i64 -> i64 -> i64) -> own [i64] -> [i64] = \cmp xs ->
    Array.sort_with cmp (ref xs)

test "non-inlined owning forwarding wrapper frees consumed input" =
    let s = Alloc.snapshot ()
    let sum = (\() ->
        let mut acc = 0i64
        for _i in 0i64 ..< 8i64 do
            let xs = new [i64](8, \j -> 8i64 - j)
            let ys = sorted_owned (\a b -> a - b) xs
            acc = acc + ys[0] + ys[7]
        acc
    ) ()
    let stats = Alloc.since s
    Test.equal (ref 72i64) (ref sum)
    Test.equal (ref stats.allocs) (ref stats.frees)
"#;
    let module = analyze(source).unwrap_or_else(|e| panic!("{}: {}", e.code, e.message));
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
fn pm34_slice_copy_new_array_lowers_to_memcpy_and_preserves_traps() {
    let ir_source = r#"
const STATIC_DATA: [i64] = [10, 20, 30, 40, 50]

def copy_vec_ref :: ref Vec<i64> -> i64 -> [i64] = \starts size ->
    new [i64](size, \index -> starts[index])

def copy_array_offset :: ref [i64] -> i64 -> i64 -> [i64] = \src base n ->
    new [i64](n, \i -> src[base + i])

def copy_fixed :: ref [i64; 4] -> i64 -> [i64] = \src n ->
    new [i64](n, \i -> src[i])

def copy_static :: i64 -> [i64] = \n ->
    new [i64](n, \i -> STATIC_DATA[1 + i])

def copy_nested_arrays :: ref [[i64]] -> i64 -> [[i64]] = \src n ->
    new [[i64]](n, \i -> src[i])
"#;
    let module = analyze(ir_source).unwrap_or_else(|e| panic!("{}: {}", e.code, e.message));
    for wasm in [false, true] {
        let ir = llvm::emit_target(&module, llvm::Entry::Library, wasm).unwrap();
        assert_eq!(
            ir,
            llvm::emit_target(&module, llvm::Entry::Library, wasm).unwrap()
        );
        let width = if wasm { "i32" } else { "i64" };
        let memcpy = format!("@llvm.memcpy.p0.p0.{width}(");
        for name in [
            "copy_vec_ref",
            "copy_array_offset",
            "copy_fixed",
            "copy_static",
        ] {
            let start = ir.find(&format!("@tz.fn.Main.{name}(")).unwrap();
            let start = ir[..start].rfind("define internal ").unwrap();
            let body = &ir[start..start + ir[start..].find("\n}\n").unwrap() + 3];
            assert!(
                body.contains(&memcpy),
                "expected {memcpy} in {name} (wasm={wasm}):\n{body}"
            );
        }
        // `Copy` + `needs_drop` element (`[i64]`) must fall back to the element-cloning loop,
        // not a raw outer `@llvm.memcpy`.
        let start = ir.find("@tz.fn.Main.copy_nested_arrays(").unwrap();
        let start = ir[..start].rfind("define internal ").unwrap();
        let body = &ir[start..start + ir[start..].find("\n}\n").unwrap() + 3];
        assert!(
            !body.contains(&memcpy) && body.contains("phi i64"),
            "owning [i64] element array must use cloning loop, not raw memcpy (wasm={wasm}):\n{body}"
        );
        // Destination allocation must happen before the source-range bounds guard (matching
        // ordinary NewArray trap ordering when both OOM and OOB would fail).
        let start = ir.find("@tz.fn.Main.copy_array_offset(").unwrap();
        let start = ir[..start].rfind("define internal ").unwrap();
        let off_body = &ir[start..start + ir[start..].find("\n}\n").unwrap() + 3];
        let alloc_pos = off_body.find("@tz.alloc").unwrap_or_else(|| {
            panic!("expected @tz.alloc in copy_array_offset (wasm={wasm}):\n{off_body}")
        });
        let last_trap = off_body
            .rfind("call void @llvm.trap()")
            .expect("expected bounds trap in copy_array_offset");
        assert!(
            alloc_pos < last_trap,
            "expected @tz.alloc before bounds trap in copy_array_offset (wasm={wasm}):\n{off_body}"
        );
    }

    let e2e_source = r#"
const STATIC_DATA: [i64] = [10, 20, 30, 40, 50]

test "slice-copy NewArray across Array, slice, FixedArray, Vec, static, and 0-length with OOB base" =
    let arr = [10i64, 20, 30, 40, 50]
    let c_arr = new [i64](4, \i -> arr[i])
    Test.equal (ref [10i64, 20, 30, 40]) (ref c_arr)

    let base = 2i64
    let c_off = new [i64](3, \i -> arr[base + i])
    Test.equal (ref [30i64, 40, 50]) (ref c_off)

    let c_comm = new [i64](3, \i -> arr[i + base])
    Test.equal (ref [30i64, 40, 50]) (ref c_comm)

    let sub = ref arr[1 ..= 3]
    let c_slice = new [i64](2, \i -> sub[1 + i])
    Test.equal (ref [30i64, 40]) (ref c_slice)

    let mut v = Vec.of_array [1i64, 2, 3, 4, 5]
    let rv = ref v
    let c_vec_ref = new [i64](4, \i -> rv[i])
    Test.equal (ref [1i64, 2, 3, 4]) (ref c_vec_ref)
    let c_vec_val = new [i64](3, \i -> v[2 + i])
    Test.equal (ref [3i64, 4, 5]) (ref c_vec_val)

    let fixed: [i64; 4] = [7, 8, 9, 10]
    let c_fixed = new [i64](3, \i -> fixed[1 + i])
    Test.equal (ref [8i64, 9, 10]) (ref c_fixed)
    let rf = ref fixed
    let c_fixed_ref = new [i64](4, \i -> rf[i])
    Test.equal (ref [7i64, 8, 9, 10]) (ref c_fixed_ref)

    let c_static = new [i64](3, \i -> STATIC_DATA[1 + i])
    Test.equal (ref [20i64, 30, 40]) (ref c_static)

    // 0-length copy must succeed even when base is negative or past end, or Vec is empty.
    let neg_base = -5i64
    let far_base = 999i64
    let z1 = new [i64](0, \i -> arr[neg_base + i])
    let z2 = new [i64](0, \i -> arr[far_base + i])
    let empty_v: Vec<i64> = Vec.empty()
    let rev = ref empty_v
    let z3 = new [i64](0, \i -> rev[i])
    Test.equal (ref 0i64) (ref z1.length)
    Test.equal (ref 0i64) (ref z2.length)
    Test.equal (ref 0i64) (ref z3.length)
"#;
    let e2e_mod = analyze(e2e_source).unwrap_or_else(|e| panic!("{}: {}", e.code, e.message));
    for target in [Target::Native, Target::Wasm32] {
        for optimization in [0, 3] {
            let report = run_tests(
                &e2e_mod,
                &TestOptions {
                    target,
                    optimization,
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

    #[cfg(any(target_os = "macos", target_os = "linux"))]
    {
        let trap_source = r#"
@inline(never)
def make_copy :: ref [i64] -> i64 -> i64 -> [i64] = \src base n ->
    new [i64](n, \i -> src[base + i])

test "slice-copy NewArray traps with exact TrapKind on negative length, overflow, negative base, and base+n overflow" =
    let src = [10i64, 20, 30]

    // n < 0 -> AllocationSize (not BoundsCheck)
    match Domain.run (\() -> (make_copy (ref src) (-99) (-1)).length) with
    | Result.Ok _ -> Test.is_true false
    | Result.Error err -> Test.is_true (String.contains "allocation" (ref err.message))

    // n * sizeof(i64) overflow -> AllocationSize
    match Domain.run (\() -> (make_copy (ref src) 0 (9223372036854775807i64 / 2)).length) with
    | Result.Ok _ -> Test.is_true false
    | Result.Error err -> Test.is_true (String.contains "allocation" (ref err.message))

    // base < 0 with n > 0 -> BoundsCheck
    match Domain.run (\() -> (make_copy (ref src) (-1) 1).length) with
    | Result.Ok _ -> Test.is_true false
    | Result.Error err -> Test.is_true (String.contains "bounds" (ref err.message))

    // base + n > src.length -> BoundsCheck
    match Domain.run (\() -> (make_copy (ref src) 2 2).length) with
    | Result.Ok _ -> Test.is_true false
    | Result.Error err -> Test.is_true (String.contains "bounds" (ref err.message))

    // base + n signed i64 overflow -> BoundsCheck (never wraps to pass)
    match Domain.run (\() -> (make_copy (ref src) 9223372036854775807i64 1).length) with
    | Result.Ok _ -> Test.is_true false
    | Result.Error err -> Test.is_true (String.contains "bounds" (ref err.message))
"#;
        let trap_mod = analyze(trap_source).unwrap_or_else(|e| panic!("{}: {}", e.code, e.message));
        for optimization in [0, 3] {
            let report = run_tests(
                &trap_mod,
                &TestOptions {
                    target: Target::Native,
                    optimization,
                    ..Default::default()
                },
            )
            .unwrap_or_else(|e| panic!("Native -O{optimization}: {}", e.message));
            assert_eq!(report.results.len(), 1);
            assert!(
                report.results[0].failure.is_none(),
                "Native -O{optimization}: {:?}\n{}",
                report.results[0].failure,
                report.results[0].output
            );
        }
    }
}

#[test]
fn c25_array_replace_in_and_try_replace_in_ownership_and_effects() {
    // Borrow soundness: storing a short-lived borrow via `Array.replace_in` or
    // `Array.try_replace_in` into an outer array is rejected with E1013.
    for source in [
        r#"
def leak_replace :: own i64 -> i64 = \n ->
    let outer = "outer"
    let mut slots: [ref string] = [ref outer]
    if n > 0 then
        let local = "inner"
        let _old = Array.replace_in 0 (ref local) (ref mut slots)
        ()
    (slots[0]).length
leak_replace 1
"#,
        r#"
def leak_try_replace :: own i64 -> i64 = \n ->
    let outer = "outer"
    let mut slots: [ref string] = [ref outer]
    if n > 0 then
        let local = "inner"
        let _res = Array.try_replace_in 0 (ref local) (ref mut slots)
        ()
    (slots[0]).length
leak_try_replace 1
"#,
        r#"
def leak_via_helper :: own (ref string) -> ref mut [ref string..] -> ref string = \v slice ->
    Array.replace_in 0 v slice
def caller :: own i64 -> i64 = \n ->
    let outer = "outer"
    let mut slots: [ref string] = [ref outer]
    if n > 0 then
        let local = "inner"
        let _old = leak_via_helper (ref local) (ref mut slots)
        ()
    (slots[0]).length
caller 1
"#,
        // `old` returned from `Array.replace_in` retains the original element's borrow:
        // returning `old` after its referent goes out of scope is E1013.
        r#"
def escape_old :: unit -> ref string = \() ->
    let local = "short_lived"
    let mut slots: [ref string] = [ref local]
    let other = "also_short"
    Array.replace_in 0 (ref other) (ref mut slots)
"#,
        // `Array.try_replace_in` retains borrows from BOTH slice contents and replacement value
        // (because `Result.Error` returns the replacement value).
        r#"
def escape_try_err :: ref string -> Result<ref string, ref string> = \outer ->
    let mut slots: [ref string] = [outer]
    let local = "short_lived"
    Array.try_replace_in 99 (ref local) (ref mut slots)
"#,
        // Moving the original referent while `old` returned from `Array.replace_in` is still live is E1014.
        r#"
def move_referent :: unit -> i64 = \() ->
    let a = "hello_world"
    let b = "replacement"
    let mut slots: [ref string] = [ref a]
    let old = Array.replace_in 0 (ref b) (ref mut slots)
    let _moved = a
    old.length
move_referent ()
"#,
    ] {
        let error = analyze(source).expect_err(source);
        assert!(
            matches!(error.code, "E1013" | "E1014"),
            "expected E1013/E1014 for:\n{source}\ngot {}: {}",
            error.code,
            error.message
        );
    }

    // Valid borrow patterns:
    // 1. `old` releases the exclusive borrow of `slots`, so `slots` can be mutated/read while `old` is live.
    // 2. For `Array.replace_in`, `old` holds only `slots`'s previous contents (`ref a`), not `ref b`.
    // 3. Piped form `ref mut slots |> Array.replace_in 0 ...` also releases the exclusive borrow.
    // 4. Effects: `@no_alloc @no_copy @no_trap @terminates` accepts `Array.try_replace_in` and
    //    bounds-proven `Array.replace_in`.
    accepts(
        r#"
@no_alloc @no_copy @no_trap @terminates
def swap_try :: own i64 -> own i64 -> ref mut [i64..] -> Result<i64, i64> = \idx val slice ->
    Array.try_replace_in idx val slice

@no_alloc @no_copy @no_trap @terminates
def swap_proven :: own i64 -> own i64 -> ref mut [i64..] -> i64 = \idx val slice ->
    if idx >= 0 && idx < slice.length then
        Array.replace_in idx val slice
    else
        val

@no_alloc @no_copy @terminates
def swap_checked :: own i64 -> own i64 -> ref mut [i64..] -> i64 = \idx val slice ->
    Array.replace_in idx val slice

def use_borrows :: unit -> i64 = \() ->
    let a = "alpha_referent"
    let b = "beta_referent"
    let c = "gamma_referent"
    let mut slots: [ref string] = [ref a, ref b]
    let old0 = Array.replace_in 0 (ref c) (ref mut slots)
    // `slots` is immediately usable again while `old0` is live.
    let old1 = ref mut slots |> Array.replace_in 1 (ref a)
    old0.length + old1.length + (slots[0]).length + (slots[1]).length

use_borrows ()
"#,
    );

    // Unproven `Array.replace_in` inside `@no_trap` must be rejected.
    let error = analyze(
        r#"
@no_trap
def bad_no_trap :: own i64 -> own i64 -> ref mut [i64..] -> i64 = \idx val slice ->
    Array.replace_in idx val slice
0
"#,
    )
    .expect_err("unproven Array.replace_in in @no_trap must fail");
    assert_eq!(error.code, "E1031", "{}", error.message);
}

#[test]
fn c25_array_replace_in_and_try_replace_in_runtime_and_const_eval() {
    let source = r#"
union Tree =
    | Leaf of i64
    | Node of (Tree * Tree)

def rec tree_sum :: ref Tree -> i64 = \tree ->
    match tree with
    | Leaf n -> n
    | Node (l, r) -> tree_sum l + tree_sum r

record Tracked { id: i64, payload: string, counter: Arc<Atomic<i64>> }

instance Drop<Tracked> {
    fn drop item =
        let _ = Atomic.fetch_add (Arc.get (ref item.counter)) 1
        ()
}

def make_tracked :: own i64 -> ref Arc<Atomic<i64>> -> Tracked = \id counter ->
    Tracked {
        id: id,
        payload: $"tracked_non_sso_payload_for_item_{id}_0123456789",
        counter: Arc.share counter,
    }

const def const_replace_ops :: i64 -> i64 = \k ->
    let mut xs = [10i64, 20, 30, 40]
    let old0 = Array.replace_in 1 (k + 100) (ref mut xs)
    let old1 = ref mut xs |> Array.replace_in 2 300
    let ok_val = match Array.try_replace_in 3 400 (ref mut xs) with
        | Result.Ok v -> v
        | Result.Error v -> -v
    let err_neg = match Array.try_replace_in (-1) 777 (ref mut xs) with
        | Result.Ok v -> -v
        | Result.Error v -> v
    let err_oob = match Array.try_replace_in 4 888 (ref mut xs) with
        | Result.Ok v -> -v
        | Result.Error v -> v
    let mut fixed: [i64; 3] = [1, 2, 3]
    let old_fixed = Array.replace_in 0 9 (ref mut fixed)
    let sub_old = Array.replace_in 0 500 (ref mut xs[1..3])
    old0 + old1 + ok_val + err_neg + err_oob + old_fixed + sub_old + xs[0] + xs[1] + xs[2] + xs[3] + fixed[0]

const CONST_RESULT: i64 = const_replace_ops 5

test "const def Array.replace_in and Array.try_replace_in" =
    // old0=20, old1=30, ok_val=40, err_neg=777, err_oob=888, old_fixed=1, sub_old=105
    // xs=[10, 500, 300, 400], fixed[0]=9 -> total = 20+30+40+777+888+1+105+10+500+300+400+9 = 3080
    Test.equal (ref 3080i64) (ref CONST_RESULT)

def run_non_copy_suite :: unit -> i64 = \() ->
    // 1. Heap strings (non-SSO)
    let mut strs = [
        "alpha_non_sso_string_0123456789abcdef",
        "beta__non_sso_string_0123456789abcdef",
        "gamma_non_sso_string_0123456789abcdef",
    ]
    let old_s = Array.replace_in 1 "delta_non_sso_string_0123456789abcdef" (ref mut strs)
    Test.equal (ref "beta__non_sso_string_0123456789abcdef") (ref old_s)
    Test.equal (ref "delta_non_sso_string_0123456789abcdef") (ref strs[1])

    let ok_s = match Array.try_replace_in 2 "omega_non_sso_string_0123456789abcdef" (ref mut strs) with
        | Result.Ok v -> v
        | Result.Error v -> v
    Test.equal (ref "gamma_non_sso_string_0123456789abcdef") (ref ok_s)
    Test.equal (ref "omega_non_sso_string_0123456789abcdef") (ref strs[2])

    let err_s = match Array.try_replace_in (-1) "returned_err_string_0123456789abcdef" (ref mut strs) with
        | Result.Ok v -> v
        | Result.Error v -> v
    Test.equal (ref "returned_err_string_0123456789abcdef") (ref err_s)

    // 2. Vec<i64>
    let mut vecs = [Vec.of_array [1i64, 2], Vec.of_array [3i64, 4, 5]]
    let old_v = Array.replace_in 0 (Vec.of_array [10i64, 20, 30, 40]) (ref mut vecs)
    Test.equal (ref 2i64) (ref (Vec.len (ref old_v)))
    Test.equal (ref 4i64) (ref (Vec.len (ref vecs[0])))

    // 3. Recursive union
    let mut trees = [
        Tree.Node (Tree.Leaf 1, Tree.Leaf 2),
        Tree.Node (Tree.Leaf 10, Tree.Node (Tree.Leaf 20, Tree.Leaf 30)),
    ]
    let old_t = ref mut trees |> Array.replace_in 1 (Tree.Leaf 99)
    Test.equal (ref 60i64) (ref (tree_sum (ref old_t)))
    Test.equal (ref 99i64) (ref (tree_sum (ref trees[1])))

    // 4. Out-of-bounds try_replace_in edge cases: -1, length, i64.MIN, empty slice
    let mut empty_trees: [Tree] = []
    let min_i64 = (-9223372036854775807i64) - 1i64
    let r_neg = Array.try_replace_in (-1) (Tree.Leaf 11) (ref mut trees)
    let r_len = Array.try_replace_in 2 (Tree.Leaf 22) (ref mut trees)
    let r_min = Array.try_replace_in min_i64 (Tree.Leaf 33) (ref mut trees)
    let r_emp = Array.try_replace_in 0 (Tree.Leaf 44) (ref mut empty_trees)
    let s_neg = match r_neg with | Result.Ok _ -> 0i64 | Result.Error t -> tree_sum (ref t)
    let s_len = match r_len with | Result.Ok _ -> 0i64 | Result.Error t -> tree_sum (ref t)
    let s_min = match r_min with | Result.Ok _ -> 0i64 | Result.Error t -> tree_sum (ref t)
    let s_emp = match r_emp with | Result.Ok _ -> 0i64 | Result.Error t -> tree_sum (ref t)
    let sum_oob = s_neg + s_len + s_min + s_emp
    Test.equal (ref 110i64) (ref sum_oob)
    // Slice untouched after OOB try_replace_in
    Test.equal (ref 3i64) (ref (tree_sum (ref trees[0])))
    Test.equal (ref 99i64) (ref (tree_sum (ref trees[1])))
    1

test "non-Copy string, Vec, recursive union replace_in / try_replace_in have zero leaks" =
    let s0 = Alloc.snapshot ()
    let ok = run_non_copy_suite ()
    let stats = Alloc.since s0
    Test.equal (ref 1i64) (ref ok)
    Test.is_true (stats.allocs > 0)
    Test.equal (ref stats.allocs) (ref stats.frees)

def run_drop_count_suite :: ref Arc<Atomic<i64>> -> i64 = \drops ->
    let mut items = [make_tracked 1 drops, make_tracked 2 drops, make_tracked 3 drops]
    // 3 created, 0 dropped so far
    Test.equal (ref 0i64) (ref (Atomic.load (Arc.get drops)))

    // Replace index 1: old item 2 is moved out, NOT dropped yet.
    let old1 = Array.replace_in 1 (make_tracked 10 drops) (ref mut items)
    Test.equal (ref 2i64) (ref old1.id)
    Test.equal (ref 10i64) (ref items[1].id)
    Test.equal (ref 0i64) (ref (Atomic.load (Arc.get drops)))

    // try_replace_in in-bounds: old item 0 is moved out, NOT dropped yet.
    let old0 = match Array.try_replace_in 0 (make_tracked 20 drops) (ref mut items) with
        | Result.Ok v -> v
        | Result.Error v -> v
    Test.equal (ref 1i64) (ref old0.id)
    Test.equal (ref 20i64) (ref items[0].id)
    Test.equal (ref 0i64) (ref (Atomic.load (Arc.get drops)))

    // try_replace_in out-of-bounds: replacement item 30 is returned, NOT dropped yet.
    let returned = match Array.try_replace_in 99 (make_tracked 30 drops) (ref mut items) with
        | Result.Ok v -> v
        | Result.Error v -> v
    Test.equal (ref 30i64) (ref returned.id)
    Test.equal (ref 0i64) (ref (Atomic.load (Arc.get drops)))
    // Total created = 6 (items: 10, 20, 3; locals: old1=2, old0=1, returned=30).
    old1.id + old0.id + returned.id

test "user Drop type drops exact creation count with zero double-drop and zero leak" =
    let drops = Arc.new (Atomic.create 0i64)
    let s0 = Alloc.snapshot ()
    let sum = run_drop_count_suite (ref drops)
    let stats = Alloc.since s0
    Test.equal (ref 33i64) (ref sum)
    Test.equal (ref 6i64) (ref (Atomic.load (Arc.get (ref drops))))
    Test.equal (ref stats.allocs) (ref stats.frees)
"#;
    let module = analyze(source).unwrap_or_else(|e| panic!("{}: {}", e.code, e.message));
    // Deterministic IR check for both native and wasm32.
    for wasm in [false, true] {
        let ir = llvm::emit_target(&module, llvm::Entry::Library, wasm).unwrap();
        assert_eq!(
            ir,
            llvm::emit_target(&module, llvm::Entry::Library, wasm).unwrap()
        );
    }
    for (target, optimization, backend) in [
        (Target::Native, 0, tsuzuri::driver::Backend::Llvm),
        (Target::Native, 3, tsuzuri::driver::Backend::Llvm),
        (Target::Native, 0, tsuzuri::driver::Backend::Fast),
        (Target::Wasm32, 0, tsuzuri::driver::Backend::Llvm),
        (Target::Wasm32, 3, tsuzuri::driver::Backend::Llvm),
    ] {
        let report = run_tests(
            &module,
            &TestOptions {
                target,
                optimization,
                backend,
                ..Default::default()
            },
        )
        .unwrap_or_else(|e| panic!("{target:?} {backend:?} -O{optimization}: {}", e.message));
        assert_eq!(report.results.len(), 3);
        for result in &report.results {
            assert!(
                result.failure.is_none(),
                "{target:?} {backend:?} -O{optimization} {}: {:?}\n{}",
                result.case.name,
                result.failure,
                result.output
            );
        }
    }

    // Out-of-bounds traps for `Array.replace_in`: -1, length, i64.MIN, empty slice.
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    {
        let trap_source = r#"
test "Array.replace_in traps with BoundsCheck on -1, length, i64.MIN, and empty slice" =
    let min_i64 = (-9223372036854775807i64) - 1i64
    match Domain.run (\() -> { let mut xs = ["a_long_non_sso_0123456789", "b_long_non_sso_0123456789"]; Array.replace_in (-1) "c_long_non_sso_0123456789" (ref mut xs) }) with
    | Result.Ok _ -> Test.is_true false
    | Result.Error err -> Test.is_true (String.contains "bounds" (ref err.message))

    match Domain.run (\() -> { let mut xs = ["a_long_non_sso_0123456789", "b_long_non_sso_0123456789"]; Array.replace_in 2 "c_long_non_sso_0123456789" (ref mut xs) }) with
    | Result.Ok _ -> Test.is_true false
    | Result.Error err -> Test.is_true (String.contains "bounds" (ref err.message))

    match Domain.run (\() -> { let mut xs = ["a_long_non_sso_0123456789"]; Array.replace_in min_i64 "c_long_non_sso_0123456789" (ref mut xs) }) with
    | Result.Ok _ -> Test.is_true false
    | Result.Error err -> Test.is_true (String.contains "bounds" (ref err.message))

    match Domain.run (\() -> { let mut empty: [string] = []; Array.replace_in 0 "c_long_non_sso_0123456789" (ref mut empty) }) with
    | Result.Ok _ -> Test.is_true false
    | Result.Error err -> Test.is_true (String.contains "bounds" (ref err.message))
"#;
        let trap_mod = analyze(trap_source).unwrap_or_else(|e| panic!("{}: {}", e.code, e.message));
        for (optimization, backend) in [
            (0, tsuzuri::driver::Backend::Llvm),
            (3, tsuzuri::driver::Backend::Llvm),
            (0, tsuzuri::driver::Backend::Fast),
        ] {
            let report = run_tests(
                &trap_mod,
                &TestOptions {
                    target: Target::Native,
                    optimization,
                    backend,
                    ..Default::default()
                },
            )
            .unwrap_or_else(|e| panic!("Native {backend:?} -O{optimization}: {}", e.message));
            assert_eq!(report.results.len(), 1);
            assert!(
                report.results[0].failure.is_none(),
                "Native {backend:?} -O{optimization}: {:?}\n{}",
                report.results[0].failure,
                report.results[0].output
            );
        }
    }
}

/// PS14 Phase 1: verifies exact-size builders (1 alloc, 0 reallocs), single-probe `distinct` /
/// `except` / `count_by` / `group_by`, branchless `bsearch`, tiled `transpose` (>= 32x32),
/// single-evaluation `min_by` / `max_by`, and sparse `random_sample_*` parity with Fisher-Yates.
#[test]
fn ps14_phase1_exact_builders_single_probe_and_tiled_transpose() {
    let source = r#"
test "exact-size builders perform 1 output allocation and 0 reallocs" =
    let xs = Array.init 256 (\i -> i + 1)
    let ys = Array.init 16 (\i -> i * 10)
    let zs = Array.init 16 (\i -> i + 1)

    let s1 = Alloc.snapshot ()
    let (mf, mf_state) = Array.map_fold (\acc x -> (acc + x, acc + x)) 0 xs
    let u1 = Alloc.since s1
    Test.is_true (u1.allocs == 1 && u1.reallocs == 0 && mf.length == 256 && mf[255] == mf_state)

    let s2 = Alloc.snapshot ()
    let (mfb, mfb_state) = Array.map_fold_back (\x acc -> (acc + x, acc + x)) 0 xs
    let u2 = Alloc.since s2
    Test.is_true (u2.allocs == 1 && u2.reallocs == 0 && mfb.length == 256 && mfb[0] == mfb_state && mfb[255] == 256)

    let s3 = Alloc.snapshot ()
    let pairs = Array.all_pairs ys zs
    let u3 = Alloc.since s3
    Test.is_true (u3.allocs == 1 && u3.reallocs == 0 && pairs.length == 256)
    Test.equal (ref (0i64, 1i64)) (ref pairs[0])
    Test.equal (ref (150i64, 16i64)) (ref pairs[255])

    let s4 = Alloc.snapshot ()
    let ins = Array.insert_at 100 999 xs
    let u4 = Alloc.since s4
    Test.is_true (u4.allocs == 1 && u4.reallocs == 0 && ins.length == 257 && ins[100] == 999 && ins[101] == 101)

    let s5 = Alloc.snapshot ()
    let ins_m = Array.insert_many_at 10 ys xs
    let u5 = Alloc.since s5
    Test.is_true (u5.allocs == 1 && u5.reallocs == 0 && ins_m.length == 272 && ins_m[10] == 0 && ins_m[25] == 150 && ins_m[26] == 11)

    let s6 = Alloc.snapshot ()
    let rem = Array.remove_at 10 xs
    let u6 = Alloc.since s6
    Test.is_true (u6.allocs == 1 && u6.reallocs == 0 && rem.length == 255 && rem[9] == 10 && rem[10] == 12)

    let s7 = Alloc.snapshot ()
    let rem_m = Array.remove_many_at 10 20 xs
    let u7 = Alloc.since s7
    Test.is_true (u7.allocs == 1 && u7.reallocs == 0 && rem_m.length == 236 && rem_m[9] == 10 && rem_m[10] == 31)

    let s8 = Alloc.snapshot ()
    let (choices, _) = Array.random_choices_with (Random.pcg 11ul 54ul) 64 ys
    let u8 = Alloc.since s8
    Test.is_true (u8.allocs == 1 && u8.reallocs == 0 && choices.length == 64)

test "distinct, except, count_by, and group_by preserve order, NaN semantics, and balanced allocs" =
    let s0 = Alloc.snapshot ()
    let ok = (\() ->
        let data = Array.init 2000 (\i -> (i * 37) % 100)
        let d = Array.distinct data
        let db = Array.distinct_by (\x -> x % 17) data
        let ex = Array.except [0, 37, 74] data
        let cb = Array.count_by (\x -> x % 10) data
        let gb = Array.group_by (\x -> x % 10) data
        let nan = 0.0 / 0.0
        let fd = Array.distinct [nan, 1.0, nan, 2.0, 1.0]
        let fcb = Array.count_by (\x -> x) [nan, 1.0, nan, 2.0, 1.0]
        let fgb = Array.group_by (\x -> x) [nan, 1.0, nan]
        let mut total_grouped = 0
        for item in gb do
            match item with
            | (_, members) -> total_grouped = total_grouped + members.length
        d.length == 100
            && d[0] == 0
            && d[1] == 37
            && db.length == 17
            && ex.length == 97
            && cb.length == 10
            && gb.length == 10
            && total_grouped == 2000
            && fd.length == 3
            && Math.is_nan fd[0]
            && fd[1] == 1.0
            && fd[2] == 2.0
            && fcb.length == 3
            && fgb.length == 2
    ) ()
    let u0 = Alloc.since s0
    Test.is_true ok
    Test.equal (ref u0.allocs) (ref u0.frees)

test "branchless bsearch returns first matching index across all edge cases" =
    let empty: [i64] = []
    Test.is_true (Maybe.is_none (Array.bsearch (ref 1il) empty))
    Test.equal (ref (Maybe.Some 0il)) (ref (Array.bsearch (ref 5il) [5il]))
    Test.is_true (Maybe.is_none (Array.bsearch (ref 4il) [5il]))
    Test.is_true (Maybe.is_none (Array.bsearch (ref 6il) [5il]))
    let dups: [i64] = [1, 2, 2, 2, 2, 3, 5, 5, 9]
    Test.equal (ref (Maybe.Some 0il)) (ref (Array.bsearch (ref 1il) dups))
    Test.equal (ref (Maybe.Some 1il)) (ref (Array.bsearch (ref 2il) dups))
    Test.equal (ref (Maybe.Some 5il)) (ref (Array.bsearch (ref 3il) dups))
    Test.is_true (Maybe.is_none (Array.bsearch (ref 4il) dups))
    Test.equal (ref (Maybe.Some 6il)) (ref (Array.bsearch (ref 5il) dups))
    Test.equal (ref (Maybe.Some 8il)) (ref (Array.bsearch (ref 9il) dups))
    Test.is_true (Maybe.is_none (Array.bsearch (ref 10il) dups))
    let same = Array.create 65 7il
    Test.equal (ref (Maybe.Some 0il)) (ref (Array.bsearch (ref 7il) same))
    let sorted = Array.init 500 (\i -> i * 3 - 500)
    for i in 0 ..< 500 do
        let target = i * 3 - 500
        Test.equal (ref (Maybe.Some i)) (ref (Array.bsearch (ref target) sorted))
        Test.is_true (Maybe.is_none (Array.bsearch (ref (target + 1)) sorted))

test "tiled transpose matches element-wise transpose on large non-square matrices" =
    let rows = 40
    let cols = 35
    let matrix = new [[i64]](rows, \r -> new [i64](cols, \c -> r * 100 + c))
    let transposed = Array.transpose matrix
    Test.equal (ref cols) (ref transposed.length)
    for c in 0 ..< cols do
        Test.equal (ref rows) (ref transposed[c].length)
        for r in 0 ..< rows do
            Test.equal (ref (r * 100 + c)) (ref transposed[c][r])

test "sparse random_sample_with matches full Fisher-Yates exactly and uses O(k) memory" =
    let source = Array.init 1000 (\i -> i * 7 + 3)
    let k = 12
    let (sparse, _) = Array.random_sample_with (Random.pcg 42ul 54ul) k source
    // Reference full Fisher-Yates using the exact same PCG stream
    let mut pool = Array.copy source
    let mut rng = Random.pcg 42ul 54ul
    for i in 0 ..< k do
        match Random.pcg_next_u64 rng with
        | (bits, next) ->
            let sample = ((bits >>> 11) as f64) / 9007199254740992.0
            let off = (sample * ((1000 - i) as f64)) as i64
            let j = i + (if off >= 1000 - i then 1000 - i - 1 else off)
            Array.swap_in i j pool
            rng = next
    let expected = Array.take k pool
    Test.equal (ref expected) (ref sparse)
    let (zero_sample, _) = Array.random_sample_with (Random.pcg 42ul 54ul) 0 source
    Test.equal (ref 0i64) (ref zero_sample.length)
"#;
    let module = analyze(source).unwrap_or_else(|e| panic!("{}: {}", e.code, e.message));
    for target in [Target::Native, Target::Wasm32] {
        for optimization in [0, 3] {
            let report = run_tests(
                &module,
                &TestOptions {
                    target,
                    optimization,
                    wasm_max_memory: (target == Target::Wasm32).then_some(32 * 1024 * 1024),
                    ..Default::default()
                },
            )
            .unwrap_or_else(|e| panic!("{target:?} -O{optimization}: {}", e.message));
            assert_eq!(report.results.len(), 5, "{target:?} -O{optimization}");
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

/// PS14 Phase 2 (FP-I15 & FP-I16): verifies 0-allocation integer introsort on `Array.sort_mut`
/// (including 100,000 `i64` elements with 0 allocs), LSD radix sort on `Array.sort` across all
/// primitive integer/char/bool types and edge cases, and stability preservation (`-0.0` vs `+0.0`
/// and compound records) on non-integer types.
#[test]
fn ps14_phase2_integer_introsort_radix_sort_and_float_stability() {
    let ir_source = r#"
record Pair { key: i64, id: i64 }
instance Eq<Pair> {
    fn eq a b = a.key == b.key
    fn ne a b = a.key != b.key
}
instance Ord<Pair> {
    fn lt a b = a.key < b.key
    fn le a b = a.key <= b.key
    fn gt a b = a.key > b.key
    fn ge a b = a.key >= b.key
}

def sort_mut_i64 :: ref mut [i64..] -> unit = \xs -> Array.sort_mut xs
def sort_mut_f64 :: ref mut [f64..] -> unit = \xs -> Array.sort_mut xs
def sort_mut_pair :: ref mut [Pair..] -> unit = \xs -> Array.sort_mut xs
def sort_i64 :: ref [i64] -> [i64] = \xs -> Array.sort xs
def sort_i8u :: ref [i8u] -> [i8u] = \xs -> Array.sort xs
"#;
    let ir_mod = analyze(ir_source).unwrap_or_else(|e| panic!("{}: {}", e.code, e.message));
    for wasm in [false, true] {
        let ir = llvm::emit_target(&ir_mod, llvm::Entry::Library, wasm).unwrap();
        assert_eq!(
            ir,
            llvm::emit_target(&ir_mod, llvm::Entry::Library, wasm).unwrap()
        );
        let callee_symbol = |wrapper: &str| -> String {
            let body = ir
                .split("\ndefine ")
                .find(|part| part.contains(&format!("@tz.fn.Main.{wrapper}(")))
                .unwrap_or_else(|| panic!("Main.{wrapper} emitted"))
                .split("\n}\n")
                .next()
                .unwrap();
            let start = body
                .find("@tz.fn.Array.")
                .unwrap_or_else(|| panic!("Array call in Main.{wrapper}:\n{body}"));
            let rest = &body[start..];
            let end = rest.find('(').unwrap();
            rest[..end].to_owned()
        };
        let fn_body = |symbol: &str| -> &str {
            ir.split("\ndefine ")
                .find(|part| {
                    part.lines()
                        .next()
                        .is_some_and(|header| header.contains(&format!("{symbol}(")))
                })
                .unwrap_or_else(|| panic!("{symbol} emitted"))
                .split("\n}\n")
                .next()
                .unwrap()
        };
        let sort_mut_i64_body = fn_body(&callee_symbol("sort_mut_i64"));
        assert!(
            sort_mut_i64_body.contains("@llvm.ctlz.i64"),
            "expected introsort ctlz depth limit in Array.sort_mut(i64) (wasm={wasm}):\n{sort_mut_i64_body}"
        );
        assert!(
            !sort_mut_i64_body.contains("@tz.alloc(")
                && !sort_mut_i64_body.contains("@tz.realloc(")
                && !sort_mut_i64_body.contains("@tz.free("),
            "Array.sort_mut(i64) must perform 0 heap allocations (wasm={wasm})"
        );
        let sort_mut_f64_body = fn_body(&callee_symbol("sort_mut_f64"));
        assert!(
            !sort_mut_f64_body.contains("@llvm.ctlz.i64"),
            "Array.sort_mut(f64) must stay on stable SymMerge (wasm={wasm})"
        );
        let sort_i64_body = fn_body(&callee_symbol("sort_i64"));
        assert!(
            sort_i64_body.contains("alloca [2048 x i64]"),
            "expected LSD radix histogram in Array.sort(i64) (wasm={wasm}):\n{sort_i64_body}"
        );
    }

    let source = r#"
record Tagged { key: i64, seq: i64 }
instance Eq<Tagged> {
    fn eq a b = a.key == b.key
    fn ne a b = a.key != b.key
}
instance Ord<Tagged> {
    fn lt a b = a.key < b.key
    fn le a b = a.key <= b.key
    fn gt a b = a.key > b.key
    fn ge a b = a.key >= b.key
}

def is_sorted_i64 :: ref [i64] -> bool = \xs ->
    let mut ok = true
    for i in 1 ..< xs.length do
        if xs[i - 1] > xs[i] then
            ok = false
            break
    ok

def f64_bits :: own f64 -> i64u = \x ->
    let buf = [x]
    Bytes.load_u64_le 0 (Bytes.as_bytes buf)

def f32_bits :: own f32 -> i32u = \x ->
    let buf = [x]
    Bytes.load_u32_le 0 (Bytes.as_bytes buf)

test "100000-element i64 Array.sort_mut allocates 0 bytes and sorts accurately" =
    let n = 100000
    let mut xs = Array.init n (\i -> ((i * 6364136223846793005 + 1442695040888963407) ^ (i * 1000003)))
    let s0 = Alloc.snapshot ()
    Array.sort_mut xs
    let u0 = Alloc.since s0
    Test.equal (ref 0i64) (ref u0.allocs)
    Test.equal (ref 0i64) (ref u0.reallocs)
    Test.equal (ref 0i64) (ref u0.frees)
    Test.is_true (is_sorted_i64 xs)

test "Array.sort_mut and Array.sort agree across all integer, char, and bool types and adversarial patterns" =
    let min64 = (-9223372036854775807) - 1
    let max64 = 9223372036854775807
    for n in [0, 1, 2, 3, 24, 25, 127, 128, 255, 256, 513] do
        let input = Array.init n (\i ->
            if i == 0 then max64
            elif i == 1 then min64
            elif i == 2 then -1
            elif i == 3 then 0
            else (i * 1103515245 + 12345) * (if i % 2 == 0 then 1 else -1))
        let mut m = Array.copy input
        let s_mut = Alloc.snapshot ()
        Array.sort_mut m
        let u_mut = Alloc.since s_mut
        Test.is_true (u_mut.allocs == 0 && u_mut.reallocs == 0 && u_mut.frees == 0)
        let r = Array.sort input
        Test.is_true (is_sorted_i64 m)
        Test.equal (ref m) (ref r)

    // Constant-byte skip paths in LSD radix sort (0, 1, 2, and 3 active passes)
    let all_same = Array.create 400 42
    Test.equal (ref all_same) (ref (Array.sort all_same))
    let small_range = Array.init 400 (\i -> (i * 37) % 200)
    let mut small_mut = Array.copy small_range
    Array.sort_mut small_mut
    Test.equal (ref small_mut) (ref (Array.sort small_range))
    let med_range = Array.init 400 (\i -> ((i * 997) % 50000) - 25000)
    let mut med_mut = Array.copy med_range
    Array.sort_mut med_mut
    Test.equal (ref med_mut) (ref (Array.sort med_range))

    // Organ-pipe and reverse-sorted patterns (introsort pivot / heapsort fallback safety)
    let mut organ = Array.init 600 (\i -> if i < 300 then i else 600 - i)
    let s_org = Alloc.snapshot ()
    Array.sort_mut organ
    let u_org = Alloc.since s_org
    Test.is_true (u_org.allocs == 0 && is_sorted_i64 organ)
    Test.equal (ref organ) (ref (Array.sort (Array.init 600 (\i -> if i < 300 then i else 600 - i))))

    // All primitive integer widths + char + bool
    let bytes: [i8u] = Array.init 300 (\i -> ((i * 73 + 19) % 256) as i8u)
    let mut bytes_m = Array.copy bytes
    Array.sort_mut bytes_m
    Test.equal (ref bytes_m) (ref (Array.sort bytes))

    let sbytes: [i8] = Array.init 300 (\i -> (((i * 73 + 19) % 256) - 128) as i8)
    let mut sbytes_m = Array.copy sbytes
    Array.sort_mut sbytes_m
    Test.equal (ref sbytes_m) (ref (Array.sort sbytes))

    let i16s: [i16] = Array.init 300 (\i -> (((i * 4099) % 65536) - 32768) as i16)
    let mut i16s_m = Array.copy i16s
    Array.sort_mut i16s_m
    Test.equal (ref i16s_m) (ref (Array.sort i16s))

    let u32s: [i32u] = Array.init 300 (\i -> ((i * 2654435761) & 0xffffffff) as i32u)
    let mut u32s_m = Array.copy u32s
    Array.sort_mut u32s_m
    Test.equal (ref u32s_m) (ref (Array.sort u32s))

    let i32s: [i32] = Array.init 300 (\i -> (((i * 2654435761) % 2000000000) - 1000000000) as i32)
    let mut i32s_m = Array.copy i32s
    Array.sort_mut i32s_m
    Test.equal (ref i32s_m) (ref (Array.sort i32s))

    let u64s: [i64u] = Array.init 300 (\i -> ((i as i64u) * 11400714819323198485ul) ^ 0x8000000000000000ul)
    let mut u64s_m = Array.copy u64s
    Array.sort_mut u64s_m
    Test.equal (ref u64s_m) (ref (Array.sort u64s))

    let i128s: [i128] = Array.init 80 (\i -> ((i as i128) * 1000000000000000000q) * (if i % 2 == 0 then 1q else -1q))
    let mut i128s_m = Array.copy i128s
    Array.sort_mut i128s_m
    Test.equal (ref i128s_m) (ref (Array.sort i128s))

    let u16s: [i16u] = Array.init 300 (\i -> ((i * 4099 + 17) % 65536) as i16u)
    let mut u16s_m = Array.copy u16s
    Array.sort_mut u16s_m
    Test.equal (ref u16s_m) (ref (Array.sort u16s))

    let chars: [char] = Array.init 200 (\i -> Char.of_u16 (((i * 97) % 90 + 33) as i16u))
    let mut chars_m = Array.copy chars
    Array.sort_mut chars_m
    Test.equal (ref chars_m) (ref (Array.sort chars))

    let uchars: [utf8char] = Array.init 200 (\i -> Utf8Char.of_u32_unchecked (((i * 97) % 90 + 33) as i32u))
    let mut uchars_m = Array.copy uchars
    Array.sort_mut uchars_m
    Test.equal (ref uchars_m) (ref (Array.sort uchars))

    // Subslice sort_mut leaves surrounding elements untouched
    let mut sub = [999, 888, 5, 1, 4, 2, 3, 777]
    Array.sort_mut (ref mut sub[2 ..< 7])
    Test.equal (ref [999, 888, 1, 2, 3, 4, 5, 777]) (ref sub)

test "f64/f32 signed-zero stability and record stability are preserved by Array.sort_mut" =
    let mut f64s = [1.0, -0.0, 0.0, -1.0, -0.0, 0.0]
    let s0 = Alloc.snapshot ()
    Array.sort_mut f64s
    let u0 = Alloc.since s0
    Test.equal (ref 0i64) (ref u0.allocs)
    Test.equal (ref (f64_bits (-1.0))) (ref (f64_bits f64s[0]))
    Test.equal (ref (f64_bits (-0.0))) (ref (f64_bits f64s[1]))
    Test.equal (ref (f64_bits 0.0)) (ref (f64_bits f64s[2]))
    Test.equal (ref (f64_bits (-0.0))) (ref (f64_bits f64s[3]))
    Test.equal (ref (f64_bits 0.0)) (ref (f64_bits f64s[4]))
    Test.equal (ref (f64_bits 1.0)) (ref (f64_bits f64s[5]))

    let mut f32s: [f32] = [1.0f, -0.0f, 0.0f, -1.0f, -0.0f, 0.0f]
    Array.sort_mut f32s
    Test.equal (ref (f32_bits (-0.0f))) (ref (f32_bits f32s[1]))
    Test.equal (ref (f32_bits 0.0f)) (ref (f32_bits f32s[2]))
    Test.equal (ref (f32_bits (-0.0f))) (ref (f32_bits f32s[3]))
    Test.equal (ref (f32_bits 0.0f)) (ref (f32_bits f32s[4]))

    let mut tagged = Array.init 100 (\i -> Tagged { key: (i * 19) % 7, seq: i })
    let s1 = Alloc.snapshot ()
    Array.sort_mut tagged
    let u1 = Alloc.since s1
    Test.equal (ref 0i64) (ref u1.allocs)
    for i in 1 ..< 100 do
        Test.is_true (tagged[i - 1].key < tagged[i].key || (tagged[i - 1].key == tagged[i].key && tagged[i - 1].seq < tagged[i].seq))
"#;
    let module = analyze(source).unwrap_or_else(|e| panic!("{}: {}", e.code, e.message));
    for target in [Target::Native, Target::Wasm32] {
        for optimization in [0, 3] {
            let report = run_tests(
                &module,
                &TestOptions {
                    target,
                    optimization,
                    wasm_max_memory: (target == Target::Wasm32).then_some(32 * 1024 * 1024),
                    ..Default::default()
                },
            )
            .unwrap_or_else(|e| panic!("{target:?} -O{optimization}: {}", e.message));
            assert_eq!(report.results.len(), 3, "{target:?} -O{optimization}");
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

/// PS14 Phase 2 (FP-I17): verifies that non-recursive 64-slot stack binary-counter
/// `Array.sum_pairwise` allocates 0 heap memory and matches the legacy bottom-up pairwise addition
/// tree to 0 ULP (bit-identical) for every length n = 0..=2000 on random and cancellation inputs
/// for both `f64` and `f32`, as well as `-0.0`, `±Inf`, `NaN`, and subnormals.
#[test]
fn ps14_phase2_sum_pairwise_zero_ulp_bit_identical() {
    let source = r#"
def ref_sum_pairwise :: Float<'a> => ref ['a] -> 'a = \values ->
    if values.length == 0 then 0 as 'a else
        let mut buffer = deref values
        let mut remaining = values.length
        while remaining > 1 do
            let next = remaining / 2 + remaining % 2
            let mut index = 0
            while index < next do
                let left = index * 2
                let value = if left + 1 < remaining then buffer[left] + buffer[left + 1] else buffer[left]
                Array.write index value buffer
                index = index + 1
            remaining = next
        buffer[0]

def f64_bits :: own f64 -> i64u = \x ->
    let buf = [x]
    Bytes.load_u64_le 0 (Bytes.as_bytes buf)

def f32_bits :: own f32 -> i32u = \x ->
    let buf = [x]
    Bytes.load_u32_le 0 (Bytes.as_bytes buf)

test "f64 Array.sum_pairwise is 0-ULP bit-identical for n = 0..2000 and allocates 0 heap memory" =
    let data = Array.init 2000 (\i ->
        let h = ((i * 2862933555777941757 + 3037000493) >>> 11) as f64
        let base = (h / 9007199254740992.0) - 0.5
        if i % 11 == 0 then 1.0e16
        elif i % 11 == 1 then -1.0e16
        elif i % 17 == 0 then 5.0e-324
        else base * 100.0)
    for n in 0 ..= 2000 do
        let slice = ref data[0 ..< n]
        let expected = ref_sum_pairwise slice
        let s0 = Alloc.snapshot ()
        let actual = Array.sum_pairwise slice
        let u0 = Alloc.since s0
        Test.is_true (u0.allocs == 0 && u0.reallocs == 0 && u0.frees == 0)
        Test.equal (ref (f64_bits expected)) (ref (f64_bits actual))

test "f32 Array.sum_pairwise is 0-ULP bit-identical for n = 0..2000" =
    let data: [f32] = Array.init 2000 (\i ->
        let h = ((i * 1103515245 + 12345) & 0xffff) as f32
        let base = (h / 65536.0f) - 0.5f
        if i % 13 == 0 then 1.0e7f
        elif i % 13 == 1 then -1.0e7f
        elif i % 19 == 0 then 1.4e-45f
        else base * 10.0f)
    for n in 0 ..= 2000 do
        let slice = ref data[0 ..< n]
        let expected = ref_sum_pairwise slice
        let actual = Array.sum_pairwise slice
        Test.equal (ref (f32_bits expected)) (ref (f32_bits actual))

test "Array.sum_pairwise preserves -0.0, +0.0, Inf, and NaN bit-identically" =
    let empty: [f64] = []
    Test.equal (ref (f64_bits 0.0)) (ref (f64_bits (Array.sum_pairwise empty)))
    Test.equal (ref (f64_bits (-0.0))) (ref (f64_bits (Array.sum_pairwise [-0.0])))
    Test.equal (ref (f64_bits (-0.0))) (ref (f64_bits (Array.sum_pairwise [-0.0, -0.0, -0.0])))
    Test.equal (ref (f64_bits 0.0)) (ref (f64_bits (Array.sum_pairwise [-0.0, 0.0])))
    let inf = 1.0 / 0.0
    let nan = 0.0 / 0.0
    Test.is_true (Math.is_nan (Array.sum_pairwise [inf, -inf]))
    Test.is_true (Math.is_nan (Array.sum_pairwise [1.0, nan, 2.0]))
    Test.equal (ref (f64_bits inf)) (ref (f64_bits (Array.sum_pairwise [1.0, inf, 2.0])))
"#;
    let module = analyze(source).unwrap_or_else(|e| panic!("{}: {}", e.code, e.message));
    for target in [Target::Native, Target::Wasm32] {
        for optimization in [0, 3] {
            let report = run_tests(
                &module,
                &TestOptions {
                    target,
                    optimization,
                    wasm_max_memory: (target == Target::Wasm32).then_some(32 * 1024 * 1024),
                    ..Default::default()
                },
            )
            .unwrap_or_else(|e| panic!("{target:?} -O{optimization}: {}", e.message));
            assert_eq!(report.results.len(), 3, "{target:?} -O{optimization}");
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

#[test]
fn c29_array_fold_map_zero_alloc_and_matches_map_fold_monoid() {
    let source = r#"
test "Array.fold_map matches Array.map |> Array.fold_monoid with zero heap allocations" =
    let xs = [3il, -5, 12, 0, 7]
    let empty: [i64] = []

    let expected_sum = Array.map (\x -> Monoids.Sum { value: x }) xs |> Array.fold_monoid
    let expected_prod = Array.map (\x -> Monoids.Product { value: x + 10il }) xs |> Array.fold_monoid
    let expected_max = Array.map (\x -> Monoids.MaxOf { value: Maybe.Some x }) xs |> Array.fold_monoid
    let expected_min = Array.map (\x -> Monoids.MinOf { value: Maybe.Some x }) xs |> Array.fold_monoid
    let expected_empty_max = Array.map (\x -> Monoids.MaxOf { value: Maybe.Some x }) empty |> Array.fold_monoid

    let s0 = Alloc.snapshot ()
    let actual_sum = Array.fold_map (\x -> Monoids.Sum { value: x }) xs
    let actual_prod = Array.fold_map (\x -> Monoids.Product { value: x + 10il }) xs
    let actual_max = Array.fold_map (\x -> Monoids.MaxOf { value: Maybe.Some x }) xs
    let actual_min = Array.fold_map (\x -> Monoids.MinOf { value: Maybe.Some x }) xs
    let actual_empty_max = Array.fold_map (\x -> Monoids.MaxOf { value: Maybe.Some x }) empty
    let actual_all = Array.fold_map (\x -> Monoids.All { value: x > -10il }) xs
    let actual_any = Array.fold_map (\x -> Monoids.Any { value: x == 12il }) xs
    let u0 = Alloc.since s0

    Test.equal (ref 0il) (ref u0.allocs)
    Test.equal (ref expected_sum.value) (ref actual_sum.value)
    Test.equal (ref expected_prod.value) (ref actual_prod.value)
    Test.equal (ref (Maybe.or (-999il) expected_max.value)) (ref (Maybe.or (-999il) actual_max.value))
    Test.equal (ref (Maybe.or (-999il) expected_min.value)) (ref (Maybe.or (-999il) actual_min.value))
    Test.is_true (Maybe.is_none expected_empty_max.value && Maybe.is_none actual_empty_max.value)
    Test.is_true actual_all.value
    Test.is_true actual_any.value

test "Array.fold_mapr borrows non-Copy elements with zero heap allocations" =
    let words = ["fig", "banana", "kiwi"]
    let s0 = Alloc.snapshot ()
    let sum_len = Array.fold_mapr (\w -> Monoids.Sum { value: w.length }) words
    let max_len = Array.fold_mapr (\w -> Monoids.MaxOf { value: Maybe.Some w.length }) words
    let u0 = Alloc.since s0
    Test.equal (ref 0il) (ref u0.allocs)
    Test.equal (ref 13il) (ref sum_len.value)
    Test.equal (ref 6il) (ref (Maybe.or 0il max_len.value))
"#;
    let module = analyze(source).unwrap_or_else(|e| panic!("{}: {}", e.code, e.message));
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
            assert_eq!(report.results.len(), 2, "{target:?} -O{optimization}");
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

/// GE26: `Array.into_iter` consumes a 50,000-element `[string]` from the front with zero element
/// clones and zero extra heap allocations, and drops unconsumed `Drop`-implementing elements
/// exactly once (in reverse index order) while freeing the buffer once across early `return`,
/// `break`, and `try`-caught exception exits on native and `wasm32` at `-O0` and `-O3`.
#[test]
fn ge26_array_into_iter_zero_copy_front_consumption_and_early_exit_drops() {
    let source = r#"record Tracked {
    id: i64,
    drops: Arc<Atomic<i64>>,
    log: Arc<Atomic<i64>>,
}

instance Drop<Tracked> {
    fn drop item =
        let drops = Arc.get (ref item.drops)
        let log = Arc.get (ref item.log)
        Atomic.store drops (Atomic.load drops + 1)
        Atomic.store log (Atomic.load log * 10 + item.id)
}

def make_tracked :: ref Arc<Atomic<i64>> -> ref Arc<Atomic<i64>> -> [Tracked] = \drops log ->
    new [Tracked](5, \i -> Tracked { id: i + 1, drops: Arc.share drops, log: Arc.share log })

def find_by_return :: own [Tracked] -> own i64 -> Maybe<Tracked> = \items target ->
    for item in Array.into_iter items do
        if item.id == target then return Maybe.Some item
    Maybe.None

test "Array.into_iter consumes 50000 heap strings with zero clones and zero extra allocations" =
    let words = new [string](50000, \i -> "item-01234567890123456789-" + str i)
    let before = Alloc.snapshot ()
    let mut total_len = 0i64
    let mut count = 0i64
    let mut first_len = 0i64
    let mut last_len = 0i64
    for word in Array.into_iter words do
        if count == 0 then first_len = word.length
        last_len = word.length
        total_len = total_len + word.length
        count = count + 1
    let used = Alloc.since before
    // 0 element clones, 0 extra heap allocs; 50000 string buffers + 1 array buffer freed once.
    Test.equal (ref 0i64) (ref used.allocs)
    Test.equal (ref 0i64) (ref used.reallocs)
    Test.equal (ref 50001i64) (ref used.frees)
    Test.equal (ref 50000i64) (ref count)
    Test.equal (ref 27i64) (ref first_len)
    Test.equal (ref 31i64) (ref last_len)
    Test.is_true (total_len > 50000 * 27)

test "Array.into_iter early return drops unconsumed elements once in reverse order and frees buffer once" =
    let drops = Arc.new (Atomic.create 0i64)
    let log = Arc.new (Atomic.create 0i64)
    let items = make_tracked (ref drops) (ref log)
    let before = Alloc.snapshot ()
    let mut moved_id = 0i64
    let mut drops_before_kept_drop = 0i64
    let mut log_before_kept_drop = 0i64
    let mut allocs_during = 0i64
    let mut frees_during = 0i64
    let () =
        let found = find_by_return items 2
        let during = Alloc.since before
        allocs_during = during.allocs
        frees_during = during.frees
        drops_before_kept_drop = Atomic.load (Arc.get (ref drops))
        log_before_kept_drop = Atomic.load (Arc.get (ref log))
        match found with
        | Maybe.Some kept -> moved_id = kept.id
        | Maybe.None -> ()
    let drops_after = Atomic.load (Arc.get (ref drops))
    let log_after = Atomic.load (Arc.get (ref log))
    Test.equal (ref 2i64) (ref moved_id)
    Test.equal (ref 0i64) (ref allocs_during)
    Test.equal (ref 1i64) (ref frees_during)
    Test.equal (ref 4i64) (ref drops_before_kept_drop)
    Test.equal (ref 1543i64) (ref log_before_kept_drop)
    Test.equal (ref 5i64) (ref drops_after)
    Test.equal (ref 15432i64) (ref log_after)

test "Array.into_iter break drops unconsumed elements once in reverse order and frees buffer once" =
    let drops = Arc.new (Atomic.create 0i64)
    let log = Arc.new (Atomic.create 0i64)
    let items = make_tracked (ref drops) (ref log)
    let before = Alloc.snapshot ()
    let mut moved_id = 0i64
    let mut drops_before_kept_drop = 0i64
    let mut log_before_kept_drop = 0i64
    let mut allocs_during = 0i64
    let mut frees_during = 0i64
    let () =
        let mut found: Maybe<Tracked> = Maybe.None
        for item in Array.into_iter items do
            if item.id == 2 then
                found = Maybe.Some item
                break
        let during = Alloc.since before
        allocs_during = during.allocs
        frees_during = during.frees
        drops_before_kept_drop = Atomic.load (Arc.get (ref drops))
        log_before_kept_drop = Atomic.load (Arc.get (ref log))
        match found with
        | Maybe.Some kept -> moved_id = kept.id
        | Maybe.None -> ()
    let drops_after = Atomic.load (Arc.get (ref drops))
    let log_after = Atomic.load (Arc.get (ref log))
    Test.equal (ref 2i64) (ref moved_id)
    Test.equal (ref 0i64) (ref allocs_during)
    Test.equal (ref 1i64) (ref frees_during)
    Test.equal (ref 4i64) (ref drops_before_kept_drop)
    Test.equal (ref 1543i64) (ref log_before_kept_drop)
    Test.equal (ref 5i64) (ref drops_after)
    Test.equal (ref 15432i64) (ref log_after)

test "Array.into_iter try-caught exception drops all elements once and frees buffer once" =
    let drops = Arc.new (Atomic.create 0i64)
    let log = Arc.new (Atomic.create 0i64)
    let items = make_tracked (ref drops) (ref log)
    let before = Alloc.snapshot ()
    let caught =
        let outcome: Result<i64, Exception> =
            try
                let mut sum = 0i64
                for item in Array.into_iter items do
                    if item.id == 2 then
                        let boom = @checked (9223372036854775807i64 + item.id)
                        sum = sum + boom
                    sum = sum + item.id
                sum
            with
            | e -> e
        match outcome with
        | Ok _ -> false
        | Error _ -> true
    let used = Alloc.since before
    let drops_after = Atomic.load (Arc.get (ref drops))
    let log_after = Atomic.load (Arc.get (ref log))
    Test.is_true caught
    Test.equal (ref 0i64) (ref used.reallocs)
    // Array buffer (allocated before `before`) is freed once; at most 1 alloc/free pair for the
    // caught exception payload itself, zero element clones or extra array allocations.
    Test.equal (ref 1i64) (ref (used.frees - used.allocs))
    Test.is_true (used.allocs <= 1i64)
    Test.equal (ref 5i64) (ref drops_after)
    Test.equal (ref 12543i64) (ref log_after)
"#;
    let module = analyze(source).unwrap_or_else(|e| panic!("{}: {}", e.code, e.message));
    for wasm in [false, true] {
        let ir = llvm::emit_target(&module, llvm::Entry::Library, wasm).unwrap();
        assert_eq!(
            ir,
            llvm::emit_target(&module, llvm::Entry::Library, wasm).unwrap(),
            "IR must be deterministic for wasm={wasm}"
        );
    }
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
            assert_eq!(report.results.len(), 4, "{target:?} -O{optimization}");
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
