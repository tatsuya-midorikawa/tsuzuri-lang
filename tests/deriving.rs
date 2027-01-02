use tsuzuri::{analyze, llvm, parser};

fn accepts(source: &str) -> tsuzuri::check::CheckedModule {
    let module = analyze(source).unwrap_or_else(|error| panic!("{source}\n{error:?}"));
    for wasm in [false, true] {
        let ir = llvm::emit_target(&module, llvm::Entry::Library, wasm).unwrap();
        assert_eq!(
            ir,
            llvm::emit_target(&module, llvm::Entry::Library, wasm).unwrap()
        );
    }
    module
}

#[test]
fn deriving_clauses_are_bounded_and_preserve_declaration_order() {
    let source = "record Point { x: i64, y: i64 } deriving (Eq, Ord, Display, Hash, Default,)\nunion Shape = Circle of f64 | Empty\n    deriving (Display, Eq)";
    let program = parser::parse(source).unwrap();
    assert_eq!(program.records[0].derives.len(), 5);
    assert_eq!(program.unions[0].derives[0].0.name(), "Display");
    for (source, code) in [
        ("record R { value: i64 } deriving (Eq, Eq)", "E1001"),
        ("record R { value: i64 } deriving (Copy)", "E1025"),
        ("record R { value: i64 } deriving ()", "E0002"),
        ("let deriving = 1", "E0002"),
    ] {
        assert_eq!(parser::parse(source).unwrap_err().code, code);
    }
    accepts("record Plain { value: i64 }");
}

#[test]
fn defaults_have_zero_argument_signatures() {
    for ty in [
        "i64",
        "f32",
        "f64",
        "d64",
        "bool",
        "unit",
        "string",
        "utf8string",
        "char",
        "utf8char",
        "[i64]",
        "[|Owned.Function<unit, i64>|]",
        "i64 * string",
    ] {
        accepts(&format!("def make :: {ty}\nfn make = Default.default()"));
    }
    accepts("let create: fn() -> [i64] = Default.default\nlet values = create()\nvalues.length");
    for ty in ["ref i64", "Owned.Function<unit, i64>", "i64 -> i64"] {
        let error = analyze(&format!("let value: {ty} = Default.default()\n()")).unwrap_err();
        assert_eq!(error.code, "E1005", "{ty}: {error:?}");
    }
}

#[test]
fn comparisons_and_defaults_use_normal_instance_synthesis() {
    for source in [
        "record Point { x: i64, y: i64 } deriving (Eq, Ord, Default)\nlet left = Point { x: 1, y: 2 }\nlet right = Default.default()\nleft > right",
        "record Box<'a> { value: 'a } deriving (Eq)\nBox { value: \"abc\" } == Box { value: \"abc\" }",
        "union Shape = Circle of f64 | Rect of f64 * f64 | Empty deriving (Eq, Ord, Default)\nCircle 1.0 < Rect (0.0, 0.0)",
        "union Maybe<'a> = Nothing | Just of 'a deriving (Eq, Default)\nlet value: Maybe<i64 -> i64> = Default.default()\n()",
        "union Tree = Leaf | Node of Tree * i64 * Tree deriving (Eq, Ord, Default)\nlet left = Node (Leaf, 1, Leaf)\nleft != Leaf",
    ] {
        accepts(source);
    }
    for (source, code) in [
        ("record R { callback: i64 -> i64 } deriving (Eq)", "E1025"),
        (
            "record R { work: Owned.Function<unit, i64> } deriving (Default)",
            "E1025",
        ),
        ("record R { value: i64 } deriving (Ord)", "E1025"),
        (
            "record R { value: i64 } deriving (Eq)\ninstance Eq<R> { fn eq _left _right = true; fn ne _left _right = false }",
            "E1016",
        ),
        (
            "union Tree = Node of Tree | Leaf deriving (Default)",
            "E1025",
        ),
    ] {
        let error = analyze(source).unwrap_err();
        assert_eq!(error.code, code, "{source}\n{error:?}");
    }
}

#[test]
fn primitive_hashes_use_canonical_bits_without_allocating() {
    for ty in [
        "i8",
        "i16",
        "i32",
        "i64",
        "i128",
        "i128u",
        "f16",
        "f32",
        "f64",
        "f128",
        "d32",
        "d64",
        "d128",
        "bool",
        "unit",
        "char",
        "utf8char",
        "string",
        "utf8string",
    ] {
        let module = accepts(&format!(
            "def hash :: ref {ty} -> i64u\nfn hash value = Hash.hash value"
        ));
        let ir = llvm::emit(&module, llvm::Entry::Library).unwrap();
        assert!(ir.contains("1099511628211"), "{ty}");
        for function in ir.split("\ndefine ").filter(|function| {
            function
                .lines()
                .next()
                .is_some_and(|header| header.contains("hash"))
        }) {
            assert!(
                !function.split("\n}").next().unwrap().contains("@tz.alloc("),
                "{ty}"
            );
        }
    }
}

#[test]
fn structural_hashes_use_component_instances() {
    for source in [
        "record Point { x: i64, y: i64 } deriving (Hash)\nlet point = Point { x: 1, y: 2 }\nHash.hash (ref point)",
        "record Box<'a> { value: 'a } deriving (Hash)\nlet box = Box { value: [\"abc\"] }\nHash.hash (ref box)",
        "union Tree = Leaf | Node of Tree * i64 * Tree deriving (Hash)\nlet tree = Node (Leaf, 42, Leaf)\nHash.hash (ref tree)",
        "let values = [|(1, \"a\"), (2, \"b\")|]\nHash.hash (ref values)",
    ] {
        accepts(source);
    }
    assert_eq!(
        analyze("record R { callback: i64 -> i64 } deriving (Hash)")
            .unwrap_err()
            .code,
        "E1025"
    );
}

