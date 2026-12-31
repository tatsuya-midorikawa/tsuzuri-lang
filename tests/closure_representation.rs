//! Function values (PM02): the shape of their IR and the size model behind the layout limit.
use std::collections::BTreeSet;
use tsuzuri::driver::{BuildOptions, Emit, OptLevel, Project, Target};
use tsuzuri::{analyze, analyze_modules, llvm};

use crate::common::{CODE, platform};

/// Four kinds of function values: a function used as a value, a capture that fits a pointer, an
/// environment on the heap, and a partial application.
const MIX: &str = "def inc :: i64 -> i64
fn inc x = x + 1

def add3 :: i64 -> i64 -> i64 -> i64
fn add3 a b c = a + b + c

export def closure_mix :: i64 -> i64
fn closure_mix seed =
    let prefix = \"abc\"
    let plain: i64 -> i64 = inc
    let immediate: i64 -> i64 = \\x -> x + seed
    let heap: i64 -> i64 = \\x -> x + prefix.length
    let partial: i64 -> i64 = add3 seed 2
    let functions = [plain, immediate, heap, partial]
    let copy = functions
    let mut total: i64 = 0
    for f in copy do total = total + f 10
    total + functions[1] 0
";

/// The IR of the `Mix` program for a native or a wasm32 target, emitted twice to see that it is
/// deterministic.
fn mix_ir(wasm: bool) -> String {
    let module = analyze_modules(&[("Mix.tz", MIX), ("Main.tz", "Mix.closure_mix 5")]).unwrap();
    let ir = llvm::emit_target(&module, llvm::Entry::Library, wasm).unwrap();
    assert_eq!(
        ir,
        llvm::emit_target(&module, llvm::Entry::Library, wasm).unwrap()
    );
    ir
}

/// The static descriptor `@tz.desc.<name>` with any Mach-O `section "__DATA_CONST,__const"`
/// suffix stripped (GA15), or `None`.
fn descriptor<'a>(ir: &'a str, name: &str) -> Option<&'a str> {
    let head = format!("@tz.desc.{name} = ");
    ir.lines().find(|line| line.starts_with(&head)).map(|line| {
        line.strip_suffix(", section \"__DATA_CONST,__const\"")
            .unwrap_or(line)
    })
}

/// The five fields of the static descriptor `@tz.desc.<name>`: the adapter, the entries that clone
/// and drop the environment, the entry that takes every remaining argument in one call and the
/// number of those arguments (PS05).
fn descriptor_fields<'a>(ir: &'a str, name: &str) -> [&'a str; 5] {
    let line = descriptor(ir, name).unwrap_or_else(|| panic!("{name}\n{ir}"));
    let fields: Vec<&str> = line
        .split_once(" constant %tz.closure.desc { ")
        .and_then(|(_, fields)| fields.strip_suffix(" }"))
        .unwrap_or_else(|| panic!("{line}"))
        .split(", ")
        .collect();
    fields.try_into().unwrap_or_else(|_| panic!("{line}"))
}

/// The suffixes of the names after `prefix` of the lines that `lines` selects.
fn names<'a>(
    ir: &'a str,
    lines: impl Fn(&str) -> bool,
    prefix: &str,
    end: &str,
) -> BTreeSet<&'a str> {
    ir.lines()
        .filter(|line| lines(line))
        .filter_map(|line| line.split(prefix).nth(1))
        .map(|rest| &rest[..rest.find(end).unwrap()])
        .collect()
}

/// A record with `count` function-valued fields.
fn handlers(count: usize) -> String {
    let fields = (0..count)
        .map(|index| format!("f{index}: i64 -> i64"))
        .collect::<Vec<_>>()
        .join(", ");
    format!("record Handlers {{ {fields} }}\nexport def probe :: i64 -> i64\nfn probe n = n\n")
}

/// The limit on an inline value (E1010) counts a function value as 32 bytes, an upper bound of the
/// size LLVM gives it. Shrinking the value does not lower the estimate: that would change which
/// programs are accepted (PM01 D4, PM02 P2-c), so 2,048 function values still fill the limit.
#[test]
fn the_layout_limit_counts_a_function_value_as_32_bytes() {
    analyze(&handlers(2048)).expect("2048 function values fit in 64 KiB");
    let error = analyze(&handlers(2049)).expect_err("one more does not");
    assert_eq!(error.code, "E1010", "{}", error.message);
}

#[test]
fn nested_fixed_arrays_of_function_values_count_the_same_estimate() {
    let table = |rows: usize| {
        format!(
            "record Tables {{ rows: [[i64 -> i64; 1024]; {rows}] }}\nexport def probe :: i64 -> i64\nfn probe n = n\n"
        )
    };
    analyze(&table(2)).expect("2 * 1024 * 32 bytes is exactly the limit");
    let error = analyze(&table(3)).expect_err("3 * 1024 * 32 bytes is over it");
    assert_eq!(error.code, "E1010", "{}", error.message);
}

/// Every adapter `@tz.apply.*` has one static descriptor, in its own block, and the descriptor
/// starts with it: the closure of each `(function, captures)` pair is built from it. The only other
/// `@tz.apply.*` is the entry that takes every remaining argument in one call (PS05): the descriptor
/// of a closure with 2 to 4 parameters left names it, with the number of those parameters.
#[test]
fn closure_descriptors_pair_with_apply_functions() {
    for wasm in [false, true] {
        let ir = mix_ir(wasm);
        let applies = names(
            &ir,
            |line| line.starts_with("define internal "),
            "@tz.apply.",
            "(",
        );
        let descriptors = names(
            &ir,
            |line| line.starts_with("@tz.desc."),
            "@tz.desc.",
            " = ",
        );
        assert!(!applies.is_empty());
        let mut entries = descriptors.clone();
        for name in &descriptors {
            let [code, _, _, whole, taken] = descriptor_fields(&ir, name);
            assert_eq!(code, format!("ptr @tz.apply.{name}"));
            match whole.strip_prefix("ptr @tz.apply.") {
                Some(entry) => {
                    assert!(["i32 2", "i32 3", "i32 4"].contains(&taken), "{name}");
                    assert!(entries.insert(entry), "{name}");
                }
                None => assert_eq!((whole, taken), ("ptr null", "i32 0"), "{name}"),
            }
        }
        assert_eq!(applies, entries, "wasm: {wasm}");
        // `add3` has 3 parameters: with no capture the entry takes all 3, with 1 capture the other
        // 2, and with 2 captures only the adapter is left. The index of an entry is the number of
        // parameters plus the number of captures, past the index of every adapter.
        for (count, entry) in [
            (0, ["ptr @tz.apply.Mix.add3.3", "i32 3"]),
            (1, ["ptr @tz.apply.Mix.add3.4", "i32 2"]),
            (2, ["ptr null", "i32 0"]),
        ] {
            let fields = descriptor_fields(&ir, &format!("Mix.add3.{count}"));
            assert_eq!(fields[3..], entry, "{count}");
        }
        let signature = |name: &str| {
            let head = format!("@tz.apply.{name}(");
            let line = ir
                .lines()
                .find(|line| line.starts_with("define internal ") && line.contains(&head))
                .unwrap_or_else(|| panic!("{name}"));
            line[line.find(&head).unwrap() + head.len()..line.find(')').unwrap()].to_owned()
        };
        assert_eq!(
            signature("Mix.add3.3"),
            "i64 %argument0, i64 %argument1, i64 %argument2, ptr %env, i1 %borrow"
        );
        let env_align = if wasm { 4 } else { 8 };
        let add3_1_env = if wasm {
            "ptr noundef nonnull align 4 %env"
        } else {
            "ptr %env"
        };
        assert_eq!(
            signature("Mix.add3.4"),
            format!("i64 %argument0, i64 %argument1, {add3_1_env}, i1 %borrow")
        );
        assert_eq!(
            signature("Mix.add3.2"),
            format!("i64 %argument, ptr noundef nonnull align {env_align} %env, i1 %borrow")
        );
        // A descriptor is a block of its own: the readers that split at blank lines find each
        // function at the start of a block.
        for block in ir.split("\n\n").filter(|block| block.contains("@tz.desc.")) {
            assert!(
                block.starts_with("@tz.desc.") || block.starts_with("define "),
                "{block}"
            );
            assert!(
                !block.starts_with("define ") || !block.contains("\n@tz.desc."),
                "{block}"
            );
        }
        assert!(ir.contains("%tz.closure.desc = type { ptr, ptr, ptr, ptr, i32 }\n"));
    }
}

