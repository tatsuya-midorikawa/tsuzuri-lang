use tsuzuri::{
    analyze,
    diagnostic::{Diagnostic, DiagnosticKind},
    llvm,
};

fn accepts(source: &str) -> String {
    let module = analyze(source)
        .unwrap_or_else(|error| panic!("{source}\n{}: {}", error.code, error.message));
    let ir = llvm::emit(&module, llvm::Entry::Library).unwrap();
    assert_eq!(ir, llvm::emit(&module, llvm::Entry::Library).unwrap());
    let wasm_ir = llvm::emit_target(&module, llvm::Entry::Library, true).unwrap();
    assert_eq!(
        wasm_ir,
        llvm::emit_target(&module, llvm::Entry::Library, true).unwrap()
    );
    ir
}

fn diagnostic(source: &str) -> Diagnostic {
    analyze(source).expect_err(source)
}

fn rejects_kind(source: &str, code: &str, kind: DiagnosticKind) {
    let error = diagnostic(source);
    assert_eq!(
        (error.code, error.kind),
        (code, Some(kind.id())),
        "{source}\nmessage: {}",
        error.message
    );
}

fn function<'a>(ir: &'a str, name: &str) -> &'a str {
    let start = ir
        .find(&format!("@tz.fn.Main.{name}("))
        .unwrap_or_else(|| panic!("{name}\n{ir}"));
    let body = &ir[start..];
    &body[..body.find("\n}").unwrap()]
}

#[test]
fn accepts_all_valid_scales_and_rejects_invalid_arity_or_scale() {
    let mut defs = String::new();
    for s in 0..=18 {
        defs.push_str(&format!(
            "def f64_{s} :: fix64<{s}> -> fix64<{s}>\nfn f64_{s} x = x\n"
        ));
    }
    for s in [0, 1, 8, 18, 19, 30, 38] {
        defs.push_str(&format!(
            "def f128_{s} :: fix128<{s}> -> fix128<{s}>\nfn f128_{s} x = x\n"
        ));
    }
    defs.push_str("const SCALE: i64 = 4\ntype Price = fix64<SCALE>\ndef id_p :: Price -> Price\nfn id_p x = x\n");
    // GD98: P8..P10 product factors checked as unbounded i64 before scale range check.
    defs.push_str(
        "const NEG1: i64 = 0 - 1\nconst NEG2: i64 = 0 - 2\nconst TWENTY: i64 = 20\nconst ZERO: i64 = 0\n\
         def p8 :: fix64<(NEG1 * NEG2)> -> fix64<2>\nfn p8 x = x\n\
         def p9 :: fix64<(TWENTY * ZERO)> -> fix64<0>\nfn p9 x = x\n\
         def p10 :: fix128<(NEG1 * NEG2)> -> fix128<2>\nfn p10 x = x\n",
    );
    accepts(&defs);

    for bad in [
        "def f :: fix64 -> i64\nfn f _ = 0",
        "def f :: fix128 -> i64\nfn f _ = 0",
        "def f :: fix64<2, 3> -> i64\nfn f _ = 0",
        "private def f :: fix64 -> i64\nfn f _ = 0",
    ] {
        rejects_kind(bad, "E1004", DiagnosticKind::FixedPointScaleArity);
    }

    for bad in [
        "def f :: fix64<19> -> i64\nfn f _ = 0",
        "def f :: fix64<100> -> i64\nfn f _ = 0",
        "def f :: fix128<39> -> i64\nfn f _ = 0",
        "const BAD: i64 = 19\ndef f :: fix64<BAD> -> i64\nfn f _ = 0",
        "record Money<const S: i64> { amount: fix64<S> }\ndef f :: Money<19> -> i64\nfn f _ = 0",
        // GD98: R4 and Q12.
        "const NEG1: i64 = 0 - 1\nconst TWO: i64 = 2\ndef f :: fix64<(NEG1 * TWO)> -> i64\nfn f _ = 0",
        "const TWO: i64 = 2\ndef f :: fix64<(TWO * [i64])> -> i64\nfn f _ = 0",
    ] {
        rejects_kind(bad, "E1003", DiagnosticKind::FixedPointScaleOutOfRange);
    }
    let r4 = diagnostic(
        "const NEG1: i64 = 0 - 1\nconst TWO: i64 = 2\ndef f :: fix64<(NEG1 * TWO)> -> i64\nfn f _ = 0",
    );
    assert_eq!(
        r4.message,
        "scale -2 is out of range for fix64<S>; expected S in 0..=18"
    );
}

