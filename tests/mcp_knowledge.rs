//! G29 Phase 2 (D-60): the tools that read the compiler's references and the project's knowledge
//! graph. Each is compared with the command line that answers the same question; none writes.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::atomic::{AtomicUsize, Ordering};

use serde_json::{Value, json};
use tsuzuri::mcp::{Backend, Cancel, Options, ProjectBackend, ToolOutput, ToolRequest};

fn repository() -> &'static Path {
    Path::new(env!("CARGO_MANIFEST_DIR"))
}

/// A fresh root with the files of `fixture` (a directory of the repository) copied into it.
fn root_with(fixture: &str) -> PathBuf {
    static COUNTER: AtomicUsize = AtomicUsize::new(0);
    let root = std::env::temp_dir().join(format!(
        "tsuzuri-mcp-kg-{}-{}",
        std::process::id(),
        COUNTER.fetch_add(1, Ordering::Relaxed)
    ));
    let _ = std::fs::remove_dir_all(&root);
    // Named after the fixture, so that a project without a manifest keeps its namespace.
    let root = root.join(Path::new(fixture).file_name().unwrap());
    std::fs::create_dir_all(&root).unwrap();
    copy(&repository().join(fixture), &root);
    // The form that `tsuzuri mcp` gives the backend (not `\\?\` on Windows).
    tsuzuri::mcp::project_root(&root).unwrap()
}

/// Writes the project's graph to `target/tz/kg` with this process's compiler (the stamp that the
/// backend in this process expects).
fn build_in_process(root: &Path) {
    let project = tsuzuri::driver::Project::load_for_tests(root).unwrap();
    let dir = root.join("target/tz/kg");
    tsuzuri::kg::open::open_project(
        &project,
        &dir,
        tsuzuri::kg::open::Refresh::Auto,
        &mut |_, _| {},
    )
    .unwrap();
}

/// Copies the sources under `from`, not a `target/` that a command run there left behind.
fn copy(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for entry in std::fs::read_dir(from).unwrap() {
        let path = entry.unwrap().path();
        let target = to.join(path.file_name().unwrap());
        if path.file_name().is_some_and(|name| name == "target") {
            continue;
        }
        if path.is_dir() {
            copy(&path, &target);
        } else {
            std::fs::copy(&path, &target).unwrap();
        }
    }
}

fn backend(root: &Path) -> ProjectBackend {
    ProjectBackend::new(&Options {
        root: root.to_path_buf(),
        kg_dir: None,
    })
}

fn call(backend: &ProjectBackend, name: &str, arguments: Value) -> Result<ToolOutput, String> {
    let cancel = Cancel::new();
    backend
        .call(&ToolRequest {
            name,
            arguments: &arguments,
            cancel: &cancel,
        })
        .map_err(|error| error.0)
}

fn tsuzuri(cwd: &Path, arguments: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_tsuzuri"))
        .current_dir(cwd)
        .args(arguments)
        .env("TSUZURI_CACHE_DIR", cwd.join("cache"))
        .env_remove("TSUZURI_KG")
        .env_remove("TSUZURI_KG_DIR")
        .output()
        .unwrap()
}

fn stdout(output: &Output) -> String {
    String::from_utf8_lossy(&output.stdout).into_owned()
}

fn json_rows(output: &Output) -> Vec<Value> {
    stdout(output)
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect()
}

/// Every file under `root` with its size and modification time.
fn snapshot(root: &Path) -> BTreeMap<PathBuf, (u64, std::time::SystemTime)> {
    let mut files = BTreeMap::new();
    let mut pending = vec![root.to_path_buf()];
    while let Some(directory) = pending.pop() {
        for entry in std::fs::read_dir(&directory).unwrap() {
            let path = entry.unwrap().path();
            let metadata = std::fs::symlink_metadata(&path).unwrap();
            if metadata.is_dir() {
                pending.push(path.clone());
            }
            files.insert(path, (metadata.len(), metadata.modified().unwrap()));
        }
    }
    files
}

#[test]
fn tz_guide_returns_the_card_and_lists_topics() {
    let root = root_with("tests/fixtures/kg_shop");
    let backend = backend(&root);
    // As `tsuzuri guide` answers in the project (an edition-2026 one).
    let card = call(&backend, "tz_guide", json!({})).unwrap();
    assert_eq!(card.text, stdout(&tsuzuri(&root, &["guide"])));
    assert_eq!(card.structured["topic"], "card");
    let list = call(&backend, "tz_guide", json!({"topic": "list"})).unwrap();
    assert_eq!(list.text, stdout(&tsuzuri(&root, &["guide", "--list"])));
    assert_eq!(list.structured["topic"], "list");
    let error = call(&backend, "tz_guide", json!({"topic": "nothing"})).unwrap_err();
    assert_eq!(
        error,
        "unknown guide topic 'nothing'; call tz_guide with topic \"list\" to see the topics"
    );
}

#[test]
fn tz_explain_returns_a_page_and_rejects_unknown_queries() {
    let root = root_with("tests/fixtures/kg_shop");
    let backend = backend(&root);
    let cwd = std::env::temp_dir();
    for query in ["E1012", "use_after_move"] {
        let output = call(&backend, "tz_explain", json!({"query": query})).unwrap();
        assert_eq!(output.text, stdout(&tsuzuri(&cwd, &["explain", query])));
        let row: Value =
            serde_json::from_str(stdout(&tsuzuri(&cwd, &["explain", query, "--json"])).trim())
                .unwrap();
        assert_eq!(output.structured["code"], row["code"], "{query}");
        assert_eq!(output.structured["title"], row["title"], "{query}");
        if query == "use_after_move" {
            assert_eq!(output.structured["kind"], "use_after_move");
        } else {
            assert!(output.structured.get("kind").is_none());
        }
    }
    let error = call(&backend, "tz_explain", json!({"query": "E9999"})).unwrap_err();
    assert!(
        error.starts_with(
            "unknown diagnostic 'E9999'; use a code such as E1012 or a kind such as use_after_move"
        ),
        "{error}"
    );
}

