use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

struct TempDir(PathBuf);

impl TempDir {
    fn new(label: &str) -> Self {
        use std::sync::atomic::{AtomicU64, Ordering};
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let id = COUNTER.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "tsuzuri-inc-check-{label}-{}-{id}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).expect("create temp dir");
        Self(path)
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn write_files(root: &Path, files: &[(&str, &str)]) {
    for (rel, text) in files {
        let path = root.join(rel);
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).expect("create parent");
        }
        fs::write(&path, text).expect("write source");
    }
}

fn run_check(
    project: &Path,
    cache_dir: Option<&Path>,
    extra_args: &[&str],
    time_passes: bool,
) -> (i32, String, String) {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_tsuzuri"));
    cmd.arg("check").arg(project).args(extra_args);
    match cache_dir {
        Some(dir) => {
            cmd.env("TSUZURI_CACHE_DIR", dir);
        }
        None => {
            cmd.env("TSUZURI_CACHE_DIR", "");
        }
    }
    if time_passes {
        cmd.env("TSUZURI_TIME_PASSES", "1");
    } else {
        cmd.env_remove("TSUZURI_TIME_PASSES");
    }
    let out = cmd.output().expect("spawn tsuzuri check");
    (
        out.status.code().unwrap_or(-1),
        String::from_utf8_lossy(&out.stdout).into_owned(),
        String::from_utf8_lossy(&out.stderr).into_owned(),
    )
}

fn phase_names(stderr: &str) -> Vec<String> {
    let last = stderr.trim().lines().last().unwrap_or("");
    let val: serde_json::Value = serde_json::from_str(last)
        .unwrap_or_else(|err| panic!("expected JSON timing line, got `{last}`: {err}"));
    val["phases"]
        .as_array()
        .expect("phases array")
        .iter()
        .map(|p| p["name"].as_str().expect("phase name").to_owned())
        .collect()
}

fn snapshot_kg(kg_dir: &Path) -> BTreeMap<String, Vec<u8>> {
    fn walk(root: &Path, dir: &Path, out: &mut BTreeMap<String, Vec<u8>>) {
        for entry in fs::read_dir(dir).expect("read kg dir") {
            let entry = entry.expect("kg entry");
            let path = entry.path();
            if entry.file_type().expect("file type").is_dir() {
                walk(root, &path, out);
            } else {
                let rel = path
                    .strip_prefix(root)
                    .expect("strip prefix")
                    .to_string_lossy()
                    .replace('\\', "/");
                if rel != ".tsuzuri-kg" {
                    out.insert(rel, fs::read(&path).expect("read kg file"));
                }
            }
        }
    }
    let mut out = BTreeMap::new();
    walk(kg_dir, kg_dir, &mut out);
    out
}

fn assert_kg_matches_cold(project: &Path, cache_dir: &Path, label: &str) {
    let kg_dir = project.join("target/tz/kg");
    let inc_kg = snapshot_kg(&kg_dir);
    let cold_dir = project.parent().unwrap().join(format!("cold-kg-{label}"));
    let _ = fs::remove_dir_all(&cold_dir);
    let (code, _, stderr) = run_check(
        project,
        None,
        &["--kg-dir", cold_dir.to_str().unwrap()],
        false,
    );
    assert_eq!(code, 0, "{label}: cold check failed: {stderr}");
    let cold_kg = snapshot_kg(&cold_dir);
    let _ = fs::remove_dir_all(&cold_dir);
    assert_eq!(
        inc_kg.keys().collect::<Vec<_>>(),
        cold_kg.keys().collect::<Vec<_>>(),
        "{label}: KG file set diverged from cold"
    );
    for (rel, inc_bytes) in &inc_kg {
        let cold_bytes = &cold_kg[rel];
        assert_eq!(
            String::from_utf8_lossy(inc_bytes),
            String::from_utf8_lossy(cold_bytes),
            "{label}: KG file `{rel}` diverged from cold"
        );
    }
    // Verify cache_dir was actually populated with disk root snapshot.
    assert!(
        fs::read_dir(cache_dir.join("frontend"))
            .expect("frontend dir")
            .any(|e| e
                .ok()
                .and_then(|e| e.file_name().into_string().ok())
                .is_some_and(|n| n.starts_with("rc-") && n.ends_with(".tzrc"))),
        "{label}: expected rc-*.tzrc in frontend cache"
    );
}

