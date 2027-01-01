//! Value layout (PM01): how many bytes a union tag takes, how a union stores its payload, which
//! unions use a niche, and in what order a record keeps its fields. The IR of the programs below
//! is checked against the rules of `_docs/architecture.md`; `tests/features.mjs` (`value_layout`)
//! runs the same shapes natively and as WebAssembly.
use tsuzuri::{analyze, llvm};

/// The IR of `source` for native or WebAssembly code, emitted twice to check determinism.
fn ir_for(source: &str, wasm: bool) -> String {
    let module = analyze(source)
        .unwrap_or_else(|error| panic!("{source}\n{}: {}", error.code, error.message));
    let ir = llvm::emit_target(&module, llvm::Entry::Library, wasm).unwrap();
    assert_eq!(
        ir,
        llvm::emit_target(&module, llvm::Entry::Library, wasm).unwrap()
    );
    ir
}

/// The body of the LLVM function whose symbol starts with `symbol`.
fn body<'a>(ir: &'a str, symbol: &str) -> &'a str {
    let start = ir
        .match_indices(&format!("@{symbol}("))
        .map(|(at, _)| at)
        .find(|&at| ir[ir[..at].rfind('\n').map_or(0, |line| line + 1)..].starts_with("define"))
        .unwrap_or_else(|| panic!("missing {symbol}\n{ir}"));
    let end = ir[start..].find("\n}\n").unwrap() + start;
    &ir[start..end]
}

/// The definition line of the LLVM type `name`, which LLVM writes quoted when it has brackets.
fn definition<'a>(ir: &'a str, name: &str) -> &'a str {
    let quoted = format!("%\"{name}\" = type ");
    let plain = format!("%{name} = type ");
    ir.lines()
        .find(|line| line.starts_with(&quoted) || line.starts_with(&plain))
        .unwrap_or_else(|| panic!("missing {name}\n{ir}"))
}

/// The body of the definition of the LLVM type `name`: what follows `= type `.
fn type_body<'a>(ir: &'a str, name: &str) -> &'a str {
    definition(ir, name).split_once(" = type ").unwrap().1
}

/// `union Many` with `cases` cases; the first carries `payload` when it is given, and so does
/// every second case after it.
fn many(cases: usize, payload: Option<&str>) -> String {
    let names: Vec<_> = (0..cases)
        .map(|index| match payload {
            Some(payload) if index % 2 == 0 => format!("C{index} of {payload}"),
            _ => format!("C{index}"),
        })
        .collect();
    format!("union Many = {}\n", names.join(" | "))
}

#[test]
fn tags_take_the_fewest_bytes_that_hold_every_case() {
    for (cases, bits) in [(1, 8), (2, 8), (255, 8), (256, 8), (257, 16), (300, 16)] {
        let tag = format!("i{bits}");
        // Nullary cases are the tag alone; the same count with one payload type puts the tag in
        // front of the payload.
        let enumeration = format!(
            "{}export def first :: i64\nfn first = match C0 with | C0 -> 1 | _ -> 0\n",
            many(cases, None)
        );
        let common = format!(
            "{}export def first :: i64\nfn first = match C0 7 with | C0 n -> n | _ -> 0\n",
            many(cases, Some("i64"))
        );
        let general = format!(
            "{}export def first :: i64\nfn first = match C0 \"a\" with | C0 text -> text.length | _ -> 0\n",
            many(cases, Some("string")).replacen("C2 of string", "C2 of i64", 1)
        );
        for wasm in [false, true] {
            let ir = ir_for(&enumeration, wasm);
            assert_eq!(
                definition(&ir, "tz.union.Main.Many"),
                format!("%\"tz.union.Main.Many\" = type {tag}"),
                "{cases} nullary cases, wasm {wasm}"
            );
            let ir = ir_for(&common, wasm);
            assert_eq!(
                definition(&ir, "tz.union.Main.Many"),
                format!("%\"tz.union.Main.Many\" = type {{ {tag}, i64 }}"),
                "{cases} cases with an i64 payload, wasm {wasm}"
            );
            if cases > 2 {
                let ir = ir_for(&general, wasm);
                let line = definition(&ir, "tz.union.Main.Many");
                assert!(
                    line.starts_with(&format!("%\"tz.union.Main.Many\" = type {{ {tag}, [")),
                    "{cases} cases with payloads of two types, wasm {wasm}: {line}"
                );
            }
        }
    }
}

#[test]
fn a_switch_reads_the_narrow_tag_and_widens_it() {
    for (cases, bits) in [(3, 8), (256, 8), (257, 16)] {
        let source = format!(
            "{}export def pick :: i64 -> i64\nfn pick n =\n    let value = if n == 0 then C0 7 else C2 5\n    match value with\n    | C0 x -> x\n    | C2 y -> y + 1\n    | _ -> 0\n",
            many(cases, Some("i64"))
        );
        let ir = ir_for(&source, false);
        let pick = body(&ir, "tz.fn.Main.pick");
        // The tag is loaded once in its own width, widened to `i32` for the switch, and never
        // read as a signed value.
        assert_eq!(
            pick.matches(&format!("load i{bits}, ptr")).count(),
            1,
            "{pick}"
        );
        assert!(pick.contains(&format!("zext i{bits} ")), "{pick}");
        assert!(pick.contains("switch i32 "), "{pick}");
        assert!(!pick.contains("sext"), "{pick}");
        assert!(!pick.contains("load i32, ptr"), "{pick}");
    }
}

#[test]
fn tags_are_written_in_the_stored_width() {
    let source = format!(
        "{}union Wider = W0 | W1 of i64 | W256 of i64\ndef code :: Many -> i64\nfn code value = match value with | C256 -> 1 | _ -> 0\nexport def make :: i64\nfn make = code C256\nexport def payload :: i64\nfn payload = match W256 9 with | W256 n -> n | _ -> 0\n",
        many(257, None)
    );
    for wasm in [false, true] {
        let ir = ir_for(&source, wasm);
        // An enumeration is its tag, so a constant case is the case number.
        assert!(
            body(&ir, "tz.fn.Main.make").contains("(%\"tz.union.Main.Many\" 256)"),
            "{ir}"
        );
        assert!(
            body(&ir, "tz.fn.Main.payload")
                .contains("insertvalue %\"tz.union.Main.Wider\" zeroinitializer, i8 2, 0"),
            "{ir}"
        );
    }
}