#[test]
fn kg_acquisition_reads_a_fresh_disk_kg_and_rebuilds_in_memory_when_stale() {
    let root = root_with("tests/fixtures/kg_shop");
    build_in_process(&root);
    let backend = backend(&root);
    call(&backend, "tz_symbol", json!({"id": "total"})).unwrap();
    // A fresh graph on disk is read, not built.
    assert_eq!(backend.analysis_count(), 0);
    let kg = snapshot(&root.join("target/tz/kg"));
    let cart = root.join("Cart.tz");
    let text = std::fs::read_to_string(&cart).unwrap();
    std::fs::write(&cart, format!("{text}\n// edited\n")).unwrap();
    call(&backend, "tz_symbol", json!({"id": "total"})).unwrap();
    assert_eq!(backend.analysis_count(), 1);
    // The stale graph on disk is left as it was.
    assert_eq!(snapshot(&root.join("target/tz/kg")), kg);
}

#[test]
fn kg_acquisition_writes_nothing() {
    let root = root_with("tests/fixtures/kg_shop");
    // `old` of `tz_impact`: a graph directory, which the project's sources leave out.
    build_in_process(&root);
    let before = snapshot(&root);
    let backend = backend(&root);
    for (name, arguments) in [
        ("tz_check", json!({})),
        ("tz_symbol", json!({"id": "total"})),
        ("tz_brief", json!({})),
        ("tz_search", json!({"query": "total"})),
        ("tz_callers", json!({"id": "line_total"})),
        ("tz_path", json!({"from": "main", "to": "line_total"})),
        ("tz_find", json!({"query": "ref [Line] -> i64"})),
        ("tz_impact", json!({"old": "target/tz/kg"})),
        ("tz_fix_plan", json!({})),
        ("tz_diagram", json!({"kind": "module"})),
    ] {
        call(&backend, name, arguments).unwrap_or_else(|error| panic!("{name}: {error}"));
    }
    assert_eq!(snapshot(&root), before);
}

#[test]
fn kg_tools_report_an_incomplete_kg_for_a_failing_project() {
    let root = root_with("tests/fixtures/kg_shop");
    std::fs::write(root.join("Bad.tz"), "def bad :: i64 = \"text\"\n").unwrap();
    let backend = backend(&root);
    for (name, arguments) in [
        ("tz_symbol", json!({"id": "total"})),
        ("tz_brief", json!({})),
        ("tz_search", json!({"query": "x"})),
        ("tz_callers", json!({"id": "total"})),
        ("tz_diagram", json!({"kind": "module"})),
    ] {
        assert_eq!(
            call(&backend, name, arguments).unwrap_err(),
            "the project does not type-check, so there are no facts yet; call tz_check and fix the errors first",
            "{name}"
        );
    }
    assert_eq!(
        call(&backend, "tz_find", json!({"query": "i64"})).unwrap_err(),
        "the project does not type-check; call tz_check first"
    );
}

#[test]
fn tz_symbol_matches_the_kg_row() {
    let root = root_with("examples/point");
    assert!(tsuzuri(&root, &["kg", "build"]).status.success());
    let row = std::fs::read_to_string(root.join("target/tz/kg/nodes.jsonl"))
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str::<Value>(line).unwrap())
        .find(|row| row["id"] == "Point::Point.hypotenuse")
        .unwrap();
    let output = call(
        &backend(&root),
        "tz_symbol",
        json!({"id": "Point.hypotenuse"}),
    )
    .unwrap();
    assert_eq!(output.structured["symbol"], row);
    assert_eq!(
        output.structured["callees"],
        json!(["Point::Point.distance"])
    );
    let cli = tsuzuri(&root, &["kg", "show", "Point.hypotenuse"]);
    assert_eq!(output.text, stdout(&cli));
}

#[test]
fn kg_tools_agree_with_the_cli() {
    let root = root_with("tests/fixtures/kg_shop");
    let backend = backend(&root);
    let brief = call(&backend, "tz_brief", json!({})).unwrap();
    assert_eq!(brief.text, stdout(&tsuzuri(&root, &["kg", "brief"])));
    assert_eq!(brief.structured["level"], "L0");
    let card = call(&backend, "tz_brief", json!({"id": "total", "budget": 300})).unwrap();
    assert_eq!(
        card.text,
        stdout(&tsuzuri(
            &root,
            &["kg", "brief", "total", "--budget", "300"]
        ))
    );
    let search = call(&backend, "tz_search", json!({"query": "total"})).unwrap();
    assert_eq!(
        search.text,
        stdout(&tsuzuri(&root, &["kg", "search", "total"]))
    );
    let rows = json_rows(&tsuzuri(&root, &["kg", "search", "total", "--json"]));
    let expected: Vec<Value> = rows
        .iter()
        .filter(|row| row["type"] == "match")
        .map(|row| json!({"id": row["id"], "kind": row["kind"], "signature": row["signature"]}))
        .collect();
    assert_eq!(search.structured["matches"], Value::Array(expected));
    let defs = call(
        &backend,
        "tz_search",
        json!({"query": "total", "kind": "test"}),
    )
    .unwrap();
    assert_eq!(defs.structured["matches"].as_array().unwrap().len(), 1);
    let callers = call(
        &backend,
        "tz_callers",
        json!({"id": "line_total", "depth": 2}),
    )
    .unwrap();
    assert_eq!(
        callers.text,
        stdout(&tsuzuri(
            &root,
            &["kg", "callers", "line_total", "--depth", "2"]
        ))
    );
    let rows = json_rows(&tsuzuri(
        &root,
        &["kg", "callers", "line_total", "--depth", "2", "--json"],
    ));
    let edges: Vec<&Value> = rows.iter().filter(|row| row["type"] == "edge").collect();
    let callers_rows = callers.structured["callers"].as_array().unwrap();
    assert_eq!(callers_rows.len(), edges.len());
    for (row, edge) in callers_rows.iter().zip(&edges) {
        assert_eq!(row["from"], edge["id"]);
        assert_eq!(row["depth"], edge["depth"]);
        assert_eq!(row["span"], edge["span"]);
    }
    let path = call(
        &backend,
        "tz_path",
        json!({"from": "main", "to": "line_total"}),
    )
    .unwrap();
    assert_eq!(
        path.text,
        stdout(&tsuzuri(&root, &["kg", "path", "main", "line_total"]))
    );
    assert_eq!(path.structured["found"], true);
    assert_eq!(path.structured["steps"].as_array().unwrap().len(), 3);
    let uses = call(
        &backend,
        "tz_callers",
        json!({"id": "Line", "relation": "uses_type"}),
    )
    .unwrap();
    assert_eq!(uses.text, stdout(&tsuzuri(&root, &["kg", "uses", "Line"])));
    let diagram = call(
        &backend,
        "tz_diagram",
        json!({"kind": "types", "format": "dot"}),
    )
    .unwrap();
    assert_eq!(
        diagram.text,
        stdout(&tsuzuri(
            &root,
            &["kg", "diagram", "types", "--format", "dot"]
        ))
    );
    assert_eq!(diagram.structured["format"], "dot");
}