#[test]
fn structural_display_quotes_generic_text_and_characters() {
    for source in [
        "record Point { x: i64, text: string } deriving (Display)\nlet value = Point { x: 42, text: \"a\\n\" }\nDisplay.display (ref value)",
        "record Box<'a> { value: 'a } deriving (Display)\nlet value = Box { value: '\\uD800' }\nDisplay.display (ref value)",
        "union Value<'a> = Empty | Item of 'a deriving (Display)\nlet value = Item u8'\\u{1F600}'\nDisplay.display (ref value)",
        "record Box<'a> { value: 'a } deriving (Display)\nlet value = Box { value: u8\"text\" }\nDisplay.display (ref value)",
        "union Shape = Rect of i64 * string | Empty deriving (Display)\nlet value = Rect (1, \"abc\")\nDisplay.display (ref value)",
        "record Box<'a> { value: 'a } deriving (Display)\nlet value = Box { value: [|(1, \"abc\")|] }\nDisplay.display (ref value)",
        "union Tree = Leaf | Node of Tree * i64 * Tree deriving (Display)\nlet value = Node (Leaf, 42, Leaf)\nDisplay.display (ref value)",
    ] {
        accepts(source);
    }
    assert_eq!(
        analyze("record R { callback: i64 -> i64 } deriving (Display)")
            .unwrap_err()
            .code,
        "E1025"
    );
}

#[test]
fn derives_in_nested_and_namespaced_modules() {
    for (path, header) in [
        ("Geometry/Choice.tz", ""),
        ("Choice.tz", "namespace Other::Deep\n\n"),
    ] {
        let source = format!(
            "{header}union Choice = Empty | Full of i64 deriving (Eq, Ord, Hash, Display, Default)\n\
             record Box {{ value: i64 }} deriving (Eq, Ord, Hash, Display, Default)\n"
        );
        let module = tsuzuri::analyze_modules(&[(path, source.as_str())])
            .unwrap_or_else(|error| panic!("{path}: {error:?}"));
        llvm::emit(&module, llvm::Entry::Library).unwrap();
    }
}

#[test]
fn derives_preserve_scopes_limits_and_standard_independence() {
    let module = tsuzuri::analyze_modules(&[
        ("Main.tz", "record Value { number: i64 } deriving (Eq, Ord, Display, Hash, Default)\nlet value = Value { number: 42 }\nvalue == value"),
        ("Eq.tz", "def eq :: i64 -> i64 -> bool\nfn eq _left _right = false"),
        ("Display.tz", "def display :: i64 -> string\nfn display _value = \"wrong\""),
    ]).unwrap();
    llvm::emit(&module, llvm::Entry::Library).unwrap();
    let module = tsuzuri::analyze_modules_with_std(&[("Main.tz", "record Value { text: string } deriving (Display)\nlet value = Value { text: \"a\\n\" }\nDisplay.display (ref value)")], &[]).unwrap();
    assert!(
        llvm::emit(&module, llvm::Entry::Library)
            .unwrap()
            .contains("@tz.display.quote")
    );
    let fields = (0..130)
        .map(|index| format!("field{index}: i64"))
        .collect::<Vec<_>>()
        .join(", ");
    assert_eq!(
        analyze(&format!("record Large {{ {fields} }} deriving (Ord, Eq)"))
            .unwrap_err()
            .code,
        "E1017"
    );
    for class in ["Eq", "Ord", "Hash", "Display", "Default"] {
        let source = format!("record R {{ value: i64 }} deriving ({class})");
        let formatted = tsuzuri::formatter::format_source(
            "Main.tz",
            &source,
            tsuzuri::syntax::SourceKind::Code,
        )
        .unwrap();
        assert_eq!(
            tsuzuri::formatter::ast_fingerprint(parser::parse(&source).unwrap()),
            tsuzuri::formatter::ast_fingerprint(parser::parse(&formatted.formatted).unwrap())
        );
    }
    for class in ["Eq", "Ord", "Hash", "Display", "Default"] {
        let source = format!("union Tree = Node of Tree | Leaf deriving ({class})");
        let result = analyze(&source);
        if class == "Ord" || class == "Default" {
            assert_eq!(result.unwrap_err().code, "E1025");
        } else {
            result.unwrap();
        }
    }
}

/// B13: a field or payload of `Maybe` or `Result` uses their standard instances, so `deriving`
/// accepts it with every class they have.
#[test]
fn derives_through_standard_maybe_and_result_instances() {
    for source in [
        "record Entry { key: Maybe<i64>, value: Result<string, i64> } deriving (Eq, Ord, Display, Hash)\nlet entry = Entry { key: Some 1, value: Ok \"x\" }\n(entry == entry, entry < entry, Display.display (ref entry), Hash.hash (ref entry))",
        "record Settings { name: Maybe<string> } deriving (Eq, Default)\nlet settings: Settings = Default.default()\nsettings == Settings { name: None }",
        "union Slot = Vacant | Filled of Maybe<f64> deriving (Eq, Ord, Display, Hash, Default)\nlet slot = Filled (Some 1.0)\n(slot > Vacant, Display.display (ref slot), Hash.hash (ref slot))",
        "union Step<'a> = Done of Result<'a, string> | Next of 'a deriving (Eq, Ord, Display, Hash)\nlet step = Done (Ok 1)\nstep < Next 0",
    ] {
        accepts(source);
    }
    for (source, code) in [
        (
            "record Entry { key: Maybe<i64 -> i64> } deriving (Eq)",
            "E1025",
        ),
        (
            "record Entry { value: Result<i64, string> } deriving (Default)",
            "E1025",
        ),
    ] {
        let error = analyze(source).unwrap_err();
        assert_eq!(error.code, code, "{source}\n{error:?}");
    }
}

