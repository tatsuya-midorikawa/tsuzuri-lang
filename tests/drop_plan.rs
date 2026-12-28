//! The drop plan (PR62): a local whose value has moved whatever the path gets no zero store and no
//! drop, every other local keeps both, and no mode changes what drops, when, or how often.
use std::process::Command;

use tsuzuri::check::CheckedModule;
use tsuzuri::llvm::{self, DropPlanMode};
use tsuzuri::syntax::Edition;
use tsuzuri::{analyze, analyze_with_edition};

const MODES: [DropPlanMode; 3] = [DropPlanMode::Off, DropPlanMode::Static, DropPlanMode::Audit];

const PRELUDE: &str = "\
record Two { left: Vec<i64>, right: Vec<i64>, size: i64 }
@inline(never)
def sink :: own Vec<i64> -> i64 = \\taken -> Vec.len (ref taken)
def make :: i64 -> Vec<i64> = \\n -> Vec.push_owned n (Vec.empty())
def both :: i64 -> (Vec<i64> * Vec<i64>) = \\n -> (make n, make (n + 1))
";

fn emit(module: &CheckedModule, wasm: bool, mode: DropPlanMode) -> String {
    let options = llvm::EmitOptions {
        entry: llvm::Entry::Library,
        wasm,
        wasm_simd128: false,
        debug_output: false,
        runtime_objects: false,
        allocator: llvm::Allocator::System,
        f16: llvm::F16Path::Soft,
    };
    llvm::emit_with_drop_plan(module, options, mode).unwrap()
}

/// The body of `Main.f` of `source`, which follows `PRELUDE`.
fn body(source: &str, wasm: bool, mode: DropPlanMode) -> String {
    let source = format!("{PRELUDE}{source}\n");
    let module = analyze(&source)
        .unwrap_or_else(|error| panic!("{source}\n{}: {}", error.code, error.message));
    let ir = emit(&module, wasm, mode);
    assert_eq!(ir, emit(&module, wasm, mode));
    let start = ir.find("@tz.fn.Main.f(").unwrap();
    let start = ir[..start].rfind("define internal ").unwrap();
    ir[start..start + ir[start..].find("\n}\n").unwrap() + 3].to_owned()
}

fn frees(body: &str) -> usize {
    body.matches("call void @tz.free(").count()
}

fn zeroes(body: &str) -> usize {
    body.matches(" zeroinitializer, ptr %").count()
}

/// `v` moves before the branches that end the body.
const MOVED: &str =
    "def f :: own Vec<i64> -> i64 = \\v ->\n    let n = sink v\n    if n > 0 then n else 0";

/// The frees and zero stores of `f` without and with the plan. The audit keeps both and traps.
fn counts(source: &str) -> [(usize, usize); 2] {
    let [native, wasm] = [false, true].map(|wasm| {
        let [off, planned, audit] = MODES.map(|mode| body(source, wasm, mode));
        assert!(frees(&audit) >= frees(&off), "{off}\n{audit}");
        assert!(zeroes(&audit) >= zeroes(&off), "{off}\n{audit}");
        if frees(&planned) < frees(&off) {
            let traps = |body: &str| body.matches("call void @llvm.trap()").count();
            assert!(traps(&audit) > traps(&off), "{off}\n{audit}");
            assert_eq!(traps(&planned), traps(&off), "{off}\n{planned}");
        }
        [&off, &planned].map(|body| (frees(body), zeroes(body)))
    });
    assert_eq!(native, wasm);
    native
}

#[test]
fn a_moved_local_has_no_zero_store_and_no_drop() {
    assert_eq!(counts(MOVED), [(2, 2 + 1), (0, 0)]);
    assert_eq!(
        counts(
            "def f :: i64 -> own Vec<i64> -> i64 = \\n v ->\n    if n < 0 then return 0\n    sink v + n"
        )[1],
        (1, 0)
    );
}

#[test]
fn a_local_that_one_branch_moves_keeps_the_zero_store_and_the_drop() {
    let source = "def f :: bool -> own Vec<i64> -> i64 = \\c v ->\n    let n = if c then sink v else 1\n    if n > 0 then n else 0";
    let [off, planned] = counts(source);
    assert_eq!(off, planned);
    for wasm in [false, true] {
        assert_eq!(
            body(source, wasm, DropPlanMode::Off),
            body(source, wasm, DropPlanMode::Static)
        );
    }
}

