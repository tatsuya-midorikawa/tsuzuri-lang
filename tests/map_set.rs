use tsuzuri::driver::{Target, TestOptions, run_tests};
use tsuzuri::{analyze, llvm};

#[test]
fn ordered_containers_are_opaque_noncopy_owned_values() {
    let source = "let map: Map<i64, string> = Map.empty()\nlet set = Set.singleton \"key\"\nMap.len (&map) + Set.len (&set)";
    let module = analyze(source).unwrap();
    for wasm in [false, true] {
        let ir = llvm::emit_target(&module, llvm::Entry::Library, wasm).unwrap();
        assert_eq!(
            ir,
            llvm::emit_target(&module, llvm::Entry::Library, wasm).unwrap()
        );
    }
    for source in [
        "let map: Map<i64, i64> = Map { entries: Vec.empty() }\n0",
        "let map = Map.singleton 1 2\nmap.entries.length",
        "let map = Map.singleton 1 2\nlet other = { map with entries = Vec.empty() }\nMap.len (&other)",
        "let map = Map.singleton 1 2\nmatch map with | Map { entries = storage } -> Vec.len (&storage)",
        "let set = Set.singleton 1\nmatch set with | { entries = storage } -> Vec.len (&storage)",
        "let map: Map<i64, i64> = Map { head: Vec.empty(), rest: Vec.empty(), length: 0 }\n0",
        "let map = Map.singleton 1 2\nmap.head.length",
        "let map = Map.singleton 1 2\nlet other = { map with length = 5 }\nMap.len (&other)",
        "let map = Map.singleton 1 2\nmatch map with | Map { rest = storage } -> Vec.len (&storage)",
        "let set = Set.singleton 1\nmatch set with | { head = storage } -> Vec.len (&storage)",
        "let set = Set.singleton 1\nset.rest.length",
    ] {
        assert_eq!(analyze(source).unwrap_err().code, "E1022", "{source}");
    }
    assert_eq!(
        analyze("let map = Map.singleton 1 2\nlet other = map\nMap.len (&map) + Map.len (&other)")
            .unwrap_err()
            .code,
        "E1012"
    );
    assert_eq!(
        analyze("export def bad :: Map<i64, i64>\nfn bad = Map.singleton 1 2")
            .unwrap_err()
            .code,
        "E1008"
    );
}

#[test]
fn ordered_lookup_updates_and_snapshots_use_only_required_constraints() {
    for source in [
        "let map = Map.insert \"a\" 1 (Map.singleton \"b\" 2)\nlet value = Map.at \"b\" (&map)\nassert (deref value == 2)\nMap.fold (\\total key value -> total + key.length + deref value) 0 (&map)",
        "let map = Map.insert 2 \"new\" (Map.singleton 2 \"old\")\nlet value = Map.at 2 (&map)\nvalue.length",
        "let map = Map.insert 1 10 (Map.singleton 2 20)\nlet keys = Map.keys (&map)\nlet values = Map.values (&map)\nlet pairs = Map.to_array (&map)\nlet map = Map.remove 2 map\nassert (Maybe.get (Map.get 1 (&map)) == 10)\nkeys[0] + values[0] + pairs.length",
        "let set = Set.remove \"a\" (Set.insert \"b\" (Set.singleton \"a\"))\nSet.fold (\\total key -> total + key.length) 0 (&set)",
        "record Key { name: string } deriving (Eq, Ord)\nlet map = Map.insert (Key { name: \"x\" }) 42 (Map.empty())\nMap.get (Key { name: \"x\" }) (&map)",
    ] {
        let module = analyze(source).unwrap_or_else(|error| panic!("{source}\n{error:?}"));
        for wasm in [false, true] {
            llvm::emit_target(&module, llvm::Entry::Library, wasm).unwrap();
        }
    }
    for (source, code) in [
        ("let map = Map.singleton 1 \"x\"\nMap.get 1 (&map)", "E1005"),
        ("let map = Map.singleton \"x\" 1\nMap.keys (&map)", "E1005"),
        (
            "let map = Map.singleton 1 2\nlet next = Map.insert 2 3 map\nMap.len (&map)",
            "E1012",
        ),
        (
            "let map = Map.singleton 1 \"x\"\nlet value = Map.at 1 (&map)\nlet next = Map.remove 1 map\nvalue.length",
            "E1014",
        ),
        (
            "fn bad() -> &string { let map = Map.singleton 1 \"x\"; Map.at 1 (&map) }",
            "E1013",
        ),
        (
            "record Key { value: i64 }\nlet map = Map.insert (Key { value: 1 }) 2 (Map.empty())\nMap.len (&map)",
            "E1005",
        ),
    ] {
        assert_eq!(analyze(source).unwrap_err().code, code, "{source}");
    }
}

#[test]
fn set_algebra_and_borrowed_map_values_preserve_ownership() {
    assert_eq!(analyze("let union = 1\nunion").unwrap_err().code, "E0002");
    for source in [
        "let left = Set.insert 2 (Set.singleton 1)\nlet right = Set.insert 3 (Set.singleton 2)\nlet common = Set.intersect (&left) (&right)\nlet different = Set.difference (&left) (&right)\nlet both = Set.union left right\nSet.len (&common) + Set.len (&different) + Set.len (&both)",
        "let set = Set.union (Set.singleton \"x\") (Set.insert \"y\" (Set.singleton \"x\"))\nSet.fold (\\total key -> total + key.length) 0 (&set)",
        "let text = \"borrowed\"\nlet map = Map.singleton 1 (ref text)\nlet value = Map.at 1 (&map)\nvalue.length",
        "let map = Map.singleton 1 (Owned.function (\\() -> 42))\nlet map = Map.remove 1 map\nMap.len (&map)",
    ] {
        let module = analyze(source).unwrap_or_else(|error| panic!("{source}\n{error:?}"));
        for wasm in [false, true] {
            llvm::emit_target(&module, llvm::Entry::Library, wasm).unwrap();
        }
    }
    for (source, code) in [
        (
            "let left = Set.singleton \"x\"\nlet right = Set.singleton \"y\"\nSet.intersect (&left) (&right)",
            "E1005",
        ),
        (
            "fn bad() -> Map<i64, ref string> { let text = \"borrowed\"; Map.singleton 1 (ref text) }",
            "E1013",
        ),
        (
            "let mut value = 1\nlet map = Map.singleton 0 (ref mut value)\nMap.len (&map)",
            "E1013",
        ),
        ("record Wrapped { map: Map<i64, ref mut string> }", "E1013"),
        (
            "record Holder<'a> { value: 'a }\nfn bad(map: Map<i64, ref mut string>) -> Holder<Map<i64, ref mut string>> { Holder { value: map } }",
            "E1013",
        ),
    ] {
        assert_eq!(analyze(source).unwrap_err().code, code, "{source}");
    }
}

