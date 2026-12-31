use tsuzuri::check::CheckedModule;
use tsuzuri::driver::{Target, TestOptions, run_tests};
use tsuzuri::syntax::{FnPurity, SourceKind, Visibility};
use tsuzuri::{analyze, analyze_modules, formatter, llvm, parser};

fn accepted(source: &str) -> CheckedModule {
    analyze(source).unwrap_or_else(|error| panic!("{source}\n{error:?}"))
}

fn rejected_code(source: &str, code: &str, text: &str) {
    let error = analyze(source).expect_err(source);
    assert_eq!(error.code, code, "{source}\n{error:?}");
    assert!(
        error.message.contains(text),
        "{source}\nexpected '{text}' in: {:?}",
        error.message
    );
}

fn rejected_io_boundary(source: &str, callee: &str) {
    let error = analyze(source).expect_err(source);
    assert_eq!(error.code, "E1029", "{source}\n{error:?}");
    assert_eq!(
        error.kind,
        Some("io_call_requires_io_def"),
        "{source}\n{error:?}"
    );
    let expected = format!(
        "cannot call io function '{callee}' from a non-io function; declare the caller as 'io def' or defer the call inside 'IO {{ ... }}'"
    );
    assert_eq!(error.message, expected, "{source}\n{error:?}");
}

fn run_single_test(source: &str, targets: &[Target], opts: &[u8]) {
    let module = accepted(source);
    for &target in targets {
        for &optimization in opts {
            let report = run_tests(
                &module,
                &TestOptions {
                    target,
                    optimization,
                    ..Default::default()
                },
            )
            .unwrap_or_else(|e| panic!("{target:?} -O{optimization}: {e:?}"));
            for result in &report.results {
                assert!(
                    result.failure.is_none(),
                    "{target:?} -O{optimization} test '{}': {:?}\n{}",
                    result.case.name,
                    result.failure,
                    result.output
                );
            }
        }
    }
}

#[test]
fn parses_and_formats_io_def_and_keeps_io_as_an_identifier() {
    let source = "\
io def a :: i64 -> i64 = \\x -> x
export io def b :: i64 -> i64 = \\x -> x
private io def c :: i64 -> i64 = \\x -> x
io def rec even :: i64 -> bool = \\n -> n == 0 || odd (n - 1)
and odd :: i64 -> bool = \\n -> n != 0 && even (n - 1)
def rec ping :: i64 -> i64 = \\n -> n
and io pong :: i64 -> i64 = \\n -> ping n
def io :: i64 -> i64 = \\io -> io + 1
io def apply :: io (i64 -> i64) -> i64 -> i64 = \\f x -> f x
";
    let program = parser::parse(source).unwrap();
    assert_eq!(program.functions[0].purity, FnPurity::Io);
    assert_eq!(program.functions[1].purity, FnPurity::Io);
    assert!(program.functions[1].exported);
    assert_eq!(program.functions[2].purity, FnPurity::Io);
    assert_eq!(program.functions[2].visibility, Visibility::Private);
    assert_eq!(program.functions[3].purity, FnPurity::Io);
    assert_eq!(program.functions[4].purity, FnPurity::Io);
    assert_eq!(program.functions[5].purity, FnPurity::Normal);
    assert_eq!(program.functions[6].purity, FnPurity::Io);
    assert_eq!(program.functions[7].purity, FnPurity::Normal);
    assert_eq!(program.functions[8].purity, FnPurity::Io);

    // Identifier `io` works everywhere: variable, record field, function name, call, and mutual `and io`.
    accepted(
        "\
record R { io: i64 }
def io :: i64 -> i64 = \\io -> { let r = R { io: io }; r.io + 1 }
def use_io :: i64 -> i64 = \\x -> { let io = io x; io }
def rec f :: i64 -> i64 = \\n -> if n == 0 then 0 else io (n - 1)
and io_peer :: i64 -> i64 = \\n -> f n
",
    );

    // Canonical formatting preserves `io def`, `io fn`, and `io (...)` with space before `(`.
    let unformatted = "\
io def apply :: io(i64 -> i64) -> i64 -> i64 = \\f x -> f x
";
    let formatted = formatter::format_source("Main.tz", unformatted, SourceKind::Code)
        .unwrap()
        .formatted;
    assert!(
        formatted.contains("io def apply :: io (i64 -> i64) -> i64 -> i64"),
        "unexpected format:\n{formatted}"
    );
    assert_eq!(
        formatter::format_source("Main.tz", &formatted, SourceKind::Code)
            .unwrap()
            .formatted,
        formatted
    );

    // Class `io def` and instance `io fn` format cleanly too.
    let class_src = "class Sink<'a> {\n    io def send :: 'a -> i64 -> unit\n}\n";
    assert_eq!(
        formatter::format_source("Classes.tt", class_src, SourceKind::TypeClass)
            .unwrap()
            .formatted,
        class_src
    );
    let inst_src = "instance Sink<i64> {\n    io fn send _ _ = ()\n}\n";
    assert_eq!(
        formatter::format_source("Main.tz", inst_src, SourceKind::Code)
            .unwrap()
            .formatted,
        inst_src
    );

    // `@cpu` works on `io def`.
    accepted("@cpu[\"avx2\"]\nio def fast_io :: i64 -> i64 = \\x -> x + 1\n");
}