fn run_deriving_tests(
    source: &str,
    expected_cases: usize,
    targets: &[(tsuzuri::driver::Target, u8)],
) {
    use tsuzuri::driver::{TestOptions, run_tests};
    let module = analyze(source)
        .unwrap_or_else(|error| panic!("{}: {}\n{source}", error.code, error.message));
    for &(target, optimization) in targets {
        let outcome = run_tests(
            &module,
            &TestOptions {
                target,
                optimization,
                allocator: llvm::Allocator::Counting,
                ..Default::default()
            },
        )
        .unwrap_or_else(|error| panic!("{target:?} -O{optimization}: {}", error.message));
        assert_eq!(
            outcome.results.len(),
            expected_cases,
            "{target:?} -O{optimization}: case count mismatch"
        );
        for result in &outcome.results {
            assert!(
                result.failure.is_none(),
                "{target:?} -O{optimization} {} failed: {:?}\n{}",
                result.case.name,
                result.failure,
                result.output
            );
        }
    }
}

#[test]
fn pr96_linear_derived_and_structural_ord_on_pure_types() {
    use tsuzuri::driver::Target;
    let source = r#"
record Item { v: i64 }

instance Eq<Item> {
    fn eq a b = {
        let probe = [a.v];
        probe.length == 1 && a.v == b.v
    }
    fn ne a b = {
        let probe = [a.v];
        probe.length == 1 && a.v != b.v
    }
}

instance Ord<Item> {
    fn lt a b = {
        let probe = [a.v];
        probe.length == 1 && a.v < b.v
    }
    fn le a b = {
        let probe = [a.v];
        probe.length == 1 && a.v <= b.v
    }
    fn gt a b = {
        let probe = [a.v];
        probe.length == 1 && a.v > b.v
    }
    fn ge a b = {
        let probe = [a.v];
        probe.length == 1 && a.v >= b.v
    }
}

union Chain = End | Link of Item * Chain deriving (Eq, Ord)
record Node { key: Item, next: Maybe<Node> } deriving (Eq, Ord)
union Tree = Leaf of Item | Fork of Item * Tree * Tree deriving (Eq, Ord)
union Bucket = Empty | Pack of [Item] * Bucket deriving (Eq, Ord)

def make_chain :: i64 -> i64 -> Chain
fn make_chain n tail_v = {
    let mut acc = Link (Item { v: tail_v }, End);
    let mut i = 1i64;
    while i < n do {
        acc = Link (Item { v: 1i64 }, acc);
        i = i + 1i64
    };
    acc
}

def make_node :: i64 -> i64 -> Node
fn make_node n tail_v = {
    let mut acc = Node { key: Item { v: tail_v }, next: None };
    let mut i = 1i64;
    while i < n do {
        acc = Node { key: Item { v: 1i64 }, next: Some acc };
        i = i + 1i64
    };
    acc
}

def make_left_tree :: i64 -> i64 -> Tree
fn make_left_tree n leaf_v = {
    let mut acc = Leaf (Item { v: leaf_v });
    let mut i = 0i64;
    while i < n do {
        acc = Fork (Item { v: 1i64 }, acc, Leaf (Item { v: 2i64 }));
        i = i + 1i64
    };
    acc
}

def make_bucket :: i64 -> i64 -> Bucket
fn make_bucket n tail_v = {
    let mut acc = Pack ([Item { v: 1i64 }, Item { v: tail_v }], Empty);
    let mut i = 1i64;
    while i < n do {
        acc = Pack ([Item { v: 1i64 }, Item { v: 1i64 }], acc);
        i = i + 1i64
    };
    acc
}

test "derived union chain ord is linear" =
    let n = 80i64
    let a = make_chain n 1i64
    let b = make_chain n 2i64
    let limit = 2i64 * n + 2i64

    let m1 = Alloc.snapshot ()
    let r1 = a < b
    let s1 = Alloc.since m1
    Test.equal (ref r1) (ref true)
    Test.equal (ref (s1.allocs <= limit)) (ref true)

    let m2 = Alloc.snapshot ()
    let r2 = a <= b
    let s2 = Alloc.since m2
    Test.equal (ref r2) (ref true)
    Test.equal (ref (s2.allocs <= limit)) (ref true)

    let m3 = Alloc.snapshot ()
    let r3 = b > a
    let s3 = Alloc.since m3
    Test.equal (ref r3) (ref true)
    Test.equal (ref (s3.allocs <= limit)) (ref true)

    let m4 = Alloc.snapshot ()
    let r4 = b >= a
    let s4 = Alloc.since m4
    Test.equal (ref r4) (ref true)
    Test.equal (ref (s4.allocs <= limit)) (ref true)

    let m5 = Alloc.snapshot ()
    let r5 = a >= b
    let s5 = Alloc.since m5
    Test.equal (ref r5) (ref false)
    Test.equal (ref (s5.allocs <= limit)) (ref true)

test "derived record with Maybe ord is linear" =
    let n = 80i64
    let a = make_node n 1i64
    let b = make_node n 2i64
    let limit = 2i64 * n + 2i64

    let m1 = Alloc.snapshot ()
    Test.equal (ref (a < b)) (ref true)
    Test.equal (ref ((Alloc.since m1).allocs <= limit)) (ref true)

    let m2 = Alloc.snapshot ()
    Test.equal (ref (a <= b)) (ref true)
    Test.equal (ref ((Alloc.since m2).allocs <= limit)) (ref true)

    let m3 = Alloc.snapshot ()
    Test.equal (ref (b > a)) (ref true)
    Test.equal (ref ((Alloc.since m3).allocs <= limit)) (ref true)

    let m4 = Alloc.snapshot ()
    Test.equal (ref (b >= a)) (ref true)
    Test.equal (ref ((Alloc.since m4).allocs <= limit)) (ref true)

test "left-deep binary tree ord is linear" =
    let n = 80i64
    let a = make_left_tree n 1i64
    let b = make_left_tree n 2i64
    let limit = 2i64 * (2i64 * n + 1i64) + 2i64

    let m1 = Alloc.snapshot ()
    Test.equal (ref (a < b)) (ref true)
    Test.equal (ref ((Alloc.since m1).allocs <= limit)) (ref true)

    let m2 = Alloc.snapshot ()
    Test.equal (ref (a <= b)) (ref true)
    Test.equal (ref ((Alloc.since m2).allocs <= limit)) (ref true)

    let m3 = Alloc.snapshot ()
    Test.equal (ref (b > a)) (ref true)
    Test.equal (ref ((Alloc.since m3).allocs <= limit)) (ref true)

    let m4 = Alloc.snapshot ()
    Test.equal (ref (b >= a)) (ref true)
    Test.equal (ref ((Alloc.since m4).allocs <= limit)) (ref true)

test "array payload union and structural tuple array list ord are linear" =
    let n = 60i64
    let ba = make_bucket n 1i64
    let bb = make_bucket n 2i64
    let bucket_limit = 4i64 * n + 4i64
    let mb = Alloc.snapshot ()
    Test.equal (ref (ba < bb)) (ref true)
    Test.equal (ref ((Alloc.since mb).allocs <= bucket_limit)) (ref true)

    let c1 = make_chain n 1i64
    let c2 = make_chain n 1i64
    let c3 = make_chain n 2i64
    let struct_limit = 4i64 * n + 4i64

    let tup_a = (c1, make_chain n 1i64)
    let tup_b = (c2, c3)
    let mt = Alloc.snapshot ()
    Test.equal (ref (tup_a < tup_b)) (ref true)
    Test.equal (ref ((Alloc.since mt).allocs <= struct_limit)) (ref true)

    let arr_a = [make_chain n 1i64, make_chain n 1i64]
    let arr_b = [make_chain n 1i64, make_chain n 2i64]
    let ma = Alloc.snapshot ()
    Test.equal (ref (arr_a < arr_b)) (ref true)
    Test.equal (ref ((Alloc.since ma).allocs <= struct_limit)) (ref true)

    let lst_a = [|make_chain n 1i64, make_chain n 1i64|]
    let lst_b = [|make_chain n 1i64, make_chain n 2i64|]
    let ml = Alloc.snapshot ()
    Test.equal (ref (lst_a < lst_b)) (ref true)
    Test.equal (ref ((Alloc.since ml).allocs <= struct_limit)) (ref true)
"#;
    run_deriving_tests(
        source,
        4,
        &[
            (Target::Native, 0),
            (Target::Native, 3),
            (Target::Wasm32, 0),
            (Target::Wasm32, 3),
        ],
    );
}

