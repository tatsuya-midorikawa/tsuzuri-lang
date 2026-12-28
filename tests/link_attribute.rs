//! W17: per-`extern` `@link("name")` system libraries and Windows `dllimport`.

use std::fs;
use std::path::PathBuf;
use std::process::Command;
use std::time::{SystemTime, UNIX_EPOCH};

use tsuzuri::diagnostic::DiagnosticKind;
use tsuzuri::driver::LinkInputs;
use tsuzuri::syntax::SourceKind;
use tsuzuri::target::{Platform, PlatformScope, Triple};
use tsuzuri::{analyze, formatter, llvm};

fn check_err(source: &str) -> tsuzuri::diagnostic::Diagnostic {
    analyze(source).expect_err(source)
}

#[test]
fn link_attribute_parses_and_checks_names() {
    let ok = "\
@link(\"user32\")
extern \"MessageBeep\" def beep :: i32u -> i32

@trusted @link(\"gdi32\")
extern \"GdiFlush\" def flush_one :: unit -> bool

@link(\"gdi32\")
@trusted
extern \"env\" \"GdiSetBatchLimit\" def set_batch :: i32u -> i32u

def main :: unit -> i32 = \\() -> 0i
";
    let module = analyze(ok).expect("valid @link declarations must pass check");
    assert_eq!(
        module
            .link_libraries
            .get("MessageBeep")
            .map(|s| s.iter().map(String::as_str).collect::<Vec<_>>()),
        Some(vec!["user32"])
    );
    assert_eq!(
        module
            .link_libraries
            .get("GdiFlush")
            .map(|s| s.iter().map(String::as_str).collect::<Vec<_>>()),
        Some(vec!["gdi32"])
    );
    assert_eq!(
        module
            .link_libraries
            .get("GdiSetBatchLimit")
            .map(|s| s.iter().map(String::as_str).collect::<Vec<_>>()),
        Some(vec!["gdi32"])
    );
    // Formatter preserves `@link(...)` byte-for-byte.
    let formatted = formatter::format_source("Main.tz", ok, SourceKind::Code)
        .expect("format ok")
        .formatted;
    assert_eq!(formatted, ok);

    // M22 interaction: `@link` on the line right after a bodyless extern starts the next declaration.
    let consecutive = "\
extern \"abs\" def c_abs :: i32 -> i32
@link(\"gdi32\")
extern \"GdiFlush\" def gdi_flush :: unit -> bool
def main :: unit -> i32 = \\() -> c_abs 0i32
";
    assert!(analyze(consecutive).is_ok());

    // Syntax errors (`E0002` `link_attribute_syntax`).
    for bad_syntax in [
        "@link\nextern \"f\" def f :: unit -> i32\n0\n",
        "@link()\nextern \"f\" def f :: unit -> i32\n0\n",
        "@link(user32)\nextern \"f\" def f :: unit -> i32\n0\n",
        "@link(\"a\", \"b\")\nextern \"f\" def f :: unit -> i32\n0\n",
    ] {
        let err = check_err(bad_syntax);
        assert_eq!(err.code, "E0002", "{bad_syntax}: {err:?}");
        assert_eq!(
            err.kind,
            Some(DiagnosticKind::LinkAttributeSyntax.id()),
            "{bad_syntax}: {err:?}"
        );
    }

    // Invalid library names (`E1008` `link_invalid_name`).
    for bad_name in [
        "\"libuser32\"",
        "\"user32.lib\"",
        "\"../x\"",
        "\"C:/x\"",
        "\"\"",
    ] {
        let src = format!("@link({bad_name})\nextern \"f\" def f :: unit -> i32\n0\n");
        let err = check_err(&src);
        assert_eq!(err.code, "E1008", "{src}: {err:?}");
        assert_eq!(
            err.kind,
            Some(DiagnosticKind::LinkInvalidName.id()),
            "{src}: {err:?}"
        );
    }

    // Misplaced `@link` (`E0002` `misplaced_link_attribute`).
    for misplaced in [
        "@link(\"m\")\ndef f :: i32 -> i32 = \\x -> x\n0\n",
        "@link(\"m\")\nexport def f :: i32 -> i32 = \\x -> x\n",
        "@link(\"m\")\nextern type H\n0\n",
        "record P { x: i32 }\n@link(\"m\")\nextern view def r :: i64 -> P\n0\n",
    ] {
        let err = check_err(misplaced);
        assert_eq!(err.code, "E0002", "{misplaced}: {err:?}");
        assert_eq!(
            err.kind,
            Some(DiagnosticKind::MisplacedLinkAttribute.id()),
            "{misplaced}: {err:?}"
        );
    }

    // Implicit `tsuzuri_host_` symbol (`E1008` `link_needs_symbol`).
    let no_sym = check_err("@link(\"user32\")\nextern def host_fn :: unit -> i32\n0\n");
    assert_eq!(no_sym.code, "E1008");
    assert_eq!(no_sym.kind, Some(DiagnosticKind::LinkNeedsSymbol.id()));

    // Duplicate `@link` (`E1008` `link_repeated`).
    let dup =
        check_err("@link(\"user32\")\n@link(\"gdi32\")\nextern \"f\" def f :: unit -> i32\n0\n");
    assert_eq!(dup.code, "E1008");
    assert_eq!(dup.kind, Some(DiagnosticKind::LinkRepeated.id()));
}

#[test]
fn dllimport_follows_the_symbol() {
    let source = "\
@link(\"gdi32\")
extern \"GdiFlush\" def flush_a :: unit -> i32
extern \"GdiFlush\" def flush_b :: unit -> bool
extern \"PlainHost\" def plain :: unit -> i32

export def run_all :: i32 -> i32 = \\n ->
    let a = flush_a ()
    let b = if flush_b () then 1i32 else 0i32
    n + a + b + plain ()
";
    let module = analyze(source).unwrap();

    for platform in [
        Platform::new(Some(Triple::X86_64WindowsMsvc)),
        Platform::new(Some(Triple::Aarch64WindowsMsvc)),
        Platform::new(Some(Triple::X86_64WindowsGnu)),
    ] {
        let _guard = PlatformScope::enter(platform);
        let ir = llvm::emit(&module, llvm::Entry::Library).unwrap();
        assert_eq!(ir, llvm::emit(&module, llvm::Entry::Library).unwrap());
        let gdi_decls: Vec<&str> = ir
            .lines()
            .filter(|line| line.starts_with("declare ") && line.contains("@GdiFlush("))
            .collect();
        assert_eq!(gdi_decls, vec!["declare dllimport i32 @GdiFlush()"], "{ir}");
        assert!(
            ir.lines().any(|line| line == "declare i32 @PlainHost()"),
            "{ir}"
        );
    }

    {
        let _guard = PlatformScope::enter(Platform::new(Some(Triple::X86_64LinuxGnu)));
        let ir = llvm::emit(&module, llvm::Entry::Library).unwrap();
        assert!(
            ir.lines().any(|line| line == "declare i32 @GdiFlush()"),
            "{ir}"
        );
        assert!(!ir.contains("dllimport"), "{ir}");
    }
}

#[test]
fn wasm_rejects_reached_link_externs() {
    let unreached = "\
@link(\"gdi32\")
extern \"GdiFlush\" def gdi_flush :: unit -> bool

export def add_one :: i32 -> i32 = \\x -> x + 1i32
";
    let m_unreached = analyze(unreached).unwrap();
    assert!(llvm::emit_target(&m_unreached, llvm::Entry::Library, true).is_ok());

    let reached = "\
@link(\"gdi32\")
extern \"GdiFlush\" def gdi_flush :: unit -> bool

export def call_flush :: i32 -> i32 = \\x -> if gdi_flush () then x else 0i32
";
    let m_reached = analyze(reached).unwrap();
    let err = llvm::emit_target(&m_reached, llvm::Entry::Library, true).unwrap_err();
    assert_eq!(err.code, "E2000");
    assert_eq!(err.kind, Some(DiagnosticKind::LinkAttributeWasm.id()));
    assert!(err.message.contains("@link(\"gdi32\")"), "{}", err.message);
}

#[test]
fn only_reached_symbols_add_libraries() {
    let source = "\
@link(\"gdi32\")
extern \"GdiFlush\" def gdi_flush :: unit -> bool
@link(\"no_such_library\")
extern \"NeverCalled\" def never_called :: unit -> i32

def main :: unit -> i32 = \\() -> if gdi_flush () then 7i32 else 8i32
";
    let module = analyze(source).unwrap();
    let ir = llvm::emit(&module, llvm::Entry::Console).unwrap();
    assert_eq!(
        tsuzuri::driver::system_libraries(&module, &ir, &LinkInputs::default()),
        vec!["gdi32".to_owned()]
    );
    // Combining `-l gdi32` with `@link("gdi32")` deduplicates without error.
    let explicit = LinkInputs {
        libraries: vec!["gdi32".into()],
        ..LinkInputs::default()
    };
    explicit.check_shape().unwrap();
    assert!(tsuzuri::driver::system_libraries(&module, &ir, &explicit).is_empty());
}

#[test]
fn link_attribute_keeps_the_build_cache() {
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let root: PathBuf =
        std::env::temp_dir().join(format!("tsuzuri-w17-cache-{}-{stamp}", std::process::id()));
    fs::create_dir_all(&root).unwrap();
    let src = root.join("Main.tz");
    let lib_dir = root.join("lib");
    fs::create_dir_all(&lib_dir).unwrap();
    let archive_name = if cfg!(windows) {
        "tzdemo.lib"
    } else {
        "libtzdemo.a"
    };
    fs::write(lib_dir.join(archive_name), b"!<arch>\n").unwrap();
    fs::write(
        &src,
        "@trusted @link(\"tzdemo\")\nextern \"demo_cache_fn\" def c_demo :: f64 -> f64\ndef main :: unit -> i32 = \\() -> if c_demo 0.0 > 0.5 then 0i32 else 1i32\n",
    )
    .unwrap();
    let cache_dir = root.join("cache");
    let log_file = root.join("clang.log");

    // Build a tiny cross-platform fake clang binary using rustc so it runs identically on Unix and Windows.
    let fake_src = root.join("fake_clang.rs");
    let fake_bin = root.join(if cfg!(windows) {
        "fake-clang.exe"
    } else {
        "fake-clang"
    });
    fs::write(
        &fake_src,
        r#"
use std::io::Write;
fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.iter().any(|a| a == "--version") {
        println!("clang version 22.0.0-fake");
        return;
    }
    if let Ok(log) = std::env::var("FAKE_CLANG_LOG") {
        let mut f = std::fs::OpenOptions::new().create(true).append(true).open(log).unwrap();
        writeln!(f, "clang {}", args.join(" ")).unwrap();
    }
    if let Some(pos) = args.iter().position(|a| a == "-o") {
        if let Some(out) = args.get(pos + 1) {
            std::fs::write(out, b"fake-binary").unwrap();
        }
    }
}
"#,
    )
    .unwrap();
    let rustc = std::env::var("RUSTC").unwrap_or_else(|_| "rustc".into());
    let compiled = Command::new(rustc)
        .arg(&fake_src)
        .arg("-o")
        .arg(&fake_bin)
        .output()
        .expect("compile fake clang with rustc");
    assert!(
        compiled.status.success(),
        "{}",
        String::from_utf8_lossy(&compiled.stderr)
    );

    let out_exe = root.join(if cfg!(windows) { "app.exe" } else { "app" });
    let run_build = || {
        let out = Command::new(env!("CARGO_BIN_EXE_tsuzuri"))
            .args([
                "build",
                src.to_str().unwrap(),
                "-o",
                out_exe.to_str().unwrap(),
            ])
            .env("TSUZURI_CLANG", &fake_bin)
            .env("TSUZURI_CACHE_DIR", &cache_dir)
            .env("FAKE_CLANG_LOG", &log_file)
            .env("LIBRARY_PATH", &lib_dir)
            .env("LIB", &lib_dir)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        fs::read_to_string(&log_file)
            .unwrap_or_default()
            .lines()
            .count()
    };

    let first_calls = run_build();
    assert!(first_calls >= 1);
    let log_text = fs::read_to_string(&log_file).unwrap();
    assert!(
        log_text.contains("-ltzdemo"),
        "expected -ltzdemo in: {log_text}"
    );
    // Second build must hit the build cache (0 additional clang invocations).
    let second_calls = run_build();
    assert_eq!(second_calls, first_calls, "expected cache hit:\n{log_text}");

    let _ = fs::remove_dir_all(root);
}

#[test]
fn framework_link_attribute_parses_and_checks_names() {
    let ok = "\
extern type copy CFString

@trusted @link(framework = \"AppKit\")
extern \"NSApplicationLoad\" def app_load :: unit -> unit

@trusted @link(framework = \"Foundation\")
extern \"NSDefaultRunLoopMode\" view def run_loop_mode :: unit -> CFString

def main :: unit -> i32 = \\() -> 0i
";
    let module = analyze(ok).expect("valid @link(framework = ...) declarations must check");
    assert_eq!(
        module
            .link_frameworks
            .get("NSApplicationLoad")
            .map(|s| s.iter().map(String::as_str).collect::<Vec<_>>()),
        Some(vec!["AppKit"])
    );
    assert_eq!(
        module
            .link_frameworks
            .get("NSDefaultRunLoopMode")
            .map(|s| s.iter().map(String::as_str).collect::<Vec<_>>()),
        Some(vec!["Foundation"])
    );
    let formatted = formatter::format_source("Main.tz", ok, SourceKind::Code)
        .expect("format ok")
        .formatted;
    assert_eq!(formatted, ok);

    for bad_syntax in [
        "@link(framework)\nextern \"f\" def f :: unit -> i32\n0\n",
        "@link(framework = AppKit)\nextern \"f\" def f :: unit -> i32\n0\n",
        "@link(frameworks = \"AppKit\")\nextern \"f\" def f :: unit -> i32\n0\n",
    ] {
        let err = check_err(bad_syntax);
        assert_eq!(err.code, "E0002", "{bad_syntax}: {err:?}");
        assert_eq!(
            err.kind,
            Some(DiagnosticKind::LinkAttributeSyntax.id()),
            "{bad_syntax}: {err:?}"
        );
    }

    for bad_name in ["\"AppKit.framework\"", "\"../AppKit\"", "\"\""] {
        let src = format!("@link(framework = {bad_name})\nextern \"f\" def f :: unit -> i32\n0\n");
        let err = check_err(&src);
        assert_eq!(err.code, "E1008", "{src}: {err:?}");
        assert_eq!(
            err.kind,
            Some(DiagnosticKind::LinkInvalidName.id()),
            "{src}: {err:?}"
        );
    }
}

#[test]
fn only_reached_symbols_add_frameworks_and_macos_only() {
    let source = "\
extern type copy CFString

@trusted @link(framework = \"AppKit\")
extern \"NSApplicationLoad\" def app_load :: unit -> unit

@trusted @link(framework = \"Metal\")
extern \"MTLCreateSystemDefaultDevice\" def mtl_dev :: unit -> i64

@trusted @link(framework = \"Foundation\")
extern \"NSDefaultRunLoopMode\" view def run_loop_mode :: unit -> CFString

@trusted
extern \"CFStringGetLength\" def cf_len :: CFString -> i64

def main :: unit -> i32 = \\() ->
    app_load ()
    cf_len (run_loop_mode ()) as i32
";
    let module = analyze(source).unwrap();
    {
        let _guard = PlatformScope::enter(Platform::new(Some(Triple::Aarch64AppleDarwin)));
        let ir = llvm::emit(&module, llvm::Entry::Console).unwrap();
        assert_eq!(
            tsuzuri::driver::system_frameworks(&module, &ir, &LinkInputs::default()),
            vec!["AppKit".to_owned(), "Foundation".to_owned()]
        );
        let explicit = LinkInputs {
            frameworks: vec!["AppKit".into()],
            ..LinkInputs::default()
        };
        assert_eq!(
            tsuzuri::driver::system_frameworks(&module, &ir, &explicit),
            vec!["Foundation".to_owned()]
        );
    }

    // Wasm rejects reached `@link(framework = ...)`, while unreached succeeds.
    let unreached = "\
@trusted @link(framework = \"AppKit\")
extern \"NSApplicationLoad\" def app_load :: unit -> unit
export def ok :: i32 -> i32 = \\x -> x + 1i32
";
    let m_unreached = analyze(unreached).unwrap();
    assert!(llvm::emit_target(&m_unreached, llvm::Entry::Library, true).is_ok());

    let reached_wasm = "\
@trusted @link(framework = \"AppKit\")
extern \"NSApplicationLoad\" def app_load :: unit -> unit
export def bad :: i32 -> i32 = \\x -> { app_load (); x }
";
    let m_reached = analyze(reached_wasm).unwrap();
    let wasm_err = llvm::emit_target(&m_reached, llvm::Entry::Library, true).unwrap_err();
    assert_eq!(wasm_err.code, "E2000");
    assert_eq!(wasm_err.kind, Some(DiagnosticKind::LinkAttributeWasm.id()));

    // Non-Mach-O native build rejects reached `@link(framework = ...)` with `link_framework_target`.
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let root: PathBuf = std::env::temp_dir().join(format!(
        "tsuzuri-m20-fwtarget-{}-{stamp}",
        std::process::id()
    ));
    fs::create_dir_all(&root).unwrap();
    let src_file = root.join("Main.tz");
    fs::write(
        &src_file,
        "@trusted @link(framework = \"AppKit\")\nextern \"NSApplicationLoad\" def app_load :: unit -> unit\ndef main :: unit -> i32 = \\() -> { app_load (); 0i32 }\n",
    )
    .unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_tsuzuri"))
        .args([
            "build",
            "--json",
            "--target",
            "x86_64-unknown-linux-gnu",
            src_file.to_str().unwrap(),
            "-o",
            root.join("app").to_str().unwrap(),
        ])
        .env("TSUZURI_CACHE_DIR", "")
        .output()
        .unwrap();
    assert!(!out.status.success());
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("\"kind\":\"link_framework_target\""),
        "{stderr}"
    );
    let _ = fs::remove_dir_all(root);
}

/// M24: classes for the `@link` tests. `NSView` has a runtime name of its own; `MTLThing` may be
/// missing at run time; `NSObject` is libobjc's.
const LINKED_CLASSES: &str = "\
@trusted @link(\"objc\")
extern class NSObject : ObjC.Object

@trusted @link(framework = \"AppKit\")
extern class NSWindow : NSObject {
    class alloc :: unit -> Self
}

@trusted @link(framework = \"AppKit\")
extern \"NSView\" class View : NSObject

@trusted @weak @link(framework = \"Metal\")
extern class MTLThing : NSObject

@trusted
extern \"make\" def make :: unit -> NSObject
";

fn set(names: Option<&std::collections::BTreeSet<String>>) -> Vec<&str> {
    names.map_or_else(Vec::new, |names| names.iter().map(String::as_str).collect())
}

#[test]
fn extern_class_link_attribute_names_the_class_object() {
    let source = format!("{LINKED_CLASSES}\ndef main :: unit -> i32 = \\() -> 0i\n");
    let module = analyze(&source).expect("@link before an extern class must check");
    assert_eq!(
        set(module.link_libraries.get("OBJC_CLASS_$_NSObject")),
        ["objc"]
    );
    assert_eq!(
        set(module.link_frameworks.get("OBJC_CLASS_$_NSWindow")),
        ["AppKit"]
    );
    assert_eq!(
        set(module.link_frameworks.get("OBJC_CLASS_$_NSView")),
        ["AppKit"]
    );
    assert_eq!(
        set(module.link_frameworks.get("OBJC_CLASS_$_MTLThing")),
        ["Metal"]
    );
    assert!(!module.link_frameworks.contains_key("OBJC_CLASS_$_View"));
    let formatted = formatter::format_source("Main.tz", &source, SourceKind::Code)
        .expect("format ok")
        .formatted;
    assert_eq!(formatted, source);

    // `@link` names nothing for the linker before these declarations (`E0002`).
    for misplaced in [
        "@trusted\nextern class NSObject : ObjC.Object\n@link(framework = \"AppKit\")\nextern class export TzView : NSObject\n0\n",
        "@trusted\nextern class NSObject : ObjC.Object\n@link(framework = \"AppKit\")\nextern category TzExtras : NSObject {\n    ping :: unit -> unit\n}\n0\n",
        "@link(framework = \"AppKit\")\nextern protocol TzDelegate {\n    ping :: unit -> unit\n}\n0\n",
    ] {
        let err = check_err(misplaced);
        assert_eq!(err.code, "E0002", "{misplaced}: {err:?}");
        assert_eq!(
            err.kind,
            Some(DiagnosticKind::MisplacedLinkAttribute.id()),
            "{misplaced}: {err:?}"
        );
    }
    for (bad, kind) in [
        (
            "@link(framework = \"AppKit.framework\")\nextern class NSWindow : ObjC.Object\n0\n",
            DiagnosticKind::LinkInvalidName,
        ),
        (
            "@link(\"libobjc\")\nextern class NSObject : ObjC.Object\n0\n",
            DiagnosticKind::LinkInvalidName,
        ),
        (
            "@link(\"objc\")\n@link(framework = \"Foundation\")\nextern class NSObject : ObjC.Object\n0\n",
            DiagnosticKind::LinkRepeated,
        ),
    ] {
        let err = check_err(bad);
        assert_eq!(err.code, "E1008", "{bad}: {err:?}");
        assert_eq!(err.kind, Some(kind.id()), "{bad}: {err:?}");
    }
}

#[test]
fn only_reached_classes_add_their_frameworks() {
    // `NSWindow.alloc` reads the class object of NSWindow; the downcast to the weak MTLThing reads
    // its class object too. NSObject and View are only types here.
    let source = format!(
        "{LINKED_CLASSES}
def main :: unit -> i32 = \\() ->
    let window = NSWindow.alloc ()
    let object = make ()
    let thing: Maybe<MTLThing> = ObjC.downcast (ref object)
    match thing with
    | Maybe.Some _ -> 1i32
    | Maybe.None -> 0i32
"
    );
    let module = analyze(&source).unwrap();
    {
        let _guard = PlatformScope::enter(Platform::new(Some(Triple::Aarch64AppleDarwin)));
        let ir = llvm::emit(&module, llvm::Entry::Console).unwrap();
        assert!(
            ir.contains("@\"OBJC_CLASS_$_NSWindow\" = external global"),
            "{ir}"
        );
        assert!(
            ir.contains("@\"OBJC_CLASS_$_MTLThing\" = extern_weak global"),
            "{ir}"
        );
        assert_eq!(
            tsuzuri::driver::system_frameworks(&module, &ir, &LinkInputs::default()),
            vec!["AppKit".to_owned(), "Metal".to_owned()]
        );
        // NSObject's class object is not read, so its `@link("objc")` adds nothing.
        assert!(tsuzuri::driver::system_libraries(&module, &ir, &LinkInputs::default()).is_empty());
        let explicit = LinkInputs {
            frameworks: vec!["AppKit".into()],
            ..LinkInputs::default()
        };
        assert_eq!(
            tsuzuri::driver::system_frameworks(&module, &ir, &explicit),
            vec!["Metal".to_owned()]
        );
    }
    // Declarations alone link nothing and change no output of a target without Objective-C.
    let unreached =
        format!("{LINKED_CLASSES}\nexport def add_one :: i32 -> i32 = \\x -> x + 1i32\n");
    let plain = "export def add_one :: i32 -> i32 = \\x -> x + 1i32\n";
    let unreached_module = analyze(&unreached).unwrap();
    assert_eq!(
        llvm::emit_target(&unreached_module, llvm::Entry::Library, true).unwrap(),
        llvm::emit_target(&analyze(plain).unwrap(), llvm::Entry::Library, true).unwrap()
    );
    // A reached class is a use of Objective-C, which WebAssembly and another native target refuse
    // before any link input (M01).
    let wasm_err = llvm::emit_target(&module, llvm::Entry::Console, true).unwrap_err();
    assert_eq!(
        wasm_err.kind,
        Some(DiagnosticKind::AbiNativeOnly.id()),
        "{wasm_err:?}"
    );
    let _guard = PlatformScope::enter(Platform::new(Some(Triple::X86_64LinuxGnu)));
    let linux_err = llvm::emit(&module, llvm::Entry::Console).unwrap_err();
    assert_eq!(
        linux_err.kind,
        Some(DiagnosticKind::AbiAppleOnly.id()),
        "{linux_err:?}"
    );
}

#[test]
fn audit_reports_the_link_of_an_extern_class() {
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let root: PathBuf =
        std::env::temp_dir().join(format!("tsuzuri-m24-audit-{}-{stamp}", std::process::id()));
    fs::create_dir_all(&root).unwrap();
    fs::write(
        root.join("Tsuzuri.toml"),
        "[package]\nname = \"m24audit\"\nversion = \"0.1.0\"\n",
    )
    .unwrap();
    fs::write(
        root.join("Main.tz"),
        format!("{LINKED_CLASSES}\ndef main :: unit -> i32 = \\() -> 0i32\n"),
    )
    .unwrap();
    let text = Command::new(env!("CARGO_BIN_EXE_tsuzuri"))
        .args(["audit", root.to_str().unwrap()])
        .output()
        .unwrap();
    assert!(
        text.status.success(),
        "{}",
        String::from_utf8_lossy(&text.stderr)
    );
    let text = String::from_utf8_lossy(&text.stdout);
    for row in [
        "    NSObject -> \"OBJC_CLASS_$_NSObject\"  Main.tz:2:14  trusted  link objc\n",
        "    NSWindow -> \"OBJC_CLASS_$_NSWindow\"  Main.tz:5:14  trusted  link framework AppKit\n",
        "    View -> \"OBJC_CLASS_$_NSView\"  Main.tz:10:23  trusted  link framework AppKit\n",
        "    MTLThing -> \"OBJC_CLASS_$_MTLThing\"  Main.tz:13:14  trusted  link framework Metal  weak\n",
        "    make -> \"make\"  Main.tz:16:19  trusted\n",
    ] {
        assert!(text.contains(row), "{row}{text}");
    }
    let json = Command::new(env!("CARGO_BIN_EXE_tsuzuri"))
        .args(["audit", root.to_str().unwrap(), "--json"])
        .output()
        .unwrap();
    assert!(json.status.success());
    let json = String::from_utf8_lossy(&json.stdout);
    for row in [
        "\"name\":\"NSObject\",\"symbol\":\"OBJC_CLASS_$_NSObject\",\"path\":\"Main.tz\",\"line\":2,\"column\":14,\"trusted\":true,\"properties\":[],\"used\":0,\"link\":\"objc\"}",
        "\"name\":\"NSWindow\",\"symbol\":\"OBJC_CLASS_$_NSWindow\",\"path\":\"Main.tz\",\"line\":5,\"column\":14,\"trusted\":true,\"properties\":[],\"used\":0,\"framework\":\"AppKit\"}",
        "\"name\":\"MTLThing\",\"symbol\":\"OBJC_CLASS_$_MTLThing\",\"path\":\"Main.tz\",\"line\":13,\"column\":14,\"trusted\":true,\"properties\":[],\"used\":0,\"framework\":\"Metal\",\"weak\":true}",
    ] {
        assert!(json.contains(row), "{row}\n{json}");
    }
    let _ = fs::remove_dir_all(root);
}

#[cfg(unix)]
#[test]
fn gd33_build_cache_detects_replaced_link_libraries_and_symlinks() {
    use std::os::unix::fs::{PermissionsExt, symlink};

    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let root: PathBuf =
        std::env::temp_dir().join(format!("tsuzuri-gd33-{}-{stamp}", std::process::id()));
    let project = root.join("project");
    let plain_project = root.join("plain");
    let lib_dir = root.join("lib");
    let shared_lib_dir = root.join("shared_lib");
    let cache_dir = root.join("cache");
    for dir in [
        &project,
        &plain_project,
        &lib_dir,
        &shared_lib_dir,
        &cache_dir,
    ] {
        fs::create_dir_all(dir).unwrap();
    }

    let real_clang = std::env::var("TSUZURI_CLANG").unwrap_or_else(|_| "clang".into());
    let log_file = root.join("clang.log");
    let wrapper = root.join("clang-wrap.sh");
    fs::write(
        &wrapper,
        format!(
            "#!/bin/sh\nprintf '%s\\n' \"$*\" >> '{}'\nexec '{}' \"$@\"\n",
            log_file.display(),
            real_clang
        ),
    )
    .unwrap();
    fs::set_permissions(&wrapper, fs::Permissions::from_mode(0o755)).unwrap();

    let take_calls = || -> Vec<String> {
        let content = fs::read_to_string(&log_file).unwrap_or_default();
        let _ = fs::write(&log_file, "");
        content
            .lines()
            .filter(|line| *line != "--version")
            .map(str::to_owned)
            .collect()
    };

    let build_static_lib = |factor: i64| {
        let c_file = root.join("scale.c");
        let obj_file = root.join("scale.o");
        let archive = lib_dir.join("libscale.a");
        fs::write(
            &c_file,
            format!("long long scale_by(long long x) {{ return x * {factor}; }}\n"),
        )
        .unwrap();
        let cc = Command::new(&real_clang)
            .args(["-c"])
            .arg(&c_file)
            .arg("-o")
            .arg(&obj_file)
            .output()
            .unwrap();
        assert!(cc.status.success(), "{cc:?}");
        let _ = fs::remove_file(&archive);
        let ar = Command::new("ar")
            .args(["rcs"])
            .arg(&archive)
            .arg(&obj_file)
            .output()
            .unwrap();
        assert!(ar.status.success(), "{ar:?}");
    };

    let main_src = project.join("Main.tz");
    fs::write(
        &main_src,
        "@link(\"scale\")\nextern \"scale_by\" def scale_by :: i64 -> i64\n\ndef main :: unit -> i32 = \\() ->\n    do! IO.puts (scale_by 5)\n    0\n\ntest \"scale\" = assert (scale_by 5 == 15)\n",
    )
    .unwrap();

    let plain_src = plain_project.join("Main.tz");
    fs::write(&plain_src, "def main :: unit -> i32 = \\() -> 0\n").unwrap();

    let app_exe = root.join("app");
    let plain_exe = root.join("plain_app");

    let run_tz = |args: &[&str], lib_path: &PathBuf| {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_tsuzuri"));
        cmd.args(args)
            .env("TSUZURI_CACHE_DIR", &cache_dir)
            .env("TSUZURI_CLANG", &wrapper)
            .env("LIBRARY_PATH", lib_path);
        if cfg!(target_os = "linux") {
            cmd.env("LD_LIBRARY_PATH", lib_path);
        }
        cmd.output().unwrap()
    };

    // 1. Build static library returning x * 3 and populate caches.
    build_static_lib(3);

    let b1 = run_tz(
        &[
            "build",
            main_src.to_str().unwrap(),
            "-o",
            app_exe.to_str().unwrap(),
        ],
        &lib_dir,
    );
    assert!(b1.status.success(), "b1: {b1:?}");
    let out1 = Command::new(&app_exe).output().unwrap();
    assert_eq!(String::from_utf8_lossy(&out1.stdout).trim(), "15");
    let _ = take_calls();

    // Unchanged library hits cache without invoking clang.
    let b1_warm = run_tz(
        &[
            "build",
            main_src.to_str().unwrap(),
            "-o",
            app_exe.to_str().unwrap(),
        ],
        &lib_dir,
    );
    assert!(b1_warm.status.success(), "b1_warm: {b1_warm:?}");
    let warm_calls = take_calls();
    assert!(
        warm_calls.is_empty(),
        "unchanged @link library must hit build cache: {warm_calls:?}"
    );

    // Populate run, run -O0, run -O0 --backend fast, and test caches for factor 3.
    let mut run_modes: Vec<Vec<&str>> = vec![
        vec!["run", main_src.to_str().unwrap()],
        vec!["run", "-O0", main_src.to_str().unwrap()],
    ];
    if cfg!(feature = "fast-backend") {
        run_modes.push(vec![
            "run",
            "-O0",
            "--backend",
            "fast",
            main_src.to_str().unwrap(),
        ]);
    }
    for args in &run_modes {
        let out = run_tz(args, &lib_dir);
        assert!(out.status.success(), "{args:?}: {out:?}");
        assert_eq!(
            String::from_utf8_lossy(&out.stdout).trim(),
            "15",
            "{args:?}"
        );
    }
    let t1 = run_tz(&["test", main_src.to_str().unwrap()], &lib_dir);
    assert!(t1.status.success(), "t1: {t1:?}");

    // Populate cache for a program without @link under the same LIBRARY_PATH.
    let p1 = run_tz(
        &[
            "build",
            plain_src.to_str().unwrap(),
            "-o",
            plain_exe.to_str().unwrap(),
        ],
        &lib_dir,
    );
    assert!(p1.status.success(), "p1: {p1:?}");
    let _ = take_calls();

    // 2. Replace libscale.a in place with factor 7.
    build_static_lib(7);

    // Program without @link must still hit cache with 0 clang calls.
    let p2 = run_tz(
        &[
            "build",
            plain_src.to_str().unwrap(),
            "-o",
            plain_exe.to_str().unwrap(),
        ],
        &lib_dir,
    );
    assert!(p2.status.success(), "p2: {p2:?}");
    let plain_calls = take_calls();
    assert!(
        plain_calls.is_empty(),
        "program without @link must not invalidate cache when LIBRARY_PATH files change: {plain_calls:?}"
    );

    // build (even with existing app_exe on disk) must re-link and output 35.
    let b2 = run_tz(
        &[
            "build",
            main_src.to_str().unwrap(),
            "-o",
            app_exe.to_str().unwrap(),
        ],
        &lib_dir,
    );
    assert!(b2.status.success(), "b2: {b2:?}");
    let out2 = Command::new(&app_exe).output().unwrap();
    assert_eq!(String::from_utf8_lossy(&out2.stdout).trim(), "35");

    // run, run -O0, run -O0 --backend fast must output 35.
    for args in &run_modes {
        let out = run_tz(args, &lib_dir);
        assert!(out.status.success(), "{args:?} after update: {out:?}");
        assert_eq!(
            String::from_utf8_lossy(&out.stdout).trim(),
            "35",
            "{args:?} after update"
        );
    }

    // test must fail with E2006 because scale_by 5 == 35 != 15.
    let t2 = run_tz(&["test", main_src.to_str().unwrap()], &lib_dir);
    assert!(
        !t2.status.success() && String::from_utf8_lossy(&t2.stderr).contains("E2006"),
        "expected E2006 test failure after replacing libscale.a: {t2:?}"
    );

    // 3. Shared library symlink target change: libscale.<ext> -> libscale.1.<ext> then libscale.2.<ext>.
    let ext = if cfg!(target_os = "macos") {
        "dylib"
    } else {
        "so"
    };
    let build_shared_lib = |ver: u32, factor: i64| -> PathBuf {
        let c_file = root.join(format!("scale_{ver}.c"));
        let lib_file = shared_lib_dir.join(format!("libscale.{ver}.{ext}"));
        fs::write(
            &c_file,
            format!("long long scale_by(long long x) {{ return x * {factor}; }}\n"),
        )
        .unwrap();
        let mut cmd = Command::new(&real_clang);
        cmd.args(["-shared", "-fPIC"]).arg(&c_file);
        if cfg!(target_os = "macos") {
            cmd.args(["-install_name", lib_file.to_str().unwrap()]);
        } else {
            cmd.arg(format!("-Wl,-soname,libscale.{ver}.{ext}"));
        }
        cmd.arg("-o").arg(&lib_file);
        let status = cmd.output().unwrap();
        assert!(status.status.success(), "{status:?}");
        lib_file
    };
    let link_path = shared_lib_dir.join(format!("libscale.{ext}"));
    let v1 = build_shared_lib(1, 3);
    symlink(&v1, &link_path).unwrap();

    let s1 = run_tz(&["run", main_src.to_str().unwrap()], &shared_lib_dir);
    assert!(s1.status.success(), "shared v1: {s1:?}");
    assert_eq!(String::from_utf8_lossy(&s1.stdout).trim(), "15");

    let v2 = build_shared_lib(2, 7);
    fs::remove_file(&link_path).unwrap();
    fs::remove_file(&v1).unwrap();
    symlink(&v2, &link_path).unwrap();

    let s2 = run_tz(&["run", main_src.to_str().unwrap()], &shared_lib_dir);
    let s2_nocache = run_tz(
        &["run", "--no-cache", main_src.to_str().unwrap()],
        &shared_lib_dir,
    );
    assert!(
        s2_nocache.status.success(),
        "shared v2 --no-cache: {s2_nocache:?}"
    );
    assert!(
        s2.status.success(),
        "shared v2 cached run must detect symlink target change: {s2:?}"
    );
    assert_eq!(
        String::from_utf8_lossy(&s2.stdout).trim(),
        String::from_utf8_lossy(&s2_nocache.stdout).trim()
    );
    assert_eq!(String::from_utf8_lossy(&s2.stdout).trim(), "35");

    // 7. Non-self-contained thin archives (`!<thin>\n`) and symlinked thin archives bypass cache
    //    so replacing an external member object never serves a stale executable.
    let thin_dir = root.join("thin_lib");
    let thin_link_dir = root.join("thin_link_lib");
    fs::create_dir_all(&thin_dir).unwrap();
    fs::create_dir_all(&thin_link_dir).unwrap();
    let thin_c = thin_dir.join("scale_thin.c");
    let thin_obj = thin_dir.join("scale_thin.o");
    let thin_archive = thin_dir.join("libscale.a");
    let compile_thin_obj = |factor: i64| {
        fs::write(
            &thin_c,
            format!("long long scale_by(long long x) {{ return x * {factor}; }}\n"),
        )
        .unwrap();
        let cc = Command::new(&real_clang)
            .args(["-c"])
            .arg(&thin_c)
            .arg("-o")
            .arg(&thin_obj)
            .output()
            .unwrap();
        assert!(cc.status.success(), "{cc:?}");
    };
    compile_thin_obj(4);
    let thin_ar = ["llvm-ar", "ar"].into_iter().find_map(|tool| {
        let _ = fs::remove_file(&thin_archive);
        let out = Command::new(tool)
            .args(["rcT"])
            .arg(&thin_archive)
            .arg(&thin_obj)
            .output()
            .ok()?;
        let ok = out.status.success()
            && fs::read(&thin_archive)
                .map(|b| b.starts_with(b"!<thin>\n"))
                .unwrap_or(false);
        ok.then_some(tool)
    });
    if thin_ar.is_some() {
        let thin_exe = root.join("thin_app");
        let b_thin1 = run_tz(
            &[
                "build",
                main_src.to_str().unwrap(),
                "-o",
                thin_exe.to_str().unwrap(),
            ],
            &thin_dir,
        );
        assert!(b_thin1.status.success(), "thin b1: {b_thin1:?}");
        assert_eq!(
            String::from_utf8_lossy(&Command::new(&thin_exe).output().unwrap().stdout).trim(),
            "20"
        );
        // Replace ONLY the referenced member `.o`; `libscale.a` itself is untouched.
        compile_thin_obj(9);
        let b_thin2 = run_tz(
            &[
                "build",
                main_src.to_str().unwrap(),
                "-o",
                thin_exe.to_str().unwrap(),
            ],
            &thin_dir,
        );
        assert!(b_thin2.status.success(), "thin b2: {b_thin2:?}");
        assert_eq!(
            String::from_utf8_lossy(&Command::new(&thin_exe).output().unwrap().stdout).trim(),
            "45"
        );
        // Also verify symlinked thin archive bypasses cache.
        symlink(&thin_archive, thin_link_dir.join("libscale.a")).unwrap();
        compile_thin_obj(11);
        let r_thin = run_tz(&["run", main_src.to_str().unwrap()], &thin_link_dir);
        assert!(r_thin.status.success(), "thin symlink run: {r_thin:?}");
        assert_eq!(String::from_utf8_lossy(&r_thin.stdout).trim(), "55");
    }

    let _ = fs::remove_dir_all(root);
}