#[test]
fn rejects_conflicting_pure_and_io_modifiers_and_non_function_io_type() {
    for bad in [
        "pure io def f :: i64 -> i64 = \\x -> x",
        "io pure def f :: i64 -> i64 = \\x -> x",
        "private pure io def f :: i64 -> i64 = \\x -> x",
        "export io pure def f :: i64 -> i64 = \\x -> x",
        "def rec a :: i64 -> i64 = \\x -> x\nand pure io b :: i64 -> i64 = \\x -> x",
        "class C<'a> { pure io def m :: 'a -> i64 }",
        "instance C<i64> { io pure fn m x = x }",
        "def f :: pure (io (i64 -> i64)) -> i64 = \\_ -> 0",
        "def f :: io (pure (i64 -> i64)) -> i64 = \\_ -> 0",
    ] {
        let err = parser::parse(bad).expect_err(bad);
        assert_eq!(err.code, "E0002", "{bad}\n{err:?}");
        assert_eq!(
            err.kind,
            Some("conflicting_function_effect_modifiers"),
            "{bad}\n{err:?}"
        );
    }

    // Alias-mediated pure(io(...)) / io(pure(...)) conflict caught during type resolution.
    let err = analyze("type IoFn = io (i64 -> i64)\ndef f :: pure (IoFn) -> i64 = \\_ -> 0")
        .expect_err("alias conflict");
    assert_eq!(err.code, "E0002");
    assert_eq!(err.kind, Some("conflicting_function_effect_modifiers"));

    // Misplaced `io` modifier (symmetric with `pure`).
    for bad in [
        "io fn f x = x",
        "io export def f :: i64 -> i64 = \\x -> x",
        "const io def f :: i64 -> i64 = \\x -> x",
        "io const def f :: i64 -> i64 = \\x -> x",
    ] {
        let err = parser::parse(bad).expect_err(bad);
        assert_eq!(err.code, "E0002", "{bad}\n{err:?}");
    }

    // `io (i64)` rejected with E1029 `io_on_non_function_type`.
    let err = analyze("def v :: io (i64) = 1").expect_err("io on non-function");
    assert_eq!(err.code, "E1029");
    assert_eq!(err.kind, Some("io_on_non_function_type"));
}

#[test]
fn function_purity_hierarchy_weakens_unidirectionally_and_is_indistinct_in_unions() {
    // Pure -> Normal, Pure -> Io, Normal -> Io all succeed.
    accepted(
        "\
pure def p :: i64 -> i64 = \\x -> x + 1
def n :: i64 -> i64 = \\x -> x + 2
io def i :: i64 -> i64 = \\x -> x + 3
def use_normal :: (i64 -> i64) -> i64 = \\f -> f 10
io def use_io :: io (i64 -> i64) -> i64 = \\f -> f 10
io def check :: unit -> i64 = \\() ->
    use_normal p + use_normal n + use_io p + use_io n + use_io i
",
    );

    // Reverse directions rejected: Io -> Normal (`E1003`), Io -> Pure (`E1029`).
    rejected_code(
        "\
io def i :: i64 -> i64 = \\x -> x + 1
def use_normal :: (i64 -> i64) -> i64 = \\f -> f 10
io def bad :: unit -> i64 = \\() -> use_normal i
",
        "E1003",
        "io (i64 -> i64)",
    );
    rejected_code(
        "\
io def i :: i64 -> i64 = \\x -> x + 1
pure def use_pure :: pure (i64 -> i64) -> i64 = \\f -> f 10
io def bad :: unit -> i64 = \\() -> use_pure i
",
        "E1029",
        "cannot satisfy a pure function contract",
    );

    // `Parallel.map` takes normal `A -> B` callbacks, so passing an `io def` is rejected.
    rejected_code(
        "\
io def step :: i64 -> i64 = \\x -> x + 1
io def bad :: unit -> [i64] = \\() -> Parallel.map step [1, 2, 3]
",
        "E1003",
        "io (i64 -> i64)",
    );

    // Anonymous unions: function types differing ONLY in FnPurity are indistinct (`E1041`).
    for union_src in [
        "def f :: (io (i64 -> i64) | (i64 -> i64)) -> i64 = \\_ -> 0",
        "def f :: (io (i64 -> i64) | pure (i64 -> i64)) -> i64 = \\_ -> 0",
    ] {
        let err = analyze(union_src).expect_err(union_src);
        assert_eq!(err.code, "E1041", "{union_src}\n{err:?}");
        assert_eq!(err.kind, Some("anonymous_union_indistinct_members"));
    }
}