#[test]
fn a_self_tail_call_drops_nothing_that_it_passes_on() {
    let source = "def rec f :: own Two -> i64 -> Two = \\s n ->\n    if n == 0 then s\n    else f ({ s with left = Vec.push_owned n s.left; size = n }) (n - 1)";
    let [off, planned] = counts(source);
    assert!(off.0 > 0 && off.1 > 0, "{off:?}");
    assert_eq!(planned, (0, 0));
    let body = body(source, false, DropPlanMode::Static);
    assert!(body.contains("br label %loop"), "{body}");
    assert!(!body.contains("call fastcc void @tz.fn.Main.f("), "{body}");
}

#[test]
fn the_parts_of_a_pair_leave_nothing_to_drop() {
    let [off, planned] = counts(
        "def f :: i64 -> i64 = \\n ->\n    let (left, right) = both n\n    sink left + sink right",
    );
    assert!(off.0 >= 2 && off.1 >= 2, "{off:?}");
    assert_eq!(planned, (0, 0));
    // A part that no binding takes stays in the pair, whose drop frees it and nothing else.
    let [_, planned] =
        counts("def f :: i64 -> i64 = \\n ->\n    let (left, _) = both n\n    sink left");
    assert_eq!(planned, (1, 0));
}

#[test]
fn an_update_drops_what_its_new_values_did_not_take() {
    let [_, planned] = counts(
        "def f :: own Two -> Two = \\s -> { s with left = Vec.push_owned 1 s.left; right = make 2 }",
    );
    // The old `right`.
    assert_eq!(planned, (1, 0));
}

/// A wrong plan may keep the drop of a value that has moved, so the audit notes each move when the
/// body comes to it, and each exit tests for the moves that the plan does not expect there.
#[test]
fn the_audit_checks_the_drops_that_stay_too() {
    let source = "def f :: i64 -> own Vec<i64> -> i64 = \\n v ->\n    if n < 0 then return 0\n    let m = sink v\n    if m > n then m else n";
    for wasm in [false, true] {
        let [off, planned, audit] = MODES.map(|mode| body(source, wasm, mode));
        let count = |body: &str, start: &str, end: &str| {
            body.lines()
                .filter(|line| line.contains(start) && line.ends_with(end))
                .count()
        };
        // One move. The early return expects none, and each end of the body that one.
        for (start, end, times) in [
            (" = or i64 ", ", 1", 1),
            (" = and i64 ", ", -1", 1),
            (" = and i64 ", ", -2", 2),
        ] {
            assert_eq!(count(&audit, start, end), times, "{start}{end}\n{audit}");
            assert_eq!(count(&off, start, end) + count(&planned, start, end), 0);
        }
    }
}

#[test]
fn the_modes_have_names_and_the_default_is_static() {
    assert_eq!(DropPlanMode::DEFAULT, DropPlanMode::Static);
    assert_eq!(DropPlanMode::default(), DropPlanMode::DEFAULT);
    for mode in MODES {
        assert_eq!(DropPlanMode::parse(mode.name()), Some(mode));
    }
    for name in ["", "on", "Static", "off ", "true", "1"] {
        assert_eq!(DropPlanMode::parse(name), None, "{name:?}");
    }
}

/// A directory of this process that goes away with the test.
struct Scratch(std::path::PathBuf);