#[test]
fn strict_literals_reject_inexact_or_overflowing_values_at_compile_time() {
    accepts(
        "def ok :: bool\nfn ok =\n    let a: fix64<2> = 1.200\n    let b: fix64<2> = -0.05\n    let c: fix64<4> = 1.5e-3\n    let d: fix128<38> = 1.0\n    a + b == 1.15 && c == 0.0015 && d > 0",
    );

    let err = diagnostic("let x: fix64<2> = 0.125\n0");
    assert_eq!(err.code, "E1003");
    assert_eq!(
        err.kind,
        Some(DiagnosticKind::FixedPointLiteralInexact.id())
    );
    assert!(
        err.help.as_deref().unwrap_or("").contains("fix64<3>"),
        "{err:?}"
    );

    rejects_kind(
        "let x: fix64<2> = -1e-3\n0",
        "E1003",
        DiagnosticKind::FixedPointLiteralInexact,
    );
    rejects_kind(
        "let x: fix64<0> = 0.5\n0",
        "E1003",
        DiagnosticKind::FixedPointLiteralInexact,
    );
    rejects_kind(
        "let x: fix64<0> = 1e-9223372036854775808\n0",
        "E1003",
        DiagnosticKind::FixedPointLiteralInexact,
    );
    rejects_kind(
        "let x: fix64<0> = 1e-9223372036854775809\n0",
        "E1003",
        DiagnosticKind::FixedPointLiteralInexact,
    );
    rejects_kind(
        "let x: fix64<2> = 100000000000000000.0\n0",
        "E1003",
        DiagnosticKind::FixedPointLiteralOutOfRange,
    );
    rejects_kind(
        "let x: fix64<0> = 9223372036854775808\n0",
        "E1003",
        DiagnosticKind::FixedPointLiteralOutOfRange,
    );
    accepts("let min_val: fix64<0> = -9223372036854775808\nFixed.to_raw min_val");
    accepts("let z: fix64<2> = 0e9223372036854775808\nFixed.to_raw z");

    let mismatch = diagnostic("let a: fix64<2> = 1.00\nlet b: fix64<4> = 1.0000\na + b");
    assert_eq!(mismatch.code, "E1003");
}

#[test]
fn add_sub_and_compare_lower_to_single_integer_instructions_without_runtime() {
    let ir = accepts(
        "def add2 :: fix64<2> -> fix64<2> -> fix64<2>\nfn add2 a b = a + b\n\
         def sub2 :: fix64<2> -> fix64<2> -> fix64<2>\nfn sub2 a b = a - b\n\
         def lt2 :: fix64<2> -> fix64<2> -> bool\nfn lt2 a b = a < b\n\
         def mul2 :: fix64<2> -> fix64<2> -> fix64<2>\nfn mul2 a b = a * b\n\
         def scale3 :: fix64<2> -> i64 -> fix64<2>\nfn scale3 p q = p * q",
    );
    let user_ir = ir.split("; Generated from numeric.c").next().unwrap_or(&ir);
    assert!(!user_ir.contains("@tsuzuri_soft_"), "{user_ir}");
    let add_body = function(&ir, "add2");
    assert!(add_body.contains("add i64"), "{add_body}");
    assert!(!add_body.contains("call "), "{add_body}");

    let sub_body = function(&ir, "sub2");
    assert!(sub_body.contains("sub i64"), "{sub_body}");
    assert!(!sub_body.contains("call "), "{sub_body}");

    let lt_body = function(&ir, "lt2");
    assert!(lt_body.contains("icmp slt i64"), "{lt_body}");
    assert!(!lt_body.contains("call "), "{lt_body}");

    let mul_body = function(&ir, "mul2");
    assert!(mul_body.contains("@tz.fix64.mul.s2("), "{mul_body}");
    assert!(ir.contains("udiv i64 %p64, 100"), "{ir}");

    let unused_ir = accepts("def plain :: i64 -> i64\nfn plain x = x + 1");
    assert!(!unused_ir.contains("tsuzuri_fix"), "{unused_ir}");
}