#[test]
fn tz_callers_follows_depth_and_stops_on_cycles() {
    let root = root_with("tests/fixtures/kg_shop");
    std::fs::write(
        root.join("Loop.tz"),
        "def rec count :: i64 -> i64 = \\n -> if n > 0 then 1 + count (n - 1) else 0\n\ndef twice :: i64 -> i64 = \\n -> count n + count n\n",
    )
    .unwrap();
    let backend = backend(&root);
    let output = call(&backend, "tz_callers", json!({"id": "count", "depth": 8})).unwrap();
    let rows = output.structured["callers"].as_array().unwrap();
    let froms: Vec<&str> = rows
        .iter()
        .map(|row| row["from"].as_str().unwrap())
        .collect();
    // `count` calls itself, a cycle back to the start, which `kg callers` does not list again;
    // `twice` calls it twice and is listed once.
    assert_eq!(froms, ["Acme::Shop::Loop.twice"]);
    assert_eq!(
        output.text,
        stdout(&tsuzuri(&root, &["kg", "callers", "count", "--depth", "8"]))
    );
    let limited = call(
        &backend,
        "tz_callers",
        json!({"id": "line_total", "depth": 2, "limit": 1}),
    )
    .unwrap();
    assert_eq!(limited.structured["callers"].as_array().unwrap().len(), 1);
    assert_eq!(limited.structured["truncated"], true);
    // The text is the same one caller, with the count of the rest.
    let first = &limited.structured["callers"][0];
    let lines: Vec<&str> = limited.text.lines().collect();
    assert_eq!(lines.len(), 4, "{}", limited.text);
    assert!(lines[0].starts_with("callers of Acme::Shop::Cart.line_total"));
    assert!(lines[1].starts_with(&format!("1 {}  ", first["from"].as_str().unwrap())));
    assert_eq!(lines[2], "\u{2026}4 more; raise limit");
    assert_eq!(lines[3], "summary: 5 callers, depth 2");
}

#[test]
fn kg_tools_reject_unknown_and_ambiguous_ids() {
    let root = root_with("tests/fixtures/kg_shop");
    let backend = backend(&root);
    assert_eq!(
        call(&backend, "tz_symbol", json!({"id": "totl"})).unwrap_err(),
        "unknown id 'totl'; use tz_search to find ids; did you mean: Acme::Shop::Cart.total"
    );
    assert_eq!(
        call(&backend, "tz_symbol", json!({"id": "zzz"})).unwrap_err(),
        "unknown id 'zzz'; use tz_search to find ids"
    );
    let error = call(&backend, "tz_callers", json!({"id": "t"})).unwrap_err();
    assert!(
        error.starts_with("ambiguous id 't'; candidates: "),
        "{error}"
    );
}

#[test]
fn tz_find_matches_the_cli() {
    let root = root_with("tests/fixtures/kg_shop");
    let output = call(
        &backend(&root),
        "tz_find",
        json!({"query": "ref [Line] -> i64", "limit": 3}),
    )
    .unwrap();
    let cli = stdout(&tsuzuri(
        &root,
        &["kg", "find", "ref [Line] -> i64", "--limit", "3"],
    ));
    assert_eq!(
        output.text,
        cli.replace("raise --limit (at most 100)", "raise limit (at most 10)")
    );
    let candidates = output.structured["candidates"].as_array().unwrap();
    assert_eq!(candidates.len(), 3);
    assert_eq!(
        candidates[0],
        json!({"name": "Acme::Shop::Cart.total", "signature": "Acme::Shop::Cart.total :: ref [Line] -> i64", "how": "call"})
    );
    assert_eq!(output.structured["truncated"], true);
    let error = call(&backend(&root), "tz_find", json!({"query": "ref [Line"})).unwrap_err();
    assert_eq!(
        error,
        "cannot parse the type query: cannot parse the type 'ref [Line'"
    );
}

#[test]
fn tz_impact_reports_a_signature_change() {
    let root = root_with("tests/fixtures/kg_shop");
    copy(
        &repository().join("tests/fixtures/kg_shop"),
        &root.join("base"),
    );
    copy(
        &repository().join("tests/fixtures/kg_shop_head"),
        &root.join("head"),
    );
    let output = call(
        &backend(&root),
        "tz_impact",
        json!({"old": "base", "new": "head"}),
    )
    .unwrap();
    let cli = tsuzuri(&root, &["kg", "impact", "--from", "base", "--to", "head"]);
    assert_eq!(output.text, stdout(&cli));
    let rows = json_rows(&tsuzuri(
        &root,
        &["kg", "impact", "--from", "base", "--to", "head", "--json"],
    ));
    assert_eq!(output.structured["records"], Value::Array(rows));
    assert!(
        output
            .text
            .contains("breaking: changed def Acme::Shop::Report.print_total")
    );
}

