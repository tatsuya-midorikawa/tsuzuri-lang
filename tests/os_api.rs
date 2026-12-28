use tsuzuri::check::CheckedModule;
use tsuzuri::{analyze, analyze_modules, llvm};

fn module(source: &str) -> CheckedModule {
    analyze_modules(&[("Main.tz", source)])
        .unwrap_or_else(|error| panic!("{source}\n{}: {}", error.code, error.message))
}

/// The IR of both targets must be deterministic with deduplicated declarations.
fn ir(module: &CheckedModule, entry: llvm::Entry, wasm: bool) -> String {
    let ir = llvm::emit_target(module, entry, wasm).unwrap();
    assert_eq!(ir, llvm::emit_target(module, entry, wasm).unwrap());
    assert!(llvm::duplicate_declarations(&ir).is_empty(), "{ir}");
    ir
}

/// The text of the function whose definition starts with `header`.
fn function<'a>(ir: &'a str, header: &str) -> &'a str {
    let start = ir.find(header).unwrap_or_else(|| panic!("no {header}"));
    let rest = &ir[start..];
    &rest[..rest.find("\n}\n").unwrap()]
}

#[test]
fn reserves_os_module_names() {
    for name in [
        "File", "Dir", "Path", "Env", "Time", "Random", "Os", "Process",
    ] {
        let path = format!("{name}.tz");
        let error = analyze_modules(&[("Main.tz", "0"), (&path, "def f :: i64\nfn f = 1")])
            .expect_err(name);
        assert_eq!(error.code, "E1011", "{name}: {}", error.message);
        assert!(
            error.message.contains("reserved for the standard library"),
            "{}",
            error.message
        );
    }
}

#[test]
fn os_primitives_are_private_to_std() {
    for name in [
        "Os.__read",
        "Os.__args",
        "Os.__write",
        "Os.__random",
        "Os.__clock",
        "Os.__sleep",
        "Os.__open",
        "Os.__handle",
        "Os.__read_into",
        "Os.__write_slice",
        "Os.__close",
        "Os.__spawn",
    ] {
        let error = analyze(&format!("let call = {name}\n0")).expect_err(name);
        assert_eq!(error.code, "E1022", "{name}: {}", error.message);
        assert!(
            error
                .message
                .contains("operating-system primitives are private"),
            "{}",
            error.message
        );
    }
}

#[test]
fn os_api_signatures_type_check() {
    module(
        "def main :: unit -> i32 = \\() ->
    let read_bytes: string -> IO<Result<[ubyte], Os.Error>> = File.read_all
    let read_text: string -> IO<Result<string, Os.Error>> = File.reads
    let write_bytes: string -> [ubyte] -> IO<Result<unit, Os.Error>> = File.write_all
    let write_text: string -> string -> IO<Result<unit, Os.Error>> = File.writes
    let append_text: string -> string -> IO<Result<unit, Os.Error>> = File.append
    let remove_file: string -> IO<Result<unit, Os.Error>> = File.rm
    let list: string -> IO<Result<[string], Os.Error>> = Dir.ls
    let create: string -> IO<Result<unit, Os.Error>> = Dir.make
    let remove_dir: string -> IO<Result<unit, Os.Error>> = Dir.rm
    let join: ref string -> ref string -> string = Path.join
    let parent: ref string -> Maybe<string> = Path.up
    let file_name: ref string -> Maybe<string> = Path.base
    let extension: ref string -> Maybe<string> = Path.ext
    let args: unit -> IO<Result<[string], Os.Error>> = Env.args
    let variable: string -> IO<Result<Maybe<string>, Os.Error>> = Env.var
    let current: unit -> IO<Result<string, Os.Error>> = Env.cwd
    let monotonic: unit -> IO<Result<i64, Os.Error>> = Time.mono
    let unix: unit -> IO<Result<i64, Os.Error>> = Time.unix
    let sleep: i64 -> IO<Result<unit, Os.Error>> = Time.msleep
    let bytes: i64 -> IO<Result<[ubyte], Os.Error>> = Random.bytes
    let next: unit -> IO<Result<i64u, Os.Error>> = Random.next_u64
    let pcg: i64u -> i64u -> Random.Pcg = Random.pcg
    let next_u32: Random.Pcg -> (i32u * Random.Pcg) = Random.pcg_next_u32
    let next_pcg_u64: Random.Pcg -> (i64u * Random.Pcg) = Random.pcg_next_u64
    let open: string -> File.Mode -> IO<Result<File.Handle, Os.Error>> = File.open
    let read: File.Handle -> i64 -> IO<Result<[ubyte], Os.Error>> = File.read
    let write: File.Handle -> [ubyte] -> IO<Result<unit, Os.Error>> = File.write
    let read_into: File.Handle -> ref mut [ubyte..] -> Result<i64, Os.Error> = File.read_into
    let write_slice: File.Handle -> ref [ubyte] -> Result<unit, Os.Error> = File.write_slice
    let stdin_fn: unit -> File.Handle = File.stdin
    let stdout_fn: unit -> File.Handle = File.stdout
    let stderr_fn: unit -> File.Handle = File.stderr
    let flush: File.Handle -> IO<Result<unit, Os.Error>> = File.flush
    let close: File.Handle -> IO<Result<unit, Os.Error>> = File.close
    let modes = [File.Read, File.Write, File.Append, File.CreateNew]
    let describe: string -> IO<Result<File.Metadata, Os.Error>> = File.stat
    let describe_link: string -> IO<Result<File.Metadata, Os.Error>> = File.lstat
    let walk: string -> IO<Result<[string], Os.Error>> = Dir.walk
    let run: string -> [string] -> [ubyte] -> IO<Result<Process.Output, Os.Error>> = Process.run
    let kinds = [File.Regular, File.Directory, File.Symlink, File.Other]
    let decode: [ubyte] -> Result<string, Os.Error> = Os.decode
    let names: ref [ubyte] -> Result<[string], Os.Error> = Os.split_names
    let number: i64 -> ref [ubyte] -> i64 = Os.decode_i64
    let message: ref Os.Error -> string = Os.message
    let encode: ref string -> Result<utf8string, Os.Error> = Os.encode
    let status: i64 -> Os.Error = Os.error_of_status
    let seeded: unit -> IO<HashMap<i64, string>> = HashMap.randomized
    let try_seeded: unit -> IO<Result<HashMap<i64, string>, Os.Error>> = HashMap.try_randomized
    let seeded_set: unit -> IO<HashSet<string>> = HashSet.randomized
    let try_seeded_set: unit -> IO<Result<HashSet<string>, Os.Error>> = HashSet.try_randomized
    do! IO.puts \"typed\"
    0
",
    );
}