/// A function value is a descriptor and an environment (PM02): it is built from `@tz.desc.*` and
/// its code is the first entry of the descriptor, which every reader loads right after taking the
/// descriptor out of the value. No instruction names a third or fourth field.
#[test]
fn closure_values_are_a_descriptor_and_an_environment() {
    for wasm in [false, true] {
        let ir = mix_ir(wasm);
        assert!(ir.contains("\n%tz.closure = type { ptr, ptr }\n"), "{ir}");
        let lines: Vec<&str> = ir.lines().collect();
        let (mut built, mut read) = (0, 0);
        for (position, line) in lines.iter().enumerate() {
            let line = line.trim();
            if line.contains("insertvalue %tz.closure ")
                || line.contains("extractvalue %tz.closure ")
            {
                let index: usize = line.rsplit(", ").next().unwrap().parse().unwrap();
                assert!(index < 2, "{line}");
            }
            if let Some((_, value)) =
                line.split_once("insertvalue %tz.closure zeroinitializer, ptr ")
            {
                let target = value.split(',').next().unwrap();
                let head = format!("{target} = internal unnamed_addr constant %tz.closure.desc ");
                assert!(ir.lines().any(|line| line.starts_with(&head)), "{line}");
                assert!(line.ends_with(", 0"), "{line}");
                built += 1;
            }
            if let Some((result, _)) = line.split_once(" = extractvalue %tz.closure ")
                && line.ends_with(", 0")
            {
                let next = lines[position + 1].trim();
                assert!(
                    next.ends_with(&format!(" = load ptr, ptr {result}"))
                        || next.contains(&format!(
                            " = getelementptr inbounds %tz.closure.desc, ptr {result}, i32 0, i32 "
                        )),
                    "{line}\n{next}"
                );
                read += 1;
            }
        }
        assert!(
            built > 0 && read > 0,
            "wasm: {wasm}: {built} built, {read} read"
        );
    }
}

/// A descriptor keeps its adapter alive, which takes away LLVM's bonus for inlining the last call of a
/// local function; so that a known closure still folds, native code inlines the adapter and the worker
/// of a lambda into the call (PM02). Specialized workers, tzroutine bodies, and ordinary functions are
/// left to LLVM, and so is every function on WebAssembly, where the attribute made programs 30 to 50 %
/// larger.
/// A worker that several calls name is left to LLVM too (`a_lambda_that_several_calls_name_...`).
#[test]
fn native_adapters_and_lambda_workers_inline_into_known_calls() {
    for wasm in [false, true] {
        let ir = mix_ir(wasm);
        let defined = |marker: &'static str| {
            ir.lines()
                .filter(move |line| line.starts_with("define internal ") && line.contains(marker))
                .collect::<Vec<_>>()
        };
        let adapters = defined("@tz.apply.");
        let lambdas = defined("@tz.fn.$lambda.");
        assert!(adapters.len() > 3 && lambdas.len() >= 2, "wasm: {wasm}");
        for line in adapters {
            assert_eq!(line.contains(" nounwind alwaysinline {"), !wasm, "{line}");
        }
        for line in lambdas {
            assert_eq!(line.contains(" alwaysinline"), !wasm, "{line}");
        }
        for line in defined("@tz.fn.Mix.") {
            assert!(!line.contains("alwaysinline"), "{line}");
        }
    }
}

/// What a descriptor names depends on the kind of closure, and on the target: a capture that
/// fits a pointer is stored in the environment slot itself, which a wasm32 `i64` does not.
#[test]
fn closure_descriptors_name_what_each_kind_of_closure_needs() {
    let native = mix_ir(false);
    let wasm = mix_ir(true);
    let expect = |ir: &str, name: &str, clone: &str, drop: &str| {
        let fields = descriptor_fields(ir, name);
        assert_eq!(
            fields[1..3],
            [format!("ptr {clone}"), format!("ptr {drop}")],
            "{name}"
        );
    };
    // A function used as a value owns nothing.
    expect(&native, "Mix.inc.0", "null", "null");
    expect(&wasm, "Mix.inc.0", "null", "null");
    // One captured `i64` is its own copy on a 64-bit target, which owns nothing, and a copy-only
    // heap environment on wasm32 (PS23 FP-C16 direct-free sentinel, no `@tz.env.drop.*`).
    expect(&native, "Mix.add3.1", "null", "null");
    expect(&wasm, "Mix.add3.1", "@tz.env.clone.Mix.add3.1", "@tz.free");
    assert!(!wasm.contains("@tz.env.drop.Mix.add3.1("));
    // Two `i64` captures are always a copy-only heap environment (direct `@tz.free`).
    for ir in [&native, &wasm] {
        expect(ir, "Mix.add3.2", "@tz.env.clone.Mix.add3.2", "@tz.free");
        assert!(!ir.contains("@tz.env.drop.Mix.add3.2("));
    }
    // A closure capturing a `string` (`Copy + Drop`) keeps its `@tz.env.drop.$lambda.*` entry.
    for ir in [&native, &wasm] {
        assert!(
            ir.contains("@tz.env.drop.$lambda."),
            "string capture must keep drop helper"
        );
    }
}

/// PS05: a call of the entry that takes every remaining argument leaves out the copy of the
/// environment that the adapter of the first argument makes for a borrowed function value. A
/// program that holds an `Arc` can count that copy, so in such a program a closure has no such
/// entry when its environment holds the `Arc`, or a function value, which may hold one. A closure
/// that holds an integer keeps the entry, and so does every closure of a program without such a
/// value.
#[test]
fn a_closure_that_holds_a_watched_value_has_no_whole_entry() {
    let plain = "def add :: i64 -> i64 -> i64 -> i64 = \\k x y -> k + x + y
def inc :: i64 -> i64 = \\x -> x + 1
def twice :: (i64 -> i64) -> i64 -> i64 -> i64 = \\g x y -> g x + g y
export def run :: i64 -> i64 = \\n ->
    let f = if n > 0 then add n else twice inc
    f 1 2
";
    let shared = "def count :: Arc<i64> -> i64 -> i64 -> i64 = \\cell x y ->
    x + y + Arc.strong_count (ref cell)
export def owners :: i64 -> i64 = \\n ->
    let f = if n > 0 then count (Arc.new n) else add n
    f 1 2
";
    let whole = |name: &str| [format!("ptr @tz.apply.Main.{name}.4"), "i32 2".to_owned()];
    let none = ["ptr null".to_owned(), "i32 0".to_owned()];
    for (source, entries) in [
        (
            plain.to_owned(),
            vec![("add", whole("add")), ("twice", whole("twice"))],
        ),
        (
            format!("{plain}{shared}"),
            vec![
                ("add", whole("add")),
                ("twice", none.clone()),
                ("count", none.clone()),
            ],
        ),
    ] {
        let module = analyze(&source).unwrap();
        for wasm in [false, true] {
            let ir = llvm::emit_target(&module, llvm::Entry::Library, wasm).unwrap();
            for (name, entry) in &entries {
                let fields = descriptor_fields(&ir, &format!("Main.{name}.1"));
                assert_eq!(fields[3..], entry[..], "{name} wasm={wasm}");
                assert_eq!(
                    ir.contains(&format!("@tz.apply.Main.{name}.4(")),
                    *entry != none,
                    "{name} wasm={wasm}"
                );
            }
        }
    }
}

/// The number of closures built with a capture stored in the environment slot itself, and with an
/// environment on the heap, in `ir`. A closure whose descriptor has no drop entry is left alone by
/// `@tz.closure.clone` and `@tz.closure.drop` (PM02 P2-b), so it must own nothing: the only ones
/// without a drop entry are a closure with no captures (its environment is null) and a capture
/// stored in the slot.
fn closures_built(ir: &str) -> (usize, usize) {
    let lines: Vec<&str> = ir.lines().collect();
    let (mut immediate, mut owned) = (0, 0);
    for (position, line) in lines.iter().enumerate() {
        let Some((_, target)) =
            line.split_once("insertvalue %tz.closure zeroinitializer, ptr @tz.desc.")
        else {
            continue;
        };
        let name = target.split(',').next().unwrap();
        let count: usize = name.rsplit('.').next().unwrap().parse().unwrap();
        let without_drop = descriptor_fields(ir, name)[2] == "ptr null";
        let environment = lines[position + 1]
            .split(", ptr ")
            .nth(1)
            .and_then(|rest| rest.split(',').next())
            .unwrap_or_else(|| panic!("{}", lines[position + 1]));
        if count == 0 {
            assert_eq!(environment, "null", "{line}");
            assert!(without_drop, "{name}");
            continue;
        }
        let made = lines[..position]
            .iter()
            .rev()
            .take_while(|line| !line.starts_with("define "))
            .find(|line| line.trim_start().starts_with(&format!("{environment} = ")))
            .unwrap_or_else(|| panic!("{environment} in {line}"));
        let stored_in_the_slot = made.contains(" = inttoptr ");
        assert_eq!(stored_in_the_slot, without_drop, "{name}: {made}");
        if without_drop {
            immediate += 1;
        } else {
            owned += 1;
        }
    }
    (immediate, owned)
}

