//! D09: the std `Regex` and `Unicode` modules.

use tsuzuri::check::CheckedModule;
use tsuzuri::diagnostic::Diagnostic;
use tsuzuri::{analyze, analyze_modules, analyze_modules_with_std, llvm};

fn accepts(source: &str) -> CheckedModule {
    analyze(source).unwrap_or_else(|error| panic!("{source}\n{}: {}", error.code, error.message))
}

fn rejects(source: &str, code: &str) -> Diagnostic {
    let error = analyze(source).expect_err(source);
    assert_eq!(error.code, code, "{source}\n{}", error.message);
    error
}

/// The library IR of both targets, which must be deterministic with deduplicated declarations.
fn library(module: &CheckedModule) -> [String; 2] {
    [false, true].map(|wasm| {
        let ir = llvm::emit_target(module, llvm::Entry::Library, wasm).unwrap();
        assert_eq!(
            ir,
            llvm::emit_target(module, llvm::Entry::Library, wasm).unwrap()
        );
        assert!(llvm::duplicate_declarations(&ir).is_empty(), "{ir}");
        ir
    })
}

const ALL_APIS: &str = r#"
export def probe :: i64 -> i64
fn probe seed =
    let pattern = "(\\w+)@(\\w+)"
    let text = "x@y and ab@cd"
    let bytes = u8"x@y and ab@cd"
    let replacement = "${2} at ${1}"
    let utf8_replacement = u8"${2}"
    match Regex.compile (ref pattern) with
    | Result.Error error -> error.offset + error.message.length
    | Result.Ok re ->
        let groups: i64 = Regex.group_count (ref re)
        let matched: bool = Regex.is_match (ref re) (ref text)
        let first: Maybe<(i64 * i64)> = Regex.find (ref re) (ref text)
        let later: Maybe<(i64 * i64)> = Regex.find_at (ref re) seed (ref text)
        let all: [(i64 * i64)] = Regex.find_all (ref re) (ref text)
        let spans: Maybe<[(i64 * i64)]> = Regex.captures (ref re) (ref text)
        let replaced: string = Regex.replace_all (ref re) (ref replacement) (ref text)
        let pieces: [string] = Regex.split (ref re) (ref text)
        let steps: i64 = Regex.search_steps (ref re) (ref text)
        let escaped: string = Regex.escape (ref text)
        let matched8: bool = Regex.is_match_utf8 (ref re) (ref bytes)
        let first8: Maybe<(i64 * i64)> = Regex.find_utf8 (ref re) (ref bytes)
        let later8: Maybe<(i64 * i64)> = Regex.find_at_utf8 (ref re) seed (ref bytes)
        let all8: [(i64 * i64)] = Regex.find_all_utf8 (ref re) (ref bytes)
        let spans8: Maybe<[(i64 * i64)]> = Regex.captures_utf8 (ref re) (ref bytes)
        let replaced8: utf8string = Regex.replace_all_utf8 (ref re) (ref utf8_replacement) (ref bytes)
        let pieces8: [utf8string] = Regex.split_utf8 (ref re) (ref bytes)
        let raw_bytes: ref [ubyte] = Utf8String.as_bytes (ref bytes)
        let matched_b: bool = Regex.is_match_bytes (ref re) raw_bytes
        let first_b: Maybe<(i64 * i64)> = Regex.find_bytes (ref re) raw_bytes
        let later_b: Maybe<(i64 * i64)> = Regex.find_at_bytes (ref re) seed raw_bytes
        let all_b: [(i64 * i64)] = Regex.find_all_bytes (ref re) raw_bytes
        let spans_b: Maybe<[(i64 * i64)]> = Regex.captures_bytes (ref re) raw_bytes
        let mut buf16: Vec<(i64 * i64)> = Vec.empty()
        Regex.find_all_into (ref re) (ref text) (ref mut buf16)
        let mut buf8: Vec<(i64 * i64)> = Vec.empty()
        Regex.find_all_utf8_into (ref re) (ref bytes) (ref mut buf8)
        let mut bufb: Vec<(i64 * i64)> = Vec.empty()
        Regex.find_all_bytes_into (ref re) raw_bytes (ref mut bufb)
        let version: string = Unicode.version ()
        let name = "Lu"
        let ranges: Maybe<[(i64 * i64)]> = Unicode.property_ranges (ref name)
        let folding: [(i64 * i64)] = Unicode.simple_case_folding ()
        let flags = (if matched then 1 else 0) + (if matched8 then 1 else 0) + (if matched_b then 1 else 0)
        let found = (if Maybe.is_some (ref first) then 1 else 0) + (if Maybe.is_some (ref later) then 1 else 0)
        let found8 = (if Maybe.is_some (ref first8) then 1 else 0) + (if Maybe.is_some (ref later8) then 1 else 0)
        let found_b = (if Maybe.is_some (ref first_b) then 1 else 0) + (if Maybe.is_some (ref later_b) then 1 else 0)
        let spanned = (if Maybe.is_some (ref spans) then 1 else 0) + (if Maybe.is_some (ref spans8) then 1 else 0) + (if Maybe.is_some (ref spans_b) then 1 else 0)
        let named = if Maybe.is_some (ref ranges) then 1 else 0
        let lengths = all.length + all8.length + all_b.length + Vec.len (ref buf16) + Vec.len (ref buf8) + Vec.len (ref bufb) + replaced.length + replaced8.length + pieces.length + pieces8.length
        groups + flags + found + found8 + found_b + spanned + named + lengths + steps + escaped.length + version.length + folding.length
"#;

#[test]
fn regex_and_unicode_are_reserved_std_modules() {
    for path in ["Regex.tz", "Unicode.tz"] {
        let sources = [
            (
                "Main.tz",
                "export def answer :: i64 -> i64\nfn answer x = x",
            ),
            (path, "export def answer :: i64 -> i64\nfn answer x = x"),
        ];
        let error = analyze_modules_with_std(&sources, &[]).expect_err(path);
        assert_eq!(error.code, "E1011", "{path}\n{}", error.message);
        assert!(
            error.message.contains("reserved for the standard library"),
            "{}",
            error.message
        );
        assert_eq!(error.span.source, Some(1), "{path}");
    }
}

#[test]
fn regex_values_are_opaque_noncopy_owned() {
    let compiled = "let pattern = \"a+\"\nlet re = Result.get (Regex.compile (ref pattern))\n";
    for source in [
        format!("{compiled}re.code.length"),
        format!("{compiled}re.groups"),
        "let re = Regex { code: [], classes: [], ranges: [], groups: 0, anchored: false }\n0"
            .to_owned(),
        format!("{compiled}let other = {{ re with groups = 2 }}\nRegex.group_count (ref other)"),
        format!("{compiled}match re with | Regex {{ groups = count }} -> count"),
        "Unicode.__table_length 0".to_owned(),
        "let entry = Unicode.__table_entry\n0".to_owned(),
    ] {
        rejects(&source, "E1022");
    }
    rejects(
        &format!(
            "{compiled}let other = re\nRegex.group_count (ref re) + Regex.group_count (ref other)"
        ),
        "E1012",
    );
    rejects(
        "export def bad :: Regex\nfn bad =\n    let pattern = \"a\"\n    Result.get (Regex.compile (ref pattern))",
        "E1008",
    );
    // Matching only borrows the compiled program, so it can be shared and moved into a tzroutine.
    let module = accepts(&format!(
        "{compiled}let text = \"aaa\"\nlet both = Regex.is_match (ref re) (ref text) && Regex.is_match (ref re) (ref text)\ntzroutine {{ let owned = re; let _groups = Regex.group_count (ref owned) }}\nif both then 1 else 0"
    ));
    library(&module);
    // The error record is public: its fields can be read and matched.
    accepts(
        "let pattern = \"(\"\nmatch Regex.compile (ref pattern) with\n| Result.Error error -> (if error.kind == Regex.Syntax then error.offset else 1) + error.message.length\n| Result.Ok _ -> 0",
    );
}