#[test]
fn os_builtins_declare_runtime_only_when_reached() {
    let program = module(
        "def main :: unit -> i32 = \\() ->\n    let! bytes = File.read_all \"a\"\n    do! IO.puts (Result.is_ok (&bytes))\n    0\n",
    );
    for wasm in [false, true] {
        let ir = ir(&program, llvm::Entry::Library, wasm);
        assert!(
            ir.contains("declare i64 @tsuzuri_os_read(ptr, i32, ptr, i64, i32)\n"),
            "{ir}"
        );
        assert!(!ir.contains("@tsuzuri_os_write"), "{ir}");
        assert!(!ir.contains("@tsuzuri_os_args"), "{ir}");
        for line in ir.lines().filter(|line| line.contains("@tsuzuri_os_")) {
            for attribute in ["readnone", "readonly", "memory("] {
                assert!(!line.contains(attribute), "{line}");
            }
        }
    }
    // The pure parts of Path, Os, and Random.Pcg need no runtime at all.
    let pure = module(
        "export def parent_length :: i64\nfn parent_length =\n    let path = \"a/b\"\n    match Path.up (&path) with\n    | Maybe.Some text -> text.length\n    | Maybe.None -> 0\n",
    );
    for wasm in [false, true] {
        let ir = ir(&pure, llvm::Entry::Library, wasm);
        assert!(!ir.contains("tsuzuri_os_"), "{ir}");
        assert!(!ir.contains("wasm-import-module"), "{ir}");
    }
}

#[test]
fn seeded_hash_containers_need_no_runtime_but_randomized_ones_do() {
    let seeded = module(
        "export def seeded :: i64\nfn seeded =\n    let map: HashMap<i64, i64> = HashMap.insert 1 2 (HashMap.with_seed 7i64u)\n    HashMap.len (&map) + HashMap.longest_probe (&map)\n",
    );
    for wasm in [false, true] {
        let ir = ir(&seeded, llvm::Entry::Library, wasm);
        assert!(!ir.contains("tsuzuri_os_"), "{ir}");
        assert!(!ir.contains("wasm-import-module"), "{ir}");
    }
    let randomized = module(
        "def main :: unit -> i32 = \\() ->\n    let! map = HashMap.randomized ()\n    let map: HashMap<i64, i64> = map\n    do! IO.puts (HashMap.len (&map))\n    0\n",
    );
    for wasm in [false, true] {
        let ir = ir(&randomized, llvm::Entry::Library, wasm);
        assert!(ir.contains("@tsuzuri_os_random"), "{ir}");
    }
}

#[test]
fn io_only_programs_keep_their_main() {
    for source in [
        "def main :: unit -> i32 = \\() ->\n    do! IO.puts \"hi\"\n    0\n",
        "do! IO.puts \"hi\"\n",
    ] {
        let program = module(source);
        let console = ir(&program, llvm::Entry::Console, false);
        assert!(!console.contains("tsuzuri_os_"), "{console}");
        assert!(!console.contains("tsuzuri_arguments"), "{console}");
        assert!(console.contains("define i32 @main() {"), "{console}");
        assert!(!console.contains("%argc"), "{console}");
    }
}

#[test]
fn args_entry_receives_argv() {
    let program = module(
        "def main :: unit -> i32 = \\() ->\n    let! args = Env.args ()\n    do! IO.puts (Result.is_ok (&args))\n    0\n",
    );
    let console = ir(&program, llvm::Entry::Console, false);
    assert!(
        console.contains("define i32 @main(i32 %argc, ptr %argv) {"),
        "{console}"
    );
    assert!(
        console.contains("call void @tsuzuri_os_set_args(i32 %argc, ptr %argv)"),
        "{console}"
    );
    assert!(
        console.contains("declare void @tsuzuri_os_set_args(i32, ptr)\n"),
        "{console}"
    );
    assert!(!console.contains("tsuzuri_arguments"), "{console}");
    // A library host calls `tsuzuri_os_set_args` itself.
    let library = ir(&program, llvm::Entry::Library, false);
    assert!(!library.contains("define i32 @main("), "{library}");
    // `main` can take its arguments and still read `Env.args`.
    let both = module(
        "def main :: Array<string> -> i32 = \\args ->\n    let! all = Env.args ()\n    do! IO.puts (Result.is_ok (&all))\n    args.length as i32\n",
    );
    let console = ir(&both, llvm::Entry::Console, false);
    let entry = function(&console, "define i32 @main(i32 %argc, ptr %argv) {");
    let set = entry
        .find("call void @tsuzuri_os_set_args(i32 %argc, ptr %argv)")
        .unwrap();
    let arguments = entry
        .find("call void @tsuzuri_arguments(i32 %argc, ptr %argv, ptr %slot)")
        .unwrap();
    assert!(set < arguments, "{entry}");
    assert!(
        console.contains("declare void @tsuzuri_arguments(i32, ptr, ptr)\n"),
        "{console}"
    );
}