#[test]
fn enforces_io_call_boundaries_currying_and_deferred_io_sealing() {
    // Direct call from normal `def` -> E1029.
    rejected_io_boundary(
        "\
io def ping :: i64 -> i64 = \\x -> x + 1
def bad :: i64 -> i64 = \\x -> ping x
",
        "ping",
    );

    // Direct call from `pure def` -> E1029.
    let err = analyze(
        "\
io def ping :: i64 -> i64 = \\x -> x + 1
pure def bad :: i64 -> i64 = \\x -> ping x
",
    )
    .expect_err("pure calling io");
    assert_eq!(err.code, "E1029");

    // Calling an `io (...)` parameter from normal `def` -> E1029.
    rejected_io_boundary(
        "def bad :: io (i64 -> i64) -> i64 -> i64 = \\cb x -> cb x",
        "cb",
    );

    // Unused generic template calling `io def` -> E1029.
    rejected_io_boundary(
        "\
io def ping :: i64 -> i64 = \\x -> x + 1
def unused :: own 'a -> i64 = \\_ -> ping 1
",
        "ping",
    );

    // Calling `io def` inside an ordinary lambda (with expected normal type) inside `io def` -> E1029.
    rejected_io_boundary(
        "\
io def ping :: i64 -> i64 = \\x -> x + 1
def apply :: (i64 -> i64) -> i64 = \\f -> f 1
io def bad :: unit -> i64 = \\() -> apply (\\x -> ping x)
",
        "ping",
    );

    // Factory `io def factory :: i64 -> (i64 -> i64)` rejects `io` inside returned normal lambda.
    rejected_io_boundary(
        "\
io def ping :: i64 -> i64 = \\x -> x + 1
io def factory :: i64 -> (i64 -> i64) = \\a -> \\b -> ping (a + b)
",
        "ping",
    );

    // Multi-stage currying: partial application `add_io 1` has type `io (i64 -> i64)` and can be
    // constructed in normal `def` without executing I/O, while calling it requires `io` boundary.
    accepted(
        "\
io def add_io :: i64 -> i64 -> i64 = \\a b -> a + b
def partial :: i64 -> io (i64 -> i64) = \\a -> add_io a
def make_cb :: i64 -> io (i64 -> i64) = \\a -> \\b -> add_io a b
io def run_both :: unit -> i64 = \\() ->
    let f = partial 10
    let g = make_cb 20
    let h = \\x -> add_io x 1
    f 1 + g 2 + h 3
",
    );

    // `Routine.scope` from non-`io` `def` CANNOT sneak an `io def` call.
    rejected_io_boundary(
        "\
io def ping :: i64 -> i64 = \\x -> x + 1
def bad :: unit -> [i64] = \\() -> Routine.scope (ref 0i64) 1 (\\_s _i -> ping 1)
",
        "ping",
    );

    // Permitted boundaries: `io def`, `def main`, `tzroutine`, `Routine.scope` inside `io def`,
    // `test`, `bench`, and `IO { ... }` deferred sealing from both `def` and `pure def`.
    run_single_test(
        "\
io def bump :: ref Atomic<i64> -> i64 = \\counter ->
    Atomic.fetch_add counter 1 + 1

def defer_from_def :: ref Atomic<i64> -> IO<i64> = \\counter -> IO {
    return bump counter
}

pure def defer_from_pure :: i64 -> IO<i64> = \\x -> IO {
    let y = pure_io_step x
    return y
}

io def pure_io_step :: i64 -> i64 = \\x -> x * 2

io def via_scope :: ref Atomic<i64> -> i64 = \\counter ->
    let seen = Routine.scope counter 1 (\\shared _i -> bump shared)
    seen[0]

io def greet_direct :: ref Atomic<i64> -> unit = \\counter ->
    let! v = defer_from_def counter
    assert (v > 0)
    do! IO.pure ()

test \"io boundaries and deferred sealing\" =
    let counter = Atomic.create 0i64
    let action = defer_from_def (ref counter)
    // Construction inside `def` did NOT execute `bump`.
    assert (Atomic.load (ref counter) == 0)
    let! first = action
    assert (first == 1)
    assert (Atomic.load (ref counter) == 1)
    let! second = action
    assert (second == 2)
    assert (Atomic.load (ref counter) == 2)
    let pure_action = defer_from_pure 21
    let! doubled = pure_action
    assert (doubled == 42)
    assert (via_scope (ref counter) == 3)
    greet_direct (ref counter)
    assert (Atomic.load (ref counter) == 4)
    let ch: Channel<i64> = Channel.make 1
    let ch_tx = Channel.share (ref ch)
    let _ = tzroutine {
        let _ = Channel.send (ref ch_tx) (pure_io_step 5)
        ()
    }
    match Channel.recv (ref ch) with
    | Some v -> assert (v == 10)
    | None -> assert false
",
        &[Target::Native],
        &[0, 3],
    );
}

