//! PM09: stack frames of literals, string buffers and closure environments (lifetime markers on literals, per-function budget).

use tsuzuri::{analyze, llvm};

fn emit(source: &str, wasm: bool) -> String {
    let module = analyze(source).unwrap_or_else(|error| panic!("{source}\n{error:?}"));
    let first = llvm::emit_target(&module, llvm::Entry::Library, wasm).unwrap();
    assert_eq!(
        first,
        llvm::emit_target(&module, llvm::Entry::Library, wasm).unwrap()
    );
    first
}

fn body_of<'a>(ir: &'a str, name: &str) -> &'a str {
    let needle = format!("@tz.fn.Main.{name}(");
    let def_start = ir
        .lines()
        .scan(0usize, |offset, line| {
            let start = *offset;
            *offset += line.len() + 1;
            Some((start, line))
        })
        .find_map(|(start, line)| {
            (line.starts_with("define ") && line.contains(&needle)).then_some(start)
        })
        .unwrap_or_else(|| panic!("missing definition of {name}"));
    ir[def_start..]
        .split_once(&needle)
        .unwrap()
        .1
        .split("\n}")
        .next()
        .unwrap()
}

fn function_ir(source: &str, name: &str) -> String {
    body_of(&emit(source, false), name).to_owned()
}

/// The names of the allocas of type `ty` in `body`, in order.
fn allocas(body: &str, ty: &str) -> Vec<String> {
    body.lines()
        .filter_map(|line| {
            let (name, rest) = line.trim().split_once(" = alloca ")?;
            (rest == format!("{ty}, align 16")).then(|| name.to_owned())
        })
        .collect()
}

/// The lines of block `label` up to the next label, the label excluded.
fn block<'a>(body: &'a str, label: &str) -> Vec<&'a str> {
    body.lines()
        .skip_while(|line| *line != format!("{label}:"))
        .skip(1)
        .take_while(|line| line.starts_with(' ') || !line.ends_with(':'))
        .collect()
}

fn marker(kind: &str, bytes: usize, address: &str) -> String {
    format!("  call void @llvm.lifetime.{kind}.p0(i64 {bytes}, ptr {address})")
}

/// The labels `(yes, no)` of the branch on the test of the frame at `address`, whose value still
/// holds the frame when the test is true.
fn frame_test(body: &str, address: &str) -> (String, String) {
    let lines: Vec<_> = body.lines().collect();
    let test = lines
        .iter()
        .position(|line| line.contains("icmp eq ptr") && line.ends_with(&format!(", {address}")))
        .unwrap_or_else(|| panic!("no frame test of {address}\n{body}"));
    let branch = lines[test..]
        .iter()
        .find(|line| line.trim_start().starts_with("br i1"))
        .unwrap();
    let labels: Vec<_> = branch
        .split("label %")
        .skip(1)
        .map(|label| label.trim_end_matches([',', ' ']).to_owned())
        .collect();
    (labels[0].clone(), labels[1].clone())
}

/// Checks the start and the end of the frame at `address`: one start, which is the first line of the
/// body that uses the frame, and one end, in the branch of its test that holds the frame (and not in
/// the branch that frees the value).
fn assert_bracketed(body: &str, address: &str, bytes: usize) {
    let start = marker("start", bytes, address);
    let end = marker("end", bytes, address);
    let lines: Vec<_> = body.lines().collect();
    assert_eq!(
        lines.iter().filter(|line| **line == start).count(),
        1,
        "{body}"
    );
    assert_eq!(
        lines.iter().filter(|line| **line == end).count(),
        1,
        "{body}"
    );
    let body_start = lines
        .iter()
        .position(|line| *line == "loop:")
        .or_else(|| {
            lines
                .iter()
                .position(|line| line.starts_with("  ") && !line.contains(" = alloca "))
        })
        .unwrap();
    let first_use = lines[body_start..]
        .iter()
        .find(|line| line.contains(&format!("ptr {address}")))
        .unwrap();
    assert_eq!(
        *first_use, start,
        "the lifetime starts before the first use\n{body}"
    );
    let (yes, no) = frame_test(body, address);
    assert!(block(body, &yes).contains(&end.as_str()), "{body}");
    assert!(
        !block(body, &no)
            .iter()
            .any(|line| line.contains("lifetime")),
        "{body}"
    );
}

const TOTAL: &str = "def total :: i64 -> i64
fn total n = {
    let a = [|n, n + 1, n + 2|];
    let b = List.len a;
    let c = [|b, b, b, b|];
    List.len c + b
}";

#[test]
fn brackets_binding_literals_with_lifetime_markers() {
    let body = function_ir(TOTAL, "total");
    // A chunk of `i64` is a 24-byte header, then 8 bytes for each slot.
    for (ty, bytes) in [
        ("{ ptr, i64, i64, [3 x i64] }", 24 + 3 * 8),
        ("{ ptr, i64, i64, [4 x i64] }", 24 + 4 * 8),
    ] {
        let found = allocas(&body, ty);
        assert_eq!(found.len(), 1, "{body}");
        assert_bracketed(&body, &found[0], bytes);
    }
    assert_eq!(body.matches("@llvm.lifetime.").count(), 4, "{body}");
}

