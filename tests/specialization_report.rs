//! `tsuzuri check --report specialization` (PR73 Phase 1) and the `W2001` tool notice on
//! `build`, `run`, and `test` when callback specializations are refused (PR73 Phase 2); the
//! `excluded` lines of that report, `--report fusion` and `--report budgets` (GE19).

use std::fmt::Write as _;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

fn run(directory: &Path, arguments: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_tsuzuri"))
        .current_dir(directory)
        .args(arguments)
        .env("TSUZURI_KG", "0")
        .output()
        .unwrap()
}

fn project(name: &str, source: &str) -> PathBuf {
    let directory = Path::new(env!("CARGO_TARGET_TMPDIR")).join(name);
    let _ = fs::remove_dir_all(&directory);
    fs::create_dir_all(&directory).unwrap();
    fs::write(directory.join("Main.tz"), source).unwrap();
    directory
}

fn over_budget_source(calls: usize) -> String {
    let mut source = String::from(
        "@inline(never)\n\
         def apply :: own (i64 -> i64) -> i64 -> i64\n\
         fn apply body value = body value\n\
         def probe :: i64 -> i64\n\
         fn probe offset = {\n\
         let values = [offset];\n\
         let mut total = 0;\n",
    );
    for value in 0..calls {
        writeln!(
            source,
            "total = total + apply (\\x -> x + values[0]) {value};"
        )
        .unwrap();
    }
    source.push_str("total\n}\nexport def main_val :: i64 -> i64\nfn main_val x = probe x\n");
    source
}

fn over_budget_executable(calls: usize) -> String {
    let mut source = String::from(
        "@inline(never)\n\
         def apply :: own (i64 -> i64) -> i64 -> i64\n\
         fn apply body value = body value\n\
         def probe :: i64 -> i64\n\
         fn probe offset = {\n\
         let values = [offset];\n\
         let mut total = 0;\n",
    );
    for value in 0..calls {
        writeln!(
            source,
            "total = total + apply (\\x -> x + values[0]) {value};"
        )
        .unwrap();
    }
    source.push_str("total\n}\nprobe 1\n");
    source
}

#[test]
fn reports_per_function_refusals_in_text_and_json() {
    let directory = project("spec_report_over", &over_budget_source(300));
    let text_out = run(
        &directory,
        &["check", "Main.tz", "--report", "specialization"],
    );
    assert!(
        text_out.status.success(),
        "{}",
        String::from_utf8_lossy(&text_out.stderr)
    );
    assert!(
        text_out.stderr.is_empty(),
        "{}",
        String::from_utf8_lossy(&text_out.stderr)
    );
    let text = String::from_utf8(text_out.stdout).unwrap();
    let lines: Vec<&str> = text.lines().collect();
    assert_eq!(lines.len(), 2, "{text}");
    assert!(
        lines[0].starts_with("specialization report: ")
            && lines[0].ends_with("44 refused calls (limits: 256 per function, 16384 per program)"),
        "{text}"
    );
    assert!(
        lines[1].ends_with(
            "Main.tz:5:4: refused: 44 calls in Main.probe to Main.apply keep closure calls (function limit)"
        ),
        "{text}"
    );

    let json_out = run(
        &directory,
        &["check", "Main.tz", "--report", "specialization", "--json"],
    );
    assert!(
        json_out.status.success(),
        "{}",
        String::from_utf8_lossy(&json_out.stderr)
    );
    let json_text = String::from_utf8(json_out.stdout).unwrap();
    let json_lines: Vec<&str> = json_text.lines().collect();
    assert_eq!(json_lines.len(), 2, "{json_text}");
    let header: serde_json::Value = serde_json::from_str(json_lines[0]).unwrap();
    assert_eq!(header["schema"], "tz-report-specialization/1");
    assert_eq!(header["refused"], 44);
    assert_eq!(header["function_limit"], 256);
    assert_eq!(header["program_limit"], 16384);
    assert!(header["workers"].as_u64().unwrap() >= 256);
    let entry: serde_json::Value = serde_json::from_str(json_lines[1]).unwrap();
    assert_eq!(entry["kind"], "refused");
    assert_eq!(entry["function"], "Main.probe");
    assert_eq!(entry["callee"], "Main.apply");
    assert_eq!(entry["count"], 44);
    assert_eq!(entry["limit"], "function");
    assert_eq!(entry["span"]["line"], 5);
    assert_eq!(entry["span"]["column"], 4);
    assert!(entry["span"]["start"].is_u64());
    assert!(entry["span"]["end"].is_u64());
    assert!(entry["span"]["end_line"].is_u64());
    assert!(entry["span"]["end_column"].is_u64());
}