impl Scratch {
    fn new(name: &str) -> Self {
        let root = std::env::temp_dir().join(format!("tsuzuri-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        Self(root)
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[test]
fn the_environment_chooses_the_mode_and_a_wrong_name_is_an_error() {
    let root = Scratch::new("drop-plan-mode");
    std::fs::write(
        root.0.join("Main.tz"),
        format!("{PRELUDE}{MOVED}\nf (make 3)\n"),
    )
    .unwrap();
    let build = |value: Option<&str>| {
        let mut command = Command::new(env!("CARGO_BIN_EXE_tsuzuri"));
        command
            .args(["build", "--emit", "llvm", "-O0", "-o"])
            .arg(root.0.join("out.ll"))
            .arg(root.0.join("Main.tz"))
            .env("TSUZURI_CACHE_DIR", root.0.join("cache"))
            .env_remove("TSUZURI_DROP_PLAN");
        if let Some(value) = value {
            command.env("TSUZURI_DROP_PLAN", value);
        }
        let output = command.output().unwrap();
        let ir = std::fs::read_to_string(root.0.join("out.ll")).ok();
        let _ = std::fs::remove_file(root.0.join("out.ll"));
        (output, ir)
    };
    // One cache directory serves every build: the mode belongs to the cache key.
    let [planned, off, audit] = ["static", "off", "audit"].map(|mode| {
        let (output, ir) = build(Some(mode));
        assert!(output.status.success(), "{mode}");
        ir.unwrap()
    });
    assert!(frees(&planned) < frees(&off) && zeroes(&planned) < zeroes(&off));
    assert!(audit != off && frees(&audit) >= frees(&off));
    for value in [None, Some("")] {
        assert_eq!(build(value).1.unwrap(), planned, "{value:?}");
    }
    assert_eq!(build(Some("off")).1.unwrap(), off);
    let (output, ir) = build(Some("fast"));
    assert_eq!(output.status.code(), Some(1));
    assert!(ir.is_none());
    let stderr = String::from_utf8(output.stderr).unwrap();
    assert!(
        stderr.contains("E2000")
            && stderr.contains("TSUZURI_DROP_PLAN must be off, static or audit, not 'fast'"),
        "{stderr}"
    );
}

/// The fixtures compare the blocks that they allocate and free, and one writes down the order of its
/// drops; their expected values follow from the rules of the language, worked out by hand.
#[test]
fn every_mode_drops_the_same_values_in_the_same_order() {
    for (name, source, passed) in [
        (
            "drop-plan-run",
            include_str!("fixtures/drop_plan/Main.tz"),
            "12 passed; 0 failed",
        ),
        // Calls that consume a function value, and arguments that take what their call borrows (PR65).
        (
            "consuming-calls",
            include_str!("fixtures/consuming_calls/Main.tz"),
            "13 passed; 0 failed",
        ),
    ] {
        let root = Scratch::new(name);
        std::fs::write(root.0.join("Main.tz"), source).unwrap();
        for mode in MODES {
            for target in ["native", "wasm32"] {
                for level in ["-O0", "-O3"] {
                    let output = Command::new(env!("CARGO_BIN_EXE_tsuzuri"))
                        .args(["test", level, "--target", target])
                        .arg(&root.0)
                        .env("TSUZURI_CACHE_DIR", root.0.join("cache"))
                        .env("TSUZURI_DROP_PLAN", mode.name())
                        .output()
                        .unwrap();
                    let stdout = String::from_utf8_lossy(&output.stdout);
                    assert!(
                        output.status.success() && stdout.contains(passed),
                        "{name} {mode:?} {target} {level}\n{stdout}\n{}",
                        String::from_utf8_lossy(&output.stderr)
                    );
                }
            }
        }
    }
}

/// The run above says nothing about the plan unless the plan finds something in the fixture.
#[test]
fn the_fixture_has_static_locals() {
    let source = include_str!("fixtures/drop_plan/Main.tz");
    let module = analyze_with_edition(source, Edition::E2028).unwrap();
    let [off, planned] =
        [DropPlanMode::Off, DropPlanMode::Static].map(|mode| emit(&module, false, mode));
    assert!(zeroes(&planned) * 2 < zeroes(&off));
}

#[test]
fn pr85_heavy_drop_and_clone_outline_to_per_type_helpers() {
    use tsuzuri::driver::{Backend, Target, TestOptions, run_tests};

    // 1. Company hierarchy: count0/count1 outline drops (<= 8 `@tz.free` calls per function),
    // while small types (`Tag` weight 2, `Address` weight 7) remain inline with no helper.
    let company_src = r#"
record Tag { key: string, value: string }
record Address { street: string, city: string, tags: Vec<Tag>, notes: Vec<string> }
record Person { name: string, home: Address, work: Address, tags: Vec<Tag> }
record Team { lead: Person, members: Vec<Person>, alumni: Vec<Person>, tags: Vec<Tag> }
record Dept { head: Person, teams: Vec<Team>, labs: Vec<Team>, sites: Vec<Address> }
record Company { ceo: Person, depts: Vec<Dept>, closed: Vec<Dept>, boards: Vec<Team> }

@inline(never)
def count0 :: own Vec<Company> -> i64 = \all -> all.length * 2
@inline(never)
def count1 :: own Vec<Company> -> i64 = \all -> all.length * 3

def make_tag :: i64 -> Tag = \i -> Tag { key: $"k{i}", value: $"v{i}" }
def make_addr :: i64 -> Address = \i ->
    let mut tags: Vec<Tag> = Vec.empty()
    Vec.push (make_tag i) tags
    let mut notes: Vec<string> = Vec.empty()
    Vec.push $"n{i}" notes
    Address { street: $"s{i}", city: $"c{i}", tags: tags, notes: notes }
def make_person :: i64 -> Person = \i ->
    let mut tags: Vec<Tag> = Vec.empty()
    Vec.push (make_tag i) tags
    Person { name: $"p{i}", home: make_addr i, work: make_addr (i + 1), tags: tags }
def make_team :: i64 -> Team = \i ->
    let mut members: Vec<Person> = Vec.empty()
    Vec.push (make_person i) members
    Team { lead: make_person (i + 1), members: members, alumni: Vec.empty(), tags: Vec.empty() }
def make_dept :: i64 -> Dept = \i ->
    let mut teams: Vec<Team> = Vec.empty()
    Vec.push (make_team i) teams
    Dept { head: make_person i, teams: teams, labs: Vec.empty(), sites: Vec.empty() }
def make_company :: i64 -> Company = \i ->
    let mut depts: Vec<Dept> = Vec.empty()
    Vec.push (make_dept i) depts
    Company { ceo: make_person i, depts: depts, closed: Vec.empty(), boards: Vec.empty() }

test "pr85_company_drop_and_clone" =
    assert (count0 (Vec.empty()) + count1 (Vec.empty()) == 0)
    let before = Alloc.snapshot ()
    let _ = {
        let mut xs: Vec<Company> = Vec.empty();
        Vec.push (make_company 1) xs;
        assert (count0 xs == 2);
        0
    }
    let delta = Alloc.since before
    assert (delta.allocs > 0 && delta.allocs == delta.frees)
"#;
    let company_mod = analyze_with_edition(company_src, Edition::E2028)
        .unwrap_or_else(|e| panic!("{}: {}", e.code, e.message));
    let ir = emit(&company_mod, false, DropPlanMode::Static);
    for fn_name in ["count0", "count1"] {
        let hdr = format!("define internal fastcc i64 @tz.fn.Main.{fn_name}(");
        let start = ir.find(&hdr).expect(fn_name);
        let end = ir[start..].find("\n}\n").unwrap() + start + 3;
        let body = &ir[start..end];
        let frees = body.matches("@tz.free(").count();
        assert!(frees <= 8, "{fn_name} had {frees} @tz.free calls:\n{body}");
        assert!(
            body.contains("@\"tz.drop.val."),
            "{fn_name} should call outlined drop helper:\n{body}"
        );
    }
    assert!(
        !ir.contains("@\"tz.drop.val.Main.Tag\""),
        "Tag (weight 2) must stay inline"
    );
    assert!(
        !ir.contains("@\"tz.drop.val.Main.Address\""),
        "Address (weight 7) must stay inline"
    );
    assert!(
        ir.contains("@\"tz.drop.val.Main.Person\""),
        "Person (weight 18) must be outlined"
    );

    // Execute populated drop with Alloc balance check on native (-O0, -O3, fast) and wasm32.
    for (target, optimization, backend) in [
        (Target::Native, 0, Backend::Llvm),
        (Target::Native, 3, Backend::Llvm),
        (Target::Native, 0, Backend::Fast),
        (Target::Wasm32, 0, Backend::Llvm),
        (Target::Wasm32, 3, Backend::Llvm),
    ] {
        let report = run_tests(
            &company_mod,
            &TestOptions {
                target,
                optimization,
                backend,
                ..Default::default()
            },
        )
        .unwrap_or_else(|e| panic!("{target:?} -O{optimization} {backend:?}: {}", e.message));
        assert_eq!(report.results.len(), 1);
        assert!(
            report.results[0].failure.is_none(),
            "{target:?} -O{optimization} {backend:?}: {:?}",
            report.results[0]
        );
    }

    // 1b. Outlined clone helper (`@"tz.clone.val.*"`) with Alloc balance check (Edition 2026 implicit copy).
    let clone_src = r#"
record CopyTag { key: string, value: string }
record CopyAddr { street: string, city: string, tags: [CopyTag], notes: [string] }
record CopyPerson { name: string, home: CopyAddr, work: CopyAddr, tags: [CopyTag] }

def make_copy_addr :: i64 -> CopyAddr = \i ->
    CopyAddr { street: $"s{i}", city: $"c{i}", tags: [CopyTag { key: $"k{i}", value: $"v{i}" }], notes: [$"n{i}"] }
def make_copy_person :: i64 -> CopyPerson = \i ->
    CopyPerson { name: $"p{i}", home: make_copy_addr i, work: make_copy_addr (i + 1), tags: [CopyTag { key: $"k{i}", value: $"v{i}" }] }

@inline(never)
def use_person :: ref CopyPerson -> i64 = \p -> p.name.length + p.work.city.length
@inline(never)
def take_fn :: own (unit -> i64) -> i64 = \f -> f ()
@inline(never)
def clone_check :: i64 -> i64 = \i ->
    let p = make_copy_person i
    let f: unit -> i64 = \() -> use_person (ref p)
    take_fn f + take_fn f

test "pr85_heavy_clone_balance" =
    let before = Alloc.snapshot ()
    assert (clone_check 1 == 8)
    let delta = Alloc.since before
    assert (delta.allocs > 0 && delta.allocs == delta.frees)
"#;
    let clone_mod = analyze_with_edition(clone_src, Edition::E2028)
        .unwrap_or_else(|e| panic!("{}: {}", e.code, e.message));
    let clone_ir = emit(&clone_mod, false, DropPlanMode::Static);
    assert!(
        clone_ir.contains("@\"tz.clone.val.Main.CopyPerson\""),
        "CopyPerson (weight 18) clone must be outlined"
    );
    for (target, optimization) in [
        (Target::Native, 0),
        (Target::Native, 3),
        (Target::Wasm32, 3),
    ] {
        let report = run_tests(
            &clone_mod,
            &TestOptions {
                target,
                optimization,
                backend: Backend::Llvm,
                ..Default::default()
            },
        )
        .unwrap_or_else(|e| panic!("clone {target:?} -O{optimization}: {}", e.message));
        assert!(
            report.results[0].failure.is_none(),
            "clone {target:?} -O{optimization}: {:?}",
            report.results[0]
        );
    }

    // 2. Small types (`Tag` and `Address` alone) produce zero `@"tz.drop.val.*"` helpers.
    let small_src = r#"
record Tag { key: string, value: string }
record Address { street: string, city: string, tags: Vec<Tag>, notes: Vec<string> }
export def drop_small :: i64 -> i64 = \n ->
    let a = Address { street: $"s{n}", city: $"c{n}", tags: Vec.empty(), notes: Vec.empty() }
    a.street.length
"#;
    let small_mod = analyze_with_edition(small_src, Edition::E2028).unwrap();
    let small_ir = emit(&small_mod, false, DropPlanMode::Static);
    assert!(
        !small_ir.contains("@\"tz.drop.val."),
        "small types should remain inline"
    );

    // 3. Drop order of `Drop.drop` inside an outlined record AND deep recursive union field
    // (1,000,000 nodes) without stack overflow.
    let order_and_rec_src = r#"
record D {r} { id: i64, log: ref {r} Atomic<i64> }
instance Drop<D {r}> {
    fn drop d =
        let prev = Atomic.load d.log
        Atomic.store d.log (prev * 10 + d.id)
}
record Heavy {r} {
    x: D {r},
    y: Vec<D {r}>,
    s1: Vec<string>,
    s2: Vec<string>,
    s3: Vec<string>,
    s4: Vec<string>,
}
union Chain = Nil | Cons of i64 * Chain
record DeepHolder {
    chain: Chain,
    s1: Vec<string>,
    s2: Vec<string>,
    s3: Vec<string>,
    s4: Vec<string>,
    s5: Vec<string>,
}

@inline(never)
def drop_heavy :: i64 -> i64 = \_ ->
    let log = Atomic.create 0i64
    let mut ys: Vec<D> = Vec.empty()
    Vec.push (D { id: 2, log: ref log }) ys
    Vec.push (D { id: 3, log: ref log }) ys
    let _ = {
        let h = Heavy {
            x: D { id: 1, log: ref log },
            y: ys,
            s1: Vec.empty(),
            s2: Vec.empty(),
            s3: Vec.empty(),
            s4: Vec.empty(),
        };
        h.y.length
    }
    Atomic.load (ref log)

@inline(never)
def drop_deep :: i64 -> i64 = \n ->
    let mut chain = Nil
    for i in 0 ..< n do
        chain = Cons (i, chain)
    let holder = DeepHolder {
        chain: chain,
        s1: Vec.empty(),
        s2: Vec.empty(),
        s3: Vec.empty(),
        s4: Vec.empty(),
        s5: Vec.empty(),
    }
    holder.s1.length

test "pr85_drop_order_and_deep_recursive" =
    assert (drop_heavy 0 == 123)
    assert (drop_deep 1000000 == 0)
"#;
    let order_mod = analyze_with_edition(order_and_rec_src, Edition::E2028)
        .unwrap_or_else(|e| panic!("{}: {}", e.code, e.message));
    let order_ir = emit(&order_mod, false, DropPlanMode::Static);
    assert!(order_ir.contains("@\"tz.drop.val.Main.Heavy\""));
    assert!(order_ir.contains("@\"tz.drop.val.Main.DeepHolder\""));
    let report = run_tests(
        &order_mod,
        &TestOptions {
            target: Target::Native,
            optimization: 3,
            backend: Backend::Llvm,
            ..Default::default()
        },
    )
    .unwrap();
    assert!(
        report.results[0].failure.is_none(),
        "{:?}",
        report.results[0]
    );
}

#[test]
fn short_circuit_self_tail_matches_if_drop_plan_and_passes_audit() {
    for op in ["&&", "||"] {
        let walk_and = format!(
            "record Big {{ a: Vec<i64>, b: Vec<i64>, c: Vec<i64>, d: Vec<i64> }}\n\
             @inline(never)\n\
             def inspect_big :: ref Big -> i64 = \\x -> Vec.len (ref x.a) + Vec.len (ref x.b) + Vec.len (ref x.c) + Vec.len (ref x.d)\n\
             @inline(never)\n\
             def rec f :: own Big -> i64 -> bool = \\x n ->\n    \
                 if n <= 0 then inspect_big (ref x) > 0\n    \
                 else (inspect_big (ref x) > 0) {op} f x (n - 1)"
        );
        let walk_if = format!(
            "record Big {{ a: Vec<i64>, b: Vec<i64>, c: Vec<i64>, d: Vec<i64> }}\n\
             @inline(never)\n\
             def inspect_big :: ref Big -> i64 = \\x -> Vec.len (ref x.a) + Vec.len (ref x.b) + Vec.len (ref x.c) + Vec.len (ref x.d)\n\
             @inline(never)\n\
             def rec f :: own Big -> i64 -> bool = \\x n ->\n    \
                 if n <= 0 then inspect_big (ref x) > 0\n    \
                 else (if inspect_big (ref x) > 0 then {} else {})",
            if op == "&&" { "f x (n - 1)" } else { "true" },
            if op == "&&" { "false" } else { "f x (n - 1)" },
        );
        for wasm in [false, true] {
            let and_ir = body(&walk_and, wasm, DropPlanMode::Static);
            let if_ir = body(&walk_if, wasm, DropPlanMode::Static);
            assert_eq!(zeroes(&and_ir), 0, "walk {op} wasm={wasm}\n{and_ir}");
            assert_eq!(zeroes(&and_ir), zeroes(&if_ir), "walk {op} wasm={wasm}");
            assert_eq!(frees(&and_ir), frees(&if_ir), "walk {op} wasm={wasm}");
        }

        let check_and = format!(
            "union Node = Empty | Cons of i64 * Node\n\
             @inline(never)\n\
             def peek :: ref Node -> i64 = \\xs -> match xs with | Empty -> 0 | Cons (v, _) -> v\n\
             @inline(never)\n\
             def consume :: own Node -> i64 = \\xs -> match xs with | Empty -> 0 | Cons (v, _) -> v\n\
             @inline(never)\n\
             def rec f :: own Node -> i64 -> bool = \\xs n ->\n    \
                 if n <= 0 then peek (ref xs) >= 0\n    \
                 else (consume xs >= 0) {op} f (Cons (n, Empty)) (n - 1)"
        );
        let check_if = format!(
            "union Node = Empty | Cons of i64 * Node\n\
             @inline(never)\n\
             def peek :: ref Node -> i64 = \\xs -> match xs with | Empty -> 0 | Cons (v, _) -> v\n\
             @inline(never)\n\
             def consume :: own Node -> i64 = \\xs -> match xs with | Empty -> 0 | Cons (v, _) -> v\n\
             @inline(never)\n\
             def rec f :: own Node -> i64 -> bool = \\xs n ->\n    \
                 if n <= 0 then peek (ref xs) >= 0\n    \
                 else (if consume xs >= 0 then {} else {})",
            if op == "&&" {
                "f (Cons (n, Empty)) (n - 1)"
            } else {
                "true"
            },
            if op == "&&" {
                "false"
            } else {
                "f (Cons (n, Empty)) (n - 1)"
            },
        );
        for wasm in [false, true] {
            let and_ir = body(&check_and, wasm, DropPlanMode::Static);
            let if_ir = body(&check_if, wasm, DropPlanMode::Static);
            let drops = |ir: &str| ir.matches("@\"tz.drop.rec.Main.Node\"").count();
            assert_eq!(
                drops(&and_ir),
                drops(&if_ir),
                "check {op} wasm={wasm}\n{and_ir}\n---\n{if_ir}"
            );
            assert_eq!(
                zeroes(&and_ir),
                zeroes(&if_ir),
                "check {op} wasm={wasm}\n{and_ir}\n---\n{if_ir}"
            );
        }
    }

    let root = Scratch::new("pr74-short-circuit-audit");
    std::fs::write(
        root.0.join("Main.tz"),
        r#"record Big { a: Vec<i64>, b: Vec<i64>, c: Vec<i64>, d: Vec<i64> }
union Node = Empty | Cons of i64 * Node

@inline(never)
def inspect_big :: ref Big -> i64
fn inspect_big x = Vec.len (ref x.a) + Vec.len (ref x.b) + Vec.len (ref x.c) + Vec.len (ref x.d)

@inline(never)
def rec walk_and :: own Big -> i64 -> bool
fn rec walk_and x n =
    if n <= 0 then inspect_big (ref x) > 0
    else (inspect_big (ref x) > 0) && walk_and x (n - 1)

@inline(never)
def rec walk_or :: own Big -> i64 -> bool
fn rec walk_or x n =
    if n <= 0 then inspect_big (ref x) == 0
    else (inspect_big (ref x) == 0) || walk_or x (n - 1)

@inline(never)
def peek :: ref Node -> i64
fn peek xs =
    match xs with
    | Empty -> 0
    | Cons (v, _) -> v

@inline(never)
def consume :: own Node -> i64
fn consume xs =
    match xs with
    | Empty -> 0
    | Cons (v, _) -> v

@inline(never)
def rec check_and :: own Node -> i64 -> bool
fn rec check_and xs n =
    if n <= 0 then peek (ref xs) >= 0
    else (consume xs >= 0) && check_and (Cons (n, Empty)) (n - 1)

@inline(never)
def rec check_or :: own Node -> i64 -> bool
fn rec check_or xs n =
    if n <= 0 then peek (ref xs) < 0
    else (consume xs < 0) || check_or (Cons (n, Empty)) (n - 1)

def make_big :: i64 -> Big
fn make_big k =
    Big { a: Vec.push_owned k (Vec.empty()), b: Vec.push_owned k (Vec.empty()), c: Vec.empty(), d: Vec.empty() }

def empty_big :: unit -> Big
fn empty_big _ =
    Big { a: Vec.empty(), b: Vec.empty(), c: Vec.empty(), d: Vec.empty() }

test "walk short circuit paths" =
    Test.is_true (walk_and (make_big 1) 5)
    Test.is_true (!(walk_and (empty_big ()) 5))
    Test.is_true (!(walk_or (make_big 1) 5))
    Test.is_true (walk_or (empty_big ()) 5)

test "check short circuit paths" =
    Test.is_true (check_and (Cons (7, Empty)) 5)
    Test.is_true (!(check_and (Cons (-1, Empty)) 5))
    Test.is_true (!(check_or (Cons (7, Empty)) 5))
    Test.is_true (check_or (Cons (-1, Empty)) 5)
"#,
    )
    .unwrap();
    for mode in MODES {
        for target in ["native", "wasm32"] {
            for level in ["-O0", "-O3"] {
                let output = Command::new(env!("CARGO_BIN_EXE_tsuzuri"))
                    .args(["test", level, "--target", target])
                    .arg(&root.0)
                    .env("TSUZURI_CACHE_DIR", root.0.join("cache"))
                    .env("TSUZURI_DROP_PLAN", mode.name())
                    .output()
                    .unwrap();
                let stdout = String::from_utf8_lossy(&output.stdout);
                assert!(
                    output.status.success() && stdout.contains("2 passed; 0 failed"),
                    "{mode:?} {target} {level}\n{stdout}\n{}",
                    String::from_utf8_lossy(&output.stderr)
                );
            }
        }
    }
}