#[test]
fn pb56_build20_body_edits_hit_disk_incremental_and_match_cold_kg() {
    let dir = TempDir::new("build20");
    let proj = dir.path().join("proj");
    let cache = dir.path().join("cache");
    let write_mod = |m: usize, salt: usize| {
        let mut code = String::new();
        for f in 0..20 {
            let dep = if m > 0 {
                format!("M{}.f{f} x + ", m - 1)
            } else {
                String::new()
            };
            code.push_str(&format!(
                "def f{f} :: i64 -> i64 = \\x -> {dep}x + {}\n",
                m * 20 + f + salt
            ));
        }
        write_files(&proj, &[(&format!("M{m}.tz"), &code)]);
    };
    for m in 0..19 {
        write_mod(m, 0);
    }
    let mut main_code = String::new();
    for f in 0..20 {
        main_code.push_str(&format!(
            "def f{f} :: i64 -> i64 = \\x -> M18.f{f} x + {f}\n"
        ));
    }
    main_code.push_str(
        "def main :: own unit -> i32 = \\() ->\n    let s = f0 1 + f19 2\n    if s > 0 { 0 } else { 1 }\n",
    );
    write_files(&proj, &[("Main.tz", &main_code)]);

    // Cold seed with default KG enabled.
    let (code, _, stderr) = run_check(&proj, Some(&cache), &[], true);
    assert_eq!(code, 0, "cold failed: {stderr}");

    // Edit 1 (KG enabled): must hit `disk-root-incremental` and match cold KG byte-for-byte.
    write_mod(10, 1);
    let (code, _, stderr) = run_check(&proj, Some(&cache), &[], true);
    assert_eq!(code, 0, "edit1 failed: {stderr}");
    assert!(
        phase_names(&stderr)
            .iter()
            .any(|p| p == "disk-root-incremental"),
        "edit1 must hit disk-root-incremental, got: {stderr}"
    );
    assert_kg_matches_cold(&proj, &cache, "build20-edit1");

    // Edit 2 (consecutive edit on same module): must also hit `disk-root-incremental` and match cold KG.
    write_mod(10, 42);
    let (code, _, stderr) = run_check(&proj, Some(&cache), &[], true);
    assert_eq!(code, 0, "edit2 failed: {stderr}");
    assert!(
        phase_names(&stderr)
            .iter()
            .any(|p| p == "disk-root-incremental"),
        "edit2 must hit disk-root-incremental, got: {stderr}"
    );
    assert_kg_matches_cold(&proj, &cache, "build20-edit2");

    // Edit 3 (`--no-kg`): must also hit `disk-root-incremental`.
    write_mod(5, 7);
    let (code, _, stderr) = run_check(&proj, Some(&cache), &["--no-kg"], true);
    assert_eq!(code, 0, "edit3 --no-kg failed: {stderr}");
    assert!(
        phase_names(&stderr)
            .iter()
            .any(|p| p == "disk-root-incremental"),
        "edit3 --no-kg must hit disk-root-incremental, got: {stderr}"
    );
}