#[test]
fn pr96_impure_ord_preserves_exact_side_effects_and_call_order() {
    use tsuzuri::driver::Target;
    let source = r#"
record Tracked { v: i64, flip_to_true_at: i64, log: Arc<Mutex<Vec<i64>>> }

instance Eq<Tracked> {
    fn eq a b = {
        let mut res = false;
        Mutex.with_lock (Arc.get (ref a.log)) (\v -> {
            Vec.push_mut (10i64 + a.v) v;
            let mut eq_count = 0i64;
            let mut i = 0i64;
            let n = Vec.len (ref (deref v));
            while i < n do {
                if v[i] < 20i64 then eq_count = eq_count + 1i64 else ();
                i = i + 1i64
            };
            res = if a.flip_to_true_at > 0i64 && eq_count == a.flip_to_true_at then true else a.v == b.v
        });
        res
    }
    fn ne a b = !(Eq.eq a b)
}

instance Ord<Tracked> {
    fn lt a b = {
        Mutex.with_lock (Arc.get (ref a.log)) (\v -> Vec.push_mut (20i64 + a.v) v);
        a.v < b.v
    }
    fn le a b = {
        Mutex.with_lock (Arc.get (ref a.log)) (\v -> Vec.push_mut (30i64 + a.v) v);
        a.v <= b.v
    }
    fn gt a b = {
        Mutex.with_lock (Arc.get (ref a.log)) (\v -> Vec.push_mut (40i64 + a.v) v);
        a.v > b.v
    }
    fn ge a b = {
        Mutex.with_lock (Arc.get (ref a.log)) (\v -> Vec.push_mut (50i64 + a.v) v);
        a.v >= b.v
    }
}

union Chain = End | Link of Tracked * Chain deriving (Eq, Ord)

def tracked :: i64 -> i64 -> ref Arc<Mutex<Vec<i64>>> -> Tracked
fn tracked v flip log = Tracked { v: v, flip_to_true_at: flip, log: Arc.share log }

def read_log :: ref Arc<Mutex<Vec<i64>>> -> string
fn read_log log = {
    let mut out = "";
    Mutex.with_lock (Arc.get log) (\v -> {
        let arr = Vec.to_array (Vec.clone (ref (deref v)));
        out = Display.display (ref arr)
    });
    out
}

test "impure derived Ord keeps legacy Eq/Ord call count and order" =
    // Normal run on 2-element Chain:
    // Link1 checks Eq(1,1) [1st: 11] -> true, checks tail Eq(Link2, Link2) -> Eq(2,3) [2nd: 12] -> false,
    // then recurses into tail lt: Link2 checks Eq(2,3) [3rd: 12] -> false, then calls Ord.lt(2,3) [1st: 22] -> true.
    let log1 = Arc.new (Mutex.create (Vec.empty()))
    let a1 = Link (tracked 1i64 0i64 (ref log1), Link (tracked 2i64 0i64 (ref log1), End))
    let b1 = Link (tracked 1i64 0i64 (ref log1), Link (tracked 3i64 0i64 (ref log1), End))
    Test.equal (ref (a1 < b1)) (ref true)
    Test.equal (ref (read_log (ref log1))) (ref "[11, 12, 12, 22]")

    let log_le = Arc.new (Mutex.create (Vec.empty()))
    let a_le = Link (tracked 1i64 0i64 (ref log_le), Link (tracked 2i64 0i64 (ref log_le), End))
    let b_le = Link (tracked 1i64 0i64 (ref log_le), Link (tracked 3i64 0i64 (ref log_le), End))
    Test.equal (ref (a_le <= b_le)) (ref true)
    Test.equal (ref (read_log (ref log_le))) (ref "[11, 12, 12, 32]")

    let log_gt = Arc.new (Mutex.create (Vec.empty()))
    let a_gt = Link (tracked 1i64 0i64 (ref log_gt), Link (tracked 2i64 0i64 (ref log_gt), End))
    let b_gt = Link (tracked 1i64 0i64 (ref log_gt), Link (tracked 3i64 0i64 (ref log_gt), End))
    Test.equal (ref (a_gt > b_gt)) (ref false)
    Test.equal (ref (read_log (ref log_gt))) (ref "[11, 12, 12, 42]")

    let log_ge = Arc.new (Mutex.create (Vec.empty()))
    let a_ge = Link (tracked 1i64 0i64 (ref log_ge), Link (tracked 2i64 0i64 (ref log_ge), End))
    let b_ge = Link (tracked 1i64 0i64 (ref log_ge), Link (tracked 3i64 0i64 (ref log_ge), End))
    Test.equal (ref (a_ge >= b_ge)) (ref false)
    Test.equal (ref (read_log (ref log_ge))) (ref "[11, 12, 12, 52]")

    // Flip the 3rd Eq.eq call to `true`: legacy path sees 2 == 3 on the second visit to Link2,
    // skips Ord.lt, compares End == End -> returns `false`! Single-pass would have returned `true`.
    let log2 = Arc.new (Mutex.create (Vec.empty()))
    let a2 = Link (tracked 1i64 3i64 (ref log2), Link (tracked 2i64 3i64 (ref log2), End))
    let b2 = Link (tracked 1i64 3i64 (ref log2), Link (tracked 3i64 3i64 (ref log2), End))
    Test.equal (ref (a2 < b2)) (ref false)
    Test.equal (ref (read_log (ref log2))) (ref "[11, 12, 12]")

test "impure structural array and tuple keep legacy call order" =
    let log = Arc.new (Mutex.create (Vec.empty()))
    let arr_a = [tracked 1i64 0i64 (ref log), tracked 2i64 0i64 (ref log)]
    let arr_b = [tracked 1i64 0i64 (ref log), tracked 3i64 0i64 (ref log)]
    Test.equal (ref (arr_a < arr_b)) (ref true)
    Test.equal (ref (read_log (ref log))) (ref "[11, 12, 22]")
"#;
    run_deriving_tests(
        source,
        2,
        &[
            (Target::Native, 0),
            (Target::Native, 3),
            (Target::Wasm32, 0),
            (Target::Wasm32, 3),
        ],
    );
}