/// A graph on disk whose manifest lists a path out of its directory, or whose files do not match
/// it, is not read: the project's graph is built in memory, and an imported graph is refused.
#[test]
fn unsafe_or_changed_graphs_on_disk_are_not_read() {
    let root = root_with("tests/fixtures/kg_shop");
    build_in_process(&root);
    let kg = root.join("target/tz/kg");
    let manifest_path = kg.join("manifest.json");
    let manifest = std::fs::read_to_string(&manifest_path).unwrap();
    std::fs::write(
        root.join("secret.jsonl"),
        "{\"id\":\"Acme::Shop::Cart.total\",\"effects\":[\"leaked\"]}\n",
    )
    .unwrap();
    let facts = manifest
        .lines()
        .find(|line| line.contains("\"facts/Cart.jsonl\""))
        .unwrap()
        .to_owned();
    let secret = tsuzuri::kg::input::digest(&std::fs::read(root.join("secret.jsonl")).unwrap());
    let crafted = manifest.replace(
        &facts,
        &format!("    \"facts/../../../secret.jsonl\": \"{secret}\","),
    );
    std::fs::write(&manifest_path, &crafted).unwrap();
    let backend = backend(&root);
    let symbol = call(&backend, "tz_symbol", json!({"id": "total"})).unwrap();
    assert!(!symbol.text.contains("leaked"), "{}", symbol.text);
    assert_eq!(backend.analysis_count(), 1);
    assert!(
        call(&backend, "tz_impact", json!({"old": "target/tz/kg"}))
            .unwrap_err()
            .contains("is broken"),
    );
    // A changed file of a listed path is refused too.
    std::fs::write(&manifest_path, &manifest).unwrap();
    std::fs::write(kg.join("facts/Cart.jsonl"), "{}\n").unwrap();
    let backend = self::backend(&root);
    call(&backend, "tz_symbol", json!({"id": "total"})).unwrap();
    assert_eq!(backend.analysis_count(), 1);
    let error = call(&backend, "tz_impact", json!({"old": "target/tz/kg"})).unwrap_err();
    assert!(
        error.contains("facts/Cart.jsonl does not match manifest.json"),
        "{error}"
    );
}

/// `tz_diagram transitions` reads only the sources that the project loaded: a graph on disk whose
/// module names a path through a link out of the root does not make the server read there.
#[cfg(unix)]
#[test]
fn transitions_read_only_the_loaded_sources() {
    let root = root_with("tests/fixtures/diagram/src/light");
    build_in_process(&root);
    let transitions = json!({"kind": "transitions", "id": "Light.Light"});
    let drawn = call(&backend(&root), "tz_diagram", transitions.clone()).unwrap();
    assert!(drawn.text.contains("next"), "{}", drawn.text);
    // The same text outside the root, behind a link, named by the module of the graph.
    let outside = root.parent().unwrap().join("outside");
    std::fs::create_dir_all(&outside).unwrap();
    std::fs::copy(root.join("Light.tz"), outside.join("Light.tz")).unwrap();
    std::os::unix::fs::symlink(&outside, root.join(".links")).unwrap();
    let manifest_path = root.join("target/tz/kg/manifest.json");
    let manifest = std::fs::read_to_string(&manifest_path).unwrap();
    let crafted = manifest.replace("\"path\":\"Light.tz\"", "\"path\":\".links/Light.tz\"");
    assert_ne!(crafted, manifest);
    std::fs::write(&manifest_path, &crafted).unwrap();
    let backend = backend(&root);
    let error = call(&backend, "tz_diagram", transitions).unwrap_err();
    assert!(
        error.contains("cannot read source '.links/Light.tz'"),
        "{error}"
    );
    // The crafted graph was taken as fresh: the refusal is the source's, not the graph's.
    assert_eq!(backend.analysis_count(), 0);
}

#[test]
fn tz_impact_rejects_paths_outside_the_root() {
    let root = root_with("tests/fixtures/kg_shop");
    let backend = backend(&root);
    assert_eq!(
        call(&backend, "tz_impact", json!({"old": "../x"})).unwrap_err(),
        "path must not contain '..': '../x'"
    );
    assert_eq!(
        call(&backend, "tz_impact", json!({"old": "/tmp"})).unwrap_err(),
        "path must be relative to the project root: '/tmp'"
    );
    std::fs::create_dir_all(root.join("empty")).unwrap();
    assert_eq!(
        call(&backend, "tz_impact", json!({"old": "empty"})).unwrap_err(),
        "'empty' is neither a knowledge graph nor a project directory"
    );
}

#[test]
fn tz_fix_plan_matches_fix_dry_run_and_changes_no_file() {
    let root = root_with("tests/fixtures/kg_shop");
    let before = snapshot(&root);
    let output = call(&backend(&root), "tz_fix_plan", json!({})).unwrap();
    assert_eq!(
        output.text,
        stdout(&tsuzuri(&root, &["fix", "--dry-run", "."]))
    );
    assert_eq!(snapshot(&root), before);
    let fixes = output.structured["fixes"].as_array().unwrap();
    assert_eq!(fixes.len(), 1);
    assert_eq!(fixes[0]["code"], "W1001");
    assert!(
        output.structured["diff"]
            .as_str()
            .unwrap()
            .contains("+++ b/Cart.tz")
    );
    assert_eq!(output.structured["remaining_warnings"], 0);
}

/// The plan of a project below the root names its files from the root, as `tz_check` does.
#[test]
fn tz_fix_plan_paths_are_relative_to_the_root() {
    let root = root_with("tests/fixtures/kg_shop");
    std::fs::create_dir_all(root.join("sub")).unwrap();
    std::fs::write(
        root.join("sub/Main.tz"),
        "def main :: unit -> i32 = \\() ->\n    let unused = 1\n    0\n",
    )
    .unwrap();
    let output = call(
        &backend(&root),
        "tz_fix_plan",
        json!({"path": "sub/Main.tz"}),
    )
    .unwrap();
    let fixes = output.structured["fixes"].as_array().unwrap();
    assert_eq!(fixes.len(), 1, "{}", output.text);
    assert_eq!(fixes[0]["edits"][0]["path"], "sub/Main.tz");
    let diff = output.structured["diff"].as_str().unwrap();
    assert!(
        diff.starts_with("--- a/sub/Main.tz\n+++ b/sub/Main.tz\n"),
        "{diff}"
    );
    assert!(
        output.text.starts_with("--- a/sub/Main.tz\n"),
        "{}",
        output.text
    );
}

#[test]
fn tz_guide_std_module_matches_cli_guide_std() {
    let root = root_with("tests/fixtures/kg_shop");
    let backend = backend(&root);
    let page = serde_json::json!({"topic": "std", "module": "Vec"});
    let output = call(&backend, "tz_guide", page).unwrap();
    assert_eq!(
        output.text,
        stdout(&tsuzuri(&root, &["guide", "std", "Vec"]))
    );
    assert!(
        output
            .text
            .contains("Vec.push :: 'a -> ref mut Vec<'a> -> unit\n"),
        "{}",
        output.text
    );
}