#[test]
fn public_api_signatures_type_check() {
    let module = accepts(ALL_APIS);
    let [native, wasm] = library(&module);
    for ir in [&native, &wasm] {
        assert!(
            ir.contains("define internal i64 @tz.unicode.entry("),
            "{ir}"
        );
        assert_eq!(ir.matches("@tz.unicode.table.0 = internal").count(), 1);
    }
    // Patterns are always `string`; a `utf8string` pattern is the same type error as for String.find.
    let regex = rejects(
        "let pattern = u8\"a\"\nlet result = Regex.compile (ref pattern)\n0",
        "E1003",
    );
    let string = rejects(
        "let needle = u8\"a\"\nlet text = \"a\"\nString.find (ref needle) (ref text)",
        "E1003",
    );
    assert_eq!(regex.code, string.code);
    rejects(
        "let pattern = \"a\"\nlet text = u8\"a\"\nlet re = Result.get (Regex.compile (ref pattern))\nRegex.find (ref re) (ref text)",
        "E1003",
    );
}

#[test]
fn unused_regex_emits_nothing() {
    for source in [
        "export def answer :: i64 -> i64\nfn answer x = x + 1",
        "let text = \"a,b\"\nlet parts = String.split (ref \",\") (ref text)\nparts.length",
        "Unicode.version ()",
    ] {
        let module = accepts(source);
        for ir in library(&module) {
            assert!(!ir.contains("@tz.fn.Regex."), "{source}\n{ir}");
            assert!(!ir.contains("@tz.unicode."), "{source}\n{ir}");
            assert!(!ir.contains("Unicode.__table"), "{source}\n{ir}");
        }
    }
}

#[test]
fn regex_ir_is_deterministic() {
    let module = accepts(ALL_APIS);
    let again = analyze_modules(&[("Main.tz", ALL_APIS)]).unwrap();
    for (left, right) in library(&module).iter().zip(library(&again).iter()) {
        assert_eq!(left, right);
    }
    for (index, ir) in library(&module).iter().enumerate() {
        for line in ir.lines().filter(|line| line.starts_with("declare ")) {
            let name = line.split_once('@').unwrap().1;
            assert!(
                name.starts_with("llvm.")
                    || (index == 0
                        && ["malloc(", "free(", "realloc(", "calloc("]
                            .iter()
                            .any(|known| name.starts_with(known))),
                "{line}"
            );
        }
    }
}

#[test]
fn generated_unicode_tables_are_private_and_linked_on_use() {
    let tables = include_str!("../src/runtime/unicode.ll");
    // The tables are generated with std's Unicode version.
    let header = format!(
        "; Generated by scripts/generate-unicode.mjs from Unicode {} UCD. Do not edit.\n",
        unicode_version()
    );
    assert!(
        tables.starts_with(&header),
        "{}",
        tables.lines().next().unwrap()
    );
    assert!(tables.len() < 512 * 1024, "{}", tables.len());
    // Only the std Unicode and Regex modules may read the tables.
    let error = rejects("Unicode.__table_entry 0 0", "E1022");
    assert!(
        error.message.contains("Unicode and Regex"),
        "{}",
        error.message
    );
    let module = accepts(
        "let name = \"Nd\"\nmatch Unicode.property_ranges (ref name) with\n| Maybe.Some ranges -> ranges.length\n| Maybe.None -> 0",
    );
    for ir in library(&module) {
        assert!(
            ir.contains("define internal i64 @tz.unicode.length("),
            "{ir}"
        );
        assert!(!ir.contains("@tz.fn.Regex."), "{ir}");
    }
}

/// std's Unicode version: `UNICODE_VERSION` of scripts/generate-unicode.mjs, the one place that names it (G38).
fn unicode_version() -> &'static str {
    const GENERATOR: &str = include_str!("../scripts/generate-unicode.mjs");
    let (_, rest) = GENERATOR
        .split_once("export const UNICODE_VERSION = \"")
        .expect("scripts/generate-unicode.mjs exports UNICODE_VERSION");
    let version = rest.split_once('"').unwrap().0;
    assert!(
        version.split('.').count() == 3
            && version
                .split('.')
                .all(|part| !part.is_empty() && part.bytes().all(|byte| byte.is_ascii_digit())),
        "{version}"
    );
    version
}