#[test]
fn pr96_ord_preserves_nan_and_handwritten_eq_or_ord_mixes() {
    use tsuzuri::driver::Target;
    let source = r#"
union FChain = FEnd | FLink of f64 * FChain deriving (Eq, Ord)

// Handwritten Eq ignores `tag`, derived Ord must still consult handwritten Eq on `Tagged`
// (so deriving Ord without deriving Eq does NOT synthesize `__order` bypassing handwritten Eq).
record Tagged { tag: i64, key: i64 } deriving (Ord)
instance Eq<Tagged> {
    fn eq a b = a.key == b.key
    fn ne a b = a.key != b.key
}

// Derived Eq + handwritten Ord embedded in a derived wrapper.
record Rev { v: i64 } deriving (Eq)
instance Ord<Rev> {
    fn lt a b = a.v > b.v
    fn le a b = a.v >= b.v
    fn gt a b = a.v < b.v
    fn ge a b = a.v <= b.v
}

union RevChain = REnd | RLink of Rev * RevChain deriving (Eq, Ord)
union TagChain = TEnd | TLink of Tagged * TagChain deriving (Eq, Ord)

test "NaN leaves return false for all four order operators" =
    let nan = 0.0 / 0.0
    let a = FLink (1.0, FLink (nan, FEnd))
    let b = FLink (1.0, FLink (2.0, FEnd))
    let c = FLink (1.0, FLink (nan, FEnd))

    Test.equal (ref (a < b)) (ref false)
    Test.equal (ref (a <= b)) (ref false)
    Test.equal (ref (a > b)) (ref false)
    Test.equal (ref (a >= b)) (ref false)
    Test.equal (ref (a <= c)) (ref false)
    Test.equal (ref (a >= c)) (ref false)

    let ta = (1.0, nan)
    let tb = (1.0, 2.0)
    Test.equal (ref (ta < tb)) (ref false)
    Test.equal (ref (ta <= tb)) (ref false)
    Test.equal (ref (ta > tb)) (ref false)
    Test.equal (ref (ta >= tb)) (ref false)

    let aa = [1.0, nan]
    let ab = [1.0, 2.0]
    Test.equal (ref (aa < ab)) (ref false)
    Test.equal (ref (aa <= ab)) (ref false)
    Test.equal (ref (aa > ab)) (ref false)
    Test.equal (ref (aa >= ab)) (ref false)

test "handwritten Eq + derived Ord and derived Eq + handwritten Ord preserve semantics" =
    // `Tagged` compares `tag` first in derived Ord, but handwritten Eq says {tag:1,key:5} == {tag:9,key:5}.
    let t1 = Tagged { tag: 1i64, key: 5i64 }
    let t2 = Tagged { tag: 9i64, key: 5i64 }
    Test.equal (ref (t1 == t2)) (ref true)
    // Because Eq says t1 == t2, inside TagChain we advance to the tail.
    let tc1 = TLink (t1, TLink (Tagged { tag: 0i64, key: 1i64 }, TEnd))
    let tc2 = TLink (t2, TLink (Tagged { tag: 0i64, key: 2i64 }, TEnd))
    Test.equal (ref (tc1 < tc2)) (ref true)
    Test.equal (ref (tc1 <= tc2)) (ref true)
    Test.equal (ref (tc1 > tc2)) (ref false)
    Test.equal (ref (tc1 >= tc2)) (ref false)

    // Rev reverses ordering.
    let rc1 = RLink (Rev { v: 1i64 }, RLink (Rev { v: 10i64 }, REnd))
    let rc2 = RLink (Rev { v: 1i64 }, RLink (Rev { v: 2i64 }, REnd))
    Test.equal (ref (rc1 < rc2)) (ref true)
    Test.equal (ref (rc1 <= rc2)) (ref true)
    Test.equal (ref (rc2 > rc1)) (ref true)
    Test.equal (ref (rc2 >= rc1)) (ref true)
"#;
    run_deriving_tests(
        source,
        2,
        &[
            (Target::Native, 0),
            (Target::Native, 3),
            (Target::Wasm32, 0),
            (Target::Wasm32, 3),
        ],
    );
}