#[test]
fn effect_polymorphic_class_instances_and_raii_drop() {
    let classes_tt = "\
class ByteRead<'a> {
    def read :: ref mut 'a -> i64
}
class PureCalc<'a> {
    pure def calc :: 'a -> i64
}
class IoSink<'a> {
    io def flush :: 'a -> i64
}
";
    // 1. `pure def` class method rejects `io fn` instance (`E1029`).
    let bad_pure_inst = "\
record R { v: i64 }
instance PureCalc<R> {
    io fn calc r = r.v
}
";
    let err = analyze_modules(&[("Classes.tt", classes_tt), ("Main.tz", bad_pure_inst)])
        .expect_err("io fn implementing pure def class method");
    assert_eq!(err.code, "E1029");

    // 2. Normal class method with `Cursor` (`fn`) vs `FileHandle` (`io fn`):
    //    Generic `def read_all` remains `Normal` on `Cursor`, becomes `Io` on `FileHandle`.
    //    `io def` class method accepts `pure fn`, `fn`, and `io fn` instances.
    let ok_poly = "\
record Cursor { pos: i64 }
record FileHandle { fd: i64 }
record S1 { v: i64 }
record S2 { v: i64 }
record S3 { v: i64 }

io def raw_read :: i64 -> i64 = \\fd -> fd + 10

instance ByteRead<Cursor> {
    fn read c = { deref c = Cursor { pos: c.pos + 1 }; c.pos }
}
instance ByteRead<FileHandle> {
    io fn read f = raw_read f.fd
}
instance IoSink<S1> {
    pure fn flush s = s.v
}
instance IoSink<S2> {
    fn flush s = s.v + 1
}
instance IoSink<S3> {
    io fn flush s = raw_read s.v
}

def read_all :: ByteRead<'r> => ref mut 'r -> i64 = \\r -> ByteRead.read r

def use_cursor :: unit -> i64 = \\() ->
    let mut c = Cursor { pos: 41 }
    read_all (ref mut c)

io def use_file :: unit -> i64 = \\() ->
    let mut f = FileHandle { fd: 32 }
    read_all (ref mut f) + IoSink.flush (S1 { v: 1 }) + IoSink.flush (S2 { v: 2 }) + IoSink.flush (S3 { v: 3 })

test \"effect polymorphic class instances\" =
    assert (use_cursor () == 42)
    assert (use_file () == 42 + 1 + 3 + 13)
";
    let module = analyze_modules(&[("Classes.tt", classes_tt), ("Main.tz", ok_poly)])
        .unwrap_or_else(|e| panic!("{e:?}"));
    let report = run_tests(
        &module,
        &TestOptions {
            target: Target::Native,
            optimization: 0,
            ..Default::default()
        },
    )
    .unwrap();
    assert!(report.results[0].failure.is_none());

    // 3. Calling generic `read_all` instantiated on `io fn` (`FileHandle`) from normal `def` -> E1029.
    let bad_poly_call = "\
record FileHandle { fd: i64 }
io def raw_read :: i64 -> i64 = \\fd -> fd + 10
instance ByteRead<FileHandle> {
    io fn read f = raw_read f.fd
}
def read_all :: ByteRead<'r> => ref mut 'r -> i64 = \\r -> ByteRead.read r
def bad :: unit -> i64 = \\() ->
    let mut f = FileHandle { fd: 1 }
    read_all (ref mut f)
";
    let err = analyze_modules(&[("Classes.tt", classes_tt), ("Main.tz", bad_poly_call)])
        .expect_err("normal def calling effect-polymorphic fn on io instance");
    assert_eq!(err.code, "E1029");
    assert_eq!(err.kind, Some("io_call_requires_io_def"));

    // 4. Calling `io def` class method from normal `def` -> E1029.
    let bad_io_class_call = "\
record S1 { v: i64 }
instance IoSink<S1> { pure fn flush s = s.v }
def bad :: S1 -> i64 = \\s -> IoSink.flush s
";
    let err = analyze_modules(&[("Classes.tt", classes_tt), ("Main.tz", bad_io_class_call)])
        .expect_err("normal def calling io def class method");
    assert_eq!(err.code, "E1029");
    assert_eq!(err.kind, Some("io_call_requires_io_def"));

    // 5. RAII `Drop` destructor calling `io def` is allowed in normal `def` and rejected in `pure def`.
    run_single_test(
        "\
io def log_drop :: ref Atomic<i64> -> unit = \\c -> { let _ = Atomic.fetch_add c 1; () }
record Guard { flag: Arc<Atomic<i64>> }
instance Drop<Guard> {
    fn drop g = log_drop (Arc.get (ref g.flag))
}
def run_in_normal_def :: Arc<Atomic<i64>> -> i64 = \\flag ->
    let _g = Guard { flag: flag }
    42
test \"raii drop calling io def works in normal def\" =
    let flag = Arc.new (Atomic.create 0i64)
    assert (run_in_normal_def (Arc.share (ref flag)) == 42)
    assert (Atomic.load (Arc.get (ref flag)) == 1)
",
        &[Target::Native],
        &[0],
    );

    let err = analyze(
        "\
io def log_drop :: i64 -> unit = \\_ -> ()
record Guard { id: i64 }
instance Drop<Guard> {
    fn drop g = log_drop g.id
}
pure def bad_pure :: i64 -> i64 = \\n ->
    let _g = Guard { id: n }
    n
",
    )
    .expect_err("pure def dropping Guard");
    assert_eq!(err.code, "E1029");
}