#[test]
fn brackets_temporary_literals_and_loop_literals() {
    // The two literals of the branches are never alive together: one pair of markers each.
    let body = function_ir(
        "def f :: i64 -> i64
         fn f n =
             if n > 0 then
                 let a = [|n, n, n, n|]
                 List.len a + n
             else
                 let b = [|1, 2, 3, n|]
                 List.len b - n",
        "f",
    );
    let found = allocas(&body, "{ ptr, i64, i64, [4 x i64] }");
    assert_eq!(found.len(), 2, "{body}");
    for address in &found {
        assert_bracketed(&body, address, 24 + 4 * 8);
    }
    assert_eq!(body.matches("@llvm.lifetime.").count(), 4, "{body}");
    // A temporary operand has a frame too: the iterated literal.
    let body = function_ir(
        "def f :: i64 -> i64
         fn f n = {
             let mut total = 0;
             for v in [|n, 2, 3|] do total = total + v;
             total
         }",
        "f",
    );
    let found = allocas(&body, "{ ptr, i64, i64, [3 x i64] }");
    assert_eq!(found.len(), 1, "{body}");
    assert_bracketed(&body, &found[0], 24 + 3 * 8);
    // A literal in a loop keeps its storage in the entry block; each iteration has its own pair.
    let body = function_ir(
        "def rec count :: i64 -> i64 -> i64
         fn rec count n acc =
             if n == 0 then acc
             else
                 let xs = [|n, n, n|]
                 count (n - 1) (acc + List.len xs)",
        "count",
    );
    let (entry, rest) = body.split_once("\nloop:\n").unwrap();
    let found = allocas(entry, "{ ptr, i64, i64, [3 x i64] }");
    assert_eq!(found.len(), 1, "{body}");
    assert!(!rest.contains("alloca"), "{body}");
    assert_bracketed(&body, &found[0], 24 + 3 * 8);
    assert!(rest.contains("br label %loop"), "{body}");
}

#[test]
fn leaves_the_frames_that_one_value_may_hold_without_markers() {
    // A frame test compares the address of a value with the address of each frame, and LLVM gives
    // two allocas whose lifetimes are disjoint one slot: the test of the first frame would pass for a
    // value in the second. So the frames of the arms of an `if` or a `match`, and the frames of a
    // mutable binding, whose value an assignment drops early, have no markers.
    for (source, ty, count) in [
        (
            "def f :: i64 -> i64
             fn f n = {
                 let a = if n > 0 then [|n, n|] else [|1, 2|];
                 List.len a
             }",
            "{ ptr, i64, i64, [2 x i64] }",
            2,
        ),
        (
            "def f :: i64 -> i64
             fn f n = {
                 let a = match n with | 0 -> [|n, n|] | 1 -> [|1, 2|] | _ -> [|3, n|];
                 List.len a
             }",
            "{ ptr, i64, i64, [2 x i64] }",
            3,
        ),
        (
            "def f :: i64 -> i64
             fn f n = {
                 let mut a = [|n, n|];
                 a = [|1, n|];
                 List.len a
             }",
            "{ ptr, i64, i64, [2 x i64] }",
            1,
        ),
        (
            "def f :: i64 -> i64
             fn f n = {
                 let a = if n > 0 then [n, n] else [1, 2];
                 a.length
             }",
            "[2 x i64]",
            2,
        ),
    ] {
        let body = function_ir(source, "f");
        assert_eq!(allocas(&body, ty).len(), count, "{body}");
        assert!(!body.contains("@llvm.lifetime."), "{body}");
    }
    // The count of such frames returns to zero afterwards: the binding after them has its markers.
    let body = function_ir(
        "def f :: i64 -> i64
         fn f n = {
             let mut a = [|n, n|];
             a = [|1, n|];
             let b = if n > 0 then [|n, n|] else [|1, 2|];
             let c = [|n, n, n|];
             List.len a + List.len b + List.len c
         }",
        "f",
    );
    let found = allocas(&body, "{ ptr, i64, i64, [3 x i64] }");
    assert_eq!(found.len(), 1, "{body}");
    assert_bracketed(&body, &found[0], 24 + 3 * 8);
    assert_eq!(body.matches("@llvm.lifetime.").count(), 2, "{body}");
    // The one arm of a `match` is the one frame of its value.
    let body = function_ir(
        "def f :: i64 -> i64
         fn f n = {
             let a = match (n, n) with | (x, y) -> [|x, y|];
             List.len a
         }",
        "f",
    );
    let found = allocas(&body, "{ ptr, i64, i64, [2 x i64] }");
    assert_eq!(found.len(), 1, "{body}");
    assert_bracketed(&body, &found[0], 24 + 2 * 8);
}

#[test]
fn keeps_the_markers_of_locals_that_an_if_chooses_between() {
    // Both locals start before the `if` and neither ends before it, so LLVM keeps them apart.
    let body = function_ir(
        "def f :: i64 -> i64
         fn f n = {
             let a = [|n, n|];
             let b = [|1, n|];
             let c = if n > 0 then a else b;
             List.len c
         }",
        "f",
    );
    let found = allocas(&body, "{ ptr, i64, i64, [2 x i64] }");
    assert_eq!(found.len(), 2, "{body}");
    for address in &found {
        assert_eq!(
            body.matches(&marker("start", 24 + 2 * 8, address)).count(),
            1,
            "{body}"
        );
    }
}