#[test]
fn pr96_buffered_display_is_linear_and_preserves_formatting_and_order() {
    use tsuzuri::driver::Target;
    let source = r#"
union Chain = End | Link of i64 * Chain deriving (Display)
record Quoted { s: string, u: utf8string, c: char, uc: utf8char, nested: Chain } deriving (Display)

def make_chain :: i64 -> Chain
fn make_chain n = {
    let mut acc = End;
    let mut i = 0i64;
    while i < n do {
        acc = Link (1i64, acc);
        i = i + 1i64
    };
    acc
}

test "deep recursive Display allocates linearly in depth" =
    let c400 = make_chain 400i64
    let c800 = make_chain 800i64
    let m1 = Alloc.snapshot ()
    let s1 = Display.display (ref c400)
    let st1 = Alloc.since m1
    let m2 = Alloc.snapshot ()
    let s2 = Display.display (ref c800)
    let st2 = Alloc.since m2
    Test.equal (ref s1.length) (ref 4003i64)
    Test.equal (ref s2.length) (ref 8003i64)
    // Linear growth: doubling n must stay <= 2.5x bytes (quadratic was ~4.0x).
    Test.equal (ref (st2.bytes * 10i64 <= st1.bytes * 25i64)) (ref true)

test "buffered Display preserves exact formatting, quoting, and structural collections" =
    let small = Link (1i64, Link (2i64, End))
    Test.equal (ref (Display.display (ref small))) (ref "Link (1, Link (2, End))")

    let q = Quoted { s: "a\nb", u: u8"hi", c: 'x', uc: u8'y', nested: Link (7i64, End) }
    let qs = Display.display (ref q)
    Test.equal (ref qs) (ref "Quoted { s: \"a\\nb\", u: u8\"hi\", c: 'x', uc: u8'y', nested: Link (7, End) }")

    let arr = [Link (1i64, End), Link (2i64, End)]
    Test.equal (ref (Display.display (ref arr))) (ref "[Link (1, End), Link (2, End)]")

    let lst = [|Link (1i64, End), Link (2i64, End)|]
    Test.equal (ref (Display.display (ref lst))) (ref "[|Link (1, End), Link (2, End)|]")

    let tup = (Link (1i64, End), "ok")
    Test.equal (ref (Display.display (ref tup))) (ref "(Link (1, End), \"ok\")")

    let d: dyn Display = Dyn.of (Link (9i64, End))
    Test.equal (ref (Display.display (ref d))) (ref "Link (9, End)")
"#;
    run_deriving_tests(
        source,
        2,
        &[
            (Target::Native, 0),
            (Target::Native, 3),
            (Target::Wasm32, 0),
            (Target::Wasm32, 3),
        ],
    );

    // Side-effecting Display elements are called once each in strict left-to-right order.
    let order_source = r#"
record Logged { id: i64, log: Arc<Mutex<Vec<i64>>> }
instance Display<Logged> {
    fn display x = {
        Mutex.with_lock (Arc.get (ref x.log)) (\v -> Vec.push_mut x.id v);
        Display.display (ref x.id)
    }
}

record Pair { a: Logged, b: Logged } deriving (Display)
union Node = One of Logged | Two of Logged * Node deriving (Display)

def logged :: i64 -> ref Arc<Mutex<Vec<i64>>> -> Logged
fn logged id log = Logged { id: id, log: Arc.share log }

test "side-effecting Display evaluates elements once left-to-right" =
    let log = Arc.new (Mutex.create (Vec.empty()))
    let tree = Two (logged 1i64 (ref log), Two (logged 2i64 (ref log), One (logged 3i64 (ref log))))
    let text = Display.display (ref tree)
    Test.equal (ref text) (ref "Two (1, Two (2, One 3))")
    let pair = Pair { a: logged 4i64 (ref log), b: logged 5i64 (ref log) }
    let ptext = Display.display (ref pair)
    Test.equal (ref ptext) (ref "Pair { a: 4, b: 5 }")
    let arr = [Pair { a: logged 6i64 (ref log), b: logged 7i64 (ref log) }]
    let atext = Display.display (ref arr)
    Test.equal (ref atext) (ref "[Pair { a: 6, b: 7 }]")
    let mut recorded = ""
    Mutex.with_lock (Arc.get (ref log)) (\v -> {
        let a = Vec.to_array (Vec.clone (ref (deref v)));
        recorded = Display.display (ref a)
    })
    Test.equal (ref recorded) (ref "[1, 2, 3, 4, 5, 6, 7]")
"#;
    run_deriving_tests(order_source, 1, &[(Target::Native, 0), (Target::Native, 3)]);
}