#[test]
fn recursive_unions_keep_an_i32_tag_in_their_node() {
    // PM18: a 2-case single self-recursive union with a nullary case omits both the 24-byte
    // header and the i32 tag; a multi-case single self-recursive union keeps only `{ i32, payload }`;
    // a mutually recursive SCC keeps the full `{ ptr, ptr, ptr, i32, payload }` header.
    let tagless = "union Chain = End | Link of Chain\nexport def depth :: i64\nfn depth =\n    match Link (Link End) with\n    | End -> 0\n    | Link _ -> 1\n";
    let tagged = "union Stops = First | Second | Next of Stops\nexport def depth :: i64\nfn depth =\n    match Next Second with\n    | First -> 0\n    | Second -> 1\n    | Next _ -> 2\n";
    let mutual = "union Ping = PingEnd | ToPong of Pong\nunion Pong = PongEnd | ToPing of Ping\nexport def depth :: i64\nfn depth =\n    match ToPong (ToPing PingEnd) with\n    | PingEnd -> 0\n    | ToPong _ -> 1\n";
    for wasm in [false, true] {
        let ir = ir_for(tagless, wasm);
        assert_eq!(
            definition(&ir, "tz.rec.node.Main.Chain"),
            "%\"tz.rec.node.Main.Chain\" = type { ptr }",
        );
        assert!(!body(&ir, "tz.fn.Main.depth").contains("store i32"), "{ir}");

        let ir = ir_for(tagged, wasm);
        assert_eq!(
            definition(&ir, "tz.rec.node.Main.Stops"),
            "%\"tz.rec.node.Main.Stops\" = type { i32, ptr }",
        );
        assert!(
            body(&ir, "tz.fn.Main.depth").contains("store i32 2, ptr"),
            "{ir}"
        );

        let ir = ir_for(mutual, wasm);
        assert_eq!(
            definition(&ir, "tz.rec.node.Main.Ping"),
            "%\"tz.rec.node.Main.Ping\" = type { ptr, ptr, ptr, i32, ptr }",
        );
        assert_eq!(
            definition(&ir, "tz.rec.node.Main.Pong"),
            "%\"tz.rec.node.Main.Pong\" = type { ptr, ptr, ptr, i32, ptr }",
        );
    }
}

#[test]
fn recursive_unions_with_different_payloads_end_their_node_with_the_payload_area() {
    // The node ends with the area a non-recursive union would have: `[units x iU]`, where `U` is the
    // largest payload alignment, at most 16 (the child pointer's 8, or an `i128`'s 16), and `units`
    // hold the largest payload (8 bytes, 16 bytes for a string, 16 bytes for an `i128`).
    // PM18: single self-recursive multi-case unions omit the 3-pointer generic header.
    for (union, case, area) in [
        (
            "union Small = Num of i32 | Next of Small | Flag of bool",
            "Next (Flag true)",
            "[1 x i64]",
        ),
        (
            "union Expr = Num of i64 | Neg of Expr | Name of string | Small of i8",
            "Neg (Name \"abc\")",
            "[2 x i64]",
        ),
        (
            "union Wide = Big of i128 | Next of Wide | Tiny of i8",
            "Next (Tiny 1)",
            "[1 x i128]",
        ),
    ] {
        let name = union.split_whitespace().nth(1).unwrap();
        let constructor = case.split_whitespace().next().unwrap();
        let source = format!(
            "{union}\nexport def depth :: i64\nfn depth =\n    match {case} with\n    | {constructor} _ -> 1\n    | _ -> 0\n"
        );
        for wasm in [false, true] {
            let ir = ir_for(&source, wasm);
            assert_eq!(
                definition(&ir, &format!("tz.rec.node.Main.{name}")),
                format!("%\"tz.rec.node.Main.{name}\" = type {{ i32, {area} }}"),
                "{ir}"
            );
        }
    }
}

#[test]
fn dyn_values_allocate_the_llvm_size_of_their_value() {
    let source = "class Shape<'a> {\n    def area :: ref 'a -> i64\n}\nrecord Square { side: i64, tag: i8 }\ninstance Shape<Square> {\n    fn area s = s.side * s.side\n}\nexport def total :: i64\nfn total =\n    let shape: dyn Shape = Dyn.of (Square { side: 3, tag: 1 })\n    Shape.area (ref shape)\n";
    let size = "ptrtoint (ptr getelementptr (%tz.record.Main.Square, ptr null, i32 1) to i64)";
    for wasm in [false, true] {
        let ir = ir_for(source, wasm);
        // `Dyn.of` and the clone thunk of the vtable size their cell with the type's own size.
        assert!(ir.matches(size).count() >= 2, "{ir}");
        assert!(ir.contains(&format!("icmp eq i64 {size}, 0")), "{ir}");
    }
}