#[test]
fn scale_polymorphism_const_eval_and_abi_boundary_contracts() {
    let ir = accepts(
        r#"record Money<const S: i64> { amount: fix64<S> }
type LedgerItem<const S: i64> = Money<S>
def sum_prices :: ref [fix64<S>] -> fix64<S>
fn sum_prices xs =
    let mut acc: fix64<S> = 0
    for i in 0i64 ..< xs.length do acc += xs[i]
    acc
const def tax :: fix64<4> -> fix64<4> -> fix64<4>
fn tax price rate = price * rate
const TOTAL: fix64<4> = tax 100.0000 0.0825 + (0.1 + 0.2)
const BIG_BASE: fix64<8> = 10000.00000000
const BIG_SQ: fix64<8> = BIG_BASE * 10000.00000000
pure def verified_add :: own fix64<2> -> own fix64<2> -> fix64<2>
fn verified_add a b =
    @requires a >= 0.00 && a <= 1000.00 && b >= 0.00 && b <= 1000.00
    @ensures \r -> r >= a && r >= b
    a + b
def check_all :: bool
fn check_all =
    let m: LedgerItem<2> = Money { amount: 12.50 }
    let a = sum_prices (ref [m.amount, 0.10, 0.20])
    let b = sum_prices (ref [TOTAL, 0.1000, 0.2000])
    let c = verified_add 1.25 2.75
    a == 12.80 && b == 8.8500 && BIG_SQ == 100000000.00000000 && c == 4.00
"#,
    );
    assert_eq!(
        ir.matches("define internal fastcc i64 @tz.fn.Main.sum_prices")
            .count(),
        2,
        "{ir}"
    );

    let div_zero =
        diagnostic("const Z: fix64<2> = 0.00\nconst BAD: fix64<2> = (1i64 as fix64<2>) / Z\n0");
    assert_eq!(div_zero.code, "E1026");

    let abi_err = diagnostic("export def bad_abi :: fix64<2> -> fix64<2>\nfn bad_abi x = x");
    assert_eq!(abi_err.code, "E1008");

    let priv_err =
        diagnostic("def leak :: fix64<2> -> fix64<2>\nfn leak x = Fixed.__scalar_div x 2");
    assert_eq!(priv_err.code, "E1022");
    assert_eq!(
        priv_err.kind,
        Some(DiagnosticKind::PrivateStdPrimitive.id())
    );
}

