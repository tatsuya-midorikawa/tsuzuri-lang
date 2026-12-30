//! D26: compile-time local `Vec<T>` construction, `string`/`utf8string` scanning, `Unicode`
//! classification, and static `.rodata` emission for frozen immutable arrays and structs holding
//! `[T]` (automata / lookup tables).

use std::path::{Path, PathBuf};
use std::process::Command;

use tsuzuri::syntax::Edition;
use tsuzuri::{analyze, analyze_with_edition, check::TypedExprKind, llvm};

fn scratch_dir(label: &str) -> PathBuf {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("target")
        .join("scratch")
        .join(format!("d26-const-eval-{}-{label}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn entry_int(source: &str, edition: Edition) -> u128 {
    let module = analyze_with_edition(source, edition)
        .unwrap_or_else(|error| panic!("{source}\n{}: {}", error.code, error.message));
    let body = &module.functions[module.entry.unwrap()].body;
    let kind = match &body.kind {
        TypedExprKind::Block { bindings, result } if bindings.is_empty() => &result.kind,
        kind => kind,
    };
    match kind {
        TypedExprKind::Int(v) => *v,
        other => panic!("{source}\nexpected Int, got {other:?}"),
    }
}

fn static_lines(source: &str, edition: Edition) -> (String, Vec<String>) {
    let module = analyze_with_edition(source, edition)
        .unwrap_or_else(|error| panic!("{source}\n{}: {}", error.code, error.message));
    let native = llvm::emit_target(&module, llvm::Entry::Library, false).unwrap();
    let wasm = llvm::emit_target(&module, llvm::Entry::Library, true).unwrap();
    assert_eq!(
        native,
        llvm::emit_target(&module, llvm::Entry::Library, false).unwrap(),
        "native IR must be deterministic"
    );
    assert_eq!(
        wasm,
        llvm::emit_target(&module, llvm::Entry::Library, true).unwrap(),
        "wasm IR must be deterministic"
    );
    let extract = |ir: &str| -> Vec<String> {
        ir.lines()
            .filter(|line| line.starts_with("@tz.static."))
            .map(str::to_owned)
            .collect()
    };
    let native_statics = extract(&native);
    let wasm_statics = extract(&wasm);
    let macho = cfg!(target_os = "macos");
    for line in &native_statics {
        assert!(
            line.contains(" = private unnamed_addr constant "),
            "static global must be private unnamed_addr constant: {line}"
        );
        let relocated = line.contains("ptr @tz.static.");
        let has_section = line.contains(", section \"__DATA_CONST,__const\"");
        assert_eq!(
            has_section,
            macho && relocated,
            "unexpected Mach-O section on static constant: {line}"
        );
    }
    let normalized_native: Vec<String> = native_statics
        .iter()
        .map(|line| line.replace(", section \"__DATA_CONST,__const\"", ""))
        .collect();
    assert_eq!(
        normalized_native, wasm_statics,
        "native and wasm static globals must match apart from Mach-O __DATA_CONST,__const"
    );
    (native, native_statics)
}

#[test]
fn local_vec_construction_mutation_and_freeze_to_array() {
    let source = r#"
record Builder { items: Vec<i64>, tag: i64 }

const def build_sequence :: i64 -> [i64]
fn build_sequence n =
    let mut v: Vec<i64> = Vec.with_cap 4
    let initially_empty = Vec.is_empty (ref v)
    let init_cap = Vec.cap (ref v)
    let empty_v: Vec<i64> = Vec.empty()
    let (v_empty_popped, empty_pop) = Vec.pop empty_v
    let empty_pop_ok = match empty_pop with | Maybe.None -> Vec.len (ref v_empty_popped) | Maybe.Some _ -> 99
    for i in 0 ..< n do
        if i % 2 == 0 then Vec.push_mut (i * 10) (ref mut v)
        else Vec.push (i * 10) (ref mut v)
    v[1] = 111
    v[2] += 5
    // Iterating over `v` borrows it without moving it.
    let mut loop_sum = 0
    for x in v do
        loop_sum += x
    let g1 = match Vec.get 1 (ref v) with | Maybe.Some x -> x | Maybe.None -> -1
    let g_oob = match Vec.get 99 (ref v) with | Maybe.Some x -> x | Maybe.None -> 7
    let mut cloned = Vec.clone (ref v)
    cloned = Vec.reserve 10 cloned
    let reserved_cap_ok = if Vec.cap (ref cloned) >= 15 then 1 else 0
    cloned = Vec.swap 0 1 cloned
    cloned = Vec.set 0 (cloned[0] + 1) cloned
    cloned = Vec.push_owned 999 cloned
    let popped = match Vec.pop cloned with
        | (rest, Maybe.Some x) when x < 500 -> (rest, -999)
        | (rest, Maybe.Some x) -> (rest, x)
        | (rest, Maybe.None) -> (rest, 0)
    let (rest, pop_val) = popped
    let mut trimmed = Vec.truncate 2 rest
    trimmed = Vec.clear trimmed
    let after_clear = Vec.len (ref trimmed)
    let mut builder = Builder { items: Vec.of_array [3, 4], tag: 5 }
    Vec.push_mut 6 (ref mut builder.items)
    let b_arr = Vec.to_array builder.items
    Vec.push_mut (if initially_empty then 1 else 0) (ref mut v)
    Vec.push_mut init_cap (ref mut v)
    Vec.push_mut loop_sum (ref mut v)
    Vec.push_mut g1 (ref mut v)
    Vec.push_mut g_oob (ref mut v)
    Vec.push_mut pop_val (ref mut v)
    Vec.push_mut (after_clear + empty_pop_ok + reserved_cap_ok) (ref mut v)
    Vec.push_mut (b_arr[0] + b_arr[1] + b_arr[2] + builder.tag) (ref mut v)
    Vec.to_array v

const BuiltSeq: [i64] = build_sequence 5
const Check: i64 = BuiltSeq.length * 1000000 + BuiltSeq[1] * 1000 + BuiltSeq[2] + BuiltSeq[5] * 10 + BuiltSeq[6] + BuiltSeq[7] + BuiltSeq[8] + BuiltSeq[9] + BuiltSeq[10] + BuiltSeq[11] + BuiltSeq[12]
Check
"#;
    // Initial items after edits: [0, 111, 25, 30, 40], loop_sum = 206
    // Seq = [0, 111, 25, 30, 40, 1, 4, 206, 111, 7, 999, 1, 18] (len 13)
    let expected = 13 * 1_000_000 + 111 * 1000 + 25 + 10 + 4 + 206 + 111 + 7 + 999 + 1 + 18;
    assert_eq!(entry_int(source, Edition::E2028), expected as u128);
}

#[test]
fn string_and_utf8string_scanning_in_const_and_const_def() {
    let source = r#"
const Utf8Len: i64 = Utf8String.len u8"aéあ😀"
const Utf8Chars: i64 = Utf8String.count_chars u8"aéあ😀"
const Utf16Len: i64 = String.len "aéあ😀"
const Utf8Bytes: [ubyte] = Utf8String.to_bytes u8"ab"
const Cmp: i64 = Utf8String.compare u8"abc" u8"abd"

const def scan_utf8 :: utf8string -> [i64]
fn scan_utf8 text =
    let mut out: Vec<i64> = Vec.empty()
    let mut offset = 0
    while offset < Utf8String.len (ref text) do
        let (ch, next) = Utf8String.decode_at offset (ref text)
        let code = Utf8Char.to_u32 ch as i64
        let upper = Utf8Char.to_u32 (Utf8Char.upper ch) as i64
        Vec.push_mut (code * 10 + (next - offset)) (ref mut out)
        if Utf8Char.is_lower ch then
            Vec.push_mut upper (ref mut out)
        offset = next
    let bs = Utf8String.as_bytes (ref text)
    Vec.push_mut (if Utf8String.is_valid bs then bs.length else -1) (ref mut out)
    let roundtrip = match Utf8String.from_slice bs with
        | Maybe.Some s -> Utf8String.compare (ref s) (ref text)
        | Maybe.None -> 99
    Vec.push_mut roundtrip (ref mut out)
    let u16 = String.from_utf8 (ref text)
    let (first_c, next_u16) = String.decode_at 0 (ref u16)
    Vec.push_mut ((Char.to_u16 first_c as i64) * 10 + next_u16) (ref mut out)
    let units = String.to_u16 u16
    let rebuilt = String.of_u16 units
    Vec.push_mut (if String.is_well_formed (ref rebuilt) then rebuilt.length else -1) (ref mut out)
    let back8 = Utf8String.of_str (ref rebuilt)
    Vec.push_mut (Utf8String.len (ref back8)) (ref mut out)
    Vec.to_array out

const Scanned: [i64] = scan_utf8 u8"aéあ😀"
const Total: i64 = Utf8Len * 10000 + Utf8Chars * 1000 + Utf16Len * 100 + (Utf8Bytes[0] as i64) + (Utf8Bytes[1] as i64) + Cmp + Scanned.length + Scanned[0] + Scanned[1] + Scanned[2] + Scanned[3] + Scanned[4] + Scanned[5] + Scanned[6] + Scanned[7] + Scanned[8] + Scanned[9]
Total
"#;
    // "aéあ😀": bytes = 1 + 2 + 3 + 4 = 10, chars = 4, UTF-16 units = 1 + 1 + 1 + 2 = 5
    // Scanned = [97*10+1, 65, 233*10+2, 12354*10+3, 128512*10+4, 10, 0, 97*10+1, 5, 10] (len 10)
    let expected = 10 * 10000
        + 4 * 1000
        + 5 * 100
        + 97
        + 98
        + (-1)
        + 10
        + 971
        + 65
        + 2332
        + 123_543
        + 1_285_124
        + 10
        + 971
        + 5
        + 10;
    assert_eq!(entry_int(source, Edition::E2028), expected as u128);
}

#[test]
fn utf8string_of_str_accepts_well_formed_and_repaired_surrogates() {
    let source = |expr: &str| {
        format!(
            r#"
const def fixed :: unit -> [i8u]
fn fixed _ =
    let s = String.to_well_formed (String.of_u16 [0x41us, 0xDC00us, 0x42us])
    Utf8String.to_bytes (Utf8String.of_str (ref s))

const def paired :: unit -> [i8u]
fn paired _ =
    let s = String.of_u16 [0xD83Dus, 0xDE00us]
    Utf8String.to_bytes (Utf8String.of_str (ref s))

const FIXED: [i8u] = fixed ()
const PAIRED: [i8u] = paired ()

const def pack :: [i8u] -> i64
fn pack bs =
    let mut acc = 0
    for b in bs do
        acc = acc * 256 + (b as i64)
    acc

{expr}
"#
        )
    };
    let fixed_packed: u128 = (0x41u128 << 32) | (0xEF << 24) | (0xBF << 16) | (0xBD << 8) | 0x42;
    let paired_packed: u128 = (0xF0u128 << 24) | (0x9F << 16) | (0x98 << 8) | 0x80;
    assert_eq!(
        entry_int(&source("const R: i64 = pack FIXED\nR"), Edition::E2028),
        fixed_packed
    );
    assert_eq!(
        entry_int(&source("const R: i64 = pack PAIRED\nR"), Edition::E2028),
        paired_packed
    );
}

#[test]
fn utf8string_of_str_lone_surrogate_allowed_when_runtime_only() {
    let source = r#"
const def lone :: unit -> string
fn lone _ = String.of_u16 [0x41us, 0xDC00us, 0x42us]

const def encode :: unit -> [i8u]
fn encode _ =
    let s = lone ()
    Utf8String.to_bytes (Utf8String.of_str (ref s))

let _ = encode ()
0
"#;
    analyze_with_edition(source, Edition::E2028)
        .expect("runtime-only const def must not be const-evaluated");
}

#[test]
fn unicode_classification_and_table_generation_in_const_def() {
    let source = r#"
const Ver: string = Unicode.version ()
const CatA: Unicode.Category = Unicode.category u8'A'
const FoldSigma: utf8char = Unicode.simple_case_fold u8'Σ'
const JoinRanges: Maybe<[(i64 * i64)]> = Unicode.property_ranges "Join_Control"
const NdRanges: Maybe<[(i64 * i64)]> = Unicode.property_ranges "Nd"
const BadRanges: Maybe<[(i64 * i64)]> = Unicode.property_ranges "NoSuchProp"

private const def build_ascii_class_table :: [ubyte]
fn build_ascii_class_table =
    let mut table: Vec<ubyte> = Vec.with_cap 128
    for code in 0 ..< 128 do
        let ch = Utf8Char.of_u32_unchecked (code as i32u)
        let mut flags: ubyte = 0ubyte
        if Unicode.is_alphabetic ch then flags = flags | 1ubyte
        if Unicode.is_whitespace ch then flags = flags | 2ubyte
        if Unicode.is_cased ch then flags = flags | 4ubyte
        match Unicode.category ch with
        | Unicode.Nd -> flags = (flags | 8ubyte)
        | _ -> ()
        Vec.push_mut flags (ref mut table)
    Vec.to_array table

const AsciiClasses: [ubyte] = build_ascii_class_table()

private const def check_unicode :: i64
fn check_unicode =
    let cat_ok = match CatA with | Unicode.Lu -> 1 | _ -> 0
    let fold_ok = if FoldSigma == u8'σ' then 1 else 0
    let join_ok = if Unicode.is_join_control u8'\u{200D}' && !(Unicode.is_join_control u8'A') then 1 else 0
    let ign_ok = if Unicode.is_case_ignorable u8'\u{0301}' && !(Unicode.is_case_ignorable u8'A') then 1 else 0
    let ranges_ok = match JoinRanges with
        | Maybe.Some rs ->
            let (lo, hi) = rs[0]
            if rs.length == 1 && lo == 8204 && hi == 8205 then 1 else 0
        | Maybe.None -> 0
    let nd_ok = match NdRanges with
        | Maybe.Some rs ->
            let (lo, hi) = rs[0]
            if rs.length > 50 && lo == 48 && hi == 57 then 1 else 0
        | Maybe.None -> 0
    let bad_ok = match BadRanges with | Maybe.None -> 1 | Maybe.Some _ -> 0
    let folds = Unicode.simple_case_folding ()
    let (f0, f1) = folds[0]
    let folding_ok = if folds.length > 1000 && f0 == 65 && f1 == 97 then 1 else 0
    let cls_a = AsciiClasses[65] as i64 // alphabetic(1) | cased(4) = 5
    let cls_sp = AsciiClasses[32] as i64 // whitespace(2) = 2
    let cls_7 = AsciiClasses[55] as i64 // Nd(8) = 8
    cat_ok + fold_ok + join_ok + ign_ok + ranges_ok + nd_ok + bad_ok + folding_ok + Ver.length * 10 + cls_a * 100 + cls_sp * 1000 + cls_7 * 10000

const ResultVal: i64 = check_unicode()
export def read_class :: i64 -> i64
fn read_class idx = (AsciiClasses[idx] as i64) + ResultVal
read_class 65
"#;
    let expected = 8 + 6 * 10 + 5 * 100 + 2 * 1000 + 8 * 10000;
    // Also verify compile-time Unicode evaluation leaves zero runtime unicode tables linked.
    let (ir, statics) = static_lines(source, Edition::E2028);
    assert!(
        !ir.contains("@tz.unicode.table."),
        "compile-time-only Unicode usage must not link runtime unicode tables:\n{ir}"
    );
    assert!(
        statics.iter().any(|line| line.contains("[128 x i8]")),
        "AsciiClasses should be emitted as static 128-byte .rodata global: {statics:?}"
    );
    // Check that ResultVal folded to the exact expected integer literal in the IR.
    assert!(
        ir.contains(&expected.to_string()),
        "expected folded ResultVal {expected} in IR"
    );
}

#[test]
fn static_rodata_automaton_and_nested_arrays_emit_zero_alloc_ir() {
    let source = r#"
record Automaton {
    transitions: [i32],
    accept: [bool],
    classes: [ubyte; 256],
    state_count: i64,
    start: i64,
}

// Compiles a literal/class pattern (`\d`, `\w`, `\s`, or literal ASCII byte) into a flat DFA
// stored entirely in `.rodata` via `const`.
const def compile_dfa :: utf8string -> Automaton
fn compile_dfa pattern =
    let mut classes: [ubyte; 256] = FixedArray.init (\i ->
        let ch = Utf8Char.of_u32_unchecked (i as i32u)
        let mut mask: ubyte = 0ubyte
        if Unicode.is_alphabetic ch then mask = mask | 1ubyte
        if Unicode.is_whitespace ch then mask = mask | 2ubyte
        if Utf8Char.is_digit ch then mask = mask | 4ubyte
        mask
    )
    let mut states: Vec<i32> = Vec.empty()
    let mut accept: Vec<bool> = Vec.empty()
    let mut state_count = 1
    let mut offset = 0
    // Pre-allocate state 0 transitions (256 entries initialized to -1).
    for _ in 0 ..< 256 do
        Vec.push_mut (-1i32) (ref mut states)
    Vec.push_mut false (ref mut accept)

    let mut cur = 0
    while offset < Utf8String.len (ref pattern) do
        let b = pattern[offset]
        let next_state = state_count
        state_count += 1
        for _ in 0 ..< 256 do
            Vec.push_mut (-1i32) (ref mut states)
        Vec.push_mut false (ref mut accept)
        if b == 92ubyte && offset + 1 < Utf8String.len (ref pattern) then
            let kind = pattern[offset + 1]
            for c in 0 ..< 256 do
                let ok =
                    if kind == 100ubyte then (classes[c] & 4ubyte) != 0ubyte
                    elif kind == 115ubyte then (classes[c] & 2ubyte) != 0ubyte
                    else (classes[c] & 1ubyte) != 0ubyte
                if ok then states[cur * 256 + c] = next_state as i32
            offset += 2
        else
            states[cur * 256 + (b as i64)] = next_state as i32
            offset += 1
        cur = next_state
    accept[cur] = true
    Automaton {
        transitions: Vec.to_array states,
        accept: Vec.to_array accept,
        classes: classes,
        state_count: state_count,
        start: 0,
    }

const Dfa: Automaton = compile_dfa u8"ab\\d"
const Matrix: [[i32]] = [[10i32, 20i32], [], [30i32, 40i32, 50i32]]
const SomeTable: Maybe<[i32]> = Maybe.Some [7i32, 8i32, 9i32]
const NoneTable: Maybe<[i32]> = Maybe.None

def get_dfa :: unit -> ref Automaton
fn get_dfa _ = ref Dfa

def get_transitions :: unit -> ref [i32]
fn get_transitions _ = ref Dfa.transitions

def get_row :: unit -> ref [i32]
fn get_row _ = ref Matrix[2]

export def dfa_accepts :: ref utf8string -> bool
fn dfa_accepts input =
    let dfa = get_dfa ()
    let mut state = dfa.start
    for i in 0 ..< input.length do
        let byte = input[i] as i64
        let next = dfa.transitions[state * 256 + byte] as i64
        if next < 0 then
            state = -1
            break
        state = next
    state >= 0 && dfa.accept[state]

export def matrix_probe :: i64 -> i64
fn matrix_probe idx =
    let row = get_row ()
    let trans = get_transitions ()
    let m0 = Matrix[0][1] as i64
    let r = row[idx] as i64
    let opt = if Maybe.is_some (ref SomeTable) then 1 else 0
    let none = if Maybe.is_none (ref NoneTable) then 1 else 0
    m0 + r + trans.length + opt + none

export def maybe_table_owned :: i64
fn maybe_table_owned =
    let opt = match ref SomeTable with
        | Maybe.Some xs -> xs[0] as i64
        | Maybe.None -> 0
    let none = match ref NoneTable with
        | Maybe.Some xs -> xs.length
        | Maybe.None -> 1
    opt + none
"#;
    let (ir, statics) = static_lines(source, Edition::E2028);
    // Must contain backing `.sub.<k>.data` globals AND struct/nested globals in `.rodata`.
    assert!(
        statics
            .iter()
            .any(|l| l.contains(".sub.") && l.contains(".data = private unnamed_addr constant")),
        "nested array backing globals missing:\n{}",
        statics.join("\n")
    );
    assert!(
        statics
            .iter()
            .any(|l| l.contains("%tz.record.Main.Automaton")),
        "Automaton struct static global missing:\n{}",
        statics.join("\n")
    );
    assert!(
        statics.iter().any(|l| l.contains("{ ptr null, i64 -1 }")),
        "Maybe.None negative-length niche static missing:\n{}",
        statics.join("\n")
    );
    // Inspect the emitted `dfa_accepts` and `matrix_probe` functions: ZERO `@tz.alloc` / `@tz.free`.
    for fn_marker in ["@tz.fn.Main.dfa_accepts(", "@tz.fn.Main.matrix_probe("] {
        let start = ir
            .find(fn_marker)
            .unwrap_or_else(|| panic!("missing {fn_marker} in IR"));
        let rest = &ir[start..];
        let end = rest.find("\n}\n").unwrap_or(rest.len());
        let fn_ir = &rest[..end];
        assert!(
            !fn_ir.contains("@tz.alloc") && !fn_ir.contains("@tz.free"),
            "{fn_marker} must allocate and free 0 times:\n{fn_ir}"
        );
    }
}

#[test]
fn native_and_wasm_dfa_zero_alloc_drop_safety_and_concurrency() {
    let dir = scratch_dir("e2e");
    let native_dir = dir.join("native");
    let wasm_dir = dir.join("wasm");
    std::fs::create_dir_all(&native_dir).unwrap();
    std::fs::create_dir_all(&wasm_dir).unwrap();
    let manifest = "[package]\nname = \"d26-e2e\"\nversion = \"0.1.0\"\n";
    std::fs::write(native_dir.join("Tsuzuri.toml"), manifest).unwrap();
    std::fs::write(wasm_dir.join("Tsuzuri.toml"), manifest).unwrap();

    let shared_lib = r#"
record Automaton {
    transitions: [i32],
    accept: [bool],
    classes: [ubyte; 256],
    state_count: i64,
    start: i64,
}

const def compile_dfa :: utf8string -> Automaton
fn compile_dfa pattern =
    let classes: [ubyte; 256] = FixedArray.init (\i ->
        let ch = Utf8Char.of_u32_unchecked (i as i32u)
        let mut mask: ubyte = 0ubyte
        if Unicode.is_alphabetic ch then mask = mask | 1ubyte
        if Unicode.is_whitespace ch then mask = mask | 2ubyte
        if Utf8Char.is_digit ch then mask = mask | 4ubyte
        mask
    )
    let mut states: Vec<i32> = Vec.empty()
    let mut accept: Vec<bool> = Vec.empty()
    let mut state_count = 1
    for _ in 0 ..< 256 do
        Vec.push_mut (-1i32) (ref mut states)
    Vec.push_mut false (ref mut accept)
    let mut cur = 0
    let mut offset = 0
    while offset < Utf8String.len (ref pattern) do
        let b = pattern[offset]
        let next_state = state_count
        state_count += 1
        for _ in 0 ..< 256 do
            Vec.push_mut (-1i32) (ref mut states)
        Vec.push_mut false (ref mut accept)
        if b == 92ubyte && offset + 1 < Utf8String.len (ref pattern) then
            let kind = pattern[offset + 1]
            for c in 0 ..< 256 do
                let ok =
                    if kind == 100ubyte then (classes[c] & 4ubyte) != 0ubyte
                    elif kind == 115ubyte then (classes[c] & 2ubyte) != 0ubyte
                    else (classes[c] & 1ubyte) != 0ubyte
                if ok then states[cur * 256 + c] = next_state as i32
            offset += 2
        else
            states[cur * 256 + (b as i64)] = next_state as i32
            offset += 1
        cur = next_state
    accept[cur] = true
    Automaton {
        transitions: Vec.to_array states,
        accept: Vec.to_array accept,
        classes: classes,
        state_count: state_count,
        start: 0,
    }

const Dfa: Automaton = compile_dfa u8"t\\w\\s\\d"
const Matrix: [[i32]] = [[1i32, 2i32], [], [3i32, 4i32, 5i32]]
const MaybeTbl: Maybe<[i32]> = Maybe.Some [10i32, 20i32, 30i32]
const NoneTbl: Maybe<[i32]> = Maybe.None
const ConstCatA: Unicode.Category = Unicode.category u8'A'
const ConstAlphaKanji: bool = Unicode.is_alphabetic u8'漢'
const ConstSpaceIdeographic: bool = Unicode.is_whitespace u8'\u{3000}'
const ConstFoldSigma: utf8char = Unicode.simple_case_fold u8'Σ'
const ConstJoinRanges: Maybe<[(i64 * i64)]> = Unicode.property_ranges "Join_Control"

def dfa_match :: ref Automaton -> ref utf8string -> bool
fn dfa_match dfa input =
    let mut state = dfa.start
    for i in 0 ..< input.length do
        let byte = input[i] as i64
        let next = dfa.transitions[state * 256 + byte] as i64
        if next < 0 then
            state = -1
            break
        state = next
    state >= 0 && dfa.accept[state]

def clone_and_drop_owned :: i64 -> i64
fn clone_and_drop_owned seed =
    let owned_dfa = deref (ref Dfa)
    let owned_trans = Dfa.transitions
    let owned_row = Matrix[2]
    let owned_opt = deref (ref MaybeTbl)
    let owned_none = deref (ref NoneTbl)
    let opt_sum = match owned_opt with
        | Maybe.Some xs -> (xs[0] + xs[1] + xs[2]) as i64
        | Maybe.None -> 0
    let none_flag = match owned_none with
        | Maybe.Some _ -> 0
        | Maybe.None -> 1
    owned_dfa.state_count + owned_trans.length + (owned_row[seed % 3] as i64) + opt_sum + none_flag

export def verify_all :: i64 -> i64
fn verify_all seed =
    // 1. Compare compile-time `const Dfa` against runtime `compile_dfa` on matching & non-matching inputs.
    let pat = if seed >= 0 then u8"t\\w\\s\\d" else u8""
    let rt_dfa = compile_dfa pat
    let s1 = u8"ta 7"
    let s2 = u8"tZ\t0"
    let s3 = u8"t9 7"
    let s4 = u8"ta 7x"
    let s5 = u8"ta "
    let m_ok =
        (dfa_match (ref Dfa) (ref s1) == dfa_match (ref rt_dfa) (ref s1))
        && dfa_match (ref Dfa) (ref s1)
        && (dfa_match (ref Dfa) (ref s2) == dfa_match (ref rt_dfa) (ref s2))
        && dfa_match (ref Dfa) (ref s2)
        && (dfa_match (ref Dfa) (ref s3) == dfa_match (ref rt_dfa) (ref s3))
        && !(dfa_match (ref Dfa) (ref s3))
        && !(dfa_match (ref Dfa) (ref s4))
        && !(dfa_match (ref Dfa) (ref s5))
    // 2. Compare compile-time Unicode results against runtime Unicode calls.
    let rt_cat = Unicode.category (if seed >= 0 then u8'A' else u8'B')
    let rt_alpha = Unicode.is_alphabetic (if seed >= 0 then u8'漢' else u8'0')
    let rt_ws = Unicode.is_whitespace (if seed >= 0 then u8'\u{3000}' else u8'x')
    let rt_fold = Unicode.simple_case_fold (if seed >= 0 then u8'Σ' else u8'a')
    let rt_jr = Unicode.property_ranges (if seed >= 0 then "Join_Control" else "")
    let jr_eq = match (ConstJoinRanges, rt_jr) with
        | (Maybe.Some a, Maybe.Some b) ->
            let (a0, a1) = a[0]
            let (b0, b1) = b[0]
            a.length == b.length && a0 == b0 && a1 == b1
        | _ -> false
    let u_ok = (ConstCatA == rt_cat) && (ConstAlphaKanji == rt_alpha) && (ConstSpaceIdeographic == rt_ws) && (ConstFoldSigma == rt_fold) && jr_eq
    // 3. Matrix & clone/drop safety check.
    let mat_sum = (Matrix[0][0] + Matrix[0][1] + Matrix[2][0] + Matrix[2][1] + Matrix[2][2]) as i64 + Matrix[1].length
    let owned_sum = clone_and_drop_owned seed
    if m_ok && u_ok then mat_sum * 10000 + owned_sum else -1
"#;

    // Native harness checks:
    // - exact result of `verify_all`,
    // - `Alloc.measure` proves 0 allocs and 0 frees for `dfa_match (ref Dfa)` & `Matrix` reads,
    // - `Alloc.measure` proves `allocs > 0 && allocs == frees && live == 0` for `clone_and_drop_owned`,
    // - concurrent read-only sharing across `Parallel.init` (4 workers x 200 lookups) has zero races.
    let native_src = format!(
        r#"{shared_lib}
def main :: [string] -> i32
fn main args =
    let seed = args.length
    let base = verify_all seed
    let sample = u8"ta 7"
    let (search_stats, matched) = Alloc.measure (\() ->
        let mut hits = 0
        for _ in 0 ..< 50 do
            if dfa_match (ref Dfa) (ref sample) then hits += 1
            hits += (Matrix[2][1] as i64)
        hits
    )
    let (clone_stats, owned_res) = Alloc.measure (\() -> clone_and_drop_owned seed)
    let worker_sums = Parallel.init 4 (\w ->
        let mut acc = 0
        for i in 0 ..< 200 do
            acc += (Dfa.transitions[(i % 256)] as i64) + (Dfa.classes[(i + w) % 256] as i64) + (Matrix[2][i % 3] as i64)
        acc
    )
    let ch: Channel<i64> = Channel.make 4
    for w in 0 ..< 4 do
        let tx = Channel.share (ref ch)
        tzroutine {{
            let s = u8"ta 7"
            let mut count = 0
            for i in 0 ..< 25 do
                if dfa_match (ref Dfa) (ref s) then count += 1
                let owned_copy = deref (ref Dfa)
                let trans_copy = Dfa.transitions
                count += owned_copy.state_count + trans_copy.length - 1285
            Channel.send (ref tx) (count + w - w)
        }}
    let mut routine_total = 0
    for _ in 0 ..< 4 do
        routine_total += Maybe.or 0 (Channel.recv (ref ch))
    let workers_ok = worker_sums.length == 4 && routine_total == 100
    // Expected: mat_sum = 1+2+3+4+5+0 = 15; owned_sum = 5 + 1280 + 3 + 60 + 1 = 1349 -> base = 151349
    let ok =
        base == 151349
        && matched == 50 * 5
        && search_stats.allocs == 0
        && search_stats.frees == 0
        && clone_stats.allocs > 0
        && clone_stats.allocs == clone_stats.frees
        && owned_res == 1349
        && workers_ok
    if ok then 0i32 else 1i32
"#
    );

    std::fs::write(native_dir.join("Main.tz"), &native_src).unwrap();
    std::fs::write(wasm_dir.join("Main.tz"), shared_lib).unwrap();
    let bin = env!("CARGO_BIN_EXE_tsuzuri");

    for opt in ["-O0", "-O3"] {
        let exe = dir.join(if cfg!(windows) {
            format!("d26{opt}.exe")
        } else {
            format!("d26{opt}")
        });
        let build = Command::new(bin)
            .args(["build", "--no-cache", "--allocator", "counting", opt, "-o"])
            .arg(&exe)
            .arg(&native_dir)
            .output()
            .unwrap();
        assert!(
            build.status.success(),
            "native build {opt} failed:\n{}",
            String::from_utf8_lossy(&build.stderr)
        );
        let run = Command::new(&exe).output().unwrap();
        assert!(
            run.status.success(),
            "native run {opt} failed (code {:?}):\nstdout:\n{}\nstderr:\n{}",
            run.status.code(),
            String::from_utf8_lossy(&run.stdout),
            String::from_utf8_lossy(&run.stderr)
        );

        let wasm = dir.join(format!("d26{opt}.wasm"));
        let wasm_build = Command::new(bin)
            .args(["build", "--target", "wasm32", "--no-cache", opt, "-o"])
            .arg(&wasm)
            .arg(&wasm_dir)
            .output()
            .unwrap();
        assert!(
            wasm_build.status.success(),
            "wasm build {opt} failed:\n{}",
            String::from_utf8_lossy(&wasm_build.stderr)
        );
        let js = "const fs=require('node:fs');\
             const m=new WebAssembly.Module(fs.readFileSync(process.argv[1]));\
             if(WebAssembly.Module.imports(m).length!==0)process.exit(2);\
             const r=new WebAssembly.Instance(m).exports.tz_verify_all(0n);\
             process.stdout.write(String(r));";
        let wasm_run = Command::new("node")
            .args(["-e", js])
            .arg(&wasm)
            .output()
            .unwrap();
        assert!(
            wasm_run.status.success(),
            "wasm run {opt} failed (code {:?}):\nstdout:\n{}\nstderr:\n{}",
            wasm_run.status.code(),
            String::from_utf8_lossy(&wasm_run.stdout),
            String::from_utf8_lossy(&wasm_run.stderr)
        );
        assert_eq!(
            String::from_utf8_lossy(&wasm_run.stdout).trim(),
            "151349",
            "wasm {opt} mismatch"
        );
    }

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn const_eval_rejects_vec_escape_limits_traps_and_invalid_borrows() {
    // 1. Exposing Vec in a `const` or `const def` signature is rejected with `E1026`.
    for (source, expected) in [
        ("const Bad: Vec<i64> = Vec.empty()\n0", "phase-1 const"),
        ("const Bad: [Vec<i64>] = []\n0", "freeze Vec"),
        (
            "record HasVec { v: Vec<i64> }\nconst Bad: Maybe<HasVec> = Maybe.None\n0",
            "freeze Vec",
        ),
        (
            "const def bad :: i64 -> Vec<i64>\nfn bad n = Vec.with_cap n\n0",
            "plain values",
        ),
        // 2. Virtual Vec element count (> 262,144) and virtual byte limit (> 16 MiB) trigger E1026.
        (
            "const def huge_cap :: [i64]\nfn huge_cap =\n    let v: Vec<i64> = Vec.with_cap 300000\n    Vec.to_array v\nconst V: [i64] = huge_cap()\nV.length",
            "compiler limit",
        ),
        (
            "const def huge_bytes :: [[i64; 16]]\nfn huge_bytes =\n    let v: Vec<[i64; 16]> = Vec.with_cap 200000\n    Vec.to_array v\nconst V: [[i64; 16]] = huge_bytes()\nV.length",
            "compiler limit",
        ),
        (
            "const def runaway_push :: [i64]\nfn runaway_push =\n    let mut v: Vec<i64> = Vec.empty()\n    while true do\n        Vec.push_mut 1 (ref mut v)\n    Vec.to_array v\nconst V: [i64] = runaway_push()\nV.length",
            "compiler limit",
        ),
        // 3. Vec / string / char runtime traps become compile-time E1026 diagnostics.
        (
            "const def neg_cap :: [i64]\nfn neg_cap =\n    let v: Vec<i64> = Vec.with_cap (-1)\n    Vec.to_array v\nconst V: [i64] = neg_cap()\nV.length",
            "negative Vec capacity",
        ),
        (
            "const def oob_vec :: i64\nfn oob_vec =\n    let mut v: Vec<i64> = Vec.of_array [1, 2]\n    v[5]\nconst V: i64 = oob_vec()\nV",
            "index out of bounds",
        ),
        (
            "const def oob_vec_write :: i64\nfn oob_vec_write =\n    let mut v: Vec<i64> = Vec.of_array [1, 2]\n    v[2] = 9\n    v[0]\nconst V: i64 = oob_vec_write()\nV",
            "index out of bounds",
        ),
        (
            "const def bad_utf8_boundary :: i64\nfn bad_utf8_boundary =\n    let s = u8\"é\"\n    let (_, next) = Utf8String.decode_at 1 (ref s)\n    next\nconst V: i64 = bad_utf8_boundary()\nV",
            "UTF-8",
        ),
        (
            "const def bad_utf8_oob :: i64\nfn bad_utf8_oob =\n    let s = u8\"a\"\n    let (_, next) = Utf8String.decode_at 5 (ref s)\n    next\nconst V: i64 = bad_utf8_oob()\nV",
            "index out of bounds",
        ),
        (
            "const def bad_scalar :: utf8char\nfn bad_scalar = Utf8Char.of_u32_unchecked 0xD800i32u\nconst V: utf8char = bad_scalar()\n0",
            "invalid Unicode scalar",
        ),
        (
            "const ENCODED: utf8string = Utf8String.of_str (ref \"A\\uDC00B\")\n0",
            "unpaired surrogate",
        ),
        (
            "const def lone :: unit -> string\nfn lone _ = String.of_u16 [0x41us, 0xDC00us, 0x42us]\nconst def encode :: unit -> [i8u]\nfn encode _ =\n    let s = lone ()\n    Utf8String.to_bytes (Utf8String.of_str (ref s))\nconst BYTES: [i8u] = encode ()\n0",
            "unpaired surrogate",
        ),
        (
            "const S: string = String.of_u16 [0xD800us]\nconst E: utf8string = Utf8String.of_str (ref S)\n0",
            "unpaired surrogate",
        ),
        (
            "const S: string = String.of_u16 [0xD800us, 0x41us]\nconst E: utf8string = Utf8String.of_str (ref S)\n0",
            "unpaired surrogate",
        ),
        (
            "const S: string = String.of_u16 [0x41us, 0xDBFFus]\nconst E: utf8string = Utf8String.of_str (ref S)\n0",
            "unpaired surrogate",
        ),
        (
            "const S: string = String.of_u16 [0xDC00us, 0xD800us]\nconst E: utf8string = Utf8String.of_str (ref S)\n0",
            "unpaired surrogate",
        ),
        (
            "const S: string = String.of_u16 [0xD800us, 0xD83Dus, 0xDE00us]\nconst E: utf8string = Utf8String.of_str (ref S)\n0",
            "unpaired surrogate",
        ),
        (
            "const LONE: string = \"A\\uDC00B\"\nconst ENCODED: utf8string = (ref LONE) |> Utf8String.of_str\n0",
            "unpaired surrogate",
        ),
        (
            "const def head :: own string -> i64 -> utf8string = \\title count ->\n    match String.sub 0 count title with\n    | Some part -> Utf8String.of_str part\n    | None -> u8\"\"\nconst HEAD: utf8string = head \"ab😀cd\" 3\n0",
            "unpaired surrogate",
        ),
    ] {
        let error = analyze_with_edition(source, Edition::E2028).expect_err(source);
        assert_eq!(error.code, "E1026", "{source}\n{error:?}");
        assert!(
            error.message.contains(expected),
            "{source}\nexpected '{expected}', got: {}",
            error.message
        );
    }

    // 4. Use-after-move of local `Vec` and mutating immutable `let v` report ownership errors.
    let uam = analyze_with_edition(
        "const def bad_uam :: i64\nfn bad_uam =\n    let v: Vec<i64> = Vec.empty()\n    let a = Vec.to_array v\n    let b = Vec.to_array v\n    a.length + b.length\nconst V: i64 = bad_uam()\nV",
        Edition::E2028,
    )
    .expect_err("use-after-move must fail");
    assert_eq!(uam.code, "E1012", "{uam:?}");

    let immut_push = analyze_with_edition(
        "const def bad_immut :: [i64]\nfn bad_immut =\n    let v: Vec<i64> = Vec.empty()\n    Vec.push_mut 1 (ref mut v)\n    Vec.to_array v\nconst V: [i64] = bad_immut()\nV.length",
        Edition::E2028,
    )
    .expect_err("push_mut on immutable let must fail");
    assert!(
        matches!(immut_push.code, "E1012" | "E1014"),
        "{immut_push:?}"
    );

    // 5. Exclusive borrow / mutation of a static automaton is rejected.
    for source in [
        "record A { xs: [i32] }\nconst D: A = A { xs: [1i32, 2i32] }\nlet r = ref mut D\nr.xs.length",
        "record A { xs: [i32] }\nconst D: A = A { xs: [1i32, 2i32] }\nD.xs[0] = 9i32\nD.xs[0]",
    ] {
        let err = analyze(source).expect_err(source);
        assert!(
            matches!(err.code, "E1012" | "E1013" | "E1014"),
            "{source}\n{err:?}"
        );
    }
}

#[test]
fn const_eval_accepts_unqualified_clone_string_implicit_and_explicit_borrow() {
    let source = r#"
const Base: string = "hello"
const Implicit: string = strdup "world"
const Explicit: string = strdup (ref Base)
const def dup :: string -> string
fn dup s = strdup (ref s)
const ViaDef: string = dup "ok"
const TotalLen: i64 = String.len (ref Implicit) + String.len (ref Explicit) + String.len (ref ViaDef)
export def main_len :: i64
fn main_len = TotalLen
"#;
    let module = analyze_with_edition(source, Edition::E2028)
        .unwrap_or_else(|e| panic!("{}: {}", e.code, e.message));
    for wasm in [false, true] {
        let ir = llvm::emit_target(&module, llvm::Entry::Library, wasm).unwrap();
        assert!(ir.contains("ret i64 12"), "wasm={wasm}\n{ir}");
    }
}

#[test]
fn const_eval_utf8_valid_up_to_direct_piped_and_const_def() {
    let source = r#"
const Direct: i64 = Utf8String.valid_up_to [0x61ubyte, 0xFFubyte]
const Piped: i64 = [0x61ubyte, 0x62ubyte, 0xE6ubyte, 0x97ubyte] |> Utf8String.valid_up_to
const AllOk: i64 = "hello"B |> Utf8String.valid_up_to
const def check_bytes :: [ubyte] -> i64
fn check_bytes bs = Utf8String.valid_up_to (ref bs) + ((ref bs) |> Utf8String.valid_up_to)
const ViaDef: i64 = check_bytes [0xC3ubyte, 0xA9ubyte, 0xE0ubyte, 0x80ubyte]
const Total: i64 = Direct * 1000 + Piped * 100 + AllOk * 10 + ViaDef
export def total_up_to :: i64
fn total_up_to = Total
"#;
    let module = analyze_with_edition(source, Edition::E2028)
        .unwrap_or_else(|e| panic!("{}: {}", e.code, e.message));
    // Direct = 1, Piped = 2, AllOk = 5, ViaDef = 2 + 2 = 4 -> 1254
    for wasm in [false, true] {
        let ir = llvm::emit_target(&module, llvm::Entry::Library, wasm).unwrap();
        assert!(ir.contains("ret i64 1254"), "wasm={wasm}\n{ir}");
    }
}

#[test]
fn const_eval_while_condition_jump_targets_enclosing_loop() {
    let source = r#"
const def counted :: i64 -> i64 = \stop ->
    let mut total = 0
    for k in 0 ..< 3 do
        while { total = total + 1; if k == stop then break; false } do break
        total = total + 10
    total

const def skip_in_while_cond :: i64 -> i64 = \skip ->
    let mut total = 0
    for k in 0 ..< 4 do
        while { total = total + 1; if k == skip then continue; false } do break
        total = total + 10
    total

const def outer_while_cond_jump :: i64 -> i64 = \mode ->
    let mut outer = 0
    let mut total = 0
    while outer < 4 do
        outer = outer + 1
        let mut inner = 0
        while {
            inner = inner + 1
            total = total + 1
            if mode == 0 && outer == 2 && inner == 2 then break
            if mode == 1 && outer == 2 && inner == 2 then continue
            inner < 3
        } do
            total = total + 100
        total = total + 1000
    total

const def inner_while_body_jump :: unit -> i64 = \() ->
    let mut total = 0
    for k in 0 ..< 3 do
        let mut i = 0
        while i < 5 do
            i = i + 1
            if i == 2 then continue
            if i == 4 then break
            total = total + i
        total = total + 100
    total

const BROKEN: i64 = counted 1
const COUNTED_ZERO: i64 = counted 0
const COUNTED_TWO: i64 = counted 2
const COUNTED_NONE: i64 = counted 5
const FOR_CONT: i64 = skip_in_while_cond 1
const WHILE_BREAK: i64 = outer_while_cond_jump 0
const WHILE_CONT: i64 = outer_while_cond_jump 1
const BODY_JUMPS: i64 = inner_while_body_jump ()

export def const_broken :: i64 = BROKEN
export def const_zero :: i64 = COUNTED_ZERO
export def const_two :: i64 = COUNTED_TWO
export def const_none :: i64 = COUNTED_NONE
export def const_for_cont :: i64 = FOR_CONT
export def const_while_break :: i64 = WHILE_BREAK
export def const_while_cont :: i64 = WHILE_CONT
export def const_body_jumps :: i64 = BODY_JUMPS

@inline(never)
def number :: i64 -> i64 = \n -> n

def main :: unit -> i32 = \() ->
    let ok =
        BROKEN == 12
        && BROKEN == counted (number 1)
        && COUNTED_ZERO == 1
        && COUNTED_ZERO == counted (number 0)
        && COUNTED_TWO == 23
        && COUNTED_TWO == counted (number 2)
        && COUNTED_NONE == 33
        && COUNTED_NONE == counted (number 5)
        && FOR_CONT == 34
        && FOR_CONT == skip_in_while_cond (number 1)
        && WHILE_BREAK == 1305
        && WHILE_BREAK == outer_while_cond_jump (number 0)
        && WHILE_CONT == 3711
        && WHILE_CONT == outer_while_cond_jump (number 1)
        && BODY_JUMPS == 312
        && BODY_JUMPS == inner_while_body_jump ()
    if ok then 0i32 else 1i32
"#;

    let module = analyze(source).unwrap_or_else(|e| panic!("{}: {}", e.code, e.message));
    let ir = llvm::emit_target(&module, llvm::Entry::Library, false).unwrap();
    for (name, expected) in [
        ("const_broken", 12i64),
        ("const_zero", 1),
        ("const_two", 23),
        ("const_none", 33),
        ("const_for_cont", 34),
        ("const_while_break", 1305),
        ("const_while_cont", 3711),
        ("const_body_jumps", 312),
    ] {
        let target = format!("@tz.fn.Main.{name}(");
        let body = ir
            .lines()
            .skip_while(|line| !(line.starts_with("define ") && line.contains(&target)))
            .skip(1)
            .take_while(|line| !line.starts_with('}'))
            .collect::<Vec<_>>()
            .join("\n");
        assert!(
            body.contains(&format!("ret i64 {expected}")),
            "expected {name} to fold to {expected}, got:\n{body}"
        );
    }

    let dir = scratch_dir("ga57");
    let main_path = dir.join("Main.tz");
    std::fs::write(&main_path, source).unwrap();
    let bin = env!("CARGO_BIN_EXE_tsuzuri");
    for opt in ["-O0", "-O3"] {
        let exe = dir.join(if cfg!(windows) {
            format!("ga57{opt}.exe")
        } else {
            format!("ga57{opt}")
        });
        let build = Command::new(bin)
            .args(["build", "--no-cache", opt, "-o"])
            .arg(&exe)
            .arg(&dir)
            .output()
            .unwrap();
        assert!(
            build.status.success(),
            "build {opt} failed:\n{}",
            String::from_utf8_lossy(&build.stderr)
        );
        let run = Command::new(&exe).output().unwrap();
        assert!(
            run.status.success(),
            "run {opt} failed (code {:?}):\nstdout:\n{}\nstderr:\n{}",
            run.status.code(),
            String::from_utf8_lossy(&run.stdout),
            String::from_utf8_lossy(&run.stderr)
        );
    }
    let _ = std::fs::remove_dir_all(&dir);

    for bad in [
        "const def bad :: unit -> i64 = \\() ->\n    while { break; false } do ()\n    0\nconst X: i64 = bad ()\nX",
        "const def bad :: unit -> i64 = \\() ->\n    while { continue; false } do ()\n    0\nconst X: i64 = bad ()\nX",
        "def bad :: unit -> i64 = \\() ->\n    while { break; false } do ()\n    0\nbad ()",
        "def bad :: unit -> i64 = \\() ->\n    while { continue; false } do ()\n    0\nbad ()",
    ] {
        let error = analyze(bad).expect_err(bad);
        assert_eq!(error.code, "E1023", "{bad}\n{error:?}");
    }
}

#[test]
fn ga65_fill_lambda_return_stays_in_element_and_preserves_depth() {
    let source = r#"record Point { x: i64, y: i64 } deriving (Eq)

const def sum_fill :: i64 -> i64 = \n ->
    let xs = new [i64](n, \i -> if i == 1 then return 99 else i)
    xs[0] + xs[1] + xs[2]

const def sum_fixed :: unit -> i64 = \_ ->
    let xs: [i64; 3] = FixedArray.init (\i -> if i == 1 then return 77 else i)
    xs[0] + xs[1] + xs[2]

const def sum_fixed_pipe :: unit -> i64 = \_ ->
    let xs: [i64; 3] = (\i -> if i == 1 then return 88 else i) |> FixedArray.init
    xs[0] + xs[1] + xs[2]

const def fill_type_escape :: i64 -> [i64] = \n ->
    new [i64](n, \i -> if i == 1 then return 99 else i)

const def primes :: i64 -> i64 = \n ->
    let prime = new [bool](n, \i ->
        if i < 2 then return false
        for d in 2 ..< i do
            if i % d == 0 then return false
        true)
    let mut count = 0
    for p in prime do
        if p then count = count + 1
    count

const def mixed_bytes :: i64 -> [i64] = \n ->
    let _bs = new [ubyte](2, \i -> if i == 0 then return 7uy else 1uy)
    new [i64](n, \i -> i + 10)

const def make_point :: i64 -> Point = \n ->
    let xs = new [i64](n, \i -> if i == 0 then return 5 else i)
    Point { x: xs[0], y: xs[1] }

const def scalar_with_arr :: i64 -> i64 = \n ->
    let xs = new [[i64]](n, \i -> if i == 0 then return [4, 5] else [i])
    xs[0][0] + xs[0][1]

const def len_const_fn :: i64 -> i64 = \n ->
    let xs = new [i64](n, \i -> if i == 0 then return 1 else i)
    xs.length

const def len_bool_fn :: i64 -> i64 = \n ->
    let bs = new [bool](n, \i -> if i == 0 then return true else false)
    if bs[0] then 3 else 1

const def control_forms :: i64 -> i64 = \n ->
    let xs = new [i64](n, \i ->
        if i == 0 then
            let mut k = 0
            while k < 3 do
                if k == 2 then return 20 + k
                k = k + 1
            0
        elif i == 1 then
            match i with
            | 1 -> return 31
            | _ -> 0
        elif i == 2 then
            1 + (if i == 2 then return 500 else i)
        else
            let pair = [i, if i == 3 then return 44 else 0]
            pair[0])
    xs[0] + xs[1] + xs[2] + xs[3]

const def add_one :: i64 -> i64 = \x -> x + 1

const def arg_and_nested :: i64 -> i64 = \n ->
    let outer = new [i64](n, \i ->
        let mid = new [i64](2, \j ->
            let inner = new [i64](2, \k ->
                if k == 1 then return (i + j + 10) else k)
            if j == 1 then return (inner[0] + inner[1]) else inner[1])
        add_one (if i == 1 then return (mid[0] + mid[1]) else mid[1]))
    outer[0] + outer[1]

const def rec down :: i64 -> i64 = \n ->
    if n == 0 then return 1
    let below = new [i64](1, \i -> down (n - 1) + i)
    below[0] + 1

const A: i64 = sum_fill 3
const B: i64 = sum_fixed ()
const BP: i64 = sum_fixed_pipe ()
const ESCAPED: [i64] = fill_type_escape 3
const C: [i64; 3] = FixedArray.init (\i -> if i == 1 then return 99 else i)
const COUNT: i64 = primes 100
const MB: [i64] = mixed_bytes 2
const PT: Point = make_point 2
const SA: i64 = scalar_with_arr 2
const N: i64 = len_const_fn 3
const NB: i64 = len_bool_fn 2
const CF: i64 = control_forms 4
const AN: i64 = arg_and_nested 2
const DEPTH: i64 = down 100

def read_i64 :: ref i64 -> i64 = \v -> deref v

def main :: unit -> i32 = \() ->
    let sized: [i64; N] = FixedArray.init (\i -> i)
    let sized_b: [i64; NB] = FixedArray.init (\i -> i)
    assert (A == sum_fill 3 && A == 101)
    assert (B == sum_fixed () && B == 79)
    assert (BP == sum_fixed_pipe () && BP == 90)
    assert (ESCAPED == fill_type_escape 3 && ESCAPED == [0, 99, 2])
    assert (C[0] == 0 && C[1] == 99 && C[2] == 2)
    assert (read_i64 (ref COUNT) == primes 100 && COUNT == 25)
    assert (MB == mixed_bytes 2 && MB == [10, 11])
    assert (PT.x == 5 && PT.y == 1 && PT == make_point 2)
    assert (SA == scalar_with_arr 2 && SA == 9)
    assert (sized.length == 3 && sized_b.length == 3)
    assert (CF == control_forms 4 && CF == (22 + 31 + 500 + 44))
    assert (AN == arg_and_nested 2 && AN == (12 + 23))
    assert (DEPTH == 101)
    0
"#;
    let module = analyze(source).unwrap_or_else(|e| panic!("{source}\n{e:?}"));
    for wasm in [false, true] {
        let ir = llvm::emit_target(&module, llvm::Entry::Library, wasm).unwrap();
        assert_eq!(
            ir,
            llvm::emit_target(&module, llvm::Entry::Library, wasm).unwrap()
        );
    }

    let dir = scratch_dir("ga65");
    std::fs::write(dir.join("Main.tz"), source).unwrap();
    let bin = env!("CARGO_BIN_EXE_tsuzuri");
    for opt in ["-O0", "-O3"] {
        let exe = dir.join(if cfg!(windows) {
            format!("ga65{opt}.exe")
        } else {
            format!("ga65{opt}")
        });
        let build = Command::new(bin)
            .args(["build", "--no-cache", opt, "-o"])
            .arg(&exe)
            .arg(&dir)
            .output()
            .unwrap();
        assert!(
            build.status.success(),
            "build {opt} failed:\n{}",
            String::from_utf8_lossy(&build.stderr)
        );
        let run = Command::new(&exe).output().unwrap();
        assert!(
            run.status.success(),
            "run {opt} failed:\nstdout:\n{}\nstderr:\n{}",
            String::from_utf8_lossy(&run.stdout),
            String::from_utf8_lossy(&run.stderr)
        );
    }
    let _ = std::fs::remove_dir_all(&dir);

    let err =
        analyze("const X: i64 = if true then return 5 else 1\nX\n").expect_err("top-level return");
    assert_eq!(err.code, "E1026", "{err:?}");
}

#[test]
fn ga79_vec_holding_locals_in_match_for_and_field_assign() {
    let inspect_cases = [
        (
            "peek_minimal",
            r#"
    let t = (v, 5)
    let k = match t with | (_, m) -> m
    let (w, _) = t
    k + Vec.len (ref w)"#,
            6u128,
        ),
        (
            "tuple_match_twice",
            r#"
    let t = (v, 5)
    let k = match t with | (_, m) -> m
    let k2 = match t with | (_, m) -> m + 1
    k + k2"#,
            11,
        ),
        (
            "record_match",
            r#"
    let b = Box { items: v, tag: 5 }
    let k = match b with | Box { tag: m } -> m
    k + Vec.len (ref b.items)"#,
            6,
        ),
        (
            "maybe_match",
            r#"
    let mv: Maybe<Vec<i64>> = Maybe.Some v
    let k = match mv with | Maybe.Some _ -> 1 | Maybe.None -> 0
    let k2 = match mv with | Maybe.Some x -> Vec.len (ref x) | Maybe.None -> 0
    k + k2"#,
            2,
        ),
        (
            "vec_match_wild",
            r#"
    let k = match v with | _ -> 5
    k + Vec.len (ref v)"#,
            6,
        ),
        (
            "if_let",
            r#"
    let mv: Maybe<Vec<i64>> = Maybe.Some v
    let k = if let Maybe.Some _ = mv then 1 else 0
    let k2 = match mv with | Maybe.Some x -> Vec.len (ref x) | Maybe.None -> 0
    k + k2"#,
            2,
        ),
        (
            "loop_match",
            r#"
    let t = (v, 5)
    let mut s = 0
    for _ in 0 ..< 3 do
        s = s + (match t with | (_, m) -> m)
    s"#,
            15,
        ),
        (
            "for_array_of_vec",
            r#"
    let a = [v]
    let mut s = 0
    for x in a do
        s = s + Vec.len (ref x)
    s + a.length"#,
            2,
        ),
        (
            "guard_fail",
            r#"
    let t = (v, 5)
    let k = match t with
            | (_, m) when m > 100 -> 1
            | _ -> 2
    let (w, _) = t
    k + Vec.len (ref w)"#,
            3,
        ),
        (
            "let_wild",
            r#"
    let t = (v, 5)
    let (_, m) = t
    let (w, _) = t
    m + Vec.len (ref w)"#,
            6,
        ),
        (
            "let_else",
            r#"
    let mv: Maybe<Vec<i64>> = Maybe.Some v
    let Maybe.Some _ = mv else return 0
    let k2 = match mv with | Maybe.Some x -> Vec.len (ref x) | Maybe.None -> 0
    k2 + 1"#,
            2,
        ),
        (
            "while_let",
            r#"
    let mv: Maybe<Vec<i64>> = Maybe.Some v
    let mut i = 0
    while let Maybe.Some _ = mv do
        i = i + 1
        if i >= 2 then break else ()
    let k2 = match mv with | Maybe.Some x -> Vec.len (ref x) | Maybe.None -> 0
    i + k2"#,
            3,
        ),
        (
            "arm_reads_local",
            r#"
    let b = Box { items: v, tag: 5 }
    match b with
    | Box { tag: m } -> m + Vec.len (ref b.items)"#,
            6,
        ),
        (
            "arm_mutates_local",
            r#"
    let k = match v with | _ -> { Vec.push_mut 9 (ref mut v); 5 }
    k + Vec.len (ref v)"#,
            7,
        ),
        (
            "ctl_place_match",
            r#"
    let b = Box { items: v, tag: 5 }
    let k = match b.tag with | m -> m
    k + Vec.len (ref b.items)"#,
            6,
        ),
        (
            "ctl_frozen_tuple",
            r#"
    let t = (n, 5)
    let k = match t with | (_, m) -> m
    let (w, _) = t
    k + w - 2"#,
            6,
        ),
        (
            "ctl_for_vec",
            r#"
    let mut s = 0
    for x in v do
        s = s + x
    s + Vec.len (ref v)"#,
            4,
        ),
    ];
    for (name, body, expected) in inspect_cases {
        let source = format!(
            "record Box {{ items: Vec<i64>, tag: i64 }}\nconst def f :: i64 -> i64\nfn f n =\n    let mut v: Vec<i64> = Vec.empty()\n    Vec.push_mut n (ref mut v)\n{body}\nconst C: i64 = f 3\nC\n"
        );
        assert_eq!(entry_int(&source, Edition::E2028), expected, "{name}");
    }

    let assign_cases = [
        (
            "fill_minimal",
            r#"
    let mut h = Holder { slot: Maybe.None, n: 1 }
    h.slot = Maybe.Some v
    match h.slot with
    | Maybe.Some w -> Vec.len (ref w) + h.n
    | Maybe.None -> 0"#,
            2u128,
        ),
        (
            "array_elem",
            r#"
    let mut a: [Maybe<Vec<i64>>] = new [Maybe<Vec<i64>>](2, \_ -> Maybe.None)
    a[1] = Maybe.Some v
    match a[1] with
    | Maybe.Some w -> Vec.len (ref w) + a.length
    | Maybe.None -> 0"#,
            3,
        ),
        (
            "vec_element_record",
            r#"
    let mut hs: Vec<Holder> = Vec.empty()
    Vec.push_mut (Holder { slot: Maybe.None, n: 1 }) (ref mut hs)
    hs[0].slot = Maybe.Some v
    match hs[0].slot with
    | Maybe.Some w -> Vec.len (ref w) + hs[0].n
    | Maybe.None -> 0"#,
            2,
        ),
        (
            "nested_field",
            r#"
    let mut g = Outer { inner: Holder { slot: Maybe.None, n: 1 }, k: 7 }
    g.inner.slot = Maybe.Some v
    match g.inner.slot with
    | Maybe.Some w -> Vec.len (ref w) + g.inner.n
    | Maybe.None -> 0"#,
            2,
        ),
        (
            "fixed_array_elem",
            r#"
    let mut fa: [Maybe<Vec<i64>>; 2] = FixedArray.init (\_ -> Maybe.None)
    fa[0] = Maybe.Some v
    match fa[0] with
    | Maybe.Some w -> Vec.len (ref w) + 2
    | Maybe.None -> 0"#,
            3,
        ),
        (
            "array_2d",
            r#"
    let mut g: [[Maybe<Vec<i64>>]] = new [[Maybe<Vec<i64>>]](2, \_ -> new [Maybe<Vec<i64>>](2, \_ -> Maybe.None))
    g[1][0] = Maybe.Some v
    match g[1][0] with
    | Maybe.Some w -> Vec.len (ref w) + g.length
    | Maybe.None -> 0"#,
            3,
        ),
        (
            "array_of_record",
            r#"
    let mut hs: [Holder] = new [Holder](2, \_ -> Holder { slot: Maybe.None, n: 1 })
    hs[1].slot = Maybe.Some v
    match hs[1].slot with
    | Maybe.Some w -> Vec.len (ref w) + hs[0].n
    | Maybe.None -> 0"#,
            2,
        ),
        (
            "ctl_whole_local",
            r#"
    let mut m: Maybe<Vec<i64>> = Maybe.None
    m = Maybe.Some v
    match m with
    | Maybe.Some w -> Vec.len (ref w) + 1
    | Maybe.None -> 0"#,
            2,
        ),
        (
            "ctl_record_update_expr",
            r#"
    let h = Holder { slot: Maybe.None, n: 1 }
    let h2 = { h with slot = Maybe.Some v }
    match h2.slot with
    | Maybe.Some w -> Vec.len (ref w) + h2.n
    | Maybe.None -> 0"#,
            2,
        ),
        (
            "ctl_record_built_with_vec",
            r#"
    let mut u: Vec<i64> = Vec.empty()
    let mut h = Holder { slot: Maybe.Some v, n: 1 }
    h.slot = Maybe.Some u
    match h.slot with
    | Maybe.Some w -> Vec.len (ref w) + h.n
    | Maybe.None -> 0"#,
            1,
        ),
        (
            "ctl_assign_none",
            r#"
    let mut h = Holder { slot: Maybe.None, n: 1 }
    h.slot = Maybe.None
    h.n = 4
    match h.slot with
    | Maybe.Some w -> Vec.len (ref w) + h.n
    | Maybe.None -> h.n + Vec.len (ref v)"#,
            5,
        ),
    ];
    for (name, body, expected) in assign_cases {
        let source = format!(
            "record Holder {{ slot: Maybe<Vec<i64>>, n: i64 }}\nrecord Outer {{ inner: Holder, k: i64 }}\nconst def fill :: i64 -> i64\nfn fill n =\n    let mut v: Vec<i64> = Vec.empty()\n    Vec.push_mut n (ref mut v)\n{body}\nconst C: i64 = fill 3\nC\n"
        );
        assert_eq!(entry_int(&source, Edition::E2028), expected, "{name}");
    }

    // Patterns that move the `Vec` out still reject subsequent reads with E1012.
    for prefix in ["const def", "def"] {
        let source = format!(
            "{prefix} peek :: i64 -> i64\nfn peek n =\n    let mut v: Vec<i64> = Vec.empty()\n    Vec.push_mut n (ref mut v)\n    let t = (v, 5)\n    let k = match t with | (w0, m) -> m + Vec.len (ref w0)\n    let (w, _) = t\n    k + Vec.len (ref w)\npeek 3\n"
        );
        let err = analyze_with_edition(&source, Edition::E2028).expect_err(prefix);
        assert_eq!(err.code, "E1012", "{prefix}: {err:?}");
    }

    // Matching a Vec-holding local 1,000 times and destructuring a tuple holding a 2,000-element
    // Vec both stay within the evaluation budget (shallow Rc clone cost).
    let loop_wild = r#"
const def f :: i64 -> i64
fn f n =
    let mut v: Vec<i64> = Vec.empty()
    Vec.push_mut n (ref mut v)
    let mut s = 0
    for _ in 0 ..< 1000 do
        s = s + (match v with | _ -> 1)
    s + Vec.len (ref v)
const C: i64 = f 3
C
"#;
    assert_eq!(entry_int(loop_wild, Edition::E2028), 1001);

    let big_tuple = r#"
const def run :: i64 -> i64 = \n ->
    let mut v: Vec<i64> = Vec.empty()
    for i in 0 ..< 2000 do Vec.push_mut i (ref mut v)
    let mut state = (v, 0i64)
    for _ in 0 ..< n do
        let (acc, count) = state
        state = (acc, count + 1)
    let (acc, count) = state
    count + Vec.len (ref acc)
const TOTAL: i64 = run 1000
TOTAL
"#;
    assert_eq!(entry_int(big_tuple, Edition::E2028), 3000);

    let push_1400 = r#"
const def run :: i64 -> i64 = \n ->
    let mut v: Vec<i64> = Vec.empty()
    let mut state = (v, 0i64)
    for i in 0 ..< n do
        let (acc0, j) = state
        let mut acc = acc0
        Vec.push_mut i (ref mut acc)
        state = (acc, j + 1)
    let (acc, j) = state
    j + Vec.len (ref acc)
const TOTAL: i64 = run 1400
TOTAL
"#;
    assert_eq!(entry_int(push_1400, Edition::E2028), 2800);
}

#[test]
fn gc50_const_char_ascii_and_fixed_rational_binary_casts() {
    // 1. Char ASCII functions in `const`, `const def`, and `pure (char -> bool)` across 14 chars.
    // 2. All 32 cast combinations across `{f16, f32, f64, f128}` <-> `{fix64<2>, fix128<4>, r64, r128}`,
    //    checking bit-exact equality between compile-time `const` / `const def` and runtime `as`
    //    across 0, -0, ties-to-even midpoints, subnormals, min/max/saturation, ±Inf, and NaN.
    let source = r#"
const CH_UP_T: char = Char.upper 't'
const CH_LO_Q: char = Char.lower 'Q'
const CH_DIG_7: bool = Char.is_digit '7'
const CH_LOW_A: bool = Char.is_lower 'a'
const CH_UPP_Z: bool = Char.is_upper 'Z'
const CH_ALP_G: bool = Char.is_alpha 'g'

const def char_digest :: own char -> i64 = \c ->
    let d = if Char.is_digit c then 1 else 0
    let lo = if Char.is_lower c then 2 else 0
    let up = if Char.is_upper c then 4 else 0
    let al = if Char.is_alpha c then 8 else 0
    d + lo + up + al + (Char.to_u16 (Char.upper c) as i64) * 16 + (Char.to_u16 (Char.lower c) as i64) * 1048576

def rt_char_digest :: own char -> i64 = \c ->
    let d = if Char.is_digit c then 1 else 0
    let lo = if Char.is_lower c then 2 else 0
    let up = if Char.is_upper c then 4 else 0
    let al = if Char.is_alpha c then 8 else 0
    d + lo + up + al + (Char.to_u16 (Char.upper c) as i64) * 16 + (Char.to_u16 (Char.lower c) as i64) * 1048576

const CHAR_SAMPLES: [char] = ['/', '0', '9', ':', '@', 'A', 'Z', '[', '`', 'a', 'z', '{', 'é', 'É']

const def all_char_digests :: [char] -> [i64] = \xs ->
    new [i64](xs.length, \i -> char_digest xs[i])

const CONST_CHAR_DIGESTS: [i64] = all_char_digests CHAR_SAMPLES

def apply_pure :: pure (char -> bool) -> char -> bool = \f c -> f c

def same_f16 :: f16 -> f16 -> bool = \a b ->
    a == b && (if a == 0.0f16 then (1.0f16 / a) == (1.0f16 / b) else true)
def same_f32 :: f32 -> f32 -> bool = \a b ->
    a == b && (if a == 0.0f32 then (1.0f32 / a) == (1.0f32 / b) else true)
def same_f64 :: f64 -> f64 -> bool = \a b ->
    a == b && (if a == 0.0 then (1.0 / a) == (1.0 / b) else true)
def same_f128 :: f128 -> f128 -> bool = \a b ->
    a == b && (if a == 0.0f128 then (1.0f128 / a) == (1.0f128 / b) else true)
def same_r64 :: r64 -> r64 -> bool = \a b ->
    Rational.num a == Rational.num b && Rational.den a == Rational.den b
def same_r128 :: r128 -> r128 -> bool = \a b ->
    Rational.num a == Rational.num b && Rational.den a == Rational.den b

// Ticket repros + const def declarations
const PRICE: fix64<2> = 12.50
const PRICE_F: f64 = PRICE as f64
const RATE: f64 = 0.375
const EXACT: r64 = RATE as r64
const def to_float :: fix64<2> -> f64 = \price -> price as f64

// 16 fixed/rat -> binary float const defs
const def fx64_f16 :: fix64<2> -> f16 = \x -> x as f16
const def fx64_f32 :: fix64<2> -> f32 = \x -> x as f32
const def fx64_f64 :: fix64<2> -> f64 = \x -> x as f64
const def fx64_f128 :: fix64<2> -> f128 = \x -> x as f128
const def fx128_f16 :: fix128<4> -> f16 = \x -> x as f16
const def fx128_f32 :: fix128<4> -> f32 = \x -> x as f32
const def fx128_f64 :: fix128<4> -> f64 = \x -> x as f64
const def fx128_f128 :: fix128<4> -> f128 = \x -> x as f128
const def r64_f16 :: r64 -> f16 = \x -> x as f16
const def r64_f32 :: r64 -> f32 = \x -> x as f32
const def r64_f64 :: r64 -> f64 = \x -> x as f64
const def r64_f128 :: r64 -> f128 = \x -> x as f128
const def r128_f16 :: r128 -> f16 = \x -> x as f16
const def r128_f32 :: r128 -> f32 = \x -> x as f32
const def r128_f64 :: r128 -> f64 = \x -> x as f64
const def r128_f128 :: r128 -> f128 = \x -> x as f128

// 16 binary float -> fixed/rat const defs
const def f16_fx64 :: f16 -> fix64<2> = \x -> x as fix64<2>
const def f32_fx64 :: f32 -> fix64<2> = \x -> x as fix64<2>
const def f64_fx64 :: f64 -> fix64<2> = \x -> x as fix64<2>
const def f128_fx64 :: f128 -> fix64<2> = \x -> x as fix64<2>
const def f16_fx128 :: f16 -> fix128<4> = \x -> x as fix128<4>
const def f32_fx128 :: f32 -> fix128<4> = \x -> x as fix128<4>
const def f64_fx128 :: f64 -> fix128<4> = \x -> x as fix128<4>
const def f128_fx128 :: f128 -> fix128<4> = \x -> x as fix128<4>
const def f16_r64 :: f16 -> r64 = \x -> x as r64
const def f32_r64 :: f32 -> r64 = \x -> x as r64
const def f64_r64 :: f64 -> r64 = \x -> x as r64
const def f128_r64 :: f128 -> r64 = \x -> x as r64
const def f16_r128 :: f16 -> r128 = \x -> x as r128
const def f32_r128 :: f32 -> r128 = \x -> x as r128
const def f64_r128 :: f64 -> r128 = \x -> x as r128
const def f128_r128 :: f128 -> r128 = \x -> x as r128

const FX64_VALS: [fix64<2>] = [
    0.00, 12.50, -12.50, 0.01, -0.01, 2049.00, 2051.00,
    65519.99, 65520.00, -65520.00, 16777217.00, 16777219.00,
    92233720368547758.07, -92233720368547758.08
]
const FX128_VALS: [fix128<4>] = [
    0.0000, 12.5000, -12.5000, 0.0001, -0.0001, 2049.0000, 65520.0000,
    16777217.0000, 9007199254740993.0000, 100000000000000000000000.0001,
    -100000000000000000000000.0001
]
const FX128_TINY_POS: fix128<38> = 0.00000000000000000000000000000000000001
const FX128_TINY_NEG: fix128<38> = -0.00000000000000000000000000000000000001
const TINY_POS_F16: f16 = FX128_TINY_POS as f16
const TINY_NEG_F16: f16 = FX128_TINY_NEG as f16
const TINY_POS_F32: f32 = FX128_TINY_POS as f32
const TINY_NEG_F32: f32 = FX128_TINY_NEG as f32
const TINY_POS_F64: f64 = FX128_TINY_POS as f64
const TINY_POS_F128: f128 = FX128_TINY_POS as f128

const R64_VALS: [r64] = [
    0r64, 3r64 / 8r64, -3r64 / 8r64, 1r64 / 3r64, -1r64 / 3r64,
    1r64 / 33554432r64, 1r64 / 33554431r64, -1r64 / 33554432r64,
    2049r64, 2051r64, 65520r64, -65520r64, 16777217r64, 9007199254740993r64
]
const R128_VALS: [r128] = [
    0r128, 3r128 / 8r128, -3r128 / 8r128, 1r128 / 3r128, -1r128 / 3r128,
    1r128 / 33554432r128, 1r128 / 33554431r128, -1r128 / 33554432r128,
    2049r128, 65520r128, 16777217r128, 9007199254740993r128,
    1r128 / 100000000000000000000000000000000000000r128
]

const F16_VALS: [f16] = [
    0.0f16, -0.0f16, 0.375f16, -0.375f16, 12.5f16, 0.005f16, 0.015f16,
    (1.0f16 / 4096.0f16) / 4096.0f16, -(1.0f16 / 4096.0f16) / 4096.0f16, 65504.0f16, -65504.0f16,
    1.0f16 / 0.0f16, -1.0f16 / 0.0f16, 0.0f16 / 0.0f16
]
const F32_VALS: [f32] = [
    0.0f32, -0.0f32, 0.375f32, -0.375f32, 12.5f32, 0.005f32, 0.015f32, 0.025f32,
    1.0f32 / 3.0f32, 1.4012985e-45f32, -1.4012985e-45f32, 3.4028234e38f32, -3.4028234e38f32,
    1.0f32 / 0.0f32, -1.0f32 / 0.0f32, 0.0f32 / 0.0f32
]
const F64_VALS: [f64] = [
    0.0, -0.0, 0.375, -0.375, 12.5, 0.005, 0.015, 0.025, 0.00005, 0.00015,
    1.0 / 3.0, 5.0e-324, -5.0e-324, 1.0e-19, 1.0e19, -1.0e19, 1.0e300, -1.0e300,
    1.0 / 0.0, -1.0 / 0.0, 0.0 / 0.0
]
const F128_VALS: [f128] = [
    0.0f128, -0.0f128, 0.375f128, -0.375f128, 12.5f128, 0.005f128, 0.015f128,
    1.0f128 / 3.0f128, 1.0f128 / 16777216.0f128, 1.0e-4950f128, -1.0e-4950f128,
    1.0e40f128, -1.0e40f128, 1.0e4000f128, -1.0e4000f128,
    1.0f128 / 0.0f128, -1.0f128 / 0.0f128, 0.0f128 / 0.0f128
]

const def map_fx64_f16 :: [fix64<2>] -> [f16] = \xs -> new [f16](xs.length, \i -> fx64_f16 xs[i])
const def map_fx64_f32 :: [fix64<2>] -> [f32] = \xs -> new [f32](xs.length, \i -> fx64_f32 xs[i])
const def map_fx64_f64 :: [fix64<2>] -> [f64] = \xs -> new [f64](xs.length, \i -> fx64_f64 xs[i])
const def map_fx64_f128 :: [fix64<2>] -> [f128] = \xs -> new [f128](xs.length, \i -> fx64_f128 xs[i])
const def map_fx128_f16 :: [fix128<4>] -> [f16] = \xs -> new [f16](xs.length, \i -> fx128_f16 xs[i])
const def map_fx128_f32 :: [fix128<4>] -> [f32] = \xs -> new [f32](xs.length, \i -> fx128_f32 xs[i])
const def map_fx128_f64 :: [fix128<4>] -> [f64] = \xs -> new [f64](xs.length, \i -> fx128_f64 xs[i])
const def map_fx128_f128 :: [fix128<4>] -> [f128] = \xs -> new [f128](xs.length, \i -> fx128_f128 xs[i])
const def map_r64_f16 :: [r64] -> [f16] = \xs -> new [f16](xs.length, \i -> r64_f16 xs[i])
const def map_r64_f32 :: [r64] -> [f32] = \xs -> new [f32](xs.length, \i -> r64_f32 xs[i])
const def map_r64_f64 :: [r64] -> [f64] = \xs -> new [f64](xs.length, \i -> r64_f64 xs[i])
const def map_r64_f128 :: [r64] -> [f128] = \xs -> new [f128](xs.length, \i -> r64_f128 xs[i])
const def map_r128_f16 :: [r128] -> [f16] = \xs -> new [f16](xs.length, \i -> r128_f16 xs[i])
const def map_r128_f32 :: [r128] -> [f32] = \xs -> new [f32](xs.length, \i -> r128_f32 xs[i])
const def map_r128_f64 :: [r128] -> [f64] = \xs -> new [f64](xs.length, \i -> r128_f64 xs[i])
const def map_r128_f128 :: [r128] -> [f128] = \xs -> new [f128](xs.length, \i -> r128_f128 xs[i])

const def map_f16_fx64 :: [f16] -> [fix64<2>] = \xs -> new [fix64<2>](xs.length, \i -> f16_fx64 xs[i])
const def map_f32_fx64 :: [f32] -> [fix64<2>] = \xs -> new [fix64<2>](xs.length, \i -> f32_fx64 xs[i])
const def map_f64_fx64 :: [f64] -> [fix64<2>] = \xs -> new [fix64<2>](xs.length, \i -> f64_fx64 xs[i])
const def map_f128_fx64 :: [f128] -> [fix64<2>] = \xs -> new [fix64<2>](xs.length, \i -> f128_fx64 xs[i])
const def map_f16_fx128 :: [f16] -> [fix128<4>] = \xs -> new [fix128<4>](xs.length, \i -> f16_fx128 xs[i])
const def map_f32_fx128 :: [f32] -> [fix128<4>] = \xs -> new [fix128<4>](xs.length, \i -> f32_fx128 xs[i])
const def map_f64_fx128 :: [f64] -> [fix128<4>] = \xs -> new [fix128<4>](xs.length, \i -> f64_fx128 xs[i])
const def map_f128_fx128 :: [f128] -> [fix128<4>] = \xs -> new [fix128<4>](xs.length, \i -> f128_fx128 xs[i])
const def map_f16_r64 :: [f16] -> [r64] = \xs -> new [r64](xs.length, \i -> f16_r64 xs[i])
const def map_f32_r64 :: [f32] -> [r64] = \xs -> new [r64](xs.length, \i -> f32_r64 xs[i])
const def map_f64_r64 :: [f64] -> [r64] = \xs -> new [r64](xs.length, \i -> f64_r64 xs[i])
const def map_f128_r64 :: [f128] -> [r64] = \xs -> new [r64](xs.length, \i -> f128_r64 xs[i])
const def map_f16_r128 :: [f16] -> [r128] = \xs -> new [r128](xs.length, \i -> f16_r128 xs[i])
const def map_f32_r128 :: [f32] -> [r128] = \xs -> new [r128](xs.length, \i -> f32_r128 xs[i])
const def map_f64_r128 :: [f64] -> [r128] = \xs -> new [r128](xs.length, \i -> f64_r128 xs[i])
const def map_f128_r128 :: [f128] -> [r128] = \xs -> new [r128](xs.length, \i -> f128_r128 xs[i])

const C_FX64_F16: [f16] = map_fx64_f16 FX64_VALS
const C_FX64_F32: [f32] = map_fx64_f32 FX64_VALS
const C_FX64_F64: [f64] = map_fx64_f64 FX64_VALS
const C_FX64_F128: [f128] = map_fx64_f128 FX64_VALS

const C_FX128_F16: [f16] = map_fx128_f16 FX128_VALS
const C_FX128_F32: [f32] = map_fx128_f32 FX128_VALS
const C_FX128_F64: [f64] = map_fx128_f64 FX128_VALS
const C_FX128_F128: [f128] = map_fx128_f128 FX128_VALS

const C_R64_F16: [f16] = map_r64_f16 R64_VALS
const C_R64_F32: [f32] = map_r64_f32 R64_VALS
const C_R64_F64: [f64] = map_r64_f64 R64_VALS
const C_R64_F128: [f128] = map_r64_f128 R64_VALS

const C_R128_F16: [f16] = map_r128_f16 R128_VALS
const C_R128_F32: [f32] = map_r128_f32 R128_VALS
const C_R128_F64: [f64] = map_r128_f64 R128_VALS
const C_R128_F128: [f128] = map_r128_f128 R128_VALS

const C_F16_FX64: [fix64<2>] = map_f16_fx64 F16_VALS
const C_F32_FX64: [fix64<2>] = map_f32_fx64 F32_VALS
const C_F64_FX64: [fix64<2>] = map_f64_fx64 F64_VALS
const C_F128_FX64: [fix64<2>] = map_f128_fx64 F128_VALS

const C_F16_FX128: [fix128<4>] = map_f16_fx128 F16_VALS
const C_F32_FX128: [fix128<4>] = map_f32_fx128 F32_VALS
const C_F64_FX128: [fix128<4>] = map_f64_fx128 F64_VALS
const C_F128_FX128: [fix128<4>] = map_f128_fx128 F128_VALS

const C_F16_R64: [r64] = map_f16_r64 F16_VALS
const C_F32_R64: [r64] = map_f32_r64 F32_VALS
const C_F64_R64: [r64] = map_f64_r64 F64_VALS
const C_F128_R64: [r64] = map_f128_r64 F128_VALS

const C_F16_R128: [r128] = map_f16_r128 F16_VALS
const C_F32_R128: [r128] = map_f32_r128 F32_VALS
const C_F64_R128: [r128] = map_f64_r128 F64_VALS
const C_F128_R128: [r128] = map_f128_r128 F128_VALS

export def verify_all :: i64 -> i64 = \_ ->
    assert (CH_UP_T == 'T' && CH_LO_Q == 'q' && CH_DIG_7 && CH_LOW_A && CH_UPP_Z && CH_ALP_G)
    assert (apply_pure Char.is_digit '7' && not (apply_pure Char.is_digit 'x'))
    for i in 0 ..< CHAR_SAMPLES.length do
        assert (CONST_CHAR_DIGESTS[i] == rt_char_digest CHAR_SAMPLES[i])

    assert (PRICE_F == 12.5 && to_float PRICE == 12.5)
    assert (same_r64 EXACT (3r64 / 8r64))

    for i in 0 ..< FX64_VALS.length do
        let v = FX64_VALS[i]
        assert (same_f16 C_FX64_F16[i] (v as f16))
        assert (same_f32 C_FX64_F32[i] (v as f32))
        assert (same_f64 C_FX64_F64[i] (v as f64))
        assert (same_f128 C_FX64_F128[i] (v as f128))
    for i in 0 ..< FX128_VALS.length do
        let v = FX128_VALS[i]
        assert (same_f16 C_FX128_F16[i] (v as f16))
        assert (same_f32 C_FX128_F32[i] (v as f32))
        assert (same_f64 C_FX128_F64[i] (v as f64))
        assert (same_f128 C_FX128_F128[i] (v as f128))
    let rt_tiny_pos = FX128_TINY_POS
    let rt_tiny_neg = FX128_TINY_NEG
    assert (same_f16 TINY_POS_F16 (rt_tiny_pos as f16))
    assert (same_f16 TINY_NEG_F16 (rt_tiny_neg as f16))
    assert (same_f32 TINY_POS_F32 (rt_tiny_pos as f32))
    assert (same_f32 TINY_NEG_F32 (rt_tiny_neg as f32))
    assert (same_f64 TINY_POS_F64 (rt_tiny_pos as f64))
    assert (same_f128 TINY_POS_F128 (rt_tiny_pos as f128))

    for i in 0 ..< R64_VALS.length do
        let v = R64_VALS[i]
        assert (same_f16 C_R64_F16[i] (v as f16))
        assert (same_f32 C_R64_F32[i] (v as f32))
        assert (same_f64 C_R64_F64[i] (v as f64))
        assert (same_f128 C_R64_F128[i] (v as f128))
    for i in 0 ..< R128_VALS.length do
        let v = R128_VALS[i]
        assert (same_f16 C_R128_F16[i] (v as f16))
        assert (same_f32 C_R128_F32[i] (v as f32))
        assert (same_f64 C_R128_F64[i] (v as f64))
        assert (same_f128 C_R128_F128[i] (v as f128))

    for i in 0 ..< F16_VALS.length do
        let v = F16_VALS[i]
        assert (C_F16_FX64[i] == (v as fix64<2>))
        assert (C_F16_FX128[i] == (v as fix128<4>))
        assert (same_r64 C_F16_R64[i] (v as r64))
        assert (same_r128 C_F16_R128[i] (v as r128))
    for i in 0 ..< F32_VALS.length do
        let v = F32_VALS[i]
        assert (C_F32_FX64[i] == (v as fix64<2>))
        assert (C_F32_FX128[i] == (v as fix128<4>))
        assert (same_r64 C_F32_R64[i] (v as r64))
        assert (same_r128 C_F32_R128[i] (v as r128))
    for i in 0 ..< F64_VALS.length do
        let v = F64_VALS[i]
        assert (C_F64_FX64[i] == (v as fix64<2>))
        assert (C_F64_FX128[i] == (v as fix128<4>))
        assert (same_r64 C_F64_R64[i] (v as r64))
        assert (same_r128 C_F64_R128[i] (v as r128))
    for i in 0 ..< F128_VALS.length do
        let v = F128_VALS[i]
        assert (C_F128_FX64[i] == (v as fix64<2>))
        assert (C_F128_FX128[i] == (v as fix128<4>))
        assert (same_r64 C_F128_R64[i] (v as r64))
        assert (same_r128 C_F128_R128[i] (v as r128))

    0i64
"#;

    let native_src = format!("{source}\ndef main :: unit -> i32 = \\() -> verify_all 0 as i32\n");

    // Native & WASM IR determinism check.
    let module = analyze_with_edition(&native_src, Edition::E2028)
        .unwrap_or_else(|e| panic!("{}: {}", e.code, e.message));
    for wasm in [false, true] {
        let ir = llvm::emit_target(&module, llvm::Entry::Library, wasm).unwrap();
        assert_eq!(
            ir,
            llvm::emit_target(&module, llvm::Entry::Library, wasm).unwrap()
        );
    }

    // Native & wasm32 -O0 and -O3 runtime parity check against C runtime conversions.
    let dir = scratch_dir("gc50");
    let native_dir = dir.join("native");
    let wasm_dir = dir.join("wasm");
    std::fs::create_dir_all(&native_dir).unwrap();
    std::fs::create_dir_all(&wasm_dir).unwrap();
    std::fs::write(native_dir.join("Main.tz"), &native_src).unwrap();
    std::fs::write(wasm_dir.join("Main.tz"), source).unwrap();
    let bin = env!("CARGO_BIN_EXE_tsuzuri");
    for opt in ["-O0", "-O3"] {
        let exe = dir.join(if cfg!(windows) {
            format!("gc50{opt}.exe")
        } else {
            format!("gc50{opt}")
        });
        let build = Command::new(bin)
            .args(["build", "--no-cache", opt, "-o"])
            .arg(&exe)
            .arg(&native_dir)
            .output()
            .unwrap();
        assert!(
            build.status.success(),
            "build {opt} failed:\n{}",
            String::from_utf8_lossy(&build.stderr)
        );
        let run = Command::new(&exe).output().unwrap();
        assert!(
            run.status.success(),
            "run {opt} failed:\nstdout:\n{}\nstderr:\n{}",
            String::from_utf8_lossy(&run.stdout),
            String::from_utf8_lossy(&run.stderr)
        );

        let wasm = dir.join(format!("gc50{opt}.wasm"));
        let wasm_build = Command::new(bin)
            .args(["build", "--target", "wasm32", "--no-cache", opt, "-o"])
            .arg(&wasm)
            .arg(&wasm_dir)
            .output()
            .unwrap();
        assert!(
            wasm_build.status.success(),
            "wasm build {opt} failed:\n{}",
            String::from_utf8_lossy(&wasm_build.stderr)
        );
        let js = "const fs=require('node:fs');\
             const m=new WebAssembly.Module(fs.readFileSync(process.argv[1]));\
             if(WebAssembly.Module.imports(m).length!==0)process.exit(2);\
             const r=new WebAssembly.Instance(m).exports.tz_verify_all(0n);\
             process.stdout.write(String(r));";
        let wasm_run = Command::new("node")
            .args(["-e", js])
            .arg(&wasm)
            .output()
            .unwrap();
        assert!(
            wasm_run.status.success(),
            "wasm run {opt} failed (code {:?}):\nstdout:\n{}\nstderr:\n{}",
            wasm_run.status.code(),
            String::from_utf8_lossy(&wasm_run.stdout),
            String::from_utf8_lossy(&wasm_run.stderr)
        );
        assert_eq!(
            String::from_utf8_lossy(&wasm_run.stdout).trim(),
            "0",
            "wasm {opt} unexpected result"
        );
    }
    let _ = std::fs::remove_dir_all(&dir);

    // Decimal casts remain rejected with E1026 in both directions.
    for bad in [
        "const P: fix64<2> = 12.50\nconst D: d64 = P as d64\n",
        "const D: d64 = 12.50d64\nconst P: fix64<2> = D as fix64<2>\n",
        "const D: d64 = 12.50d64\nconst F: f64 = D as f64\n",
    ] {
        let err = analyze_with_edition(bad, Edition::E2028).expect_err(bad);
        assert_eq!(err.code, "E1026", "{bad}: {err:?}");
    }
}