#[test]
fn pcg_is_opaque() {
    let io = analyze("IO { work: \\() -> 42 }").unwrap_err();
    let pcg = analyze("Random.Pcg { state: 1i64u, increment: 2i64u }").unwrap_err();
    assert_eq!(io.code, "E1022");
    assert_eq!(pcg.code, io.code, "{}", pcg.message);
    for source in [
        "let generator = Random.pcg 1i64u 2i64u\ngenerator.state",
        "let generator = Random.pcg 1i64u 2i64u\n{ generator with increment = 2i64u }.state",
    ] {
        assert_eq!(analyze(source).unwrap_err().code, "E1022", "{source}");
    }
}

#[test]
fn file_handles_are_opaque_numbers_that_actions_can_hold() {
    for source in [
        "File.Handle { id: 1 }",
        "let handle = File.Handle { id: 1 }\n0",
    ] {
        assert_eq!(analyze(source).unwrap_err().code, "E1022", "{source}");
    }
    // A handle is Copy, so one IO action can hold it and several can share it.
    module(
        "def twice :: File.Handle -> IO<unit> =
    \\handle -> IO {
        let! first = File.close handle
        let! second = File.close handle
        do! IO.puts (Result.is_ok (&first))
        do! IO.puts (Result.is_ok (&second))
    }
def main :: unit -> i32 = \\() ->
    let! opened = File.open \"a\" File.Read
    do! IO.puts (Result.is_ok (&opened))
    0
",
    );
    let program = module(
        "def main :: unit -> i32 = \\() ->\n    let! opened = File.open \"a\" File.Read\n    do! IO.puts (Result.is_ok (&opened))\n    0\n",
    );
    for wasm in [false, true] {
        let ir = ir(&program, llvm::Entry::Library, wasm);
        assert!(
            ir.contains("declare i64 @tsuzuri_os_open(i32, ptr, i64, i32)\n"),
            "{ir}"
        );
        assert!(!ir.contains("@tsuzuri_os_close"), "{ir}");
    }
}

#[test]
fn exit_code_entry_returns_the_value() {
    // `main`'s value is the exit code.
    let main = module("def main :: unit -> i32 = \\() ->\n    do! IO.puts \"x\"\n    3i32\n");
    assert!(llvm::exit_code_entry(&main));
    let text = ir(&main, llvm::Entry::Console, false);
    let entry = function(&text, "define i32 @main() {");
    assert!(entry.contains("ret i32 %code"), "{entry}");
    let library = ir(&main, llvm::Entry::Library, false);
    let entry = function(&library, "define i32 @tsuzuri_main()");
    assert!(entry.contains("ret i32 %code"), "{entry}");
    // So is the `i32` of top-level `IO<i32>` code.
    let coded = module("do! IO.puts \"x\"\nreturn 3i32\n");
    assert!(llvm::exit_code_entry(&coded));
    let text = ir(&coded, llvm::Entry::Console, false);
    let entry = function(&text, "define i32 @tsuzuri_main()");
    assert!(!entry.contains("ret i32 0"), "{entry}");
    assert!(entry.contains("ret i32 %"), "{entry}");
    for source in [
        "do! IO.puts \"x\"\nreturn 3i64\n",
        "do! IO.puts \"x\"\n",
        "do! IO.puts \"x\"\nreturn 3i32u\n",
    ] {
        let plain = module(source);
        assert!(!llvm::exit_code_entry(&plain), "{source}");
        let text = ir(&plain, llvm::Entry::Console, false);
        assert!(
            function(&text, "define i32 @tsuzuri_main()").contains("ret i32 0"),
            "{source}"
        );
    }
}

#[test]
fn file_buffer_io_declares_direct_runtime_primitives_and_preserves_borrow_safety() {
    let program = module(
        "@no_alloc\ndef copy_once :: File.Handle -> File.Handle -> ref mut [ubyte..] -> Result<i64, Os.Error>\n\
         fn copy_once input output buf =\n\
         \x20   match File.read_into input buf with\n\
         \x20   | Result.Error error -> Result.Error error\n\
         \x20   | Result.Ok n ->\n\
         \x20       if n == 0 then Result.Ok 0\n\
         \x20       else\n\
         \x20           match File.write_slice output (ref buf[0 ..< n]) with\n\
         \x20           | Result.Ok _ -> Result.Ok n\n\
         \x20           | Result.Error error -> Result.Error error\n\
         def main :: unit -> i32 = \\() ->\n\
         \x20   let mut buf = [0ubyte, 0ubyte, 0ubyte, 0ubyte]\n\
         \x20   let _ = copy_once (File.stdin ()) (File.stdout ()) (ref mut buf)\n\
         \x20   0\n",
    );
    for wasm in [false, true] {
        let text = ir(&program, llvm::Entry::Library, wasm);
        assert!(
            text.contains("declare i64 @tsuzuri_os_read_into(i64, ptr, i64)\n"),
            "{text}"
        );
        assert!(
            text.contains("declare i64 @tsuzuri_os_write_slice(i64, ptr, i64)\n"),
            "{text}"
        );
        assert!(!text.contains("@tsuzuri_os_handle"), "{text}");
    }

    // Borrow safety: an exclusive slice of a local buffer cannot be captured in an unexecuted IO thunk.
    let escape_mut = analyze(
        "def bad :: File.Handle -> IO<Result<i64, Os.Error>>\n\
         fn bad handle =\n\
         \x20   let mut buf = [0ubyte, 0ubyte, 0ubyte, 0ubyte]\n\
         \x20   let view = ref mut buf\n\
         \x20   IO { return File.read_into handle view }\n\
         0\n",
    )
    .expect_err("ref mut [ubyte..] must not escape inside an IO thunk");
    assert_eq!(escape_mut.code, "E1005", "{}", escape_mut.message);

    // Borrow safety: a shared slice of a local buffer cannot escape its owning block in an IO thunk.
    let escape_ref = analyze(
        "def bad :: File.Handle -> IO<Result<unit, Os.Error>>\n\
         fn bad handle =\n\
         \x20   let buf = [1ubyte, 2ubyte, 3ubyte, 4ubyte]\n\
         \x20   let view = ref buf\n\
         \x20   IO { return File.write_slice handle view }\n\
         0\n",
    )
    .expect_err("ref [ubyte] must not escape its owning block inside an IO thunk");
    assert_eq!(escape_ref.code, "E1013", "{}", escape_ref.message);

    // Pure functions cannot call File.read_into or File.write_slice.
    let impure_read = analyze(
        "pure def bad :: File.Handle -> i64\n\
         fn bad handle =\n\
         \x20   let mut buf = [0ubyte]\n\
         \x20   match File.read_into handle (ref mut buf) with\n\
         \x20   | Result.Ok n -> n\n\
         \x20   | Result.Error _ -> 0\n\
         0\n",
    )
    .expect_err("File.read_into must be rejected in pure def");
    assert_eq!(impure_read.code, "E1029", "{}", impure_read.message);

    let impure_write = analyze(
        "pure def bad :: File.Handle -> i64\n\
         fn bad handle =\n\
         \x20   let buf = [1ubyte]\n\
         \x20   match File.write_slice handle (ref buf) with\n\
         \x20   | Result.Ok _ -> 1\n\
         \x20   | Result.Error _ -> 0\n\
         0\n",
    )
    .expect_err("File.write_slice must be rejected in pure def");
    assert_eq!(impure_write.code, "E1029", "{}", impure_write.message);
}