/// The generator and the two cases modules run as scripts when they are reached through a symlinked directory (G38):
/// Node's loader gives `import.meta.url` as the real path, so the check that a module is the script compares real
/// paths. Before, `--check` passed without checking and the write commands wrote nothing, all with exit status 0.
#[cfg(unix)]
#[test]
fn unicode_scripts_run_through_a_symlinked_directory() {
    struct Scratch(std::path::PathBuf);
    impl Drop for Scratch {
        fn drop(&mut self) {
            // remove_dir_all removes the symlinks, not the directories that they name.
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let scratch = Scratch(root.join("target/scratch/unicode-scripts-symlinked"));
    let _ = std::fs::remove_dir_all(&scratch.0);
    std::fs::create_dir_all(&scratch.0).unwrap();
    for directory in ["scripts", "tests"] {
        std::os::unix::fs::symlink(root.join(directory), scratch.0.join(directory)).unwrap();
    }
    let node = |args: &[&str]| {
        std::process::Command::new("node")
            .args(args)
            .current_dir(&scratch.0)
            .output()
    };
    let Ok(unicode) = node(&["-p", "process.versions.unicode"]) else {
        eprintln!("skipped: node is not available");
        return;
    };
    let script = |path: &str| scratch.0.join(path).to_str().unwrap().to_owned();
    let missing = scratch.0.join("missing");
    let missing = missing.to_str().unwrap();
    let text = |bytes: &[u8]| String::from_utf8_lossy(bytes).into_owned();
    // Without a UCD directory, the generator prints its usage.
    let usage = node(&[&script("scripts/generate-unicode.mjs"), "--check"]).unwrap();
    assert_eq!(usage.status.code(), Some(2), "{usage:?}");
    assert!(
        text(&usage.stderr).contains("usage: node scripts/generate-unicode.mjs [--check] <UCD"),
        "{usage:?}"
    );
    // `--check` with a directory that does not exist fails instead of passing.
    let check = node(&[&script("scripts/generate-unicode.mjs"), "--check", missing]).unwrap();
    assert_eq!(check.status.code(), Some(1), "{check:?}");
    assert!(text(&check.stderr).contains("ENOENT"), "{check:?}");
    // `--write` without a UCD directory prints its usage.
    let write = node(&[&script("tests/unicode-cases.mjs"), "--write"]).unwrap();
    assert_eq!(write.status.code(), Some(1), "{write:?}");
    assert!(
        text(&write.stderr).contains("usage: node tests/unicode-cases.mjs --write <UCD"),
        "{write:?}"
    );
    // Without a command, the regex cases module checks Cases.tz and counts the expectations.
    let cases = node(&[&script("tests/regex-cases.mjs")]).unwrap();
    assert!(cases.status.success(), "{cases:?}");
    assert!(text(&cases.stdout).contains("regex cases: "), "{cases:?}");
    // On a Node whose Unicode is not std's, the write commands refuse and write nothing.
    let pinned = unicode_version().rsplit_once('.').unwrap().0;
    if text(&unicode.stdout).trim() == pinned {
        eprintln!("the refusal is not checked: this Node has std's Unicode {pinned}");
        return;
    }
    let written = [
        "tests/unicode-v8.mjs",
        "tests/regex-v8.mjs",
        "tests/fixtures/regex/Cases.tz",
        "tests/unicode-ucd.mjs",
    ];
    let before = written.map(|path| std::fs::read(root.join(path)).unwrap());
    for command in [
        &["tests/unicode-cases.mjs", "--write-v8"][..],
        &["tests/unicode-cases.mjs", "--write", missing],
        &["tests/regex-cases.mjs", "--write"],
    ] {
        let script = script(command[0]);
        let mut args = vec![script.as_str()];
        args.extend_from_slice(&command[1..]);
        let refused = node(&args).unwrap();
        assert_eq!(refused.status.code(), Some(1), "{command:?}: {refused:?}");
        assert!(
            text(&refused.stderr).contains(&format!(
                "is not std's ({pinned}); use a Node with Unicode {pinned}"
            )),
            "{command:?}: {refused:?}"
        );
    }
    assert_eq!(
        written.map(|path| std::fs::read(root.join(path)).unwrap()),
        before
    );
}

/// D27: verifies zero-copy `[ubyte]` APIs, reusable-buffer `find_all_*_into` (including 0-alloc guarantee),
/// SIMD lane boundaries (0..129B) for ASCII/Japanese literals, multi-literal alternations, ASCII classes,
/// invalid UTF-8 bytes in `[ubyte]`, pathological DFA state-cap fallback (`[01]*1[01]{12}`), CRLF/anchors,
/// and exact UTF-16 vs UTF-8 vs `[ubyte]` consistency on native and WASM at `-O0` and `-O3`.
#[test]
fn d27_hybrid_dfa_simd_bytes_api_and_fallbacks() {
    use tsuzuri::driver::{Target, TestOptions, run_tests};

    let source = r#"
def same_spans :: ref [(i64 * i64)] -> ref [(i64 * i64)] -> bool
fn same_spans a b =
    if a.length != b.length then false
    else
        let mut ok = true
        let mut i = 0
        while ok && i < a.length do
            match (a[i], b[i]) with
            | ((s1, e1), (s2, e2)) -> if s1 != s2 || e1 != e2 then ok = false
            i = i + 1
        ok

def pair_or :: Maybe<(i64 * i64)> -> (i64 * i64)
fn pair_or m = Maybe.or (-1, -1) m

def eq_pair :: (i64 * i64) -> (i64 * i64) -> bool
fn eq_pair a b =
    match (a, b) with
    | ((s1, e1), (s2, e2)) -> s1 == s2 && e1 == e2

def differs_find_captures :: ref string -> bool
fn differs_find_captures pattern =
    let re = Result.get (Regex.compile pattern)
    let grouped = Result.get (Regex.compile (ref ("(" + strdup pattern + ")")))
    let mut result = false
    for text in ["", "a", "b", "aa", "ab", "ba", "bb", "aab", "abb"] do
        let whole = match Regex.captures (ref grouped) (ref text) with
                    | Maybe.Some groups -> groups[0]
                    | Maybe.None -> (-1, -1)
        if Maybe.or (-1, -1) (Regex.find (ref re) (ref text)) != whole then result = true
    result

test "bytes API, utf8 API, and find_all_*_into agree and reuse buffer with zero allocations" =
    let mut ok = true
    let samples = [
        u8"Sherlock Holmes met Watson and Irene Adler in London. 吾輩は猫である。",
        u8"ing bringing walking sing-along 123  \t  456 alice@example.com",
        u8"line1\r\nSherlock\nSherlock2\r\n\n\nab cd é école 😀😁😂",
        u8""
    ]
    let patterns = [
        "Sherlock",
        "\\bHolmes\\b",
        "Sherlock|Holmes|Watson|Irene|Adler",
        "a|ab",
        "ab|a",
        "[ \\t]+",
        "[a-zA-Z]+ing",
        "吾輩は猫である",
        "吾輩|猫|東京|大阪",
        "a[^a]{0,30}b",
        "(\\w+)@(\\w+)",
        "(?m)^Sherlock",
        "a*",
        "\\b",
        "\\p{Lu}+",
        "😀|😁"
    ]
    let mut buf_b: Vec<(i64 * i64)> = Vec.with_cap 64
    let mut buf_u8: Vec<(i64 * i64)> = Vec.with_cap 64
    let mut buf_u16: Vec<(i64 * i64)> = Vec.with_cap 64
    for pat in patterns do
        let re = Result.get (Regex.compile (ref pat))
        for text8 in samples do
            let bytes = Utf8String.as_bytes (ref text8)
            let text16 = String.from_utf8 (ref text8)
            if Regex.is_match_bytes (ref re) bytes != Regex.is_match_utf8 (ref re) (ref text8) then ok = false
            if Regex.is_match (ref re) (ref text16) != Regex.is_match_utf8 (ref re) (ref text8) then ok = false
            if !(eq_pair (pair_or (Regex.find_bytes (ref re) bytes)) (pair_or (Regex.find_utf8 (ref re) (ref text8)))) then ok = false
            let all_b = Regex.find_all_bytes (ref re) bytes
            let all_u8 = Regex.find_all_utf8 (ref re) (ref text8)
            let all_u16 = Regex.find_all (ref re) (ref text16)
            if !(same_spans (ref all_b) (ref all_u8)) then ok = false
            if all_b.length != all_u16.length then ok = false
            buf_b = Vec.clear buf_b
            Regex.find_all_bytes_into (ref re) bytes (ref mut buf_b)
            if !(same_spans (Vec.as_slice (ref buf_b)) (ref all_b)) then ok = false
            buf_u8 = Vec.clear buf_u8
            Regex.find_all_utf8_into (ref re) (ref text8) (ref mut buf_u8)
            if !(same_spans (Vec.as_slice (ref buf_u8)) (ref all_u8)) then ok = false
            buf_u16 = Vec.clear buf_u16
            Regex.find_all_into (ref re) (ref text16) (ref mut buf_u16)
            if !(same_spans (Vec.as_slice (ref buf_u16)) (ref all_u16)) then ok = false
            match (Regex.captures_bytes (ref re) bytes, Regex.captures_utf8 (ref re) (ref text8)) with
            | (Maybe.Some ca, Maybe.Some cb) -> if !(same_spans (ref ca) (ref cb)) then ok = false
            | (Maybe.None, Maybe.None) -> ()
            | _ -> ok = false
    // Verify 0 heap allocations on Tier 0 and Eager DFA `find_all_bytes_into` with pre-sized Vec.
    let re_lit = Result.get (Regex.compile (ref "吾輩は猫である"))
    let re_ing = Result.get (Regex.compile (ref "[a-zA-Z]+ing"))
    let re_dfa = Result.get (Regex.compile (ref "a[^a]{0,30}b"))
    let hot = u8"walking bringing a12345b 吾輩は猫である"
    let hot_b = Utf8String.as_bytes (ref hot)
    let mut reuse: Vec<(i64 * i64)> = Vec.with_cap 32
    let snap = Alloc.snapshot ()
    reuse = Vec.clear reuse
    Regex.find_all_bytes_into (ref re_lit) hot_b (ref mut reuse)
    reuse = Vec.clear reuse
    Regex.find_all_bytes_into (ref re_ing) hot_b (ref mut reuse)
    reuse = Vec.clear reuse
    Regex.find_all_bytes_into (ref re_dfa) hot_b (ref mut reuse)
    let used = Alloc.since snap
    Test.is_true (ok && used.allocs == 0 && used.frees == 0)

test "SIMD lane boundaries 0..129B for literals, Japanese UTF-8, multi-literals, and ASCII classes" =
    let re_ascii = Result.get (Regex.compile (ref "Sherlock"))
    let re_jp = Result.get (Regex.compile (ref "吾輩は猫である"))
    let re_multi5 = Result.get (Regex.compile (ref "Sherlock|Holmes|Watson|Irene|Adler"))
    let re_multi7 = Result.get (Regex.compile (ref "a1|b2|c3|d4|e5|f6|g7"))
    let re_ws = Result.get (Regex.compile (ref "[ \\t]+"))
    let re_alpha = Result.get (Regex.compile (ref "[a-zA-Z]+"))
    let re_word = Result.get (Regex.compile (ref "[a-zA-Z0-9_]+"))
    let mut ok = true
    for pad in [0, 1, 7, 8, 9, 15, 16, 17, 31, 32, 33, 63, 64, 65, 127, 128, 129] do
        let dots = Utf8String.repeat pad (ref u8".")
        let s1 = Utf8String.clone (ref dots) + u8"Sherlock" + Utf8String.clone (ref dots)
        if !(eq_pair (pair_or (Regex.find_bytes (ref re_ascii) (Utf8String.as_bytes (ref s1)))) (pad, pad + 8)) then ok = false
        let jp_fill = Utf8String.repeat pad (ref u8"あ")
        let jp_off = jp_fill.length
        let s2 = Utf8String.clone (ref jp_fill) + u8"吾輩は猫である" + u8"い"
        if !(eq_pair (pair_or (Regex.find_bytes (ref re_jp) (Utf8String.as_bytes (ref s2)))) (jp_off, jp_off + 21)) then ok = false
        let s3 = Utf8String.clone (ref dots) + u8"Adler" + u8"..."
        if !(eq_pair (pair_or (Regex.find_bytes (ref re_multi5) (Utf8String.as_bytes (ref s3)))) (pad, pad + 5)) then ok = false
        let s4 = Utf8String.clone (ref dots) + u8"g7" + u8"..."
        if !(eq_pair (pair_or (Regex.find_bytes (ref re_multi7) (Utf8String.as_bytes (ref s4)))) (pad, pad + 2)) then ok = false
        let s5 = Utf8String.clone (ref dots) + u8" \t " + u8"."
        if !(eq_pair (pair_or (Regex.find_bytes (ref re_ws) (Utf8String.as_bytes (ref s5)))) (pad, pad + 3)) then ok = false
        let s6 = Utf8String.clone (ref dots) + u8"Az" + u8"."
        if !(eq_pair (pair_or (Regex.find_bytes (ref re_alpha) (Utf8String.as_bytes (ref s6)))) (pad, pad + 2)) then ok = false
        let s7 = Utf8String.clone (ref dots) + u8"Z_9" + u8"."
        if !(eq_pair (pair_or (Regex.find_bytes (ref re_word) (Utf8String.as_bytes (ref s7)))) (pad, pad + 3)) then ok = false
    Test.is_true ok

test "invalid UTF-8 bytes in [ubyte] are deterministic with no OOB or infinite loops" =
    // [0xFF, 'a', 0x80, 0xC0, 0x80, 0xED, 0xA0, 0x80, 'b', 'c', 0xE3, 0x81, 'a']
    let bad: [ubyte] = [0xFF, 97, 0x80, 0xC0, 0x80, 0xED, 0xA0, 0x80, 98, 99, 0xE3, 0x81, 97]
    let re_dot = Result.get (Regex.compile (ref "."))
    let re_not_a = Result.get (Regex.compile (ref "[^a]"))
    let re_astar = Result.get (Regex.compile (ref "a*"))
    let re_word = Result.get (Regex.compile (ref "[a-z]+"))
    let re_lit = Result.get (Regex.compile (ref "bc"))
    let re_wb = Result.get (Regex.compile (ref "\\bbc\\b"))
    let dots = Regex.find_all_bytes (ref re_dot) (ref bad)
    let not_as = Regex.find_all_bytes (ref re_not_a) (ref bad)
    let astars = Regex.find_all_bytes (ref re_astar) (ref bad)
    let words = Regex.find_all_bytes (ref re_word) (ref bad)
    let mut ok = true
    // Only valid scalars 'a' (1..2), 'b' (8..9), 'c' (9..10), 'a' (12..13) match `.`.
    ok = ok && same_spans (ref dots) (ref [(1, 2), (8, 9), (9, 10), (12, 13)])
    // Only valid non-'a' scalars 'b', 'c' match `[^a]`.
    ok = ok && same_spans (ref not_as) (ref [(8, 9), (9, 10)])
    // `a*` makes forward progress across invalid bytes without looping (11 non-'a' empty + 2 'a' + 1 EOF empty = 14).
    ok = ok && astars.length == 14
    ok = ok && same_spans (ref words) (ref [(1, 2), (8, 10), (12, 13)])
    ok = ok && eq_pair (pair_or (Regex.find_bytes (ref re_lit) (ref bad))) (8, 10)
    ok = ok && eq_pair (pair_or (Regex.find_bytes (ref re_wb) (ref bad))) (8, 10)
    // `find_at_bytes` allows invalid continuation byte boundary (offset 2), rejects interior of valid UTF-8.
    ok = ok && eq_pair (pair_or (Regex.find_at_bytes (ref re_lit) 2 (ref bad))) (8, 10)
    let valid = u8"ébc"
    ok = ok && Maybe.is_none (ref (Regex.find_at_bytes (ref re_lit) 1 (Utf8String.as_bytes (ref valid))))
    ok = ok && eq_pair (pair_or (Regex.find_at_bytes (ref re_lit) 2 (Utf8String.as_bytes (ref valid)))) (2, 4)
    Test.is_true ok

test "pathological DFA state-cap fallback [01]*1[01]{12} stays exact and linear" =
    // [01]*1[01]{12} requires 2^13 = 8192 DFA states, exceeding LazyDfaMaxStates (2048),
    // exercising seamless fallback to the linear-time PikeVM on both UTF-8 and UTF-16.
    let re = Result.get (Regex.compile (ref "[01]*1[01]{12}"))
    // Build a de Bruijn-like mixed 0/1 string that forces >2048 distinct 13-bit suffixes before matching.
    let mut bits_v: Vec<ubyte> = Vec.with_cap 4096
    let mut state: i64 = 1
    for _ in 0 ..< 3000 do
        state = (state * 1103515245 + 12345) % 2147483648
        let ch = if ((state / 65536) &&& 1) == 0 then 48ubyte else 49ubyte
        Vec.push_mut ch (ref mut bits_v)
    // Append a guaranteed non-matching separator then a known match at the end.
    Vec.push_mut 120ubyte (ref mut bits_v)
    let tail_start = Vec.len (ref bits_v)
    Vec.push_mut 49ubyte (ref mut bits_v)
    for _ in 0 ..< 12 do Vec.push_mut 48ubyte (ref mut bits_v)
    let hay = Vec.to_array bits_v
    let all = Regex.find_all_bytes (ref re) (ref hay)
    let hay_u8 = Maybe.get (Utf8String.from_slice (ref hay))
    let hay_u16 = String.from_utf8 (ref hay_u8)
    let all_u16 = Regex.find_all (ref re) (ref hay_u16)
    let last_span = all[all.length - 1]
    // All-zeros input never matches and finishes cleanly.
    let zeros = Utf8String.repeat 2500 (ref u8"0")
    // Also verify PreMultiLiteralPrefix, >8-branch alternation, and adversarial rare-byte fallback.
    let re_pre_ml = Result.get (Regex.compile (ref "(?:Sherlock|Holmes)\\s+\\w+"))
    let pre_src = u8"x Sherlock  Holmes and Holmes\tWatson!"
    let pre_all = Regex.find_all_bytes (ref re_pre_ml) (Utf8String.as_bytes (ref pre_src))
    let pre_u16 = String.from_utf8 (ref pre_src)
    let pre_all16 = Regex.find_all (ref re_pre_ml) (ref pre_u16)
    let re_10alt = Result.get (Regex.compile (ref "a1|b2|c3|d4|e5|f6|g7|h8|i9|j0"))
    let alt_src = u8"zz j0 xx a1 yy"
    let alt_all = Regex.find_all_bytes (ref re_10alt) (Utf8String.as_bytes (ref alt_src))
    // Adversarial Japanese text where every 3rd byte repeats 0xBE/0x8B to trigger Two-Way fallback.
    let re_jp = Result.get (Regex.compile (ref "吾輩は猫である"))
    let adv = Utf8String.repeat 300 (ref u8"吾あいうえおる") + u8"吾輩は猫である"
    let adv_hit = pair_or (Regex.find_bytes (ref re_jp) (Utf8String.as_bytes (ref adv)))
    Test.is_true (all.length >= 2 && same_spans (ref all) (ref all_u16) && eq_pair last_span (tail_start, tail_start + 13) && !Regex.is_match_bytes (ref re) (Utf8String.as_bytes (ref zeros)) && same_spans (ref pre_all) (ref pre_all16) && pre_all.length == 2 && same_spans (ref alt_all) (ref [(3, 5), (9, 11)]) && eq_pair adv_hit (adv.length - 21, adv.length))

test "ascii non-word boundary on multibyte utf8/utf16 and linear prefilter cutoff" =
    // Regression 1: `(?-u)\B` must never match UTF-8 interior continuation bytes or crash split/replace.
    let re_nb = Result.get (Regex.compile (ref "(?-u)\\B"))
    let u8_aab = u8"aあb"
    let s16_aab = "aあb"
    let u8_xa = u8"xあ"
    let s16_xa = "xあ"
    let u8_ae = u8"aé"
    let s16_ae = "aé"
    let u8_em = u8"a😀b"
    let s16_em = "a😀b"
    let nb_aab_ok = !Regex.is_match_utf8 (ref re_nb) (ref u8_aab)
        && !Regex.is_match_bytes (ref re_nb) (Utf8String.as_bytes (ref u8_aab))
        && !Regex.is_match (ref re_nb) (ref s16_aab)
        && eq_pair (pair_or (Regex.find_utf8 (ref re_nb) (ref u8_aab))) (-1, -1)
        && eq_pair (pair_or (Regex.find (ref re_nb) (ref s16_aab))) (-1, -1)
        && (Regex.find_all_utf8 (ref re_nb) (ref u8_aab)).length == 0
        && (Regex.split_utf8 (ref re_nb) (ref u8_aab)).length == 1
        && Regex.replace_all_utf8 (ref re_nb) (ref u8"|") (ref u8_aab) == u8_aab
    let nb_xa_ok = eq_pair (pair_or (Regex.find_utf8 (ref re_nb) (ref u8_xa))) (4, 4)
        && eq_pair (pair_or (Regex.find (ref re_nb) (ref s16_xa))) (2, 2)
        && same_spans (ref (Regex.find_all_utf8 (ref re_nb) (ref u8_xa))) (ref [(4, 4)])
        && same_spans (ref (Regex.find_all (ref re_nb) (ref s16_xa))) (ref [(2, 2)])
        && eq_pair (pair_or (Regex.find_utf8 (ref re_nb) (ref u8_ae))) (3, 3)
        && eq_pair (pair_or (Regex.find (ref re_nb) (ref s16_ae))) (2, 2)
        && !Regex.is_match_utf8 (ref re_nb) (ref u8_em)
        && !Regex.is_match (ref re_nb) (ref s16_em)
    // Regression 2: adversarial non-matching repeated prefixes stay strictly O(n) and still find tail matches.
    let re_lp = Result.get (Regex.compile (ref "a.*b"))
    let re_mlp = Result.get (Regex.compile (ref "(?:a|c).*b"))
    let re_cdi = Result.get (Regex.compile (ref "[a-z]+@.*b"))
    let re_cdi_mb = Result.get (Regex.compile (ref "[a-z]+あ.*b"))
    let many_a_u8 = Utf8String.repeat 20000 (ref u8"a")
    let many_a_16 = String.repeat 20000 (ref "a")
    let many_at_u8 = Utf8String.repeat 10000 (ref u8"a@")
    let many_at_16 = String.repeat 10000 (ref "a@")
    let tail_a_u8 = Utf8String.repeat 500 (ref u8"a") + u8"b"
    let tail_at_u8 = Utf8String.repeat 500 (ref u8"a@") + u8"b"
    let tail_mb_u8 = Utf8String.repeat 400 (ref u8"aあ") + u8"b"
    let linear_ok = !Regex.is_match_utf8 (ref re_lp) (ref many_a_u8)
        && !Regex.is_match (ref re_lp) (ref many_a_16)
        && !Regex.is_match_utf8 (ref re_mlp) (ref many_a_u8)
        && !Regex.is_match_utf8 (ref re_cdi) (ref many_at_u8)
        && !Regex.is_match (ref re_cdi) (ref many_at_16)
        && eq_pair (pair_or (Regex.find_utf8 (ref re_lp) (ref tail_a_u8))) (0, 501)
        && eq_pair (pair_or (Regex.find_utf8 (ref re_mlp) (ref tail_a_u8))) (0, 501)
        && eq_pair (pair_or (Regex.find_utf8 (ref re_cdi) (ref tail_at_u8))) (0, 1001)
        && eq_pair (pair_or (Regex.find_utf8 (ref re_cdi_mb) (ref tail_mb_u8))) (0, 1601)
    Test.is_true (nb_aab_ok && nb_xa_ok && linear_ok)

test "GD17 nullable loop priority agrees between find, captures, and Rust regex" =
    let loops = ["*", "*?", "+", "+?", "?", "??", "{2,}", "{0,2}"]
    let mut count = 0
    let mut total = 0
    for body in ["a", "(?:)", "a|", "|a", "a|b*?"] do
        for inner in ref loops do
            for outer in ref loops do
                let pattern = "(?:(?:" + strdup (ref body) + ")" + strdup inner + ")" + strdup outer
                total = total + 1
                if differs_find_captures (ref pattern) then count = count + 1
    let mut ok = total == 320 && count == 0
    for pat in ["<(.*?)+>", "<(.*?)*>", "<(.*?){0,99}>", "<(.*?){2,}>"] do
        let re = Result.get (Regex.compile (ref pat))
        if !(eq_pair (pair_or (Regex.find (ref re) (ref "<><b>"))) (0, 2)) then ok = false
        let caps = Regex.captures (ref re) (ref "<><b>") |> Maybe.or []
        if !(same_spans (ref caps) (ref [(0, 2), (1, 1)])) then ok = false
        if Regex.replace_all (ref re) "[${1}]" (ref "<><b>") != "[][b]" then ok = false
    let re_paren = Result.get (Regex.compile (ref "\\((.*?)\\)+"))
    if !(eq_pair (pair_or (Regex.find (ref re_paren) (ref "f() + g(x)"))) (1, 3)) then ok = false
    let re_paren_in = Result.get (Regex.compile (ref "\\((.*?)+\\)"))
    if !(eq_pair (pair_or (Regex.find (ref re_paren_in) (ref "f() + g(x)"))) (1, 3)) then ok = false
    for (pat, text, expected) in [
        ("(^|,)+", ",,a", (0, 0)),
        ("(^|,)*", ",,a", (0, 0)),
        ("(a??)+", "aaa", (0, 0)),
        ("(a??)*", "aaa", (0, 0)),
        ("(|a)+", "aaa", (0, 0)),
        ("(|a)*", "aaa", (0, 0)),
        ("(a*?)*", "aaa", (0, 0)),
        ("<(.*?)+>(?:\\b!)?", "<><b>", (0, 2)),
        ("<(.*?)+>(?:\\b!)?", "<><b>é", (0, 2)),
        ("<(.*?)+>(?:z{200})?", "<><b>", (0, 2)),
        ("<(.*?)+>(?:z{600})?", "<><b>", (0, 2)),
        ("((?:a|b*?)+)", "abb", (0, 2)),
        ("((?:a|b*?)*)", "abb", (0, 2))
    ] do
        let re = Result.get (Regex.compile (ref pat))
        if !(eq_pair (pair_or (Regex.find (ref re) (ref text))) expected) then ok = false
        let caps = Regex.captures (ref re) (ref text) |> Maybe.or []
        if caps.length == 0 || !(eq_pair caps[0] expected) then ok = false
    let re_alt = Result.get (Regex.compile (ref "(|a)+(ab|)"))
    if !(eq_pair (pair_or (Regex.find (ref re_alt) (ref "ab"))) (0, 2)) then ok = false
    let caps_alt = Regex.captures (ref re_alt) (ref "ab") |> Maybe.or []
    if !(same_spans (ref caps_alt) (ref [(0, 2), (0, 0), (0, 2)])) then ok = false
    if Regex.replace_all (ref re_alt) "<${0},${2}>" (ref "ab") != "<ab,ab><,>" then ok = false
    let re_astar = Result.get (Regex.compile (ref "(a*)*"))
    let caps_astar = Regex.captures (ref re_astar) (ref "b") |> Maybe.or []
    if !(same_spans (ref caps_astar) (ref [(0, 0), (0, 0)])) then ok = false
    Test.is_true ok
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
            .unwrap_or_else(|error| panic!("{target:?} -O{optimization}: {}", error.message));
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

/// D34: verifies 2-byte SIMD Teddy (including `\b`, `(?m)^`, `^`, `\A` multi-literal prefilters,
/// 64+ literals, 1-byte >8-literal Teddy, and UTF-16 16-bit SIMD), NFA start ε-closure 32B start-state
/// skip, flat power-of-2 `i32` eager/lazy DFA (including seamless >256-state fallback to class-compressed
/// LazyDfa and >2048-state fallback to PikeVM), and anchored One-Pass capture DFA (with clean non-ASCII
/// and ambiguous fallback to PR89 bounded PikeVM) on native and WASM at `-O0` and `-O3`.
#[test]
fn d34_teddy_start_skip_flat_dfa_and_onepass_captures() {
    use tsuzuri::driver::{Target, TestOptions, run_tests};

    let source = r#"
def same_spans :: ref [(i64 * i64)] -> ref [(i64 * i64)] -> bool
fn same_spans a b =
    if a.length != b.length then false
    else
        let mut ok = true
        let mut i = 0
        while ok && i < a.length do
            match (a[i], b[i]) with
            | ((s1, e1), (s2, e2)) -> if s1 != s2 || e1 != e2 then ok = false
            i = i + 1
        ok

def pair_or :: Maybe<(i64 * i64)> -> (i64 * i64)
fn pair_or m = Maybe.or (-1, -1) m

def eq_pair :: (i64 * i64) -> (i64 * i64) -> bool
fn eq_pair a b =
    match (a, b) with
    | ((s1, e1), (s2, e2)) -> s1 == s2 && e1 == e2

test "D34 Phase 1: 2-byte SIMD Teddy with word/line/start boundaries, 64+ literals, and UTF-16 SIMD" =
    let mut ok = true
    let re_wb = Result.get (Regex.compile (ref "\\b(?:ERROR|WARN|FATAL|CRITICAL|TIMEOUT|REFUSED)\\b"))
    // Sweep across 32B / 16B / 8-unit UTF-16 lane boundaries and verify zero-alloc find_all_bytes_into.
    for pad in [0, 1, 7, 8, 9, 15, 16, 17, 31, 32, 33, 47, 48, 49, 63, 64, 65, 95, 96, 97] do
        let fill = Utf8String.repeat pad (ref u8".")
        let s8 = Utf8String.clone (ref fill) + u8"xERROR WARNS REFUSED!"
        let s16 = String.from_utf8 (ref s8)
        let exp = (pad + 13, pad + 20)
        if !(eq_pair (pair_or (Regex.find_bytes (ref re_wb) (Utf8String.as_bytes (ref s8)))) exp) then ok = false
        if !(eq_pair (pair_or (Regex.find_utf8 (ref re_wb) (ref s8))) exp) then ok = false
        if !(eq_pair (pair_or (Regex.find (ref re_wb) (ref s16))) exp) then ok = false
    // Unicode word boundary adjacent to ASCII keyword (`é` is \w in Unicode mode!).
    let uni_wb8 = u8"éERROR FATALé TIMEOUT"
    let uni_wb16 = "éERROR FATALé TIMEOUT"
    if !(eq_pair (pair_or (Regex.find_utf8 (ref re_wb) (ref uni_wb8))) (16, 23)) then ok = false
    if !(eq_pair (pair_or (Regex.find (ref re_wb) (ref uni_wb16))) (14, 21)) then ok = false
    // Zero-alloc guarantee on `\b(?:ERROR|...)\b` via `find_all_bytes_into`.
    let hot = u8"ok ERROR and WARN then FATAL/CRITICAL TIMEOUT REFUSED"
    let hot_b = Utf8String.as_bytes (ref hot)
    let mut reuse: Vec<(i64 * i64)> = Vec.with_cap 16
    let snap = Alloc.snapshot ()
    reuse = Vec.clear reuse
    Regex.find_all_bytes_into (ref re_wb) hot_b (ref mut reuse)
    let used = Alloc.since snap
    if Vec.len (ref reuse) != 6 || used.allocs != 0 || used.frees != 0 then ok = false
    // Leftmost-first priority with trailing `\b`: `\b(?:a|ab)\b` must match `"ab"`, not fail on `"a"`.
    let re_wb_alt = Result.get (Regex.compile (ref "\\b(?:a|ab)\\b"))
    if !(eq_pair (pair_or (Regex.find_utf8 (ref re_wb_alt) (ref u8"ab"))) (0, 2)) then ok = false
    if !(eq_pair (pair_or (Regex.find (ref re_wb_alt) (ref "ab"))) (0, 2)) then ok = false
    // 70+ literals (>64 literals, >8 distinct first bytes and >8 distinct UTF-16 first code units).
    let pat70 = "aa0|bb1|cc2|dd3|ee4|ff5|gg6|hh7|ii8|jj9|kk0|ll1|mm2|nn3|oo4|pp5|qq6|rr7|ss8|tt9|uu0|vv1|ww2|xx3|yy4|zz5|AA0|BB1|CC2|DD3|EE4|FF5|GG6|HH7|II8|JJ9|KK0|LL1|MM2|NN3|OO4|PP5|QQ6|RR7|SS8|TT9|UU0|VV1|WW2|XX3|YY4|ZZ5|0a0|1b1|2c2|3d3|4e4|5f5|6g6|7h7|8i8|9j9|!k0|@l1|#m2|$n3|%o4|^p5|&q6|zz5x"
    let re70 = Result.get (Regex.compile (ref pat70))
    let hay70_8 = Utf8String.repeat 40 (ref u8".") + u8"zz5x" + Utf8String.repeat 35 (ref u8".") + u8"&q6"
    let hay70_16 = String.from_utf8 (ref hay70_8)
    let all70_8 = Regex.find_all_utf8 (ref re70) (ref hay70_8)
    let all70_16 = Regex.find_all (ref re70) (ref hay70_16)
    // `zz5` precedes `zz5x` in alternation order, so leftmost-first must match `zz5` (40..43), then `&q6` (79..82).
    if !(same_spans (ref all70_8) (ref [(40, 43), (79, 82)])) then ok = false
    if !(same_spans (ref all70_16) (ref [(40, 43), (79, 82)])) then ok = false
    // 1-byte Teddy with >8 distinct single-byte branches + priority check.
    let re_1b = Result.get (Regex.compile (ref "a|b|c|d|e|f|g|h|i|j|k|l|ab"))
    let s1b_8 = Utf8String.repeat 35 (ref u8".") + u8"ab" + Utf8String.repeat 20 (ref u8".") + u8"l"
    let s1b_16 = String.from_utf8 (ref s1b_8)
    if !(same_spans (ref (Regex.find_all_utf8 (ref re_1b) (ref s1b_8))) (ref [(35, 36), (36, 37), (57, 58)])) then ok = false
    if !(same_spans (ref (Regex.find_all (ref re_1b) (ref s1b_16))) (ref [(35, 36), (36, 37), (57, 58)])) then ok = false
    // Leading `(?m)^`, `^`, `\A`, and `\b` multi-literal fast paths and prefix prefilters.
    let re_ml_line = Result.get (Regex.compile (ref "(?m)^(?:ERROR|WARN|INFO)"))
    let ml_line_8 = u8"xERROR\nWARN\r\nINFO"
    let ml_line_16 = "xERROR\nWARN\r\nINFO"
    if !(same_spans (ref (Regex.find_all_utf8 (ref re_ml_line) (ref ml_line_8))) (ref [(7, 11), (13, 17)])) then ok = false
    if !(same_spans (ref (Regex.find_all (ref re_ml_line) (ref ml_line_16))) (ref [(7, 11), (13, 17)])) then ok = false
    let re_ml_start = Result.get (Regex.compile (ref "\\A(?:GET|POST|PUT)"))
    if !(eq_pair (pair_or (Regex.find_utf8 (ref re_ml_start) (ref u8"POST /api"))) (0, 4)) then ok = false
    if !(eq_pair (pair_or (Regex.find_utf8 (ref re_ml_start) (ref u8"xPOST /api"))) (-1, -1)) then ok = false
    if !(eq_pair (pair_or (Regex.find (ref re_ml_start) (ref "POST /api"))) (0, 4)) then ok = false
    if !(eq_pair (pair_or (Regex.find (ref re_ml_start) (ref "xPOST /api"))) (-1, -1)) then ok = false
    let re_wb_pre = Result.get (Regex.compile (ref "\\b(?:ERROR|WARN|FATAL)\\s+\\d+"))
    let wb_pre_8 = u8"xERROR 1 WARN 42 FATAL\t7"
    let wb_pre_16 = "xERROR 1 WARN 42 FATAL\t7"
    if !(same_spans (ref (Regex.find_all_utf8 (ref re_wb_pre) (ref wb_pre_8))) (ref [(9, 16), (17, 24)])) then ok = false
    if !(same_spans (ref (Regex.find_all (ref re_wb_pre) (ref wb_pre_16))) (ref [(9, 16), (17, 24)])) then ok = false
    let re_anc_pre = Result.get (Regex.compile (ref "\\A(?:GET|POST|PUT)\\s+/\\w+"))
    if !(eq_pair (pair_or (Regex.find_utf8 (ref re_anc_pre) (ref u8"PUT /v1"))) (0, 7)) then ok = false
    if !(eq_pair (pair_or (Regex.find_utf8 (ref re_anc_pre) (ref u8"xPUT /v1"))) (-1, -1)) then ok = false
    // 10 Japanese literals (>8 distinct UTF-16 anchors + multi-byte UTF-8 2-byte Teddy).
    let re_jp10 = Result.get (Regex.compile (ref "吾輩|猫|東京|大阪|横浜|札幌|福岡|仙台|名古屋|京都"))
    let jp_hay8 = Utf8String.repeat 20 (ref u8"あ") + u8"京都と横浜と猫"
    let jp_hay16 = String.from_utf8 (ref jp_hay8)
    let jp_all8 = Regex.find_all_utf8 (ref re_jp10) (ref jp_hay8)
    let jp_all16 = Regex.find_all (ref re_jp10) (ref jp_hay16)
    if jp_all8.length != 3 || jp_all16.length != 3 then ok = false
    if !(same_spans (ref jp_all16) (ref [(20, 22), (23, 25), (26, 27)])) then ok = false
    Test.is_true ok

test "D34 Phase 2 & 3: 32B NFA start-state skip, flat i32 eager/lazy DFA, and >256/>2048 fallback" =
    let mut ok = true
    let re_dfa = Result.get (Regex.compile (ref "[a-z]{3,12}_[a-z]{3,12}(?:_[0-9]{1,4})?"))
    let re_2r = Result.get (Regex.compile (ref "(?:[a-z]+|[A-Z]+)_[0-9]+"))
    let re_3r = Result.get (Regex.compile (ref "[a-zA-Z0-9]+_[a-z]+"))
    let re_m2 = Result.get (Regex.compile (ref "\\b[a-z]+_[0-9]+\\b"))
    // Sweep 32B / 16B / scalar immediate-hit boundaries (including pad == 0 for scalar immediate check).
    for pad in [0, 1, 15, 16, 17, 31, 32, 33, 63, 64, 65, 95, 96, 97] do
        let dots = Utf8String.repeat pad (ref u8".")
        let s1 = Utf8String.clone (ref dots) + u8"foo_bar_42!"
        let s1_16 = String.from_utf8 (ref s1)
        if !(eq_pair (pair_or (Regex.find_bytes (ref re_dfa) (Utf8String.as_bytes (ref s1)))) (pad, pad + 10)) then ok = false
        if !(eq_pair (pair_or (Regex.find (ref re_dfa) (ref s1_16))) (pad, pad + 10)) then ok = false
        let s2 = Utf8String.clone (ref dots) + u8"ABC_99!"
        if !(eq_pair (pair_or (Regex.find_bytes (ref re_2r) (Utf8String.as_bytes (ref s2)))) (pad, pad + 6)) then ok = false
        let s3 = Utf8String.clone (ref dots) + u8"9aZ_ok!"
        if !(eq_pair (pair_or (Regex.find_bytes (ref re_3r) (Utf8String.as_bytes (ref s3)))) (pad, pad + 6)) then ok = false
        let s4 = Utf8String.clone (ref dots) + u8"ab_12!"
        if !(eq_pair (pair_or (Regex.find_bytes (ref re_m2) (Utf8String.as_bytes (ref s4)))) (pad, pad + 5)) then ok = false
    // Zero-alloc eager flat i32 DFA on `find_all_bytes_into`.
    let hot = u8"000 foo_bar 111 alpha_beta_999 222 xx_yy"
    let hot_b = Utf8String.as_bytes (ref hot)
    let mut reuse: Vec<(i64 * i64)> = Vec.with_cap 16
    let snap = Alloc.snapshot ()
    reuse = Vec.clear reuse
    Regex.find_all_bytes_into (ref re_dfa) hot_b (ref mut reuse)
    let used = Alloc.since snap
    if Vec.len (ref reuse) != 2 || used.allocs != 0 || used.frees != 0 then ok = false
    // Mid-search seamless fallback from lazy flat i32 DFA (256-state cap) to class-compressed LazyDfa (2048-state cap):
    // `[01]*1[01]{8}` has 2^9 = 512 states (exceeds flat 256, fits class-compressed 2048).
    let re_512 = Result.get (Regex.compile (ref "[01]*1[01]{8}"))
    let mut bits_v: Vec<ubyte> = Vec.with_cap 1024
    let mut state: i64 = 7
    for _ in 0 ..< 700 do
        state = (state * 1103515245 + 12345) % 2147483648
        let ch = if ((state / 65536) &&& 1) == 0 then 48ubyte else 49ubyte
        Vec.push_mut ch (ref mut bits_v)
    Vec.push_mut 120ubyte (ref mut bits_v)
    let tail_s = Vec.len (ref bits_v)
    Vec.push_mut 49ubyte (ref mut bits_v)
    for _ in 0 ..< 8 do Vec.push_mut 48ubyte (ref mut bits_v)
    let hay512 = Vec.to_array bits_v
    let all512_b = Regex.find_all_bytes (ref re_512) (ref hay512)
    let hay512_u8 = Maybe.get (Utf8String.from_slice (ref hay512))
    let hay512_16 = String.from_utf8 (ref hay512_u8)
    let all512_16 = Regex.find_all (ref re_512) (ref hay512_16)
    if all512_b.length < 2 || !(same_spans (ref all512_b) (ref all512_16)) then ok = false
    if !(eq_pair all512_b[all512_b.length - 1] (tail_s, tail_s + 9)) then ok = false
    // Empty-matchable pattern must NOT skip past start.
    let re_opt = Result.get (Regex.compile (ref "(?:a*)b?"))
    let opt_all = Regex.find_all_utf8 (ref re_opt) (ref u8"xab")
    if !(same_spans (ref opt_all) (ref [(0, 0), (1, 3), (3, 3)])) then ok = false
    Test.is_true ok

test "D34 Phase 4: anchored One-Pass capture DFA, Unicode bailout, and ambiguous fallback" =
    let mut ok = true
    let pat_log = "\\[(\\d{4}-\\d{2}-\\d{2}T\\d{2}:\\d{2}:\\d{2})Z\\]\\s+(INFO|WARN|ERROR)\\s+svc=([a-z0-9-]+)\\s+lat=(\\d+)us"
    let re_log = Result.get (Regex.compile (ref pat_log))
    let log_ascii8 = u8"prefix [bad] [2026-12-28T06:00:00Z] WARN svc=auth-1 lat=42us tail"
    let log_ascii16 = "prefix [bad] [2026-12-28T06:00:00Z] WARN svc=auth-1 lat=42us tail"
    let exp_log = [(13, 60), (14, 33), (36, 40), (45, 51), (56, 58)]
    let c_b = Regex.captures_bytes (ref re_log) (Utf8String.as_bytes (ref log_ascii8)) |> Maybe.or []
    let c_u8 = Regex.captures_utf8 (ref re_log) (ref log_ascii8) |> Maybe.or []
    let c_16 = Regex.captures (ref re_log) (ref log_ascii16) |> Maybe.or []
    if !(same_spans (ref c_b) (ref exp_log)) then ok = false
    if !(same_spans (ref c_u8) (ref exp_log)) then ok = false
    if !(same_spans (ref c_16) (ref exp_log)) then ok = false
    // replace_all / replace_all_utf8 exercise One-Pass capture extraction without PikeVM workspace.
    if Regex.replace_all_utf8 (ref re_log) (ref u8"${2}:${3}=${4}") (ref log_ascii8) != u8"prefix [bad] WARN:auth-1=42 tail" then ok = false
    if Regex.replace_all (ref re_log) (ref "${2}:${3}=${4}") (ref log_ascii16) != "prefix [bad] WARN:auth-1=42 tail" then ok = false
    // Non-ASCII prefix & trailing text: match_wins succeeds on ASCII match without bailing.
    let log_jp8 = u8"日本語 [2026-12-28T06:00:00Z] ERROR svc=pay-2 lat=9us 日本語"
    let log_jp16 = "日本語 [2026-12-28T06:00:00Z] ERROR svc=pay-2 lat=9us 日本語"
    let c_jp8 = Regex.captures_utf8 (ref re_log) (ref log_jp8) |> Maybe.or []
    let c_jp16 = Regex.captures (ref re_log) (ref log_jp16) |> Maybe.or []
    if !(same_spans (ref c_jp8) (ref [(10, 56), (11, 30), (33, 38), (43, 48), (53, 54)])) then ok = false
    if !(same_spans (ref c_jp16) (ref [(4, 50), (5, 24), (27, 32), (37, 42), (47, 48)])) then ok = false
    // Unicode digits inside `\d`: One-Pass bails cleanly on non-ASCII bytes and PR89 bounded PikeVM matches!
    let log_uni8 = u8"[2026-12-28T06:00:00Z] INFO svc=api lat=\u{0661}\u{0662}us"
    let log_uni16 = "[2026-12-28T06:00:00Z] INFO svc=api lat=\u{0661}\u{0662}us"
    let c_uni8 = Regex.captures_utf8 (ref re_log) (ref log_uni8) |> Maybe.or []
    let c_uni16 = Regex.captures (ref re_log) (ref log_uni16) |> Maybe.or []
    if !(same_spans (ref c_uni8) (ref [(0, 46), (1, 20), (23, 27), (32, 35), (40, 44)])) then ok = false
    if !(same_spans (ref c_uni16) (ref [(0, 44), (1, 20), (23, 27), (32, 35), (40, 42)])) then ok = false
    // Optional group abort must not clobber earlier out_slots; repeated/lazy One-Pass & ambiguous fallback.
    let re_opt_g = Result.get (Regex.compile (ref "(a)(?:(b)c)?"))
    let c_opt_ab = Regex.captures (ref re_opt_g) (ref "ab") |> Maybe.or []
    let c_opt_abc = Regex.captures (ref re_opt_g) (ref "abc") |> Maybe.or []
    if !(same_spans (ref c_opt_ab) (ref [(0, 1), (0, 1), (-1, -1)])) then ok = false
    if !(same_spans (ref c_opt_abc) (ref [(0, 3), (0, 1), (1, 2)])) then ok = false
    let re_lazy_op = Result.get (Regex.compile (ref "(a+?)(b|)"))
    let c_l_aab = Regex.captures (ref re_lazy_op) (ref "aab") |> Maybe.or []
    let c_l_ab = Regex.captures (ref re_lazy_op) (ref "ab") |> Maybe.or []
    if !(same_spans (ref c_l_aab) (ref [(0, 1), (0, 1), (1, 1)])) then ok = false
    if !(same_spans (ref c_l_ab) (ref [(0, 2), (0, 1), (1, 2)])) then ok = false
    let re_rep_g = Result.get (Regex.compile (ref "(?:(a)|(b))+"))
    let c_rep = Regex.captures (ref re_rep_g) (ref "aba") |> Maybe.or []
    if !(same_spans (ref c_rep) (ref [(0, 3), (2, 3), (1, 2)])) then ok = false
    // Ambiguous patterns reject One-Pass at compile time and fall back cleanly to PR89 bounded PikeVM.
    let re_amb1 = Result.get (Regex.compile (ref "(a+)(a+)"))
    let c_amb1 = Regex.captures (ref re_amb1) (ref "aaaa") |> Maybe.or []
    if !(same_spans (ref c_amb1) (ref [(0, 4), (0, 3), (3, 4)])) then ok = false
    let re_amb2 = Result.get (Regex.compile (ref "(a|ab)(c|bcd)"))
    let c_amb2 = Regex.captures (ref re_amb2) (ref "abcd") |> Maybe.or []
    if !(same_spans (ref c_amb2) (ref [(0, 4), (0, 1), (1, 4)])) then ok = false
    // D34 flat lazy DFA EOI state sync: newly compiled transition consuming final byte
    // must sync `fstate` back to `state` before EOI assertion checks (both cold and cached).
    let re_eoi = Result.get (Regex.compile (ref "[01]*1[01]{9}\\b"))
    let eoi_in = u8"1000000000"
    let eoi_cold = Regex.find_bytes (ref re_eoi) (Utf8String.as_bytes (ref eoi_in))
    let eoi_cached = Regex.find_bytes (ref re_eoi) (Utf8String.as_bytes (ref eoi_in))
    let eoi_all = Regex.find_all_bytes (ref re_eoi) (Utf8String.as_bytes (ref eoi_in))
    if !(eq_pair (pair_or eoi_cold) (0, 10)) then ok = false
    if !(eq_pair (pair_or eoi_cached) (0, 10)) then ok = false
    if !(same_spans (ref eoi_all) (ref [(0, 10)])) then ok = false
    Test.is_true ok
"#;

    let module =
        analyze(source).unwrap_or_else(|error| panic!("{}: {}", error.code, error.message));
    // Verify deterministic IR with deduplicated declarations and real D34 SIMD/One-Pass/flat-DFA paths.
    let probe_module = accepts(ALL_APIS);
    let [native_ir, wasm_ir] = library(&probe_module);
    for ir in [&native_ir, &wasm_ir] {
        assert!(
            ir.contains("@tz.fn.$builtin.Simd.swizzle_lanes16(")
                && ir.contains("@tz.fn.$builtin.Simd.swizzle(")
                && ir.contains("@tz.fn.Regex.skip_start_ranges_32(")
                && ir.contains("@tz.fn.Regex.onepass_exec_bytes("),
            "expected D34 SIMD Teddy swizzle, 32B start-state skip, and One-Pass capture DFA in IR"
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
            .unwrap_or_else(|error| panic!("{target:?} -O{optimization}: {}", error.message));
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