#[test]
fn option_like_unions_are_their_payload() {
    // One nullary case and one string, utf8string, or array payload, in either order.
    let source = "union Alias = NoAlias | Spelled of string
union Label = Named of string | Anonymous
union Raw = NoRaw | Bytes of utf8string
union Numbers = NoNumbers | Filled of [i64]
def alias_of :: i64 -> Alias
fn alias_of n = if n == 0 then NoAlias else Spelled \"a\"
def label_of :: i64 -> Label
fn label_of n = if n == 0 then Anonymous else Named \"a\"
def alias_length :: Alias -> i64
fn alias_length alias =
    match alias with
    | Spelled text -> text.length
    | NoAlias -> 0
def label_length :: Label -> i64
fn label_length label =
    match label with
    | Named text -> text.length
    | Anonymous -> 0
def raw_of :: Raw
fn raw_of = Bytes u8\"a\"
def numbers_of :: Numbers
fn numbers_of = NoNumbers
export def total :: i64
fn total = alias_length (alias_of 1) + label_length (label_of 1) + (match raw_of() with | Bytes _ -> 1 | NoRaw -> 0) + (match numbers_of() with | Filled _ -> 1 | NoNumbers -> 0)
";
    for wasm in [false, true] {
        let ir = ir_for(source, wasm);
        for name in ["Alias", "Label", "Raw", "Numbers"] {
            assert!(
                !ir.contains(&format!("tz.union.Main.{name}")),
                "{name}\n{ir}"
            );
        }
        // The union is its payload: no type of its own, and the nullary case is a constant.
        assert!(
            body(&ir, "tz.fn.Main.alias_of").contains("ret %tz.string { ptr null, i64 -1 }"),
            "{ir}"
        );
        assert!(
            body(&ir, "tz.fn.Main.label_of").contains("ret %tz.string { ptr null, i64 -1 }"),
            "{ir}"
        );
        assert!(
            body(&ir, "tz.fn.Main.raw_of").contains("ret %tz.utf8string"),
            "{ir}"
        );
        assert!(
            body(&ir, "tz.fn.Main.numbers_of").contains("ret %tz.array { ptr null, i64 -1 }"),
            "{ir}"
        );
        // A match tests the sign of the length and selects the case number: `NoAlias` is case 0 and
        // `Anonymous` is case 1, so the selects differ and nothing reads a tag byte.
        let alias = body(&ir, "tz.fn.Main.alias_length");
        assert!(alias.contains("icmp slt i64"), "{alias}");
        assert!(alias.contains(", i32 0, i32 1"), "{alias}");
        let label = body(&ir, "tz.fn.Main.label_length");
        assert!(label.contains("icmp slt i64"), "{label}");
        assert!(label.contains(", i32 1, i32 0"), "{label}");
        assert!(!alias.contains("load i8"), "{alias}");
    }
}

#[test]
fn only_aggregate_unions_return_through_a_slot() {
    // PR03's return slot merges the exits of a function that returns a tag and a payload; a niche
    // union is its payload alone, so its exits keep their plain `ret`s.
    let source = "def text :: bool -> string -> Maybe<string>
fn text flag value = if flag then Some value else None
def number :: bool -> i64 -> Maybe<i64>
fn number flag value = if flag then Some value else None
";
    for wasm in [false, true] {
        let ir = ir_for(source, wasm);
        let text = body(&ir, "tz.fn.Main.text");
        assert!(!text.contains("tz.return"), "{text}");
        assert_eq!(text.matches("  ret %tz.string ").count(), 2, "{text}");
        let number = body(&ir, "tz.fn.Main.number");
        assert_eq!(number.matches("%tz.return.slot = alloca").count(), 1);
        assert_eq!(number.matches("  ret ").count(), 1, "{number}");
    }
}

#[test]
fn other_unions_keep_their_tag() {
    // Two payload cases, a Drop union, a full-domain scalar payload, and a recursive union keep
    // their tag; multi-nullary string `Trio` and nested `Maybe<Maybe<string>>` pack into niches (PM28).
    let source = "extern def drop_log :: i64 -> unit
union Twin = Left of string | Right of string
union Trio = Uno | Dos of string | Tres
union Guard = Dormant | Gripped of string
instance Drop<Guard> { fn drop _value = drop_log 4 }
union Sized = Missing | Present of i64
union Chain = End | Link of Chain
export def total :: i64
fn total =
    let twin = Left \"a\"
    let trio = Uno
    let guard = Dormant
    let sized = Missing
    let chain = End
    let nested: Maybe<Maybe<string>> = Some None
    let result: Result<string, string> = Ok \"a\"
    0
";
    for wasm in [false, true] {
        let ir = ir_for(source, wasm);
        for (name, body) in [
            ("Twin", "{ i8, %tz.string }"),
            ("Guard", "{ i8, %tz.string, i8 }"),
            ("Sized", "{ i8, i64 }"),
        ] {
            assert_eq!(
                definition(&ir, &format!("tz.union.Main.{name}")),
                format!("%\"tz.union.Main.{name}\" = type {body}"),
            );
        }
        assert!(!ir.contains("tz.union.Main.Trio\""), "{ir}");
        assert!(
            !ir.contains("tz.union.Maybe.Maybe[Maybe.Maybe[string]]\""),
            "{ir}"
        );
        assert!(!ir.contains("tz.union.Maybe.Maybe[string]\""), "{ir}");
        assert!(ir.contains("tz.rec.node.Main.Chain"), "{ir}");
    }
}

#[test]
fn an_option_of_a_reference_is_its_pointer_on_native_targets_only() {
    let source = "export def find :: i64 -> i64
fn find n =
    let values = [1, 2, 3]
    match Array.try_findr (\\x -> deref x == n) (ref values) with
    | Some value -> deref value
    | None -> -1
";
    let native = ir_for(source, false);
    // No type of its own: the option is the `ptr`, and the null pointer is `None`.
    assert!(
        !native.contains("tz.union.Maybe.Maybe[ref[i64]]"),
        "{native}"
    );
    let search = "tz.fn.Array.try_findr.$mono.1";
    assert!(body(&native, search).contains("ret ptr null"), "{native}");
    let find = body(&native, "tz.fn.Main.find");
    assert!(find.contains("icmp eq ptr"), "{find}");
    assert!(find.contains("select i1"), "{find}");
    // WebAssembly keeps the tag: `--stack-first` can place a valid object at address 0.
    let wasm = ir_for(source, true);
    assert_eq!(
        definition(&wasm, "tz.union.Maybe.Maybe[ref[i64]]"),
        "%\"tz.union.Maybe.Maybe[ref[i64]]\" = type { i8, ptr }",
    );
    assert!(!body(&wasm, search).contains("ret ptr null"), "{wasm}");
}