#[test]
fn pb56_gd18_new_specialization_and_drop_environments_e1013() {
    // Part A: introducing a new generic instantiation inside a monomorphic body edit must not
    // panic on empty `lineage` and must match cold check & KG.
    {
        let dir = TempDir::new("gd18-a");
        let proj = dir.path().join("proj");
        let cache = dir.path().join("cache");
        let base = "def first :: ref ['a] -> i64 = \\values -> values.length\n\
                    def size :: i64 -> i64 = \\n ->\n    n + 1\n\
                    def main :: own unit -> i32 = \\() ->\n    IO.puts (str (size 3))\n    0\n";
        let edited = base.replace("n + 1", "first (ref [n, 1])");
        write_files(&proj, &[("Main.tz", base)]);
        assert_eq!(run_check(&proj, Some(&cache), &[], false).0, 0);

        write_files(&proj, &[("Main.tz", &edited)]);
        let (code, _, stderr) = run_check(&proj, Some(&cache), &[], false);
        assert_eq!(code, 0, "GD18 Part A failed: {stderr}");
        assert_kg_matches_cold(&proj, &cache, "gd18-a");
    }

    // Part B1: edited function gains a Drop-carrying closure capture -> E1013 must not be missed;
    // benign edit keeping empty drop_environments takes incremental path.
    {
        let dir = TempDir::new("gd18-b1");
        let proj = dir.path().join("proj");
        let cache = dir.path().join("cache");
        let trace = "record Trace {r} { label: ref {r} string }\n\
                     instance Drop<Trace> {\n    fn drop t = IO.eputs (\"end of \" + t.label)\n}\n\
                     def width :: ref Arc<Trace> -> i64 = \\t -> (Arc.get t).label.length\n";
        let make_main = |expr: &str, count: &str| {
            format!(
                "def handle :: i64 -> i64 = \\n ->\n\
                     let mut size = \\() -> 0\n\
                     let name = String.repeat {count} (ref \"request-\")\n\
                     let trace = Arc.new (Trace {{ label: ref name }})\n\
                     size = \\() -> {expr}\n\
                     size ()\n\
                 def main :: own unit -> i32 = \\() ->\n    IO.puts (str (handle 5))\n    0\n"
            )
        };
        write_files(
            &proj,
            &[("Trace.tz", trace), ("Main.tz", &make_main("n", "n"))],
        );
        assert_eq!(run_check(&proj, Some(&cache), &["--no-kg"], false).0, 0);

        // Benign edit: matches cold diagnostics/exit code (Arc.new owned_sink triggers sound fallback).
        write_files(&proj, &[("Main.tz", &make_main("n", "(n + 1)"))]);
        let (inc_code, _, inc_err) = run_check(&proj, Some(&cache), &["--no-kg"], false);
        let (cold_code, _, cold_err) = run_check(&proj, None, &["--no-kg"], false);
        assert_eq!(inc_code, 0, "GD18 B1 benign edit failed: {inc_err}");
        assert_eq!(inc_code, cold_code);
        assert_eq!(inc_err, cold_err);

        // Drop-capturing edit: must fall back and emit cold-identical E1013.
        write_files(
            &proj,
            &[("Main.tz", &make_main("Trace.width (ref trace)", "n"))],
        );
        let (inc_code, _, inc_err) = run_check(&proj, Some(&cache), &["--no-kg"], false);
        let (cold_code, _, cold_err) = run_check(&proj, None, &["--no-kg"], false);
        assert_ne!(inc_code, 0, "GD18 B1 capture must fail with E1013");
        assert!(inc_err.contains("E1013"), "expected E1013, got: {inc_err}");
        assert_eq!(inc_code, cold_code);
        assert_eq!(inc_err, cold_err);
    }

    // Part B1b: clean baseline with `Drop` type hits disk-root-incremental on benign edit, then
    // falls back and catches E1013 when a body edit introduces a Drop-carrying closure capture.
    {
        let dir = TempDir::new("gd18-b1b");
        let proj = dir.path().join("proj");
        let cache = dir.path().join("cache");
        let trace = "record Trace {r} { label: ref {r} string }\n\
                     instance Drop<Trace> {\n    fn drop t = IO.eputs (\"end of \" + t.label)\n}\n\
                     def width :: ref Arc<Trace> -> i64 = \\t -> (Arc.get t).label.length\n";
        let main_base = "def handle :: i64 -> i64 = \\n -> n + 1\n\
                         def main :: own unit -> i32 = \\() ->\n    IO.puts (str (handle 5))\n    0\n";
        write_files(&proj, &[("Trace.tz", trace), ("Main.tz", main_base)]);
        assert_eq!(run_check(&proj, Some(&cache), &["--no-kg"], false).0, 0);

        // Benign edit hits disk-root-incremental even with `instance Drop<Trace>` in another module.
        let main_benign = main_base.replace("n + 1", "n + 2");
        write_files(&proj, &[("Main.tz", &main_benign)]);
        let (code, _, stderr) = run_check(&proj, Some(&cache), &["--no-kg"], true);
        assert_eq!(code, 0, "GD18 B1b benign edit failed: {stderr}");
        assert!(
            phase_names(&stderr)
                .iter()
                .any(|p| p == "disk-root-incremental"),
            "GD18 B1b benign edit must hit disk-root-incremental, got: {stderr}"
        );

        // Introducing a Drop-carrying closure capture must fail with cold-identical E1013.
        let main_capture = "def handle :: i64 -> i64 = \\n ->\n\
                                let mut size = \\() -> 0\n\
                                let name = String.repeat n (ref \"request-\")\n\
                                let trace = Arc.new (Trace { label: ref name })\n\
                                size = \\() -> Trace.width (ref trace)\n\
                                size ()\n\
                            def main :: own unit -> i32 = \\() ->\n    IO.puts (str (handle 5))\n    0\n";
        write_files(&proj, &[("Main.tz", main_capture)]);
        let (inc_code, _, inc_err) = run_check(&proj, Some(&cache), &["--no-kg"], false);
        let (cold_code, _, cold_err) = run_check(&proj, None, &["--no-kg"], false);
        assert_ne!(inc_code, 0, "GD18 B1b capture must fail with E1013");
        assert!(inc_err.contains("E1013"), "expected E1013, got: {inc_err}");
        assert_eq!(inc_code, cold_code);
        assert_eq!(inc_err, cold_err);
    }

    // Part B2: Owned.function and tzroutine edits affect unedited `digits` via `drop_environments.others`.
    let guard = "record Guard { n: i64 }\n\
                 instance Drop<Guard> {\n    fn drop _g = ()\n}\n\
                 def make :: i64 -> Guard = \\n -> Guard { n: n }\n";
    let digits = "def digits :: i64 -> i64 = \\n ->\n\
                      let mut count = \\() -> 0\n\
                      let text = str n\n\
                      let view = ref text\n\
                      count = \\() -> view.length\n\
                      count ()\n";
    for (tag, base_tail, edit_tail) in [
        (
            "owned",
            "let job = Owned.function (\\() -> n)\n    Owned.call (ref job) ()",
            "let job = Owned.function (\\() -> guard.n)\n    Owned.call (ref job) ()",
        ),
        (
            "tzroutine",
            "tzroutine { note n }\n    n",
            "tzroutine { note guard.n }\n    n",
        ),
    ] {
        let dir = TempDir::new(&format!("gd18-b2-{tag}"));
        let proj = dir.path().join("proj");
        let cache = dir.path().join("cache");
        let note = if base_tail.contains("note") {
            "def note :: i64 -> unit = \\_x -> ()\n"
        } else {
            ""
        };
        let base = format!(
            "{digits}{note}def start :: i64 -> i64 = \\n ->\n    let guard = Guard.make n\n    {base_tail}\n\
             def main :: own unit -> i32 = \\() ->\n    IO.puts (str (digits 12345 + start 1))\n    0\n"
        );
        let edited = base.replace(base_tail, edit_tail);
        write_files(&proj, &[("Guard.tz", guard), ("Main.tz", &base)]);
        assert_eq!(run_check(&proj, Some(&cache), &["--no-kg"], false).0, 0);

        write_files(&proj, &[("Main.tz", &edited)]);
        let (inc_code, _, inc_err) = run_check(&proj, Some(&cache), &["--no-kg"], false);
        let (cold_code, _, cold_err) = run_check(&proj, None, &["--no-kg"], false);
        assert_ne!(inc_code, 0, "GD18 B2 {tag} must fail with E1013");
        assert!(inc_err.contains("E1013"), "expected E1013, got: {inc_err}");
        assert_eq!(inc_code, cold_code);
        assert_eq!(inc_err, cold_err);
    }
}