#[test]
fn only_immediate_closures_have_an_environment_without_a_drop_entry() {
    for wasm in [false, true] {
        let (immediate, owned) = closures_built(&mix_ir(wasm));
        assert!(owned > 0, "wasm: {wasm}");
        // A 64-bit capture fits the environment slot of a native pointer, not of wasm32's.
        assert_eq!(immediate > 0, !wasm, "wasm: {wasm}");
    }
}

/// An option of a function value stores no tag (PM02): it is the function value, `None` is the zero
/// value, and the case is read from the descriptor, which only `None` leaves null. This holds on
/// every target, because a descriptor is static data and never at address 0.
#[test]
fn an_option_of_a_function_value_is_the_function_value() {
    let source = "export def optional :: i64 -> i64
fn optional n =
    let callback: Maybe<i64 -> i64> = if n > 0 then Maybe.Some (\\x -> x + n) else Maybe.None
    match callback with
    | Some f -> f 1
    | None -> -1
";
    let module = analyze(source).unwrap();
    for wasm in [false, true] {
        let ir = llvm::emit_target(&module, llvm::Entry::Library, wasm).unwrap();
        let body = ir
            .split("\n\n")
            .flat_map(|block| block.split("\n}\n"))
            .find(|block| block.contains("define internal fastcc i64 @tz.fn.Main.optional("))
            .unwrap();
        assert!(
            body.contains("phi %tz.closure [") && body.contains("[ zeroinitializer, %"),
            "wasm: {wasm}\n{body}"
        );
        assert!(
            body.contains(" = icmp eq ptr ") && body.contains(", null"),
            "{body}"
        );
        assert!(!body.contains("tz.union"), "{body}");
        assert!(
            !ir.contains("tz.union.Maybe.Maybe[fn["),
            "no union type of its own"
        );
    }
}