#[test]
fn io_def_matches_normal_def_abi_supports_no_alloc_borrows_drop_and_zero_allocs() {
    // 1. LLVM ABI of `io def` is identical to `def` (no IO thunk, works with `@no_alloc`,
    //    `ref string`, `ref mut [ubyte..]`, `Drop` args, and `musttail` tail recursion).
    let no_io = accepted(
        "export def rec sum_up :: i64 -> i64 -> i64 = \\n acc -> if n == 0 then acc else sum_up (n - 1) (acc + n)\n",
    );
    let with_io = accepted(
        "export io def rec sum_up :: i64 -> i64 -> i64 = \\n acc -> if n == 0 then acc else sum_up (n - 1) (acc + n)\n",
    );
    let ir_normal = llvm::emit(&no_io, llvm::Entry::Library).unwrap();
    let ir_io = llvm::emit(&with_io, llvm::Entry::Library).unwrap();
    assert_eq!(
        ir_normal, ir_io,
        "io def IR must match normal def ABI byte-for-byte"
    );

    // 2. `@no_alloc` + `ref string` + `ref mut [ubyte..]` + `Drop` arg + `--allocator counting` 0 allocs.
    let dir = std::env::temp_dir().join(format!(
        "tsuzuri_a64_counting_{}_{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join("Main.tz"),
        "\
record Token { id: i64 }
instance Drop<Token> {
    fn drop _t = ()
}

@no_alloc
io def write_buf :: ref string -> ref mut [ubyte..] -> ref Token -> i64 = \\label buf tok ->
    buf[0] = (label.length + tok.id) as ubyte
    buf[0] as i64

def main :: unit -> i32 = \\() ->
    let label = \"hello\"
    let mut raw: [ubyte] = [0, 0, 0, 0]
    let tok = Token { id: 37 }
    let snap = Alloc.snapshot ()
    let got = write_buf (ref label) (ref mut raw[0..3]) (ref tok)
    let used = Alloc.since snap
    IO.puts ($\"{got}/{used.allocs}\")
    0i32
",
    )
    .unwrap();
    for opt in ["-O0", "-O3"] {
        let exe = dir.join(if cfg!(windows) {
            format!("io_zero{opt}.exe")
        } else {
            format!("io_zero{opt}")
        });
        let build = std::process::Command::new(env!("CARGO_BIN_EXE_tsuzuri"))
            .args(["build", "--allocator", "counting", opt, "-o"])
            .arg(&exe)
            .arg(&dir)
            .output()
            .unwrap();
        assert!(
            build.status.success(),
            "{opt} build failed:\n{}",
            String::from_utf8_lossy(&build.stderr)
        );
        let run = std::process::Command::new(&exe).output().unwrap();
        assert!(
            run.status.success(),
            "{opt} run failed:\n{}",
            String::from_utf8_lossy(&run.stderr)
        );
        let stdout = String::from_utf8_lossy(&run.stdout).replace("\r\n", "\n");
        assert_eq!(stdout, "42/0\n", "{opt} expected 42 with 0 allocations");
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn implicit_result_and_maybe_propagate_expected_union_errors_across_targets() {
    let source = "\
record OsErr { code: i64 }
record JsonErr { line: i64 }
record Config { port: i64 }

io def read_raw :: i64 -> Result<i64, OsErr> = \\n ->
    if n < 0 then Result.Error (OsErr { code: -n }) else Result.Ok n

def parse_cfg :: i64 -> Result<Config, JsonErr> = \\raw ->
    if raw == 0 then Result.Error (JsonErr { line: 7 }) else Result.Ok (Config { port: raw * 10 })

io def load_implicit :: i64 -> Result<Config, (OsErr | JsonErr)> = \\n ->
    let! raw = Result.map_err (\\e -> e) (read_raw n)
    let! cfg = Result.map_err (\\e -> e) (parse_cfg raw)
    return cfg

io def load_with_return_bang :: i64 -> Result<Config, (OsErr | JsonErr)> = \\n ->
    let! raw = Result.map_err (\\e -> e) (read_raw n)
    return! Result.map_err (\\e -> e) (parse_cfg raw)

io def load_with_do_bang :: i64 -> Result<Config, (OsErr | JsonErr)> = \\n ->
    if n == 99 then
        do! IO.pure ()
        return Result.Ok (Config { port: 990 })
    load_implicit n

pure def pure_result :: i64 -> Result<i64, (OsErr | JsonErr)> = \\n ->
    let! a = Result.map_err (\\e -> e) (if n < 0 then Result.Error (OsErr { code: 1 }) else Result.Ok n)
    let! b = Result.map_err (\\e -> e) (if a == 0 then Result.Error (JsonErr { line: 2 }) else Result.Ok (a + 1))
    return b

def score :: Result<Config, (OsErr | JsonErr)> -> i64 = \\res ->
    match res with
    | Result.Ok c -> c.port
    | Result.Error e ->
        match e with
        | :? OsErr as o -> -o.code
        | :? JsonErr as j -> -100 - j.line

test \"implicit result anonymous union propagation\" =
    assert (score (load_implicit 8) == 80)
    assert (score (load_implicit (-3)) == -3)
    assert (score (load_implicit 0) == -107)
    assert (score (load_with_return_bang 4) == 40)
    assert (score (load_with_return_bang (-5)) == -5)
    assert (score (load_with_return_bang 0) == -107)
    assert (score (load_with_do_bang 99) == 990)
    assert (score (load_with_do_bang (-2)) == -2)
    match pure_result 5 with
    | Result.Ok v -> assert (v == 6)
    | Result.Error _ -> assert false
";
    // Verify zero `@tz.fn.Result.Bind` calls (PM29 zero-closure lowering applies to implicit too!).
    let module = accepted(source);
    let ir = llvm::emit(&module, llvm::Entry::Library).unwrap();
    assert!(
        !ir.contains("@tz.fn.Result.Bind"),
        "expected PM29 zero-closure lowering on implicit Result CE"
    );

    // Run on Native, Wasm32, and Wasm64 at -O0 and -O3.
    run_single_test(
        source,
        &[Target::Native, Target::Wasm32, Target::Wasm64],
        &[0, 3],
    );
}

/// E40: `IO.puts` takes its subject by shared borrow (`Display<'a> => 'a -> unit`),
/// allowing non-Copy `string`, `[i64]`, and user `Drop` records to be reused afterward
/// without move or clone.
#[test]
fn e40_io_puts_borrows_non_copy_string_array_and_drop_record() {
    let source = "\
record Label { name: string, count: i64 }
instance Display<Label> {
    fn display self = $\"{self.name}:{self.count}\"
}
instance Drop<Label> {
    fn drop self =
        let _ = self.count
        ()
}

def main :: unit -> i32 = \\() ->
    let s = \"hello\" + \" world\"
    IO.puts s
    IO.puts s
    let xs = [1i64, 2, 3]
    IO.puts xs
    IO.puts xs.length
    let lbl = Label { name: \"tag\" + \"1\", count: 7 }
    IO.puts lbl
    IO.puts lbl.count
    0
";
    let dir = std::env::temp_dir().join(format!("tsuzuri-e40-borrow-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("Main.tz"), source).unwrap();
    for opt in ["-O0", "-O3"] {
        let out = std::process::Command::new(env!("CARGO_BIN_EXE_tsuzuri"))
            .args(["run", "--no-cache", opt])
            .arg(&dir)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{opt}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        assert_eq!(
            String::from_utf8_lossy(&out.stdout).replace("\r\n", "\n"),
            "hello world\nhello world\n[1, 2, 3]\n3\ntag1:7\n7\n",
            "{opt}"
        );
    }
    let _ = std::fs::remove_dir_all(&dir);
}

/// E40 + PM35: `File.write_all` and `File.writes` take path and payload by shared borrow,
/// allowing local buffers to be reused afterward with 0 heap allocations under `--allocator counting`.
#[test]
fn e40_file_write_reuses_local_buffer_with_zero_buffer_copy() {
    let dir = std::env::temp_dir().join(format!("tsuzuri-e40-write-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let bin_path = dir.join("b.bin");
    let txt_path = dir.join("t.txt");
    let source = format!(
        "\
def main :: unit -> i32 = \\() ->
    let bin_path = {:?}
    let txt_path = {:?}
    let payload: [ubyte] = [65ubyte, 66ubyte, 67ubyte, 68ubyte]
    let text = \"e40-zero-copy\"
    let snap = Alloc.snapshot ()
    let r1 = File.write_all bin_path payload
    let used = Alloc.since snap
    let r2 = File.writes txt_path text
    assert (Result.is_ok r1 && Result.is_ok r2)
    // Reuse both local buffers after writing without move or clone.
    assert (payload.length == 4 && payload[0] == 65ubyte && text.length == 13)
    IO.puts $\"allocs={{used.allocs}} bytes={{used.bytes}}\"
    0
",
        bin_path.to_string_lossy(),
        txt_path.to_string_lossy()
    );
    std::fs::write(dir.join("Main.tz"), source).unwrap();
    for opt in ["-O0", "-O3"] {
        let exe = dir.join(format!("w{opt}{}", std::env::consts::EXE_SUFFIX));
        let build = std::process::Command::new(env!("CARGO_BIN_EXE_tsuzuri"))
            .args(["build", "--no-cache", opt, "--allocator", "counting", "-o"])
            .arg(&exe)
            .arg(&dir)
            .output()
            .unwrap();
        assert!(
            build.status.success(),
            "{opt}: {}",
            String::from_utf8_lossy(&build.stderr)
        );
        let run = std::process::Command::new(&exe).output().unwrap();
        assert!(
            run.status.success(),
            "{opt}: {}",
            String::from_utf8_lossy(&run.stderr)
        );
        assert_eq!(
            String::from_utf8_lossy(&run.stdout).replace("\r\n", "\n"),
            "allocs=0 bytes=0\n",
            "{opt}"
        );
    }
    assert_eq!(std::fs::read(&bin_path).unwrap(), b"ABCD");
    assert_eq!(std::fs::read_to_string(&txt_path).unwrap(), "e40-zero-copy");
    let _ = std::fs::remove_dir_all(&dir);
}

/// E40: `File.with_open` and `Net.with_connection` callbacks take `io (Handle -> 'a)` with no
/// `Capture<'a>`, so callbacks can reference outer local borrows directly.
#[test]
fn e40_with_open_and_with_connection_callbacks_borrow_outer_local() {
    let dir = std::env::temp_dir().join(format!("tsuzuri-e40-with-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let file_path = dir.join("sample.txt");
    let source = format!(
        "\
io def probe_net :: Net.Address -> string -> Result<i64, Os.Error> = \\addr prefix ->
    let borrowed = ref prefix
    Net.with_connection addr (Maybe.Some 10) (\\stream ->
        let _ = Net.close stream
        (deref borrowed).length)

def main :: unit -> i32 = \\() ->
    let p = {:?}
    let prefix = \"prefix-\" + \"local\"
    let borrowed = ref prefix
    let _ = File.writes p \"ok\"
    let res = File.with_open p File.Read (\\handle ->
        match File.read handle 8 with
        | Result.Ok bs -> (deref borrowed).length + bs.length
        | Result.Error _ -> -1)
    assert (Result.get res == 14)
    let _addr = Maybe.get (Net.parse_ip 1 \"127.0.0.1\")
    let _keep = probe_net
    IO.puts $\"len={{(deref borrowed).length}}\"
    0
",
        file_path.to_string_lossy()
    );
    std::fs::write(dir.join("Main.tz"), source).unwrap();
    let out = std::process::Command::new(env!("CARGO_BIN_EXE_tsuzuri"))
        .args(["run", "--no-cache", "-O0"])
        .arg(&dir)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(
        String::from_utf8_lossy(&out.stdout).replace("\r\n", "\n"),
        "len=12\n"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// E40: `io def load :: string -> Result<Config, (Os.Error | Json.Error)>` composes
/// `File.reads` and `Json.parse` directly with zero `strdup`, zero `IO` thunk allocation,
/// and zero path transcoding allocation.
#[test]
fn e40_direct_io_load_with_anonymous_union_error_zero_thunk_and_path_alloc() {
    let dir = std::env::temp_dir().join(format!("tsuzuri-e40-load-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let cfg_path = dir.join("cfg.json");
    std::fs::write(&cfg_path, r#"{"port":8080}"#).unwrap();
    let source = format!(
        "\
record Config {{ port: i64 }} deriving (Decode)

io def load :: ref string -> Result<Config, (Os.Error | Json.Error)> = \\path ->
    let! raw = Result.map_err (\\e -> e) (File.read_all path)
    let! cfg = Result.map_err (\\e -> e) (Json.decode_bytes (ref raw))
    return cfg

def main :: unit -> i32 = \\() ->
    let path = {:?}
    let r = load (ref path)
    match r with
    | Result.Ok cfg ->
        // `path` is still live because `load` borrowed it without `strdup`.
        assert (cfg.port == 8080 && path.length > 0)
        IO.puts $\"port={{cfg.port}}\"
        0
    | Result.Error _ -> 1
",
        cfg_path.to_string_lossy()
    );
    std::fs::write(dir.join("Main.tz"), &source).unwrap();
    let checked = accepted(&source);
    let ir = llvm::emit(&checked, llvm::Entry::Console).unwrap();
    assert!(
        !ir.contains("@tz.fn.IO.thunk")
            && !ir.contains("@tz.fn.IO.run")
            && !ir.contains("@tz.fn.Result.Bind"),
        "expected zero IO thunk/run and zero Result.Bind closure in direct io def load"
    );
    let out = std::process::Command::new(env!("CARGO_BIN_EXE_tsuzuri"))
        .args(["run", "--no-cache", "-O3"])
        .arg(&dir)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(
        String::from_utf8_lossy(&out.stdout).replace("\r\n", "\n"),
        "port=8080\n"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// E40: `E1040` (`migrated_direct_io_call`) + `tsuzuri fix` migrates `do! IO.puts` and
/// non-builder `let! r = File.reads` in 1 round while preserving `let!` inside a
/// `Result`-returning `io def`.
#[test]
fn e40_migrated_direct_io_call_tsuzuri_fix_one_round() {
    let dir = std::env::temp_dir().join(format!("tsuzuri-e40-fix-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let before = "\
io def read_len :: string -> Result<i64, Os.Error> = \\path ->
    let! text = File.reads path
    do! IO.puts text.length
    return text.length

def main :: unit -> i32 = \\() ->
    do! IO.puts \"hi\"
    let! r = File.reads \"missing.txt\"
    let _ = (r, read_len)
    0
";
    let expected_after = "\
io def read_len :: string -> Result<i64, Os.Error> = \\path ->
    let! text = File.reads path
    IO.puts text.length
    return text.length

def main :: unit -> i32 = \\() ->
    IO.puts \"hi\"
    let r = File.reads \"missing.txt\"
    let _ = (r, read_len)
    0
";
    std::fs::write(dir.join("Main.tz"), before).unwrap();
    let run = std::process::Command::new(env!("CARGO_BIN_EXE_tsuzuri"))
        .args(["fix", dir.to_str().unwrap(), "--json"])
        .env("TSUZURI_CACHE_DIR", "")
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&run.stdout);
    assert!(
        run.status.success(),
        "{stdout}\n{}",
        String::from_utf8_lossy(&run.stderr)
    );
    let events: Vec<serde_json::Value> = stdout
        .lines()
        .map(|line| serde_json::from_str(line).expect(line))
        .collect();
    let fixes: Vec<&serde_json::Value> = events
        .iter()
        .filter(|event| event["event"] == "fix")
        .collect();
    assert_eq!(fixes.len(), 3, "{stdout}");
    for fix in fixes {
        assert_eq!(fix["status"], "applied", "{stdout}");
        assert_eq!(fix["round"], 1, "{stdout}");
        assert_eq!(fix["code"], "E1040", "{stdout}");
        assert_eq!(fix["kind"], "migrated_direct_io_call", "{stdout}");
    }
    let summary = events.last().expect("summary event");
    assert_eq!(summary["rounds"], 1, "{stdout}");
    assert_eq!(summary["stop"], "fixed_point", "{stdout}");
    assert_eq!(
        std::fs::read_to_string(dir.join("Main.tz")).unwrap(),
        expected_after
    );
    let check = std::process::Command::new(env!("CARGO_BIN_EXE_tsuzuri"))
        .args(["check", dir.to_str().unwrap()])
        .env("TSUZURI_CACHE_DIR", "")
        .output()
        .unwrap();
    assert!(
        check.status.success(),
        "{}",
        String::from_utf8_lossy(&check.stderr)
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// GE34: a library or a WASM module defines `tsuzuri_main` for top-level code that calls an
/// `io def`, however the call is written.
#[test]
fn top_level_code_that_calls_an_io_def_has_a_host_entry() {
    const CLASSES: &str = "class Sink<'a> {\n    def emit :: 'a -> i64 -> i64\n}\n";
    const SINKS: &str = "\
record Loud { base: i64 }
record Quiet { base: i64 }
instance Sink<Loud> {
    io fn emit s n =
        IO.puts (s.base + n)
        n
}
instance Sink<Quiet> {
    fn emit s n = s.base + n
}
def both :: Sink<'a> => 'a -> i64 -> i64 = \\s n -> Sink.emit s n
";
    let check = |source: &str, expected: bool| {
        let module = analyze_modules(&[("Classes.tt", CLASSES), ("Main.tz", source)])
            .unwrap_or_else(|error| panic!("{source}\n{error:?}"));
        assert_eq!(llvm::host_entry(&module), expected, "{source}");
        assert!(!llvm::io_entry(&module), "{source}");
        for wasm in [false, true] {
            let ir = llvm::emit_target(&module, llvm::Entry::Library, wasm).unwrap();
            assert_eq!(
                ir.matches("define i32 @tsuzuri_main()").count(),
                usize::from(expected),
                "{source}\n{ir}"
            );
        }
        assert_eq!(
            llvm::header(&module).contains("int32_t tsuzuri_main(void);"),
            expected,
            "{source}"
        );
        // An executable runs the code in `main` itself, which also prints the result.
        let console = llvm::emit(&module, llvm::Entry::Console).unwrap();
        assert!(!console.contains("@tsuzuri_main"), "{source}\n{console}");
    };
    for source in [
        "IO.puts 1",
        "1 |> IO.puts",
        "File.rm \"a\" |> Result.is_ok",
        "if true then IO.puts 1 else ()",
        "if false then IO.puts 1 else ()",
        "let x = 1i64\nif x != x then IO.puts 1 else ()",
        "io def show :: i64 -> unit = \\n -> IO.puts n\nio def each :: io (i64 -> unit) -> i64 -> unit = \\f n -> f n\neach show 1",
        "for x in [1, 2] do IO.puts x",
        "let print = \\(x: i64) -> IO.puts x\nprint 3",
        "io def quiet :: i64 -> i64 = \\n -> n + 1\nquiet 41",
        "def pick :: i64 -> io (i64 -> unit) = \\_n -> (\\x -> IO.puts x)\npick 1 2",
        "let r: Result<i64, string> = Result { IO.puts 1; return 1 }\nResult.is_ok (ref r)",
        &format!("{SINKS}Sink.emit (Loud {{ base: 1 }}) 2"),
        &format!("{SINKS}both (Loud {{ base: 1 }}) 2"),
    ] {
        check(source, true);
    }
    for source in [
        "1 + 41",
        "Debug.print (ref 42)",
        "io def unused :: i64 -> unit = \\n -> IO.puts n\n1 + 41",
        "io def quiet :: i64 -> i64 = \\n -> n + 1\nquiet",
        "io def add :: i64 -> i64 -> i64 = \\a b -> a + b\nadd 1",
        "io def quiet :: i64 -> i64 = \\n -> n + 1\ndef hold :: io (i64 -> i64) -> i64 -> i64 = \\_f n -> n\nhold quiet 1",
        &format!("{SINKS}Sink.emit (Quiet {{ base: 1 }}) 2"),
        &format!("{SINKS}both (Quiet {{ base: 1 }}) 2"),
    ] {
        check(source, false);
    }
}