#[test]
fn pb56_gd19_tests_jsonl_preserved_across_body_edits() {
    let dir = TempDir::new("gd19");
    let proj = dir.path().join("proj");
    let cache = dir.path().join("cache");
    let base = "test \"area\" = assert (area 3 4 == 12)\n\n\
                bench \"area\" = Bench.of (\\() -> area 3 4)\n\n\
                def area :: i64 -> i64 -> i64 = \\w h ->\n    w * h\n\n\
                def main :: own unit -> i32 = \\() ->\n    IO.puts (str (area 3 4))\n    0\n";
    let edited = base.replace("w * h", "w + h");
    write_files(&proj, &[("Main.tz", base)]);
    let (code, _, stderr) = run_check(&proj, Some(&cache), &[], false);
    assert_eq!(code, 0, "GD19 cold failed: {stderr}");

    write_files(&proj, &[("Main.tz", &edited)]);
    let (code, _, stderr) = run_check(&proj, Some(&cache), &[], true);
    assert_eq!(code, 0, "GD19 edited failed: {stderr}");
    assert!(
        phase_names(&stderr)
            .iter()
            .any(|p| p == "disk-root-incremental"),
        "GD19 body edit must hit disk-root-incremental, got: {stderr}"
    );
    let tests_jsonl =
        fs::read_to_string(proj.join("target/tz/kg/tests.jsonl")).expect("tests.jsonl");
    assert!(
        tests_jsonl.contains("\"kind\":\"test\"") && tests_jsonl.contains("\"kind\":\"bench\""),
        "GD19: tests.jsonl lost test/bench rows: {tests_jsonl}"
    );
    assert_kg_matches_cold(&proj, &cache, "gd19-edited");
}