/// A tzroutine body is never cloned, and a function that borrows owned captures is not cloned
/// either: neither descriptor names a clone function, which does not exist.
#[test]
fn tzroutine_bodies_and_owned_captures_have_no_clone_entry() {
    let source = "extern def drop_log :: i64 -> unit
record Resource { id: i64, name: string }
instance Drop<Resource> { fn drop value = drop_log value.id }
def make :: i64 -> Resource = \\id -> Resource { id: id, name: \"r\" }
export def owned :: i64 -> i64
fn owned n =
    let held = make n
    let add = Owned.function (\\amount -> amount + held.id)
    tzroutine { drop_log (n + 1) }
    Owned.call (ref add) 1
";
    let module =
        analyze(source).unwrap_or_else(|error| panic!("{}: {}", error.code, error.message));
    for wasm in [false, true] {
        let ir = llvm::emit_target(&module, llvm::Entry::Library, wasm).unwrap();
        let (_, owned) = closures_built(&ir);
        assert!(owned > 0, "wasm: {wasm}");
        assert!(!ir.contains("@tz.env.clone.$once."), "{ir}");
        assert!(!ir.contains("@tz.env.clone.$lambda."), "{ir}");
        let mut seen = (false, false);
        for line in ir.lines().filter(|line| line.starts_with("@tz.desc.")) {
            let name = line["@tz.desc.".len()..].split(' ').next().unwrap();
            if name.starts_with("$once.") && !name.ends_with(".0") {
                seen.0 = true;
                assert!(
                    line.contains(", ptr null, ptr @tz.env.drop.$once."),
                    "{line}"
                );
            }
            if name.starts_with("$lambda.") && line.contains("@tz.env.drop.") {
                seen.1 = true;
                assert!(
                    line.contains(", ptr null, ptr @tz.env.drop.$lambda."),
                    "{line}"
                );
            }
        }
        assert_eq!(seen, (true, true), "wasm: {wasm}\n{ir}");
    }
}

/// A lambda without captures and a body that LLVM cannot fold (each step divides by the argument),
/// called from `calls` places: a known closure of that kind is called by name.
fn many_calls(calls: usize) -> String {
    let mut body = String::from("    let f: i64 -> i64 = \\x ->\n        let v0 = x * 3 + 1\n");
    for index in 1..40 {
        body += &format!(
            "        let v{index} = v{} / (x + {}) + v{} % (x + {})\n",
            index - 1,
            index + 1,
            index - 1,
            index + 4
        );
    }
    body += "        v39\n";
    let sum = (0..calls)
        .map(|call| format!("f (seed + {call})"))
        .collect::<Vec<_>>()
        .join(" + ");
    format!("export def many :: i64 -> i64\nfn many seed =\n{body}    {sum}\n")
}

/// The `define` lines of the closure functions: adapters and the workers of lambdas.
fn closure_definitions(ir: &str) -> Vec<&str> {
    ir.lines()
        .filter(|line| {
            line.starts_with("define internal ")
                && (line.contains("@tz.apply.") || line.contains("@tz.fn.$lambda."))
        })
        .collect()
}

/// `alwaysinline` copies the body of a worker into every call that names it. A lambda that the program
/// calls from several places keeps its worker out of that rule, so that the code does not grow with the
/// number of calls; the adapters, which hold no body, keep it.
#[test]
fn a_lambda_that_several_calls_name_is_not_forced_inline() {
    for wasm in [false, true] {
        for (calls, forced) in [(1, true), (2, false), (24, false)] {
            let module = analyze(&many_calls(calls))
                .unwrap_or_else(|error| panic!("{}: {}", error.code, error.message));
            let ir = llvm::emit_target(&module, llvm::Entry::Library, wasm).unwrap();
            let definitions = closure_definitions(&ir);
            let (workers, adapters): (Vec<&str>, Vec<&str>) = definitions
                .into_iter()
                .partition(|line| line.contains("@tz.fn.$lambda."));
            let context = format!("wasm: {wasm}, calls: {calls}");
            assert_eq!(workers.len(), 1, "{context}\n{ir}");
            assert!(!adapters.is_empty(), "{context}");
            assert_eq!(
                workers[0].contains(" alwaysinline"),
                forced && !wasm,
                "{context}: {}",
                workers[0]
            );
            for adapter in adapters {
                assert_eq!(
                    adapter.contains(" alwaysinline"),
                    !wasm,
                    "{context}: {adapter}"
                );
            }
        }
    }
}

fn scratch(name: &str) -> std::path::PathBuf {
    let directory =
        std::env::temp_dir().join(format!("tsuzuri-closure-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&directory);
    std::fs::create_dir_all(&directory).unwrap();
    directory
}

fn build_with(
    project: &Project,
    output: &std::path::Path,
    target: Target,
    emit: Emit,
    level: OptLevel,
) {
    let module = project.analyze().unwrap();
    tsuzuri::driver::build(
        &module,
        project,
        output,
        BuildOptions {
            target,
            emit,
            optimization: level,
            cache: false,
            ..BuildOptions::default()
        },
    )
    .unwrap_or_else(|error| panic!("{}: {}", error.code, error.message));
}

/// The attribute belongs to the speed levels `-O1` to `-O3` of a native build: `-O0` and the size
/// levels leave the inlining of known closures to the compiler (PM02), and WebAssembly never has it.
#[test]
fn closures_are_forced_inline_at_the_speed_levels_of_a_native_build_only() {
    let directory = scratch("levels");
    // Pass `f` through an `@inline(never)` helper so the closure adapter stays emitted even when
    // typed-AST simplification resolves the two direct calls to `f`.
    let source = format!(
        "@inline(never)\ndef call_dyn :: (i64 -> i64) -> i64 -> i64 = \\g x -> g x\n{}",
        many_calls(2).replace(
            "    f (seed + 0) + f (seed + 1)\n",
            "    f (seed + 0) + f (seed + 1) + call_dyn f seed\n"
        )
    );
    std::fs::write(directory.join("Main.tz"), source).unwrap();
    let project = Project::load(&directory).unwrap();
    for target in [Target::Native, Target::Wasm32] {
        for level in [
            OptLevel::O0,
            OptLevel::O1,
            OptLevel::O2,
            OptLevel::O3,
            OptLevel::Os,
            OptLevel::Oz,
        ] {
            let output = directory.join("levels.ll");
            build_with(&project, &output, target, Emit::Llvm, level);
            let ir = std::fs::read_to_string(&output).unwrap();
            let definitions = closure_definitions(&ir);
            assert!(definitions.len() >= 2, "{ir}");
            let forced = definitions
                .iter()
                .filter(|line| line.contains(" alwaysinline"))
                .count();
            let expected = target == Target::Native
                && matches!(level, OptLevel::O1 | OptLevel::O2 | OptLevel::O3);
            // The adapters keep it; the worker of this lambda has two calls and loses it.
            assert_eq!(
                forced,
                if expected { definitions.len() - 1 } else { 0 },
                "{target:?} {level:?}\n{definitions:#?}"
            );
        }
    }
    std::fs::remove_dir_all(&directory).unwrap();
}

/// What the attribute cost: a lambda of 40 steps called from 24 places was 24 copies of the body, 4.5 times
/// the code at `-O3` and `-Oz` and 16 times at `-O0`. The object must grow with the calls only, whichever
/// the level.
#[test]
fn the_object_of_a_lambda_called_from_many_places_grows_with_the_calls_only() {
    let directory = scratch("growth");
    let mut sizes = Vec::new();
    for (calls, name) in [(2, "few"), (24, "many")] {
        let source = directory.join(name);
        std::fs::create_dir_all(&source).unwrap();
        std::fs::write(source.join("Main.tz"), many_calls(calls)).unwrap();
        let project = Project::load(&source).unwrap();
        for level in [OptLevel::O0, OptLevel::O3, OptLevel::Oz] {
            let object = source.join(format!("{level:?}.o"));
            build_with(&project, &object, Target::Native, Emit::Object, level);
            sizes.push((calls, level, std::fs::metadata(&object).unwrap().len()));
        }
    }
    for level in [OptLevel::O0, OptLevel::O3, OptLevel::Oz] {
        let size = |calls: usize| {
            sizes
                .iter()
                .find(|(c, l, _)| *c == calls && *l == level)
                .unwrap()
                .2
        };
        // Twenty-two more calls cost a call and its relocation each, not a copy of the body.
        assert!(
            size(24) < size(2) + 4096,
            "{level:?}: {} bytes with 2 calls, {} with 24",
            size(2),
            size(24)
        );
    }
    std::fs::remove_dir_all(&directory).unwrap();
}

/// PB33: functions that are only called directly emit no `@tz.apply.*`, `@tz.env.*`, or
/// `@tz.desc.*` adapters; partially applying or passing a function as a value emits them on demand.
#[test]
fn direct_only_functions_omit_closure_adapters() {
    let direct_only = "\
private def mix3 :: i64 -> i64 -> i64 -> i64
fn mix3 a b c = a * 3 + b * 2 + c

def pub3 :: i64 -> i64 -> i64 -> i64
fn pub3 a b c = mix3 a b c + 1

def rec fact :: i64 -> i64 -> i64
fn rec fact n acc = if n <= 1 then acc else fact (n - 1) (acc * n)

export def run :: i64 -> i64
fn run x =
    let arr = new [i64](4, \\i -> i * x)
    pub3 x 2 3 + fact 5 1 + arr[1]
";
    let direct_module = analyze(direct_only).unwrap();
    for wasm in [false, true] {
        let ir = llvm::emit_target(&direct_module, llvm::Entry::Library, wasm).unwrap();
        assert_eq!(
            ir,
            llvm::emit_target(&direct_module, llvm::Entry::Library, wasm).unwrap(),
            "deterministic IR (wasm: {wasm})"
        );
        assert!(
            ir.lines()
                .any(|line| line.starts_with("define ") && line.contains("@tz.fn.Main.mix3("))
        );
        assert!(
            ir.lines()
                .any(|line| line.starts_with("define ") && line.contains("@tz.fn.Main.pub3("))
        );
        assert!(
            ir.lines()
                .any(|line| line.starts_with("define ") && line.contains("@tz.fn.Main.fact("))
        );
        assert!(
            ir.lines()
                .any(|line| line.starts_with("define ") && line.contains("@tz_run("))
        );
        assert!(!ir.contains("@tz.apply."), "wasm: {wasm}\n{ir}");
        assert!(!ir.contains("@tz.env."), "wasm: {wasm}\n{ir}");
        assert!(!ir.contains("@tz.desc."), "wasm: {wasm}\n{ir}");
    }

    let with_values = "\
private def mix3 :: i64 -> i64 -> i64 -> i64
fn mix3 a b c = a * 3 + b * 2 + c

def pub3 :: i64 -> i64 -> i64 -> i64
fn pub3 a b c = mix3 a b c + 1

def rec fact :: i64 -> i64 -> i64
fn rec fact n acc = if n <= 1 then acc else fact (n - 1) (acc * n)

def apply3 :: (i64 -> i64 -> i64 -> i64) -> i64 -> i64 -> i64 -> i64
fn apply3 f a b c = f a b c

export def run :: i64 -> i64
fn run x =
    let partial = pub3 x 2
    partial 3 + apply3 mix3 x 2 3 + fact 5 1
";
    let values_module = analyze(with_values).unwrap();
    for wasm in [false, true] {
        let ir = llvm::emit_target(&values_module, llvm::Entry::Library, wasm).unwrap();
        assert_eq!(
            ir,
            llvm::emit_target(&values_module, llvm::Entry::Library, wasm).unwrap(),
            "deterministic IR (wasm: {wasm})"
        );
        assert!(ir.contains("@tz.apply.Main.pub3.2("), "wasm: {wasm}");
        assert!(ir.contains("@tz.desc.Main.pub3.2 = "), "wasm: {wasm}");
        assert!(ir.contains("@tz.apply.Main.mix3.0("), "wasm: {wasm}");
        assert!(ir.contains("@tz.desc.Main.mix3.0 = "), "wasm: {wasm}");
        assert!(!ir.contains("@tz.apply.Main.fact."), "wasm: {wasm}");
        assert!(!ir.contains("@tz.desc.Main.fact."), "wasm: {wasm}");
        assert!(!ir.contains("@tz.apply.Main.apply3."), "wasm: {wasm}");
        assert!(!ir.contains("@tz.apply.Main.run."), "wasm: {wasm}");
    }
}

/// PB33 + PB07: split codegen units emit cross-module closure adapters on demand without perturbing
/// unrelated module units.
#[test]
fn split_units_handle_on_demand_adapters_across_modules() {
    let helper = "def add3 :: i64 -> i64 -> i64 -> i64\nfn add3 a b c = a + b + c\n";
    let other = "def keep :: i64 -> i64\nfn keep x = x * 7\n";
    let main_direct = "Helper.add3 1 2 3 + Other.keep 4\n";
    let main_partial = "let f = Helper.add3 1 2\nf 3 + Other.keep 4\n";
    let options = llvm::EmitOptions {
        entry: llvm::Entry::Console,
        wasm: false,
        wasm_simd128: false,
        debug_output: false,
        runtime_objects: true,
        allocator: llvm::Allocator::System,
        f16: llvm::F16Path::Soft,
    };
    let module_names = &["Helper", "Main", "Other"];
    let direct_mod = analyze_modules(&[
        ("Helper.tz", helper),
        ("Other.tz", other),
        ("Main.tz", main_direct),
    ])
    .unwrap();
    let partial_mod = analyze_modules(&[
        ("Helper.tz", helper),
        ("Other.tz", other),
        ("Main.tz", main_partial),
    ])
    .unwrap();
    let direct_units = llvm::emit_units(
        &direct_mod,
        options,
        module_names,
        llvm::split::SplitOptions::default(),
        true,
    )
    .unwrap()
    .unwrap();
    let partial_units = llvm::emit_units(
        &partial_mod,
        options,
        module_names,
        llvm::split::SplitOptions::default(),
        true,
    )
    .unwrap()
    .unwrap();
    assert!(
        direct_units
            .iter()
            .all(|unit| !unit.text.contains("tz.apply.Helper.add3")),
        "direct-only build must not emit adapters for Helper.add3"
    );
    let helper_partial = partial_units
        .iter()
        .find(|unit| unit.name == "m.Helper")
        .unwrap();
    assert!(
        helper_partial
            .text
            .contains("define hidden fastcc i64 @tz.apply.Helper.add3.2("),
        "{}",
        helper_partial.text
    );
    let other_direct = direct_units
        .iter()
        .find(|unit| unit.name == "m.Other")
        .unwrap();
    let other_partial = partial_units
        .iter()
        .find(|unit| unit.name == "m.Other")
        .unwrap();
    assert_eq!(
        other_direct.text, other_partial.text,
        "unrelated module unit stays byte-for-byte identical"
    );
}

#[test]
fn pr55_drop_captures_and_escaping_partial_applications() {
    use tsuzuri::driver::{TestOptions, run_tests};

    let source = r#"
record Tracked {
    id: i64,
    counter: Arc<Atomic<i64>>
}

instance Drop<Tracked> {
    fn drop value =
        let _ = Atomic.fetch_add (Arc.get (ref value.counter)) value.id
        ()
}

def apply2 :: (i64 -> i64 -> i64) -> i64 -> i64 -> i64
fn apply2 f a b = f a b

def make_partial :: i64 -> i64 -> (i64 -> i64)
fn make_partial base scale =
    let xs = [base, scale]
    \x -> x * xs[1] + xs[0]

def add_three :: i64 -> i64 -> i64 -> i64
fn add_three a b c = a * 100 + b * 10 + c

def escape_partial :: i64 -> (i64 -> i64)
fn escape_partial a = add_three a 2

test "owned and Drop captures in piped HOF drop exactly once" =
    let drops = Arc.new (Atomic.create 0)
    let res = {
        let t = Arc.new (Tracked { id: 17, counter: Arc.share (ref drops) });
        let v = Vec.of_array [10, 20, 30];
        let out =
            Iter.range 0 3
            |> Iter.fold (\acc i -> Vec.push_owned (i * 10 + (Arc.get (ref t)).id) acc) v;
        out[0] + out[1] + out[2] + out[3] + out[4] + out[5]
    }
    // [10, 20, 30, 17, 27, 37] => sum = 141
    assert (res == 141)
    assert (Atomic.load (Arc.get (ref drops)) == 17)

test "escaping partial applications keep valid heap closures" =
    let f = make_partial 5 3
    let g = escape_partial 4
    let r1 = 10 |> f
    let r2 = 7 |> g
    let r3 = 2 |> apply2 (\a b -> f a + g b) 4
    assert (r1 == 35)
    assert (r2 == 427)
    assert (r3 == (4 * 3 + 5) + (400 + 20 + 2))
"#;
    let module = analyze(source).unwrap();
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

/// Calls of function values that own what they captured. The bodies of `pushes` and `sums` consume it.
const CALLS: &str = "record Work { run: i64 -> Vec<i64>, data: [i64] }
record Named { run: i64 -> Vec<i64>, name: string }
def pushes :: i64 -> (i64 -> Vec<i64>) = \\n ->
    let items = Vec.of_array [n]
    \\x -> Vec.push_owned x items
def sums :: i64 -> (i64 -> i64 -> Vec<i64>) = \\n ->
    let items = Vec.of_array [n]
    \\x y -> Vec.push_owned (x + y) items
def once :: own (i64 -> Vec<i64>) -> Vec<i64> = \\f -> f 1
def piped :: own (i64 -> Vec<i64>) -> Vec<i64> = \\f -> 1 |> f
def curried :: own (i64 -> i64 -> Vec<i64>) -> Vec<i64> = \\f -> f 1 2
def twice :: own (i64 -> Vec<i64>) -> (Vec<i64> * Vec<i64>) = \\f -> (f 1, f 2)
def looped :: own (i64 -> Vec<i64>) -> i64 -> i64 = \\f n ->
    let mut sum = 0
    for i in 0 ..< n do sum = sum + Vec.len (ref (f i))
    sum
def after_loop :: own (i64 -> Vec<i64>) -> i64 -> Vec<i64> = \\f n ->
    let mut sum = 0
    for i in 0 ..< n do sum = sum + Vec.len (ref (f i))
    f sum
def field :: own Work -> Vec<i64> = \\w -> w.run 1
def last_field :: own Work -> Vec<i64> = \\w -> w.run w.data[0]
def named_field :: own Named -> Vec<i64> = \\w -> w.run 1
def lent :: ref Work -> Vec<i64> = \\w -> w.run 1
def framed :: i64 -> bool -> i64 = \\n up ->
    let m = n * n
    let f = if up then \\x -> x + m * n else \\x -> x * m - n
    f 10
def framed_piped :: i64 -> bool -> i64 = \\n up ->
    let m = n * n
    let f = if up then \\x -> x + m * n else \\x -> x * m - n
    10 |> f
";

/// The body of `Main.<name>`, and for each call of a function value in it whether it borrows the
/// value.
fn calls(ir: &str, name: &str) -> (String, Vec<bool>) {
    let start = ir.find(&format!("@tz.fn.Main.{name}(")).unwrap();
    let start = ir[..start].rfind("define internal ").unwrap();
    let body = &ir[start..start + ir[start..].find("\n}\n").unwrap()];
    let borrows = body
        .lines()
        .filter_map(|line| line.split_once(", i1 ")?.1.strip_suffix(')'))
        .map(|borrow| borrow == "true")
        .collect();
    (body.to_owned(), borrows)
}

/// A call consumes the function value that it reads for the last time (PR65): the adapter moves the
/// captures into the body, nothing copies the environment, and the caller has nothing left to drop.
/// Any earlier call, and a call in a loop of a value from outside of it, borrows the value.
/// The call of `curried` passes two arguments, so it has three calls (PS05): the adapter of the first
/// argument and of the second one, for a function that takes them one at a time, and between them
/// in the IR the entry that takes both.
#[test]
fn a_call_consumes_a_function_value_at_its_last_use() {
    let module = analyze(CALLS).unwrap();
    // Whoever holds an owner of an `Arc` sees when the environment that captured another one goes.
    let watched = analyze(&format!(
        "{CALLS}def owners :: ref Arc<i64> -> i64 = \\a -> Arc.strong_count a\n"
    ))
    .unwrap();
    for (wasm, windows) in CODE {
        let _platform = platform(windows);
        let kind = format!("wasm={wasm} windows={windows}");
        // The audit of the drop plan keeps the drops that this test counts.
        let emit = |module| {
            let options = llvm::EmitOptions {
                entry: llvm::Entry::Library,
                wasm,
                wasm_simd128: false,
                debug_output: false,
                runtime_objects: false,
                allocator: llvm::Allocator::System,
                f16: llvm::F16Path::Soft,
            };
            llvm::emit_with_drop_plan(module, options, llvm::DropPlanMode::Static).unwrap()
        };
        let (ir, watched) = (emit(&module), emit(&watched));
        assert_eq!(ir, emit(&module));
        for (name, borrows) in [
            ("once", &[false][..]),
            ("piped", &[false]),
            ("curried", &[false, false, false]),
            ("twice", &[true, false]),
            ("after_loop", &[true, false]),
            ("field", &[false]),
        ] {
            let (body, calls) = self::calls(&ir, name);
            assert_eq!(calls, borrows, "{name} {kind}\n{body}");
            for copy_or_drop in ["@tz.env.clone.", "@tz.closure.clone", "@tz.closure.drop"] {
                assert!(!body.contains(copy_or_drop), "{name} {kind}\n{body}");
            }
        }
        // The rest of the record still drops.
        assert_eq!(calls(&ir, "field").0.matches("@tz.free(").count(), 1);
        for name in ["looped", "last_field", "named_field", "lent"] {
            let (body, calls) = calls(&ir, name);
            assert_eq!(calls, [true], "{name} {kind}\n{body}");
        }
        // The environment of a closure that only reads is in the frame on all platforms (including
        // Windows within PM37's 4 KiB entry-block budget), and the call lends it without heap alloc.
        for name in ["framed", "framed_piped"] {
            let (body, calls) = calls(&ir, name);
            assert_eq!(calls, [true], "{name} {kind}\n{body}");
            assert!(!body.contains("@tz.alloc("), "{name} {kind}\n{body}");
            for symbol in ["@tz.env.clone.", "@tz.closure.clone"] {
                assert!(!body.contains(symbol), "{name} {kind}\n{body}");
            }
        }
        for (name, borrows) in [
            ("once", &[true][..]),
            ("piped", &[true]),
            ("curried", &[true, true, false]),
            ("twice", &[true, true]),
            ("after_loop", &[true, true]),
            ("field", &[true]),
        ] {
            let (body, calls) = self::calls(&watched, name);
            assert_eq!(calls, borrows, "watched {name} {kind}\n{body}");
        }
    }
}

/// A call reads its function before the arguments and applies it after the first one. If that argument
/// moves what holds the function, or a later argument what a callback argument borrows, one of them is
/// a copy.
#[test]
fn an_argument_does_not_free_the_function_of_its_call() {
    let prelude = "record Named { run: i64 -> i64, name: string, data: [i64] }
def apply :: own (i64 -> i64) -> i64 -> i64 = \\f x -> f x
def wrap :: own (i64 -> i64) -> (i64 -> i64) = \\f -> \\x -> f (x + 1)
def length :: own Named -> i64 = \\n -> n.name.length
def shared :: own Arc<Named> -> i64 = \\n -> n.name.length
def first :: own [i64 -> i64] -> i64 = \\fs -> fs[0] 1
def scaled :: own [i64] -> i64 -> i64 = \\items x -> items[x]
def same :: ref Named -> ref Named = \\n -> n
record Stage { step: i64 -> i64 -> i64, data: [i64] }
def size :: own Stage -> i64 = \\s -> s.data.length
def second :: own (i64 -> i64 -> i64) -> i64 = \\f -> f 1 2
def both :: own (i64 -> i64) -> own (i64 -> i64) -> i64 = \\f g -> f 1 + g 2
";
    for (source, copied) in [
        // The argument gets the copy, and the function stays where it is.
        (
            "own (i64 -> i64) -> i64 = \\f -> f ((wrap f) 1)",
            "@tz.closure.clone(",
        ),
        (
            "own [i64 -> i64] -> i64 = \\fs -> fs[0] (first fs)",
            "@tz.alloc(",
        ),
        // A value that is not Copy moves, so the call copies the function out of it.
        (
            "own Named -> i64 = \\n -> n.run (length n)",
            "@tz.closure.clone(",
        ),
        (
            "own Named -> i64 = \\n -> (same (ref n)).run (length n)",
            "@tz.closure.clone(",
        ),
        (
            "own Arc<Named> -> i64 = \\n -> n.run (shared n)",
            "@tz.closure.clone(",
        ),
        (
            "own Named -> i64 = \\n -> (scaled n.data) (length n)",
            "@tz.alloc(",
        ),
    ] {
        let module = analyze(&format!("{prelude}def f :: {source}\n")).unwrap();
        for (wasm, windows) in CODE {
            let _platform = platform(windows);
            let ir = llvm::emit_target(&module, llvm::Entry::Library, wasm).unwrap();
            let (body, _) = calls(&ir, "f");
            assert!(
                body.contains(copied),
                "{source} wasm={wasm} windows={windows}\n{body}"
            );
        }
    }
    for (source, borrowed) in [
        // No argument moves the part of the holder where the function is.
        (
            "own (i64 -> i64) -> i64 = \\f -> f (f 1)",
            &[true, true][..],
        ),
        ("own Named -> i64 = \\n -> n.run n.name.length", &[true]),
        (
            "own Named -> i64 = \\n -> n.run (n.run n.data[0])",
            &[true, true],
        ),
        // The first application borrows the function, and the second argument moves it or its holder.
        (
            "own (i64 -> i64 -> i64) -> i64 = \\f -> f 1 (second f)",
            &[true, false],
        ),
        (
            "own Stage -> i64 = \\s -> s.step 1 (size s)",
            &[true, false],
        ),
        // No argument frees the holder, so the entry that takes both arguments borrows the function
        // too (PS05): the first adapter, that entry, and the adapter of the last argument.
        (
            "own [i64 -> i64 -> i64] -> i64 = \\fs -> fs[0] 1 (Array.len (ref fs))",
            &[true, true, false],
        ),
        // Every call uses the closure where it is.
        (
            "own [i64] -> i64 = \\xs -> { let g = \\x -> xs[x]; apply g (apply g 1) }",
            &[],
        ),
        (
            "own [i64] -> i64 = \\xs -> { let g = \\x -> xs[x]; both g g }",
            &[],
        ),
        (
            "own [i64] -> i64 = \\xs -> { let g = \\x -> xs[x]; both g (\\x -> g (x + 1)) }",
            &[],
        ),
        (
            "own [i64] -> i64 = \\xs -> { let g = \\x y -> xs[x] + y; g 1 (second g) }",
            &[],
        ),
    ] {
        let module = analyze(&format!("{prelude}def f :: {source}\n")).unwrap();
        for (wasm, windows) in CODE {
            let _platform = platform(windows);
            let kind = format!("wasm={wasm} windows={windows}");
            let ir = llvm::emit_target(&module, llvm::Entry::Library, wasm).unwrap();
            let (body, borrows) = calls(&ir, "f");
            assert_eq!(borrows, borrowed, "{source} {kind}\n{body}");
            for copy in ["@tz.closure.clone", "@tz.env.clone."] {
                assert!(!body.contains(copy), "{source} {kind}\n{body}");
            }
        }
    }
}

/// PS23 (FP-C13): target-width immediate capture packing (`<= 8 B` on 64-bit native, `<= 4 B` on
/// `wasm32`) achieves zero heap allocations for 100,000 escaping `make_adder` calls on native and
/// for `i32` / multi-scalar `<= 4 B` captures on `wasm32`, while never truncating `> 4 B` captures
/// on `wasm32`.
#[test]
fn ps23_immediate_packing_zero_alloc_and_target_width_boundaries() {
    use tsuzuri::driver::{TestOptions, run_tests};

    let ir_source = r#"
@inline(never)
def make_adder64 :: i64 -> (i64 -> i64) = \k ->
    let f = \x -> x + k
    f

@inline(never)
def make_adder32 :: i32 -> (i32 -> i32) = \k ->
    let f = \x -> x + k
    f

@inline(never)
def make_pair32 :: i32 -> i32 -> (i32 -> i32) = \a b ->
    let f = \x -> x * a + b
    f

@inline(never)
def make_pair16 :: i16 -> i16 -> (i16 -> i16) = \a b ->
    let f = \x -> x * a + b
    f

@inline(never)
def make_i32_bool :: i32 -> bool -> (i32 -> i32) = \k neg ->
    let f = \x -> if neg then x - k else x + k
    f

@inline(never)
def make_four_small :: i8u -> i8u -> bool -> i8 -> (i32 -> i32) = \a b flag c ->
    let f = \x ->
        let base = x + (a as i32) + (b as i32) + (c as i32)
        if flag then base + 1i32 else base - 1i32
    f

export def probe :: i64 -> i64 = \n ->
    let f64 = make_adder64 n
    let f32 = make_adder32 (n as i32)
    let p32 = make_pair32 3i32 (-7i32)
    let p16 = make_pair16 2i16 (-5i16)
    let fb = make_i32_bool 11i32 true
    let fs = make_four_small 1i8u 2i8u true (-3i8)
    f64 1 + (f32 2i32 as i64) + (p32 4i32 as i64) + (p16 5i16 as i64) + (fb 20i32 as i64) + (fs 10i32 as i64)
"#;
    let ir_module = analyze(ir_source).unwrap();
    let fn_body = |ir: &str, name: &str| -> String {
        let start = ir.find(&format!("@tz.fn.Main.{name}(")).unwrap();
        let start = ir[..start].rfind("define internal ").unwrap();
        ir[start..start + ir[start..].find("\n}\n").unwrap()].to_owned()
    };
    let native_ir = llvm::emit_target(&ir_module, llvm::Entry::Library, false).unwrap();
    let wasm_ir = llvm::emit_target(&ir_module, llvm::Entry::Library, true).unwrap();
    assert_eq!(
        native_ir,
        llvm::emit_target(&ir_module, llvm::Entry::Library, false).unwrap()
    );
    assert_eq!(
        wasm_ir,
        llvm::emit_target(&ir_module, llvm::Entry::Library, true).unwrap()
    );

    // On 64-bit native, all six closures fit in 8 bytes and allocate zero heap environments.
    for name in [
        "make_adder64",
        "make_adder32",
        "make_pair32",
        "make_pair16",
        "make_i32_bool",
        "make_four_small",
    ] {
        let body = fn_body(&native_ir, name);
        assert!(!body.contains("@tz.alloc("), "native {name}\n{body}");
    }
    // On wasm32 (4 B pointer): <= 4 B closures pack immediately; > 4 B closures stay on the heap.
    for name in ["make_adder32", "make_pair16", "make_four_small"] {
        let body = fn_body(&wasm_ir, name);
        assert!(!body.contains("@tz.alloc("), "wasm32 {name}\n{body}");
    }
    for name in ["make_adder64", "make_pair32", "make_i32_bool"] {
        let body = fn_body(&wasm_ir, name);
        assert!(body.contains("@tz.alloc("), "wasm32 {name}\n{body}");
    }

    let make_runtime = |expect_64bit_zero_alloc: bool| {
        format!(
            r#"
@inline(never)
def make_adder64 :: i64 -> (i64 -> i64) = \k -> \x -> x + k

@inline(never)
def make_adder32 :: i32 -> (i32 -> i32) = \k -> \x -> x + k

@inline(never)
def make_pair32 :: i32 -> i32 -> (i32 -> i32) = \a b -> \x -> x * a + b

@inline(never)
def make_pair16 :: i16 -> i16 -> (i16 -> i16) = \a b -> \x -> x * a + b

@inline(never)
def make_i32_bool :: i32 -> bool -> (i32 -> i32) = \k neg -> \x -> if neg then x - k else x + k

@inline(never)
def make_f32_i32 :: f32 -> i32 -> (f32 -> f32) = \scale bias -> \x -> x * scale + (bias as f32)

@inline(never)
def call_i64 :: (i64 -> i64) -> i64 -> i64 = \f x -> f x

@inline(never)
def call_i32 :: (i32 -> i32) -> i32 -> i32 = \f x -> f x

@inline(never)
def call_i16 :: (i16 -> i16) -> i16 -> i16 = \f x -> f x

@inline(never)
def call_f32 :: (f32 -> f32) -> f32 -> f32 = \f x -> f x

test "make_adder 100k iterations zero alloc on 64-bit and i32 zero alloc on wasm32" =
    let s64 = Alloc.snapshot ()
    let mut sum64: i64 = 0
    for i in 0 ..< 100000 do
        let f = make_adder64 i
        sum64 = sum64 + call_i64 f 1
    let d64 = Alloc.since s64
    assert (sum64 == 5000050000)
    assert (d64.allocs == d64.frees)
    if {expect_64bit_zero_alloc} then
        assert (d64.allocs == 0)

    let s32 = Alloc.snapshot ()
    let mut sum32: i64 = 0
    for i in 0 ..< 10000 do
        let f = make_adder32 (i as i32)
        sum32 = sum32 + (call_i32 f 2i32 as i64)
    let d32 = Alloc.since s32
    assert (sum32 == 50015000)
    assert (d32.allocs == 0)

test "multi-scalar packed captures preserve signed values and boundaries" =
    let s_pair32 = Alloc.snapshot ()
    let p32 = make_pair32 (-3i32) (-100i32)
    let r_p32 = call_i32 p32 10i32
    let d_pair32 = Alloc.since s_pair32
    assert (r_p32 == -130i32)
    assert (d_pair32.allocs == d_pair32.frees)
    if {expect_64bit_zero_alloc} then
        assert (d_pair32.allocs == 0)

    let s_pair16 = Alloc.snapshot ()
    let p16 = make_pair16 (-4i16) (-300i16)
    let r_p16 = call_i16 p16 12i16
    let d_pair16 = Alloc.since s_pair16
    assert (r_p16 == -348i16)
    assert (d_pair16.allocs == 0)

    let fb_t = make_i32_bool (-9i32) true
    let fb_f = make_i32_bool (-9i32) false
    assert (call_i32 fb_t 5i32 == 14i32)
    assert (call_i32 fb_f 5i32 == -4i32)

    let ff = make_f32_i32 (-0.5f32) (-7i32)
    assert (call_f32 ff 10.0f32 == -12.0f32)

    // Large 64-bit capture value (> 32 bits) must never be truncated on wasm32.
    let big = make_adder64 123456789012345
    assert (call_i64 big 543210987654321 == 666667776666666)
"#
        )
    };

    for target in [Target::Native, Target::Wasm32] {
        let expect_64bit = target == Target::Native;
        let module = analyze(&make_runtime(expect_64bit)).unwrap();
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

/// PS23 (FP-C13 + FP-C19): a single-pointer capture (`ref T` or `ref mut T`) passes the `ptr`
/// directly in the `env` slot with zero `ptrtoint`/`inttoptr` round-trips, preserving LLVM pointer
/// provenance on both native and wasm32.
#[test]
fn ps23_single_pointer_capture_preserves_provenance() {
    use tsuzuri::driver::{TestOptions, run_tests};

    let source = r#"
record Box64 { a: i64, b: i64 }

@inline(never)
def apply_ref :: (i64 -> i64) -> i64 -> i64 = \f x -> f x

@inline(never)
def run_with_ref :: ref Box64 -> i64 -> i64 = \b x ->
    let f = \v -> v + b.a + b.b
    apply_ref f x

@inline(never)
def run_with_mut :: i64 -> i64 = \n ->
    let mut acc = 10
    Iter.each (\i -> acc = acc + i) (Iter.range 1 (n + 1))
    acc

test "single-pointer captures work identically at O0 and O3" =
    let b = Box64 { a: 7, b: 35 }
    assert (run_with_ref (ref b) 100 == 142)
    assert (run_with_mut 5 == 25)
"#;
    let module = analyze(source).unwrap();
    for wasm in [false, true] {
        let ir = llvm::emit_target(&module, llvm::Entry::Library, wasm).unwrap();
        let start = ir.find("@tz.fn.Main.run_with_ref(").unwrap();
        let start = ir[..start].rfind("define internal ").unwrap();
        let body = &ir[start..start + ir[start..].find("\n}\n").unwrap()];
        assert!(!body.contains("@tz.alloc("), "wasm={wasm}\n{body}");
        assert!(!body.contains("inttoptr"), "wasm={wasm}\n{body}");
        assert!(!body.contains("ptrtoint"), "wasm={wasm}\n{body}");
        // Find the `@tz.apply.$lambda.` referenced by `run_with_ref` and verify direct `ptr`
        // provenance + `readonly` on frozen `ref Box64`.
        let desc = body
            .split_once("@tz.desc.")
            .and_then(|(_, rest)| rest.split(',').next())
            .expect("closure descriptor in run_with_ref");
        let apply_head = format!("@tz.apply.{desc}(");
        let apply_line = ir
            .lines()
            .find(|line| line.starts_with("define internal fastcc ") && line.contains(&apply_head))
            .unwrap_or_else(|| panic!("missing {apply_head} wasm={wasm}\n{ir}"));
        assert!(
            apply_line.contains("ptr readonly noundef nonnull align "),
            "frozen ref DirectPtr should carry readonly nonnull align: {apply_line}"
        );
        let apply_start = ir.find(apply_line).unwrap();
        let apply_body = &ir[apply_start..apply_start + ir[apply_start..].find("\n}\n").unwrap()];
        assert!(
            !apply_body.contains("ptrtoint"),
            "wasm={wasm}\n{apply_body}"
        );
        assert!(
            !apply_body.contains("inttoptr"),
            "wasm={wasm}\n{apply_body}"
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
            .unwrap_or_else(|e| panic!("{target:?} -O{optimization}: {}", e.message));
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

/// PS23 (FP-C14): an escaping lambda reading only an `i64` field from a record or tuple that also
/// holds a `string` projects only the `i64` field, avoiding `string` clones and heap allocation on
/// 64-bit targets, while preserving exact drop timing and `Arc.strong_count` for records holding
/// `Drop` or `Arc` fields.
#[test]
fn ps23_record_and_tuple_field_projection_avoids_string_clone() {
    use tsuzuri::driver::{TestOptions, run_tests};

    let source = r#"
record Config {
    name: string,
    offset: i64,
    tags: [string]
}

record Tracked {
    offset: i64,
    counter: Arc<Atomic<i64>>
}

instance Drop<Tracked> {
    fn drop value =
        let _ = Atomic.fetch_add (Arc.get (ref value.counter)) 1
        ()
}

record WithArc {
    offset: i64,
    held: Arc<i64>
}

@inline(never)
def make_cfg_adder :: Config -> ((i64 -> i64) * i64) = \cfg ->
    let s = Alloc.snapshot ()
    let f = \x -> x + cfg.offset
    let d = Alloc.since s
    (f, d.allocs)

@inline(never)
def make_tuple_adder :: (string * i64) -> ((i64 -> i64) * i64) = \pair ->
    let s = Alloc.snapshot ()
    let f = \x ->
        let (_, off) = pair
        x + off
    let d = Alloc.since s
    (f, d.allocs)

@inline(never)
def call_i64 :: (i64 -> i64) -> i64 -> i64 = \f x -> f x

test "escaping record and tuple projection performs zero string clones" =
    let cfg = Config {
        name: "a-very-long-heap-allocated-configuration-name-exceeding-sso",
        offset: 42,
        tags: ["alpha-long-heap-tag-one", "beta-long-heap-tag-two"]
    }
    let (f, cfg_allocs) = make_cfg_adder cfg
    let res = call_i64 f 8
    assert (res == 50)
    // 0 allocs on 64-bit (projected i64 packs immediately), at most 1 (8 B i64 env, 0 string clones) on wasm32.
    assert (cfg_allocs <= 1)

    let pair = ("another-very-long-heap-allocated-tuple-label-exceeding-sso", 99)
    let (g, pair_allocs) = make_tuple_adder pair
    let res2 = call_i64 g 1
    assert (res2 == 100)
    assert (pair_allocs <= 1)

test "records with Drop or Arc preserve observable drop timing and strong_count" =
    let drops = Arc.new (Atomic.create 0)
    let r1 = {
        let f = {
            let t = Tracked { offset: 7, counter: Arc.share (ref drops) };
            Owned.function (\x -> x + t.offset)
        };
        let d0 = Atomic.load (Arc.get (ref drops));
        Test.equal (ref d0) (ref 0);
        let out = Owned.call (ref f) 3;
        let d1 = Atomic.load (Arc.get (ref drops));
        Test.equal (ref d1) (ref 0);
        out
    }
    Test.equal (ref r1) (ref 10)
    let d2 = Atomic.load (Arc.get (ref drops))
    Test.equal (ref d2) (ref 1)

    let shared = Arc.new 123
    let r2 = {
        let g = {
            let w = WithArc { offset: 5, held: Arc.share (ref shared) };
            \x -> x + w.offset
        };
        let c1 = Arc.strong_count (ref shared);
        Test.equal (ref c1) (ref 2);
        call_i64 g 4
    }
    Test.equal (ref r2) (ref 9)
    let c2 = Arc.strong_count (ref shared)
    Test.equal (ref c2) (ref 1)
"#;
    let module = analyze(source).unwrap();
    let ir_source = r#"
record Config { name: string, offset: i64, tags: [string] }
@inline(never)
def make_cfg_adder :: Config -> (i64 -> i64) = \cfg -> \x -> x + cfg.offset
@inline(never)
def make_tuple_adder :: (string * i64) -> (i64 -> i64) = \pair ->
    \x ->
        let (_, off) = pair
        x + off
export def probe_proj :: i64 -> i64 = \x ->
    let cfg = Config { name: "a-very-long-heap-allocated-configuration-name-exceeding-sso", offset: x, tags: ["t1"] }
    let f = make_cfg_adder cfg
    let g = make_tuple_adder ("a-very-long-heap-allocated-tuple-label-exceeding-sso", x)
    f 1 + g 2
"#;
    let ir_module = analyze(ir_source).unwrap();
    let native_ir = llvm::emit_target(&ir_module, llvm::Entry::Library, false).unwrap();
    for name in ["make_cfg_adder", "make_tuple_adder"] {
        let start = native_ir.find(&format!("@tz.fn.Main.{name}(")).unwrap();
        let start = native_ir[..start].rfind("define internal ").unwrap();
        let body = &native_ir[start..start + native_ir[start..].find("\n}\n").unwrap()];
        assert!(
            !body.contains("@tz.string.new("),
            "projected {name} must not clone string\n{body}"
        );
        assert!(
            !body.contains("@tz.alloc("),
            "projected {name} must pack i64 immediately on 64-bit\n{body}"
        );
    }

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

/// PS23 (FP-C15, FP-C16, FP-C17, FP-C18, FP-C19, FP-C20): verifies alignment-sorted closure
/// environment structs, copy-only direct-free sentinel, sibling closure shared refcounted
/// environments, internal `fastcc` ABI + `readonly`/`align` attributes, `inlinehint` on closure
/// runtime helpers, and invariance of `export` / `extern` / `FnPtr.of` C ABIs.
#[test]
fn ps23_env_sorting_direct_free_shared_env_fastcc_and_c_abi_invariance() {
    use tsuzuri::driver::{TestOptions, run_tests};

    let source = r#"
record Ops {
    get: i64 -> i64,
    sum: i64 -> i64
}

@inline(never)
def make_padded :: bool -> i64 -> bool -> i64 -> (i64 -> i64) = \a b c d ->
    \x ->
        let base = x + b + d
        let s1 = if a then base + 1 else base
        if c then s1 + 10 else s1

@inline(never)
def make_ops :: [i64] -> i64 -> Ops = \xs bias ->
    Ops {
        get: \i -> xs[i] + bias,
        sum: \k -> xs[0] + xs[1] + bias + k
    }

@inline(never)
def call_ref_fn :: ref (i64 -> i64) -> i64 -> i64 = \f x -> (deref f) x

export def exported_entry :: i64 -> i64 = \x ->
    let f = make_padded true 100 false 200
    call_ref_fn (ref f) x

test "sorted env, direct-free sentinel, and shared sibling env work across O0/O3" =
    let f = make_padded true 100 false 200
    let f_copy = f
    assert (call_ref_fn (ref f) 5 == 306)
    assert (call_ref_fn (ref f_copy) 7 == 308)

    let s0 = Alloc.snapshot ()
    let _ = {
        let ops = make_ops [10, 20, 30] 5;
        let ops_copy = ops;
        assert (ops.get 2 == 35);
        assert (ops.sum 1 == 36);
        assert (ops_copy.get 0 == 15);
        assert (ops_copy.sum 2 == 37);
        0
    }
    let d0 = Alloc.since s0
    assert (d0.allocs == d0.frees)
"#;
    let module = analyze(source).unwrap();
    for wasm in [false, true] {
        let ir = llvm::emit_target(&module, llvm::Entry::Library, wasm).unwrap();
        let align = if wasm { 4 } else { 8 };
        // FP-C15: `(bool, i64, bool, i64)` sorts descending by alignment to `{ i64, i64, i1, i1 }`.
        assert!(
            ir.contains("{ i64, i64, i1, i1 }"),
            "wasm={wasm}: expected alignment-sorted env struct"
        );
        assert!(
            !ir.contains("{ i1, i64, i1, i64 }"),
            "wasm={wasm}: unsorted padded env struct must not appear"
        );
        // FP-C16 + FP-C20: direct `@tz.free` drop target in descriptor and inlinehint on closure runtime.
        assert!(
            ir.contains(", ptr @tz.free, ptr null, i32 0 }"),
            "wasm={wasm}: expected direct @tz.free drop entry in descriptor"
        );
        assert!(
            ir.contains(
                "define internal void @tz.closure.drop(%tz.closure %value) nounwind inlinehint"
            ),
            "wasm={wasm}: expected inlinehint on @tz.closure.drop"
        );
        assert!(
            ir.contains("define internal %tz.closure @tz.closure.clone(%tz.closure %value) nounwind inlinehint"),
            "wasm={wasm}: expected inlinehint on @tz.closure.clone"
        );
        // FP-C17: `make_ops` allocates ONE shared refcounted env (`{ i64, %tz.array, i64 }`) shared
        // by both sibling closures (instead of two separate closure environments).
        let ops_start = ir.find("@tz.fn.Main.make_ops(").unwrap();
        let ops_start = ir[..ops_start].rfind("define internal ").unwrap();
        let ops_body = &ir[ops_start..ops_start + ir[ops_start..].find("\n}\n").unwrap()];
        assert_eq!(
            ops_body
                .matches("getelementptr ({ i64, %tz.array, i64 }, ptr null, i32 1)")
                .count(),
            1,
            "wasm={wasm}: make_ops should allocate 1 shared env\n{ops_body}"
        );
        assert_eq!(
            ops_body.matches("@tz.desc.").count(),
            2,
            "wasm={wasm}: make_ops should build 2 closures sharing that env\n{ops_body}"
        );
        // FP-C18 & FP-C19: internal adapters use `fastcc`; `@tz.env.clone.*` gets
        // `readonly nocapture noundef nonnull align {align}`.
        assert!(
            ir.contains(&format!(
                "(ptr readonly nocapture noundef nonnull align {align} %env)"
            )),
            "wasm={wasm}: expected readonly align {align} on @tz.env.clone"
        );
        // Mandatory rule #3: export keeps C ABI (never `fastcc`).
        let export_line = ir
            .lines()
            .find(|line| line.starts_with("define ") && line.contains("@tz_exported_entry("))
            .unwrap();
        assert!(
            !export_line.contains("fastcc"),
            "export must keep C ABI: {export_line}"
        );
    }
    // Mandatory rule #3: `FnPtr.of` C callback wrapper keeps C ABI on native targets.
    let fnptr_source = r#"
def c_target :: i64 -> i64 = \x -> x * 3 + 1
export def use_fp :: i64 -> i64 = \x ->
    let fp = FnPtr.of c_target
    let _ = fp
    x
"#;
    let fnptr_module = analyze(fnptr_source).unwrap();
    let fnptr_ir = llvm::emit_target(&fnptr_module, llvm::Entry::Library, false).unwrap();
    let cb_lines: Vec<&str> = fnptr_ir
        .lines()
        .filter(|line| line.starts_with("define ") && line.contains("@tz.callback."))
        .collect();
    assert!(
        !cb_lines.is_empty(),
        "expected FnPtr callback wrapper\n{fnptr_ir}"
    );
    for cb_line in cb_lines {
        assert!(
            !cb_line.contains("fastcc"),
            "FnPtr callback must keep C ABI: {cb_line}"
        );
    }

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
            .unwrap_or_else(|e| panic!("{target:?} -O{optimization}: {}", e.message));
            assert_eq!(report.results.len(), 1, "{target:?} -O{optimization}");
            assert!(
                report.results[0].failure.is_none(),
                "{target:?} -O{optimization}: {:?}\n{}",
                report.results[0].failure,
                report.results[0].output
            );
        }
    }
}