#[test]
fn gd73_no_trap_allows_unchecked_fixed_rounding_and_rejects_checked() {
    accepts(
        "@no_trap\ndef ok_ceil :: fix64<18> -> fix64<18>\nfn ok_ceil x = Fixed.ceil x\n\
         @no_trap\ndef ok_mul_trunc :: fix64<18> -> fix64<18> -> fix64<18>\nfn ok_mul_trunc a b = Fixed.mul_trunc a b\n",
    );
    let checked_ceil = diagnostic(
        "@no_trap\ndef bad_ceil :: fix64<18> -> fix64<18>\nfn bad_ceil x = @checked (Fixed.ceil x)\n",
    );
    assert_eq!(checked_ceil.code, "E1031");
    let checked_pipe = diagnostic(
        "@no_trap\ndef bad_pipe :: fix64<18> -> fix64<18>\nfn bad_pipe x = @checked (x |> Fixed.ceil)\n",
    );
    assert_eq!(checked_pipe.code, "E1031");
    let checked_mul_pipe = diagnostic(
        "@no_trap\ndef bad_mul_pipe :: fix64<18> -> fix64<18> -> fix64<18>\nfn bad_mul_pipe a b = @checked (b |> Fixed.mul_trunc a)\n",
    );
    assert_eq!(checked_mul_pipe.code, "E1031");
    let div_trunc = diagnostic(
        "@no_trap\ndef bad_div :: fix64<18> -> fix64<18> -> fix64<18>\nfn bad_div a b = Fixed.div_trunc a b\n",
    );
    assert_eq!(div_trunc.code, "E1031");
}

#[test]
fn gd77_fixed_remainder_min_const_and_no_trap() {
    let ir = accepts(
        r#"const R0: fix64<0> = (-9223372036854775808fx0) % (-1fx0)
const R2: fix64<2> = (-92233720368547758.08fx2) % (-0.01fx2)
const R128: fix128<2> = (-1701411834604692317316873037158841057.28qfx2) % (-0.01qfx2)
@no_trap
def cents :: fix64<2> -> fix64<2> = \x -> x % (-0.01)
@no_trap
def cents128 :: fix128<2> -> fix128<2> = \x -> x % (-0.01qfx2)
def check_consts :: bool = R0 == 0fx0 && R2 == 0.00fx2 && R128 == 0.00qfx2
"#,
    );
    let cents_body = function(&ir, "cents");
    assert!(cents_body.contains("select i1"), "{cents_body}");
    assert!(
        !cents_body.contains("IntegerDivisionOverflow"),
        "{cents_body}"
    );

    let int_rem = diagnostic("@no_trap\ndef rest :: i64 -> i64 = \\x -> x % (-1)\n");
    assert_eq!(int_rem.code, "E1031");

    let fix_rem_zero = diagnostic("@no_trap\ndef bad :: fix64<2> -> fix64<2> = \\x -> x % 0.00\n");
    assert_eq!(fix_rem_zero.code, "E1031");

    let const_rem_zero =
        diagnostic("const Z: fix64<2> = 0.00\nconst BAD: fix64<2> = 1.00fx2 % Z\n0");
    assert_eq!(const_rem_zero.code, "E1026");
}

#[cfg(feature = "fast-backend")]
#[test]
fn fast_backend_translates_fixed_point_fixture() {
    use std::path::Path;
    use tsuzuri::backend::{self, Options};
    use tsuzuri::driver::Project;
    use tsuzuri::target::{Platform, PlatformScope, Triple};

    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/fixed_point");
    let module = Project::load_for_tests(&dir).unwrap().analyze().unwrap();
    for triple in [
        Triple::X86_64LinuxGnu,
        Triple::Aarch64LinuxGnu,
        Triple::Aarch64AppleDarwin,
    ] {
        let platform = Platform::new(Some(triple));
        for entry in [llvm::Entry::Library, llvm::Entry::TestRunner] {
            let ir = {
                let _scope = PlatformScope::enter(platform);
                llvm::emit(&module, entry).unwrap()
            };
            let bytes = backend::compile(
                &ir,
                &Options {
                    platform,
                    threads: 2,
                    verify: true,
                },
            )
            .unwrap_or_else(|e| panic!("{triple:?} {entry:?}: {}", e.message));
            assert!(!bytes.is_empty());
        }
    }
    let wasm_ir = llvm::emit_target(&module, llvm::Entry::Library, true).unwrap();
    for multivalue in [false, true] {
        let bytes = backend::compile_wasm(&wasm_ir, 2, multivalue)
            .unwrap_or_else(|e| panic!("wasm multivalue={multivalue}: {}", e.message));
        assert!(!bytes.is_empty());
    }
}
