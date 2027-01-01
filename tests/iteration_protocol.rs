use tsuzuri::{analyze, llvm};

#[test]
fn sequences_are_opaque_linear_values_with_owned_or_borrowed_elements() {
    for source in [
        "let sequence = Seq.once 42\nmatch Seq.next sequence with | (rest, Maybe.Some value) -> value | (_, Maybe.None) -> 0",
        "let sequence: Seq<i64> = Seq.empty()\nmatch Seq.next sequence with | (_, value) -> Maybe.is_none (&value)",
        "let text = \"borrowed\"\nlet sequence = Seq.once (ref text)\nmatch Seq.next sequence with | (_, Maybe.Some value) -> value.length | (_, Maybe.None) -> 0",
        "let sequence = Seq.once (Owned.function (\\() -> 42))\nmatch Seq.next sequence with | (_, Maybe.Some value) -> Owned.call (ref value) () | (_, Maybe.None) -> 0",
        "let sequence = Seq.defer (\\() -> (Seq.empty(), Maybe.Some 42))\nmatch Seq.next sequence with | (_, value) -> Maybe.get value",
    ] {
        let module = analyze(source).unwrap_or_else(|error| panic!("{source}\n{error:?}"));
        for wasm in [false, true] {
            llvm::emit_target(&module, llvm::Entry::Library, wasm).unwrap();
        }
    }
    for (source, code) in [
        (
            "let sequence = Seq.once 42\nlet first = Seq.next sequence\nSeq.next sequence",
            "E1012",
        ),
        ("let sequence = Seq.once 42\nsequence.head", "E1022"),
        (
            "fn bad() -> Seq<ref string> { let value = \"x\"; Seq.once (ref value) }",
            "E1013",
        ),
        (
            "let value = 1\nlet sequence = Seq.once (ref value)\ntzroutine { let _next = Seq.next sequence }\n0",
            "E1013",
        ),
    ] {
        assert_eq!(analyze(source).unwrap_err().code, code, "{source}");
    }
}

#[test]
fn sequence_loops_consume_state_and_preserve_existing_control_rules() {
    for source in [
        "let mut total = 0\nfor value in Seq.once 42 do total = total + value\ntotal",
        "let mut total = 0\nlet sequence: Seq<i64> = Seq.empty()\nfor value in sequence do total = total + value\ntotal",
        "let mut total = 0\nfor (text, value) in Seq.once (\"owned\", 37) do total = total + text.length + value\ntotal",
        "let text = \"borrowed\"\nlet mut total = 0\nfor value in Seq.once (ref text) do { total = total + value.length; continue }\ntotal",
        "for value in Seq.once \"owned\" do { assert (value.length == 5); break }",
        "let sequence = Seq.once 42\nlet Seq = 0\nlet mut total = Seq\nfor value in sequence do total = total + value\ntotal",
        // A local union named `Maybe` leaves the loop's generated `Maybe` patterns alone.
        "union Maybe = Some of i64\nlet mut total = 0\nfor value in Seq.once 42 do total = total + value\ntotal",
        "union Maybe = None\nlet mut total = 0\nfor value in Seq.once 42 do total = total + value\ntotal",
    ] {
        let module = analyze(source).unwrap_or_else(|error| panic!("{source}\n{error:?}"));
        for wasm in [false, true] {
            llvm::emit_target(&module, llvm::Entry::Library, wasm).unwrap();
        }
    }
    for (source, code) in [
        (
            "let sequence = Seq.once 1\nfor value in sequence do ()\nSeq.next sequence",
            "E1012",
        ),
        (
            "let text = \"outer\"\nlet mut value = ref text\nfor item in Seq.once \"inner\" do value = ref item\nvalue.length",
            "E1013",
        ),
        (
            "record Counter { finish: i64 }\nlet counter = Counter { finish: 1 }\nfor value in counter do ()",
            "E1005",
        ),
    ] {
        assert_eq!(analyze(source).unwrap_err().code, code, "{source}");
    }
    let direct =
        analyze("let mut total = 0\nfor value in [1, 2] do total = total + value\ntotal").unwrap();
    assert!(
        !llvm::emit(&direct, llvm::Entry::Console)
            .unwrap()
            .contains("@tz.fn.Seq.next")
    );
}

#[test]
fn lazy_combinators_and_explicit_iterators_preserve_loans() {
    for source in [
        "let sequence = Seq.unfold (\\value -> if value < 4 then Maybe.Some (value, value + 1) else Maybe.None) 0\nlet mapped = Seq.map (\\value -> value * 2) sequence\nlet filtered = Seq.filter (\\value -> deref value > 2) mapped\nlet values = Seq.to_array filtered\nArray.sum (&values)",
        "let strings = [\"a\", \"bc\"]\nlet mut total = 0\nfor value in Array.to_seqr (&strings) do total = total + value.length\ntotal",
        "let strings = [|\"a\", \"bc\"|]\nlet mut total = 0\nfor value in List.to_seqr (&strings) do total = total + value.length\ntotal",
        "let values = Vec.push \"owned\" (Vec.empty())\nlet mut total = 0\nfor value in Vec.iter (&values) do total = total + value.length\ntotal",
        "let map = Map.singleton \"key\" \"value\"\nlet mut total = 0\nfor (key, value) in Map.iter (&map) do total = total + key.length + value.length\ntotal",
        "let set = Set.singleton \"key\"\nlet mut total = 0\nfor key in Set.iter (&set) do total = total + key.length\ntotal",
        "let sequence = Seq.filter (\\value -> value.length > 0) (Seq.once \"value\")\nlet values = Seq.to_array sequence\nvalues[0].length",
    ] {
        let module = analyze(source).unwrap_or_else(|error| panic!("{source}\n{error:?}"));
        for wasm in [false, true] {
            llvm::emit_target(&module, llvm::Entry::Library, wasm).unwrap();
        }
    }
    for source in [
        "fn bad() -> Seq<ref string> { let values = [\"x\"]; Array.to_seqr (&values) }",
        "let values = [1]\nlet sequence = Array.to_seqr (&values)\ntzroutine { let _values = Seq.to_array sequence }\n0",
    ] {
        assert_eq!(analyze(source).unwrap_err().code, "E1013", "{source}");
    }
}

#[test]
fn bounds_expanded_sequence_loop_nesting() {
    let mut source = "()".to_owned();
    for _ in 0..24 {
        source = format!("for _value in Seq.once 1 do {{ {source} }}");
    }
    assert_eq!(analyze(&source).unwrap_err().code, "E1017");
}

#[test]
fn sequence_next_validates_custom_standard_library_layout() {
    let error = tsuzuri::analyze_modules_with_std(
        &[("Main.tz", "fn use_sequence(sequence: Seq<i64>) -> i64 { let _step = Seq.next sequence; 0 }")],
        &[
            ("std/Maybe.tc", "union Maybe<'a> = None | Some of ['a]\ndef Return :: 'a -> 'a\nfn Return value = value"),
            ("std/Seq.tz", "record Seq<'a> { head: Maybe<'a>, step: Maybe<unit -> (Seq<'a> * Maybe<'a>)> }"),
        ],
    ).unwrap_err();
    assert_eq!(error.code, "E1005");
}

#[test]
fn c19_value_iterators_run_native_and_wasm_with_zero_allocations() {
    use tsuzuri::driver::{Target, TestOptions, run_tests};

    let source = r#"record Counter {
    current: i64,
    finish: i64,
    step: i64
}

instance Iterator<Counter, i64> {
    fn next self =
        if self.current >= self.finish then Maybe.None
        else
            let v = self.current
            self.current = v + self.step
            Maybe.Some v
}

union Token { r } =
    | Word of ref { r } [ubyte]
    | Number of i64
    | Separator

record Lexer { r } {
    bytes: ref { r } [ubyte],
    pos: i64
}

instance Iterator<Lexer, Token> {
    fn next self =
        let bytes = self.bytes
        let n = bytes.length
        let mut p = self.pos
        while p < n && bytes[p] == 32ubyte do p += 1
        if p >= n then
            self.pos = n
            Maybe.None
        elif bytes[p] == 58ubyte then
            self.pos = p + 1
            Maybe.Some Token.Separator
        elif bytes[p] >= 48ubyte && bytes[p] <= 57ubyte then
            let mut v = 0
            while p < n && bytes[p] >= 48ubyte && bytes[p] <= 57ubyte do
                v = v * 10 + ((bytes[p] - 48ubyte) as i64)
                p += 1
            self.pos = p
            Maybe.Some (Token.Number v)
        else
            let start = p
            while p < n && bytes[p] != 32ubyte && bytes[p] != 58ubyte do p += 1
            self.pos = p
            if start >= 0 && p >= start && p <= n then
                Maybe.Some (Token.Word (ref bytes[start ..< p]))
            else Maybe.None
}

record DropCounter {
    remaining: i64,
    log: Arc<Atomic<i64>>
}

instance Drop<DropCounter> {
    fn drop self =
        let cell = Arc.get (ref self.log)
        let _ = Atomic.fetch_add cell 1
        ()
}

instance Iterator<DropCounter, i64> {
    fn next self =
        if self.remaining <= 0 then Maybe.None
        else
            let v = self.remaining
            self.remaining = v - 1
            Maybe.Some v
}

@no_alloc
def sum_counter :: own i64 -> own i64 -> i64
fn sum_counter finish step =
    let mut acc = 0
    for x in (Counter { current: 0, finish, step }) do
        acc = acc + x * (x + 1)
    acc

@no_alloc
def sum_while_ref :: own i64 -> own i64 -> i64
fn sum_while_ref finish step =
    let mut acc = 0
    let mut cur = 0
    while cur < finish do
        acc = acc + cur * (cur + 1)
        cur += step
    acc

@no_alloc
def scan_tokens_zero_alloc :: ref [ubyte] -> i64
fn scan_tokens_zero_alloc input =
    let mut word_bytes = 0
    let mut num_sum = 0
    let mut seps = 0
    for tok in (Lexer { bytes: input, pos: 0 }) do
        match tok with
        | Token.Word slice -> word_bytes += slice.length
        | Token.Number n -> num_sum += n
        | Token.Separator -> seps += 1
    word_bytes * 1000 + num_sum * 10 + seps

def sum_generic :: Iterator<'it, i64> => own 'it -> i64
fn sum_generic iter =
    let mut total = 0
    for v in iter do total += v
    total

test "1a: user Counter zero alloc" =
    let mark = Alloc.snapshot ()
    let got = sum_counter 250 3
    let want = sum_while_ref 250 3
    let used = Alloc.since mark
    Test.is_true (got == want && used.allocs == 0 && used.bytes == 0)

test "1b: A46 zero-copy Token Lexer zero alloc" =
    let raw = "host: 8080 path: 42 end"B
    let mark = Alloc.snapshot ()
    let lex_score = scan_tokens_zero_alloc (ref raw)
    let used = Alloc.since mark
    Test.is_true (lex_score == 92222 && used.allocs == 0 && used.bytes == 0)

@no_alloc
def sum_value_pipeline :: own i64 -> i64
fn sum_value_pipeline n =
    let mut total = 0
    let chained = Iter.chain (Iter.range 0 20) (Iter.range 20 n)
    let skipped = Iter.skip 2 chained
    let stepped = Iter.step_by 2 skipped
    let taken = Iter.take 6 stepped
    let zipped = Iter.zip (Iter.repeat_n 6 2) taken
    for (scale, v) in zipped do
        total += scale * v
    total

test "1c: value combinators pass @no_alloc and closure combinators allocate zero at runtime" =
    let mark0 = Alloc.snapshot ()
    let vp = sum_value_pipeline 40
    let used0 = Alloc.since mark0

    let mark1 = Alloc.snapshot ()
    let filtered = Iter.filter (\x -> deref x % 3 != 0) (Iter.step_by 2 (Iter.skip 2 (Iter.range 0 40)))
    let mapped = Iter.map (\x -> x * 5) filtered
    let direct_fn_sum = sum_generic (Iter.take 6 mapped)
    let used1 = Alloc.since mark1

    Test.is_true (
        vp == (2 + 4 + 6 + 8 + 10 + 12) * 2
            && used0.allocs == 0
            && used0.bytes == 0
            && direct_fn_sum == (2 + 4 + 8 + 10 + 14 + 16) * 5
            && used1.allocs == 0
            && used1.bytes == 0
    )

test "1d: enumerate + lines_bytes zero alloc" =
    let raw = "host: 8080 path: 42 end"B
    let mark = Alloc.snapshot ()
    let mut line_checksum = 0
    for (idx, line) in Iter.enumerate (Iter.lines_bytes (ref raw)) do
        line_checksum += (idx + 1) * line.length
    let used = Alloc.since mark
    Test.is_true (line_checksum == raw.length && used.allocs == 0 && used.bytes == 0)

test "extracted non-borrowed A46 union case from iterator does not retain buffer borrow" =
    let mut buf = [49ubyte, 50ubyte, 51ubyte]
    let mut extracted = 0
    for tok in (Lexer { bytes: ref buf, pos: 0 }) do
        match tok with
        | Token.Number n -> extracted = n
        | _ -> ()
    // Buffer can be mutated and replaced immediately after the loop ends.
    buf = [0ubyte]
    Test.is_true (extracted == 123 && buf.length == 1)

test "ref mut iterator partial consumption, break, continue, and single Drop on exit" =
    let http = "GET / HTTP/1.1\r\nHost: example.com\r\n\r\nbody-1\nbody-2\n"B
    let mark = Alloc.snapshot ()
    let mut lines = Iter.lines_bytes (ref http)
    let mut header_count = 0
    for line in ref mut lines do
        if line.length == 0 then break
        header_count += 1
    let mut body_bytes = 0
    for line in ref mut lines do
        body_bytes += line.length
    let used = Alloc.since mark

    let log = Arc.new (Atomic.create 0)
    let mut seen = 0
    for v in (DropCounter { remaining: 5, log: Arc.share (ref log) }) do
        if v == 4 then continue
        seen += v
        if v == 2 then break
    let drops_after_break = Atomic.load (Arc.get (ref log))
    for _ in (DropCounter { remaining: 2, log: Arc.share (ref log) }) do ()
    let drops_after_full = Atomic.load (Arc.get (ref log))

    // Non-Copy owned string elements with continue and break drop cleanly without leaks.
    let mut words = Vec.of_array ["alpha", "skip", "beta", "stop", "unused"]
    let mut joined = ""
    for w in Iter.drain_back (ref mut words) do
        if w == "unused" then continue
        if w == "skip" then break
        joined = joined + w

    Test.is_true (
        header_count == 2
            && body_bytes == 12
            && used.allocs == 0
            && used.bytes == 0
            && seen == 5 + 3 + 2
            && drops_after_break == 1
            && drops_after_full == 2
            && joined == "stopbeta"
            && Vec.len (ref words) == 1
    )

def check_line_lens :: ref [ubyte] -> ref utf8string -> ref string -> ref [i64] -> bool = \b u s expected_lens ->
    let mut lb: Vec<i64> = Vec.empty()
    for l in Iter.lines_bytes b do Vec.push_mut l.length (ref mut lb)
    let mut lu: Vec<i64> = Vec.empty()
    for l in Iter.lines_utf8 u do Vec.push_mut l.length (ref mut lu)
    let mut lr: Vec<i64> = Vec.empty()
    for (first, last) in Iter.lines_ranges s do Vec.push_mut (last - first) (ref mut lr)
    Vec.to_array lb == deref expected_lens
        && Vec.to_array lu == deref expected_lens
        && Vec.to_array lr == deref expected_lens