#[test]
fn leaves_the_frames_of_simd_vectors_without_markers() {
    // `layout_bound` gives a vector the portable alignment of at most 8, where wasm32 aligns a
    // 16-byte vector to 16: the alloca of `[1 x <4 x i32>]` is 48 bytes and its marker would say 40.
    // No frame that holds a vector, itself or in a record, has markers, on either target.
    for wasm in [false, true] {
        let ir = emit(
            "record Masked { small: i8, mask: mask32x4, vector: i32x4 }
             def vector_list :: i64 -> i64
             fn vector_list n = { let v: i32x4 = Simd.splat (n as i32); let xs = [|v|]; List.len xs }
             def vector_array :: i64 -> i64
             fn vector_array n = { let v: i32x4 = Simd.splat (n as i32); let xs = [v, v]; xs.length }
             def masked :: i64 -> i64
             fn masked n = {
                 let v: i32x4 = Simd.splat (n as i32);
                 let mask = Simd.eq v v;
                 let xs = [Masked { small: 1i8, mask: mask, vector: v }];
                 xs.length
             }
             def plain :: i64 -> i64
             fn plain n = { let xs = [|n, n|]; List.len xs }",
            wasm,
        );
        for (name, ty) in [
            ("vector_list", "{ ptr, i64, i64, [1 x <4 x i32>] }"),
            ("vector_array", "[2 x <4 x i32>]"),
            ("masked", "[1 x %tz.record.Main.Masked]"),
        ] {
            let body = body_of(&ir, name);
            assert_eq!(allocas(body, ty).len(), 1, "{body}");
            assert!(!body.contains("@llvm.lifetime."), "{body}");
        }
        // A literal without a vector in the same module has them.
        let plain = body_of(&ir, "plain");
        assert_eq!(plain.matches("@llvm.lifetime.").count(), 2, "{plain}");
    }
}