/// The uses of a class are its implementations and instances as well, in the text and in the rows,
/// and `limit` cuts both.
#[test]
fn tz_callers_uses_of_a_class_include_its_instances() {
    let root = root_with("tests/fixtures/diagram/src/shapes");
    let backend = backend(&root);
    let uses = call(
        &backend,
        "tz_callers",
        json!({"id": "Sized", "relation": "uses_type"}),
    )
    .unwrap();
    assert_eq!(uses.text, stdout(&tsuzuri(&root, &["kg", "uses", "Sized"])));
    let rels: Vec<&str> = uses.structured["callers"]
        .as_array()
        .unwrap()
        .iter()
        .map(|row| row["rel"].as_str().unwrap())
        .collect();
    assert_eq!(rels, ["implements", "instance_of"], "{}", uses.structured);
    assert_eq!(uses.structured["truncated"], false);
    let limited = call(
        &backend,
        "tz_callers",
        json!({"id": "Sized", "relation": "uses_type", "limit": 1}),
    )
    .unwrap();
    assert_eq!(limited.structured["callers"].as_array().unwrap().len(), 1);
    assert_eq!(limited.structured["truncated"], true);
    assert!(
        limited.text.contains("\u{2026}1 more; raise limit"),
        "{}",
        limited.text
    );
}

/// A source line that holds the root's path stays as it is in the plan's diff and text, so that
/// the patch applies to the file.
#[test]
fn tz_fix_plan_keeps_source_lines_that_name_the_root() {
    let root = root_with("tests/fixtures/kg_shop");
    std::fs::create_dir_all(root.join("sub")).unwrap();
    let literal = root.to_string_lossy().replace('\\', "\\\\");
    let line = format!("    let unused = \"{literal}/data\"");
    std::fs::write(
        root.join("sub/Main.tz"),
        format!("def main :: unit -> i32 = \\() ->\n{line}\n    0\n"),
    )
    .unwrap();
    let output = call(
        &backend(&root),
        "tz_fix_plan",
        json!({"path": "sub/Main.tz"}),
    )
    .unwrap();
    let fixed = format!("+    let _unused = \"{literal}/data\"\n");
    let diff = output.structured["diff"].as_str().unwrap();
    assert!(
        diff.contains(&format!("-{line}\n")) && diff.contains(&fixed),
        "{diff}"
    );
    assert!(output.text.contains(&fixed), "{}", output.text);
    let fixes = output.structured["fixes"].as_array().unwrap();
    assert_eq!(fixes[0]["edits"][0]["path"], "sub/Main.tz");
}

#[test]
fn ge07_tz_fix_plan_drops_ineffective_nested_match_fix() {
    let root = root_with("tests/fixtures/kg_shop");
    std::fs::create_dir_all(root.join("nested")).unwrap();
    std::fs::write(
        root.join("nested/Main.tz"),
        "\
union Color = Red | Green | Blue

def pick :: Color -> Color -> i64 = \\x y ->
    match x with
    | Red -> 10
    | Green ->
        match y with
        | Red -> 20
        | Green -> 30
        | Blue -> 40

Debug.print (pick Red Green)
",
    )
    .unwrap();
    let output = call(
        &backend(&root),
        "tz_fix_plan",
        json!({"path": "nested", "applicability": "maybe"}),
    )
    .unwrap();
    assert!(
        output.structured["fixes"].as_array().unwrap().is_empty(),
        "{}",
        output.structured
    );
    assert_eq!(output.structured["rounds"], 0, "{}", output.structured);
    let dropped = output.structured["dropped"].as_array().unwrap();
    assert_eq!(dropped.len(), 1, "{}", output.structured);
    assert_eq!(dropped[0]["reason"], "no_effect", "{}", output.structured);
    assert!(
        !output.text.contains("run tsuzuri fix again"),
        "{}",
        output.text
    );
}

/// `tz_check` of a project below the root is cached by that project's inputs.
#[test]
fn result_cache_follows_the_project_at_path() {
    let root = root_with("tests/fixtures/kg_shop");
    std::fs::create_dir_all(root.join("sub")).unwrap();
    std::fs::write(
        root.join("sub/Tsuzuri.toml"),
        "[package]\nname = \"sub\"\nversion = \"0.1.0\"\n",
    )
    .unwrap();
    std::fs::write(
        root.join("sub/Main.tz"),
        "def main :: unit -> i32 = \\() -> 0\n",
    )
    .unwrap();
    let backend = backend(&root);
    let first = call(&backend, "tz_check", json!({"path": "sub"})).unwrap();
    assert_eq!(first.structured["ok"], true, "{}", first.text);
    std::fs::write(root.join("sub/Tsuzuri.toml"), "[package]\nname = 1\n").unwrap();
    let second = call(&backend, "tz_check", json!({"path": "sub"})).unwrap();
    assert_eq!(second.structured["ok"], false, "{}", second.text);
}

#[test]
fn tz_diagram_matches_kg_diagram() {
    let root = root_with("tests/fixtures/kg_shop");
    let backend = backend(&root);
    for arguments in [
        json!({"kind": "module"}),
        json!({"kind": "calls", "id": "main", "depth": 3}),
        json!({"kind": "ownership", "id": "total"}),
        json!({"kind": "layout", "id": "Line"}),
    ] {
        let output = call(&backend, "tz_diagram", arguments.clone()).unwrap();
        let mut cli = vec!["kg", "diagram", arguments["kind"].as_str().unwrap()];
        if let Some(id) = arguments["id"].as_str() {
            cli.push(id);
        }
        let depth = arguments["depth"].to_string();
        if arguments.get("depth").is_some() {
            cli.extend_from_slice(&["--depth", &depth]);
        }
        assert_eq!(output.text, stdout(&tsuzuri(&root, &cli)), "{arguments}");
    }
    assert_eq!(
        call(&backend, "tz_diagram", json!({"kind": "calls"})).unwrap_err(),
        "diagram kind 'calls' needs an id"
    );
    assert_eq!(
        call(
            &backend,
            "tz_diagram",
            json!({"kind": "layout", "id": "x", "format": "dot"})
        )
        .unwrap_err(),
        "format 'dot' is not available for kind 'layout'"
    );
}