#[test]
fn pb56_fallbacks_and_warnings_match_cold_byte_for_byte() {
    let dir = TempDir::new("fallbacks");
    let proj = dir.path().join("proj");
    let cache = dir.path().join("cache");
    let base_lib = "\
const FACTOR: i64 = 3
const def scale :: i64 -> i64 = \\n -> n * FACTOR
def twice :: Add<'a> -> 'a = \\v -> v + v
private def helper :: i64 -> i64 = \\n -> n + 1
def compute :: i64 -> i64 = \\n -> twice (scale (helper n))
";
    let base_inst = "\
record Tag { id: i64 }
instance Eq<Tag> {
    fn eq a b = a.id == b.id
    fn ne a b = a.id != b.id
}
def same :: Tag -> Tag -> bool = \\a b -> a == b
";
    let base_main = "\
def main :: own unit -> i32 = \\() ->
    let ok = Inst.same (Inst.Tag { id: 1 }) (Inst.Tag { id: 1 })
    if ok && Lib.compute 4 > 0 { 0 } else { 1 }
";
    write_files(
        &proj,
        &[
            ("Lib.tz", base_lib),
            ("Inst.tz", base_inst),
            ("Main.tz", base_main),
        ],
    );
    assert_eq!(run_check(&proj, Some(&cache), &[], false).0, 0);

    // 1. Unused private warning toggled by monomorphic body edit: hits incremental & matches cold.
    let lib_unused = base_lib.replace("twice (scale (helper n))", "twice (scale n)");
    write_files(&proj, &[("Lib.tz", &lib_unused)]);
    let (inc_code, _, inc_warn) = run_check(&proj, Some(&cache), &[], false);
    let (cold_code, _, cold_warn) = run_check(&proj, None, &["--no-kg"], false);
    assert_eq!(inc_code, 0);
    assert_eq!(inc_code, cold_code);
    assert!(
        inc_warn.contains("helper"),
        "expected unused warning on helper: {inc_warn}"
    );
    assert_eq!(inc_warn, cold_warn);
    assert_kg_matches_cold(&proj, &cache, "unused-private");

    // Restore clean baseline.
    write_files(&proj, &[("Lib.tz", base_lib)]);
    assert_eq!(run_check(&proj, Some(&cache), &[], false).0, 0);

    // 2. `const` change -> fallback, matches cold diagnostics & KG.
    let lib_const = base_lib.replace("FACTOR: i64 = 3", "FACTOR: i64 = 5");
    write_files(&proj, &[("Lib.tz", &lib_const)]);
    let (code, _, stderr) = run_check(&proj, Some(&cache), &[], true);
    assert_eq!(code, 0, "const change failed: {stderr}");
    assert!(
        !phase_names(&stderr)
            .iter()
            .any(|p| p == "disk-root-incremental"),
        "const edit must fall back to full analysis"
    );
    assert_kg_matches_cold(&proj, &cache, "const-edit");

    // 3. `const def` body change -> fallback, matches cold KG.
    let lib_const_def = lib_const.replace("n * FACTOR", "n * FACTOR + 1");
    write_files(&proj, &[("Lib.tz", &lib_const_def)]);
    let (code, _, stderr) = run_check(&proj, Some(&cache), &[], true);
    assert_eq!(code, 0, "const def change failed: {stderr}");
    assert!(
        !phase_names(&stderr)
            .iter()
            .any(|p| p == "disk-root-incremental"),
        "const def edit must fall back to full analysis"
    );
    assert_kg_matches_cold(&proj, &cache, "const-def-edit");

    // 4. Generic function body change (`twice`) -> fallback, matches cold KG.
    let lib_generic = lib_const_def.replace("v + v", "v + v + v");
    write_files(&proj, &[("Lib.tz", &lib_generic)]);
    let (code, _, stderr) = run_check(&proj, Some(&cache), &[], true);
    assert_eq!(code, 0, "generic body change failed: {stderr}");
    assert!(
        !phase_names(&stderr)
            .iter()
            .any(|p| p == "disk-root-incremental"),
        "generic body edit must fall back to full analysis"
    );
    assert_kg_matches_cold(&proj, &cache, "generic-edit");

    // 5. Instance method body change -> fallback, matches cold KG.
    let inst_edit = base_inst.replace("a.id == b.id", "a.id == b.id && true");
    write_files(&proj, &[("Inst.tz", &inst_edit)]);
    let (code, _, stderr) = run_check(&proj, Some(&cache), &[], true);
    assert_eq!(code, 0, "instance edit failed: {stderr}");
    assert!(
        !phase_names(&stderr)
            .iter()
            .any(|p| p == "disk-root-incremental"),
        "instance edit must fall back to full analysis"
    );
    assert_kg_matches_cold(&proj, &cache, "instance-edit");

    // 6. Signature change -> fallback, error matches cold byte-for-byte.
    let lib_sig = lib_generic.replace(
        "def compute :: i64 -> i64 = \\n ->",
        "def compute :: i64 -> i64 -> i64 = \\n k -> k +",
    );
    write_files(&proj, &[("Lib.tz", &lib_sig)]);
    let (inc_code, _, inc_err) = run_check(&proj, Some(&cache), &["--no-kg"], false);
    let (cold_code, _, cold_err) = run_check(&proj, None, &["--no-kg"], false);
    assert_ne!(inc_code, 0);
    assert_eq!(inc_code, cold_code);
    assert_eq!(inc_err, cold_err);

    // 7. Type error inside monomorphic body -> fallback, matches cold byte-for-byte, then recovers.
    let lib_type_err = lib_generic.replace("helper n", "helper \"bad\"");
    write_files(&proj, &[("Lib.tz", &lib_type_err)]);
    let (inc_code, _, inc_err) = run_check(&proj, Some(&cache), &["--no-kg"], false);
    let (cold_code, _, cold_err) = run_check(&proj, None, &["--no-kg"], false);
    assert_ne!(inc_code, 0);
    assert_eq!(inc_code, cold_code);
    assert_eq!(inc_err, cold_err);

    // Recovery + subsequent body edit hits incremental again.
    let lib_recovered = lib_generic.replace("n + 1", "n + 2");
    write_files(&proj, &[("Lib.tz", &lib_recovered)]);
    let (code, _, stderr) = run_check(&proj, Some(&cache), &[], true);
    assert_eq!(code, 0, "recovery failed: {stderr}");
    assert!(
        phase_names(&stderr)
            .iter()
            .any(|p| p == "disk-root-incremental"),
        "recovery body edit must hit disk-root-incremental, got: {stderr}"
    );
    assert_kg_matches_cold(&proj, &cache, "recovered");

    // 8. Test-free project: editing B.g to call A.f creates mutual recursion; KG facts/A.jsonl
    //    must update `recursion` to match cold analysis byte-for-byte.
    let rec_proj = dir.path().join("mutual_rec_proj");
    let rec_cache = dir.path().join("mutual_rec_cache");
    write_files(
        &rec_proj,
        &[
            (
                "A.tz",
                "def rec f :: i64 -> i64 = \\n ->\n    if n <= 0 then 0 else B.g (n - 1)\n",
            ),
            (
                "B.tz",
                "def rec g :: i64 -> i64 = \\n ->\n    if n <= 0 then 1 else n\n",
            ),
            (
                "Main.tz",
                "def main :: own unit -> i32 = \\() -> (A.f 4) as i32\n",
            ),
        ],
    );
    let (code, _, stderr) = run_check(&rec_proj, Some(&rec_cache), &[], false);
    assert_eq!(code, 0, "mutual-rec cold failed: {stderr}");
    write_files(
        &rec_proj,
        &[(
            "B.tz",
            "def rec g :: i64 -> i64 = \\n ->\n    if n <= 0 then 1 else A.f (n - 1)\n",
        )],
    );
    let (code, _, stderr) = run_check(&rec_proj, Some(&rec_cache), &[], false);
    assert_eq!(code, 0, "mutual-rec edit failed: {stderr}");
    assert_kg_matches_cold(&rec_proj, &rec_cache, "mutual-recursion-introduced");

    // 9. Mixed-mode `--no-kg` edit on A followed by KG-enabled edit on B must not publish stale
    //    KG facts/rows for A.
    let mix_proj = dir.path().join("mixed_nokg_proj");
    let mix_cache = dir.path().join("mixed_nokg_cache");
    write_files(
        &mix_proj,
        &[
            (
                "A.tz",
                "private def unused_a :: i64 -> i64 = \\x -> x + 1\ndef fa :: i64 -> i64 = \\n -> unused_a n\n",
            ),
            ("B.tz", "def fb :: i64 -> i64 = \\n -> n + 10\n"),
            (
                "Main.tz",
                "def main :: own unit -> i32 = \\() -> (A.fa 1 + B.fb 2) as i32\n",
            ),
        ],
    );
    assert_eq!(run_check(&mix_proj, Some(&mix_cache), &[], false).0, 0);
    // Edit A with `--no-kg`, also removing the sole call to `unused_a`.
    write_files(
        &mix_proj,
        &[(
            "A.tz",
            "private def unused_a :: i64 -> i64 = \\x -> x + 1\ndef fa :: i64 -> i64 = \\n -> n + 2\n",
        )],
    );
    let (c1, _, e1) = run_check(&mix_proj, Some(&mix_cache), &["--no-kg"], false);
    assert_eq!(c1, 0, "mixed nokg edit A failed: {e1}");
    assert!(e1.contains("unused_a"), "expected unused_a warning: {e1}");
    // Edit B with `--deny-warnings`: A's unused_a warning must still be reported, and KG must match cold.
    write_files(
        &mix_proj,
        &[("B.tz", "def fb :: i64 -> i64 = \\n -> n + 20\n")],
    );
    let (c2, _, e2) = run_check(&mix_proj, Some(&mix_cache), &["--deny-warnings"], false);
    assert_ne!(c2, 0, "expected --deny-warnings failure for A.unused_a");
    assert!(e2.contains("unused_a"), "expected unused_a in edit B: {e2}");
    let (c3, _, e3) = run_check(&mix_proj, Some(&mix_cache), &[], false);
    assert_eq!(c3, 0, "mixed kg edit B failed: {e3}");
    assert_kg_matches_cold(&mix_proj, &mix_cache, "mixed-nokg-then-kg");

    // 10. Body-only edit changing instantiated generic layout (`Boxed<i64>` -> `Boxed<i32>`)
    //     must rebuild KG layout files so `layout/*.jsonl` matches cold byte-for-byte.
    let lay_proj = dir.path().join("generic_layout_proj");
    let lay_cache = dir.path().join("generic_layout_cache");
    write_files(
        &lay_proj,
        &[
            ("Boxed.tz", "union Boxed<'a> = Box of 'a\n"),
            (
                "Main.tz",
                "def use_box :: i64 -> i64 = \\n ->\n    match Boxed.Box n with\n    | Boxed.Box v -> v\ndef main :: own unit -> i32 = \\() -> (use_box 7) as i32\n",
            ),
        ],
    );
    let (lc0, _, le0) = run_check(&lay_proj, Some(&lay_cache), &[], false);
    assert_eq!(lc0, 0, "cold generic layout check failed: {le0}");
    write_files(
        &lay_proj,
        &[(
            "Main.tz",
            "def use_box :: i64 -> i64 = \\n ->\n    match Boxed.Box (n as i32) with\n    | Boxed.Box v -> v as i64\ndef main :: own unit -> i32 = \\() -> (use_box 7) as i32\n",
        )],
    );
    let (lc, _, le) = run_check(&lay_proj, Some(&lay_cache), &[], false);
    assert_eq!(lc, 0, "generic layout edit failed: {le}");
    assert_kg_matches_cold(&lay_proj, &lay_cache, "generic-layout-changed");

    // 11. Unchanged partially elided module declaring private types used only by elided
    //     monomorphic functions alongside an un-elided generic function must not emit false
    //     W1002 warnings, while an unchanged 0-function module with an unused private record
    //     must still report W1002.
    let part_proj = dir.path().join("partial_elide_w1002_proj");
    let part_cache = dir.path().join("partial_elide_w1002_cache");
    let dep_src = concat!(
        "private record Pair { left: i64, right: i64 }\n",
        "private union Shape =\n",
        "    | Dot of i64\n",
        "    | Empty\n",
        "private def twice :: Add<'a> -> 'a = \\v -> v + v\n",
        "private def use_pair :: i64 -> i64 = \\x ->\n",
        "    let p = Pair { left: x, right: x + 1 }\n",
        "    p.left + p.right\n",
        "private def use_shape :: i64 -> i64 = \\x ->\n",
        "    let s = if x == 0 then Empty else Dot x\n",
        "    match s with\n",
        "    | Dot v -> v\n",
        "    | Empty -> 0\n",
        "def run :: i64 -> i64 = \\x -> twice (use_pair x + use_shape x)\n",
    );
    write_files(
        &part_proj,
        &[
            ("Dep.tz", dep_src),
            (
                "Main.tz",
                "def total :: i64 -> i64 = \\x -> Dep.run x + 1\ndef main :: own unit -> i32 = \\() -> (total 5) as i32\n",
            ),
        ],
    );
    let (pc0, _, pe0) = run_check(&part_proj, Some(&part_cache), &["--deny-warnings"], false);
    assert_eq!(pc0, 0, "partial-elide cold check failed: {pe0}");
    assert!(pe0.is_empty(), "expected clean cold stderr, got: {pe0}");
    write_files(
        &part_proj,
        &[(
            "Main.tz",
            "def total :: i64 -> i64 = \\x -> Dep.run x + 2\ndef main :: own unit -> i32 = \\() -> (total 5) as i32\n",
        )],
    );
    let (pc1, _, pe1) = run_check(&part_proj, Some(&part_cache), &["--deny-warnings"], true);
    assert_eq!(pc1, 0, "partial-elide incremental check failed: {pe1}");
    assert!(
        phase_names(&pe1)
            .iter()
            .any(|p| p == "disk-root-incremental"),
        "expected disk-root-incremental hit, got: {pe1}"
    );
    write_files(
        &part_proj,
        &[(
            "Main.tz",
            "def total :: i64 -> i64 = \\x -> Dep.run x + 3\ndef main :: own unit -> i32 = \\() -> (total 5) as i32\n",
        )],
    );
    let (pc2, _, pe2) = run_check(
        &part_proj,
        Some(&part_cache),
        &["--no-kg", "--deny-warnings"],
        true,
    );
    assert_eq!(pc2, 0, "partial-elide --no-kg check failed: {pe2}");
    assert!(
        phase_names(&pe2)
            .iter()
            .any(|p| p == "disk-root-incremental"),
        "expected disk-root-incremental hit on --no-kg, got: {pe2}"
    );
    assert!(
        !pe2.contains("W1002"),
        "unexpected W1002 in --no-kg stderr: {pe2}"
    );

    let zero_fn_proj = dir.path().join("zero_fn_w1002_proj");
    let zero_fn_cache = dir.path().join("zero_fn_w1002_cache");
    write_files(
        &zero_fn_proj,
        &[
            ("TypesOnly.tz", "private record Lonely { x: i64 }\n"),
            (
                "Main.tz",
                "def total :: i64 -> i64 = \\x -> x + 1\ndef main :: own unit -> i32 = \\() -> (total 5) as i32\n",
            ),
        ],
    );
    let (zc0, _, ze0) = run_check(&zero_fn_proj, Some(&zero_fn_cache), &[], false);
    assert_eq!(zc0, 0, "zero-fn cold check failed: {ze0}");
    assert!(
        ze0.contains("Lonely"),
        "expected cold W1002 for Lonely: {ze0}"
    );
    write_files(
        &zero_fn_proj,
        &[(
            "Main.tz",
            "def total :: i64 -> i64 = \\x -> x + 2\ndef main :: own unit -> i32 = \\() -> (total 5) as i32\n",
        )],
    );
    let (zc1, _, ze1) = run_check(
        &zero_fn_proj,
        Some(&zero_fn_cache),
        &["--deny-warnings"],
        true,
    );
    assert_ne!(zc1, 0, "expected --deny-warnings failure for Lonely");
    assert!(
        phase_names(&ze1)
            .iter()
            .any(|p| p == "disk-root-incremental"),
        "expected disk-root-incremental hit for zero-fn module, got: {ze1}"
    );
    assert!(
        ze1.contains("Lonely"),
        "expected incremental W1002 for Lonely: {ze1}"
    );
}