#[test]
fn reports_zero_refusals_within_budget() {
    let source = "def apply :: (i64 -> i64) -> i64 -> i64\n\
                  fn apply body value = body value\n\
                  def probe :: i64 -> i64\n\
                  fn probe x = apply (\\v -> v + 1) x\n";
    let directory = project("spec_report_within", source);
    let output = run(
        &directory,
        &["check", "Main.tz", "--report", "specialization"],
    );
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let text = String::from_utf8(output.stdout).unwrap();
    let lines: Vec<&str> = text.lines().collect();
    assert_eq!(lines.len(), 1, "{text}");
    assert!(
        lines[0].ends_with("0 refused calls (limits: 256 per function, 16384 per program)"),
        "{text}"
    );
}

fn report(directory: &Path, name: &str, json: bool) -> String {
    let mut arguments = vec!["check", "Main.tz", "--report", name];
    if json {
        arguments.push("--json");
    }
    let output = run(directory, &arguments);
    assert!(
        output.status.success() && output.stderr.is_empty(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).unwrap()
}

fn assert_lines_end_with(text: &str, expected: &[&str]) {
    let lines: Vec<&str> = text.lines().collect();
    assert_eq!(lines.len(), expected.len(), "{text}");
    for (line, expected) in lines.iter().zip(expected) {
        assert!(line.ends_with(expected), "{line}\n{expected}");
    }
}

fn json_lines(text: &str) -> Vec<serde_json::Value> {
    text.lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect()
}

/// GE19: a callback that the callee could call directly and that no budget refused. `lent` and
/// `owned` are specialized in `probe`, so they have no line there (PS05 lends the lambda to the
/// read parameter of `lent`). In `again` the argument after the callback assigns `seen` and names
/// the closure again; in `dropped` the lambda lent to `lent` owns an `Arc` whose `Drop` runs code.
#[test]
fn reports_callbacks_excluded_for_another_reason_than_the_budget() {
    let source = r#"@inline(never)
def lent :: (i64 -> i64) -> own i64 -> i64 = \body value -> body value

@inline(never)
def owned :: own (i64 -> i64) -> own i64 -> i64 = \body value -> body value

@inline(never)
def taken :: own (i64 -> string) -> own i64 -> i64 = \body value -> (body value).length

def keep :: own (i64 -> i64) -> [i64 -> i64] = \f -> [f]

def probe :: own i64 -> i64 = \offset ->
    let values = [offset]
    let kept = keep (\x -> x + 1)
    let name = String.repeat offset "a"
    lent (\x -> x + values[0]) 1 + owned (\x -> x + values[0]) 2 + taken (\x -> name + String.repeat x "b") 3 + kept[0] 1

def again :: own i64 -> i64 = \offset ->
    let values = [offset]
    let step = \x -> x + values[0]
    let mut seen = 0
    owned step ({ seen = owned step 1; seen }) + seen

record Lock { id: i64 }
instance Drop<Lock> {
    fn drop lock = IO.puts lock.id
}

def dropped :: own i64 -> i64 = \offset ->
    let owner = Arc.new (Lock { id: offset })
    lent (\x -> x + (Arc.get (ref owner)).id) 1

def main :: unit -> i32 = \() ->
    IO.puts (probe 3 + again 3 + dropped 3)
    0
"#;
    let directory = project("spec_report_excluded", source);
    let text = report(&directory, "specialization", false);
    assert_lines_end_with(
        &text,
        &[
            "0 refused calls (limits: 256 per function, 16384 per program)",
            "Main.tz:10:49: excluded: callback parameter of Main.keep keeps closure calls (escape: the callee uses the callback as a value)",
            "Main.tz:16:74: excluded: callback of Main.taken in Main.probe keeps closure calls (captures: the captures cannot be lent to the callee)",
            "Main.tz:22:11: excluded: callback of Main.owned in Main.again keeps closure calls (mutated: a later argument may change or free the closure)",
            "Main.tz:31:10: excluded: callback of Main.lent in Main.dropped keeps closure calls (captures: the captures cannot be lent to the callee)",
        ],
    );

    let entries = json_lines(&report(&directory, "specialization", true));
    assert_eq!(entries.len(), 5);
    assert_eq!(entries[0]["schema"], "tz-report-specialization/1");
    assert_eq!(entries[0]["refused"], 0);
    for (entry, (reason, function, callee, line, column)) in entries[1..].iter().zip([
        ("escape", "Main.keep", "Main.keep", 10, 49),
        ("captures", "Main.probe", "Main.taken", 16, 74),
        ("mutated", "Main.again", "Main.owned", 22, 11),
        ("captures", "Main.dropped", "Main.lent", 31, 10),
    ]) {
        assert_eq!(entry["kind"], "excluded");
        assert_eq!(entry["reason"], reason);
        assert_eq!(entry["function"], function);
        assert_eq!(entry["callee"], callee);
        assert_eq!(entry["span"]["line"], line);
        assert_eq!(entry["span"]["column"], column);
        assert!(entry["path"].as_str().unwrap().ends_with("Main.tz"));
    }
}

/// GE19: every producer that keeps its collection has one line with the first condition that
/// failed, in source order; the fused pipeline of `fused` has none.
#[test]
fn fusion_report_lists_unfused_producers_with_the_failed_condition() {
    let source = r#"@inline(never)
def opaque :: ref [i64] -> i64 = \xs -> xs.length

def fused :: ref [i64] -> i64 = \xs -> Array.map (\x -> x * 2) xs |> Array.sum

def read_twice :: ref [i64] -> i64 = \xs ->
    let ys = Array.map (\x -> x * 2) xs
    opaque (ref ys) + opaque (ref ys)

def kept :: ref [i64] -> i64 = \xs ->
    let ys = Array.map (\x -> x * 2) xs
    opaque (ref ys)

def strings :: ref [i64] -> i64 = \xs ->
    let names = Array.map (\x -> Tag { v: x }) xs
    let mut total = 0
    for name in names do total = total + name.v
    total

def both_trap :: ref [i64] -> i64 = \xs ->
    Array.map (\x -> 100 / x) xs |> Array.fold (\acc v -> acc + 1000 / v) 0

def in_loop :: own i64 -> ref [i64] -> i64 = \k xs ->
    let t = new [i64](xs.length, \i -> 100 / xs[i])
    let mut total = 0
    for i in 0 ..< k do total = total + t[i]
    total

def writes :: own i64 -> i64 = \n ->
    let mut work = new [i64](n, \i -> i)
    let t = new [i64](work.length, \i -> work[i] * 2)
    for i in 0 ..< t.length do work[i] = t[i] + 1
    work[0]

record Tag { v: i64 }
instance Drop<Tag> {
    fn drop tag = IO.puts tag.v
}

def main :: unit -> i32 = \() ->
    let xs = [1, 2, 3]
    IO.puts (fused (ref xs) + read_twice (ref xs) + kept (ref xs) + strings (ref xs) + both_trap (ref xs) + in_loop 2 (ref xs) + writes 3)
    0
"#;
    let directory = project("fusion_report_unfused", source);
    let text = report(&directory, "fusion", false);
    assert_lines_end_with(
        &text,
        &[
            "fusion report: 6 unfused producers",
            "Main.tz:7:14: unfused: producer in Main.read_twice keeps its collection (E1: the result is read more than once)",
            "Main.tz:11:14: unfused: producer in Main.kept keeps its collection (consumer: the reader is not a loop, a comprehension or a read by position)",
            "Main.tz:15:17: unfused: producer in Main.strings keeps its collection (E2: the element type has a destructor)",
            "Main.tz:21:5: unfused: producer in Main.both_trap keeps its collection (E3: an effect of the producer or of the consumer must keep its order)",
            "Main.tz:24:13: unfused: producer in Main.in_loop keeps its collection (E5: an early exit or a repeated body is not allowed here); consumer at 26:5",
            "Main.tz:31:13: unfused: producer in Main.writes keeps its collection (E6: the consumer may write or consume what the producer reads); consumer at 32:5",
        ],
    );
    assert_eq!(text, report(&directory, "fusion", false));

    let json_text = report(&directory, "fusion", true);
    assert_eq!(json_text, report(&directory, "fusion", true));
    let entries = json_lines(&json_text);
    assert_eq!(entries.len(), 7);
    assert_eq!(entries[0]["schema"], "tz-report-fusion/1");
    assert_eq!(entries[0]["unfused"], 6);
    for (entry, (check, function, line, column, consumer)) in entries[1..].iter().zip([
        ("E1", "Main.read_twice", 7, 14, None),
        ("consumer", "Main.kept", 11, 14, None),
        ("E2", "Main.strings", 15, 17, None),
        ("E3", "Main.both_trap", 21, 5, None),
        ("E5", "Main.in_loop", 24, 13, Some(26)),
        ("E6", "Main.writes", 31, 13, Some(32)),
    ]) {
        assert_eq!(entry["kind"], "unfused");
        assert_eq!(entry["check"], check);
        assert_eq!(entry["function"], function);
        assert_eq!(entry["span"]["line"], line);
        assert_eq!(entry["span"]["column"], column);
        assert!(entry["reason"].is_string());
        assert!(entry["path"].as_str().unwrap().ends_with("Main.tz"));
        match consumer {
            Some(line) => assert_eq!(entry["consumer"]["line"], line),
            None => assert!(entry.get("consumer").is_none()),
        }
    }
}

/// A program whose functions reach five fixed limits: `big` has more typed nodes than the
/// last-use and the range analysis visit, `many` has more call sites than the entry facts keep,
/// `bump` rebuilds a cell after 4,000 IR lines, and inlining grows `grows` to four times its size.
fn over_limit_source() -> String {
    let mut source = String::from("def big :: ref [i64] -> i64 = \\xs ->\n    let mut total = 0\n");
    for index in 0..14_000 {
        writeln!(
            source,
            "    total = total + xs[{}] * {}",
            index % 7,
            index % 13 + 1
        )
        .unwrap();
    }
    source.push_str("    total\n\ndef many :: own i64 -> i64 = \\x -> x + 1\n\n");
    source.push_str("def callers :: own i64 -> i64 = \\x ->\n    let mut total = 0\n");
    for index in 0..1_100 {
        writeln!(source, "    total = total + many (x + {index})").unwrap();
    }
    source.push_str("    total\n\nunion Chain = End | Link of i64 * Chain\n\n");
    source.push_str(
        "def rec bump :: own Chain -> own i64 -> Chain = \\chain seed ->\n    let mut total = seed\n",
    );
    for index in 0..1_500 {
        writeln!(source, "    total = total * {} + {index}", index % 7 + 2).unwrap();
    }
    source.push_str(
        "    match chain with\n    | End -> End\n    | Link (value, rest) -> Link (value + total, bump rest total)\n\n\
         def rec length :: ref Chain -> i64 = \\chain ->\n    match chain with\n    | End -> 0\n    | Link (_, rest) -> 1 + length rest\n\n\
         def app :: own (i64 -> i64) -> own i64 -> i64 = \\f v -> f (f (f (f v)))\n\n\
         def grows :: own i64 -> i64 = \\x ->\n    let mut total = x\n",
    );
    for index in 0..80 {
        writeln!(
            source,
            "    total = app (\\v -> (v * {} + {index}) ^^^ (v >>> 2) + (v &&& 255) * {} - (v ||| {index})) total",
            index + 3,
            index + 1
        )
        .unwrap();
    }
    source.push_str(
        "    total\n\ndef main :: unit -> i32 = \\() ->\n    let xs = [1, 2, 3, 4, 5, 6, 7]\n    \
         let chain = bump (Link (1, Link (2, End))) 3\n    \
         IO.puts (big (ref xs) + callers 1 + length (ref chain) + grows 1)\n    0\n",
    );
    source
}

/// GE19: the function, the pass and the limit of every fixed limit that a pass reached.
#[test]
fn budgets_report_lists_the_limits_that_passes_reached() {
    let directory = project("budgets_report_over", &over_limit_source());
    let text = report(&directory, "budgets", false);
    let lines: Vec<&str> = text.lines().collect();
    assert_eq!(lines.len(), 6, "{text}");
    assert_eq!(lines[0], "budget report: 5 limits reached");
    // `big` starts at line 1; `many` follows its 14,000 statements, `bump` the 1,100 calls.
    for (line, (position, limit, function)) in lines[1..].iter().zip([
        (
            "Main.tz:1:5: ",
            "limit: last-use visits reached 100000 in",
            "Main.big",
        ),
        (
            "Main.tz:1:5: ",
            "limit: ranges nodes reached 65536 in",
            "Main.big",
        ),
        (
            "Main.tz:14005:5: ",
            "limit: ranges-entry sites reached 1024 (observed 1100) in",
            "Main.many",
        ),
        (
            "Main.tz:15113:9: ",
            "limit: cell-reuse ir-lines reached 4000 (observed ",
            "Main.bump",
        ),
        (
            "Main.tz:16626:5: ",
            "limit: simplify added-nodes reached ",
            "Main.grows",
        ),
    ]) {
        assert!(line.contains(position), "{line}");
        assert!(line.contains(limit), "{line}");
        assert!(line.ends_with(&format!(" in {function}")), "{line}");
    }
    assert_eq!(text, report(&directory, "budgets", false));

    let entries = json_lines(&report(&directory, "budgets", true));
    assert_eq!(entries.len(), 6);
    assert_eq!(entries[0]["schema"], "tz-report-budgets/1");
    assert_eq!(entries[0]["reached"], 5);
    for (entry, (pass, limit, function)) in entries[1..].iter().zip([
        ("last-use", "visits", "Main.big"),
        ("ranges", "nodes", "Main.big"),
        ("ranges-entry", "sites", "Main.many"),
        ("cell-reuse", "ir-lines", "Main.bump"),
        ("simplify", "added-nodes", "Main.grows"),
    ]) {
        assert_eq!(entry["kind"], "limit");
        assert_eq!(entry["pass"], pass);
        assert_eq!(entry["limit"], limit);
        assert_eq!(entry["function"], function);
        assert!(entry["value"].is_u64());
        assert!(entry["span"]["line"].is_u64());
    }
    assert_eq!(entries[1]["value"], 100_000);
    assert!(entries[1].get("observed").is_none());
    assert_eq!(entries[2]["value"], 65_536);
    assert_eq!(entries[3]["value"], 1_024);
    assert_eq!(entries[3]["observed"], 1_100);
    assert_eq!(entries[4]["value"], 4_000);
    assert!(entries[4]["observed"].as_u64().unwrap() > 4_000);
}

/// GE19: the cell-reuse limit is reported where it alone keeps a cell from being reused. Each of
/// the three functions has more than 4,000 IR lines when it builds its cell: `make` has no
/// `match` that frees a cell, the cells of the mutually recursive `Even` and `Odd` are never
/// reused, and `bump` would reuse the cell of `chain`. `make` ends at line 1505 and `hop` at
/// line 3018, so `bump` is at line 3020.
#[test]
fn budgets_report_names_the_cell_reuse_limit_only_where_a_cell_could_be_reused() {
    let mut statements = String::new();
    for index in 0..1_500 {
        writeln!(
            statements,
            "    total = total * {} + {index}",
            index % 7 + 2
        )
        .unwrap();
    }
    let source = format!(
        "union Chain = End | Link of i64 * Chain\n\n\
         def make :: own i64 -> Chain = \\seed ->\n    let mut total = seed\n{statements}    Link (total, End)\n\n\
         union Even = Stop | Step of i64 * Odd\n\n\
         union Odd = Halt | Hop of i64 * Even\n\n\
         def rec hop :: own Even -> own i64 -> Even = \\chain seed ->\n    let mut total = seed\n{statements}    \
         match chain with\n    | Stop -> Stop\n    | Step (value, rest) ->\n        match rest with\n        \
         | Halt -> Step (value + total, Halt)\n        \
         | Hop (other, tail) -> Step (value + total, Hop (other, hop tail total))\n\n\
         def rec bump :: own Chain -> own i64 -> Chain = \\chain seed ->\n    let mut total = seed\n{statements}    \
         match chain with\n    | End -> End\n    | Link (value, rest) -> Link (value + total, bump rest total)\n\n\
         def rec length :: ref Chain -> i64 = \\chain ->\n    match chain with\n    | End -> 0\n    | Link (_, rest) -> 1 + length rest\n\n\
         def rec count :: ref Even -> i64 = \\chain ->\n    match chain with\n    | Stop -> 0\n    | Step (_, rest) ->\n        match rest with\n        \
         | Halt -> 1\n        | Hop (_, tail) -> 2 + count tail\n\n\
         def main :: unit -> i32 = \\() ->\n    let made = make 3\n    let even = hop (Step (1, Hop (2, Stop))) 3\n    \
         let chain = bump (Link (1, Link (2, End))) 3\n    \
         IO.puts (length (ref made) + count (ref even) + length (ref chain))\n    0\n"
    );
    let directory = project("budgets_report_cell_reuse", &source);
    let text = report(&directory, "budgets", false);
    let lines: Vec<&str> = text.lines().collect();
    assert_eq!(lines.len(), 2, "{text}");
    assert_eq!(lines[0], "budget report: 1 limits reached");
    assert!(
        lines[1].contains("Main.tz:3020:9: limit: cell-reuse ir-lines reached 4000 (observed ")
            && lines[1].ends_with(") in Main.bump"),
        "{text}"
    );

    let entries = json_lines(&report(&directory, "budgets", true));
    assert_eq!(entries.len(), 2);
    assert_eq!(entries[0]["reached"], 1);
    assert_eq!(entries[1]["pass"], "cell-reuse");
    assert_eq!(entries[1]["function"], "Main.bump");
}

/// A program that reaches two more fixed limits: `chain` nests 30 `Array.map` calls, which the
/// fusion pass still fuses in its eighth pass, and the 525 functions after `call` hold 4,200
/// closures that capture a known closure, more than the 4,096 lambdas simplification adds.
fn pass_and_lambda_limit_source() -> String {
    let mut chain = String::from("xs");
    for index in 1..=30 {
        chain = format!("Array.map ({{ let c = xs.length + {index}; \\x -> x + c }}) ({chain})");
    }
    let mut source = format!(
        "def chain :: ref [i64] -> i64 = \\xs ->\n    {chain} |> Array.sum\n\n\
         @inline(never)\n\
         def call :: own (i64 -> i64) -> own i64 -> i64 = \\body value -> body value\n\n"
    );
    for function in 0..525 {
        writeln!(
            source,
            "def holder{function} :: own i64 -> i64 = \\n ->\n    let inner = \\x -> x + n"
        )
        .unwrap();
        let calls: Vec<String> = (0..8)
            .map(|index| format!("call (\\y -> inner y + {index}) n"))
            .collect();
        writeln!(source, "    {}\n", calls.join(" + ")).unwrap();
    }
    source.push_str(
        "def main :: unit -> i32 = \\() ->\n    let xs = [1, 2, 3]\n    \
         IO.puts (chain (ref xs) + holder0 1)\n    0\n",
    );
    source
}

/// GE19: the fusion pass limit of a function, and a limit of the whole module, which has no
/// position and comes first.
#[test]
fn budgets_report_lists_the_fusion_pass_and_the_module_lambda_limits() {
    let directory = project("budgets_report_passes", &pass_and_lambda_limit_source());
    let text = report(&directory, "budgets", false);
    // `chain` is at line 1 and `call` at line 5; its 4,200 call sites exceed the entry facts.
    assert_lines_end_with(
        &text,
        &[
            "budget report: 3 limits reached",
            "limit: simplify lambdas reached 4096 in the module",
            "Main.tz:1:5: limit: fusion passes reached 8 in Main.chain",
            "Main.tz:5:5: limit: ranges-entry sites reached 1024 (observed 4200) in Main.call",
        ],
    );
    assert_eq!(
        text.lines().nth(1),
        Some("limit: simplify lambdas reached 4096 in the module")
    );

    let entries = json_lines(&report(&directory, "budgets", true));
    assert_eq!(entries.len(), 4);
    assert_eq!(entries[0]["reached"], 3);
    assert_eq!(entries[1]["kind"], "limit");
    assert_eq!(entries[1]["pass"], "simplify");
    assert_eq!(entries[1]["limit"], "lambdas");
    assert_eq!(entries[1]["value"], 4_096);
    for key in ["function", "path", "span", "observed"] {
        assert!(entries[1].get(key).is_none(), "{key}");
    }
    assert_eq!(entries[2]["pass"], "fusion");
    assert_eq!(entries[2]["limit"], "passes");
    assert_eq!(entries[2]["value"], 8);
    assert_eq!(entries[2]["function"], "Main.chain");
    assert_eq!(entries[2]["span"]["line"], 1);
    assert_eq!(entries[2]["span"]["column"], 5);
}

/// GE19: a program that reaches no limit and keeps no collection has only the summary lines.
#[test]
fn fusion_and_budgets_reports_are_empty_for_a_small_program() {
    let source = "def total :: ref [i64] -> i64 = \\xs -> Array.map (\\x -> x * 2) xs |> Array.sum\n\
                  def main :: unit -> i32 = \\() ->\n    IO.puts (total (ref [1, 2, 3]))\n    0\n";
    let directory = project("fusion_report_empty", source);
    assert_eq!(
        report(&directory, "fusion", false),
        "fusion report: 0 unfused producers\n"
    );
    assert_eq!(
        report(&directory, "fusion", true),
        "{\"schema\":\"tz-report-fusion/1\",\"unfused\":0}\n"
    );
    assert_eq!(
        report(&directory, "budgets", false),
        "budget report: 0 limits reached\n"
    );
    assert_eq!(
        report(&directory, "budgets", true),
        "{\"schema\":\"tz-report-budgets/1\",\"reached\":0}\n"
    );
}

#[test]
fn fusion_report_is_empty_for_ps29_owned_capture_shapes() {
    let source = r#"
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
def owned_slice :: own i64 -> own i64 -> [i64] = \lo hi ->
    let labels = ["wxyz"]
    let t = new [i64](3, \i -> i + labels[0].length)
    deref (ref t[lo ..< hi])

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

def main :: unit -> i32 = \() ->
    IO.puts (owned_index 2 + owned_length 0 + (owned_slice 1 3).length + owned_exit 50 + owned_trap_fold 1)
    0
"#;
    let directory = project("fusion_report_ps29_owned_captures", source);
    assert_eq!(
        report(&directory, "fusion", false),
        "fusion report: 0 unfused producers\n"
    );
}

#[test]
fn specialization_report_flag_validation() {
    let directory = project("spec_report_flags", "def ok :: i64 -> i64\nfn ok x = x\n");
    for (arguments, message) in [
        (
            vec!["build", "Main.tz", "--report", "specialization"],
            "--report is only valid with check",
        ),
        (
            vec![
                "check",
                "Main.tz",
                "--report",
                "specialization",
                "--report",
                "specialization",
            ],
            "report specialization specified more than once",
        ),
        (
            vec![
                "check",
                "Main.tz",
                "--report",
                "parallel",
                "--report",
                "specialization",
            ],
            "only one --report may be specified",
        ),
        (
            vec![
                "check",
                "Main.tz",
                "--contracts",
                "prove",
                "--report",
                "specialization",
                "--json",
            ],
            "--report specialization cannot be combined with --contracts prove",
        ),
        (
            vec!["build", "Main.tz", "--report", "fusion"],
            "--report is only valid with check",
        ),
        (
            vec![
                "check", "Main.tz", "--report", "fusion", "--report", "budgets",
            ],
            "only one --report may be specified",
        ),
        (
            vec![
                "check",
                "Main.tz",
                "--contracts",
                "prove",
                "--report",
                "budgets",
            ],
            "--report budgets cannot be combined with --contracts prove",
        ),
    ] {
        let output = run(&directory, &arguments);
        assert_eq!(output.status.code(), Some(2), "{arguments:?}");
        assert!(output.stdout.is_empty(), "{arguments:?}");
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(stderr.contains(message), "{arguments:?}\n{stderr}");
        assert!(stderr.contains("E2000"), "{arguments:?}\n{stderr}");
    }
}

#[test]
fn build_run_and_test_emit_w2001_notice_only_on_refusal() {
    let expected = "callback specialization budget refused 44 calls, which keep closure calls; run 'tsuzuri check --report specialization' for the list";

    let over_dir = project("spec_notice_over", &over_budget_executable(300));
    let out_ll = over_dir.join("out.ll");
    let build_text = run(
        &over_dir,
        &[
            "build",
            "Main.tz",
            "--emit",
            "llvm",
            "--no-cache",
            "-o",
            out_ll.to_str().unwrap(),
        ],
    );
    assert!(
        build_text.status.success(),
        "{}",
        String::from_utf8_lossy(&build_text.stderr)
    );
    let stderr = String::from_utf8(build_text.stderr).unwrap();
    let notice_lines: Vec<&str> = stderr.lines().collect();
    assert_eq!(notice_lines, [expected], "{stderr}");

    let build_json = run(
        &over_dir,
        &[
            "build",
            "Main.tz",
            "--emit",
            "llvm",
            "--no-cache",
            "--json",
            "-o",
            out_ll.to_str().unwrap(),
        ],
    );
    assert!(
        build_json.status.success(),
        "{}",
        String::from_utf8_lossy(&build_json.stderr)
    );
    let json_stderr = String::from_utf8(build_json.stderr).unwrap();
    let json_lines: Vec<&str> = json_stderr.lines().collect();
    assert_eq!(json_lines.len(), 1, "{json_stderr}");
    let notice: serde_json::Value = serde_json::from_str(json_lines[0]).unwrap();
    assert_eq!(notice["severity"], "warning");
    assert_eq!(notice["code"], "W2001");
    assert_eq!(notice["kind"], "tool_notice");
    assert_eq!(notice["message"], expected);

    let run_out = run(&over_dir, &["run", "Main.tz", "--no-cache"]);
    assert!(
        run_out.status.success(),
        "{}",
        String::from_utf8_lossy(&run_out.stderr)
    );
    let run_stderr = String::from_utf8(run_out.stderr).unwrap();
    assert_eq!(
        run_stderr.lines().collect::<Vec<_>>(),
        [expected],
        "{run_stderr}"
    );

    let mut test_source = over_budget_source(300);
    test_source.push_str("test \"probe runs\" = assert (probe 1 > 0)\n");
    let test_dir = project("spec_notice_test", &test_source);
    let test_out = run(&test_dir, &["test", "Main.tz"]);
    assert!(
        test_out.status.success(),
        "{}",
        String::from_utf8_lossy(&test_out.stderr)
    );
    let test_stderr = String::from_utf8(test_out.stderr).unwrap();
    assert_eq!(
        test_stderr.lines().collect::<Vec<_>>(),
        [expected],
        "{test_stderr}"
    );

    let within_dir = project(
        "spec_notice_within",
        "def apply :: (i64 -> i64) -> i64 -> i64\n\
         fn apply body value = body value\n\
         apply (\\v -> v + 1) 41\n",
    );
    let within_ll = within_dir.join("out.ll");
    let within_out = run(
        &within_dir,
        &[
            "build",
            "Main.tz",
            "--emit",
            "llvm",
            "--no-cache",
            "-o",
            within_ll.to_str().unwrap(),
        ],
    );
    assert!(
        within_out.status.success(),
        "{}",
        String::from_utf8_lossy(&within_out.stderr)
    );
    assert!(
        within_out.stderr.is_empty(),
        "{}",
        String::from_utf8_lossy(&within_out.stderr)
    );

    let cache_dir = over_dir.join("cache");
    let cached_ll = over_dir.join("cached.ll");
    for _ in 0..2 {
        let out = Command::new(env!("CARGO_BIN_EXE_tsuzuri"))
            .current_dir(&over_dir)
            .args([
                "build",
                "Main.tz",
                "--emit",
                "llvm",
                "-o",
                cached_ll.to_str().unwrap(),
            ])
            .env("TSUZURI_KG", "0")
            .env("TSUZURI_CACHE_DIR", &cache_dir)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        let stderr = String::from_utf8(out.stderr).unwrap();
        assert_eq!(stderr.lines().collect::<Vec<_>>(), [expected], "{stderr}");
    }
}