test "Iter text/byte boundary cases and Regex.*_iter zero-allocation parity" =
    let empty_b: [ubyte] = []
    let lf_only = "\n"B
    let crlf_multi = "a\r\n\r\nbc\r\n"B
    let c0 = Iter.count (Iter.lines_bytes (ref empty_b))
    let c1 = Iter.count (Iter.lines_bytes (ref lf_only))
    let mut lens: Vec<i64> = Vec.with_cap 4
    for l in Iter.lines_bytes (ref crlf_multi) do Vec.push_mut l.length (ref mut lens)

    // GC49: trailing '\r' without following '\n' is preserved by all three line iterators.
    let cr_only_b = "\r"B
    let cr_only_u = u8"\r"
    let cr_only_s = "\r"
    let ab_cr_b = "ab\r"B
    let ab_cr_u = u8"ab\r"
    let ab_cr_s = "ab\r"
    let a_lf_b_cr_b = "a\nb\r"B
    let a_lf_b_cr_u = u8"a\nb\r"
    let a_lf_b_cr_s = "a\nb\r"
    let a_lf_cr_b = "a\n\r"B
    let a_lf_cr_u = u8"a\n\r"
    let a_lf_cr_s = "a\n\r"
    let a_crcr_b = "a\r\r"B
    let a_crcr_u = u8"a\r\r"
    let a_crcr_s = "a\r\r"
    let ab_crlf_b = "ab\r\n"B
    let ab_crlf_u = u8"ab\r\n"
    let ab_crlf_s = "ab\r\n"
    let a_cr_crlf_b = "a\r\r\n"B
    let a_cr_crlf_u = u8"a\r\r\n"
    let a_cr_crlf_s = "a\r\r\n"
    let a_cr_b_b = "a\rb"B
    let a_cr_b_u = u8"a\rb"
    let a_cr_b_s = "a\rb"
    let empty_u = u8""
    let empty_s = ""
    let empty_lens: [i64] = []
    let cr_lines_ok =
        check_line_lens (ref cr_only_b) (ref cr_only_u) (ref cr_only_s) (ref [1])
            && check_line_lens (ref ab_cr_b) (ref ab_cr_u) (ref ab_cr_s) (ref [3])
            && check_line_lens (ref a_lf_b_cr_b) (ref a_lf_b_cr_u) (ref a_lf_b_cr_s) (ref [1, 2])
            && check_line_lens (ref a_lf_cr_b) (ref a_lf_cr_u) (ref a_lf_cr_s) (ref [1, 1])
            && check_line_lens (ref a_crcr_b) (ref a_crcr_u) (ref a_crcr_s) (ref [3])
            && check_line_lens (ref ab_crlf_b) (ref ab_crlf_u) (ref ab_crlf_s) (ref [2])
            && check_line_lens (ref a_cr_crlf_b) (ref a_cr_crlf_u) (ref a_cr_crlf_s) (ref [2])
            && check_line_lens (ref a_cr_b_b) (ref a_cr_b_u) (ref a_cr_b_s) (ref [3])
            && check_line_lens (ref empty_b) (ref empty_u) (ref empty_s) (ref empty_lens)

    let jp = u8"吾輩は猫である。名前はまだ無い。"
    let scalar_count = Iter.count (Iter.chars_utf8 (ref jp))

    let re = Regex.compile "\\bHolmes\\b" |> Result.get
    let hay = "Sherlock Holmes met Mycroft Holmes and Holmes again."B
    let expected = Regex.find_all_bytes (ref re) (ref hay)

    let mark = Alloc.snapshot ()
    let mut iter_count = 0
    let mut span_checksum = 0
    for (a, b) in Regex.find_bytes_iter (ref re) (ref hay) do
        let (ea, eb) = expected[iter_count]
        assert (a == ea && b == eb)
        iter_count += 1
        span_checksum += a * 100 + b
    let used = Alloc.since mark

    let re_jp = Regex.compile "猫|名前" |> Result.get
    let jp_all = Regex.find_all_utf8 (ref re_jp) (ref jp)
    let jp_iter = Iter.to_array (Regex.find_utf8_iter (ref re_jp) (ref jp))

    let re_empty = Regex.compile "a*" |> Result.get
    let s_empty = "aba"
    let u16_all = Regex.find_all (ref re_empty) (ref s_empty)
    let u16_iter = Iter.to_array (Regex.find_iter (ref re_empty) (ref s_empty))

    Test.is_true (
        c0 == 0
            && c1 == 1
            && Vec.to_array lens == [1, 0, 2]
            && cr_lines_ok
            && scalar_count == Utf8String.count_chars (ref jp)
            && iter_count == expected.length
            && span_checksum > 0
            && used.allocs == 0
            && used.bytes == 0
            && jp_all == jp_iter
            && u16_all == u16_iter
    )
"#;

    let module = tsuzuri::analyze_with_edition(source, tsuzuri::syntax::Edition::LATEST)
        .unwrap_or_else(|error| panic!("{error:?}"));
    for (target, optimization) in [
        (Target::Native, 0),
        (Target::Native, 3),
        (Target::Wasm32, 0),
        (Target::Wasm32, 3),
    ] {
        let report = run_tests(
            &module,
            &TestOptions {
                target,
                optimization,
                ..Default::default()
            },
        )
        .unwrap_or_else(|error| {
            panic!(
                "{target:?} -O{optimization}: {}: {}",
                error.code, error.message
            )
        });
        assert_eq!(report.results.len(), 7);
        for res in &report.results {
            assert!(
                res.failure.is_none(),
                "{target:?} -O{optimization} '{}': {:?}\n{}",
                res.case.name,
                res.failure,
                res.output
            );
        }
    }
}

#[test]
fn c19_direct_calls_ir_determinism_shadowing_and_unchanged_builtin_for_ir() {
    // 1. Direct monomorphized instance call, zero closures, zero allocations, entry-only allocas, deterministic IR.
    let iter_src = r#"record Counter { current: i64, finish: i64 }
instance Iterator<Counter, i64> {
    fn next self =
        if self.current >= self.finish then Maybe.None
        else
            let v = self.current
            deref self = Counter { current: v + 1, finish: self.finish }
            Maybe.Some v
}
@no_alloc
export def total :: i64 -> i64
fn total n =
    let mut s = 0
    for x in (Counter { current: 0, finish: n }) do s += x
    s
"#;
    let iter_mod = analyze(iter_src).unwrap_or_else(|error| panic!("{error:?}"));
    for wasm in [false, true] {
        let ir1 = llvm::emit_target(&iter_mod, llvm::Entry::Library, wasm).unwrap();
        let ir2 = llvm::emit_target(&iter_mod, llvm::Entry::Library, wasm).unwrap();
        assert_eq!(ir1, ir2, "IR must be deterministic (wasm={wasm})");
        assert!(
            ir1.contains(".next("),
            "expected direct monomorphized next call in IR:\n{ir1}"
        );
        assert!(
            !ir1.contains("@tz.fn.Seq.next") && !ir1.contains("@tz.alloc"),
            "value iterator loop must not call Seq.next or allocate:\n{ir1}"
        );
    }

    // 2. Built-in array, list, string, range, and Seq `for` loops emit 100% identical IR even when Iterator instances exist.
    let builtin_loops = r#"export def run :: ref [i64] -> ref string -> i64
fn run xs s =
    let mut acc = 0
    let ls = [|1, 2, 3|]
    for x in xs do acc += x
    for y in ls do acc += y
    for c in s do acc += c as i64
    for i in 0 ..< 10 do acc += i
    for z in Seq.once 5 do acc += z
    acc
"#;
    let mod_plain = tsuzuri::analyze_modules(&[("Main.tz", builtin_loops)]).unwrap();
    assert!(
        tsuzuri::stdlib::sources_for([builtin_loops])
            .iter()
            .all(|(path, _)| *path != "std/Iter.tz")
    );
    for wasm in [false, true] {
        let ir_plain = llvm::emit_target(&mod_plain, llvm::Entry::Library, wasm).unwrap();
        assert_eq!(
            ir_plain,
            llvm::emit_target(&mod_plain, llvm::Entry::Library, wasm).unwrap()
        );
        assert!(!ir_plain.contains("$iterator_"));
        assert!(!ir_plain.contains("Iter."));
        assert!(ir_plain.contains("tz.record.Seq.Seq"));
    }

    // 3. Local shadowing of `Iterator` or `Maybe` does not interfere with `for ... in` expansion, and `@` constraint line syntax works.
    for source in [
        "record C { n: i64 }\ninstance Iterator<C, i64> { fn next self = if self.n <= 0 then Maybe.None else { deref self = C { n: self.n - 1 }; Maybe.Some self.n } }\nlet Iterator = 10\nlet mut s = Iterator\nfor v in (C { n: 3 }) do s += v\ns",
        "union Maybe = Some of i64 | None\nlet mut s = 0\nfor v in Iter.range 0 4 do s += v\ns",
        "record C { n: i64 }\ninstance Iterator<C, i64> { fn next self = if self.n <= 0 then Maybe.None else { deref self = C { n: self.n - 1 }; Maybe.Some self.n } }\ndef count_via_line :: 'it -> i64\n    @'it : Iterator<i64>\nfn count_via_line it = { let mut c = 0; for x in it do c += x; c }\ncount_via_line (C { n: 4 })",
    ] {
        let m = analyze(source).unwrap_or_else(|error| panic!("{source}\n{error:?}"));
        for wasm in [false, true] {
            llvm::emit_target(&m, llvm::Entry::Library, wasm).unwrap();
        }
    }
}

#[test]
fn c19_rejects_invalid_iterator_instances_constraints_and_effects() {
    for (source, code) in [
        // Built-in / collection / Seq / bare variable / reference overrides are E1016.
        (
            "instance Iterator<[i64], i64> { fn next _s = Maybe.None }\n0",
            "E1016",
        ),
        (
            "instance Iterator<Vec<i64>, i64> { fn next _s = Maybe.None }\n0",
            "E1016",
        ),
        (
            "instance Iterator<Seq<i64>, i64> { fn next _s = Maybe.None }\n0",
            "E1016",
        ),
        (
            "instance Iterator<string, i16u> { fn next _s = Maybe.None }\n0",
            "E1016",
        ),
        (
            "instance Iterator<i64, i64> { fn next _s = Maybe.None }\n0",
            "E1016",
        ),
        (
            "instance Iterator<'a, 'a> { fn next _s = Maybe.None }\n0",
            "E1016",
        ),
        (
            "record C { n: i64 }\ninstance Iterator<ref mut C, i64> { fn next _s = Maybe.None }\n0",
            "E1016",
        ),
        // Overlapping `Self` heads with different `Item` types are E1016.
        (
            "record C { n: i64 }\ninstance Iterator<C, i64> { fn next _s = Maybe.None }\ninstance Iterator<C, bool> { fn next _s = Maybe.None }\n0",
            "E1016",
        ),
        (
            "record W<'a> { v: 'a }\ninstance Iterator<W<'a>, i64> { fn next _s = Maybe.None }\ninstance Iterator<W<i64>, bool> { fn next _s = Maybe.None }\n0",
            "E1016",
        ),
        // Orphan instance on std type is E1016.
        (
            "instance Iterator<Maybe<i64>, i64> { fn next _s = Maybe.None }\n0",
            "E1016",
        ),
        // Missing or unknown method is E1016.
        (
            "record C { n: i64 }\ninstance Iterator<C, i64> {}\n0",
            "E1016",
        ),
        (
            "record C { n: i64 }\ninstance Iterator<C, i64> { fn step _s = Maybe.None }\n0",
            "E1016",
        ),
        // Wrong type-argument count on instance or constraint is E0002 (parser syntax diagnostic).
        (
            "record C { n: i64 }\ninstance Iterator<C> { fn next _s = Maybe.None }\n0",
            "E0002",
        ),
        (
            "record C { n: i64 }\ninstance Iterator<C, i64, bool> { fn next _s = Maybe.None }\n0",
            "E0002",
        ),
        (
            "def f :: Iterator<'it> => 'it -> i64 = \\_ -> 0\n0",
            "E0002",
        ),
        // Undetermined item variable in instance is E1027; absent iterator variable in function signature is E1015.
        (
            "record C { n: i64 }\ninstance Iterator<C, 'a> { fn next _s = Maybe.None }\n0",
            "E1027",
        ),
        (
            "def bad :: Iterator<'it, 'a> => i64 -> i64 = \\x -> x\n0",
            "E1015",
        ),
        // `dyn Iterator` is rejected with E1028.
        ("def bad :: dyn Iterator -> i64 = \\_ -> 0\n0", "E1028"),
        // Shared reference `ref C` cannot be iterated in `for ... in` (E1005).
        (
            "record C { n: i64 }\ninstance Iterator<C, i64> { fn next _s = Maybe.None }\nlet c = C { n: 1 }\nfor _x in ref c do ()",
            "E1005",
        ),
        // Unconstrained type variable in `for ... in` or `Iterator.next` is E1005.
        (
            "def bad :: own 'it -> i64\nfn bad it = { for _x in it do (); 0 }\n0",
            "E1005",
        ),
        (
            "def bad :: ref mut 'it -> i64\nfn bad it = { let _ = Iterator.next it; 0 }\n0",
            "E1005",
        ),
    ] {
        let err = analyze(source).expect_err(source);
        assert_eq!(err.code, code, "{source}\n{}: {}", err.code, err.message);
    }

    // A20 `diverge` effect: an arbitrary user `Iterator` loop may be infinite, so `@terminates` rejects it.
    let diverge_src = "record Inf { v: i64 }\ninstance Iterator<Inf, i64> { fn next s = Maybe.Some s.v }\n@terminates\ndef bad :: unit -> i64 = \\() -> { for _ in (Inf { v: 1 }) do (); 0 }\n0";
    assert!(
        analyze(diverge_src).is_err(),
        "@terminates must reject unbounded Iterator loop"
    );
}