/// The records of the tests below: `Mixed` and `Ties` shrink when their fields are sorted,
/// `Pair` and `Point` would not, and `Cargo`, `Nested` and `Guarded` combine the rule with
/// generics, nesting and the live flag of a Drop record.
const RECORDS: &str = "extern def drop_log :: i64 -> unit
record Mixed { flag: bool, count: i64, tag: i8, ratio: f64 }
record Point { x: i64, y: i64 }
record Pair { small: i8, wide: i64 }
record Ties { a: bool, b: i64, c: bool, d: i64 }
record Nested { first: bool, inner: Mixed, last: bool }
record Cargo<'a> { first: bool, value: 'a, last: bool }
record Guarded { flag: bool, count: i64, mark: i8 }
instance Drop<Guarded> { fn drop value = drop_log value.count }
export def count_of :: Mixed -> i64
fn count_of m = m.count
export def tag_of :: Mixed -> i64
fn tag_of m = m.tag as i64
export def flag_of :: Mixed -> bool
fn flag_of m = m.flag
export def make :: i64 -> Mixed
fn make n = Mixed { ratio: 1.5, tag: 3, flag: n > 0, count: n }
export def bump :: Mixed -> Mixed
fn bump m = { m with count = m.count + 1, tag = 9 }
def lend :: ref i8 -> i64
fn lend t = deref t as i64
export def borrow_tag :: ref Mixed -> i64
fn borrow_tag m = lend (ref m.tag)
export def total :: i64
fn total =
    let point = Point { x: 1, y: 2 }
    let pair = Pair { small: 1, wide: 2 }
    let ties = Ties { a: true, b: 1, c: false, d: 2 }
    let nested = Nested { first: true, inner: make 1, last: false }
    let wide: Cargo<i64> = Cargo { first: true, value: 1, last: false }
    let text = Cargo { first: true, value: \"a\", last: false }
    let flag = Cargo { first: true, value: true, last: false }
    let guarded = Guarded { flag: true, count: 1, mark: 2 }
    0
";

/// The indices that the `insertvalue` or `getelementptr` instructions of `function` use, in order.
fn field_indices(function: &str, instruction: &str) -> Vec<usize> {
    function
        .lines()
        .filter(|line| line.contains(instruction))
        .map(|line| {
            let last = line.rsplit(", ").next().unwrap();
            last.trim_start_matches("i32 ").parse().unwrap()
        })
        .collect()
}

#[test]
fn records_store_their_fields_by_decreasing_alignment() {
    let native = ir_for(RECORDS, false);
    let wasm = ir_for(RECORDS, true);
    for (name, body) in [
        ("tz.record.Main.Mixed", "{ i64, double, i1, i8 }"),
        // Equal bytes either way: the declared order stays.
        ("tz.record.Main.Point", "{ i64, i64 }"),
        ("tz.record.Main.Pair", "{ i8, i64 }"),
        // Equal alignments keep their declared order.
        ("tz.record.Main.Ties", "{ i64, i64, i1, i1 }"),
        ("tz.record.Main.Nested", "{ %tz.record.Main.Mixed, i1, i1 }"),
        // One generic record, three instances, three orders.
        ("tz.record.Main.Cargo[i64]", "{ i64, i1, i1 }"),
        ("tz.record.Main.Cargo[string]", "{ %tz.string, i1, i1 }"),
        ("tz.record.Main.Cargo[bool]", "{ i1, i1, i1 }"),
        // The live flag of a Drop record stays after the fields.
        ("tz.record.Main.Guarded", "{ i64, i1, i8, i8 }"),
    ] {
        assert_eq!(type_body(&native, name), body, "{name}");
        // The order does not depend on the target: it is the same in the IR for WebAssembly.
        assert_eq!(type_body(&wasm, name), body, "{name}");
    }
}

#[test]
fn field_accesses_use_the_position_in_the_type_not_the_declared_one() {
    for wasm in [false, true] {
        let ir = ir_for(RECORDS, wasm);
        // flag, count, tag, ratio are at 2, 0, 3, 1 in `{ i64, double, i1, i8 }`.
        for (function, slot) in [("count_of", 0), ("flag_of", 2), ("tag_of", 3)] {
            let function = body(&ir, &format!("tz.fn.Main.{function}"));
            assert_eq!(
                field_indices(function, "extractvalue %tz.record.Main.Mixed"),
                [slot],
                "{function}"
            );
        }
        // A literal is evaluated in the order it is written (ratio, tag, flag, count) and stores
        // each value where the field lives.
        let make = body(&ir, "tz.fn.Main.make");
        assert_eq!(
            field_indices(make, "insertvalue %tz.record.Main.Mixed"),
            [1, 3, 2, 0]
        );
        // An update changes count and tag in place.
        let bump = body(&ir, "tz.fn.Main.bump");
        assert_eq!(
            field_indices(bump, "insertvalue %tz.record.Main.Mixed"),
            [0, 3]
        );
        // A borrowed field is the address of its position, and the borrowed record is only
        // known to hold the bytes of the physical layout.
        let borrow = body(&ir, "tz.fn.Main.borrow_tag");
        assert_eq!(
            field_indices(borrow, "getelementptr inbounds %tz.record.Main.Mixed"),
            [3]
        );
        assert!(borrow.contains("align 8 dereferenceable(24)"), "{borrow}");
    }
}

#[test]
fn pm28_recursive_niche_and_tag_in_padding_layouts() {
    let source = r#"
record Flagged { flag: bool, x: i32 }
record WidePair { x: i64, y: i32 }
record SmallPair { a: i64, b: i8 }
union MultiNullary = | A | B | C | D of Flagged
union Visit = | Unvisited | Seen of i32 * Maybe<i32>
union OnePassTrans = | OpDead | OpStep of i64 * i32u
union Token32 = | Literal of ubyte | Match of i32 * i32
union SmallPad = | SPair of i32 * ubyte | SInt of i32
union RecPad = | RWide of WidePair | RSmall of SmallPair

export def use_all :: i64 -> i64
fn use_all n =
    let mb: Maybe<bool> = Some (n > 0)
    let rbu: Result<bool, unit> = Ok true
    let mm: Maybe<Maybe<i32>> = Some (Some (n as i32))
    let mmb: Maybe<Maybe<bool>> = Some None
    let mn: MultiNullary = D (Flagged { flag: true, x: n as i32 })
    let v: Visit = Seen (n as i32, Some 1i32)
    let op: OnePassTrans = OpStep (n, 3i32u)
    let tok: Token32 = Literal 65ubyte
    let sp: SmallPad = SPair (n as i32, 1ubyte)
    let rp: RecPad = RWide (WidePair { x: n, y: 2i32 })
    let mc: Maybe<char> = Some 'a'
    let a = match mb with | Some true -> 1 | Some false -> 2 | None -> 0
    let b = match rbu with | Ok true -> 1 | Ok false -> 2 | Error () -> 3
    let c = match mm with | Some (Some x) -> x as i64 | Some None -> 2 | None -> 0
    let d = match mmb with | Some (Some true) -> 1 | Some (Some false) -> 2 | Some None -> 3 | None -> 4
    let e = match mn with | A -> 0 | B -> 1 | C -> 2 | D f -> f.x as i64
    let f = match v with | Unvisited -> 0 | Seen (dist, _) -> dist as i64
    let g = match op with | OpDead -> 0 | OpStep (st, _) -> st
    let h = match tok with | Literal ch -> ch as i64 | Match (l, _) -> l as i64
    let i = match sp with | SPair (x, _) -> x as i64 | SInt x -> x as i64
    let j = match rp with | RWide w -> w.x | RSmall s -> s.a
    let k = match mc with | Some _ -> 1 | None -> 0
    a + b + c + d + e + f + g + h + i + j + k
"#;
    for wasm in [false, true] {
        let ir = ir_for(source, wasm);
        // Phase 1: recursive niches — zero outer tag.
        assert!(!ir.contains("tz.union.Maybe.Maybe[bool]\""), "{ir}");
        assert!(!ir.contains("tz.union.Result.Result[bool,unit]\""), "{ir}");
        assert!(
            !ir.contains("tz.union.Maybe.Maybe[Maybe.Maybe[i32]]\""),
            "{ir}"
        );
        assert!(
            !ir.contains("tz.union.Maybe.Maybe[Maybe.Maybe[bool]]\""),
            "{ir}"
        );
        assert!(!ir.contains("tz.union.Main.Visit\""), "{ir}");
        assert_eq!(
            type_body(&ir, "tz.union.Main.MultiNullary"),
            "{ i8, i32 }",
            "MultiNullary should widen bool leaf to i8 (8 B)"
        );
        // Phase 2: tag-in-padding.
        assert_eq!(
            type_body(&ir, "tz.union.Main.OnePassTrans"),
            "{ i64, i32, i8 }",
            "OnePassTrans should pack i8 tag into trailing padding (16 B)"
        );
        assert_eq!(
            type_body(&ir, "tz.union.Main.Token32"),
            "{ i8, [2 x i32] }",
            "Token32 stays 12 B"
        );
        assert_eq!(
            type_body(&ir, "tz.union.Main.SmallPad"),
            "{ [2 x i32] }",
            "SmallPad should pack i8 tag into shared padding (8 B)"
        );
        assert_eq!(
            type_body(&ir, "tz.union.Main.RecPad"),
            "{ [2 x i64] }",
            "RecPad should pack i8 tag into shared padding (16 B)"
        );
        // UTF-16 char covers full 0..=65535 -> NO char niche.
        assert_eq!(
            type_body(&ir, "tz.union.Maybe.Maybe[char]"),
            "{ i8, i16 }",
            "char covers full u16 domain and must keep its tag"
        );
    }

    // Verify exact byte sizes via KG layout output.
    let model = tsuzuri::kg::collect_sources(&[("Main.tz", source)]).unwrap();
    let mut out = Vec::new();
    model.write_layout("Main", &mut out).unwrap();
    let text = String::from_utf8(out).unwrap();
    let rows: Vec<serde_json::Value> = text
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    for (ty, expected) in [
        ("Main.MultiNullary", 8),
        ("Main.Visit", 12),
        ("Main.OnePassTrans", 16),
        ("Main.Token32", 12),
        ("Main.SmallPad", 8),
        ("Main.RecPad", 16),
    ] {
        let row = rows
            .iter()
            .find(|r| r["type"] == ty)
            .unwrap_or_else(|| panic!("missing KG row for {ty}: {rows:?}"));
        assert_eq!(row["size"], serde_json::json!([expected, expected]), "{ty}");
    }
}

#[test]
fn pm28_ffi_copy_out_preserves_padding_for_padded_records_and_record_arrays() {
    let source = r#"
record PaddedOut { x: i64, y: i32 }
@c_layout
record PaddedArr { x: i64, y: i32 }
union TaggedOut = | Empty | Full of PaddedOut
extern "pm28_fill_rec" def fill_rec :: ref mut PaddedOut -> unit
extern "pm28_fill_arr" def fill_arr :: ref mut [PaddedArr..] -> unit

export def call_rec :: i64 -> i64
fn call_rec n =
    let mut u = TaggedOut.Full (PaddedOut { x: n, y: 1i32 })
    match ref mut u with
    | TaggedOut.Full p -> fill_rec p
    | TaggedOut.Empty -> ()
    match u with
    | TaggedOut.Full p -> p.x + (p.y as i64)
    | TaggedOut.Empty -> -1

export def call_arr :: i64 -> i64
fn call_arr n =
    let mut xs = [PaddedArr { x: n, y: 2i32 }]
    fill_arr (ref mut xs[0..])
    xs[0].x + (xs[0].y as i64)
"#;
    let ir = ir_for(source, false);
    // `TaggedOut` places its `i8` tag inside `PaddedOut`'s trailing padding (`{ i64, i32, i8 }`).
    assert_eq!(
        type_body(&ir, "tz.union.Main.TaggedOut"),
        "{ i64, i32, i8 }"
    );
    // `CopyOut::Record` in `fill_rec` must store `i64` and `i32` fields individually rather
    // than issuing a whole-record `store %tz.record.Main.PaddedOut` that could clobber the tag.
    let fill_rec = body(&ir, "tz.fn.Main.fill_rec");
    assert!(
        !fill_rec.contains("store %tz.record.Main.PaddedOut "),
        "CopyOut::Record must preserve padding:\n{fill_rec}"
    );
    assert!(
        fill_rec.contains("getelementptr inbounds %tz.record.Main.PaddedOut"),
        "CopyOut::Record should emit field-wise GEP stores:\n{fill_rec}"
    );
    // `CopyOut::RecordArray` in `fill_arr` must also use field-wise stores on padded records.
    let fill_arr = body(&ir, "tz.fn.Main.fill_arr");
    assert!(
        !fill_arr.contains("store %tz.record.Main.PaddedArr "),
        "CopyOut::RecordArray must preserve padding:\n{fill_arr}"
    );
    assert!(
        fill_arr.contains("getelementptr inbounds %tz.record.Main.PaddedArr"),
        "CopyOut::RecordArray should emit field-wise GEP stores:\n{fill_arr}"
    );
}

#[test]
fn a_public_record_keeps_its_c_struct_in_declared_order() {
    for wasm in [false, true] {
        let ir = ir_for(RECORDS, wasm);
        // The C struct has the declared fields, each as the host sees it.
        assert!(
            ir.contains("%tz_record_4Main_5Mixed = type { i32, i64, i32, double }"),
            "{ir}"
        );
        // The wrapper reads the C fields in declared order and stores each at its position.
        let wrapper = body(&ir, "tz_count_of");
        assert_eq!(
            field_indices(wrapper, "getelementptr inbounds %tz_record_4Main_5Mixed"),
            [0, 1, 2, 3]
        );
        assert_eq!(
            field_indices(wrapper, "insertvalue %tz.record.Main.Mixed"),
            [2, 0, 3, 1]
        );
    }
}

#[test]
fn pm28_wasm64_uses_64bit_pointer_offsets_and_widened_bool_stores_zext_i8() {
    let source = r#"
union PtrPair { r } =
    | A of ref { r } i64 * ubyte
    | B of ref { r } i64 * i16u

record Flagged { flag: bool, x: i32 }
union MultiNullary = | M0 | M1 | M2 | M3 of Flagged

def mk_a { r } :: ref { r } i64 -> ubyte -> PtrPair { r }
fn mk_a p b = A (p, b)

def mk_b { r } :: ref { r } i64 -> i16u -> PtrPair { r }
fn mk_b p w = B (p, w)

def make_mn :: i64 -> MultiNullary
fn make_mn n = M3 (Flagged { flag: n > 0, x: n as i32 })

def mutate_mn :: ref mut Flagged -> bool -> unit
fn mutate_mn f b =
    deref f = Flagged { flag: b, x: 7i32 }

test "wasm64 pointer-bearing TagInPadding layout" =
    let x = 42
    let u1 = mk_a (ref x) 9uy
    let u2 = mk_b (ref x) 300i16u
    let r1 = match u1 with | A (p, b) -> deref p + (b as i64) | B (p, w) -> deref p + (w as i64)
    let r2 = match u2 with | A (p, b) -> deref p + (b as i64) | B (p, w) -> deref p + (w as i64)
    Test.is_true (r1 == 51 && r2 == 342)
"#;
    let module = analyze(source).unwrap();
    // On wasm64 (memory64=true), pointers are 8 bytes: `PtrPair` must use 16-byte storage
    // (`[2 x i64]`, tag at byte >= 10), never the wasm32 8-byte layout (`[2 x i32]`, tag at byte 6).
    let ir_wasm64 = tsuzuri::llvm::emit_test_runner_with(
        &module,
        &[0],
        tsuzuri::llvm::TestRunnerOptions {
            wasm: true,
            memory64: true,
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(
        type_body(&ir_wasm64, "tz.union.Main.PtrPair"),
        "{ [2 x i64] }",
        "wasm64 PtrPair must use 64-bit pointer storage:\n{ir_wasm64}"
    );
    let mk_a_64 = body(&ir_wasm64, "tz.fn.Main.mk_a");
    assert!(
        mk_a_64.contains("i64 10") && !mk_a_64.contains("i64 6"),
        "wasm64 PtrPair tag must sit at byte 10, not overwrite pointer byte 6:\n{mk_a_64}"
    );

    // On wasm32 (memory64=false), pointers are 4 bytes, so `PtrPair` packs into 8 bytes (`{ [2 x i32] }`).
    let ir_wasm32 = ir_for(source, true);
    assert_eq!(
        type_body(&ir_wasm32, "tz.union.Main.PtrPair"),
        "{ [2 x i32] }"
    );

    // Widened-bool niche construction (`make_mn`) and `ref mut` mutation (`mutate_mn`) must both
    // widen `i1` explicitly via `zext i1 ... to i8` (never `store %tz.record.Main.Flagged` or `store i1`).
    let ir_native = ir_for(source, false);
    let make_mn = body(&ir_native, "tz.fn.Main.make_mn");
    assert!(
        make_mn.contains("zext i1 ") && make_mn.contains(" to i8"),
        "widened-bool niche construction must zext i1 to i8:\n{make_mn}"
    );
    assert!(
        !make_mn.contains("store %tz.record.Main.Flagged "),
        "widened-bool niche construction must not store un-widened i1 record:\n{make_mn}"
    );
    let mutate_mn = body(&ir_native, "tz.fn.Main.mutate_mn");
    assert!(
        mutate_mn.contains("zext i1 ") && mutate_mn.contains("store i8 "),
        "ref mut mutation of bool-bearing record must zext i1 and store i8:\n{mutate_mn}"
    );
    assert!(
        !mutate_mn.contains("store i1 "),
        "ref mut mutation must not leave unspecified upper bits via store i1:\n{mutate_mn}"
    );
    let extern_bool_ir = ir_for(
        r#"
extern def c_write_bool :: ref mut bool -> unit

def call_c_write_bool :: ref mut Maybe<bool> -> unit
fn call_c_write_bool mb =
    match mb with
    | Maybe.Some b -> c_write_bool b
    | Maybe.None -> ()
"#,
        false,
    );
    let c_write = body(&extern_bool_ir, "tz.fn.Main.c_write_bool");
    assert!(
        c_write.contains("zext i1 ") && c_write.contains("store i8 "),
        "extern CopyOut::Scalar for ref mut bool must zext i1 and store i8:\n{c_write}"
    );
    assert!(
        !c_write.contains("store i1 "),
        "extern CopyOut::Scalar must not store i1 into Maybe<bool> payload:\n{c_write}"
    );
}

#[test]
fn four_byte_aggregate_parameter_avoids_direct_argument_store() {
    let source = r"
record Style { bold: bool, italic: bool, underline: bool, strike: bool }
def show :: ref Style -> i64 = \s -> if s.bold && s.underline && s.strike && !s.italic then 1 else 0
export def draw :: i64 -> i64 -> i64 -> i64 -> i64 -> i64 -> i64 -> i64 -> Style -> i64
fn draw a b c d e f g h style = a + b + c + d + e + f + g + h + show style
";
    for wasm in [false, true] {
        let ir = ir_for(source, wasm);
        let draw = body(&ir, "tz.fn.Main.draw");
        assert!(
            draw.contains(
                "select i1 true, %tz.record.Main.Style %arg8, %tz.record.Main.Style %arg8"
            ),
            "wasm={wasm}\n{draw}"
        );
        assert!(
            !draw
                .lines()
                .any(|line| { line.contains("store %tz.record.Main.Style %arg8, ptr ") }),
            "wasm={wasm}\n{draw}"
        );
    }
}

/// PM43 (FP-E17 / FP-E18 / FP-E19 / FP-K22):
/// 1. Direct SSA union construction/extraction for `Maybe<i64>` and `General` scalar unions
///    (`Result<i64, i32>`, `Result<f64, i16>`) emits zero temporary `alloca`s and zero `undef`.
/// 2. Single-pointer-word `General` unions (`union PtrOrInt`, `Result<Tree, i64>`) keep `[1 x ptr]`
///    on 64-bit targets and never emit `ptrtoint`/`inttoptr`.
/// 3. Extended niches compress `Maybe<Vec<T>>`, `Maybe<Maybe<Vec<T>>>`, `Maybe<List<T>>`,
///    `Maybe<ref [T]>`, `Maybe<dyn Display>`, and `Result<T, EmptyRecord>` across Native,
///    `wasm32`, `wasm64`, and `-g` DWARF.
#[test]
fn pm43_direct_ssa_union_ptr_provenance_and_extended_niches() {
    use tsuzuri::driver::{self, Target, TestOptions};
    use tsuzuri::llvm::TestRunnerOptions;
    use tsuzuri::trap::TrapSource;

    let ir_source = r#"
record NotFound { }
union Tree = Leaf | Node of Tree * i64 * Tree
union PtrOrInt {r} = Ptr of ref {r} i64 | Num of i64

def make_maybe :: i64 -> Maybe<i64> = \x -> Some x
def make_ok :: i64 -> Result<i64, i32> = \x -> Ok x
def make_err :: i32 -> Result<i64, i32> = \e -> Error e
def make_fp :: f64 -> Result<f64, i16> = \x -> Ok x
def make_ptr {r} :: ref {r} i64 -> PtrOrInt {r} = \p -> Ptr p
def make_tree_ok :: own Tree -> Result<Tree, i64> = \t -> Ok t
def make_tree_err :: i64 -> Result<Tree, i64> = \e -> Error e

def unwrap_res :: Result<i64, i32> -> i64 = \r ->
    match r with
    | Ok x -> x
    | Error e -> e as i64

def unwrap_ptr {r} :: PtrOrInt {r} -> i64 = \p ->
    match p with
    | Ptr r -> deref r
    | Num n -> n

def niches :: ref [i64] -> i64 = \xs ->
    let mv: Maybe<Vec<i64>> = Some (Vec.empty())
    let mmv: Maybe<Maybe<Vec<i64>>> = Some None
    let ml: Maybe<[|i64|]> = Some [|1, 2|]
    let mml: Maybe<Maybe<[|i64|]>> = None
    let ms: Maybe<ref [i64]> = Some xs
    let md: Maybe<dyn Display> = Some (Dyn.of 7i64)
    let rs: Result<string, NotFound> = Error (NotFound {})
    let rv: Result<Vec<i64>, NotFound> = Error (NotFound {})
    let rb: Result<bool, NotFound> = Ok true
    let a = match mv with | Some v -> Vec.len (ref v) | None -> -1
    let b = match mmv with | Some None -> 1 | _ -> 0
    let c = match ml with | Some l -> l.length | None -> 0
    let d = match mml with | None -> 1 | _ -> 0
    let e = match ms with | Some s -> s.length | None -> 0
    let f = match md with | Some _ -> 1 | None -> 0
    let g = match rs with | Ok t -> t.length | Error _ -> 1
    let h = match rv with | Ok v -> Vec.len (ref v) | Error _ -> 1
    let i = match rb with | Ok true -> 1 | _ -> 0
    a + b + c + d + e + f + g + h + i

test "keep functions reachable for wasm64" =
    let x = 7i64
    let _ = make_maybe x
    let _ = unwrap_res (make_ok x) + unwrap_res (make_err 1i32)
    let _ = make_fp 1.5
    let _ = unwrap_ptr (make_ptr (ref x))
    let _ = make_tree_ok Leaf
    let _ = make_tree_err 2
    let arr = [1i64, 2]
    assert (niches (ref arr) > 0)
"#;

    let module = analyze(ir_source).unwrap();
    let trap_sources = [TrapSource {
        path: "Main.tz",
        text: ir_source,
    }];
    for (wasm, memory64) in [(false, false), (true, false), (true, true)] {
        let ir = if memory64 {
            llvm::emit_test_runner_with(
                &module,
                &[0],
                TestRunnerOptions {
                    wasm: true,
                    memory64: true,
                    ..Default::default()
                },
            )
            .unwrap()
        } else {
            llvm::emit_test_runner_with(
                &module,
                &[0],
                TestRunnerOptions {
                    wasm,
                    debug: Some((&trap_sources, false)),
                    ..Default::default()
                },
            )
            .unwrap()
        };
        assert!(
            !ir.contains(" undef"),
            "wasm={wasm} memory64={memory64}: IR must not contain undef"
        );

        // FP-E17: direct SSA construction for Maybe<i64>, Result<i64, i32>, Result<f64, i16> with zero temp allocas.
        for name in ["make_maybe", "make_ok", "make_err", "make_fp"] {
            let fn_body = body(&ir, &format!("tz.fn.Main.{name}"));
            assert!(
                fn_body.contains("insertvalue "),
                "{name} wasm={wasm} memory64={memory64}\n{fn_body}"
            );
            assert!(
                !fn_body.contains(" = alloca %\"tz.union."),
                "{name} should not spill union to temp alloca (wasm={wasm} memory64={memory64}):\n{fn_body}"
            );
        }

        // FP-E18: no ptrtoint/inttoptr in pointer-holding union constructors/extractors;
        // 64-bit targets use `[1 x ptr]` for single-pointer-word General unions.
        for name in ["make_ptr", "make_tree_ok", "make_tree_err", "unwrap_ptr"] {
            let fn_body = body(&ir, &format!("tz.fn.Main.{name}"));
            assert!(
                !fn_body.contains("ptrtoint") && !fn_body.contains("inttoptr"),
                "{name} must preserve pointer provenance (wasm={wasm} memory64={memory64}):\n{fn_body}"
            );
        }
        if !wasm || memory64 {
            assert_eq!(
                type_body(&ir, "tz.union.Main.PtrOrInt"),
                "{ i8, [1 x ptr] }",
                "wasm={wasm} memory64={memory64}"
            );
            assert_eq!(
                type_body(&ir, "tz.union.Result.Result[Main.Tree,i64]"),
                "{ i8, [1 x ptr] }",
                "wasm={wasm} memory64={memory64}"
            );
            let make_ptr = body(&ir, "tz.fn.Main.make_ptr");
            assert!(
                !make_ptr.contains(" = alloca %\"tz.union."),
                "make_ptr should build [1 x ptr] directly in SSA:\n{make_ptr}"
            );
            let make_tree_ok = body(&ir, "tz.fn.Main.make_tree_ok");
            assert!(
                !make_tree_ok.contains(" = alloca %\"tz.union."),
                "make_tree_ok should build [1 x ptr] directly in SSA:\n{make_tree_ok}"
            );
        }

        // FP-E19 / FP-K22: extended niche unions emit zero outer union type definitions.
        for absent in [
            "tz.union.Maybe.Maybe[Vec.Vec[i64]]\"",
            "tz.union.Maybe.Maybe[Maybe.Maybe[Vec.Vec[i64]]]\"",
            "tz.union.Maybe.Maybe[list[i64]]\"",
            "tz.union.Maybe.Maybe[Maybe.Maybe[list[i64]]]\"",
            "tz.union.Maybe.Maybe[ref[array[i64]]]\"",
            "tz.union.Maybe.Maybe[dyn[Display]]\"",
            "tz.union.Result.Result[string,Main.NotFound]\"",
            "tz.union.Result.Result[Vec.Vec[i64],Main.NotFound]\"",
            "tz.union.Result.Result[bool,Main.NotFound]\"",
        ] {
            assert!(
                !ir.contains(absent),
                "expected niche layout without {absent} (wasm={wasm} memory64={memory64})"
            );
        }
    }

    // End-to-end runtime verification across Native & Wasm32 at -O0 and -O3.
    let runtime_source = r#"
record NotFound { }
union Tree = Leaf | Node of Tree * i64 * Tree
union PtrOrInt {r} = Ptr of ref {r} i64 | Num of i64

def make_res :: i64 -> Result<i64, i32> = \x -> if x >= 0 then Ok (x * 2) else Error (x as i32)
def make_fp :: bool -> Result<f64, i16> = \b -> if b then Ok 3.5 else Error (-7i16)
def read_ptr_or_int {r} :: PtrOrInt {r} -> i64 = \v ->
    match v with
    | Ptr p -> deref p
    | Num n -> n

test "PM43 direct SSA unions, pointer provenance, and extended niches run identically" =
    assert (match make_res 21 with | Ok v -> v == 42 | Error _ -> false)
    assert (match make_res (-5) with | Ok _ -> false | Error e -> e == (-5i32))
    assert (match make_fp true with | Ok f -> f == 3.5 | Error _ -> false)
    assert (match make_fp false with | Ok _ -> false | Error e -> e == (-7i16))

    let target = 99i64
    assert (read_ptr_or_int (Ptr (ref target)) == 99)
    assert (read_ptr_or_int (Num 123) == 123)

    let ok_tree: Result<Tree, i64> = Ok (Node (Leaf, 77, Leaf))
    let err_tree: Result<Tree, i64> = Error (-9)
    assert (match ok_tree with | Ok (Node (_, v, _)) -> v == 77 | _ -> false)
    assert (match err_tree with | Error e -> e == -9 | _ -> false)

    let mut mv: Maybe<Vec<i64>> = Some (Vec.empty())
    if let Some v = ref mut mv then Vec.push_mut 55 v
    assert (match mv with | Some v -> Vec.len (ref v) == 1 && v[0] == 55 | None -> false)
    let none_v: Maybe<Vec<i64>> = None
    assert (match none_v with | Some _ -> false | None -> true)
    let mmv1: Maybe<Maybe<Vec<i64>>> = Some None
    let mmv2: Maybe<Maybe<Vec<i64>>> = None
    assert (match mmv1 with | Some None -> true | _ -> false)
    assert (match mmv2 with | None -> true | _ -> false)

    let ml: Maybe<[|i64|]> = Some [|10, 20, 30|]
    let mml: Maybe<Maybe<[|i64|]>> = Some None
    assert (match ml with | Some xs -> xs.length == 3 && xs[0] == 10 | None -> false)
    assert (match mml with | Some None -> true | _ -> false)

    let arr = [4i64, 5, 6]
    let ms: Maybe<ref [i64]> = Some (ref arr)
    let ms_none: Maybe<ref [i64]> = None
    assert (match ms with | Some s -> s.length == 3 && s[2] == 6 | None -> false)
    assert (match ms_none with | Some _ -> false | None -> true)

    let md: Maybe<dyn Display> = Some (Dyn.of 123i64)
    let md_none: Maybe<dyn Display> = None
    assert (match md with | Some d -> Display.display (ref d) == "123" | None -> false)
    assert (match md_none with | Some _ -> false | None -> true)

    let rs_ok: Result<string, NotFound> = Ok "hi"
    let rs_err: Result<string, NotFound> = Error (NotFound {})
    let rv_err: Result<Vec<i64>, NotFound> = Error (NotFound {})
    let rb_ok: Result<bool, NotFound> = Ok false
    let rb_err: Result<bool, NotFound> = Error (NotFound {})
    assert (match rs_ok with | Ok s -> s == "hi" | Error _ -> false)
    assert (match rs_err with | Ok _ -> false | Error _ -> true)
    assert (match rv_err with | Ok _ -> false | Error _ -> true)
    assert (match rb_ok with | Ok b -> !b | Error _ -> false)
    assert (match rb_err with | Ok _ -> false | Error _ -> true)
"#;
    let runtime_module = analyze(runtime_source).unwrap();
    for target in [Target::Native, Target::Wasm32] {
        for optimization in [0, 3] {
            let report = driver::run_tests(
                &runtime_module,
                &TestOptions {
                    target,
                    optimization,
                    ..Default::default()
                },
            )
            .unwrap();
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