/// PR38: `Map` / `Set` in-place value replacement (`Vec.at_mut`), bulk `@llvm.memmove` /
/// `@llvm.memcpy` chunk operations (`Vec.__insert_at` / `__remove_at` / `__split_off` /
/// `__append`), and hoisted `Eq.eq` checks preserve zero leaks on owned `Map<string, Vec<string>>`,
/// chunk invariants across splits and merges, and `f64::NAN` traps on native and WebAssembly.
#[test]
fn owned_map_heavy_churn_leaks_zero_and_nan_traps_preserved() {
    let churn_source = r#"def make_vec :: own i64 -> own i64 -> Vec<string>
fn make_vec key tag =
    let mut v: Vec<string> = Vec.with_cap 2
    v = Vec.push_owned ($"k{key}_v{tag}") v
    v = Vec.push_owned ($"tail_{tag}") v
    v

def run_owned_churn :: unit -> bool
fn run_owned_churn _u =
    let mut map: Map<string, Vec<string>> = Map.empty()
    // Insert 1,324 keys in scrambled order to cross SINGLE_LIMIT (1,024) and force multi-chunk splits (3+ chunks).
    for i in 0i64 ..< 1324 do
        let k = (i * 353) % 1324
        map = Map.insert ($"key_{10000 + k}") (make_vec k 1) map
    let split_chunks = Map.chunk_count (ref map)
    let split_ok = split_chunks >= 3 && Map.len (ref map) == 1324 && Map.invariants_hold (ref map)
    // Heavy overwrite of existing owned values: old Vec<string> must drop, retained string key must stay valid.
    for i in 0i64 ..< 1324 do
        let k = (i * 197) % 1324
        map = Map.insert ($"key_{10000 + k}") (make_vec k 2) map
    let mut values_ok = Map.len (ref map) == 1324 && Map.chunk_count (ref map) == split_chunks
    for k in 0i64 ..< 1324 do
        let v = Map.at ($"key_{10000 + k}") (ref map)
        if Vec.len v != 2 || String.compare (Vec.at 0 v) (ref $"k{k}_v2") != 0 then values_ok = false
    // Remove 1,224 keys to trigger chunk merges back down to 1 single-layer chunk, then clear the rest.
    for i in 0i64 ..< 1224 do
        map = Map.remove ($"key_{10000 + i}") map
    let merged_ok = Map.len (ref map) == 100 && Map.chunk_count (ref map) == 1 && Map.invariants_hold (ref map)
    for i in 1224i64 ..< 1324 do
        map = Map.remove ($"key_{10000 + i}") map
    let empty_ok = Map.is_empty (ref map) && Map.chunk_count (ref map) == 0 && Map.invariants_hold (ref map)
    split_ok && values_ok && merged_ok && empty_ok

def run_owned_set_churn :: unit -> bool
fn run_owned_set_churn _u =
    let mut set: Set<string> = Set.empty()
    for i in 0i64 ..< 1324 do
        let k = (i * 353) % 1324
        set = Set.insert ($"s_{10000 + k}") set
    let split_ok = Set.chunk_count (ref set) >= 3 && Set.len (ref set) == 1324 && Set.invariants_hold (ref set)
    for i in 0i64 ..< 1224 do
        set = Set.remove ($"s_{10000 + i}") set
    let merged_ok = Set.chunk_count (ref set) == 1 && Set.len (ref set) == 100 && Set.invariants_hold (ref set)
    for i in 1224i64 ..< 1324 do
        set = Set.remove ($"s_{10000 + i}") set
    split_ok && merged_ok && Set.is_empty (ref set) && Set.chunk_count (ref set) == 0

test "Map<string, Vec<string>> and Set<string> churn preserves invariants with zero leaks" =
    let start = Alloc.snapshot ()
    let ok = run_owned_churn () && run_owned_set_churn ()
    let used = Alloc.since start
    Test.is_true (ok && used.allocs > 0 && used.allocs == used.frees)

test "Map overwrite allocates nothing for i64 values" =
    let mut single_map: Map<i64, i64> = Map.empty()
    for i in 0i64 ..< 900 do
        single_map = Map.insert i i single_map
    let start_single = Alloc.snapshot ()
    for i in 0i64 ..< 900 do
        single_map = Map.insert i (i * 2) single_map
    let used_single = Alloc.since start_single
    let mut multi_map: Map<i64, i64> = Map.empty()
    for i in 0i64 ..< 1200 do
        multi_map = Map.insert i i multi_map
    let start_multi = Alloc.snapshot ()
    for i in 0i64 ..< 1200 do
        multi_map = Map.insert i (i * 2) multi_map
    let used_multi = Alloc.since start_multi
    Test.is_true (
        Map.chunk_count (ref single_map) == 1 &&
        used_single.allocs == 0 && used_single.reallocs == 0 && used_single.frees == 0 &&
        Maybe.get (Map.get 899 (ref single_map)) == 1798 &&
        Map.chunk_count (ref multi_map) >= 3 &&
        used_multi.allocs == 0 && used_multi.reallocs == 0 && used_multi.frees == 0 &&
        Maybe.get (Map.get 1199 (ref multi_map)) == 2398
    )
"#;
    let module =
        analyze(churn_source).unwrap_or_else(|error| panic!("{}: {}", error.code, error.message));
    for wasm in [false, true] {
        let ir = llvm::emit_target(&module, llvm::Entry::Library, wasm).unwrap();
        assert_eq!(
            ir,
            llvm::emit_target(&module, llvm::Entry::Library, wasm).unwrap()
        );
        let memmove = if wasm {
            "@llvm.memmove.p0.p0.i32("
        } else {
            "@llvm.memmove.p0.p0.i64("
        };
        assert!(
            ir.contains(memmove),
            "expected {memmove} in Map/Set chunk ops (wasm={wasm})"
        );
        // `Map.replace_value` mutates the entry's value slot in place without growing or popping.
        if let Some(pos) = ir.find("define internal fastcc ") {
            for block in ir[pos..].split("define internal fastcc ").skip(1) {
                if block.contains("tz.fn.Map.replace_value.") {
                    let body = block.split("\n}\n").next().unwrap();
                    assert!(
                        !body.contains("@tz.vec.grow_one("),
                        "replace_value must not call @tz.vec.grow_one:\n{body}"
                    );
                    assert!(
                        !body.contains("tz.fn.Map.take."),
                        "replace_value must not call Map.take:\n{body}"
                    );
                }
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
            .unwrap_or_else(|error| panic!("{}: {}", error.code, error.message));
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

    let nan_source = r#"test "Map.insert NaN traps" =
    let nan = 0.0 / 0.0
    let _ = Map.insert nan 1 (Map.empty())

test "Map.get NaN traps on non-empty map" =
    let nan = 0.0 / 0.0
    let m = Map.empty() |> Map.insert 1.0 1 |> Map.insert 2.0 2
    let _ = Map.get nan (ref m)

test "Map.singleton NaN traps on lookup and insert" =
    let nan = 0.0 / 0.0
    let m = Map.singleton nan 1
    let _ = Map.has 1.0 (ref m)

test "Map.singleton NaN traps on insert" =
    let nan = 0.0 / 0.0
    let _ = Map.singleton nan 1 |> Map.insert 2.0 2

test "Set.insert NaN traps" =
    let nan = 0.0 / 0.0
    let _ = Set.insert nan (Set.empty())

test "Set.singleton NaN traps on contains" =
    let nan = 0.0 / 0.0
    let s = Set.singleton nan
    let _ = Set.contains 1.0 (ref s)

test "Map.change NaN traps on empty map" =
    let nan = 0.0 / 0.0
    let empty: Map<f64, i64> = Map.empty()
    let _ = Map.change nan (\_ -> Maybe.None) empty

test "Map.singleton NaN traps on change" =
    let nan = 0.0 / 0.0
    let _ = Map.singleton nan 1 |> Map.change 2.0 (\prev -> prev)
"#;
    let nan_module =
        analyze(nan_source).unwrap_or_else(|error| panic!("{}: {}", error.code, error.message));
    for target in [Target::Native, Target::Wasm32] {
        for optimization in [0, 3] {
            let report = run_tests(
                &nan_module,
                &TestOptions {
                    target,
                    optimization,
                    ..Default::default()
                },
            )
            .unwrap_or_else(|error| panic!("{}: {}", error.code, error.message));
            assert_eq!(report.results.len(), 8);
            for result in &report.results {
                assert!(
                    result.failure.is_some(),
                    "{target:?} -O{optimization} {} should have trapped on NaN",
                    result.case.name
                );
            }
        }
    }
}

/// PR45: `Map.search_slice` and `Set.search_slice` monobound binary search loops are proved
/// bounds-check-free by `ranges.rs`, and `Map.change` performs single-lookup insert/update/remove
/// with zero allocations on existing `Copy` entries and works with borrowed values.
#[test]
fn map_change_and_branchless_binary_search_preserve_semantics_without_slice_traps() {
    let source = r#"export def probe_ir :: i64 -> i64
fn probe_ir key =
    let map = Map.empty() |> Map.change key (\prev -> Maybe.Some (Maybe.or 0 prev + 1))
    let set = Set.empty() |> Set.insert key
    Maybe.or 0 (Map.get key (ref map)) + (if Set.contains key (ref set) then 1 else 0)

test "Map.change inserts updates removes and allocates nothing on in-place update" =
    let bump = \prev -> Maybe.Some (Maybe.or 0 prev + 1)
    let mut map: Map<i64, i64> = Map.empty()
    map = Map.change 10 (\_ -> Maybe.None) map
    let empty_ok = Map.is_empty (ref map)
    for i in 0i64 ..< 600 do
        let k = (i * 353) % 600
        map = Map.change k bump map
    let start = Alloc.snapshot ()
    for i in 0i64 ..< 600 do
        let k = (i * 197) % 600
        map = Map.change k (\prev -> Maybe.Some (Maybe.or 0 prev + 10)) map
    let used = Alloc.since start
    let inplace_ok = used.allocs == 0 && used.reallocs == 0 && used.frees == 0 && Maybe.get (Map.get 599 (ref map)) == 11
    // No-op on missing keys (> max and interior) leaves length and invariants intact.
    map = Map.change 9999 (\_ -> Maybe.None) map
    map = Map.change (-5) (\_ -> Maybe.None) map
    let noop_ok = Map.len (ref map) == 600 && Map.invariants_hold (ref map)
    let mut set: Set<i64> = Set.empty()
    for i in 0i64 ..< 600 do
        set = Set.insert ((i * 251) % 600) set
    let set_ok = Set.len (ref set) == 600 && Set.contains 0 (ref set) && Set.contains 599 (ref set) && !(Set.contains 600 (ref set))
    Test.is_true (empty_ok && inplace_ok && noop_ok && set_ok)

test "Map.change works with owned string keys tuple values and signed zero keys" =
    let words = Map.empty() |> Map.change "tea" (\_ -> Maybe.Some (3, 30)) |> Map.change "tea" (\prev ->
        match prev with
        | Maybe.Some (c, s) -> Maybe.Some (c + 1, s + 10)
        | Maybe.None -> Maybe.None)
    let (cnt, sum) = Maybe.get (Map.get "tea" (ref words))
    let words_ok = cnt == 4 && sum == 40
    let z = Map.singleton (-0.0) 1 |> Map.change 0.0 (\prev -> Maybe.Some (Maybe.or 0 prev + 1))
    let keys = Map.keys (ref z)
    let sign_ok = Maybe.get (Map.get 0.0 (ref z)) == 2 && (1.0 / keys[0]) < 0.0
    Test.is_true (words_ok && sign_ok)
"#;
    let module =
        analyze(source).unwrap_or_else(|error| panic!("{}: {}", error.code, error.message));
    for wasm in [false, true] {
        let ir = llvm::emit_target(&module, llvm::Entry::Library, wasm).unwrap();
        let mut checked_map_slice = false;
        let mut checked_set_slice = false;
        if let Some(pos) = ir.find("define internal fastcc ") {
            for block in ir[pos..].split("define internal fastcc ").skip(1) {
                let header = block.lines().next().unwrap_or("");
                let is_map = header.contains("@tz.fn.Map.search_slice.");
                let is_set = header.contains("@tz.fn.Set.search_slice.");
                if is_map || is_set {
                    let body = block.split("\n}\n").next().unwrap();
                    assert!(
                        !body.contains("@llvm.trap("),
                        "search_slice must have zero bounds-check traps (wasm={wasm}):\n{body}"
                    );
                    checked_map_slice |= is_map;
                    checked_set_slice |= is_set;
                }
            }
        }
        assert!(
            checked_map_slice && checked_set_slice,
            "expected both Map.search_slice and Set.search_slice in IR (wasm={wasm})"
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

/// PR54: Dropping `Map` and `Set` values across the `SINGLE_LIMIT` (1,024) and multi-chunk boundaries
/// runs `Drop` in strictly ascending key order on both native and WebAssembly at `-O0` and `-O3`.
#[test]
fn ordered_containers_drop_in_ascending_key_order_across_single_limit_and_chunks() {
    let source = r#"record DropVal { key: i64, next: ref Atomic<i64>, ok: ref Atomic<i64> }

instance Drop<DropVal> {
    fn drop item =
        let expected = Atomic.fetch_add item.next 1
        if expected != item.key then Atomic.store item.ok 0
}

record DropKey { key: i64, next: ref Atomic<i64>, ok: ref Atomic<i64> }

instance Eq<DropKey> {
    fn eq a b = a.key == b.key
    fn ne a b = a.key != b.key
}

instance Ord<DropKey> {
    fn lt a b = a.key < b.key
    fn le a b = a.key <= b.key
    fn gt a b = a.key > b.key
    fn ge a b = a.key >= b.key
}

instance Drop<DropKey> {
    fn drop item =
        let expected = Atomic.fetch_add item.next 1
        if expected != item.key then Atomic.store item.ok 0
}

def build_and_drop_map :: i64 -> bool -> ref Atomic<i64> -> ref Atomic<i64> -> bool
fn build_and_drop_map count expect_single next ok =
    let mut map: Map<i64, DropVal> = Map.empty()
    for i in 0i64 ..< count do
        let k = (i * 353) % count
        map = Map.insert k (DropVal { key: k, next: next, ok: ok }) map
    let c = Map.chunk_count (ref map)
    (if expect_single then c == 1 else c >= 3) && Map.invariants_hold (ref map)

def check_map_drop_order :: i64 -> bool -> bool
fn check_map_drop_order count expect_single =
    let next = Atomic.create 0i64
    let ok = Atomic.create 1i64
    let chunks_ok = build_and_drop_map count expect_single (ref next) (ref ok)
    chunks_ok && Atomic.load (ref next) == count && Atomic.load (ref ok) == 1

def build_and_drop_set :: i64 -> bool -> ref Atomic<i64> -> ref Atomic<i64> -> bool
fn build_and_drop_set count expect_single next ok =
    let mut set: Set<DropKey> = Set.empty()
    for i in 0i64 ..< count do
        let k = (i * 353) % count
        set = Set.insert (DropKey { key: k, next: next, ok: ok }) set
    let c = Set.chunk_count (ref set)
    (if expect_single then c == 1 else c >= 3) && Set.invariants_hold (ref set)

def check_set_drop_order :: i64 -> bool -> bool
fn check_set_drop_order count expect_single =
    let next = Atomic.create 0i64
    let ok = Atomic.create 1i64
    let chunks_ok = build_and_drop_set count expect_single (ref next) (ref ok)
    chunks_ok && Atomic.load (ref next) == count && Atomic.load (ref ok) == 1

test "Map drops in ascending key order at SINGLE_LIMIT and across multiple chunks" =
    Test.is_true (check_map_drop_order 1024 true && check_map_drop_order 1100 false)

test "Set drops in ascending key order at SINGLE_LIMIT and across multiple chunks" =
    Test.is_true (check_set_drop_order 1024 true && check_set_drop_order 1100 false)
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

/// PS16: `Map.values`/`Map.keys`/`Set.to_array` fuse as `P1` builders with zero intermediate array
/// allocations, `Map`/`Set` iterators and folds traverse multi-chunk containers accurately, and
/// `Set.union`/`intersect`/`difference` handle empty, skewed, disjoint, overlapping, non-`Copy`
/// left-representative, and singleton-`NaN` cases across native and WebAssembly at `-O0` and `-O3`.
#[test]
fn ps16_map_set_fusion_iterators_and_set_algebra_edges() {
    let source = r#"record LabeledKey { id: i64, label: string }
instance Eq<LabeledKey> {
    fn eq a b = a.id == b.id
    fn ne a b = a.id != b.id
}
instance Ord<LabeledKey> {
    fn lt a b = a.id < b.id
    fn le a b = a.id <= b.id
    fn gt a b = a.id > b.id
    fn ge a b = a.id >= b.id
}

test "PS16 Map.values Map.keys and Set.to_array match iter and fold with zero leaks" =
    let mut map: Map<i64, i64> = Map.empty()
    let mut set: Set<i64> = Set.empty()
    for i in 1i64 ..= 1200 do
        map = Map.insert i (i * 2) map
        set = Set.insert i set
    let expected_keys = 1200 * 1201 / 2
    let expected_vals = expected_keys * 2
    let snap = Alloc.snapshot ()
    let ksum = Map.keys (ref map) |> Array.sum
    let vsum = Map.values (ref map) |> Array.sum
    let ssum = Set.to_array (ref set) |> Array.sum
    let used = Alloc.since snap
    // Verify multi-chunk iter and fold match the exact same sums.
    let mut iter_ksum = 0i64
    let mut iter_vsum = 0i64
    for (k, v) in Map.iter (ref map) do
        iter_ksum = iter_ksum + deref k
        iter_vsum = iter_vsum + deref v
    let mut iter_ssum = 0i64
    for k in Set.iter (ref set) do
        iter_ssum = iter_ssum + deref k
    let fold_vsum = Map.fold (\acc _k v -> acc + deref v) 0i64 (ref map)
    let fold_ssum = Set.fold (\acc k -> acc + deref k) 0i64 (ref set)
    Test.is_true (
        ksum == expected_keys && vsum == expected_vals && ssum == expected_keys &&
        iter_ksum == expected_keys && iter_vsum == expected_vals && iter_ssum == expected_keys &&
        fold_vsum == expected_vals && fold_ssum == expected_keys &&
        used.allocs == used.frees
    )

test "PS16 Set.union intersect difference handle empty skewed disjoint and left-representative" =
    // Skewed union (left >> right and right >> left) preserves left representative for non-Copy keys.
    let mut big_l: Set<LabeledKey> = Set.empty()
    for i in 0i64 ..< 200 do
        big_l = Set.insert (LabeledKey { id: i, label: $"left_{i}" }) big_l
    let small_r = Set.empty()
        |> Set.insert (LabeledKey { id: 5, label: "right_5" })
        |> Set.insert (LabeledKey { id: 999, label: "right_999" })
    let u1 = Set.union big_l small_r
    let mut u1_ok = Set.len (ref u1) == 201 && Set.invariants_hold (ref u1)
    for k in Set.iter (ref u1) do
        if k.id == 5 && k.label != "left_5" then u1_ok = false
        if k.id == 999 && k.label != "right_999" then u1_ok = false

    let small_l = Set.empty()
        |> Set.insert (LabeledKey { id: 7, label: "left_7" })
        |> Set.insert (LabeledKey { id: (-1), label: "left_neg" })
    let mut big_r: Set<LabeledKey> = Set.empty()
    for i in 0i64 ..< 200 do
        big_r = Set.insert (LabeledKey { id: i, label: $"right_{i}" }) big_r
    let u2 = Set.union small_l big_r
    let mut u2_ok = Set.len (ref u2) == 201 && Set.invariants_hold (ref u2)
    for k in Set.iter (ref u2) do
        if k.id == 7 && k.label != "left_7" then u2_ok = false
        if k.id == (-1) && k.label != "left_neg" then u2_ok = false

    // Disjoint multi-chunk union, intersect, and difference.
    let mut lo: Set<i64> = Set.empty()
    let mut hi: Set<i64> = Set.empty()
    for i in 0i64 ..< 1400 do
        lo = Set.insert i lo
        hi = Set.insert (5000 + i) hi
    let inter_disjoint = Set.intersect (ref lo) (ref hi)
    let diff_disjoint = Set.difference (ref lo) (ref hi)
    let union_disjoint = Set.union lo hi
    let disjoint_ok =
        Set.is_empty (ref inter_disjoint) &&
        Set.len (ref diff_disjoint) == 1400 && Set.invariants_hold (ref diff_disjoint) &&
        Set.len (ref union_disjoint) == 2800 && Set.invariants_hold (ref union_disjoint)

    // Skewed intersect and difference (both directions).
    let mut big: Set<i64> = Set.empty()
    for i in 0i64 ..< 1500 do big = Set.insert i big
    let tiny = Set.empty() |> Set.insert 10 |> Set.insert 1499 |> Set.insert 9999
    let i_lr = Set.intersect (ref big) (ref tiny)
    let i_rl = Set.intersect (ref tiny) (ref big)
    let d_rl = Set.difference (ref tiny) (ref big)
    let d_lr = Set.difference (ref big) (ref tiny)
    let skewed_ok =
        Set.to_array (ref i_lr) == [10, 1499] &&
        Set.to_array (ref i_rl) == [10, 1499] &&
        Set.to_array (ref d_rl) == [9999] &&
        Set.len (ref d_lr) == 1498 && Set.invariants_hold (ref d_lr)

    // Empty fast paths.
    let empty_s: Set<i64> = Set.empty()
    let one = Set.singleton 42
    let empty_ok =
        Set.to_array (ref (Set.intersect (ref empty_s) (ref one))) == [] &&
        Set.to_array (ref (Set.difference (ref one) (ref empty_s))) == [42] &&
        Set.to_array (ref (Set.union (Set.empty()) (Set.singleton 42))) == [42] &&
        Set.to_array (ref (Set.union (Set.singleton 42) (Set.empty()))) == [42]

    Test.is_true (u1_ok && u2_ok && disjoint_ok && skewed_ok && empty_ok)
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

    // At -O3, Map.values / Map.keys / Set.to_array fuse with Array.sum for zero intermediate allocations.
    let fusion_source = r#"test "PS16 O3 fusion eliminates intermediate arrays for Map.keys Map.values Set.to_array" =
    let mut map: Map<i64, i64> = Map.empty()
    let mut set: Set<i64> = Set.empty()
    for i in 1i64 ..= 1200 do
        map = Map.insert i (i * 2) map
        set = Set.insert i set
    let expected_keys = 1200 * 1201 / 2
    let snap = Alloc.snapshot ()
    let ksum = Map.keys (ref map) |> Array.sum
    let vsum = Map.values (ref map) |> Array.sum
    let ssum = Set.to_array (ref set) |> Array.sum
    let used = Alloc.since snap
    Test.is_true (ksum == expected_keys && vsum == expected_keys * 2 && ssum == expected_keys && used.allocs == 0 && used.frees == 0)
"#;
    let fusion_module =
        analyze(fusion_source).unwrap_or_else(|error| panic!("{}: {}", error.code, error.message));
    for target in [Target::Native, Target::Wasm32] {
        let report = run_tests(
            &fusion_module,
            &TestOptions {
                target,
                optimization: 3,
                ..Default::default()
            },
        )
        .unwrap_or_else(|error| panic!("{}: {}", error.code, error.message));
        assert_eq!(report.results.len(), 1);
        assert!(
            report.results[0].failure.is_none(),
            "{target:?} -O3 fusion: {:?}\n{}",
            report.results[0].failure,
            report.results[0].output
        );
    }

    // Singleton NaN must still trap in Set.union/intersect/difference even with an empty peer.
    let nan_source = r#"test "Set.union singleton NaN with empty traps" =
    let nan = 0.0 / 0.0
    let _ = Set.union (Set.singleton nan) (Set.empty())

test "Set.intersect singleton NaN with empty traps" =
    let nan = 0.0 / 0.0
    let s = Set.singleton nan
    let e: Set<f64> = Set.empty()
    let _ = Set.intersect (ref s) (ref e)

test "Set.difference singleton NaN with empty traps" =
    let nan = 0.0 / 0.0
    let s = Set.singleton nan
    let e: Set<f64> = Set.empty()
    let _ = Set.difference (ref s) (ref e)
"#;
    let nan_module =
        analyze(nan_source).unwrap_or_else(|error| panic!("{}: {}", error.code, error.message));
    for target in [Target::Native, Target::Wasm32] {
        for optimization in [0, 3] {
            let report = run_tests(
                &nan_module,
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
                    "{target:?} -O{optimization} {} should have trapped on NaN",
                    result.case.name
                );
            }
        }
    }
}

/// C28: `Map.has_ref`/`get_ref`/`at_ref`/`try_at_ref` and `Set.contains_ref` perform zero heap
/// allocations for `string` keys, `Map.of_array`/`Set.of_array` match left-to-right `insert` fold
/// across single and multi-chunk sizes, `Map.map`/`filter`/`union` preserve invariants on non-`Copy`
/// entries, and `Map.try_fold`/`Set.try_fold` short-circuit immediately on the first `Result.Error`.
#[test]
fn c28_map_set_ref_lookups_of_array_transforms_and_try_fold() {
    // Borrow region check: `Map.at_ref` borrows only the map, so the key can be moved afterward.
    let borrow_ok = r#"let map = Map.singleton "tea" "green"
let key = "tea"
let value = Map.at_ref (ref key) (ref map)
let moved_key = key
value.length + moved_key.length"#;
    let borrow_mod =
        analyze(borrow_ok).unwrap_or_else(|error| panic!("{}: {}", error.code, error.message));
    for wasm in [false, true] {
        llvm::emit_target(&borrow_mod, llvm::Entry::Library, wasm).unwrap();
    }
    // Live reference from `Map.at_ref` blocks moving the map (`E1014`).
    assert_eq!(
        analyze(
            "let map = Map.singleton \"tea\" \"green\"\nlet key = \"tea\"\nlet value = Map.at_ref (ref key) (ref map)\nlet _next = Map.remove \"tea\" map\nvalue.length"
        )
        .unwrap_err()
        .code,
        "E1014"
    );

    let source = r#"record LabeledKey { id: i64, label: string }
instance Eq<LabeledKey> {
    fn eq a b = a.id == b.id
    fn ne a b = a.id != b.id
}
instance Ord<LabeledKey> {
    fn lt a b = a.id < b.id
    fn le a b = a.id <= b.id
    fn gt a b = a.id > b.id
    fn ge a b = a.id >= b.id
}

test "C28 Map.*_ref and Set.contains_ref allocate zero bytes for long string keys" =
    let mut map: Map<string, i64> = Map.empty()
    let mut set: Set<string> = Set.empty()
    for i in 0i64 ..< 1100 do
        let k = $"non_sso_key_prefix_0123456789_{10000 + i}"
        map = Map.insert k i map
        set = Set.insert ($"non_sso_key_prefix_0123456789_{10000 + i}") set
    let hit = "non_sso_key_prefix_0123456789_10555"
    let miss = "non_sso_key_prefix_0123456789_99999"
    let snap = Alloc.snapshot ()
    let h1 = Map.has_ref (ref hit) (ref map)
    let h2 = Map.has_ref (ref miss) (ref map)
    let g1 = Map.get_ref (ref hit) (ref map)
    let g2 = Map.get_ref (ref miss) (ref map)
    let a1 = deref (Map.at_ref (ref hit) (ref map))
    let t1 = match Map.try_at_ref (ref hit) (ref map) with | Maybe.Some r -> deref r | Maybe.None -> -1
    let t2 = match Map.try_at_ref (ref miss) (ref map) with | Maybe.Some r -> deref r | Maybe.None -> -1
    let s1 = Set.contains_ref (ref hit) (ref set)
    let s2 = Set.contains_ref (ref miss) (ref set)
    let used = Alloc.since snap
    Test.is_true (
        h1 && !h2 && Maybe.or (-1) g1 == 555 && Maybe.is_none g2 &&
        a1 == 555 && t1 == 555 && t2 == -1 && s1 && !s2 &&
        used.allocs == 0 && used.reallocs == 0 && used.frees == 0
    )

test "C28 Map.of_array and Set.of_array match insert fold across single and multi-chunk sizes" =
    let empty_m: Map<i64, i64> = Map.of_array []
    let empty_s: Set<i64> = Set.of_array []
    let mut ok = Map.is_empty (ref empty_m) && Set.is_empty (ref empty_s)

    // Duplicate keys: first key representative preserved, last value wins.
    let dup_m = Map.of_array [
        (LabeledKey { id: 2, label: "first_2" }, "v1"),
        (LabeledKey { id: 1, label: "first_1" }, "a1"),
        (LabeledKey { id: 2, label: "second_2" }, "v2"),
        (LabeledKey { id: 2, label: "third_2" }, "v3"),
    ]
    let fold_m = Map.empty()
        |> Map.insert (LabeledKey { id: 2, label: "first_2" }) "v1"
        |> Map.insert (LabeledKey { id: 1, label: "first_1" }) "a1"
        |> Map.insert (LabeledKey { id: 2, label: "second_2" }) "v2"
        |> Map.insert (LabeledKey { id: 2, label: "third_2" }) "v3"
    let s_dup = Map.fold (\acc k v -> $"{acc}{k.label}={v};") "" (ref dup_m)
    let s_fold = Map.fold (\acc k v -> $"{acc}{k.label}={v};") "" (ref fold_m)
    ok = ok && s_dup == s_fold && s_dup == "first_1=a1;first_2=v3;" && Map.invariants_hold (ref dup_m)

    // Signed zero keeps first key representative (-0.0).
    let fm = Map.of_array [(-0.0, 1), (0.0, 2)]
    let fk = Map.keys (ref fm)
    let fs = Set.of_array [-0.0, 0.0]
    let fsk = Set.to_array (ref fs)
    ok = ok && fk.length == 1 && (1.0 / fk[0]) < 0.0 && Maybe.get (Map.get 0.0 (ref fm)) == 2
        && fsk.length == 1 && (1.0 / fsk[0]) < 0.0

    // Multi-chunk (> 1,024 unique keys) with duplicates and scrambled order.
    let raw_pairs = new [(i64 * i64)](1500, \i -> ((i * 353) % 1200, i))
    let bulk_m = Map.of_array raw_pairs
    let mut seq_m: Map<i64, i64> = Map.empty()
    for i in 0i64 ..< 1500 do
        seq_m = Map.insert ((i * 353) % 1200) i seq_m
    let raw_keys = new [i64](1500, \i -> (i * 353) % 1200)
    let bulk_s = Set.of_array raw_keys
    let mut seq_s: Set<i64> = Set.empty()
    for i in 0i64 ..< 1500 do
        seq_s = Set.insert ((i * 353) % 1200) seq_s
    ok = ok && Map.invariants_hold (ref bulk_m) && Map.chunk_count (ref bulk_m) >= 3
        && Map.to_array (ref bulk_m) == Map.to_array (ref seq_m)
        && Set.invariants_hold (ref bulk_s) && Set.chunk_count (ref bulk_s) >= 3
        && Set.to_array (ref bulk_s) == Set.to_array (ref seq_s)
    Test.is_true ok

test "C28 Map.map Map.filter and Map.union preserve invariants on non-Copy entries" =
    // Map.map transforms non-Copy values in ascending key order without cloning keys.
    let mut base: Map<string, i64> = Map.empty()
    for i in 0i64 ..< 1100 do
        base = Map.insert ($"k{10000 + i}") i base
    let mapped = Map.map (\k v -> $"{k}:{v * 2}") base
    let mut map_ok = Map.len (ref mapped) == 1100 && Map.invariants_hold (ref mapped)
    let probe_k = "k10500"
    map_ok = map_ok && deref (Map.at_ref (ref probe_k) (ref mapped)) == "k10500:1000"

    // Map.filter reduces multi-chunk map cleanly down to single-layer or fewer chunks, and handles keep-none.
    let filtered = Map.filter (\_k v -> v.length > 0 && String.has_sfx ":200" v) mapped
    let filt_ok = Map.len (ref filtered) == 1 && Map.invariants_hold (ref filtered)
    let empty_f = Map.filter (\_k _v -> false) filtered
    let empty_f_ok = Map.is_empty (ref empty_f) && Map.invariants_hold (ref empty_f)

    // Map.union: left-biased duplicate handling, skewed sizes, and multi-chunk overlap.
    let left_small = Map.of_array [(LabeledKey { id: 1, label: "L1" }, "left_val"), (LabeledKey { id: 3, label: "L3" }, "only_left")]
    let right_small = Map.of_array [(LabeledKey { id: 1, label: "R1" }, "right_val"), (LabeledKey { id: 2, label: "R2" }, "only_right")]
    let u_small = Map.union left_small right_small
    let u_str = Map.fold (\acc k v -> $"{acc}{k.label}={v};") "" (ref u_small)
    let u_small_ok = u_str == "L1=left_val;R2=only_right;L3=only_left;" && Map.invariants_hold (ref u_small)

    let mut m_left: Map<i64, i64> = Map.empty()
    let mut m_right: Map<i64, i64> = Map.empty()
    for i in 0i64 ..< 1200 do m_left = Map.insert i (i * 10) m_left
    for i in 600i64 ..< 1800 do m_right = Map.insert i (i * 100) m_right
    let u_big = Map.union m_left m_right
    let u_big_ok = Map.len (ref u_big) == 1800 && Map.invariants_hold (ref u_big)
        && Maybe.or (-1) (Map.get 0 (ref u_big)) == 0
        && Maybe.or (-1) (Map.get 600 (ref u_big)) == 6000
        && Maybe.or (-1) (Map.get 1799 (ref u_big)) == 179900

    // Skewed Map.union (both directions preserve left bias).
    let mut big_a: Map<i64, i64> = Map.empty()
    for i in 0i64 ..< 300 do big_a = Map.insert i 1 big_a
    let tiny_b = Map.of_array [(5, 999), (500, 2)]
    let u_lr = Map.union big_a tiny_b
    let tiny_a = Map.of_array [(5, 888), (-1, 3)]
    let mut big_b: Map<i64, i64> = Map.empty()
    for i in 0i64 ..< 300 do big_b = Map.insert i 2 big_b
    let u_rl = Map.union tiny_a big_b
    let skew_ok = Map.len (ref u_lr) == 301 && Maybe.or (-1) (Map.get 5 (ref u_lr)) == 1 && Map.invariants_hold (ref u_lr)
        && Map.len (ref u_rl) == 301 && Maybe.or (-1) (Map.get 5 (ref u_rl)) == 888 && Map.invariants_hold (ref u_rl)
    Test.is_true (map_ok && filt_ok && empty_f_ok && u_small_ok && u_big_ok && skew_ok)

test "C28 Map.try_fold and Set.try_fold short-circuit across single and multi-chunk layouts" =
    let mut map: Map<i64, i64> = Map.empty()
    let mut set: Set<i64> = Set.empty()
    for i in 0i64 ..< 1100 do
        map = Map.insert i i map
        set = Set.insert i set
    // Stop inside head chunk (at key 10).
    let mut m_head_visits = 0
    let m_head_res = Map.try_fold (\acc k v -> {
        m_head_visits = m_head_visits + 1
        if deref k == 10 then Result.Error 10 else Result.Ok (acc + deref v)
    }) 0 (ref map)
    // Stop inside rest chunk (at key 700, after 512-entry head chunk).
    let mut m_rest_visits = 0
    let m_rest_res = Map.try_fold (\acc k v -> {
        m_rest_visits = m_rest_visits + 1
        if deref k == 700 then Result.Error 700 else Result.Ok (acc + deref v)
    }) 0 (ref map)
    let m_all_res: Result<i64, i64> = Map.try_fold (\acc _k v -> Result.Ok (acc + deref v)) 0 (ref map)
    let m_all = Result.or (-1) m_all_res

    let mut s_head_visits = 0
    let s_head_res = Set.try_fold (\acc k -> {
        s_head_visits = s_head_visits + 1
        if deref k == 10 then Result.Error 10 else Result.Ok (acc + deref k)
    }) 0 (ref set)
    let mut s_rest_visits = 0
    let s_rest_res = Set.try_fold (\acc k -> {
        s_rest_visits = s_rest_visits + 1
        if deref k == 700 then Result.Error 700 else Result.Ok (acc + deref k)
    }) 0 (ref set)
    let s_all_res: Result<i64, i64> = Set.try_fold (\acc k -> Result.Ok (acc + deref k)) 0 (ref set)
    let s_all = Result.or (-1) s_all_res

    let expected_sum = 1099 * 1100 / 2
    let mh_ok = match m_head_res with | Result.Error e -> e == 10 && m_head_visits == 11 | Result.Ok _ -> false
    let mr_ok = match m_rest_res with | Result.Error e -> e == 700 && m_rest_visits == 701 | Result.Ok _ -> false
    let sh_ok = match s_head_res with | Result.Error e -> e == 10 && s_head_visits == 11 | Result.Ok _ -> false
    let sr_ok = match s_rest_res with | Result.Error e -> e == 700 && s_rest_visits == 701 | Result.Ok _ -> false
    Test.is_true (mh_ok && mr_ok && sh_ok && sr_ok && m_all == expected_sum && s_all == expected_sum)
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

    // NaN traps on *_ref, of_array, and Map.union.
    let nan_source = r#"test "Map.has_ref NaN traps" =
    let nan = 0.0 / 0.0
    let m: Map<f64, i64> = Map.empty()
    let _ = Map.has_ref (ref nan) (ref m)

test "Set.contains_ref NaN traps" =
    let nan = 0.0 / 0.0
    let s: Set<f64> = Set.empty()
    let _ = Set.contains_ref (ref nan) (ref s)

test "Map.of_array NaN traps" =
    let nan = 0.0 / 0.0
    let _ = Map.of_array [(1.0, 1), (nan, 2)]

test "Set.of_array NaN traps" =
    let nan = 0.0 / 0.0
    let _ = Set.of_array [1.0, nan]

test "Map.union singleton NaN with empty traps" =
    let nan = 0.0 / 0.0
    let _ = Map.union (Map.singleton nan 1) (Map.empty())
"#;
    let nan_module =
        analyze(nan_source).unwrap_or_else(|error| panic!("{}: {}", error.code, error.message));
    for target in [Target::Native, Target::Wasm32] {
        for optimization in [0, 3] {
            let report = run_tests(
                &nan_module,
                &TestOptions {
                    target,
                    optimization,
                    ..Default::default()
                },
            )
            .unwrap_or_else(|error| panic!("{}: {}", error.code, error.message));
            assert_eq!(report.results.len(), 5);
            for result in &report.results {
                assert!(
                    result.failure.is_some(),
                    "{target:?} -O{optimization} {} should have trapped on NaN",
                    result.case.name
                );
            }
        }
    }
}

#[test]
fn c29_map_and_set_exists_forall_count_short_circuit_and_zero_alloc() {
    let source = r#"
test "Map.exists, forall, and count work on empty, single-layer, and multi-chunk maps with zero allocs" =
    let empty_map: Map<i64, string> = Map.empty()
    let mut big_map: Map<i64, i64> = Map.empty()
    for k in 1il ..= 1200il do big_map = Map.insert k (k * 2il) big_map
    Test.is_true (Map.chunk_count big_map > 1il)

    let visits_exists = Atomic.create 0il
    let visits_forall = Atomic.create 0il
    let visits_exists_ref = ref visits_exists
    let visits_forall_ref = ref visits_forall

    let s0 = Alloc.snapshot ()
    let e_empty = Map.exists (\_k _v -> true) empty_map
    let a_empty = Map.forall (\_k _v -> false) empty_map
    let c_empty = Map.count (\_k _v -> true) empty_map
    let has_hit = Map.exists (\k v ->
        ignore (Atomic.fetch_add visits_exists_ref 1il)
        deref k == 5il && deref v == 10il) big_map
    let has_miss = Map.exists (\k _v -> deref k > 2000il) big_map
    let all_ok = Map.forall (\k v -> deref v == deref k * 2il) big_map
    let all_fail = Map.forall (\k _v ->
        ignore (Atomic.fetch_add visits_forall_ref 1il)
        deref k < 7il) big_map
    let even_keys = Map.count (\k _v -> deref k % 2il == 0il) big_map
    let u0 = Alloc.since s0

    Test.equal (ref 0il) (ref u0.allocs)
    Test.is_true (!e_empty)
    Test.is_true a_empty
    Test.equal (ref 0il) (ref c_empty)
    Test.is_true has_hit
    Test.is_true (!has_miss)
    Test.equal (ref 5il) (ref (Atomic.load visits_exists))
    Test.is_true all_ok
    Test.is_true (!all_fail)
    Test.equal (ref 7il) (ref (Atomic.load visits_forall))
    Test.equal (ref 600il) (ref even_keys)

test "Set.exists, forall, and count work on empty, single-layer, and multi-chunk sets with zero allocs" =
    let empty_set: Set<string> = Set.empty()
    let mut big_set: Set<i64> = Set.empty()
    for k in 1il ..= 1200il do big_set = Set.insert k big_set
    Test.is_true (Set.chunk_count big_set > 1il)

    let visits_exists = Atomic.create 0il
    let visits_forall = Atomic.create 0il
    let visits_exists_ref = ref visits_exists
    let visits_forall_ref = ref visits_forall

    let s0 = Alloc.snapshot ()
    let e_empty = Set.exists (\_k -> true) empty_set
    let a_empty = Set.forall (\_k -> false) empty_set
    let c_empty = Set.count (\_k -> true) empty_set
    let has_hit = Set.exists (\k ->
        ignore (Atomic.fetch_add visits_exists_ref 1il)
        deref k == 600il) big_set
    let has_miss = Set.exists (\k -> deref k > 2000il) big_set
    let all_ok = Set.forall (\k -> deref k >= 1il && deref k <= 1200il) big_set
    let all_fail = Set.forall (\k ->
        ignore (Atomic.fetch_add visits_forall_ref 1il)
        deref k < 4il) big_set
    let mult3 = Set.count (\k -> deref k % 3il == 0il) big_set
    let u0 = Alloc.since s0

    Test.equal (ref 0il) (ref u0.allocs)
    Test.is_true (!e_empty)
    Test.is_true a_empty
    Test.equal (ref 0il) (ref c_empty)
    Test.is_true has_hit
    Test.is_true (!has_miss)
    Test.equal (ref 600il) (ref (Atomic.load visits_exists))
    Test.is_true all_ok
    Test.is_true (!all_fail)
    Test.equal (ref 4il) (ref (Atomic.load visits_forall))
    Test.equal (ref 400il) (ref mult3)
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