#[test]
fn leaves_buffers_and_environments_without_markers_and_skips_unsettled_layouts() {
    for wasm in [false, true] {
        let ir = emit(
            "def f :: string -> i64
             fn f a = { let joined = a + \"xyz\"; joined.length + joined[0] as i64 }
             def g :: i64 -> i64
             fn g n = { let a = n + 1; let b = n * 2; let add = \\i -> i + a + b; add 1 + add 2 }
             def wide :: i128 -> i64
             fn wide n = { let values = [|n, n + 1|]; List.len values }",
            wasm,
        );
        // PM37: buffers and environments use entry-block allocas within the 4,096 B budget on all
        // targets (including Windows) and carry no lifetime markers.
        let f = body_of(&ir, "f");
        assert_eq!(allocas(f, "[256 x i8]").len(), 1, "{f}");
        assert!(!f.contains("@llvm.lifetime."), "{f}");
        let g = body_of(&ir, "g");
        assert_eq!(allocas(g, "{ i64, i64 }").len(), 1, "{g}");
        assert!(!g.contains("@llvm.lifetime."), "{g}");
        // LLVM versions disagree about the alignment of an `i128`, so its list has no markers.
        let wide = body_of(&ir, "wide");
        assert_eq!(
            allocas(wide, "{ ptr, i64, i64, [2 x i128] }").len(),
            1,
            "{wide}"
        );
        assert!(!wide.contains("@llvm.lifetime."), "{wide}");
    }
}

#[test]
fn lifetime_markers_do_not_consume_trap_sites() {
    let module = analyze(TOTAL).unwrap();
    let sources = [tsuzuri::trap::TrapSource {
        path: "Main.tz",
        text: TOTAL,
    }];
    let markers = |ir: &str| -> Vec<String> {
        ir.lines()
            .filter(|line| line.contains("call void @llvm.lifetime."))
            .map(str::to_owned)
            .collect()
    };
    for wasm in [false, true] {
        let options = llvm::EmitOptions {
            entry: llvm::Entry::Library,
            wasm,
            debug_output: false,
            runtime_objects: false,
            wasm_simd128: false,
            allocator: llvm::Allocator::System,
            f16: llvm::F16Path::Soft,
        };
        let plain = llvm::emit_with_options(&module, options).unwrap();
        assert_eq!(markers(&plain).len(), 4);
        // The instrumentation leaves the markers as they are: no site, no context argument.
        let traced = llvm::emit_with_trap_info(&module, options, &sources).unwrap();
        assert_eq!(markers(&traced.ir), markers(&plain));
        assert!(!traced.ir.contains("!tz.site"));
        // With line tables the markers have no location, while the calls around them do. A debug
        // build keeps a slot for every binding (PB16), which numbers the frames differently.
        let debugged = llvm::emit_with_debug_info(&module, options, &sources, false, true).unwrap();
        let unnamed = |lines: Vec<String>| -> Vec<String> {
            lines
                .iter()
                .map(|line| {
                    let (marker, frame) = line.rsplit_once("ptr %v").unwrap();
                    assert!(frame.strip_suffix(')').unwrap().parse::<usize>().is_ok());
                    marker.to_owned()
                })
                .collect()
        };
        assert_eq!(unnamed(markers(&debugged.ir)), unnamed(markers(&plain)));
        assert!(
            debugged
                .ir
                .lines()
                .any(|line| line.contains("call void @tz.free(") && line.contains("!dbg")),
            "{}",
            debugged.ir
        );
    }
}

#[test]
fn declares_lifetime_intrinsics_once_with_runtime_ir() {
    // The numeric and the math runtime of a module declare the intrinsics too, and a module can declare each once.
    let frames = "let values = [|n, n + 1|]; List.len values";
    let half = "let half = (n as f16) + (n as f16)";
    for (what, body) in [
        ("no runtime", frames.to_owned()),
        ("numeric", format!("{half}; {frames} + (half as i64)")),
        ("math", format!("{frames} + (Math.sin (n as f64) as i64)")),
        (
            "numeric and math",
            format!("{half}; {frames} + (half as i64) + (Math.sin (n as f64) as i64)"),
        ),
    ] {
        let source = format!("def f :: i64 -> i64\nfn f n = {{ {body} }}");
        for wasm in [false, true] {
            let ir = emit(&source, wasm);
            assert!(ir.contains("call void @llvm.lifetime.start.p0("), "{what}");
            let names: Vec<_> = ir
                .lines()
                .filter(|line| line.starts_with("declare "))
                .map(|line| line.split_once('@').unwrap().1.split('(').next().unwrap())
                .collect();
            for kind in ["start", "end"] {
                let name = format!("llvm.lifetime.{kind}.p0");
                assert_eq!(
                    names.iter().filter(|declared| **declared == name).count(),
                    1,
                    "{what}, wasm {wasm}"
                );
            }
            let unique: std::collections::BTreeSet<_> = names.iter().collect();
            assert_eq!(names.len(), unique.len(), "{what}, wasm {wasm}: {names:?}");
        }
    }
}

fn list_literal(count: usize) -> String {
    let values: Vec<_> = (0..count).map(|value| format!("{value}il")).collect();
    format!("[|{}|]", values.join(", "))
}

/// The function `f` that binds each literal in turn and then adds their lengths.
fn bindings(literals: &[usize]) -> String {
    let mut body = String::new();
    for (index, count) in literals.iter().enumerate() {
        body.push_str(&format!("let l{index} = {}; ", list_literal(*count)));
    }
    let lengths: Vec<_> = (0..literals.len())
        .map(|index| format!("List.len l{index}"))
        .collect();
    format!(
        "def f :: i64 -> i64\nfn f n = {{ {body}{} + n }}",
        lengths.join(" + ")
    )
}

// A list literal counts 16 + 16 bytes for each `i64` element (a node of 16 bytes and the element
// rounded up to 16), so a literal of `n` elements counts 32 * n bytes.
#[test]
fn keeps_literals_on_the_stack_within_the_function_budget() {
    // 5 literals of 600 elements count 19,200 bytes each: the first three (57,600 bytes) fit in the
    // 65,536 bytes of a function, and a fourth would make 76,800.
    for wasm in [false, true] {
        let ir = emit(&bindings(&[600; 5]), wasm);
        let body = body_of(&ir, "f");
        assert_eq!(
            allocas(body, "{ ptr, i64, i64, [600 x i64] }").len(),
            3,
            "{body}"
        );
        // Each of the two other literals is a list that is built at once, one chunk on the heap.
        assert_eq!(body.matches("call ptr @tz.alloc(").count(), 2, "{body}");
    }
}

#[test]
fn budget_boundary_is_inclusive() {
    for wasm in [false, true] {
        // Two literals of 1,024 elements count 32,768 bytes each, which is the whole budget: both stay on
        // the stack, and a literal of one more element (32 bytes) does not.
        let ir = emit(&bindings(&[1024, 1024, 1]), wasm);
        let body = body_of(&ir, "f");
        assert_eq!(
            allocas(body, "{ ptr, i64, i64, [1024 x i64] }").len(),
            2,
            "{body}"
        );
        assert!(
            allocas(body, "{ ptr, i64, i64, [1 x i64] }").is_empty(),
            "{body}"
        );
        assert_eq!(body.matches("call ptr @tz.alloc(").count(), 1, "{body}");
        // One element more than the budget has room for (32,800 bytes after 32,768) goes to the heap.
        let ir = emit(&bindings(&[1024, 1025]), wasm);
        let body = body_of(&ir, "f");
        assert_eq!(
            allocas(body, "{ ptr, i64, i64, [1024 x i64] }").len(),
            1,
            "{body}"
        );
        assert!(
            allocas(body, "{ ptr, i64, i64, [1025 x i64] }").is_empty(),
            "{body}"
        );
        assert_eq!(body.matches("call ptr @tz.alloc(").count(), 1, "{body}");
    }
}

#[test]
fn literals_buffers_and_environments_share_the_function_budget() {
    let concatenation = |name: &str, suffix: &str| {
        format!("let {name} = (if n > 0 then \"ab\" else \"abc\") + \"{suffix}\"; ")
    };
    let lengths = ["j1", "j2", "j3"]
        .map(|name| format!("{name}.length"))
        .join(" + ");
    for wasm in [false, true] {
        // The buffers and the environments are heap values on a Windows host.
        if cfg!(windows) && !wasm {
            continue;
        }
        // Two literals of 1,016 elements count 65,024 bytes. Of three buffers of 256 bytes the first
        // two make 65,536 bytes, and the third does not fit.
        let literals = [1016, 1016]
            .iter()
            .enumerate()
            .map(|(index, count)| format!("let l{index} = {}; ", list_literal(*count)))
            .collect::<String>();
        let source = format!(
            "def f :: i64 -> i64\nfn f n = {{ {literals}{}{}{}List.len l0 + List.len l1 + {lengths} }}",
            concatenation("j1", "x"),
            concatenation("j2", "y"),
            concatenation("j3", "z"),
        );
        let ir = emit(&source, wasm);
        let body = body_of(&ir, "f");
        assert_eq!(
            allocas(body, "{ ptr, i64, i64, [1016 x i64] }").len(),
            2,
            "{body}"
        );
        assert_eq!(allocas(body, "[256 x i8]").len(), 2, "{body}");
        assert_eq!(body.matches(".concat_into(").count(), 2, "{body}");
        assert_eq!(body.matches(".concat(").count(), 1, "{body}");
        // The buffers come first here: 768 bytes, a literal of 32,512 (33,280 in all), and the second
        // literal would make 65,792.
        let source = format!(
            "def f :: i64 -> i64\nfn f n = {{ {}{}{}{literals}List.len l0 + List.len l1 + {lengths} }}",
            concatenation("j1", "x"),
            concatenation("j2", "y"),
            concatenation("j3", "z"),
        );
        let ir = emit(&source, wasm);
        let body = body_of(&ir, "f");
        assert_eq!(allocas(body, "[256 x i8]").len(), 3, "{body}");
        assert_eq!(
            allocas(body, "{ ptr, i64, i64, [1016 x i64] }").len(),
            1,
            "{body}"
        );
        assert_eq!(body.matches("call ptr @tz.alloc(").count(), 1, "{body}");
    }
}

#[test]
fn pr57_sret_and_owned_move_emit_paired_lifetime_markers() {
    let source = r#"
record Big {
    a: Vec<i64>,
    b: Vec<i64>,
    c: Vec<i64>,
    d: Vec<i64>,
    pad: [i64; 64],
    tag: i64
}

def make :: i64 -> Big
fn make n = Big { a: Vec.of_array [n], b: Vec.empty(), c: Vec.empty(), d: Vec.empty(), pad: FixedArray.init (\_ -> 0), tag: n }

def consume :: own Big -> i64
fn consume x = x.tag + Vec.len (ref x.a)

def caller :: i64 -> i64
fn caller n =
    consume (make n) + consume (make (n + 1))
"#;
    for wasm in [false, true] {
        let ir = emit(source, wasm);
        let body = body_of(&ir, "caller");
        let starts = body
            .matches("call void @llvm.lifetime.start.p0(i64 -1, ptr ")
            .count();
        let ends = body
            .matches("call void @llvm.lifetime.end.p0(i64 -1, ptr ")
            .count();
        assert!(
            starts >= 2,
            "wasm={wasm} expected >= 2 lifetime.start markers:\n{body}"
        );
        assert_eq!(
            starts, ends,
            "wasm={wasm} unmatched lifetime markers:\n{body}"
        );
    }
}

/// PR64: a temporary that a call gives back in place, and the storage that a caller makes for a part
/// of a result, begin their lifetime where the callee first writes them, and end it where the value
/// goes to its owner. A value that a local owns keeps its slot, which no marker ends.
#[test]
fn pr64_slots_of_values_that_come_back_in_place_have_paired_lifetime_markers() {
    let source = r#"
record Big {
    a: Vec<i64>,
    b: Vec<i64>,
    c: Vec<i64>,
    d: Vec<i64>,
    pad: [i64; 64],
    tag: i64
}

def make :: i64 -> Big
fn make n = Big { a: Vec.of_array [n], b: Vec.empty(), c: Vec.empty(), d: Vec.empty(), pad: FixedArray.init (\_ -> 0), tag: n }

def bump :: own Big -> own i64 -> Big
fn bump x k = { x with tag = x.tag + k }

def parts :: own Big -> (Big * i64 * Big)
fn parts x =
    let t = x.tag
    (x, t, make 3)

def consume :: own Big -> i64
fn consume x = x.tag + Vec.len (ref x.a)

def caller :: i64 -> i64
fn caller n =
    let (a, k, b) = parts (bump (make n) 1)
    consume a + k + consume b + consume (bump (make (n + 1)) 2)
"#;
    for wasm in [false, true] {
        let ir = emit(source, wasm);
        let body = body_of(&ir, "caller");
        let markers = |which: &str| -> Vec<&str> {
            body.lines()
                .filter_map(|line| {
                    let line = line.trim();
                    line.strip_prefix(&format!("call void @llvm.lifetime.{which}.p0(i64 -1, ptr "))
                        .and_then(|rest| rest.strip_suffix(')'))
                })
                .collect()
        };
        let (starts, ends) = (markers("start"), markers("end"));
        // The slots of `a` and `b`, which `consume` takes over, have a start but no end; the temporary
        // `bump (make (n + 1)) 2` has both, around its call.
        assert!(starts.len() >= 3, "wasm={wasm}\n{body}");
        assert_eq!(ends.len(), 1, "wasm={wasm}\n{body}");
        assert!(starts.contains(&ends[0]), "wasm={wasm}\n{body}");
        let temporary = ends[0];
        let at = |text: &str| body.find(text).unwrap_or_else(|| panic!("{text}\n{body}"));
        let start = at(&format!(
            "call void @llvm.lifetime.start.p0(i64 -1, ptr {temporary})"
        ));
        let end = at(&format!(
            "call void @llvm.lifetime.end.p0(i64 -1, ptr {temporary})"
        ));
        let bumped = at(&format!("@tz.fn.Main.bump(ptr {temporary}, i64 2)"));
        let consumed = at(&format!("@tz.fn.Main.consume(ptr {temporary})"));
        assert!(
            start < bumped && bumped < consumed && consumed < end,
            "{body}"
        );
    }
}

/// Checks that every `alloca` in `body` sits inside `entry:` before the first non-entry block.
fn assert_all_allocas_in_entry(body: &str, label: &str) {
    let split_at = body.match_indices('\n').map(|(i, _)| i + 1).find(|&i| {
        !body[i..].starts_with("entry:")
            && body[i..]
                .lines()
                .next()
                .is_some_and(|l| l.ends_with(':') && !l.starts_with(' '))
    });
    if let Some(at) = split_at {
        let (_, rest) = body.split_at(at);
        assert!(
            !rest.contains(" = alloca "),
            "{label}: found non-entry alloca:\n{body}"
        );
    }
}

#[test]
fn pm37_transitive_nested_non_escaping_closures_emit_zero_allocs() {
    let source = r#"
def nested_move :: i64 -> i64 -> i64 -> i64
fn nested_move a b c = {
    let inner = \x -> x + a + b;
    let outer = \y -> inner y + c;
    outer 1 + outer 2
}

def nested_three :: i64 -> i64 -> i64 -> i64 -> i64
fn nested_three a b c d = {
    let f1 = \x -> x + a + b;
    let f2 = \y -> f1 y + c;
    let f3 = \z -> f2 z + d;
    f3 1 + f3 2
}

def nested_multi_use :: i64 -> i64 -> i64 -> i64
fn nested_multi_use a b c = {
    let inner = \x -> x + a + b;
    let outer = \y -> inner y + c;
    inner 1 + outer 2
}

def nested_escaping :: i64 -> i64 -> i64 -> (i64 -> i64)
fn nested_escaping a b c = {
    let inner = \x -> x + a + b;
    let outer = \y -> inner y + c;
    outer
}
"#;
    for wasm in [false, true] {
        let ir = emit(source, wasm);
        for name in ["nested_move", "nested_three", "nested_multi_use"] {
            let body = body_of(&ir, name);
            assert!(
                !body.contains("@tz.alloc("),
                "wasm={wasm} {name} should emit zero @tz.alloc:\n{body}"
            );
            assert_all_allocas_in_entry(body, name);
        }
        let escaped = body_of(&ir, "nested_escaping");
        assert!(
            escaped.contains("@tz.alloc("),
            "wasm={wasm} nested_escaping must allocate on heap:\n{escaped}"
        );
    }
}

#[test]
fn pm37_recursive_local_closures_and_musttail_emit_zero_allocs() {
    let source = r#"
def rec self_tail_cb :: i64 -> i64 -> i64
fn rec self_tail_cb n acc =
    if n <= 0 then acc
    else
        let add = \x -> x + n + acc
        self_tail_cb (n - 1) (add 1)

def rec even_cb :: i64 -> i64 -> i64
def and odd_cb :: i64 -> i64 -> i64
fn rec even_cb n acc =
    if n <= 0 then acc
    else
        let f = \x -> x + n + acc
        odd_cb (n - 1) (f 1)
and odd_cb n acc =
    if n <= 0 then acc
    else
        let g = \x -> x + n - acc
        even_cb (n - 1) (g 2)

def rec pass_to_rec :: i64 -> (i64 -> i64) -> i64
fn rec pass_to_rec n cb =
    if n <= 0 then cb 0
    else
        let a = n + 1
        let b = n * 2
        let next = \x -> x + a + b
        pass_to_rec (n - 1) next
"#;
    for wasm in [false, true] {
        let ir = emit(source, wasm);
        let tail = body_of(&ir, "self_tail_cb");
        assert!(
            !tail.contains("@tz.alloc("),
            "wasm={wasm} self_tail_cb:\n{tail}"
        );
        assert!(tail.contains("br label %loop"), "wasm={wasm}:\n{tail}");
        assert_all_allocas_in_entry(tail, "self_tail_cb");

        for name in ["even_cb", "odd_cb"] {
            let body = body_of(&ir, name);
            assert!(!body.contains("@tz.alloc("), "wasm={wasm} {name}:\n{body}");
            assert_all_allocas_in_entry(body, name);
            if !wasm {
                assert!(
                    body.contains("musttail call fastcc "),
                    "{name} must preserve musttail:\n{body}"
                );
            }
        }

        let passed = body_of(&ir, "pass_to_rec");
        assert!(
            passed.contains("@tz.alloc("),
            "wasm={wasm} pass_to_rec must keep heap env for UAR safety:\n{passed}"
        );
    }
}

#[test]
fn pm37_win64_stack_environments_respect_4096_byte_entry_budget() {
    use tsuzuri::target::{Platform, PlatformScope, Triple};

    let _win = PlatformScope::enter(Platform::new(Some(Triple::X86_64WindowsMsvc)));

    let mut budget_source = String::from(
        "def win_closure :: i64 -> i64 -> i64
         fn win_closure a b = {
             let inner = \\x -> x + a + b;
             let outer = \\y -> inner y + a;
             outer 1 + outer 2
         }
         def win_budget :: i64 -> i64
         fn win_budget n = {\n",
    );
    for i in 0..17 {
        budget_source.push_str(&format!(
            "    let s{i} = (if n > 0 then \"ab\" else \"abc\") + \"x\";\n"
        ));
    }
    budget_source.push_str("    ");
    budget_source.push_str(
        &(0..17)
            .map(|i| format!("s{i}.length"))
            .collect::<Vec<_>>()
            .join(" + "),
    );
    budget_source.push_str("\n}\n");

    let ir = emit(&budget_source, false);
    let closure = body_of(&ir, "win_closure");
    assert!(
        !closure.contains("@tz.alloc("),
        "Win64 non-escaping nested closure must emit zero @tz.alloc:\n{closure}"
    );
    assert_all_allocas_in_entry(closure, "win_closure");

    let budget = body_of(&ir, "win_budget");
    assert_eq!(
        allocas(budget, "[256 x i8]").len(),
        16,
        "Win64 must promote at most 4,096 B (16 x 256 B) in entry block:\n{budget}"
    );
    assert_eq!(budget.matches(".concat_into(").count(), 16, "{budget}");
    assert_eq!(budget.matches(".concat(").count(), 1, "{budget}");
    assert_all_allocas_in_entry(budget, "win_budget");
}

#[test]
fn pm37_phase2_runtime_small_buffers_once_and_recursive_promotion() {
    use tsuzuri::driver::{Target, TestOptions, run_tests};

    let ir_source = r#"
def dyn_zero :: i64 -> i64
fn dyn_zero n = {
    let mut buf: [ubyte] = Array.zero_create n;
    if n > 0 then Array.write 0 7ubyte (ref mut buf) else ();
    buf.length
}

def dyn_init :: i64 -> i64
fn dyn_init n = {
    let xs = Array.init n (\i -> i * 2);
    if n > 0 then xs[n - 1] else 0
}

def rec rec_arr :: i64 -> i64 -> i64
fn rec rec_arr n acc =
    if n <= 0 then acc
    else
        let mut buf: [ubyte] = Array.zero_create 32
        Array.write 0 (n as ubyte) (ref mut buf)
        rec_arr (n - 1) (acc + buf[0] as i64)

def rec pass_arr :: i64 -> ref [ubyte] -> i64
fn rec pass_arr n prev =
    if n <= 0 then prev.length
    else
        let buf: [ubyte] = Array.zero_create 32
        pass_arr (n - 1) (ref buf)
"#;
    for wasm in [false, true] {
        let ir = emit(ir_source, wasm);

        let dyn_zero = body_of(&ir, "dyn_zero");
        assert_eq!(
            allocas(dyn_zero, "[512 x i8]").len(),
            1,
            "wasm={wasm} dyn_zero:\n{dyn_zero}"
        );
        assert!(
            dyn_zero.contains("icmp ule i64 ") && dyn_zero.contains(", 512"),
            "wasm={wasm} dyn_zero cap branch:\n{dyn_zero}"
        );
        assert_all_allocas_in_entry(dyn_zero, "dyn_zero");

        let dyn_init = body_of(&ir, "dyn_init");
        assert_eq!(
            allocas(dyn_init, "[64 x i64]").len(),
            1,
            "wasm={wasm} dyn_init:\n{dyn_init}"
        );
        assert_all_allocas_in_entry(dyn_init, "dyn_init");

        let rec_arr = body_of(&ir, "rec_arr");
        assert_eq!(
            allocas(rec_arr, "[32 x i8]").len(),
            1,
            "wasm={wasm} rec_arr:\n{rec_arr}"
        );
        assert!(
            !rec_arr.contains("@tz.alloc("),
            "wasm={wasm} rec_arr:\n{rec_arr}"
        );
        assert_all_allocas_in_entry(rec_arr, "rec_arr");

        let pass_arr = body_of(&ir, "pass_arr");
        assert!(
            allocas(pass_arr, "[32 x i8]").is_empty(),
            "wasm={wasm} pass_arr must not stack-promote buffer borrowed into recursive call:\n{pass_arr}"
        );
    }

    let runtime = r#"
record Tracked { value: i64, log: Arc<Atomic<i64>> }
instance Drop<Tracked> {
    fn drop item = {
        let _ = Atomic.fetch_add (Arc.get (ref item.log)) item.value;
        ()
    }
}

def dyn_zero_sum :: i64 -> i64
fn dyn_zero_sum n = {
    let mut buf: [ubyte] = Array.zero_create n;
    for i in 0 ..< n do
        Array.write i ((i % 251) as ubyte) (ref mut buf);
    let mut sum = 0i64;
    for i in 0 ..< n do
        sum = sum + buf[i] as i64;
    sum
}

def dyn_create_sum :: i64 -> i64 -> i64
fn dyn_create_sum n fill = {
    let mut xs = Array.create n fill;
    if n > 0 then Array.write 0 (fill + 1) (ref mut xs) else ();
    let mut sum = 0i64;
    for i in 0 ..< n do
        sum = sum + xs[i];
    sum
}

def dyn_init_sum :: i64 -> (i64 * i64)
fn dyn_init_sum n = {
    let start = Alloc.snapshot ();
    let xs = Array.init n (\i -> i + 1);
    let used = Alloc.since start;
    let mut sum = 0i64;
    for i in 0 ..< n do
        sum = sum + xs[i];
    (sum, used.allocs)
}

def dyn_tracked :: i64 -> Arc<Atomic<i64>> -> i64
fn dyn_tracked n log = {
    let log_ref = ref log;
    let xs = Array.init n (\i -> Tracked { value: i + 1, log: Arc.share log_ref });
    xs.length
}

def rec deep_tail_sum :: i64 -> i64 -> i64
fn rec deep_tail_sum n acc =
    if n <= 0 then acc
    else
        let add = \x -> x + (n % 7) + (acc % 3)
        let mut buf: [ubyte] = Array.zero_create 32
        Array.write 0 ((add 1) as ubyte) (ref mut buf)
        deep_tail_sum (n - 1) (acc + buf[0] as i64)

def rec even_sum :: i64 -> i64 -> i64
def and odd_sum :: i64 -> i64 -> i64
fn rec even_sum n acc =
    if n <= 0 then acc
    else
        let f = \x -> x + n + 1
        odd_sum (n - 1) (acc + f 2)
and odd_sum n acc =
    if n <= 0 then acc
    else
        let g = \x -> x + n + 2
        even_sum (n - 1) (acc + g 1)

test "runtime-sized zero_create below and above cap" =
    let s0 = Alloc.snapshot ()
    let z0 = dyn_zero_sum 0
    let z16 = dyn_zero_sum 16
    let z512 = dyn_zero_sum 512
    let small = Alloc.since s0
    let s1 = Alloc.snapshot ()
    let z513 = dyn_zero_sum 513
    let large = Alloc.since s1
    Test.is_true (small.allocs == 0 && small.frees == 0 && large.allocs == 1 && large.frees == 1 && z0 == 0 && z16 == 120 && z512 > 0 && z513 > z512)

test "runtime-sized create below and above cap" =
    let s0 = Alloc.snapshot ()
    let c64 = dyn_create_sum 64 5
    let small = Alloc.since s0
    let s1 = Alloc.snapshot ()
    let c65 = dyn_create_sum 65 5
    let large = Alloc.since s1
    Test.is_true (small.allocs == 0 && small.frees == 0 && large.allocs == 1 && large.frees == 1 && c64 == 64 * 5 + 1 && c65 == 65 * 5 + 1)

test "runtime-sized init below and above cap" =
    let s0 = Alloc.snapshot ()
    let (i64_sum, a64) = dyn_init_sum 64
    let small = Alloc.since s0
    let s1 = Alloc.snapshot ()
    let (i65, a65) = dyn_init_sum 65
    let large = Alloc.since s1
    Test.is_true (a64 == 0 && small.allocs == 0 && small.frees == 0 && a65 == 1 && large.allocs == 1 && large.frees == 1 && i64_sum == 64 * 65 / 2 && i65 == 65 * 66 / 2)

test "runtime-sized arrays with Drop elements drop once on both stack and heap paths" =
    let log = Arc.new (Atomic.create 0i64)
    let start = Alloc.snapshot ()
    let n1 = dyn_tracked 4 (Arc.share (ref log))
    let n2 = dyn_tracked 40 (Arc.share (ref log))
    let used = Alloc.since start
    let expected = 4 * 5 / 2 + 40 * 41 / 2
    Test.is_true (n1 == 4 && n2 == 40 && Atomic.load (Arc.get (ref log)) == expected && used.allocs == used.frees)

test "nested closures and deep recursion execute with zero heap allocations" =
    let s0 = Alloc.snapshot ()
    let a = 10i64
    let b = 20i64
    let c = 30i64
    let f1 = \x -> x + a + b
    let f2 = \y -> f1 y + c
    let nested = f2 1 + f2 2 + f1 3
    let deep = deep_tail_sum 20000 0
    let mutual = even_sum 1000 0
    let used = Alloc.since s0
    Test.is_true (used.allocs == 0 && used.frees == 0 && nested == 61 + 62 + 33 && deep > 0 && mutual > 0)
"#;
    let module = analyze(runtime).unwrap_or_else(|e| panic!("{}: {}", e.code, e.message));
    for target in [Target::Native, Target::Wasm32] {
        for optimization in [0, 3] {
            let report = run_tests(
                &module,
                &TestOptions {
                    target,
                    optimization,
                    allocator: tsuzuri::llvm::Allocator::Counting,
                    ..Default::default()
                },
            )
            .unwrap_or_else(|e| panic!("{target:?} -O{optimization}: {}: {}", e.code, e.message));
            assert_eq!(report.results.len(), 5);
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

    let neg_trap = r#"
def make_dyn :: i64 -> i64
fn make_dyn n = {
    let a: [ubyte] = Array.zero_create n;
    a.length
}

test "negative runtime length still traps with AllocationSize" =
    let r = Domain.run (\() -> make_dyn (-1))
    Test.is_true (Result.is_err (ref r))
"#;
    let trap_module = analyze(neg_trap).unwrap_or_else(|e| panic!("{}: {}", e.code, e.message));
    let trap_report = run_tests(
        &trap_module,
        &TestOptions {
            target: Target::Native,
            optimization: 3,
            ..Default::default()
        },
    )
    .unwrap();
    assert!(trap_report.results[0].failure.is_none());
}