#[test]
fn pr55_iter_pipeline_map_filter_map_fold_zero_callback_alloc() {
    use tsuzuri::driver::{Target, TestOptions, run_tests};

    let ir_source = r#"
def pipeline :: ref [i64] -> [i64] -> i64 -> i64 -> i64
fn pipeline xs big bias limit =
    let total =
        Iter.slice xs
        |> Iter.map (\(x: ref i64) -> (deref x) + big[0] + bias)
        |> Iter.filter_map (\x -> if x > limit + big[1] then Maybe.Some (x * 2) else Maybe.None)
        |> Iter.fold (\acc x -> acc + x + big[2]) 0
    total + big.length
"#;
    let ir_module = analyze(ir_source).unwrap();
    for wasm in [false, true] {
        let ir = llvm::emit_target(&ir_module, llvm::Entry::Library, wasm).unwrap();
        assert_eq!(
            ir,
            llvm::emit_target(&ir_module, llvm::Entry::Library, wasm).unwrap(),
            "deterministic IR (wasm={wasm})"
        );
        let mut visited = std::collections::BTreeSet::new();
        let mut pending = vec!["tz.fn.Main.pipeline".to_owned()];
        while let Some(name) = pending.pop() {
            if !visited.insert(name.clone()) {
                continue;
            }
            let Some(block) = ir.split("\n\n").find(|blk| {
                blk.starts_with("define ")
                    && blk.lines().next().unwrap().contains(&format!("@{name}("))
            }) else {
                continue;
            };
            for line in block.lines().filter(|line| line.contains("call ")) {
                let (_, call) = line.split_once("call ").unwrap();
                let callee = call.split_once('(').map_or(call, |(c, _)| c);
                let (_, target) = callee
                    .split_once('@')
                    .unwrap_or_else(|| panic!("wasm={wasm} {name}: indirect call: {line}"));
                assert_ne!(target, "tz.alloc", "wasm={wasm} {name}: {line}");
                assert_ne!(target, "tz.closure.clone", "wasm={wasm} {name}: {line}");
                assert!(
                    !target.starts_with("tz.apply."),
                    "wasm={wasm} {name}: {line}"
                );
                if target.starts_with("tz.") && target != "tz.closure.drop" {
                    pending.push(target.to_owned());
                }
            }
        }
    }

    let exec_source = r#"
record OwnedCount {
    label: string,
    remaining: i64
}

instance Iterator<OwnedCount, i64> {
    fn next self =
        if self.remaining <= 0 then Maybe.None
        else
            let n = self.label.length
            let next_rem = self.remaining - 1
            let copy = String.repeat 1 (ref self.label)
            deref self = OwnedCount { label: copy, remaining: next_rem }
            Maybe.Some n
}

test "iter slice map filter_map fold pipeline produces exact result" =
    let xs = [1, 2, 3, 4, 5]
    let big = [10, 12, 100]
    let total =
        Iter.slice (ref xs)
        |> Iter.map (\(x: ref i64) -> (deref x) + big[0] + 1)
        |> Iter.filter_map (\x -> if x > 2 + big[1] then Maybe.Some (x * 2) else Maybe.None)
        |> Iter.fold (\acc x -> acc + x + big[2]) 0
    // mapped: 12, 13, 14, 15, 16; >14 => 15, 16 => doubled: 30, 32 => +100 each => 262
    assert (total == 262)
    assert (big[0] == 10 && big[1] == 12 && big[2] == 100)

test "iter map over owned-element iterator preserves drops" =
    let label = "hel" + "lo"
    let bias = [1, 2, 3]
    let total =
        OwnedCount { label, remaining: 2 }
        |> Iter.map (\(n: i64) -> n + bias[2])
        |> Iter.fold (\acc n -> acc + n + bias[0]) 0
    // 2 iterations of (5 + 3 + 1) = 18
    assert (total == 18)
    assert (bias[0] == 1)
"#;
    let exec_module = analyze(exec_source).unwrap();
    for target in [Target::Native, Target::Wasm32] {
        for optimization in [0, 3] {
            let report = run_tests(
                &exec_module,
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

/// PR60: `Iter.split_byte` covers empty, no-delimiter, leading/trailing/consecutive delimiters,
/// and SIMD 15/16/17/31/32/33/64-byte boundaries with zero heap allocations through `Iter.fold`.
#[test]
fn pr60_iter_split_byte_boundaries_and_zero_alloc_fold() {
    let source = r#"private def field_lens :: own ubyte -> ref [ubyte] -> [i64]
fn field_lens sep raw =
    Iter.split_byte sep raw
    |> Iter.fold (\acc part -> Vec.push_owned (Array.len part) acc) (Vec.empty())
    |> Vec.to_array

test "Iter.split_byte handles empty no-delim leading trailing and consecutive delimiters" =
    let empty: [ubyte] = []
    let nodelim = "abcdef"B
    let leading = ",abc"B
    let trailing = "abc,"B
    let both = ",a,"B
    let consec = "a,,b,,,c"B
    let only_seps = ",,,"B
    Test.is_true (
        field_lens ','B (ref empty) == [0]
        && field_lens ','B (ref nodelim) == [6]
        && field_lens ','B (ref leading) == [0, 3]
        && field_lens ','B (ref trailing) == [3, 0]
        && field_lens ','B (ref both) == [0, 1, 0]
        && field_lens ','B (ref consec) == [1, 0, 1, 0, 0, 1]
        && field_lens ','B (ref only_seps) == [0, 0, 0, 0]
    )

@no_alloc
private def split_byte_stats :: own ubyte -> ref [ubyte] -> (i64 * i64 * i64 * i64)
fn split_byte_stats sep raw =
    let mut c = 0
    let mut tot = 0
    let mut l0 = -1
    let mut l1 = -1
    for part in Iter.split_byte sep raw do
        let plen = Array.len part
        if c == 0 then l0 = plen
        elif c == 1 then l1 = plen
        c += 1
        tot += plen
    (c, tot, l0, l1)

test "Iter.split_byte handles SIMD 15 16 17 31 32 33 64 byte boundaries with 0 alloc and Iter.fold parity" =
    let mut ok = true
    for n in [15, 16, 17, 31, 32, 33, 64] do
        for pos in [0, n / 2, n - 1] do
            let buf = new [ubyte](n, \i -> if i == pos then ','B else 'x'B)
            let snap = Alloc.snapshot ()
            let (cnt, total_bytes, first_len, second_len) = split_byte_stats ','B (ref buf)
            let used = Alloc.since snap
            let (fcnt, ftot, fl0, fl1) =
                Iter.split_byte ','B (ref buf)
                |> Iter.fold (\st part ->
                    let (c, tot, l0, l1) = st
                    let plen = Array.len part
                    let nl0 = if c == 0 then plen else l0
                    let nl1 = if c == 1 then plen else l1
                    (c + 1, tot + plen, nl0, nl1)) (0, 0, -1, -1)
            ok = ok
                && used.allocs == 0 && used.reallocs == 0 && used.frees == 0
                && cnt == 2
                && total_bytes == n - 1
                && first_len == pos
                && second_len == n - 1 - pos
                && fcnt == cnt && ftot == total_bytes && fl0 == first_len && fl1 == second_len
    Test.is_true ok
"#;
    let module =
        analyze(source).unwrap_or_else(|error| panic!("{}: {}", error.code, error.message));
    for target in [
        tsuzuri::driver::Target::Native,
        tsuzuri::driver::Target::Wasm32,
    ] {
        for optimization in [0, 3] {
            let report = tsuzuri::driver::run_tests(
                &module,
                &tsuzuri::driver::TestOptions {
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

/// Runs every `test` of `source` natively and on wasm32 at `-O0` and `-O3`, and expects `count` of
/// them, all passing.
fn run_native_and_wasm(source: &str, count: usize) {
    use tsuzuri::driver::{Target, TestOptions, run_tests};

    let module = tsuzuri::analyze_with_edition(source, tsuzuri::syntax::Edition::LATEST)
        .unwrap_or_else(|error| panic!("{}: {}", error.code, error.message));
    for (target, optimization) in [
        (Target::Native, 0),
        (Target::Native, 3),
        (Target::Wasm32, 0),
        (Target::Wasm32, 3),
    ] {
        let report = run_tests(
            &module,
            &TestOptions {
                target,
                optimization,
                ..Default::default()
            },
        )
        .unwrap_or_else(|error| {
            panic!(
                "{target:?} -O{optimization}: {}: {}",
                error.code, error.message
            )
        });
        assert_eq!(report.results.len(), count, "{target:?} -O{optimization}");
        for result in &report.results {
            assert!(
                result.failure.is_none(),
                "{target:?} -O{optimization} '{}': {:?}\n{}",
                result.case.name,
                result.failure,
                result.output
            );
        }
    }
}

/// GA27 Phase 1: `Iter.filter` and `Iter.filter_map` keep no element across the next step, so they
/// run over iterators that lend references (`Iter.slice`, lines) and over lending iterators. The
/// expected values are computed by hand.
#[test]
fn ga27_filter_over_reference_items_runs_native_and_wasm() {
    let source = r#"record Lend {
    buf: [i64; 2],
    count: i64
}

instance Iterator<Lend, ref i64> {
    fn next self =
        if self.count <= 0 then Maybe.None
        else
            self.count -= 1
            self.buf[0] = self.buf[0] + 100
            Maybe.Some (ref self.buf[0])
}

record Tracked {
    value: i64,
    log: Arc<Atomic<i64>>
}

// Each drop of the element with value v adds 8^(v - 1): every octal digit counts the drops of one element.
instance Drop<Tracked> {
    fn drop self =
        let cell = Arc.get (ref self.log)
        let _ = Atomic.fetch_add cell (1 <<< (3 * (self.value - 1)))
        ()
}

record TrackedIter {
    remaining: i64,
    log: Arc<Atomic<i64>>
}

instance Iterator<TrackedIter, Tracked> {
    fn next self =
        if self.remaining <= 0 then Maybe.None
        else
            let v = self.remaining
            self.remaining = v - 1
            Maybe.Some (Tracked { value: v, log: Arc.share (ref self.log) })
}

def word_step :: ref mut i64 -> Maybe<string> = \k ->
    let n = deref k
    if n > 6 then Maybe.None
    else
        deref k = n + 1
        Maybe.Some (if n % 2 == 0 then $"n{n}0" else $"n{n}1")

test "filter over slice items: count, fold and for" =
    let xs = [1, 2, 3, 4]
    let counted = Iter.count (Iter.filter (\v -> deref (deref v) > 1) (Iter.slice (ref xs)))
    let evens = Iter.fold (\acc v -> acc + deref v) 0 (Iter.filter (\v -> ((deref (deref v)) & 1) == 0) (Iter.slice (ref xs)))
    let mut total = 0
    for x in Iter.filter (\v -> deref (deref v) > 1) (Iter.slice (ref xs)) do total += deref x
    let all = Iter.count (Iter.filter (\_v -> true) (Iter.slice (ref xs)))
    Test.is_true (counted == 3 && evens == 6 && total == 9 && all == 4)

test "filter_map returning references, and map to values after filter" =
    let xs = [1, 2, 3, 4]
    let counted = Iter.count (Iter.filter_map (\v -> if deref v > 1 then Maybe.Some v else Maybe.None) (Iter.slice (ref xs)))
    let summed = Iter.fold (\acc v -> acc + deref v) 0 (Iter.filter_map (\v -> if deref v > 1 then Maybe.Some v else Maybe.None) (Iter.slice (ref xs)))
    let tens = Iter.to_array (Iter.map (\v -> deref v * 10) (Iter.filter (\v -> deref (deref v) > 1) (Iter.slice (ref xs))))
    Test.is_true (counted == 3 && summed == 9 && tens == [20, 30, 40])

test "filter over lines, stacked filters, and filter between skip and take" =
    let hay = "a\nbb\nccc"B
    let long_lines = Iter.fold (\acc l -> acc + l.length) 0 (Iter.filter (\l -> (deref l).length > 1) (Iter.lines_bytes (ref hay)))
    let ys = [1, 2, 3, 4, 5, 6]
    let stacked = Iter.fold (\acc v -> acc + deref v) 0 (Iter.filter (\v -> (deref (deref v)) % 2 == 0) (Iter.filter (\v -> deref (deref v) > 2) (Iter.slice (ref ys))))
    let windowed = Iter.fold (\acc v -> acc + deref v) 0 (Iter.take 2 (Iter.filter (\v -> (deref (deref v)) % 2 == 0) (Iter.skip 1 (Iter.slice (ref ys)))))
    Test.is_true (long_lines == 5 && stacked == 10 && windowed == 6)

test "filter that selects nothing" =
    let empty: [i64] = []
    let odd = [1, 3, 5]
    let none_empty = Iter.count (Iter.filter (\v -> (deref (deref v)) % 2 == 0) (Iter.slice (ref empty)))
    let none_odd = Iter.count (Iter.filter (\v -> (deref (deref v)) % 2 == 0) (Iter.slice (ref odd)))
    Test.is_true (none_empty == 0 && none_odd == 0)

test "filter over a lending iterator" =
    let counted = Iter.count (Iter.filter (\(v: ref (ref i64)) -> deref (deref v) > 150) (Lend { buf: [1, 0], count: 3 }))
    let mut total = 0
    for v in Iter.filter (\(v: ref (ref i64)) -> deref (deref v) > 150) (Lend { buf: [1, 0], count: 3 }) do total += deref v
    Test.is_true (counted == 2 && total == 502)

test "filter over owned strings" =
    let kept = Iter.to_array (Iter.filter (\(w: ref string) -> String.has_sfx "0" w) (Iter.unfold word_step 1))
    Test.is_true (kept == ["n20", "n40", "n60"])

test "filter drops every element once" =
    let log = Arc.new (Atomic.create 0)
    let source = TrackedIter { remaining: 6, log: Arc.share (ref log) }
    let kept = Iter.count (Iter.filter (\(t: ref Tracked) -> t.value % 2 == 0) source)
    let drops = Atomic.load (Arc.get (ref log))
    Test.is_true (kept == 3 && drops == 1 + 8 + 64 + 512 + 4096 + 32768)

test "filter over slice items allocates nothing" =
    let xs = [1, 2, 3, 4]
    let mark = Alloc.snapshot ()
    let summed = Iter.fold (\acc v -> acc + deref v) 0 (Iter.filter (\v -> deref (deref v) > 1) (Iter.slice (ref xs)))
    let used = Alloc.since mark
    Test.is_true (summed == 9 && used.allocs == 0 && used.bytes == 0)
"#;
    run_native_and_wasm(source, 8);
}

/// GA27 Phase 2: the result of `next` under the region contract `{ a r }`, called through a reference
/// parameter (the `self.inner` of an adapter, the parameter of `Iter.next` or of a generic function),
/// holds the borrows of the iterator's source, not the exclusive reborrow of the iterator. The
/// expected values are computed by hand (`xs` is `[1, 2, 3, 4]`).
#[test]
fn ga27_adapters_over_borrowing_iterators_keep_reference_items() {
    let source = r#"record Wrap<'it> {
    inner: 'it
}

def two_w :: Iterator<'it, 'a> => ref mut Wrap<'it> -> Maybe<('a * 'a)> = \w ->
    let a = Iterator.next (ref mut w.inner)
    let b = Iterator.next (ref mut w.inner)
    match (a, b) with
    | (Maybe.Some x, Maybe.Some y) -> Maybe.Some (x, y)
    | _ -> Maybe.None

test "last keeps the slice element through take, skip, chain, map, filter and step_by" =
    let xs = [1, 2, 3, 4]
    let took = match Iter.last (Iter.take 3 (Iter.slice (ref xs))) with | Maybe.Some v -> deref v | Maybe.None -> 0
    let skipped = match Iter.last (Iter.skip 1 (Iter.slice (ref xs))) with | Maybe.Some v -> deref v | Maybe.None -> 0
    let chained = match Iter.last (Iter.chain (Iter.slice (ref xs)) (Iter.slice (ref xs))) with | Maybe.Some v -> deref v | Maybe.None -> 0
    let mapped = match Iter.last (Iter.map (\v -> v) (Iter.slice (ref xs))) with | Maybe.Some v -> deref v | Maybe.None -> 0
    let filtered = match Iter.last (Iter.filter (\v -> deref (deref v) > 1) (Iter.slice (ref xs))) with | Maybe.Some v -> deref v | Maybe.None -> 0
    let stepped = match Iter.last (Iter.step_by 2 (Iter.slice (ref xs))) with | Maybe.Some v -> deref v | Maybe.None -> 0
    Test.is_true (took == 3 && skipped == 4 && chained == 4 && mapped == 4 && filtered == 4 && stepped == 3)

test "last of enumerate and of a let-bound zip" =
    let xs = [1, 2, 3, 4]
    let (index, item) = match Iter.last (Iter.enumerate (Iter.slice (ref xs))) with | Maybe.Some (i, v) -> (i, deref v) | Maybe.None -> (-1, 0)
    let z = Iter.zip (Iter.slice (ref xs)) (Iter.range 0 3)
    let (zipped, position) = match Iter.last z with | Maybe.Some (v, i) -> (deref v, i) | Maybe.None -> (0, -1)
    Test.is_true (index == 3 && item == 4 && zipped == 3 && position == 2)

test "find, nth, to_vec, to_array and a reference accumulator over adapters" =
    let xs = [1, 2, 3, 4]
    let found = match Iter.find (\v -> deref (deref v) > 2) (Iter.take 4 (Iter.slice (ref xs))) with | Maybe.Some v -> deref v | Maybe.None -> 0
    let second = match Iter.nth 1 (Iter.take 4 (Iter.slice (ref xs))) with | Maybe.Some v -> deref v | Maybe.None -> 0
    let collected = Iter.to_vec (Iter.take 3 (Iter.slice (ref xs)))
    let mut collected_sum = 0
    for r in Vec.iter (ref collected) do collected_sum += deref (deref r)
    let kept = Iter.to_array (Iter.filter (\v -> deref (deref v) > 1) (Iter.slice (ref xs)))
    let largest = Iter.fold (\acc v -> if deref v > deref acc then v else acc) (ref xs[0]) (Iter.take 3 (Iter.slice (ref xs)))
    Test.is_true (
        found == 3
            && second == 2
            && Vec.len (ref collected) == 3
            && collected_sum == 6
            && kept.length == 3
            && deref kept[0] == 2
            && deref kept[1] == 3
            && deref kept[2] == 4
            && deref largest == 3
    )

test "two elements from Iter.next and from a generic function are alive at once" =
    let xs = [1, 2, 3, 4]
    let mut it = Iter.slice (ref xs)
    let a = Iter.next (ref mut it)
    let b = Iter.next (ref mut it)
    let pair = match (a, b) with | (Maybe.Some x, Maybe.Some y) -> deref x + deref y | _ -> 0
    let mut w = Wrap { inner: Iter.slice (ref xs) }
    let generic = match two_w (ref mut w) with | Maybe.Some (x, y) -> deref x + deref y | Maybe.None -> 0
    let hay = "a\nb\nc"B
    let mut lines = Iter.lines_bytes (ref hay)
    let first_line = Iter.next (ref mut lines)
    let second_line = Iter.next (ref mut lines)
    let lengths = match (first_line, second_line) with | (Maybe.Some l, Maybe.Some m) -> l.length + m.length | _ -> 0
    Test.is_true (pair == 3 && generic == 3 && lengths == 2)

test "collect_into stores slice elements behind the output reference" =
    let xs = [1, 2, 3, 4]
    let mut out: Vec<ref i64> = Vec.empty()
    Iter.collect_into (Iter.slice (ref xs)) (ref mut out)
    Iter.collect_into (Iter.take 3 (Iter.slice (ref xs))) (ref mut out)
    let mut total = 0
    for r in Vec.iter (ref out) do total += deref (deref r)
    Test.is_true (Vec.len (ref out) == 7 && total == 16)
"#;
    run_native_and_wasm(source, 5);
}

/// GA35: before specialization, a call of `Iterator.next` whose receiver type determines the
/// instance, and the step of a `for` over such a value, use the instance's contract and facts, so
/// two reference items are alive at once and a `for` keeps its item in an outer variable. The
/// expected values are computed by hand (`xs` is `[1, 2, 3, 4]`, `hay` holds the lines "a", "bb"
/// and "ccc").
#[test]
fn ga35_direct_iterator_next_keeps_reference_items_native_and_wasm() {
    let source = r#"def f :: ref i64 -> i64 = \x ->
    let mut it = Iter.repeat_n 3 x
    let a = Iterator.next (ref mut it)
    let b = Iterator.next (ref mut it)
    match (a, b) with
    | (Maybe.Some p, Maybe.Some q) -> deref p + deref q
    | _ -> 0

record TakeSlice { r } {
    inner: Iter.SliceIter<i64> { r },
    left: i64
}

instance Iterator<TakeSlice, ref i64> {
    fn next self =
        if self.left <= 0 then Maybe.None
        else
            self.left -= 1
            Iterator.next (ref mut self.inner)
}

test "two items of repeat_n over a reference" =
    Test.is_true (f (ref 5) == 10)

test "two items of a slice, of adapters over it and of lines" =
    let xs = [1, 2, 3, 4]
    let mut it = Iter.slice (ref xs)
    let a = Iterator.next (ref mut it)
    let b = Iterator.next (ref mut it)
    let pair = match (a, b) with | (Maybe.Some x, Maybe.Some y) -> deref x + deref y | _ -> 0
    let mut adapted = Iter.take 3 (Iter.skip 1 (Iter.slice (ref xs)))
    let c = Iterator.next (ref mut adapted)
    let d = Iterator.next (ref mut adapted)
    let adapted_pair = match (c, d) with | (Maybe.Some x, Maybe.Some y) -> deref x + deref y | _ -> 0
    let hay = "a\nbb\nccc"B
    let mut lines = Iter.lines_bytes (ref hay)
    let e = Iterator.next (ref mut lines)
    let g = Iterator.next (ref mut lines)
    let lengths = match (e, g) with | (Maybe.Some l, Maybe.Some m) -> l.length + m.length | _ -> 0
    Test.is_true (pair == 3 && adapted_pair == 5 && lengths == 3)

test "for keeps its item in an outer variable" =
    let empty = ""B
    let hay = "a\nbb\nccc"B
    let mut kept: ref [ubyte] = ref empty
    for line in Iter.lines_bytes (ref hay) do kept = line
    let xs = [1, 2, 3, 4]
    let mut best = ref xs[0]
    for v in Iter.slice (ref xs) do
        if deref v > deref best then best = v
    Test.is_true (kept.length == 3 && deref best == 4)

test "an adapter with a region delegates to the inner Iterator.next" =
    let xs = [1, 2, 3, 4]
    let mut it = TakeSlice { inner: Iter.slice (ref xs), left: 3 }
    let a = Iterator.next (ref mut it)
    let b = Iterator.next (ref mut it)
    let pair = match (a, b) with | (Maybe.Some x, Maybe.Some y) -> deref x + deref y | _ -> 0
    let mut total = 0
    for v in (TakeSlice { inner: Iter.slice (ref xs), left: 3 }) do total += deref v
    Test.is_true (pair == 3 && total == 6)
"#;
    run_native_and_wasm(source, 4);
}

#[test]
fn pr71_step_adapters_match_next_and_reject_user_step() {
    let source = r#"record StepCount { cur: i64, end_at: i64 }

instance Iterator<StepCount, i64> {
    fn next self =
        if self.cur >= self.end_at then Maybe.None
        else
            let v = self.cur
            self.cur = v + 1
            Maybe.Some v
}

def collect_next :: Iterator<'it, i64> => own 'it -> [i64] = \iter ->
    let mut it = iter
    let mut out: Vec<i64> = Vec.empty()
    while true do
        match Iterator.next (ref mut it) with
        | Maybe.Some v -> Vec.push_mut v (ref mut out)
        | Maybe.None -> break
    Vec.to_array out

def same_i64_array :: ref [i64] -> ref [i64] -> bool = \a b ->
    if a.length != b.length then false
    else
        let mut ok = true
        for i in 0 ..< a.length do
            if a[i] != b[i] then ok = false
        ok

test "all Iter adapters match manual Iterator.next and user iterators work" =
    let xs: [i64] = [1, 2, 3, 4, 5, 6, 7, 8, 9, 10]
    let f1 = Iter.slice (ref xs)
        |> Iter.filter (\v -> deref (deref v) % 2 == 0)
        |> Iter.map (\v -> deref v * 3 + 1)
        |> Iter.to_array
    let f1_ref = Iter.slice (ref xs)
        |> Iter.filter (\v -> deref (deref v) % 2 == 0)
        |> Iter.map (\v -> deref v * 3 + 1)
        |> collect_next
    let fm1 = Iter.range 0 12
        |> Iter.filter_map (\x -> if x % 3 == 0 then Maybe.Some (x + 10) else Maybe.None)
        |> Iter.skip 1
        |> Iter.step_by 2
        |> Iter.take 2
        |> Iter.to_array
    let fm1_ref = Iter.range 0 12
        |> Iter.filter_map (\x -> if x % 3 == 0 then Maybe.Some (x + 10) else Maybe.None)
        |> Iter.skip 1
        |> Iter.step_by 2
        |> Iter.take 2
        |> collect_next
    let cz = Iter.chain (Iter.range 0 3) (Iter.range 10 13)
        |> Iter.filter (\x -> deref x != 1 && deref x != 11)
        |> Iter.enumerate
        |> Iter.zip (Iter.range 100 110)
        |> Iter.map (\(w, (i, v)) -> i * 1000 + v * 10 + w)
        |> Iter.to_array
    let cz_ref = Iter.chain (Iter.range 0 3) (Iter.range 10 13)
        |> Iter.filter (\x -> deref x != 1 && deref x != 11)
        |> Iter.enumerate
        |> Iter.zip (Iter.range 100 110)
        |> Iter.map (\(w, (i, v)) -> i * 1000 + v * 10 + w)
        |> collect_next
    let expected_u: [i64] = [2, 6, 10, 14]
    let u = StepCount { cur: 1, end_at: 8 }
        |> Iter.filter (\x -> deref x % 2 == 1)
        |> Iter.map (\x -> x * 2)
        |> Iter.to_array
    let u_sum = StepCount { cur: 1, end_at: 8 }
        |> Iter.filter (\x -> deref x % 2 == 1)
        |> Iter.fold (\acc x -> acc + x) 0
    let u_nth = StepCount { cur: 1, end_at: 8 }
        |> Iter.nth 3
        |> Maybe.or (-1)
    let u_any = StepCount { cur: 1, end_at: 8 } |> Iter.any (\x -> deref x == 5)
    let u_all = StepCount { cur: 1, end_at: 8 } |> Iter.all (\x -> deref x > 0)
    let u_find = StepCount { cur: 1, end_at: 8 } |> Iter.find (\x -> deref x > 4) |> Maybe.or (-1)
    let u_last = StepCount { cur: 1, end_at: 8 } |> Iter.last |> Maybe.or (-1)
    let u_cnt = StepCount { cur: 1, end_at: 8 } |> Iter.filter (\x -> deref x > 3) |> Iter.count
    Test.is_true (
        same_i64_array (ref f1) (ref f1_ref)
        && same_i64_array (ref fm1) (ref fm1_ref)
        && same_i64_array (ref cz) (ref cz_ref)
        && same_i64_array (ref u) (ref expected_u)
        && u_sum == 16 && u_nth == 4 && u_any && u_all && u_find == 5 && u_last == 7 && u_cnt == 4
    )
"#;
    run_native_and_wasm(source, 1);

    let define_step = r#"record BadIter { n: i64 }
instance Iterator<BadIter, i64> {
    fn next _self = Maybe.None
    fn __step _self = Maybe.None
}
0
"#;
    let err = tsuzuri::analyze_with_edition(define_step, tsuzuri::syntax::Edition::LATEST)
        .expect_err("user module must not define Iterator.__step");
    assert_eq!(err.code, "E1022", "{}: {}", err.code, err.message);

    let call_step = r#"let mut it = Iter.range 0 3
let _ = Iterator.__step (ref mut it)
0
"#;
    let err = tsuzuri::analyze_with_edition(call_step, tsuzuri::syntax::Edition::LATEST)
        .expect_err("user module must not call Iterator.__step");
    assert_eq!(err.code, "E1022", "{}: {}", err.code, err.message);
}

#[test]
fn pr71_phase4_state_machine_seq_constant_allocs_and_collection_iterators() {
    let source = r#"def seq_pipeline_stats :: i64 -> (i64 * i64) = \n ->
    let mark = Alloc.snapshot ()
    let seq =
        Seq.unfold (\i -> if i < n then Maybe.Some (i, i + 1) else Maybe.None) 0
        |> Seq.map (\x -> x * 2)
        |> Seq.filter (\x -> (deref x) % 4 == 0)
    let mut sum = 0
    for v in seq do sum += v
    let used = Alloc.since mark
    (sum, used.allocs)

def seq_early_break_strings :: i64 -> i64 = \n ->
    let seq =
        Seq.unfold (\i -> if i < n then Maybe.Some ($"item-{i}", i + 1) else Maybe.None) 0
        |> Seq.map (\s -> s + "!")
        |> Seq.filter (\s -> s.length > 6)
    let mut taken = 0
    for s in seq do
        taken += s.length
        if taken >= 15 then break
    taken

test "seq pipeline allocates constant boxes independent of length" =
    let (sum10, allocs10) = seq_pipeline_stats 10
    let (sum200, allocs200) = seq_pipeline_stats 200
    // sum of 0, 4, 8, 12, 16 = 40; sum of 0, 4, ..., 396 = 100 * 198 = 19800.
    Test.is_true (sum10 == 40 && sum200 == 19800 && allocs10 == allocs200 && allocs10 <= 4)

test "seq early break drops owned string state cleanly" =
    let mark = Alloc.snapshot ()
    let total = seq_early_break_strings 50
    let used = Alloc.since mark
    // "item-0!" (7) + "item-1!" (7) + "item-2!" (7) = 21
    Test.is_true (total == 21 && used.allocs == used.frees)

test "Seq.of_iter adapts collection iterators and Iter.range" =
    let v = Vec.of_array [1, 2, 3]
    let m = Map.empty() |> Map.insert "a" 10 |> Map.insert "b" 20
    let s = Set.empty() |> Set.insert 4 |> Set.insert 5
    let hm = HashMap.empty() |> HashMap.insert "x" 7 |> HashMap.insert "y" 8
    let hs = HashSet.empty() |> HashSet.insert 9 |> HashSet.insert 11
    let sv: SmallVec<i64, 4> = SmallVec.of_array [2, 3]
    let mut ar: Arena<i64> = Arena.empty()
    let _h1 = Arena.insert 6 (ref mut ar)
    let pq = PriorityQueue.of_array [("k", 12)]

    let mut total = 0
    for x in Seq.of_iter (Vec.iter v) do total += deref x
    for (_k, val) in Seq.of_iter (Map.iter m) do total += deref val
    for k in Seq.of_iter (Set.iter s) do total += deref k
    for (_k, val) in Seq.of_iter (HashMap.iter hm) do total += deref val
    for k in Seq.of_iter (HashSet.iter hs) do total += deref k
    for x in Seq.of_iter (SmallVec.iter sv) do total += deref x
    for (_h, val) in Seq.of_iter (Arena.iter ar) do total += deref val
    for (_e, p) in Seq.of_iter (PriorityQueue.iter pq) do total += deref p
    for i in Seq.of_iter (Iter.range 1 4) do total += i
    // 6 + 30 + 9 + 15 + 20 + 5 + 6 + 12 + 6 = 109
    Test.is_true (total == 109)

test "for over collection iterators allocates zero heap memory" =
    let v = Vec.of_array [1, 2, 3, 4, 5]
    let m = Map.empty() |> Map.insert 1 10 |> Map.insert 2 20
    let s = Set.empty() |> Set.insert 3 |> Set.insert 4
    let hm = HashMap.empty() |> HashMap.insert 5 50
    let hs = HashSet.empty() |> HashSet.insert 6
    let sv: SmallVec<i64, 4> = SmallVec.of_array [7, 8]
    let mut ar: Arena<i64> = Arena.empty()
    let _h = Arena.insert 9 (ref mut ar)
    let pq = PriorityQueue.of_array [("p", 10)]
    let mark = Alloc.snapshot ()
    let mut total = 0
    for x in Vec.iter v do total += deref x
    for (_k, val) in Map.iter m do total += deref val
    for k in Set.iter s do total += deref k
    for (_k, val) in HashMap.iter hm do total += deref val
    for k in HashSet.iter hs do total += deref k
    for x in SmallVec.iter sv do total += deref x
    for (_h, val) in Arena.iter ar do total += deref val
    for (_e, p) in PriorityQueue.iter pq do total += deref p
    let used = Alloc.since mark
    // 15 + 30 + 7 + 50 + 6 + 15 + 9 + 10 = 142
    Test.is_true (total == 142 && used.allocs == 0 && used.bytes == 0)
"#;
    run_native_and_wasm(source, 4);

    let ir_mod = analyze(
        "let s = Seq.unfold (\\i -> if i < 10 then Maybe.Some (i, i + 1) else Maybe.None) 0\n\
         Seq.to_array (Seq.filter (\\x -> deref x % 2 == 0) (Seq.map (\\x -> x * 2) s))",
    )
    .unwrap();
    for wasm in [false, true] {
        let ir1 = llvm::emit_target(&ir_mod, llvm::Entry::Library, wasm).unwrap();
        let ir2 = llvm::emit_target(&ir_mod, llvm::Entry::Library, wasm).unwrap();
        assert_eq!(ir1, ir2, "deterministic Seq.__state IR (wasm={wasm})");
        assert!(
            ir1.contains("@tz.desc.seq_state."),
            "missing state desc:\n{ir1}"
        );
    }

    let err = tsuzuri::analyze_with_edition(
        "Seq.__state (\\x -> Maybe.Some (x, x)) 0",
        tsuzuri::syntax::Edition::LATEST,
    )
    .expect_err("user module must not call Seq.__state");
    assert_eq!(err.code, "E1022", "{}: {}", err.code, err.message);
}

#[test]
fn gc79_seq_hidden_state_capture_check() {
    let race_rc = r#"def owners :: ref Rc<i64> -> i64 -> Seq<i64> = \cell count ->
    Seq.unfold (\state ->
        match state with
        | (mine, held, left) ->
            if left == 0 then Maybe.None
            else
                let next = Vec.push_owned (Rc.share (ref mine)) held
                Maybe.Some (1, (mine, next, left - 1))) (Rc.share cell, Vec.empty(), count)

def total :: own Seq<i64> -> i64 = \items ->
    let mut sum = 0
    for x in items do sum += x
    sum

export def race :: i64 -> i64 = \count ->
    let cell = Rc.new 7
    let mine = owners (ref cell) count
    let theirs = owners (ref cell) count
    let done = Channel.make 1
    let sender = Channel.share (ref done)
    tzroutine { Channel.send (ref sender) (total theirs) }
    let first = total mine
    let second = Channel.recv (ref done) |> Maybe.or 0
    if first == second then Rc.strong_count (ref cell) else -1

def main :: unit -> i32 = \() ->
    IO.puts $"owners {race 400000}"
    0"#;

    let rejected = [
        ("race_rc", race_rc, "capture_rc_in_function_value"),
        (
            "unfold_rc",
            "let seq = Seq.unfold (\\state -> match state with | (cell, left) -> if left == 0 then Maybe.None else Maybe.Some (Rc.strong_count (ref cell), (cell, left - 1))) (Rc.new 7, 1)\nlet mut sum = 0\nfor x in seq do sum += x\nsum",
            "capture_rc_in_function_value",
        ),
        (
            "unfold_vec_rc",
            "let seq = Seq.unfold (\\state -> match state with | (items, left) -> if left == 0 then Maybe.None else Maybe.Some (Vec.len (ref items), (items, left - 1))) (Vec.of_array [Rc.new 7], 1)\nlet mut sum = 0\nfor x in seq do sum += x\nsum",
            "capture_rc_in_function_value",
        ),
        (
            "of_iter_rc",
            "record RcIter { cell: Rc<i64>, left: i64 }\ninstance Iterator<RcIter, i64> {\n    fn next self =\n        if self.left == 0 then Maybe.None\n        else\n            self.left = self.left - 1\n            Maybe.Some (Rc.strong_count (ref self.cell))\n}\nlet seq = Seq.of_iter (RcIter { cell: Rc.new 7, left: 1 })\nlet mut sum = 0\nfor x in seq do sum += x\nsum",
            "capture_rc_in_function_value",
        ),
        (
            "map_rc",
            "let seq = Seq.map (\\cell -> Rc.strong_count (ref cell)) (Seq.once (Rc.new 7))\nlet mut sum = 0\nfor x in seq do sum += x\nsum",
            "capture_rc_in_function_value",
        ),
        (
            "filter_rc",
            "let seq = Seq.filter (\\cell -> Rc.strong_count (ref (deref cell)) > 0) (Seq.once (Rc.new 7))\nlet mut sum = 0\nfor x in seq do sum += Rc.strong_count (ref x)\nsum",
            "capture_rc_in_function_value",
        ),
        (
            "unfold_drop_record",
            "record Token { id: i64 }\ninstance Drop<Token> {\n    fn drop _self = ()\n}\nlet token = Token { id: 1 }\nlet seq = Seq.unfold (\\state -> match state with | (tok, left) -> if left == 0 then Maybe.None else Maybe.Some (tok.id, (tok, left - 1))) (token, 1)\nlet mut sum = 0\nfor x in seq do sum += x\nsum",
            "capture_exclusive_in_reusable_function",
        ),
        (
            "unfold_owned_fn",
            "let g = \\() -> 1\nlet seq = Seq.unfold (\\state -> match state with | (f, left) -> if left == 0 then Maybe.None else Maybe.Some (Owned.call (ref f) (), (f, left - 1))) (Owned.function g, 1)\nlet mut sum = 0\nfor x in seq do sum += x\nsum",
            "capture_exclusive_in_reusable_function",
        ),
        (
            "unfold_mutex",
            "let seq = Seq.unfold (\\state -> match state with | (m, left) -> if left == 0 then Maybe.None else Maybe.Some (Mutex.with_lock (ref m) (\\x -> deref x), (m, left - 1))) (Mutex.create 1, 1)\nlet mut sum = 0\nfor x in seq do sum += x\nsum",
            "capture_sync_primitive_in_function_value",
        ),
        (
            "unfold_atomic",
            "let seq = Seq.unfold (\\state -> match state with | (a, left) -> if left == 0 then Maybe.None else Maybe.Some (Atomic.load (ref a), (a, left - 1))) (Atomic.create 1, 1)\nlet mut sum = 0\nfor x in seq do sum += x\nsum",
            "capture_sync_primitive_in_function_value",
        ),
    ];

    for (name, source, expected_kind) in rejected {
        let error = tsuzuri::analyze_with_edition(source, tsuzuri::syntax::Edition::LATEST)
            .expect_err(&format!(
                "{name} must be rejected with E1005 ({expected_kind})"
            ));
        assert_eq!(
            error.code, "E1005",
            "{name}: {}: {}",
            error.code, error.message
        );
        assert_eq!(
            error.kind,
            Some(expected_kind),
            "{name}: {}: {}",
            error.code,
            error.message
        );
    }

    let accepted_portable = r#"test "unfold with i64, string, and Arc states are accepted" =
    let s_int = Seq.unfold (\n -> if n < 4 then Maybe.Some (n, n + 1) else Maybe.None) 0
    let mut sum = 0
    for x in s_int do sum += x

    let s_str = Seq.unfold (\s -> if s.length < 3 then Maybe.Some (s.length, s + "a") else Maybe.None) ""
    let mut len_sum = 0
    for x in s_str do len_sum += x

    let cell = Arc.new 42
    let s_arc = Seq.unfold (\state ->
        match state with
        | (a, left) ->
            if left == 0 then Maybe.None
            else Maybe.Some (Arc.strong_count (ref a), (a, left - 1))) (Arc.share (ref cell), 2)
    let mut arc_sum = 0
    for x in s_arc do arc_sum += x

    Test.is_true (sum == 6 && len_sum == 3 && arc_sum == 4 && Arc.strong_count (ref cell) == 1)

test "Seq.of_iter over Vec.iter (ref v) is accepted" =
    let v = Vec.of_array [3, 4, 5]
    let mut sum = 0
    for x in Seq.of_iter (Vec.iter (ref v)) do sum += deref x
    Test.is_true (sum == 12)
"#;
    run_native_and_wasm(accepted_portable, 2);

    let accepted_tzroutine = r#"def owners_arc :: ref Arc<i64> -> i64 -> Seq<i64> = \cell count ->
    Seq.unfold (\state ->
        match state with
        | (mine, held, left) ->
            if left == 0 then Maybe.None
            else
                let next = Vec.push_owned (Arc.share (ref mine)) held
                Maybe.Some (1, (mine, next, left - 1))) (Arc.share cell, Vec.empty(), count)

def total :: own Seq<i64> -> i64 = \items ->
    let mut sum = 0
    for x in items do sum += x
    sum

def race_arc :: i64 -> i64 = \count ->
    let cell = Arc.new 7
    let mine = owners_arc (ref cell) count
    let theirs = owners_arc (ref cell) count
    let done = Channel.make 1
    let sender = Channel.share (ref done)
    tzroutine { Channel.send (ref sender) (total theirs) }
    let first = total mine
    let second = Channel.recv (ref done) |> Maybe.or 0
    if first == second then Arc.strong_count (ref cell) else -1

test "Seq.unfold and Seq.map over i64 move into tzroutine" =
    let seq =
        Seq.unfold (\n -> if n < 5 then Maybe.Some (n, n + 1) else Maybe.None) 0
        |> Seq.map (\n -> n * 10)
    let done = Channel.make 1
    let sender = Channel.share (ref done)
    tzroutine { Channel.send (ref sender) (total seq) }
    Test.is_true ((Channel.recv (ref done) |> Maybe.or (-1)) == 100)

test "Arc race equivalent always leaves strong_count 1" =
    for _i in 0 .. 3 do
        Test.is_true (race_arc 500 == 1)
"#;
    let module =
        tsuzuri::analyze_with_edition(accepted_tzroutine, tsuzuri::syntax::Edition::LATEST)
            .unwrap_or_else(|error| panic!("{}: {}", error.code, error.message));
    for optimization in [0, 3] {
        let report = tsuzuri::driver::run_tests(
            &module,
            &tsuzuri::driver::TestOptions {
                target: tsuzuri::driver::Target::Native,
                optimization,
                ..Default::default()
            },
        )
        .unwrap_or_else(|error| {
            panic!("Native -O{optimization}: {}: {}", error.code, error.message)
        });
        assert_eq!(report.results.len(), 2, "Native -O{optimization}");
        for result in &report.results {
            assert!(
                result.failure.is_none(),
                "Native -O{optimization} '{}': {:?}\n{}",
                result.case.name,
                result.failure,
                result.output
            );
        }
    }
}

#[test]
fn gc77_captured_seq_closure_clone_and_stack_bound() {
    let source = r#"def total :: own Seq<i64> -> i64 = \items ->
    let mut sum = 0
    for x in items do sum += x
    sum

def total_ref :: own Seq<ref i64> -> i64 = \items ->
    let mut sum = 0
    for x in items do sum += deref x
    sum

def total_str :: own Seq<string> -> i64 = \items ->
    let mut sum = 0
    for s in items do sum += s.length
    sum

def add_total :: own Seq<i64> -> i64 -> i64 = \items extra ->
    total items + extra

record Runner { run: unit -> i64 }

test "captured seq from all 8 state constructors survives two calls" =
    let arr = [1, 2, 3]
    let lst = [|4, 5, 6|]

    let s_unfold = Seq.unfold (\n -> if n < 4 then Maybe.Some (n, n + 1) else Maybe.None) 1
    let f_unfold = \k -> total s_unfold * k

    let s_map = Seq.map (\n -> n * 2) (Seq.once 21)
    let f_map = \k -> total s_map * k

    let s_filter = Seq.filter (\n -> deref n > 0) (Seq.once 7)
    let f_filter = \k -> total s_filter * k

    let s_of_iter = Seq.of_iter (Iter.range 1 4)
    let f_of_iter = \k -> total s_of_iter * k

    let s_arr = Array.to_seq (ref arr)
    let f_arr = \k -> total s_arr * k

    let s_arr_r = Array.to_seqr (ref arr)
    let f_arr_r = \k -> total_ref s_arr_r * k

    let s_list = List.to_seq (ref lst)
    let f_list = \k -> total s_list * k

    let s_list_r = List.to_seqr (ref lst)
    let f_list_r = \k -> total_ref s_list_r * k

    Test.is_true (
        f_unfold 1 == 6 && f_unfold 10 == 60
        && f_map 1 == 42 && f_map 10 == 420
        && f_filter 1 == 7 && f_filter 3 == 21
        && f_of_iter 1 == 6 && f_of_iter 5 == 30
        && f_arr 1 == 6 && f_arr 2 == 12
        && f_arr_r 1 == 6 && f_arr_r 4 == 24
        && f_list 1 == 15 && f_list 2 == 30
        && f_list_r 1 == 15 && f_list_r 3 == 45
    )

def make_items :: unit -> Seq<i64> = \() ->
    Seq.unfold (\n -> if n < 4 then Maybe.Some (n, n + 1) else Maybe.None) 1

test "captured seq works across clone, record, callback, partial, loop, and array" =
    // 1. Clone without calling.
    let items1 = make_items ()
    let f = \() -> total items1
    let g = f
    let pair = (f, g)
    let pair_sum = match pair with | (a, b) -> a () + b ()

    // 2. Clone a record holding the closure.
    let items2 = make_items ()
    let r1 = Runner { run: \() -> total items2 }
    let r2 = r1
    let rec_sum = r1.run () + r2.run ()

    // 3. Library callback.
    let items3 = make_items ()
    let mapped = Array.map (\x -> total items3 * x) [1, 2, 3]
    let cb_sum = mapped[0] + mapped[1] + mapped[2]

    // 4. Partial application called twice.
    let add = add_total (make_items ())
    let part_sum = add 1 + add 10

    // 5. Called once per iteration in a loop.
    let items5 = make_items ()
    let h = \() -> total items5
    let mut loop_sum = 0
    for _i in 0 .. 2 do loop_sum += h ()

    // 6. Stored in an array and called once each.
    let items6 = make_items ()
    let k = \() -> total items6
    let fs = [k, k]
    let mut arr_sum = 0
    for cb in fs do arr_sum += cb ()

    // 12, 12, 36, 23, 18, 12
    Test.is_true (
        pair_sum == 12
        && rec_sum == 12
        && cb_sum == 36
        && part_sum == 23
        && loop_sum == 18
        && arr_sum == 12
    )

def nested_string_counts :: unit -> (i64 * i64) = \() ->
    let s =
        Seq.unfold (\n -> if n < 3 then Maybe.Some ($"x{n}", n + 1) else Maybe.None) 0
        |> Seq.map (\t -> t + "!")
        |> Seq.map (\t -> t + "?")
    let count = \() -> total_str s
    let first = count ()
    let second = count ()
    (first, second)

test "nested string Seq.map captured and called twice balances allocs and frees" =
    let mark = Alloc.snapshot ()
    let (first, second) = nested_string_counts ()
    let used = Alloc.since mark
    // 3 items * len("x0!?") = 12 each
    Test.is_true (first == 12 && second == 12 && used.allocs == used.frees)

test "single-call captured seq alongside Arc and Channel succeeds" =
    let show = \items ->
        let sum = total items
        let ch = Channel.make 1
        Channel.send (ref ch) sum
        Channel.recv (ref ch) |> Maybe.or (-1)
    let items = Seq.unfold (\n -> if n < 4 then Maybe.Some (n, n + 1) else Maybe.None) 0
    let read = \() -> show items
    let cell = Arc.new 1
    Test.is_true (read () == 6 && Arc.strong_count (ref cell) == 1)
"#;
    run_native_and_wasm(source, 4);

    // Every `@tz.desc.seq_state.*` descriptor must populate a non-null `@tz.seq.clone.*` slot.
    let ir_mod = analyze(
        "let s = Seq.unfold (\\i -> if i < 4 then Maybe.Some (i, i + 1) else Maybe.None) 0\n\
         let f = \\() -> Seq.to_array (Seq.map (\\x -> x * 2) s)\n\
         (f ()).length + (f ()).length",
    )
    .unwrap();
    for wasm in [false, true] {
        let ir = llvm::emit_target(&ir_mod, llvm::Entry::Library, wasm).unwrap();
        let desc_lines: Vec<&str> = ir
            .lines()
            .filter(|line| line.starts_with("@tz.desc.seq_state."))
            .collect();
        assert!(
            !desc_lines.is_empty(),
            "missing seq_state descriptor (wasm={wasm})"
        );
        // The state takes one argument, so the entry that takes several arguments in one call (PS05)
        // is the only null slot.
        for line in desc_lines {
            assert!(
                line.contains("ptr @tz.seq.clone.") && line.matches("ptr null").count() == 1,
                "seq_state descriptor must have non-null clone slot (wasm={wasm}):\n{line}"
            );
        }
    }

    // Nested Seq.map drop inside tzroutine must keep default stack (`@tsuzuri_tz_go`).
    let nested_source = r#"def nested :: i64 -> Seq<i64> = \depth ->
    let mut items = Seq.once 1i64
    for _ in 0 ..< depth do items = Seq.map (\x -> x + 1) items
    items

def drop_it :: own Seq<i64> -> unit = \_ -> ()

def main :: Array<string> -> i32 = \args ->
    tzroutine { drop_it (nested (3000 + args.length)) }
    0"#;
    let nested_mod = tsuzuri::analyze_with_edition(nested_source, tsuzuri::syntax::Edition::LATEST)
        .unwrap_or_else(|error| panic!("{}: {}", error.code, error.message));
    let nested_ir = llvm::emit_target(&nested_mod, llvm::Entry::Library, false).unwrap();
    assert!(
        nested_ir.contains("call void @tsuzuri_tz_go("),
        "nested seq drop tzroutine must use @tsuzuri_tz_go:\n{nested_ir}"
    );
    assert!(
        !nested_ir.contains("@tsuzuri_tz_spawn_sized"),
        "nested seq drop tzroutine must not use @tsuzuri_tz_spawn_sized:\n{nested_ir}"
    );
}

#[test]
fn pr83_unfold_and_disjoint_field_calls_borrow_step_closure() {
    let source = r#"
record WalkIter { state: i64, step: ref mut i64 -> Maybe<i64> }

instance Iterator<WalkIter, i64> {
    fn next self = self.step (ref mut self.state)
}

record Walk { state: i64, step: ref mut i64 -> i64 }
record Node { n: i64, step: ref mut Node -> i64 }

def unfold_sum :: i64 -> i64 -> i64 = \steps size ->
    let table = Array.init size (\i -> i * 3)
    Iter.unfold (\i ->
        if deref i >= steps then Maybe.None
        else
            deref i = deref i + 1
            Maybe.Some table[deref i % table.length]) 0
    |> Iter.fold (\a b -> a + b) 0

def walk_sum :: i64 -> i64 -> i64 = \steps size ->
    let table = Array.init size (\i -> i * 3)
    let iter = WalkIter { state: 0, step: \i ->
        if deref i >= steps then Maybe.None
        else
            deref i = deref i + 1
            Maybe.Some table[deref i % table.length] }
    Iter.fold (\a b -> a + b) 0 iter

def replaced :: i64 -> i64 = \size ->
    let table = Array.init size (\i -> i * 10)
    let mut w = Walk { state: 1, step: \i -> table[deref i] }
    let before = w.step ({ w.step = \i -> 0 - deref i; ref mut w.state })
    let after = w.step (ref mut w.state)
    before * 100 + after

def whole :: i64 -> i64 = \size ->
    let table = Array.init size (\i -> i * 10)
    let mut node = Node { n: 1, step: \(current: ref mut Node) ->
        current.step = \(other: ref mut Node) -> 0 - other.n
        table[current.n] }
    let before = node.step (ref mut node)
    let after = node.step (ref mut node)
    before * 100 + after

test "pr83 unfold and walk allocation count does not grow with steps" =
    let s1 = Alloc.snapshot ()
    let sum_u100 = unfold_sum 100 16
    let u100 = Alloc.since s1
    let s2 = Alloc.snapshot ()
    let sum_u1000 = unfold_sum 1000 16
    let u1000 = Alloc.since s2
    let s3 = Alloc.snapshot ()
    let sum_w100 = walk_sum 100 16
    let w100 = Alloc.since s3
    let s4 = Alloc.snapshot ()
    let sum_w1000 = walk_sum 1000 16
    let w1000 = Alloc.since s4
    Test.is_true (u100.allocs == u1000.allocs && u1000.allocs <= 2)
    Test.is_true (w100.allocs == w1000.allocs && w1000.allocs <= 2)
    Test.is_true (sum_u100 == sum_w100 && sum_u1000 == sum_w1000)

test "pr83 mutating arguments still clone callee before evaluation" =
    Test.is_true (replaced 3 == 999 && whole 3 == 999)
"#;
    run_native_and_wasm(source, 2);
}

#[test]
fn ge03_collection_iterator_records_reject_external_representation_access() {
    use tsuzuri::diagnostic::DiagnosticKind;

    let assert_e1022 = |label: &str, source: &str| {
        let err = tsuzuri::analyze_with_edition(source, tsuzuri::syntax::Edition::LATEST)
            .expect_err(&format!("{label} must fail with E1022:\n{source}"));
        assert_eq!(err.code, "E1022", "{label}: {}: {}", err.code, err.message);
        assert_eq!(
            err.kind,
            Some(DiagnosticKind::OpaqueTypeRepresentation.id()),
            "{label}: {:?}",
            err.kind
        );
    };

    assert_e1022(
        "HashSet.Iter.inner.map",
        "let s = HashSet.empty() |> HashSet.insert 7 |> HashSet.insert 9\nlet hidden = (HashSet.iter (ref s)).inner.map\nHashMap.len hidden\n",
    );
    assert_e1022(
        "HashSet.Iter.inner.index_assign",
        "let s = HashSet.empty() |> HashSet.insert 7\nlet mut it = HashSet.iter (ref s)\nit.inner.index = -1\n0\n",
    );

    let cases: &[(&str, &str, &str, &str, &str, &str, &str)] = &[
        (
            "HashMap.Iter",
            "let c = HashMap.empty() |> HashMap.insert 1 10",
            "HashMap.Iter { map: ref c, index: 0 }",
            "HashMap.iter (ref c)",
            "index",
            "HashMap.Iter { map = _m, index = _i }",
            "{ map = _m, index = _i }",
        ),
        (
            "HashSet.Iter",
            "let c = HashSet.empty() |> HashSet.insert 7\nlet hm = HashMap.empty() |> HashMap.insert 7 ()",
            "HashSet.Iter { inner: HashMap.iter (ref hm) }",
            "HashSet.iter (ref c)",
            "inner",
            "HashSet.Iter { inner = _inner }",
            "{ inner = _inner }",
        ),
        (
            "Map.Iter",
            "let c = Map.empty() |> Map.insert 1 10",
            "Map.Iter { map: ref c, chunk: 0, offset: -1 }",
            "Map.iter (ref c)",
            "offset",
            "Map.Iter { map = _m, chunk = _ch, offset = _o }",
            "{ chunk = _ch, offset = _o }",
        ),
        (
            "Set.Iter",
            "let c = Set.empty() |> Set.insert 1",
            "Set.Iter { set: ref c, chunk: 0, offset: -1 }",
            "Set.iter (ref c)",
            "offset",
            "Set.Iter { set = _s, chunk = _ch, offset = _o }",
            "{ chunk = _ch, offset = _o }",
        ),
        (
            "PriorityQueue.Iter",
            "let c = PriorityQueue.empty() |> PriorityQueue.push 1 10",
            "PriorityQueue.Iter { queue: ref c, index: -1 }",
            "PriorityQueue.iter (ref c)",
            "index",
            "PriorityQueue.Iter { queue = _q, index = _i }",
            "{ queue = _q, index = _i }",
        ),
        (
            "Vec.Iter",
            "let c = Vec.of_array [1, 2]",
            "Vec.Iter { values: ref c, index: -1 }",
            "Vec.iter (ref c)",
            "index",
            "Vec.Iter { values = _v, index = _i }",
            "{ values = _v, index = _i }",
        ),
        (
            "SmallVec.Iter",
            "let c: SmallVec<i64, 4> = SmallVec.of_array [1, 2]",
            "SmallVec.Iter { values: ref c, index: -1 }",
            "SmallVec.iter (ref c)",
            "index",
            "SmallVec.Iter { values = _v, index = _i }",
            "{ values = _v, index = _i }",
        ),
        (
            "Arena.Iter",
            "let mut c: Arena<i64> = Arena.empty()\nlet _h = Arena.insert 5 (ref mut c)",
            "Arena.Iter { arena: ref c, index: -1 }",
            "Arena.iter (ref c)",
            "index",
            "Arena.Iter { arena = _a, index = _i }",
            "{ arena = _a, index = _i }",
        ),
    ];

    for &(name, setup, ctor, mk_iter, field, named_pat, anon_pat) in cases {
        assert_e1022(
            &format!("{name} construct"),
            &format!("{setup}\nlet _it = {ctor}\n0\n"),
        );
        assert_e1022(
            &format!("{name} field read"),
            &format!("{setup}\nlet it = {mk_iter}\nlet _x = it.{field}\n0\n"),
        );
        let assign_rhs = if field == "inner" {
            "HashMap.iter (ref hm)"
        } else {
            "-1"
        };
        assert_e1022(
            &format!("{name} field assign"),
            &format!("{setup}\nlet mut it = {mk_iter}\nit.{field} = {assign_rhs}\n0\n"),
        );
        assert_e1022(
            &format!("{name} named pattern"),
            &format!("{setup}\nlet it = {mk_iter}\nlet {named_pat} = it\n0\n"),
        );
        assert_e1022(
            &format!("{name} anon pattern"),
            &format!("{setup}\nmatch {mk_iter} with | {anon_pat} -> 0\n"),
        );
        let update_val = if field == "inner" {
            "HashMap.iter (ref hm)"
        } else {
            "1"
        };
        assert_e1022(
            &format!("{name} record update"),
            &format!(
                "{setup}\nlet it = {mk_iter}\nlet _u = {{ it with {field}: {update_val} }}\n0\n"
            ),
        );
    }
}

#[test]
fn ge03_collection_iterators_remain_usable_in_types_fields_copies_and_adapters() {
    let source = r#"record Walk<'key> { r } { inner: HashSet.Iter<'key> { r }, last: i64 }

def pick { r } :: ref { r } HashMap<i64, i64> -> HashMap.Iter<i64, i64> { r } = \m -> HashMap.iter m

def drain :: ref mut HashMap.Iter<i64, i64> -> i64 = \it ->
    let mut total = 0
    for (_k, v) in it do total = total + deref v
    total

test "ge03 sealed collection iterators work across type annotations, fields, copies, and adapters" =
    let m = HashMap.empty() |> HashMap.insert 1 10 |> HashMap.insert 2 20
    let mut a: HashMap.Iter<i64, i64> = pick (ref m)
    let mut copy = a
    let _first = Iterator.next (ref mut a)
    let d1 = drain (ref mut a)
    let d2 = drain (ref mut copy)
    Test.is_true (d1 == 20 && d2 == 30)

    let s = HashSet.empty() |> HashSet.insert 7 |> HashSet.insert 9
    let mut walk = Walk { inner: HashSet.iter (ref s), last: 0 }
    for key in ref mut walk.inner do walk.last = deref key
    Test.is_true (walk.last == 9)

    let v = Vec.of_array [10, 20, 30]
    let mut enum_sum = 0
    for (i, x) in Iter.enumerate (Iter.skip 1 (Vec.iter (ref v))) do enum_sum = enum_sum + i * 100 + deref x
    Test.is_true (enum_sum == 150)

    let sorted = Map.empty() |> Map.insert 2 20 |> Map.insert 1 10
    let map_sum = Map.iter (ref sorted) |> Iter.map (\(k, x) -> deref k + deref x) |> Iter.fold (\acc x -> acc + x) 0
    Test.is_true (map_sum == 33)

    let small: SmallVec<i64, 4> = SmallVec.of_array [1, 2, 3]
    let arr = Seq.of_iter (SmallVec.iter (ref small)) |> Seq.map (\x -> deref x) |> Seq.to_array
    Test.is_true (arr == [1, 2, 3])

    let keys = Set.empty() |> Set.insert 3 |> Set.insert 4
    let queue = PriorityQueue.empty() |> PriorityQueue.push 1 10 |> PriorityQueue.push 2 20
    let mut arena: Arena<i64> = Arena.empty()
    let _handle = Arena.insert 5 (ref mut arena)
    let mut sum = 0
    for key in Set.iter (ref keys) do sum = sum + deref key
    for (_e, p) in PriorityQueue.iter (ref queue) do sum = sum + deref p
    for (_h, x) in Arena.iter (ref arena) do sum = sum + deref x
    Test.is_true (sum == 42)
"#;
    run_native_and_wasm(source, 1);
}

#[test]
fn ps10_iter_six_stage_exact_reservation_chain_zip_and_o1_skip() {
    let source = r#"
def six_stage_fold :: ref [i64] -> i64 = \xs ->
    Iter.slice xs
        |> Iter.map (\v -> deref v + 1)
        |> Iter.filter (\v -> deref v % 2 == 0)
        |> Iter.map (\v -> v * 3)
        |> Iter.skip 2
        |> Iter.take 50
        |> Iter.enumerate
        |> Iter.fold (\acc (i, v) -> acc + i + v) 0

def six_stage_ref :: ref [i64] -> i64 = \xs ->
    let mut acc = 0
    let mut skipped = 0
    let mut taken = 0
    for x in xs do
        let a = x + 1
        if a % 2 == 0 then
            let b = a * 3
            if skipped < 2 then skipped += 1
            elif taken < 50 then
                acc = acc + taken + b
                taken += 1
    acc

test "FP-G07: 6-stage Iter pipeline runs with zero heap allocations" =
    let xs = Array.init 256 (\i -> i)
    let mark = Alloc.snapshot ()
    let got = six_stage_fold xs
    let used = Alloc.since mark
    let want = six_stage_ref xs
    Test.is_true (got == want && used.allocs == 0 && used.reallocs == 0)

test "FP-G08: exact-size Iter.to_array and to_vec results on all adapter shapes" =
    let xs = Array.init 512 (\i -> i)
    let ys = Array.init 256 (\i -> i + 1000)
    let empty: [i64] = []

    let a1 = Iter.slice xs |> Iter.map (\v -> deref v * 2 + 1) |> Iter.to_array
    let a2 = Iter.slice xs |> Iter.skip 100 |> Iter.take 200 |> Iter.enumerate |> Iter.to_array
    let a3 = Iter.zip (Iter.slice xs) (Iter.slice ys) |> Iter.map (\(x, y) -> deref x + deref y) |> Iter.to_array
    let a4 = Iter.chain (Iter.slice xs) (Iter.slice ys) |> Iter.map (\v -> deref v) |> Iter.to_array
    let v5 = Iter.range 10 310 |> Iter.map (\i -> i * 3) |> Iter.to_vec
    let a6 = Iter.slice empty |> Iter.map (\v -> deref v) |> Iter.to_array
    let a7 = Iter.slice xs |> Iter.skip 9999 |> Iter.map (\v -> deref v) |> Iter.to_array

    Test.is_true (
        a1.length == 512 && a1[0] == 1 && a1[511] == 1023
        && a2.length == 200
        && a3.length == 256 && a3[0] == 1000 && a3[255] == 1510
        && a4.length == 768 && a4[0] == 0 && a4[512] == 1000
        && Vec.len v5 == 300
        && a6.length == 0
        && a7.length == 0
    )

test "FP-G09 & FP-G10: Iter.zip and Iter.chain with fold, early exit, and nesting" =
    let a = Array.init 100 (\i -> i + 1)
    let b = Array.init 80 (\i -> i + 101)
    let c = Array.init 40 (\i -> i + 201)

    let mark = Alloc.snapshot ()
    let chain_total = Iter.chain (Iter.slice a) (Iter.slice b) |> Iter.fold (\acc x -> acc + deref x) 0
    let nested_total = Iter.chain (Iter.chain (Iter.slice a) (Iter.slice b)) (Iter.slice c) |> Iter.fold (\acc x -> acc + deref x) 0
    let early_hit = Iter.chain (Iter.slice a) (Iter.slice b) |> Iter.any (\x -> deref (deref x) == 50)
    let late_hit = Iter.chain (Iter.slice a) (Iter.slice b) |> Iter.any (\x -> deref (deref x) == 150)
    let miss = Iter.chain (Iter.slice a) (Iter.slice b) |> Iter.any (\x -> deref (deref x) == 999)
    let zip_total = Iter.zip (Iter.slice a) (Iter.slice b |> Iter.map (\x -> deref x * 2)) |> Iter.fold (\acc (x, y) -> acc + deref x + y) 0
    let used = Alloc.since mark

    let want_a = 100 * 101 / 2
    let want_b = 80 * (101 + 180) / 2
    let want_c = 40 * (201 + 240) / 2
    let want_zip = 80 * 81 / 2 + 2 * want_b
    Test.is_true (
        chain_total == want_a + want_b
        && nested_total == want_a + want_b + want_c
        && early_hit && late_hit && !miss
        && zip_total == want_zip
        && used.allocs == 0
    )

test "FP-G11: O(1) skip and nth on Slice, Range, Vec, RepeatN, and pure Map" =
    let xs = Array.init 1000 (\i -> i * 7)
    let v = Vec.of_array [10, 20, 30, 40, 50]

    let mut it_s1 = Iter.slice xs |> Iter.skip 995
    let s1 = Iter.next it_s1 |> Maybe.map (\r -> deref r) |> Maybe.or (-1)
    let s2 = Iter.slice xs |> Iter.nth 995 |> Maybe.map (\r -> deref r) |> Maybe.or (-1)
    let mut it_s3 = Iter.slice xs |> Iter.skip 1000
    let s3 = Iter.next it_s3 |> Maybe.is_none
    let mut it_s4 = Iter.slice xs |> Iter.map (\r -> deref r + 1) |> Iter.skip 500
    let s4 = Iter.next it_s4 |> Maybe.or (-1)
    let mut it_r1 = Iter.range 0 1000000 |> Iter.skip 999999
    let r1 = Iter.next it_r1 |> Maybe.or (-1)
    let mut it_r2 = Iter.range (-10) 10 |> Iter.skip 15
    let r2 = Iter.next it_r2 |> Maybe.or (-999)
    let mut it_r3 = Iter.range (-10) 10 |> Iter.skip 25
    let r3 = Iter.next it_r3 |> Maybe.is_none
    let mut it_v1 = Vec.iter v |> Iter.skip 3
    let v1 = Iter.next it_v1 |> Maybe.map (\r -> deref r) |> Maybe.or (-1)
    let mut it_rep1 = Iter.repeat_n 1000000 42 |> Iter.skip 999999
    let rep1 = Iter.next it_rep1 |> Maybe.or (-1)
    let mut it_rep2 = Iter.repeat_n 1000000 42 |> Iter.skip 1000000
    let rep2 = Iter.next it_rep2 |> Maybe.is_none

    Test.is_true (
        s1 == 995 * 7
        && s2 == 995 * 7
        && s3
        && s4 == 500 * 7 + 1
        && r1 == 999999
        && r2 == 5
        && r3
        && v1 == 40
        && rep1 == 42
        && rep2
    )

test "FP-G11 regression: side-effecting map before skip executes all skipped prefix effects" =
    let xs = [10, 20, 30, 40, 50, 60]
    let log_count = Atomic.create 0
    let log_sum = Atomic.create 0
    let log_count_ref = ref log_count
    let log_sum_ref = ref log_sum
    let got = Iter.slice xs
        |> Iter.map (\v ->
            let x = deref v
            let _ = Atomic.fetch_add log_count_ref 1
            let _ = Atomic.fetch_add log_sum_ref x
            x * 2)
        |> Iter.skip 4
        |> Iter.to_array
    Test.is_true (Atomic.load log_count == 6 && Atomic.load log_sum == 210 && got == [100, 120])

    let next_count = Atomic.create 0
    let next_count_ref = ref next_count
    let mut next_it = Iter.slice xs
        |> Iter.map (\v ->
            let _ = Atomic.fetch_add next_count_ref 1
            deref v + 1)
        |> Iter.skip 3
    let first_after = Iter.next next_it |> Maybe.or (-1)
    // Must evaluate elements 0, 1, 2 (skipped) and element 3 (yielded) = 4 calls.
    Test.is_true (Atomic.load next_count == 4 && first_after == 41)

    let nth_count = Atomic.create 0
    let nth_count_ref = ref nth_count
    let nth_val = Iter.range 1 10
        |> Iter.map (\x ->
            let _ = Atomic.fetch_add nth_count_ref 1
            x * 10)
        |> Iter.nth 5
        |> Maybe.or (-1)
    // Must evaluate elements 0..=5 = 6 calls.
    Test.is_true (Atomic.load nth_count == 6 && nth_val == 60)
"#;
    run_native_and_wasm(source, 5);

    // FP-G08 allocation count verification at -O3 (where llvm_simplify runs): exact 1 alloc, 0 reallocs.
    let alloc_source = r#"
test "FP-G08a: slice |> map |> to_array allocates once" =
    let xs = Array.init 512 (\i -> i)
    let m1 = Alloc.snapshot ()
    let a1 = Iter.slice xs |> Iter.map (\v -> deref v * 2 + 1) |> Iter.to_array
    let u1 = Alloc.since m1
    // 512 * 8 = 4096 bytes may be stack-promoted on Native (0 heap allocs); 1024 elements (> 4096B)
    // verifies exact-size single heap allocation with zero reallocs on both Native and Wasm32.
    Test.is_true (a1.length == 512 && u1.allocs <= 1 && u1.reallocs == 0)
    let xs_big = Array.init 1024 (\i -> i)
    let m1b = Alloc.snapshot ()
    let a1b = Iter.slice xs_big |> Iter.map (\v -> deref v * 2 + 1) |> Iter.to_array
    let u1b = Alloc.since m1b
    Test.is_true (a1b.length == 1024 && a1b[0] == 1 && a1b[1023] == 2047 && u1b.allocs == 1 && u1b.reallocs == 0)

test "FP-G08b: slice |> skip |> take |> enumerate |> to_array allocates once" =
    let xs = Array.init 1024 (\i -> i)
    let m2 = Alloc.snapshot ()
    let a2 = Iter.slice xs |> Iter.skip 100 |> Iter.take 300 |> Iter.enumerate |> Iter.to_array
    let u2 = Alloc.since m2
    let (i0, r0) = a2[0]
    let (i299, r299) = a2[299]
    Test.is_true (a2.length == 300 && i0 == 0 && deref r0 == 100 && i299 == 299 && deref r299 == 399 && u2.allocs == 1 && u2.reallocs == 0)

test "FP-G08c: zip |> map |> to_array allocates once" =
    let xs = Array.init 1024 (\i -> i)
    let ys = Array.init 600 (\i -> i + 1000)
    let m3 = Alloc.snapshot ()
    let a3 = Iter.zip (Iter.slice xs) (Iter.slice ys) |> Iter.map (\(x, y) -> deref x + deref y) |> Iter.to_array
    let u3 = Alloc.since m3
    Test.is_true (a3.length == 600 && a3[0] == 1000 && a3[599] == 2198 && u3.allocs == 1 && u3.reallocs == 0)

test "FP-G08d: chain |> map |> to_array allocates once" =
    let xs = Array.init 512 (\i -> i)
    let ys = Array.init 256 (\i -> i + 1000)
    let m4 = Alloc.snapshot ()
    let a4 = Iter.chain (Iter.slice xs) (Iter.slice ys) |> Iter.map (\v -> deref v) |> Iter.to_array
    let u4 = Alloc.since m4
    Test.is_true (a4.length == 768 && a4[0] == 0 && a4[767] == 1255 && u4.allocs == 1 && u4.reallocs == 0)

test "FP-G08e: range |> map |> to_vec and empty cases" =
    let xs = Array.init 512 (\i -> i)
    let empty: [i64] = []
    let m5 = Alloc.snapshot ()
    let v5 = Iter.range 10 610 |> Iter.map (\i -> i * 3) |> Iter.to_vec
    let u5 = Alloc.since m5
    Test.is_true (Vec.len v5 == 600 && v5[0] == 30 && v5[599] == 1827 && u5.allocs == 1 && u5.reallocs == 0)

    let m6 = Alloc.snapshot ()
    let a6 = Iter.slice empty |> Iter.map (\v -> deref v) |> Iter.to_array
    let u6 = Alloc.since m6
    Test.is_true (a6.length == 0 && u6.allocs == 0 && u6.reallocs == 0)

    let m7 = Alloc.snapshot ()
    let a7 = Iter.slice xs |> Iter.skip 9999 |> Iter.map (\v -> deref v) |> Iter.to_array
    let u7 = Alloc.since m7
    Test.is_true (a7.length == 0 && u7.allocs == 0 && u7.reallocs == 0)
"#;
    let alloc_mod = tsuzuri::analyze_with_edition(alloc_source, tsuzuri::syntax::Edition::LATEST)
        .unwrap_or_else(|error| panic!("{}: {}", error.code, error.message));
    for target in [
        tsuzuri::driver::Target::Native,
        tsuzuri::driver::Target::Wasm32,
    ] {
        let report = tsuzuri::driver::run_tests(
            &alloc_mod,
            &tsuzuri::driver::TestOptions {
                target,
                optimization: 3,
                ..Default::default()
            },
        )
        .unwrap_or_else(|error| panic!("{target:?} -O3: {}: {}", error.code, error.message));
        assert_eq!(report.results.len(), 5, "{target:?} -O3");
        for result in &report.results {
            assert!(
                result.failure.is_none(),
                "{target:?} -O3 '{}': {:?}\n{}",
                result.case.name,
                result.failure,
                result.output
            );
        }
    }

    // Deterministic LLVM IR check for Iter.chain 2-loop lowering.
    let chain_src = r#"
export def chain_sum :: ref [i64] -> ref [i64] -> i64 = \a b ->
    Iter.chain (Iter.slice a) (Iter.slice b) |> Iter.fold (\acc x -> acc + deref x) 0
"#;
    let chain_mod = tsuzuri::analyze_with_edition(chain_src, tsuzuri::syntax::Edition::LATEST)
        .unwrap_or_else(|error| panic!("{}: {}", error.code, error.message));
    for wasm in [false, true] {
        let ir1 = llvm::emit_target(&chain_mod, llvm::Entry::Library, wasm).unwrap();
        let ir2 = llvm::emit_target(&chain_mod, llvm::Entry::Library, wasm).unwrap();
        assert_eq!(ir1, ir2, "deterministic PS10 chain IR (wasm={wasm})");
    }
}

#[test]
fn c27_seq_terminals_iter_adapters_reductions_and_zero_alloc_window_views() {
    use tsuzuri::diagnostic::DiagnosticKind;

    let source = r#"
test "C27 Phase 1: Seq.fold, Seq.each, Seq.take, Seq.any, and Seq.find" =
    let inf = \() -> Seq.unfold (\n -> Maybe.Some (n, n + 1)) 0
    let finite = \() -> Seq.unfold (\n -> if n < 6 then Maybe.Some (n, n + 1) else Maybe.None) 1

    let taken = inf () |> Seq.take 5 |> Seq.to_array
    let taken_zero = inf () |> Seq.take 0 |> Seq.to_array
    let taken_neg = inf () |> Seq.take (-3) |> Seq.to_array
    let taken_more = finite () |> Seq.take 20 |> Seq.to_array
    let folded = finite () |> Seq.fold (\acc x -> acc * 10 + x) 0
    let any_inf = inf () |> Seq.any (\x -> deref x == 7)
    let any_miss = finite () |> Seq.any (\x -> deref x > 99)
    let found_inf = inf () |> Seq.find (\x -> deref x > 10 && deref x % 3 == 0) |> Maybe.or (-1)
    let found_miss = finite () |> Seq.find (\x -> deref x > 99) |> Maybe.or (-1)

    let mut each_sum = 0
    finite () |> Seq.each (\x -> each_sum += x * 2)

    // GB52: reference elements and function elements in Seq terminals.
    let words = ["aa", "bbb", "cccc"]
    let ref_len = Array.to_seqr words |> Seq.fold (\acc s -> acc + s.length) 0
    let ref_found = Array.to_seqr words |> Seq.find (\s -> s.length == 3) |> Maybe.map (\s -> s.length) |> Maybe.or 0
    let fn_seq = Seq.once (\x -> x + 10)
    let fn_val = fn_seq |> Seq.fold (\acc f -> f acc) 5

    // Owned strings drop cleanly on early short-circuit in Seq.take / Seq.any / Seq.find.
    let mark = Alloc.snapshot ()
    let _hit = Seq.unfold (\n -> Maybe.Some ($"val-{n}", n + 1)) 0 |> Seq.any (\s -> s.length > 5)
    let _t = Seq.unfold (\n -> Maybe.Some ($"val-{n}", n + 1)) 0 |> Seq.take 3 |> Seq.fold (\acc s -> acc + s.length) 0
    let used = Alloc.since mark

    Test.is_true (
        taken == [0, 1, 2, 3, 4]
        && taken_zero.length == 0
        && taken_neg.length == 0
        && taken_more == [1, 2, 3, 4, 5]
        && folded == 12345
        && any_inf && !any_miss
        && found_inf == 12 && found_miss == -1
        && each_sum == 30
        && ref_len == 9 && ref_found == 3 && fn_val == 15
        && used.allocs == used.frees
    )

test "C27 Phase 2: Iter.take_while, skip_while, flat_map, and scan" =
    let xs = [1, 2, 5, 2, 1]
    let tw = Iter.slice xs |> Iter.map (\x -> deref x) |> Iter.take_while (\x -> deref x < 4) |> Iter.to_array
    let sw = Iter.slice xs |> Iter.map (\x -> deref x) |> Iter.skip_while (\x -> deref x < 4) |> Iter.to_array

    // take_while must stay fused after returning None.
    let polls = Atomic.create 0
    let polls_ref = ref polls
    let mut tw_it = Iter.range 0 10
        |> Iter.map (\x -> { let _ = Atomic.fetch_add polls_ref 1; x })
        |> Iter.take_while (\x -> deref x < 2)
    let a = Iter.next tw_it |> Maybe.or (-1)
    let b = Iter.next tw_it |> Maybe.or (-1)
    let c = Iter.next tw_it |> Maybe.is_none
    let d = Iter.next tw_it |> Maybe.is_none

    let fm = Iter.range 0 4 |> Iter.flat_map (\n -> Iter.range 0 n) |> Iter.to_array
    let fm_take = Iter.range 1 10 |> Iter.flat_map (\n -> Iter.range 0 n) |> Iter.take 5 |> Iter.to_array
    let fm_mark = Alloc.snapshot ()
    let fm_sum = Iter.range 0 20 |> Iter.flat_map (\n -> Iter.range 0 n) |> Iter.fold (\acc x -> acc + x) 0
    let fm_used = Alloc.since fm_mark

    let sc = Iter.range 1 4 |> Iter.scan (\acc x -> acc + x) 0 |> Iter.to_array
    let empty_it: Iter.EmptyIter<i64> = Iter.empty()
    let sc_empty = empty_it |> Iter.scan (\acc x -> acc + x) 7 |> Iter.to_array
    let arr_sc = Array.scan (\acc x -> acc + x) 0 [1, 2, 3]

    Test.is_true (
        tw == [1, 2]
        && sw == [5, 2, 1]
        && a == 0 && b == 1 && c && d && Atomic.load polls == 3
        && fm == [0, 0, 1, 0, 1, 2]
        && fm_take == [0, 0, 1, 0, 1]
        && fm_sum == 1140 && fm_used.allocs == 0
        && sc == arr_sc && sc_empty == [7]
    )

test "C27 Phase 2: Iter.windows zero-alloc views match Array.windowed" =
    let xs = Array.init 64 (\i -> i * 3 + 1)
    let empty: [i64] = []

    let mark = Alloc.snapshot ()
    let win_sum = Iter.windows 2 xs |> Iter.fold (\acc w -> acc + w[0] * 7 + w[1]) 0
    let win_eq_len = Iter.windows 64 xs |> Iter.count
    let win_too_big = Iter.windows 65 xs |> Iter.count
    let win_empty = Iter.windows 2 empty |> Iter.count
    let used = Alloc.since mark

    let ref_win_sum = Array.windowed 2 xs |> Array.foldr (\acc w -> acc + w[0] * 7 + w[1]) 0

    Test.is_true (
        win_sum == ref_win_sum
        && win_eq_len == 1 && win_too_big == 0 && win_empty == 0
        && used.allocs == 0 && used.bytes == 0
    )

test "C27 Phase 2: Iter.windows on non-Copy strings zero-alloc" =
    let words = ["one", "two", "three", "four", "five"]
    let mark = Alloc.snapshot ()
    let win_words = Iter.windows 2 words |> Iter.fold (\acc w -> acc + w[0].length + w[1].length) 0
    let used = Alloc.since mark
    Test.is_true (win_words == 31 && used.allocs == 0 && used.bytes == 0)

test "C27 Phase 2: Iter.chunks zero-alloc views match Array.chunk_by_size" =
    let xs = Array.init 64 (\i -> i * 3 + 1)
    let empty: [i64] = []
    let words = ["one", "two", "three", "four", "five"]

    let mark = Alloc.snapshot ()
    let chunk_sum = Iter.chunks 5 xs |> Iter.fold (\acc c -> acc + c.length * 100 + c[0] + c[c.length - 1]) 0
    let chunk_big = Iter.chunks 100 xs |> Iter.count
    let chunk_empty = Iter.chunks 3 empty |> Iter.count
    let chunk_words = Iter.chunks 2 words |> Iter.count
    let used = Alloc.since mark

    let ref_chunk_sum = Array.chunk_by_size 5 xs |> Array.foldr (\acc c -> acc + c.length * 100 + c[0] + c[c.length - 1]) 0

    Test.is_true (
        chunk_sum == ref_chunk_sum
        && chunk_big == 1 && chunk_empty == 0 && chunk_words == 3
        && used.allocs == 0 && used.bytes == 0
    )

test "C27 Phase 2: Iter.sum, Iter.min, Iter.max, and Iter.reduce" =
    let xs = [4, 1, 9, 1, 5]
    let fs = [10000000000000000.0, 1.0, 1.0, -10000000000000000.0]
    let words = ["beta", "alpha", "gamma"]
    let empty_i: Iter.EmptyIter<i64> = Iter.empty()
    let empty_min: Iter.EmptyIter<i64> = Iter.empty()
    let empty_max: Iter.EmptyIter<i64> = Iter.empty()
    let empty_red: Iter.EmptyIter<i64> = Iter.empty()

    let mark = Alloc.snapshot ()
    let s_i = Iter.slice xs |> Iter.map (\x -> deref x) |> Iter.sum
    let s_empty = Iter.sum empty_i
    let s_f = Iter.slice fs |> Iter.map (\x -> deref x) |> Iter.sum
    let arr_s_f = Array.sum fs
    let mn = Iter.slice xs |> Iter.map (\x -> deref x) |> Iter.min |> Maybe.or (-1)
    let mx = Iter.slice xs |> Iter.map (\x -> deref x) |> Iter.max |> Maybe.or (-1)
    let mn_e = Iter.min empty_min |> Maybe.is_none
    let mx_e = Iter.max empty_max |> Maybe.is_none
    let red = Iter.range 1 5 |> Iter.reduce (\acc x -> acc - x) |> Maybe.or 0
    let red_one = Iter.once 42 |> Iter.reduce (\acc x -> acc + x) |> Maybe.or 0
    let red_e = Iter.reduce (\acc x -> acc + x) empty_red |> Maybe.is_none
    let used = Alloc.since mark

    // Non-Copy Ord<string> works with min/max without Copy bound, and borrowed ref string works with take_while/skip_while.
    let tw_words = Iter.slice words |> Iter.take_while (\r -> (deref r).length >= 4) |> Iter.count
    let sw_words = Iter.slice words |> Iter.skip_while (\r -> (deref r).length < 5) |> Iter.count
    let mut wv1 = Vec.of_array ["beta", "alpha", "gamma"]
    let mut wv2 = Vec.of_array ["beta", "alpha", "gamma"]
    let mn_str = Iter.drain_back wv1 |> Iter.min |> Maybe.or ""
    let mx_str = Iter.drain_back wv2 |> Iter.max |> Maybe.or ""

    // GB52: function elements in Iter.reduce.
    let composed = Iter.range 0 3
        |> Iter.map (\i -> if i == 0 then (\x -> x + 1) elif i == 1 then (\x -> x * 2) else (\x -> x + 3))
        |> Iter.reduce (\f g -> \x -> g (f x))
    let f_res = match composed with
        | Maybe.Some h -> h 4
        | Maybe.None -> -1

    Test.is_true (
        s_i == 20 && s_empty == 0 && s_f == arr_s_f
        && mn == 1 && mx == 9 && mn_e && mx_e
        && red == -8 && red_one == 42 && red_e
        && used.allocs == 0
        && tw_words == 3 && sw_words == 2
        && mn_str == "alpha" && mx_str == "gamma"
        && f_res == 13
    )
"#;
    run_native_and_wasm(source, 6);

    // GE03 opacity (E1022) for all 6 new Iter records.
    for (label, bad_src) in [
        (
            "Iter.Windows field",
            "let xs = [1, 2, 3]\nlet w = Iter.windows 2 xs\nw.size",
        ),
        (
            "Iter.Chunks field",
            "let xs = [1, 2, 3]\nlet c = Iter.chunks 2 xs\nc.size",
        ),
        (
            "Iter.TakeWhile field",
            "let it = Iter.range 0 5 |> Iter.take_while (\\x -> deref x < 3)\nit.done",
        ),
        (
            "Iter.SkipWhile field",
            "let it = Iter.range 0 5 |> Iter.skip_while (\\x -> deref x < 3)\nit.skipping",
        ),
        (
            "Iter.FlatMap field",
            "let it = Iter.range 0 3 |> Iter.flat_map (\\n -> Iter.range 0 n)\nit.current",
        ),
        (
            "Iter.Scan field",
            "let it = Iter.range 0 3 |> Iter.scan (\\a x -> a + x) 0\nit.started",
        ),
    ] {
        let err = tsuzuri::analyze_with_edition(bad_src, tsuzuri::syntax::Edition::LATEST)
            .expect_err(&format!("{label} must fail with E1022"));
        assert_eq!(err.code, "E1022", "{label}: {}: {}", err.code, err.message);
        assert_eq!(
            err.kind,
            Some(DiagnosticKind::OpaqueTypeRepresentation.id()),
            "{label}: {:?}",
            err.kind
        );
    }

    // Borrow/escape safety for Iter.windows and Iter.chunks (E1013 / E1014).
    for (label, bad_src, code) in [
        (
            "windows escape",
            "def bad :: unit -> Iter.Windows<i64> = \\() -> { let xs = [1, 2, 3]; Iter.windows 2 xs }\n0",
            "E1013",
        ),
        (
            "chunks escape",
            "def bad :: unit -> Iter.Chunks<i64> = \\() -> { let xs = [1, 2, 3]; Iter.chunks 2 xs }\n0",
            "E1013",
        ),
        (
            "windows mutate while borrowed",
            "let mut xs = [1, 2, 3]\nlet mut w = Iter.windows 2 xs\nxs[0] = 9\nIter.count w",
            "E1014",
        ),
        (
            "Seq.take rejects Rc<i64> (GC79)",
            "let s = Seq.once (Rc.new 7) |> Seq.take 1\nSeq.fold (\\acc r -> acc + Rc.strong_count r) 0 s",
            "E1005",
        ),
    ] {
        let err = tsuzuri::analyze_with_edition(bad_src, tsuzuri::syntax::Edition::LATEST)
            .expect_err(&format!("{label} must fail with {code}"));
        assert_eq!(err.code, code, "{label}: {}: {}", err.code, err.message);
    }

    // Trap verification for Iter.windows 0 and Iter.chunks 0.
    for bad_view in [
        "test \"windows 0 traps\" =\n    let xs = [1, 2, 3]\n    Test.is_true (Iter.count (Iter.windows 0 xs) == 0)",
        "test \"windows -1 traps\" =\n    let xs = [1, 2, 3]\n    Test.is_true (Iter.count (Iter.windows (-1) xs) == 0)",
        "test \"chunks 0 traps\" =\n    let xs = [1, 2, 3]\n    Test.is_true (Iter.count (Iter.chunks 0 xs) == 0)",
        "test \"chunks -2 traps\" =\n    let xs = [1, 2, 3]\n    Test.is_true (Iter.count (Iter.chunks (-2) xs) == 0)",
    ] {
        let m = tsuzuri::analyze_with_edition(bad_view, tsuzuri::syntax::Edition::LATEST)
            .unwrap_or_else(|e| panic!("{bad_view}\n{}: {}", e.code, e.message));
        let report = tsuzuri::driver::run_tests(
            &m,
            &tsuzuri::driver::TestOptions {
                target: tsuzuri::driver::Target::Native,
                optimization: 0,
                ..Default::default()
            },
        )
        .unwrap();
        assert!(
            report.results[0].failure.is_some(),
            "expected trap for: {bad_view}"
        );
    }
}

#[test]
fn ps10_o1_skip_and_prereserve_soundness_regressions() {
    let source = r#"
@inline(never)
def inc_skip_residual :: own i64 -> own i64 -> (i64 * i64) = \rem0 lim ->
    let mut rem = rem0
    let mut i = 0
    while rem > 0 do
        if i < lim then
            i = i + 1
            rem = rem - 1
        else break
    (i, rem)

@inline(never)
def dec_skip_residual :: own i64 -> own i64 -> (i64 * i64) = \rem0 cur0 ->
    let mut rem = rem0
    let mut cur = cur0
    while rem > 0 do
        if cur <= 0 then break
        else
            cur = cur - 1
            rem = rem - 1
    (cur, rem)

@inline(never)
def dec_skip_negative_zero_rem :: own i64 -> own i64 -> (i64 * i64) = \rem0 cur0 ->
    let mut rem = rem0
    let mut cur = cur0
    while rem > 0 do
        if cur <= 0 then
            rem = 0
            break
        else
            cur = cur - 1
            rem = rem - 1
    (cur, rem)

@inline(never)
def post_inc_oob_must_trap :: ref [i64] -> i64 = \xs ->
    let mut rem = 1
    let mut i = 0
    while rem > 0 do
        if i >= 0 && i < xs.length then
            i = i + 1
            let _unused = xs[i]
            rem = rem - 1
        else break
    i

@inline(never)
def conditional_cursor_collect :: own i64 -> [i64] = \lim ->
    let mut out: Vec<i64> = Vec.empty()
    let mut i = 0
    let mut step = 0
    while true do
        if i < lim then
            Vec.push_mut step out
            if (step & 1) == 1 then i = i + 1
            step = step + 1
        else break
    Vec.to_array out

@inline(never)
def mutated_limit_collect :: unit -> [i64] = \() ->
    let mut out: Vec<i64> = Vec.empty()
    let mut i = 0
    let mut limit = 1
    while true do
        if i < limit then
            Vec.push_mut i out
            i = i + 1
            if limit < 3 then limit = limit + 1
        else break
    Vec.to_array out

@inline(never)
def effectful_outer_guard_split :: ref Atomic<i64> -> i64 = \counter ->
    let mut rem = 5
    let mut hits = 0
    while true do
        if Atomic.fetch_add counter 1 >= 2 then break
        elif rem > 0 then
            rem = rem - 1
            hits = hits + 1
        else break
    hits

@inline(never)
def effectful_prereserve_guard :: ref Atomic<i64> -> [i64] = \counter ->
    let mut out: Vec<i64> = Vec.empty()
    let mut i = 0
    if Atomic.fetch_add counter 1 == 0 then
        while true do
            if i < 3 then
                Vec.push_mut i out
                i = i + 1
            else break
    Vec.to_array out

@inline(never)
def peeled_limit_alias_skip :: own i64 -> own i64 -> (i64 * i64) = \rem0 lim ->
    let mut rem = rem0
    let mut i = 0
    while rem > 0 do
        let finish = lim
        if i < finish then
            i = i + 1
            rem = rem - 1
        else break
    (i, rem)

@inline(never)
def continue_before_inc_collect :: unit -> [i64] = \() ->
    let mut out: Vec<i64> = Vec.empty()
    let mut i = 0
    let mut visits = 0
    while true do
        if i < 1 then
            Vec.push_mut visits out
            visits = visits + 1
            if visits < 3 then continue
            i = i + 1
        else break
    Vec.to_array out

@inline(never)
def continue_opposite_inc_collect :: unit -> [i64] = \() ->
    let mut out: Vec<i64> = Vec.empty()
    let mut i = 0
    let mut visits = 0
    while true do
        if i < 1 then
            Vec.push_mut visits out
            visits = visits + 1
            if visits < 3 then continue else i = i + 1
        else break
    Vec.to_array out

union TriState = | Empty | Idle | Active of i64

@inline(never)
def three_variant_option_loop :: unit -> i64 = \() ->
    let mut st = TriState.Empty
    let mut n = 0
    let mut acc = 0
    while true do
        match ref mut st with
        | TriState.Active v ->
            acc = acc + deref v
            st = TriState.Empty
        | _ ->
            if n < 3 then
                n = n + 1
                st = TriState.Active n
            else break
    acc

@inline(never)
def flat_map_conditional_break :: own i64 -> i64 = \stop_at ->
    let mut sum = 0
    for x in Iter.range 1 4 |> Iter.flat_map (\k -> Iter.range (k * 10) (k * 10 + 3)) do
        if x == stop_at then break
        sum = sum + x
    sum

test "PS10 O(1) skip residual counts, negative cursor, conditional step, mutated limit, and effectful guards" =
    let (i1, r1) = inc_skip_residual 5 3
    Test.equal (ref 3i64) (ref i1)
    Test.equal (ref 2i64) (ref r1)

    let (i_alias, r_alias) = peeled_limit_alias_skip 5 3
    Test.equal (ref 3i64) (ref i_alias)
    Test.equal (ref 2i64) (ref r_alias)

    let (c1, r2) = dec_skip_residual 5 3
    Test.equal (ref 0i64) (ref c1)
    Test.equal (ref 2i64) (ref r2)

    let (c_neg, r_neg) = dec_skip_residual 5 (-2)
    Test.equal (ref (-2i64)) (ref c_neg)
    Test.equal (ref 5i64) (ref r_neg)

    let (c_neg2, r_neg2) = dec_skip_negative_zero_rem 5 (-2)
    Test.equal (ref (-2i64)) (ref c_neg2)
    Test.equal (ref 0i64) (ref r_neg2)

    let cond_arr = conditional_cursor_collect 4
    Test.equal (ref 8i64) (ref cond_arr.length)

    let mut_lim = mutated_limit_collect ()
    Test.equal (ref [0i64, 1, 2]) (ref mut_lim)

    let cont1 = continue_before_inc_collect ()
    Test.equal (ref [0i64, 1, 2]) (ref cont1)

    let cont2 = continue_opposite_inc_collect ()
    Test.equal (ref [0i64, 1, 2]) (ref cont2)

    Test.equal (ref 6i64) (ref (three_variant_option_loop ()))
    Test.equal (ref 189i64) (ref (flat_map_conditional_break 999))
    Test.equal (ref 53i64) (ref (flat_map_conditional_break 21))

    let c_outer = Atomic.create 0
    let hits = effectful_outer_guard_split (ref c_outer)
    Test.equal (ref 2i64) (ref hits)
    Test.equal (ref 3i64) (ref (Atomic.load (ref c_outer)))

    let c_guard = Atomic.create 0
    let res = effectful_prereserve_guard (ref c_guard)
    Test.equal (ref [0i64, 1, 2]) (ref res)
    Test.equal (ref 1i64) (ref (Atomic.load (ref c_guard)))
"#;
    run_native_and_wasm(source, 1);

    for (label, trap_source) in [
        (
            "post-increment OOB",
            r#"
@inline(never)
def post_inc_oob_must_trap :: ref [i64] -> i64 = \xs ->
    let mut rem = 1
    let mut i = 0
    while rem > 0 do
        if i >= 0 && i < xs.length then
            i = i + 1
            let _unused = xs[i]
            rem = rem - 1
        else break
    i

test "post-increment out-of-bounds read traps even at -O3" =
    let xs = [42i64]
    Test.is_true (post_inc_oob_must_trap (ref xs) == 1)
"#,
        ),
        (
            "negative-start unguarded lower bound OOB",
            r#"
@inline(never)
def neg_start_oob_must_trap :: ref [i64] -> i64 = \xs ->
    let mut rem = 1
    let mut i = -1
    while rem > 0 do
        if i < xs.length then
            let _unused = xs[i]
            i = i + 1
            rem = rem - 1
        else break
    i

test "negative-start index read traps even at -O3" =
    let xs = [42i64]
    Test.is_true (neg_start_oob_must_trap (ref xs) == 0)
"#,
        ),
        (
            "rational overflow inside skip step",
            r#"
@inline(never)
def rational_overflow_must_trap :: own r64 -> own r64 -> i64 = \a b ->
    let mut rem = 1
    let mut i = 0
    while rem > 0 do
        if i < 2 then
            let _unused = a + b
            i = i + 1
            rem = rem - 1
        else break
    i

test "r64 overflow in skip step traps even at -O3" =
    Test.is_true (rational_overflow_must_trap 9223372036854775807r 1r == 1)
"#,
        ),
    ] {
        let trap_mod =
            tsuzuri::analyze_with_edition(trap_source, tsuzuri::syntax::Edition::LATEST).unwrap();
        for (target, optimization) in [
            (tsuzuri::driver::Target::Native, 0),
            (tsuzuri::driver::Target::Native, 3),
            (tsuzuri::driver::Target::Wasm32, 0),
            (tsuzuri::driver::Target::Wasm32, 3),
        ] {
            let report = tsuzuri::driver::run_tests(
                &trap_mod,
                &tsuzuri::driver::TestOptions {
                    target,
                    optimization,
                    ..Default::default()
                },
            )
            .unwrap();
            assert!(
                report.results[0].failure.is_some(),
                "expected {label} trap on {target:?} -O{optimization}"
            );
        }
    }
}

#[test]
fn ps20_seq_devirtualization_lazy_list_to_seq_and_capacity_hint() {
    let semantic_source = r#"
@inline(never)
def make_dynamic_seq :: ref [i64] -> Seq<i64> = \xs ->
    Array.to_seq xs |> Seq.map (\x -> x * 2 + 1)

@inline(never)
def make_dynamic_filtered_seq :: i64 -> Seq<string> = \n ->
    Seq.unfold (\i -> if i < n then Maybe.Some ($"val-{i}-payload", i + 1) else Maybe.None) 0
        |> Seq.map (\s -> s + "!")
        |> Seq.filter (\s -> s.length > 5)

@inline(never)
def make_dynamic_list_take :: ref [|i64|] -> i64 -> Seq<i64> = \xs k ->
    List.to_seq xs |> Seq.take k

def build_big_list :: i64 -> [|i64|] = \n ->
    let mut xs: [|i64|] = [||]
    let mut i = n
    while i > 0 do
        i = i - 1
        xs = List.cons i xs
    xs

test "List.to_seq and List.to_seqr traverse multi-chunk lists lazily in O(k) without full scan" =
    let big = build_big_list 100000
    let s1 = Alloc.snapshot ()
    let head3 = List.to_seq big |> Seq.take 3 |> Seq.to_array
    let u1 = Alloc.since s1
    Test.equal (ref [0il, 1, 2]) (ref head3)
    // Even at -O0 (boxes + 3-element output), never allocates an O(N) 800KB vector.
    Test.is_true (u1.bytes < 1024 && u1.reallocs == 0)

    let s2 = Alloc.snapshot ()
    let ref_sum = List.to_seqr big |> Seq.take 5 |> Seq.fold (\acc r -> acc + deref r) 0il
    let u2 = Alloc.since s2
    Test.equal (ref 10il) (ref ref_sum)
    Test.is_true (u2.bytes < 1024)

    // Full multi-chunk traversal matches direct `for` loop across all chunk boundaries.
    let medium = build_big_list 10000
    let mut expected = 0il
    for x in medium do expected = expected + x
    let actual_val = List.to_seq medium |> Seq.fold (\acc x -> acc + x) 0il
    let actual_ref = List.to_seqr medium |> Seq.fold (\acc r -> acc + deref r) 0il
    Test.equal (ref expected) (ref actual_val)
    Test.equal (ref expected) (ref actual_ref)

    // Empty and single-element lists.
    let empty: [|i64|] = [||]
    let empty_arr = List.to_seq empty |> Seq.to_array
    Test.equal (ref 0il) (ref empty_arr.length)
    let single = [|42il|]
    let single_arr = List.to_seq single |> Seq.to_array
    Test.equal (ref [42il]) (ref single_arr)

test "dynamic escaping Seq pipelines reserve capacity and clean up on early break" =
    let xs = Array.init 512 (\i -> i)
    let s1 = Alloc.snapshot ()
    let mapped = Seq.to_array (make_dynamic_seq xs)
    let u1 = Alloc.since s1
    Test.equal (ref 512il) (ref mapped.length)
    Test.equal (ref 1il) (ref mapped[0])
    Test.equal (ref 1023il) (ref mapped[511])
    Test.equal (ref 0il) (ref u1.reallocs)

    let big = build_big_list 10000
    let s2 = Alloc.snapshot ()
    let taken = Seq.to_array (make_dynamic_list_take big 16)
    let u2 = Alloc.since s2
    Test.equal (ref 16il) (ref taken.length)
    Test.equal (ref 0il) (ref taken[0])
    Test.equal (ref 15il) (ref taken[15])
    Test.equal (ref 0il) (ref u2.reallocs)
    Test.is_true (u2.bytes < 1024)

    // Dynamic Seq early break frees every remaining box and string cleanly.
    let s3 = Alloc.snapshot ()
    let count =
        let mut seen = 0il
        for word in make_dynamic_filtered_seq 40 do
            Test.is_true (word.length > 5)
            seen = seen + 1
            if seen == 3 then break
        seen
    let u3 = Alloc.since s3
    Test.equal (ref 3il) (ref count)
    Test.equal (ref u3.allocs) (ref u3.frees)

    // Non-Copy state in Seq.unfold still works cleanly without leaks.
    let s4 = Alloc.snapshot ()
    let unfolded_len =
        let seq = Seq.unfold (\st ->
            if st.length >= 4 then Maybe.None
            else Maybe.Some (st.length, st + "a")) ""
        Seq.fold (\acc x -> acc + x) 0il seq
    let u4 = Alloc.since s4
    Test.equal (ref 6il) (ref unfolded_len)
    Test.equal (ref u4.allocs) (ref u4.frees)
"#;
    run_native_and_wasm(semantic_source, 2);

    // At -O3, non-escaping Seq pipelines devirtualize to zero heap allocations for fold/for/any/find
    // and zero reallocations (1 output allocation) for to_array.
    let o3_source = r#"
def build_big_list :: i64 -> [|i64|] = \n ->
    let mut xs: [|i64|] = [||]
    let mut i = n
    while i > 0 do
        i = i - 1
        xs = List.cons i xs
    xs

test "non-escaping Seq pipelines allocate zero times for fold, for, any, and find at -O3" =
    let xs = Array.init 1024 (\i -> i)
    let s1 = Alloc.snapshot ()
    let folded =
        Array.to_seq xs
            |> Seq.filter (\x -> deref x % 2 == 0)
            |> Seq.map (\x -> x * 3 + 1)
            |> Seq.take 100
            |> Seq.fold (\acc x -> acc + x) 0il
    let u1 = Alloc.since s1
    // First 100 even numbers are 0, 2, ..., 198; sum(3*2k + 1, k=0..99) = 6*4950 + 100 = 29800.
    Test.equal (ref 29800il) (ref folded)
    Test.equal (ref 0il) (ref u1.allocs)

    let s2 = Alloc.snapshot ()
    let mut loop_sum = 0il
    let seq =
        Seq.unfold (\i -> if i < 200 then Maybe.Some (i, i + 1) else Maybe.None) 0il
            |> Seq.map (\x -> x * 2)
            |> Seq.filter (\x -> deref x % 4 == 0)
    for v in seq do loop_sum = loop_sum + v
    let u2 = Alloc.since s2
    Test.equal (ref 19800il) (ref loop_sum)
    Test.equal (ref 0il) (ref u2.allocs)

    let s3 = Alloc.snapshot ()
    let hit = Array.to_seq xs |> Seq.map (\x -> x * 2) |> Seq.any (\x -> deref x == 200)
    let found = Array.to_seq xs |> Seq.map (\x -> x * 2) |> Seq.find (\x -> deref x > 100) |> Maybe.or (-1il)
    let u3 = Alloc.since s3
    Test.is_true hit
    Test.equal (ref 102il) (ref found)
    Test.equal (ref 0il) (ref u3.allocs)

test "List.to_seq |> Seq.take 3 |> Seq.to_array allocates only the 3-element output at -O3" =
    let big = build_big_list 100000
    let s0 = Alloc.snapshot ()
    let out = List.to_seq big |> Seq.take 3 |> Seq.to_array
    let u0 = Alloc.since s0
    Test.equal (ref [0il, 1, 2]) (ref out)
    Test.is_true (u0.allocs <= 1 && u0.reallocs == 0 && u0.bytes <= 24)
"#;
    let o3_mod = tsuzuri::analyze_with_edition(o3_source, tsuzuri::syntax::Edition::LATEST)
        .unwrap_or_else(|e| panic!("{}: {}", e.code, e.message));
    for target in [
        tsuzuri::driver::Target::Native,
        tsuzuri::driver::Target::Wasm32,
    ] {
        let report = tsuzuri::driver::run_tests(
            &o3_mod,
            &tsuzuri::driver::TestOptions {
                target,
                optimization: 3,
                ..Default::default()
            },
        )
        .unwrap_or_else(|e| panic!("{target:?} -O3: {}: {}", e.code, e.message));
        assert_eq!(report.results.len(), 2, "{target:?} -O3");
        for result in &report.results {
            assert!(
                result.failure.is_none(),
                "{target:?} -O3 '{}': {:?}\n{}",
                result.case.name,
                result.failure,
                result.output
            );
        }
    }

    // Internal PS20 primitives remain private (`E1022`) outside std.
    for (src, label) in [
        (
            "let mut c = (0il, 0il, 0il)\nList.__step_cursor c [|1il|]",
            "List.__step_cursor",
        ),
        (
            "Seq.__state_mut (\\_e _s -> Maybe.None) () 0il (-1il)",
            "Seq.__state_mut",
        ),
        (
            "let mut s = Seq.once 1il\nSeq.__next_mut s",
            "Seq.__next_mut",
        ),
    ] {
        let err = tsuzuri::analyze_with_edition(src, tsuzuri::syntax::Edition::LATEST)
            .expect_err(&format!("{label} must be private to std"));
        assert_eq!(err.code, "E1022", "{label}: {}", err.message);
    }
}