#[test]
fn result_cache_returns_identical_bytes_and_skips_the_analysis() {
    let root = root_with("tests/fixtures/kg_shop");
    let backend = backend(&root);
    let first = call(&backend, "tz_check", json!({})).unwrap();
    assert_eq!(backend.analysis_count(), 1);
    let second = call(&backend, "tz_check", json!({})).unwrap();
    assert_eq!(first, second);
    assert_eq!(backend.analysis_count(), 1);
}

#[test]
fn result_cache_invalidates_when_a_source_changes() {
    let root = root_with("tests/fixtures/kg_shop");
    let backend = backend(&root);
    call(&backend, "tz_check", json!({})).unwrap();
    let main = root.join("Main.tz");
    let text = std::fs::read_to_string(&main).unwrap();
    std::fs::write(&main, format!("{text}\n// edited\n")).unwrap();
    call(&backend, "tz_check", json!({})).unwrap();
    assert_eq!(backend.analysis_count(), 2);
}

#[test]
fn result_cache_keeps_eight_entries() {
    let root = root_with("tests/fixtures/kg_shop");
    let backend = backend(&root);
    // Nine calls that differ in their arguments only.
    let path = |index: usize| json!({"path": "./".repeat(index) + "Main.tz"});
    for index in 0..9 {
        call(&backend, "tz_check", path(index)).unwrap();
    }
    assert_eq!(backend.analysis_count(), 9);
    // The last eight are kept; the first is gone.
    call(&backend, "tz_check", path(8)).unwrap();
    call(&backend, "tz_check", path(1)).unwrap();
    assert_eq!(backend.analysis_count(), 9);
    call(&backend, "tz_check", path(0)).unwrap();
    assert_eq!(backend.analysis_count(), 10);
}