#[test]
fn pr96_scalar_record_fast_paths_and_internal_methods_rejected() {
    // Scalar-only record: `lt` must not call `__order`, `display` must not call `__display_into`
    // or `@tz.display.join` or `@tz.vec.grow_one`.
    let module = accepts(
        "record Point { x: i64, y: i64 } deriving (Eq, Ord, Display)\n\
         def cmp :: Point -> Point -> bool\nfn cmp a b = a < b\n\
         def show_pt :: Point -> string\nfn show_pt a = Display.display (ref a)",
    );
    let ir = llvm::emit(&module, llvm::Entry::Library).unwrap();
    let mut saw_lt = false;
    let mut saw_display = false;
    for chunk in ir.split("\ndefine ") {
        let header = chunk.lines().next().unwrap_or("");
        let body = chunk.split("\n}").next().unwrap_or("");
        if header.contains(".lt(") {
            saw_lt = true;
            assert!(
                !body.contains("__order"),
                "scalar record lt called __order:\n{body}"
            );
        }
        if header.contains(".display(") {
            saw_display = true;
            assert!(
                !body.contains("__display_into")
                    && !body.contains("@tz.display.join")
                    && !body.contains("@tz.vec.grow_one"),
                "scalar record display used buffered path:\n{body}"
            );
        }
    }
    assert!(
        saw_lt && saw_display,
        "expected derived Point.lt and Point.display in IR"
    );

    // User code cannot call or implement internal `Ord.__order` / `Display.__display_into`.
    for source in [
        "def f :: ref i64 -> ref i64 -> i64\nfn f a b = Ord.__order 0i64 a b",
        "def f :: ref i64 -> ref mut Vec<string> -> unit\nfn f a b = Display.__display_into a b",
        "record R { x: i64 }\ninstance Eq<R> { fn eq a b = a.x == b.x; fn ne a b = a.x != b.x }\ninstance Ord<R> { fn lt a b = a.x < b.x; fn le a b = a.x <= b.x; fn gt a b = a.x > b.x; fn ge a b = a.x >= b.x; fn __order _ _ _ = 0i64 }",
        "record R { x: i64 }\ninstance Display<R> { fn display _ = \"R\"; fn __display_into _ _ = () }",
    ] {
        let error = analyze(source).unwrap_err();
        assert_eq!(error.code, "E1022", "{source}\n{error:?}");
    }
}