/// G79: a `File.close` of a handle that another call is using does not hand its descriptor number (Windows: its
/// `HANDLE` value) to a file opened meanwhile. `tests/os_runtime.c` compiles `src/runtime/os.c` with the system's
/// read and write replaced, so that the close and the open happen between the resolution of the handle and the
/// system call, and then lets two threads meet by chance.
#[test]
fn a_close_during_a_read_or_write_does_not_reach_another_file() {
    use std::process::Command;
    use std::time::{SystemTime, UNIX_EPOCH};
    let root = std::env::temp_dir().join(format!(
        "tsuzuri-os-runtime-{}-{}",
        std::process::id(),
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir_all(&root).unwrap();
    let clang = std::env::var_os("TSUZURI_CLANG").unwrap_or_else(|| "clang".into());
    let executable = root.join(format!("os-runtime{}", std::env::consts::EXE_SUFFIX));
    let built = Command::new(&clang)
        .args(["-Wall", "-Wextra", "-O1", "-g"])
        .arg(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/os_runtime.c"))
        .arg(if cfg!(windows) {
            "-lbcrypt"
        } else {
            "-pthread"
        })
        .arg("-o")
        .arg(&executable)
        .output()
        .unwrap();
    assert!(
        built.status.success(),
        "{}",
        String::from_utf8_lossy(&built.stderr)
    );
    let run = Command::new(&executable).arg(&root).output().unwrap();
    assert!(
        run.status.success(),
        "{:?}\n{}",
        run.status,
        String::from_utf8_lossy(&run.stderr)
    );
    assert_eq!(
        String::from_utf8_lossy(&run.stdout).trim_end(),
        "os_runtime: passed"
    );
    std::fs::remove_dir_all(root).unwrap();
}

fn pm35_temp_dir(label: &str) -> std::path::PathBuf {
    use std::time::{SystemTime, UNIX_EPOCH};
    let dir = std::env::temp_dir().join(format!(
        "tsuzuri-pm35-{label}-{}-{}",
        std::process::id(),
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// PM35: under `--allocator counting`, executing OS actions on 32-char heap paths (outside 15-byte
/// SSO) and UTF-16 Japanese paths performs **0** path-conversion `@tz.alloc` allocations across
/// `File.stat` (1 alloc of 24 B for metadata only), `File.open`/`File.write_slice`/`File.close`,
/// `File.read_all`, `Dir.ls`, `Env.var`, and `File.rm`.
#[test]
fn pm35_zero_path_allocations_under_counting_allocator() {
    use std::process::Command;

    let root = pm35_temp_dir("counting");
    let project = root.join("proj");
    std::fs::create_dir_all(&project).unwrap();

    let source = r#"
def fmt_stat :: own string -> own Alloc.Stats -> string = \tag used ->
    tag + ":" + str used.allocs + ":" + str used.bytes

def main :: unit -> i32 = \() ->
    let long_file = "pm35_thirty_two_char_file_00.bin"
    let long_read = "pm35_thirty_two_char_file_00.bin"
    let long_out = "pm35_thirty_two_char_out__00.bin"
    let long_dir = "pm35_thirty_two_char_dir__000001"
    let long_env = "PM35_THIRTY_TWO_CHAR_MISSING_VAR"
    let long_rm = "pm35_thirty_two_char_rm___00.bin"
    let jp_missing = "日本語のパス確認テスト用の存在しないファイル名です"
    let payload: [ubyte] = [65uy, 66uy, 67uy, 68uy]

    let act_stat = File.stat long_file
    let s1 = Alloc.snapshot ()
    let! st_long = act_stat
    let u_st = Alloc.since s1

    let act_open = File.open long_out File.Write
    let s2 = Alloc.snapshot ()
    let! o_long = act_open
    let u_open = Alloc.since s2

    let s3 = Alloc.snapshot ()
    let w_res = match o_long with
        | Result.Ok h -> File.write_slice h (ref payload)
        | Result.Error e -> Result.Error e
    let u_wslice = Alloc.since s3

    let act_close = match o_long with
        | Result.Ok h -> File.close h
        | Result.Error e -> IO.pure (Result.Error e)
    let s4 = Alloc.snapshot ()
    let! c_long = act_close
    let u_close = Alloc.since s4

    let act_read = File.read_all long_read
    let s5 = Alloc.snapshot ()
    let! r_long = act_read
    let u_read = Alloc.since s5

    let act_dir = Dir.ls long_dir
    let s6 = Alloc.snapshot ()
    let! d_long = act_dir
    let u_dir = Alloc.since s6

    let act_env = Env.var long_env
    let s7 = Alloc.snapshot ()
    let! e_long = act_env
    let u_env = Alloc.since s7

    let act_rm = File.rm long_rm
    let s8 = Alloc.snapshot ()
    let! rm_long = act_rm
    let u_rm = Alloc.since s8

    let act_jp = File.open jp_missing File.Read
    let s9 = Alloc.snapshot ()
    let! jp_res = act_jp
    let u_jp = Alloc.since s9

    let ok =
        Result.is_ok (ref st_long)
        && Result.is_ok (ref w_res)
        && Result.is_ok (ref c_long)
        && Result.is_ok (ref r_long)
        && Result.is_ok (ref d_long)
        && Result.is_ok (ref e_long)
        && Result.is_ok (ref rm_long)
        && Result.is_err (ref jp_res)
    do! IO.puts (if ok then "ok" else "fail")
    do! IO.puts (fmt_stat "stat" u_st)
    do! IO.puts (fmt_stat "open" u_open)
    do! IO.puts (fmt_stat "wslice" u_wslice)
    do! IO.puts (fmt_stat "close" u_close)
    do! IO.puts (fmt_stat "read" u_read)
    do! IO.puts (fmt_stat "dir" u_dir)
    do! IO.puts (fmt_stat "env" u_env)
    do! IO.puts (fmt_stat "rm" u_rm)
    do! IO.puts (fmt_stat "jp_open" u_jp)
    0
"#;
    std::fs::write(project.join("Main.tz"), source).unwrap();

    let tsuzuri = env!("CARGO_BIN_EXE_tsuzuri");
    let modes: &[(&str, &[&str])] = &[
        ("O0", &["-O0", "--allocator", "counting"]),
        ("O3", &["-O3", "--allocator", "counting"]),
        (
            "fast",
            &["--backend", "fast", "-O0", "--allocator", "counting"],
        ),
    ];

    for (label, flags) in modes {
        let exe = root.join(format!("counting-{label}{}", std::env::consts::EXE_SUFFIX));
        let build = Command::new(tsuzuri)
            .arg("build")
            .arg(&project)
            .args(*flags)
            .arg("-o")
            .arg(&exe)
            .output()
            .unwrap();
        assert!(
            build.status.success(),
            "build {label} failed:\n{}\n{}",
            String::from_utf8_lossy(&build.stdout),
            String::from_utf8_lossy(&build.stderr)
        );

        let work = root.join(format!("work-{label}"));
        std::fs::create_dir_all(&work).unwrap();
        std::fs::write(work.join("pm35_thirty_two_char_file_00.bin"), b"").unwrap();
        std::fs::write(work.join("pm35_thirty_two_char_rm___00.bin"), b"").unwrap();
        std::fs::create_dir_all(work.join("pm35_thirty_two_char_dir__000001")).unwrap();

        let run = Command::new(&exe)
            .current_dir(&work)
            .env_remove("PM35_THIRTY_TWO_CHAR_MISSING_VAR")
            .output()
            .unwrap();
        assert!(
            run.status.success(),
            "run {label} failed:\n{}\n{}",
            String::from_utf8_lossy(&run.stdout),
            String::from_utf8_lossy(&run.stderr)
        );
        let stdout = String::from_utf8_lossy(&run.stdout).replace("\r\n", "\n");
        let mut stats = std::collections::BTreeMap::new();
        let mut lines = stdout.lines();
        assert_eq!(lines.next(), Some("ok"), "{label}:\n{stdout}");
        for line in lines {
            let mut parts = line.split(':');
            let key = parts.next().unwrap();
            let allocs: i64 = parts.next().unwrap().parse().unwrap();
            let bytes: i64 = parts.next().unwrap().parse().unwrap();
            stats.insert(key.to_owned(), (allocs, bytes));
        }

        // File.stat allocates only the 24-byte metadata record (0 bytes for path conversion).
        assert_eq!(
            stats["stat"],
            (1, 24),
            "{label}: stat expected (1, 24), got {:?}",
            stats["stat"]
        );
        for key in [
            "open", "wslice", "close", "read", "dir", "env", "rm", "jp_open",
        ] {
            assert_eq!(
                stats[key],
                (0, 0),
                "{label}: expected 0 path-conversion allocations for {key}, got {:?}",
                stats[key]
            );
        }
        assert_eq!(
            std::fs::read(work.join("pm35_thirty_two_char_out__00.bin")).unwrap(),
            b"ABCD"
        );
    }

    std::fs::remove_dir_all(root).unwrap();
}

/// PM35: end-to-end boundary tests across native (`-O0`, `-O3`, `--backend fast`) and
/// `--wasm-host wasi` (`-O0`, `-O3`): UTF-8 lengths `0, 15, 247, 248, 260, 320, 510, 511, 512, 513,
/// 4096`, Latin-1 non-ASCII (`é`), BMP Japanese (`日`), surrogate pairs (`😀`), lone high/low
/// surrogates (`Os.InvalidEncoding`), leading/middle/trailing NUL (`Os.InvalidInput`), and
/// surrogate-before-NUL priority when a path contains both (both orders, short and > 512 B).
#[test]
fn pm35_path_transcoding_boundaries_and_error_priority() {
    use std::process::Command;

    let root = pm35_temp_dir("boundaries");
    let project = root.join("proj");
    std::fs::create_dir_all(&project).unwrap();

    let source = r#"
def repeat_unit :: own i16u -> own i64 -> string = \unit count ->
    String.of_u16 (new [i16u](count, \_ -> unit))

def repeat_pair :: own i16u -> own i16u -> own i64 -> string = \hi lo count ->
    String.of_u16 (new [i16u](count * 2, \i -> if i % 2 == 0 then hi else lo))

def is_invalid_encoding :: ref Os.Error -> bool = \e ->
    e.code == 0i32 && (match e.kind with | Os.InvalidEncoding -> true | _ -> false)

def is_invalid_input :: ref Os.Error -> bool = \e ->
    e.code == 0i32 && (match e.kind with | Os.InvalidInput -> true | _ -> false)

def expect_enc_stat :: own string -> IO<bool> = \p -> IO {
    let! r = File.stat p
    return match r with | Result.Error e -> is_invalid_encoding (ref e) | _ -> false
}

def expect_inp_stat :: own string -> IO<bool> = \p -> IO {
    let! r = File.stat p
    return match r with | Result.Error e -> is_invalid_input (ref e) | _ -> false
}

def expect_env :: own string -> own string -> IO<bool> = \name expected -> IO {
    let! r = Env.var name
    return match r with
        | Result.Ok (Maybe.Some v) -> v == expected
        | _ -> false
}

def make_nested_ascii :: own string -> own i64 -> IO<string> = \prefix target_len -> IO {
    let mut cur = prefix
    let! _ = Dir.make (strdup (ref cur))
    while cur.length + 1 + 60 < target_len do
        let seg = repeat_unit 97us 60
        cur = cur + "/" + seg
        let! _ = Dir.make (strdup (ref cur))
    let rem = target_len - cur.length - 1
    let leaf = repeat_unit 120us rem
    return cur + "/" + leaf
}

def check_fs_roundtrip :: own string -> own string -> IO<bool> = \path payload -> IO {
    let! w = File.writes (strdup (ref path)) (strdup (ref payload))
    let! st = File.stat (strdup (ref path))
    let! rd = File.reads (strdup (ref path))
    let! op = File.open (strdup (ref path)) File.Read
    let! cl = match op with
        | Result.Ok h -> File.close h
        | Result.Error e -> IO.pure (Result.Error e)
    let! rm = File.rm path
    let rd_ok = match rd with | Result.Ok s -> s == payload | _ -> false
    return Result.is_ok (ref w) && Result.is_ok (ref st) && rd_ok && Result.is_ok (ref cl) && Result.is_ok (ref rm)
}

def main :: unit -> i32 = \() ->
    let mut ok = true

    // 1. Lone high / low / unpaired high surrogate -> InvalidEncoding (code 0) across APIs.
    let lone_hi = String.of_u16 [0xD800us]
    let lone_lo = String.of_u16 [0xDC00us]
    let bad_hi = String.of_u16 [0xD800us, 65us]
    let! e1 = expect_enc_stat (strdup (ref lone_hi))
    let! e2 = expect_enc_stat (strdup (ref lone_lo))
    let! e3 = expect_enc_stat bad_hi
    let! e4 = File.open (strdup (ref lone_hi)) File.Read
    let! e5 = Dir.ls (strdup (ref lone_lo))
    let! e6 = Env.var (strdup (ref lone_hi))
    let! e7 = Process.run lone_hi [] []
    if !(e1 && e2 && e3
        && (match e4 with | Result.Error e -> is_invalid_encoding (ref e) | _ -> false)
        && (match e5 with | Result.Error e -> is_invalid_encoding (ref e) | _ -> false)
        && (match e6 with | Result.Error e -> is_invalid_encoding (ref e) | _ -> false)
        && (match e7 with | Result.Error e -> is_invalid_encoding (ref e) | _ -> false)) then
        do! IO.puts "fail:surrogates"
        ok = false

    // 2. Leading, middle, trailing NUL (both Latin-1 and UTF-16) -> InvalidInput (code 0).
    let nul_lead_l1 = "\u0000abc"
    let nul_mid_l1 = "ab\u0000cd"
    let nul_trail_l1 = "abc\u0000"
    let nul_lead_u16 = String.of_u16 [0us, 0x65E5us, 97us]
    let nul_mid_u16 = String.of_u16 [0x65E5us, 0us, 97us]
    let nul_trail_u16 = String.of_u16 [0x65E5us, 97us, 0us]
    let! n1 = expect_inp_stat nul_lead_l1
    let! n2 = expect_inp_stat nul_mid_l1
    let! n3 = expect_inp_stat nul_trail_l1
    let! n4 = expect_inp_stat nul_lead_u16
    let! n5 = expect_inp_stat nul_mid_u16
    let! n6 = expect_inp_stat nul_trail_u16
    let! n7 = Env.var "A\u0000B"
    let! n8 = Env.var ""
    if !(n1 && n2 && n3 && n4 && n5 && n6
        && (match n7 with | Result.Error e -> is_invalid_input (ref e) | _ -> false)
        && (match n8 with | Result.Error e -> is_invalid_input (ref e) | _ -> false)) then
        do! IO.puts "fail:nul"
        ok = false

    // 3. Surrogate-before-NUL priority (short and > 512 B, both orders).
    let both_nul_first = String.of_u16 [0us, 97us, 0xD800us]
    let both_surr_first = String.of_u16 [0xDC00us, 97us, 0us]
    let long_nul_before_surr = String.of_u16 (new [i16u](600, \i -> if i == 10 then 0us elif i == 580 then 0xD800us else 97us))
    let long_nul_550_surr_580 = String.of_u16 (new [i16u](600, \i -> if i == 550 then 0us elif i == 580 then 0xDC00us else 97us))
    let long_only_nul_550 = String.of_u16 (new [i16u](600, \i -> if i == 550 then 0us else 97us))
    let! p1 = expect_enc_stat both_nul_first
    let! p2 = expect_enc_stat both_surr_first
    let! p3 = expect_enc_stat long_nul_before_surr
    let! p4 = expect_enc_stat long_nul_550_surr_580
    let! p5 = expect_inp_stat long_only_nul_550
    let! p6 = Env.var (String.of_u16 [65us, 61us, 0xD800us])
    if !(p1 && p2 && p3 && p4 && p5
        && (match p6 with | Result.Error e -> is_invalid_encoding (ref e) | _ -> false)) then
        do! IO.puts "fail:priority"
        ok = false

    // 4. Env.var boundaries: ASCII 15, 247, 248, 260, 320, 510, 511, 512, 513, 4096;
    //    Latin-1 non-ASCII (0xE9 -> 2 B) 510..513; BMP Japanese (3 B) 510..513; Emoji (4 B) 508..513.
    let! v15 = expect_env (repeat_unit 65us 15) "v15"
    let! v247 = expect_env (repeat_unit 66us 247) "v247"
    let! v248 = expect_env (repeat_unit 67us 248) "v248"
    let! v260 = expect_env (repeat_unit 68us 260) "v260"
    let! v320 = expect_env (repeat_unit 69us 320) "v320"
    let! v510 = expect_env (repeat_unit 70us 510) "v510"
    let! v511 = expect_env (repeat_unit 71us 511) "v511"
    let! v512 = expect_env (repeat_unit 72us 512) "v512"
    let! v513 = expect_env (repeat_unit 73us 513) "v513"
    let! v4096 = expect_env (repeat_unit 74us 4096) "v4096"
    let! vl510 = expect_env (repeat_unit 0x00E9us 255) "vl510"
    let! vl511 = expect_env (repeat_unit 0x00E9us 255 + "a") "vl511"
    let! vl512 = expect_env (repeat_unit 0x00E9us 256) "vl512"
    let! vl513 = expect_env (repeat_unit 0x00E9us 256 + "a") "vl513"
    let! vj510 = expect_env (repeat_unit 0x65E5us 170) "vj510"
    let! vj511 = expect_env (repeat_unit 0x65E5us 170 + "a") "vj511"
    let! vj512 = expect_env (repeat_unit 0x65E5us 170 + "ab") "vj512"
    let! vj513 = expect_env (repeat_unit 0x65E5us 171) "vj513"
    let! ve508 = expect_env (repeat_pair 0xD83Dus 0xDE00us 127) "ve508"
    let! ve511 = expect_env (repeat_pair 0xD83Dus 0xDE00us 127 + "abc") "ve511"
    let! ve512 = expect_env (repeat_pair 0xD83Dus 0xDE00us 128) "ve512"
    let! ve513 = expect_env (repeat_pair 0xD83Dus 0xDE00us 128 + "a") "ve513"
    if !(v15 && v247 && v248 && v260 && v320 && v510 && v511 && v512 && v513 && v4096
        && vl510 && vl511 && vl512 && vl513
        && vj510 && vj511 && vj512 && vj513
        && ve508 && ve511 && ve512 && ve513) then
        do! IO.puts "fail:env"
        ok = false

    // 5. Filesystem paths: 0 (error), 15, 247, 248, 260, 320, 510, 511, 512, 513, Unicode, and 4096 (error).
    let! f0 = File.stat ""
    let! f15 = check_fs_roundtrip "abcdefghijklmno" "len15"
    let! host_env = Env.var "TZ_WASI_WIN_HOST"
    let host_max_path = match host_env with
        | Result.Ok (Maybe.Some _) -> true
        | _ -> false
    let! f247 = IO { if host_max_path then return true else let! p = make_nested_ascii "n247" 247; return! check_fs_roundtrip p "len247" }
    let! f248 = IO { if host_max_path then return true else let! p = make_nested_ascii "n248" 248; return! check_fs_roundtrip p "len248" }
    let! f260 = IO { if host_max_path then return true else let! p = make_nested_ascii "n260" 260; return! check_fs_roundtrip p "len260" }
    let! f320 = IO { if host_max_path then return true else let! p = make_nested_ascii "n320" 320; return! check_fs_roundtrip p "len320" }
    let! f510 = IO { if host_max_path then return true else let! p = make_nested_ascii "n510" 510; return! check_fs_roundtrip p "len510" }
    let! f511 = IO { if host_max_path then return true else let! p = make_nested_ascii "n511" 511; return! check_fs_roundtrip p "len511" }
    let! f512 = IO { if host_max_path then return true else let! p = make_nested_ascii "n512" 512; return! check_fs_roundtrip p "len512" }
    let! f513 = IO { if host_max_path then return true else let! p = make_nested_ascii "n513" 513; return! check_fs_roundtrip p "len513" }
    let! f_lat = check_fs_roundtrip "café_éé.txt" "lat1"
    let! f_jp = check_fs_roundtrip "日本語ファイル.txt" "jp"
    let! f_em = check_fs_roundtrip "emoji_😀_test.txt" "emoji"
    let! f4096 = File.stat (repeat_unit 97us 4096)
    if !Result.is_err (ref f0) then do! IO.puts "fail:f0"
    if !f15 then do! IO.puts "fail:f15"
    if !f247 then do! IO.puts "fail:f247"
    if !f248 then do! IO.puts "fail:f248"
    if !f260 then do! IO.puts "fail:f260"
    if !f320 then do! IO.puts "fail:f320"
    if !f510 then do! IO.puts "fail:f510"
    if !f511 then do! IO.puts "fail:f511"
    if !f512 then do! IO.puts "fail:f512"
    if !f513 then do! IO.puts "fail:f513"
    if !f_lat then do! IO.puts "fail:f_lat"
    if !f_jp then do! IO.puts "fail:f_jp"
    if !f_em then do! IO.puts "fail:f_em"
    if !Result.is_err (ref f4096) then do! IO.puts "fail:f4096"
    if !(Result.is_err (ref f0) && f15 && f247 && f248 && f260 && f320
        && f510 && f511 && f512 && f513 && f_lat && f_jp && f_em && Result.is_err (ref f4096)) then
        do! IO.puts "fail:fs"
        ok = false

    do! IO.puts (if ok then "all_passed" else "failed")
    if ok then 0i32 else 1i32
"#;
    std::fs::write(project.join("Main.tz"), source).unwrap();

    let env_pairs: Vec<(String, &'static str)> = vec![
        ("A".repeat(15), "v15"),
        ("B".repeat(247), "v247"),
        ("C".repeat(248), "v248"),
        ("D".repeat(260), "v260"),
        ("E".repeat(320), "v320"),
        ("F".repeat(510), "v510"),
        ("G".repeat(511), "v511"),
        ("H".repeat(512), "v512"),
        ("I".repeat(513), "v513"),
        ("J".repeat(4096), "v4096"),
        ("\u{00E9}".repeat(255), "vl510"),
        (format!("{}a", "\u{00E9}".repeat(255)), "vl511"),
        ("\u{00E9}".repeat(256), "vl512"),
        (format!("{}a", "\u{00E9}".repeat(256)), "vl513"),
        ("\u{65E5}".repeat(170), "vj510"),
        (format!("{}a", "\u{65E5}".repeat(170)), "vj511"),
        (format!("{}ab", "\u{65E5}".repeat(170)), "vj512"),
        ("\u{65E5}".repeat(171), "vj513"),
        ("\u{1F600}".repeat(127), "ve508"),
        (format!("{}abc", "\u{1F600}".repeat(127)), "ve511"),
        ("\u{1F600}".repeat(128), "ve512"),
        (format!("{}a", "\u{1F600}".repeat(128)), "ve513"),
    ];

    let tsuzuri = env!("CARGO_BIN_EXE_tsuzuri");

    // Native runs: -O0, -O3, and --backend fast.
    let native_modes: &[(&str, &[&str])] = &[
        ("native-O0", &["-O0"]),
        ("native-O3", &["-O3"]),
        ("native-fast", &["--backend", "fast", "-O0"]),
    ];
    for (label, flags) in native_modes {
        let exe = root.join(format!("bound-{label}{}", std::env::consts::EXE_SUFFIX));
        let build = Command::new(tsuzuri)
            .arg("build")
            .arg(&project)
            .args(*flags)
            .arg("-o")
            .arg(&exe)
            .output()
            .unwrap();
        assert!(
            build.status.success(),
            "build {label} failed:\n{}\n{}",
            String::from_utf8_lossy(&build.stdout),
            String::from_utf8_lossy(&build.stderr)
        );
        let work = root.join(format!("work-{label}"));
        std::fs::create_dir_all(&work).unwrap();
        let mut cmd = Command::new(&exe);
        cmd.current_dir(&work);
        for (k, v) in &env_pairs {
            cmd.env(k, v);
        }
        let run = cmd.output().unwrap();
        let stdout = String::from_utf8_lossy(&run.stdout).replace("\r\n", "\n");
        assert!(
            run.status.success() && stdout.trim() == "all_passed",
            "run {label} failed (status {:?}):\nstdout:\n{stdout}\nstderr:\n{}",
            run.status,
            String::from_utf8_lossy(&run.stderr)
        );
    }

    // WASI runs: --target wasm32 --wasm-host wasi at -O0 and -O3.
    let mut env_json = String::from("{");
    for (index, (k, v)) in env_pairs.iter().enumerate() {
        if index > 0 {
            env_json.push(',');
        }
        env_json.push('"');
        env_json.push_str(k);
        env_json.push_str("\":\"");
        env_json.push_str(v);
        env_json.push('"');
    }
    if cfg!(windows) {
        // Node.js's bundled uvwasi host resolver on Windows enforces host MAX_PATH (260) without \\?\;
        // native Windows (-O0/-O3/fast) and POSIX WASI (-O0/-O3) run f247..f513 in full, while Windows
        // WASI still exercises tz_wasi_path_init 15..4096 B via Env.var, priority (> 512 B), f0..f15, Unicode, and f4096.
        env_json.push_str(",\"TZ_WASI_WIN_HOST\":\"1\"");
    }
    env_json.push('}');
    let wasi_host = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/os-wasi-host.mjs");

    for opt in ["-O0", "-O3"] {
        let wasm = root.join(format!("bound-wasi{opt}.wasm"));
        let build = Command::new(tsuzuri)
            .args([
                "build",
                project.to_str().unwrap(),
                "--target",
                "wasm32",
                "--wasm-host",
                "wasi",
                opt,
                "-o",
                wasm.to_str().unwrap(),
            ])
            .output()
            .unwrap();
        assert!(
            build.status.success(),
            "build wasi {opt} failed:\n{}\n{}",
            String::from_utf8_lossy(&build.stdout),
            String::from_utf8_lossy(&build.stderr)
        );
        let work = root.join(format!("work-wasi{opt}"));
        std::fs::create_dir_all(&work).unwrap();
        let run = Command::new("node")
            .args([
                "--no-warnings",
                wasi_host,
                wasm.to_str().unwrap(),
                "/work",
                work.to_str().unwrap(),
            ])
            .env("TZ_WASI_ENV", &env_json)
            .output()
            .unwrap();
        let stdout = String::from_utf8_lossy(&run.stdout).replace("\r\n", "\n");
        assert!(
            run.status.success() && stdout.trim() == "all_passed",
            "run wasi {opt} failed (status {:?}):\nstdout:\n{stdout}\nstderr:\n{}",
            run.status,
            String::from_utf8_lossy(&run.stderr)
        );
    }

    std::fs::remove_dir_all(root).unwrap();
}