#[test]
fn gc52_mcp_does_not_extract_tzlib_to_package_store() {
    use std::io::Write;
    use std::process::Stdio;

    let base = std::env::temp_dir().join(format!(
        "tsuzuri-gc52-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let _ = std::fs::remove_dir_all(&base);
    let lib = base.join("lib");
    let app = base.join("app");
    let store = base.join("store");
    std::fs::create_dir_all(&lib).unwrap();
    std::fs::create_dir_all(&app).unwrap();
    std::fs::create_dir_all(&store).unwrap();

    std::fs::write(
        lib.join("Tsuzuri.toml"),
        "[package]\nname = \"geometry\"\nversion = \"1.0.0\"\n",
    )
    .unwrap();
    std::fs::write(
        lib.join("Shapes.tz"),
        "def area :: i64 -> i64 -> i64 = \\w h -> w * h\n",
    )
    .unwrap();
    std::fs::write(
        app.join("Tsuzuri.toml"),
        "[package]\nname = \"app\"\nversion = \"0.1.0\"\n\n[dependencies]\ngeometry = { path = \"geometry.tzlib\" }\n",
    )
    .unwrap();
    let ok_main =
        "def main :: unit -> i32 = \\() ->\n    IO.puts (Geometry::Shapes.area 2 3)\n    0\n";
    std::fs::write(app.join("Main.tz"), ok_main).unwrap();

    let build_out = Command::new(env!("CARGO_BIN_EXE_tsuzuri"))
        .current_dir(&base)
        .args([
            "build",
            "--emit",
            "tzlib",
            "lib",
            "-o",
            "app/geometry.tzlib",
        ])
        .env("TSUZURI_CACHE_DIR", base.join("build-cache"))
        .output()
        .unwrap();
    assert!(
        build_out.status.success(),
        "{}",
        String::from_utf8_lossy(&build_out.stderr)
    );

    let run_mcp = |requests: &[Value]| -> Vec<Value> {
        let mut child = Command::new(env!("CARGO_BIN_EXE_tsuzuri"))
            .args(["mcp", "--root"])
            .arg(&app)
            .env("TSUZURI_CACHE_DIR", &store)
            .env_remove("TSUZURI_KG")
            .env_remove("TSUZURI_KG_DIR")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        {
            let mut stdin = child.stdin.take().unwrap();
            for req in requests {
                writeln!(stdin, "{req}").unwrap();
            }
        }
        let output = child.wait_with_output().unwrap();
        assert!(
            output.status.success(),
            "mcp stderr: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8(output.stdout)
            .unwrap()
            .lines()
            .map(|line| serde_json::from_str::<Value>(line).unwrap())
            .collect()
    };

    let init = json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "initialize",
        "params": { "protocolVersion": "2025-06-18" }
    });
    let responses = run_mcp(&[
        init.clone(),
        json!({"jsonrpc": "2.0", "id": 2, "method": "tools/call", "params": {"name": "tz_check", "arguments": {}}}),
        json!({"jsonrpc": "2.0", "id": 3, "method": "tools/call", "params": {"name": "tz_symbol", "arguments": {"id": "area"}}}),
        json!({"jsonrpc": "2.0", "id": 4, "method": "tools/call", "params": {"name": "tz_fix_plan", "arguments": {}}}),
        json!({"jsonrpc": "2.0", "id": 5, "method": "tools/call", "params": {"name": "tz_impact", "arguments": {"old": "."}}}),
        json!({"jsonrpc": "2.0", "id": 6, "method": "tools/call", "params": {"name": "tz_diagram", "arguments": {"kind": "module"}}}),
        json!({"jsonrpc": "2.0", "id": 7, "method": "resources/read", "params": {"uri": "tz://kg/brief/L0"}}),
    ]);
    assert_eq!(responses.len(), 7, "{responses:?}");
    for resp in &responses[1..] {
        assert!(resp.get("error").is_none(), "{resp}");
        assert_ne!(resp["result"]["isError"], json!(true), "{resp}");
    }
    let check_text = responses[1]["result"]["content"][0]["text"]
        .as_str()
        .unwrap();
    assert_eq!(check_text, "OK: 0 errors, 0 warnings in 2 files");
    assert!(
        std::fs::read_dir(&store).unwrap().next().is_none(),
        "MCP wrote to package store: {:?}",
        std::fs::read_dir(&store)
            .unwrap()
            .map(|e| e.unwrap().path())
            .collect::<Vec<_>>()
    );

    // Changing `3` to `"x"` produces E1003 at Main.tz:2:42 with related path `geometry.tzlib/Shapes.tz` and still writes nothing.
    std::fs::write(
        app.join("Main.tz"),
        "def main :: unit -> i32 = \\() ->\n    IO.puts (Geometry::Shapes.area 2 \"x\")\n    0\n",
    )
    .unwrap();
    let err_responses = run_mcp(&[
        init,
        json!({"jsonrpc": "2.0", "id": 2, "method": "tools/call", "params": {"name": "tz_check", "arguments": {}}}),
    ]);
    let structured = &err_responses[1]["result"]["structuredContent"];
    assert_eq!(structured["ok"], false, "{structured}");
    let diag = &structured["diagnostics"][0];
    assert_eq!(diag["code"], "E1003", "{diag}");
    assert_eq!(diag["path"], "Main.tz", "{diag}");
    assert_eq!(diag["span"]["line"], 2, "{diag}");
    assert_eq!(diag["span"]["column"], 38, "{diag}");
    assert_eq!(
        diag["related"][0]["path"], "geometry.tzlib/Shapes.tz",
        "{diag}"
    );
    assert!(std::fs::read_dir(&store).unwrap().next().is_none());

    // Normal `tsuzuri check app` still extracts `.tzlib` into the store as before.
    std::fs::write(app.join("Main.tz"), ok_main).unwrap();
    let check_out = Command::new(env!("CARGO_BIN_EXE_tsuzuri"))
        .current_dir(&base)
        .args(["check", "app"])
        .env("TSUZURI_CACHE_DIR", &store)
        .output()
        .unwrap();
    assert!(
        check_out.status.success(),
        "{}",
        String::from_utf8_lossy(&check_out.stderr)
    );
    assert!(
        store.join("packages/tzlib").is_dir(),
        "normal check should extract .tzlib into store"
    );

    let _ = std::fs::remove_dir_all(&base);
}

#[test]
fn gc53_mcp_text_follows_declared_limits_and_reports_truncation() {
    let make_root = |suffix: &str, main_tz: &str| -> PathBuf {
        let root = std::env::temp_dir().join(format!(
            "tsuzuri-gc53-{suffix}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(
            root.join("Tsuzuri.toml"),
            "[package]\nname = \"app\"\nversion = \"0.1.0\"\n",
        )
        .unwrap();
        std::fs::write(root.join("Main.tz"), main_tz).unwrap();
        tsuzuri::mcp::project_root(&root).unwrap()
    };

    // 60 callers of base_function
    let mut src60 = String::from("def base_function :: i64 -> i64 = \\n -> n + 1\n");
    for i in 0..60 {
        src60.push_str(&format!(
            "def caller_number_{i:02} :: i64 -> i64 = \\n -> base_function n + {i}\n"
        ));
    }
    src60.push_str("def main :: unit -> i32 = \\() -> 0\n");
    let root60 = make_root("callers60", &src60);
    let b60 = backend(&root60);

    // tz_callers with limit 200 returns all 60 rows with no "more" line
    let c200 = call(
        &b60,
        "tz_callers",
        json!({"id": "base_function", "limit": 200}),
    )
    .unwrap();
    assert_eq!(c200.structured["truncated"], false);
    assert_eq!(c200.structured["callers"].as_array().unwrap().len(), 60);
    let c200_lines: Vec<&str> = c200.text.lines().collect();
    assert_eq!(c200_lines.len(), 62, "{}", c200.text);
    assert!(!c200.text.contains("more"), "{}", c200.text);
    assert_eq!(c200_lines[61], "summary: 60 callers, depth 1");

    // tz_callers with default limit (50) returns 50 rows with `args copy`, `…10 more; raise limit`, summary
    let c50 = call(&b60, "tz_callers", json!({"id": "base_function"})).unwrap();
    assert_eq!(c50.structured["truncated"], true);
    assert_eq!(c50.structured["callers"].as_array().unwrap().len(), 50);
    let c50_lines: Vec<&str> = c50.text.lines().collect();
    assert_eq!(c50_lines.len(), 53, "{}", c50.text);
    for row in &c50_lines[1..=50] {
        assert!(row.contains("args copy"), "{row}");
    }
    assert_eq!(c50_lines[51], "\u{2026}10 more; raise limit");
    assert_eq!(c50_lines[52], "summary: 60 callers, depth 1");

    // tz_search with default limit (20) returns 20 rows, `…40 more; raise limit`, `summary: 60 matches`
    let s20 = call(&b60, "tz_search", json!({"query": "caller"})).unwrap();
    assert_eq!(s20.structured["truncated"], true);
    assert_eq!(s20.structured["matches"].as_array().unwrap().len(), 20);
    let s20_lines: Vec<&str> = s20.text.lines().collect();
    assert_eq!(s20_lines.len(), 23, "{}", s20.text);
    assert_eq!(s20_lines[21], "\u{2026}40 more; raise limit");
    assert_eq!(s20_lines[22], "summary: 60 matches");

    // tz_search at schema max limit (50) suggests narrowing the query
    let s50_max = call(&b60, "tz_search", json!({"query": "caller", "limit": 50})).unwrap();
    assert_eq!(s50_max.structured["truncated"], true);
    let s50_max_lines: Vec<&str> = s50_max.text.lines().collect();
    assert_eq!(s50_max_lines.len(), 53, "{}", s50_max.text);
    assert_eq!(s50_max_lines[51], "\u{2026}10 more; narrow the query");
    assert_eq!(s50_max_lines[52], "summary: 60 matches");

    // tz_symbol and tz_brief report truncated when cut by character budget
    let sym = call(&b60, "tz_symbol", json!({"id": "base_function"})).unwrap();
    assert_eq!(sym.structured["truncated"], true, "{}", sym.text);
    let brief_default = call(&b60, "tz_brief", json!({"id": "Main"})).unwrap();
    assert_eq!(
        brief_default.structured["truncated"], true,
        "{}",
        brief_default.text
    );
    let brief_6000 = call(&b60, "tz_brief", json!({"id": "Main", "budget": 6000})).unwrap();
    assert_eq!(
        brief_6000.structured["truncated"], false,
        "{}",
        brief_6000.text
    );
    // L2 card shows 5 callers regardless of budget; that fixed cap is not counted as truncated
    let brief_fn = call(&b60, "tz_brief", json!({"id": "base_function"})).unwrap();
    assert_eq!(brief_fn.structured["truncated"], false, "{}", brief_fn.text);
    let _ = std::fs::remove_dir_all(&root60);

    // 40 callers: tz_search with limit 50 returns all 40 lines and no "more" line
    let mut src40 = String::from("def base_function :: i64 -> i64 = \\n -> n + 1\n");
    for i in 0..40 {
        src40.push_str(&format!(
            "def caller_number_{i:02} :: i64 -> i64 = \\n -> base_function n + {i}\n"
        ));
    }
    src40.push_str("def main :: unit -> i32 = \\() -> 0\n");
    let root40 = make_root("callers40", &src40);
    let b40 = backend(&root40);
    let s40 = call(&b40, "tz_search", json!({"query": "caller", "limit": 50})).unwrap();
    assert_eq!(s40.structured["truncated"], false);
    assert_eq!(s40.structured["matches"].as_array().unwrap().len(), 40);
    let s40_lines: Vec<&str> = s40.text.lines().collect();
    assert_eq!(s40_lines.len(), 42, "{}", s40.text);
    assert!(!s40.text.contains("more"), "{}", s40.text);
    assert_eq!(s40_lines[41], "summary: 40 matches");
    let _ = std::fs::remove_dir_all(&root40);

    // 16-step path with long function names: all 16 steps appear in text with no "more" line
    let prefix = "long_function_name_to_fill_the_text_of_the_answer_of_the_tool_number";
    let mut src_path = format!("def {prefix}_00 :: i64 -> i64 = \\n -> n + 1\n");
    for i in 1..=16 {
        src_path.push_str(&format!(
            "def {prefix}_{i:02} :: i64 -> i64 = \\n -> {prefix}_{:02} n\n",
            i - 1
        ));
    }
    src_path.push_str("def main :: unit -> i32 = \\() -> 0\n");
    let root_path = make_root("path16", &src_path);
    let b_path = backend(&root_path);
    let path = call(
        &b_path,
        "tz_path",
        json!({
            "from": format!("{prefix}_16"),
            "to": format!("{prefix}_00"),
            "depth": 16
        }),
    )
    .unwrap();
    assert_eq!(path.structured["found"], true);
    assert_eq!(path.structured["steps"].as_array().unwrap().len(), 16);
    let path_lines: Vec<&str> = path.text.lines().collect();
    assert_eq!(path_lines.len(), 18, "{}", path.text);
    assert!(!path.text.contains("more"), "{}", path.text);
    assert_eq!(path_lines[17], "summary: 16 steps");
    let _ = std::fs::remove_dir_all(&root_path);

    // tools/list schema for tz_brief budget has no 6000 and documents 2400 / 1600 / 700
    let tools = tsuzuri::mcp::tools::Registry::load().list(
        tsuzuri::mcp::tools::Version::V2025_06_18,
        tsuzuri::mcp::Capabilities::all(),
    );
    let brief_tool = tools
        .iter()
        .find(|tool| tool["name"] == "tz_brief")
        .unwrap();
    let budget = &brief_tool["inputSchema"]["properties"]["budget"];
    assert!(budget.get("default").is_none(), "{budget}");
    let desc = budget["description"].as_str().unwrap();
    assert!(!desc.contains("6000"), "{desc}");
    assert!(
        desc.contains("2400") && desc.contains("1600") && desc.contains("700"),
        "{desc}"
    );
}

#[test]
fn tz_check_shares_in_memory_kg_and_reuses_std_across_edits_without_writing() {
    let root = root_with("tests/fixtures/kg_shop");
    let before = snapshot(&root);
    let backend = backend(&root);

    let check1 = call(&backend, "tz_check", json!({})).unwrap();
    assert_eq!(check1.structured["ok"], true);
    assert_eq!(backend.analysis_count(), 1);

    let sym1 = call(&backend, "tz_symbol", json!({"id": "total"})).unwrap();
    assert!(sym1.text.contains("total"), "{}", sym1.text);
    let find1 = call(&backend, "tz_find", json!({"query": "ref [i64] -> i64"})).unwrap();
    assert!(find1.text.contains("Array."), "{}", find1.text);
    // Neither tz_symbol nor tz_find triggered a second project analysis.
    assert_eq!(backend.analysis_count(), 1);
    assert_eq!(snapshot(&root), before);

    // Edit one source file and verify tz_check + tz_find re-analyzes the project once and
    // still writes nothing while reusing the shared read-only std KG.
    let main = root.join("Main.tz");
    let text = std::fs::read_to_string(&main).unwrap();
    std::fs::write(&main, format!("{text}\n// post-edit check\n")).unwrap();
    let after_edit = snapshot(&root);

    let check2 = call(&backend, "tz_check", json!({})).unwrap();
    assert_eq!(check2.structured["ok"], true);
    assert_eq!(backend.analysis_count(), 2);

    let find2 = call(&backend, "tz_find", json!({"query": "ref [i64] -> i64"})).unwrap();
    assert_eq!(find2.text, find1.text);
    assert_eq!(backend.analysis_count(), 2);
    assert_eq!(snapshot(&root), after_edit);
}

#[test]
fn tz_check_handles_library_package_without_main_tz() {
    let dir = tsuzuri::driver::TemporaryDirectory::new(&std::env::temp_dir()).unwrap();
    let root = tsuzuri::mcp::project_root(&dir.path).unwrap();
    std::fs::write(
        root.join("Tsuzuri.toml"),
        "[package]\nname = \"mylib\"\nversion = \"0.1.0\"\nnamespace = \"MyLib\"\n",
    )
    .unwrap();
    std::fs::write(
        root.join("Calc.tz"),
        "namespace MyLib\n\nexport def add :: i64 -> i64 -> i64 = \\a b -> a + b\n",
    )
    .unwrap();
    let backend = backend(&root);
    let checked = call(&backend, "tz_check", json!({})).unwrap();
    assert_eq!(checked.structured["ok"], true, "{}", checked.text);
    assert_eq!(checked.structured["errors"], 0);
}