#[test]
fn gd78_derived_union_instances_view_borrow_carrying_non_copy_payloads() {
    let repro = r#"
record Rule { name: string, accepts: i64 -> bool }

instance Eq<Rule> {
    fn eq a b = a.name == b.name
    fn ne a b = a.name != b.name
}

def rule :: i64 -> Rule = \n -> Rule { name: $"rule {n}", accepts: \x -> x > n }

def main :: unit -> i32 = \() ->
    let a = rule 3
    IO.puts $"{a == rule 3} {[rule 3] == [rule 4]}"
    let b = Some (rule 3)
    IO.puts $"{b == Some (rule 3)} {b != None}"
    0
"#;
    accepts(repro);

    let full = r#"
record Rule { name: string, run: i64 -> i64 }

instance Eq<Rule> {
    fn eq a b = a.name == b.name
    fn ne a b = a.name != b.name
}

instance Ord<Rule> {
    fn lt a b = a.name < b.name
    fn le a b = a.name <= b.name
    fn gt a b = a.name > b.name
    fn ge a b = a.name >= b.name
}

instance Hash<Rule> {
    fn hash a = Hash.hash (ref a.name)
}

instance Display<Rule> {
    fn display a = strdup a.name
}

instance Encode<Rule> {
    fn encode a = Encode.encode (ref a.name)
    fn encode_into a out = Encode.encode_into (ref a.name) out
}

union Slot = Empty | Full of Rule deriving (Eq, Ord, Hash, Display, Encode)
union Tree = Leaf | Node of Rule * Tree deriving (Eq, Display)

record View {r} { name: string, ids: ref {r} [i64] }

instance Eq<View> {
    fn eq a b = a.name == b.name && a.ids.length == b.ids.length
    fn ne a b = a.name != b.name || a.ids.length != b.ids.length
}

def rule :: i64 -> Rule = \n -> Rule { name: $"rule {n}", run: \x -> x + n }

def main :: unit -> i32 = \() ->
    let a = Some (rule 1)
    let b = Some (rule 2)
    let same = Hash.hash (ref a) == Hash.hash (ref b)
    IO.puts $"{a == b} {a != b} {a < b} {same} {a}"
    let ok: Result<Rule, i64> = Ok (rule 1)
    IO.puts $"{ok == Ok (rule 1)} {ok == Error 1} {ok}"
    let slot = Full (rule 1)
    let json = Result.get (Json.encode_utf8 (ref slot))
    IO.puts $"{slot == Full (rule 1)} {slot >= Empty} {slot} {json}"
    let tree = Node (rule 1, Node (rule 2, Leaf))
    IO.puts $"{tree == Node (rule 1, Leaf)} {tree}"
    let ids = [1i64, 2]
    let view = Some (View { name: "v", ids: ref ids })
    IO.puts $"{view == Some (View { name: "v", ids: ref ids })}"
    let deep = [Some (Some (rule 1)), None]
    IO.puts $"{deep == [Some (Some (rule 1)), None]} {deep}"
    0
"#;
    accepts(full);

    for body in [
        "IO.puts (match ref b with | Some x -> x == a | None -> false)",
        "match ref b with | Some x -> Owned.drop x | None -> ()",
    ] {
        let src = format!(
            "record Rule {{ name: string, accepts: i64 -> bool }}\n\
             instance Eq<Rule> {{ fn eq a b = a.name == b.name; fn ne a b = a.name != b.name }}\n\
             def rule :: i64 -> Rule = \\n -> Rule {{ name: $\"rule {{n}}\", accepts: \\x -> x > n }}\n\
             def main :: unit -> i32 = \\() ->\n\
                 let a = rule 3\n\
                 let b = Some (rule 3)\n\
                 {body}\n\
                 0\n"
        );
        let err = analyze(&src).expect_err(&src);
        assert_eq!(err.code, "E1012", "{src}\n{}: {}", err.code, err.message);
    }

    let moved = r#"
record Line { source: ref string, text: string }

instance Eq<Line> {
    fn eq a b = a.text == b.text
    fn ne a b = a.text != b.text
}

def tidy :: own Maybe<Line> -> Maybe<Line> = \value ->
    match value with
    | Some line -> Some (Line { source: line.source, text: strdup (String.trim (ref line.text)) })
    | None -> None

export def moved :: i64 -> bool = \n ->
    let source = String.repeat n (ref "a")
    let line = Some (Line { source: ref source, text: strdup (ref source) })
    line == tidy line
"#;
    let err = analyze(moved).expect_err("moved must be E1014");
    assert_eq!(err.code, "E1014", "{}: {}", err.code, err.message);

    let stored = r#"
record Tag {r} { ids: ref {r} [i64], seen: Mutex<[(unit -> i64)]> }

instance Eq<Tag> {
    fn eq a b = {
        let ids = b.ids;
        Mutex.with_lock (ref a.seen) (\slot -> Array.write 0 (\() -> ids[0]) slot);
        a.ids[0] == ids[0]
    }
    fn ne a b = !(Eq.eq a b)
}

export def stored :: i64 -> i64 = \n ->
    let first = Array.init n (\i -> i)
    let a = Some (Tag { ids: ref first, seen: Mutex.create [\() -> 0] })
    let _ = {
        let second = Array.init n (\i -> i + 7);
        a == Some (Tag { ids: ref second, seen: Mutex.create [\() -> 0] })
    }
    let other = Array.init n (\i -> i + 9)
    match a with
    | Some ({ seen = seen }) -> Mutex.with_lock (ref seen) (\slot -> slot[0] ()) + 0 * other.length
    | None -> 0
"#;
    let err = analyze(stored).expect_err("stored must be E1013");
    assert_eq!(err.code, "E1013", "{}: {}", err.code, err.message);
}

/// PS24 (FP-E22): derived `Eq` (`==`) and runtime `Clone` on depth-100,000 skewed recursive unions
/// (both left-skewed and right-skewed binary trees, plus left/right chains) complete without stack
/// overflow.
#[test]
fn ps24_deep_skewed_recursive_union_eq_and_clone_do_not_overflow_stack() {
    use tsuzuri::driver::{self, Target, TestOptions};
    let source = r#"
union Tree = Leaf | Node of Tree * i64 * Tree deriving (Eq, Ord)
union ChainL = EndL | LinkL of ChainL * i64 deriving (Eq)

def build_right :: i64 -> Tree = \n ->
    let mut t = Leaf
    let mut i = 0
    while i < n do
        t = Node (Leaf, i, t)
        i = i + 1
    t

def build_left :: i64 -> Tree = \n ->
    let mut t = Leaf
    let mut i = 0
    while i < n do
        t = Node (t, i, Leaf)
        i = i + 1
    t

def build_chain_l :: i64 -> ChainL = \n ->
    let mut c = EndL
    let mut i = 0
    while i < n do
        c = LinkL (c, i)
        i = i + 1
    c

test "depth 100000 skewed Tree and ChainL Eq and Clone" =
    let depth = 100000i64
    let r1 = build_right depth
    let r2 = build_right depth
    assert (r1 == r2)
    let r_diff = Node (Leaf, -1, build_right (depth - 1))
    assert (r2 != r_diff)
    let r_clone = \k -> if r1 == r2 then k else 0
    let r_clone2 = r_clone
    assert (r_clone 1 + r_clone2 2 == 3)
    let l1 = build_left depth
    let l2 = build_left depth
    assert (l1 == l2)
    let l_diff = Node (build_left (depth - 1), -1, Leaf)
    assert (l2 != l_diff)
    let l_clone = \k -> if l1 == l2 then k else 0
    let l_clone2 = l_clone
    assert (l_clone 4 + l_clone2 5 == 9)
    let c1 = build_chain_l depth
    let c2 = build_chain_l depth
    assert (c1 == c2)
"#;
    let module = analyze(source).unwrap();
    for optimization in [0, 3] {
        let report = driver::run_tests(
            &module,
            &TestOptions {
                target: Target::Native,
                optimization,
                stack_size: Some(8 << 20),
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(report.results.len(), 1);
        assert!(
            report.results[0].failure.is_none(),
            "-O{optimization}: {:?}\n{}",
            report.results[0].failure,
            report.results[0].output
        );
    }
}
