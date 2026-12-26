use std::process::Command;
use tsuzuri::{
    analyze,
    llvm::{self, Allocator, EmitOptions, Entry, F16Path},
};

fn run_native(source: &str, opt: &str) -> String {
    let dir = std::env::temp_dir().join(format!(
        "tsuzuri-complex-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let main_path = dir.join("Main.tz");
    std::fs::write(&main_path, source).unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_tsuzuri"))
        .args(["run", main_path.to_str().unwrap(), "--no-cache", opt])
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&out.stdout).into_owned();
    let stderr = String::from_utf8_lossy(&out.stderr).into_owned();
    let _ = std::fs::remove_dir_all(&dir);
    assert!(
        out.status.success(),
        "opt={opt}\nstdout:\n{stdout}\nstderr:\n{stderr}"
    );
    stdout
}

#[test]
fn complex_arithmetic_smith_div_and_transcendentals() {
    let source = r#"
def approx :: f64 -> f64 -> f64 -> bool = \a b tol -> Math.abs (a - b) <= tol

def main :: unit -> i32 = \() ->
    let a = Complex.of 3.0 4.0
    let b = Complex.of 1.0 (-2.0)
    let sum = a + b
    let diff = a - b
    let prod = a * b
    let quot = Complex.div (Complex.of 1.0e200 2.0e200) (Complex.of 1.0e200 0.0)
    let quot2 = Complex.div (Complex.of 2.0e200 1.0e200) (Complex.of 0.0 1.0e200)
    let c = Complex.conj a
    let n = Complex.abs a
    let p = Complex.polar 2.0 0.0
    let sq = Complex.sqrt (Complex.of (-4.0) 0.0)
    let ex = Complex.exp (Complex.of 0.0 (Math.pi()))
    let lg = Complex.log (Complex.exp (Complex.of 1.5 0.5))
    let s = Complex.sin (Complex.of 0.5 0.25)
    let cs = Complex.cos (Complex.of 0.5 0.25)
    let id = s * s + cs * cs
    let sh = Complex.sinh (Complex.of 0.5 0.25)
    let ch = Complex.cosh (Complex.of 0.5 0.25)
    let hid = ch * ch - sh * sh
    let f32_c = Complex.of 3.0f32 4.0f32
    let f32_ok = Complex.abs f32_c == 5.0f32
    let disp_ok = $"{a}" == "3+4i" && $"{b}" == "1-2i"
    let ok =
        sum == Complex.of 4.0 2.0 &&
        diff == Complex.of 2.0 6.0 &&
        prod == Complex.of 11.0 (-2.0) &&
        quot == Complex.of 1.0 2.0 &&
        quot2 == Complex.of 1.0 (-2.0) &&
        c == Complex.of 3.0 (-4.0) &&
        n == 5.0 &&
        p == Complex.of 2.0 0.0 &&
        approx sq.re 0.0 1.0e-12 && approx sq.im 2.0 1.0e-12 &&
        approx ex.re (-1.0) 1.0e-12 && approx ex.im 0.0 1.0e-12 &&
        approx lg.re 1.5 1.0e-12 && approx lg.im 0.5 1.0e-12 &&
        approx id.re 1.0 1.0e-12 && approx id.im 0.0 1.0e-12 &&
        approx hid.re 1.0 1.0e-12 && approx hid.im 0.0 1.0e-12 &&
        f32_ok && disp_ok && Complex.is_finite a && !Complex.is_nan a
    do! IO.puts (if ok then "PASS" else "FAIL")
    0i32
"#;
    for opt in ["-O0", "-O3"] {
        assert_eq!(run_native(source, opt).trim(), "PASS", "opt={opt}");
    }
}

#[test]
fn extended_math_and_int_builtins_accuracy_and_edges() {
    let source = r#"
def approx :: f64 -> f64 -> f64 -> bool = \a b tol -> Math.abs (a - b) <= tol

def main :: unit -> i32 = \() ->
    // Math extended Elementary (f64 & f32)
    let ok_expm1 = approx (Math.expm1 1.0e-12) 1.0000000000005e-12 1.0e-26 && Math.signbit (Math.expm1 (-0.0))
    let ok_log1p = approx (Math.log1p 1.0e-12) 9.999999999995e-13 1.0e-26 && Math.signbit (Math.log1p (-0.0))
    let ok_hyp =
        approx (Math.sinh 1.0) 1.1752011936438014 1.0e-14 &&
        approx (Math.cosh 1.0) 1.5430806348152437 1.0e-14 &&
        approx (Math.tanh 1.0) 0.7615941559557649 1.0e-14 &&
        approx (Math.asinh (Math.sinh 1.5)) 1.5 1.0e-14 &&
        approx (Math.acosh (Math.cosh 1.5)) 1.5 1.0e-14 &&
        approx (Math.atanh (Math.tanh 0.7)) 0.7 1.0e-14
    let ok_lae =
        approx (Math.logaddexp 1000.0 1000.0) (1000.0 + Math.log 2.0) 1.0e-12 &&
        approx (Math.logaddexp2 1000.0 1000.0) 1001.0 1.0e-12
    let ok_sinc =
        Math.sinc 0.0 == 1.0 &&
        Math.sinc 1.0 == 0.0 &&
        approx (Math.sinc 0.5) (2.0 / Math.pi()) 1.0e-14
    let ok_ang =
        approx (Math.degrees (Math.pi())) 180.0 1.0e-12 &&
        approx (Math.radians 180.0) (Math.pi()) 1.0e-12
    let ok_rem =
        Math.fmod (-7.0) 3.0 == -1.0 &&
        Math.floor_div (-7.0) 3.0 == -3.0 &&
        Math.floor_mod (-7.0) 3.0 == 2.0 &&
        Math.ieee_remainder (-7.0) 3.0 == -1.0 &&
        Math.ieee_remainder 3.0 2.0 == -1.0 &&
        Math.ieee_remainder 5.0 2.0 == 1.0
    let (mf_frac, mf_int) = Math.modf (-3.25)
    let ok_modf = mf_frac == -0.25 && mf_int == -3.0
    let (fr_m, fr_e) = Math.frexp 12.0
    let ok_frexp = fr_m == 0.75 && fr_e == 4i32 && Math.ldexp fr_m fr_e == 12.0
    let ok_next = Math.nextafter 1.0 2.0 > 1.0 && Math.nextafter (Math.nextafter 1.0 2.0) 0.0 == 1.0
    let ok_sign =
        Math.sign 42.0 == 1.0 &&
        Math.sign (-42.0) == -1.0 &&
        Math.sign (-0.0) == 0.0 && Math.signbit (Math.sign (-0.0)) &&
        Math.is_nan (Math.sign (0.0 / 0.0)) &&
        Math.signbit (-0.0f32) && !Math.signbit 0.0f32 &&
        Math.sign 3.0f16 == 1.0f16 && Math.signbit (-0.0f16)
    // Int gcd, lcm, checked_gcd, checked_lcm, div_floor, rem_floor
    let ok_gcd =
        Int.gcd 48 18 == 6 &&
        Int.gcd (-48) 18 == 6 &&
        Int.gcd 0 0 == 0 &&
        Int.gcd (-128i8) 0i8 == -128i8 &&
        Maybe.is_none (ref (Int.checked_gcd (-128i8) 0i8)) &&
        Maybe.get (Int.checked_gcd (-48i8) 18i8) == 6i8 &&
        Int.lcm 12 18 == 36 &&
        Int.lcm 0 5 == 0 &&
        Maybe.is_none (ref (Int.checked_lcm 100i8 99i8)) &&
        Maybe.get (Int.checked_lcm 12i8 18i8) == 36i8 &&
        Int.div_floor (-7) 3 == -3 &&
        Int.rem_floor (-7) 3 == 2 &&
        Int.div_floor 7 (-3) == -3 &&
        Int.rem_floor 7 (-3) == -2 &&
        Int.div_floor (-6) 3 == -2 &&
        Int.rem_floor (-6) 3 == 0 &&
        Int.div_floor 7i8u 3i8u == 2i8u &&
        Int.rem_floor 7i8u 3i8u == 1i8u
    let all = ok_expm1 && ok_log1p && ok_hyp && ok_lae && ok_sinc && ok_ang && ok_rem && ok_modf && ok_frexp && ok_next && ok_sign && ok_gcd
    let huge = Complex.of 1.0e308 1.0e308
    let q_fn = Complex.div huge huge
    let q_op = huge / huge
    let ok_huge = q_fn.re == 1.0 && q_fn.im == 0.0 && q_op.re == 1.0 && q_op.im == 0.0
    // GB49: 1-ulp accuracy for hyperbolic/inverse-hyperbolic/sinc/f32 atan2 and D1 bound for logaddexp.
    let ulps = \bits got exact ->
        match Math.frexp got with
        | (_, e) -> (Math.abs (got as f128 - exact) / (Math.ldexp 1.0 (e - bits) as f128)) as f64
    let ok_gb49_repro =
        ulps 53i32 (Math.sinc 45.81400000000001) (-0.003832765842176796197944250141845409f128) <= 1.0 &&
        ulps 53i32 (Math.tanh 0.19851) 0.1959429459944585988434012263102058f128 <= 1.0 &&
        ulps 53i32 (Math.cosh 5.991981) 200.1045666099553940749058043674965f128 <= 1.0 &&
        ulps 53i32 (Math.sinh 0.47936) 0.4979304527730783178903582820914204f128 <= 1.0 &&
        ulps 53i32 (Math.asinh 1.14107) 0.9776934991587941614927258669577104f128 <= 1.0 &&
        ulps 53i32 (Math.acosh 1.0074252689) 0.1217875030430600972057707824657407f128 <= 1.0 &&
        ulps 53i32 (Math.atanh 0.24028) 0.2450712476081101863464447917114521f128 <= 1.0 &&
        Math.abs (Math.logaddexp (Math.log 0.3) (Math.log 0.7) - (-8.569561064103279e-17)) <= Math.ldexp 1.0 (-59i32) &&
        ulps 24i32 (Math.atan2 5.285714f 20.714285f as f64) 0.2498408647187862633272323192849088f128 <= 1.0
    let pos_inf = 1.0 / 0.0
    let neg_inf = -1.0 / 0.0
    let ok_gb49_edges =
        Math.sinh 0.0 == 0.0 && !Math.signbit (Math.sinh 0.0) && Math.sinh (-0.0) == 0.0 && Math.signbit (Math.sinh (-0.0)) &&
        Math.tanh 0.0 == 0.0 && !Math.signbit (Math.tanh 0.0) && Math.tanh (-0.0) == 0.0 && Math.signbit (Math.tanh (-0.0)) &&
        Math.asinh 0.0 == 0.0 && !Math.signbit (Math.asinh 0.0) && Math.asinh (-0.0) == 0.0 && Math.signbit (Math.asinh (-0.0)) &&
        Math.atanh 0.0 == 0.0 && !Math.signbit (Math.atanh 0.0) && Math.atanh (-0.0) == 0.0 && Math.signbit (Math.atanh (-0.0)) &&
        Math.cosh 0.0 == 1.0 && Math.acosh 1.0 == 0.0 && Math.is_nan (Math.acosh 0.5) && Math.atanh 1.0 == pos_inf &&
        Math.sinc 0.0 == 1.0 && Math.sinc 3.0 == 0.0 && Math.sinc (-7.0) == 0.0 && Math.sinc pos_inf == 0.0 && Math.sinc neg_inf == 0.0 &&
        Math.logaddexp 2.5 neg_inf == 2.5 && Math.logaddexp 1.7e308 (-1.7e308) == 1.7e308
    let mut bad_atan2 = 0
    for i in 1 ..= 300 do
        for j in 1 ..= 300 do
            let yf = (i as f32) / 7.0f
            let xf = (j as f32) / 7.0f
            let got = Math.atan2 yf xf as f64
            let ref64 = Math.atan2 (yf as f64) (xf as f64)
            let (_, e) = Math.frexp got
            if Math.abs (got - ref64) > Math.ldexp 1.0 (e - 24i32) then bad_atan2 = bad_atan2 + 1
    do! IO.puts (if all && ok_huge && ok_gb49_repro && ok_gb49_edges && bad_atan2 == 0 then "PASS" else "FAIL")
    0i32
"#;
    for opt in ["-O0", "-O3"] {
        assert_eq!(run_native(source, opt).trim(), "PASS", "opt={opt}");
    }
}

#[test]
fn floor_div_and_ieee_remainder_gb35() {
    let source = r#"
def wrong_floors :: unit -> i32 = \() ->
    let mut wrong = 0
    for i in -1000 ..= 1000 do
        for j in 1 ..= 100 do
            let x = i as f64 / 10.0
            let y = j as f64 / 10.0
            let exact = Math.floor (x as f128 / y as f128)
            if Math.floor_div x y as f128 != exact then wrong = wrong + 1
    wrong

def wrong_remainders_f64 :: unit -> i32 = \() ->
    let u = 5e-324
    let mut wrong = 0
    for a in 1 ..= 200 do
        for b in 1 ..= 200 do
            let r = a % b
            let up = 2 * r > b || (2 * r == b && a / b % 2 == 1)
            let exact = if up then r - b else r
            if Math.ieee_remainder (a as f64 * u) (b as f64 * u) != exact as f64 * u then wrong = wrong + 1
    wrong

def wrong_remainders_f32 :: unit -> i32 = \() ->
    let v = 1e-45f
    let mut wrong = 0
    for a in 1 ..= 200 do
        for b in 1 ..= 200 do
            let r = a % b
            let up = 2 * r > b || (2 * r == b && a / b % 2 == 1)
            let exact = if up then r - b else r
            if Math.ieee_remainder (a as f32 * v) (b as f32 * v) != exact as f32 * v then wrong = wrong + 1
    wrong

def main :: unit -> i32 = \() ->
    let u = 5e-324
    let v = 1e-45f
    let repro_a =
        Math.floor_div 2.5 0.7 == 3.0 &&
        Math.floor_div 9.9 3.3 == 3.0 &&
        Math.floor_div (-0.7) 0.1 == -7.0 &&
        Math.floor_div (-1.0) (-5.0) == 0.0 && !Math.signbit (Math.floor_div (-1.0) (-5.0)) &&
        Math.floor_div (-0.0) 5.0 == 0.0 && Math.signbit (Math.floor_div (-0.0) 5.0)
    let repro_b =
        Math.ieee_remainder (6.0 * u) (11.0 * u) / u == -5.0 &&
        Math.ieee_remainder (6.0f * v) (11.0f * v) / v == -5.0f &&
        Math.ieee_remainder 1.1125369292536017e-308 2.225073858507203e-308 == -1.112536929253601e-308
    let table_ok =
        Math.floor_div 2.1 0.7 == 3.0 &&
        Math.floor_div 2.7 0.7 == 3.0 &&
        Math.floor_div 1.3 (-0.1) == -13.0 &&
        Math.floor_div (-1.3) 0.1 == -13.0 &&
        Math.floor_div 570000000000000.0 0.1 == 5699999999999999.0 &&
        Math.floor_div 5.0161175029956216e16 (-5.924906721255207) == -8466154386870996.0 &&
        Math.floor_div 1102893184.0f 1.9286786f == 571838784.0f &&
        Math.floor_div (-1.0f) (-5.0f) == 0.0f && !Math.signbit (Math.floor_div (-1.0f) (-5.0f)) &&
        Math.floor_div (-0.0f) 5.0f == 0.0f && Math.signbit (Math.floor_div (-0.0f) 5.0f)
    let inf_ok =
        Math.floor_div (-1.7976931348623157e308) (1.0 / 0.0) == -1.0 &&
        Math.floor_div 1.0 (1.0 / 0.0) == 0.0 && !Math.signbit (Math.floor_div 1.0 (1.0 / 0.0)) &&
        Math.floor_div 1.0 0.0 == 1.0 / 0.0
    let counts_ok = wrong_floors () == 0 && wrong_remainders_f64 () == 0 && wrong_remainders_f32 () == 0
    do! IO.puts (if repro_a && repro_b && table_ok && inf_ok && counts_ok then "PASS" else "FAIL")
    0i32
"#;
    for opt in ["-O0", "-O3"] {
        assert_eq!(run_native(source, opt).trim(), "PASS", "opt={opt}");
    }
}

#[test]
fn complex_is_pure_no_alloc_and_opt_in() {
    let pure_src = r#"
@no_alloc
@no_trap
pure def f :: Complex<f64> -> Complex<f64> -> f64 = \a b ->
    Complex.abs (Complex.div (a + b) (Complex.conj a))
f (Complex.of 3.0 4.0) (Complex.of 1.0 2.0)
"#;
    let m = analyze(pure_src).expect("Complex ops must be pure, @no_alloc, @no_trap");
    let wasm_ir = llvm::emit_with_options(
        &m,
        EmitOptions {
            entry: Entry::Library,
            wasm: true,
            debug_output: false,
            runtime_objects: false,
            wasm_simd128: false,
            allocator: Allocator::System,
            f16: F16Path::Soft,
        },
    )
    .unwrap();
    assert!(wasm_ir.contains("@tsuzuri_math_hypot_f64"));

    // Program not mentioning Complex does not load Complex.
    let plain = analyze("1 + 2").unwrap();
    assert!(!plain.records.iter().any(|r| r.name.contains("Complex")));
}

#[test]
fn complex_real_scalar_operators_have_eight_forms() {
    let source = r#"
def main :: unit -> i32 = \() ->
    let c = Complex.of 1.0 2.0
    let lit_line = $"{c + 0.5} {0.5 + c} {c - 0.5} {0.5 - c} {c * 2.0} {2.0 * c} {c / 2.0} {2.0 / Complex.of 1.0 1.0}"
    let cf: Complex<f64> = Complex.of 1.0 2.0
    let k: f64 = 2.0
    let var_line = $"{cf + k} {k + cf} {cf - k} {k - cf} {cf * k} {k * cf} {cf / k} {k / cf}"
    do! IO.puts lit_line
    do! IO.puts var_line
    0i32
"#;
    for opt in ["-O0", "-O3"] {
        let out = run_native(source, opt);
        let lines: Vec<&str> = out.trim().lines().collect();
        assert_eq!(
            lines,
            vec![
                "1.5+2i 1.5+2i 0.5+2i -0.5-2i 2+4i 2+4i 0.5+1i 1-1i",
                "3+2i 3+2i -1+2i 1-2i 2+4i 2+4i 0.5+1i 0.4-0.8i",
            ],
            "opt={opt}"
        );
    }
}

#[test]
fn complex_real_scalars_keep_signed_zero_and_infinity() {
    let source = r#"
def main :: unit -> i32 = \() ->
    let inf = 1.0 / 0.0
    let direct = $"{Complex.of 1.0 inf * 2.0} {Complex.of 1.0 (-0.0) + 2.0} {0.0 - Complex.of 1.0 0.0}"
    let promoted = $"{Complex.of 1.0 inf * Complex.from_real 2.0} {Complex.of 1.0 (-0.0) + Complex.from_real 2.0} {Complex.from_real 0.0 - Complex.of 1.0 0.0}"
    do! IO.puts direct
    do! IO.puts promoted
    0i32
"#;
    for opt in ["-O0", "-O3"] {
        let out = run_native(source, opt);
        let lines: Vec<&str> = out.trim().lines().collect();
        assert_eq!(
            lines,
            vec!["2+infi 3-0i -1-0i", "nan+infi 3+0i -1+0i"],
            "opt={opt}"
        );
    }
}

#[test]
fn complex_real_scalar_matches_scale_and_div() {
    let source = r#"
def main :: unit -> i32 = \() ->
    let inf = 1.0 / 0.0
    let vals = [0.0, -0.0, 1.0, -2.5, 5.0e-324, 1.0e308, inf, -inf]
    let mut ok = true
    for re in vals do
        for im in vals do
            let c = Complex.of re im
            for s in vals do
                let m1 = s * c
                let m2 = Complex.scale s c
                let d1 = s / c
                let d2 = Complex.div (Complex.from_real s) c
                if $"{m1}" != $"{m2}" || $"{d1}" != $"{d2}" then
                    ok = false
                else ()
    do! IO.puts (if ok then "PASS" else "FAIL")
    0i32
"#;
    for opt in ["-O0", "-O3"] {
        assert_eq!(run_native(source, opt).trim(), "PASS", "opt={opt}");
    }
}

#[test]
fn complex_real_scalar_literal_types_and_rejections() {
    let ok = r#"
def main :: unit -> i32 = \() ->
    let c64: Complex<f64> = Complex.of 1.0 2.0
    let a = c64 * 2
    let b = 2 * c64
    let c32: Complex<f32> = Complex.of 1.0 2.0
    let d: Complex<f32> = c32 * 2.0
    if a == b && d == Complex.of 2.0f32 4.0f32 then 0i32 else 1i32
"#;
    analyze(ok).expect("typed Complex literal forms must check");

    let unannotated = analyze("let c = Complex.of 1.0 2.0\nc * 2\n");
    let scalar_unannotated = analyze("let c = Complex.of 1.0 2.0\nc.re * 2\n");
    assert_eq!(
        unannotated.as_ref().map(|_| ()).map_err(|e| e.code),
        scalar_unannotated.as_ref().map(|_| ()).map_err(|e| e.code),
        "unannotated c * 2 must match c.re * 2"
    );

    for bad in [
        "let c: Complex<f64> = Complex.of 1.0 2.0\nlet x: f32 = 2.0\nc * x\n",
        "let c = Complex.of 1.0 2.0\nc ** 2.0\n",
        "let c = Complex.of 1.0 2.0\nc % 2.0\n",
        "let t = Tensor.init [2] (\\_ -> Complex.of 1.0 0.0)\nt * 2.0\n",
        "let big = BigInt.of_i64 5\nlet n: i64 = 2\nbig * n\n",
    ] {
        let err = analyze(bad).expect_err(&format!("expected E1003 for:\n{bad}"));
        assert_eq!(err.code, "E1003", "{bad}: {err:?}");
    }

    // BigInt with integer literals remains valid (C6).
    analyze("let big = BigInt.of_i64 5\nlet _ = big * 2 + 3 * big\n0\n")
        .expect("BigInt * literal must stay accepted");
}

#[test]
fn complex_and_tensor_coexist_and_user_overlap_is_reported() {
    let coexist = r#"
def main :: unit -> i32 = \() ->
    let c: Complex<f64> = Complex.of 1.0 2.0
    let t: Tensor<f64> = Tensor.of_array [2] [3.0, 4.0]
    let c2 = c * 2.0 + 1.0
    let t2 = t * 2.0 + 1.0
    if c2.re == 3.0 && t2[0] == 7.0 then 0i32 else 1i32
"#;
    analyze(coexist).expect("Complex and Tensor OEIs must coexist without E1016");

    let overlap = r#"
record Money { cents: i64 }
instance Mul<Complex<Money>, Money, Complex<Money>> {
    fn mul l r = Complex { re: Money { cents: l.re.cents * r.cents }, im: Money { cents: l.im.cents * r.cents } }
}
0
"#;
    let err =
        analyze(overlap).expect_err("Complex<Money> * Money overlaps Mul<Complex<'a>, 'a, _>");
    assert_eq!(err.code, "E1016");
    assert_eq!(err.kind, Some("overlapping_instance"));
    assert_eq!(err.span.source, Some(0));
    assert_eq!(&overlap[err.span.start..err.span.end], "Mul");
    assert!(
        err.related.iter().any(|rel| {
            rel.role == tsuzuri::diagnostic::RelatedRole::DeclaredHere
                && rel.message.contains("standard library instance")
        }),
        "expected declared_here related note:\n{err:?}"
    );

    let non_overlap = r#"
record Money { cents: i64 }
instance Mul<Money, Complex<f64>, Complex<f64>> {
    fn mul l r = (l.cents as f64) * deref r
}
let m = Money { cents: 3 }
let z = m * Complex.of 2.0 4.0
0
"#;
    analyze(non_overlap).expect("Money * Complex<f64> does not overlap Mul<'a, Complex<'a>, _>");
}

#[test]
fn generic_and_pure_complex_real_scalar_across_editions() {
    use tsuzuri::syntax::Edition;

    let generic_src = r#"
def mul_right :: (Float<'a>, Mul<'a>, Copy<'a>) => Complex<'a> -> 'a -> Complex<'a>
fn mul_right c s = c * s

def mul_left :: (Float<'a>, Mul<'a>, Copy<'a>) => Complex<'a> -> 'a -> Complex<'a>
fn mul_left c s = s * c

def div_left :: (Float<'a>, Numeric<'a>, Add<'a>, Sub<'a>, Mul<'a>, Div<'a>, Ord<'a>, Copy<'a>) => Complex<'a> -> 'a -> Complex<'a>
fn div_left c s = s / c

@no_alloc
@no_trap
pure def pure_combo :: Complex<f64> -> f64 -> Complex<f64> = \c s -> c * s + s - s / c

let a64 = mul_right (Complex.of 1.0 2.0) 3.0
let b64 = mul_left (Complex.of 1.0 2.0) 3.0
let d64 = div_left (Complex.of 1.0 1.0) 2.0
let a32 = mul_right (Complex.of 1.0f32 2.0f32) 3.0f32
let b32 = mul_left (Complex.of 1.0f32 2.0f32) 3.0f32
let d32 = div_left (Complex.of 1.0f32 1.0f32) 2.0f32
let p = pure_combo a64 2.0
0
"#;
    for edition in [Edition::E2026, Edition::E2027, Edition::LATEST] {
        tsuzuri::analyze_with_edition(generic_src, edition)
            .unwrap_or_else(|e| panic!("edition {edition:?} failed: {e:?}"));
    }

    // C17 & C18 hint propagation remains intact (S7).
    let c17_c18 = r#"
def main :: unit -> i32 = \() ->
    let c: Complex<f64> = Complex.of 1.0 2.0
    let b = true
    let k_idx = 3
    let r1 = c + (if b then Complex.of 1 2 else Complex.of 3 4)
    let r2 = c + { Complex.of 1 2 }
    let r3 = c * (match k_idx with | 3 -> Complex.of 1 0 | _ -> Complex.of 0 1)
    let r4 = c + Complex { re: 1, im: 2 }
    let k: f64 = 2.0
    let r5 = k * (if b then 1 else 2)
    do! IO.puts $"{r1} {r2} {r3} {r4} {r5}"
    0i32
"#;
    assert_eq!(run_native(c17_c18, "-O0").trim(), "2+4i 2+4i 1+2i 2+4i 2");
}

#[test]
fn complex_real_scalar_bits_native_and_wasm() {
    fn same_f64_bits(actual: u64, expected: f64) -> bool {
        if expected.is_nan() {
            f64::from_bits(actual).is_nan()
        } else {
            actual == expected.to_bits()
        }
    }
    fn same_f32_bits(actual: u32, expected: f32) -> bool {
        if expected.is_nan() {
            f32::from_bits(actual).is_nan()
        } else {
            actual == expected.to_bits()
        }
    }

    let f64_vals: [f64; 9] = [
        0.0,
        -0.0,
        1.0,
        -2.5,
        5.0e-324,
        1.0e308,
        f64::INFINITY,
        f64::NEG_INFINITY,
        f64::NAN,
    ];
    let f32_vals: [f32; 9] = [
        0.0,
        -0.0,
        1.0,
        -2.5,
        f32::from_bits(1),
        1.0e38,
        f32::INFINITY,
        f32::NEG_INFINITY,
        f32::NAN,
    ];

    // Subset of representative triples covering signed zeros, subnormals, huge values, infinities, NaN, and exact Spec 2 cases.
    let idx_triples: &[(usize, usize, usize)] = &[
        (2, 6, 3), // (1, inf) with -2.5
        (2, 1, 2), // (1, -0.0) with 1.0
        (2, 0, 0), // (1, +0.0) with +0.0 (0.0 - (1+0i) -> (-1, -0.0))
        (0, 1, 1), // (+0.0, -0.0) with -0.0
        (1, 0, 0), // (-0.0, +0.0) with +0.0
        (4, 5, 3), // (subnormal, huge) with -2.5
        (5, 4, 5), // (huge, subnormal) with huge
        (6, 7, 0), // (inf, -inf) with +0.0
        (8, 2, 3), // (NaN, 1.0) with -2.5
        (2, 3, 8), // (1.0, -2.5) with NaN
        (2, 2, 3), // (1.0, 1.0) with -2.5 (exact s / c)
        (0, 2, 2), // (0.0, 1.0) with 1.0 (1 / i = -i)
    ];

    let program = r#"
def val64 :: i64 -> f64 = \idx ->
    match idx with
    | 0 -> 0.0
    | 1 -> -0.0
    | 2 -> 1.0
    | 3 -> -2.5
    | 4 -> 5.0e-324
    | 5 -> 1.0e308
    | 6 -> 1.0 / 0.0
    | 7 -> -1.0 / 0.0
    | _ -> 0.0 / 0.0

def val32 :: i64 -> f32 = \idx ->
    match idx with
    | 0 -> 0.0f32
    | 1 -> -0.0f32
    | 2 -> 1.0f32
    | 3 -> -2.5f32
    | 4 -> Math.ldexp 1.0f32 (-149i32)
    | 5 -> 1.0e38f32
    | 6 -> 1.0f32 / 0.0f32
    | 7 -> -1.0f32 / 0.0f32
    | _ -> 0.0f32 / 0.0f32

export def op64 :: i64 -> i64 -> i64 -> i64 -> Complex<f64> = \kind ri ii si ->
    let c: Complex<f64> = Complex.of (val64 ri) (val64 ii)
    let s: f64 = val64 si
    match kind with
    | 0 -> c + s
    | 1 -> s + c
    | 2 -> c - s
    | 3 -> s - c
    | 4 -> c * s
    | 5 -> s * c
    | 6 -> c / s
    | 7 -> s / c
    | _ -> Complex.div (Complex.from_real s) c

export def op32 :: i64 -> i64 -> i64 -> i64 -> Complex<f32> = \kind ri ii si ->
    let c: Complex<f32> = Complex.of (val32 ri) (val32 ii)
    let s: f32 = val32 si
    match kind with
    | 0 -> c + s
    | 1 -> s + c
    | 2 -> c - s
    | 3 -> s - c
    | 4 -> c * s
    | 5 -> s * c
    | 6 -> c / s
    | 7 -> s / c
    | _ -> Complex.div (Complex.from_real s) c

def fmt64 :: f64 -> string = \v ->
    if Math.is_nan v then "nan"
    elif v == 0.0 && Math.signbit v then "-0.0"
    else $"{v}"

def fmt32 :: f32 -> string = \v ->
    if Math.is_nan v then "nan"
    elif v == 0.0f32 && Math.signbit v then "-0.0"
    else $"{v}"

def main :: unit -> i32 = \() ->
    let triples = [(2, 6, 3), (2, 1, 2), (2, 0, 0), (0, 1, 1), (1, 0, 0), (4, 5, 3), (5, 4, 5), (6, 7, 0), (8, 2, 3), (2, 3, 8), (2, 2, 3), (0, 2, 2)]
    for (ri, ii, si) in triples do
        for kind = 0 to 8 do
            let z64 = op64 kind ri ii si
            let z32 = op32 kind ri ii si
            do! IO.puts $"{fmt64 z64.re} {fmt64 z64.im} {fmt32 z32.re} {fmt32 z32.im}"
    0i32
"#;

    let parse_f64 = |tok: &str| -> u64 {
        match tok {
            "nan" => f64::NAN.to_bits(),
            "inf" => f64::INFINITY.to_bits(),
            "-inf" => f64::NEG_INFINITY.to_bits(),
            "-0.0" | "-0" => (-0.0f64).to_bits(),
            _ => tok.parse::<f64>().expect(tok).to_bits(),
        }
    };
    let parse_f32 = |tok: &str| -> u32 {
        match tok {
            "nan" => f32::NAN.to_bits(),
            "inf" => f32::INFINITY.to_bits(),
            "-inf" => f32::NEG_INFINITY.to_bits(),
            "-0.0" | "-0" => (-0.0f32).to_bits(),
            _ => tok.parse::<f32>().expect(tok).to_bits(),
        }
    };

    let expected64 = |kind: usize, re: f64, im: f64, s: f64| -> Option<(f64, f64)> {
        Some(match kind {
            0 => (re + s, im),
            1 => (s + re, im),
            2 => (re - s, im),
            3 => (s - re, -im),
            4 => (re * s, im * s),
            5 => (s * re, s * im),
            6 => (re / s, im / s),
            _ => return None,
        })
    };
    let expected32 = |kind: usize, re: f32, im: f32, s: f32| -> Option<(f32, f32)> {
        Some(match kind {
            0 => (re + s, im),
            1 => (s + re, im),
            2 => (re - s, im),
            3 => (s - re, -im),
            4 => (re * s, im * s),
            5 => (s * re, s * im),
            6 => (re / s, im / s),
            _ => return None,
        })
    };

    let dir = std::env::temp_dir().join(format!("tsuzuri-nc21-bits-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let native_dir = dir.join("native");
    let lib_dir = dir.join("wasm_lib");
    std::fs::create_dir_all(&native_dir).unwrap();
    std::fs::create_dir_all(&lib_dir).unwrap();
    let main_tz = native_dir.join("Main.tz");
    std::fs::write(&main_tz, program).unwrap();
    let wasm_lib_src = program.split("def fmt64").next().unwrap();
    let lib_tz = lib_dir.join("Main.tz");
    std::fs::write(&lib_tz, wasm_lib_src).unwrap();
    let bin = env!("CARGO_BIN_EXE_tsuzuri");

    for opt in ["-O0", "-O3"] {
        let native = Command::new(bin)
            .args(["run", "--no-cache", opt])
            .arg(&main_tz)
            .output()
            .unwrap();
        assert!(
            native.status.success(),
            "native {opt} failed:\n{}",
            String::from_utf8_lossy(&native.stderr)
        );
        let native_stdout = String::from_utf8_lossy(&native.stdout);
        let mut lines = native_stdout.lines();

        for &(ri, ii, si) in idx_triples {
            let (re64, im64, s64) = (f64_vals[ri], f64_vals[ii], f64_vals[si]);
            let (re32, im32, s32) = (f32_vals[ri], f32_vals[ii], f32_vals[si]);
            let mut s_div_c64 = (0u64, 0u64);
            let mut s_div_c32 = (0u32, 0u32);
            for kind in 0..=8 {
                let parts: Vec<&str> = lines.next().unwrap().split_whitespace().collect();
                let (got64_re, got64_im) = (parse_f64(parts[0]), parse_f64(parts[1]));
                let (got32_re, got32_im) = (parse_f32(parts[2]), parse_f32(parts[3]));
                if let Some((exp_re, exp_im)) = expected64(kind, re64, im64, s64) {
                    assert!(
                        same_f64_bits(got64_re, exp_re) && same_f64_bits(got64_im, exp_im),
                        "native f64 {opt} kind={kind} ({ri},{ii},{si}): got ({:#x},{:#x}), expected ({exp_re:?},{exp_im:?})",
                        got64_re,
                        got64_im
                    );
                } else if kind == 7 {
                    s_div_c64 = (got64_re, got64_im);
                } else {
                    assert!(
                        same_f64_bits(s_div_c64.0, f64::from_bits(got64_re))
                            && same_f64_bits(s_div_c64.1, f64::from_bits(got64_im)),
                        "native f64 s/c != Complex.div {opt}"
                    );
                }
                if let Some((exp_re, exp_im)) = expected32(kind, re32, im32, s32) {
                    assert!(
                        same_f32_bits(got32_re, exp_re) && same_f32_bits(got32_im, exp_im),
                        "native f32 {opt} kind={kind} ({ri},{ii},{si})"
                    );
                } else if kind == 7 {
                    s_div_c32 = (got32_re, got32_im);
                } else {
                    assert!(
                        same_f32_bits(s_div_c32.0, f32::from_bits(got32_re))
                            && same_f32_bits(s_div_c32.1, f32::from_bits(got32_im)),
                        "native f32 s/c != Complex.div {opt}"
                    );
                }
            }
            if (ri, ii, si) == (2, 2, 3) {
                // -2.5 / (1 + 1i) = -1.25 + 1.25i
                assert!(same_f64_bits(s_div_c64.0, -1.25) && same_f64_bits(s_div_c64.1, 1.25));
                assert!(same_f32_bits(s_div_c32.0, -1.25) && same_f32_bits(s_div_c32.1, 1.25));
            }
            if (ri, ii, si) == (0, 2, 2) {
                // 1.0 / (0 + 1i) = 0 - 1i
                assert!(f64::from_bits(s_div_c64.0) == 0.0 && same_f64_bits(s_div_c64.1, -1.0));
                assert!(f32::from_bits(s_div_c32.0) == 0.0 && same_f32_bits(s_div_c32.1, -1.0));
            }
        }

        // WASM module with exported op64/op32 (no console IO entry so imports == 0): read raw IEEE bits via DataView.
        let wasm_lib_src = program.split("def fmt64").next().unwrap();
        let lib_dir = dir.join("wasm_lib");
        std::fs::create_dir_all(&lib_dir).unwrap();
        let lib_tz = lib_dir.join("Main.tz");
        std::fs::write(&lib_tz, wasm_lib_src).unwrap();
        let wasm_path = dir.join(format!("nc21{opt}.wasm"));
        let build = Command::new(bin)
            .args(["build", "--target", "wasm32", "--no-cache", opt, "-o"])
            .arg(&wasm_path)
            .arg(&lib_tz)
            .output()
            .unwrap();
        assert!(
            build.status.success(),
            "wasm build {opt} failed:\n{}",
            String::from_utf8_lossy(&build.stderr)
        );

        let js = r#"
const fs = require("node:fs");
const bytes = fs.readFileSync(process.argv[1]);
const mod = new WebAssembly.Module(bytes);
if (WebAssembly.Module.imports(mod).length !== 0) process.exit(2);
const inst = new WebAssembly.Instance(mod).exports;
const out = Number(inst.tsuzuri_alloc(16n)) >>> 0;
const triples = [[2,6,3],[2,1,2],[2,0,0],[0,1,1],[1,0,0],[4,5,3],[5,4,5],[6,7,0],[8,2,3],[2,3,8],[2,2,3],[0,2,2]];
const lines = [];
for (const [ri, ii, si] of triples) {
  for (let kind = 0n; kind <= 8n; kind++) {
    inst.tz_op64(out, kind, BigInt(ri), BigInt(ii), BigInt(si));
    let dv = new DataView(inst.memory.buffer, out, 16);
    const r64 = dv.getBigUint64(0, true).toString(16);
    const i64 = dv.getBigUint64(8, true).toString(16);
    inst.tz_op32(out, kind, BigInt(ri), BigInt(ii), BigInt(si));
    dv = new DataView(inst.memory.buffer, out, 8);
    const r32 = dv.getUint32(0, true).toString(16);
    const i32 = dv.getUint32(4, true).toString(16);
    lines.push(`${r64} ${i64} ${r32} ${i32}`);
  }
}
inst.tsuzuri_free(out);
process.stdout.write(lines.join("\n") + "\n");
"#;
        let node_run = Command::new("node")
            .args(["-e", js])
            .arg(&wasm_path)
            .output()
            .unwrap();
        assert!(
            node_run.status.success(),
            "wasm node run {opt} failed (code {:?}):\n{}",
            node_run.status.code(),
            String::from_utf8_lossy(&node_run.stderr)
        );
        let wasm_stdout = String::from_utf8_lossy(&node_run.stdout);
        let mut wlines = wasm_stdout.lines();
        for &(ri, ii, si) in idx_triples {
            let (re64, im64, s64) = (f64_vals[ri], f64_vals[ii], f64_vals[si]);
            let (re32, im32, s32) = (f32_vals[ri], f32_vals[ii], f32_vals[si]);
            let mut s_div_c64 = (0u64, 0u64);
            let mut s_div_c32 = (0u32, 0u32);
            for kind in 0..=8 {
                let parts: Vec<&str> = wlines.next().unwrap().split_whitespace().collect();
                let got64_re = u64::from_str_radix(parts[0], 16).unwrap();
                let got64_im = u64::from_str_radix(parts[1], 16).unwrap();
                let got32_re = u32::from_str_radix(parts[2], 16).unwrap();
                let got32_im = u32::from_str_radix(parts[3], 16).unwrap();
                if let Some((exp_re, exp_im)) = expected64(kind, re64, im64, s64) {
                    assert!(
                        same_f64_bits(got64_re, exp_re) && same_f64_bits(got64_im, exp_im),
                        "wasm f64 {opt} kind={kind} ({ri},{ii},{si})"
                    );
                } else if kind == 7 {
                    s_div_c64 = (got64_re, got64_im);
                } else {
                    assert!(
                        same_f64_bits(s_div_c64.0, f64::from_bits(got64_re))
                            && same_f64_bits(s_div_c64.1, f64::from_bits(got64_im)),
                        "wasm f64 s/c != Complex.div {opt}"
                    );
                }
                if let Some((exp_re, exp_im)) = expected32(kind, re32, im32, s32) {
                    assert!(
                        same_f32_bits(got32_re, exp_re) && same_f32_bits(got32_im, exp_im),
                        "wasm f32 {opt} kind={kind} ({ri},{ii},{si})"
                    );
                } else if kind == 7 {
                    s_div_c32 = (got32_re, got32_im);
                } else {
                    assert!(
                        same_f32_bits(s_div_c32.0, f32::from_bits(got32_re))
                            && same_f32_bits(s_div_c32.1, f32::from_bits(got32_im)),
                        "wasm f32 s/c != Complex.div {opt}"
                    );
                }
            }
        }
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn complex_overflow_underflow_and_zero_pow_gb50() {
    let lib_src = r#"
def within_ulp :: f64 -> f64 -> i32 -> bool = \actual expected max_ulp ->
    if actual == expected then true
    elif !Math.is_finite actual || !Math.is_finite expected then false
    else
        let mut x = actual
        let mut i = 0i32
        while i < max_ulp && x != expected do
            x = Math.nextafter x expected
            i = i + 1i32
        x == expected

def c_within :: Complex<f64> -> f64 -> f64 -> i32 -> bool = \z re im max_ulp ->
    within_ulp z.re re max_ulp && within_ulp z.im im max_ulp

export def check_gb50 :: i32 -> i32 = \_ ->
    let zero = Complex.of 0.0 0.0
    let inf = 1.0 / 0.0
    let nan = 0.0 / 0.0
    let pi4 = 0.7853981633974483

    // 6 repro cases
    let p02 = Complex.pow zero (Complex.of 2.0 0.0)
    let r1 = p02.re == 0.0 && p02.im == 0.0
    let th90 = Complex.tanh (Complex.of 90.0f32 0.0f32)
    let r2 = th90.re == 1.0f32 && th90.im == 0.0f32
    let e1000 = Complex.exp (Complex.of 1000.0 0.0)
    let r3 = e1000.re == inf && e1000.im == 0.0
    let sq308 = Complex.sqrt (Complex.of 1.0e308 0.0)
    let r4 = within_ulp sq308.re 1.0e154 4i32 && sq308.im == 0.0
    let lg = Complex.log (Complex.of 1.5e308 1.5e308)
    let r5 = c_within lg 709.9482473405542 pi4 4i32
    let dv = Complex.of 1.0e-300 0.0 / Complex.of 3.5e-323 1.5e-323
    let r6 = c_within dv 2.442785815777887e22 (-10469082067619516000000.0) 4i32

    // Other forms
    let c_iter = Complex.of (-0.25) 0.5
    let mut z_iter = zero
    let mut iter_ok = true
    for _ in 0 .. 4 do
        z_iter = Complex.pow z_iter (Complex.of 2.0 0.0) + c_iter
        if Complex.is_nan z_iter then iter_ok = false
    let o1 = iter_ok
    let p021 = Complex.pow zero (Complex.of 2.0 1.0)
    let o2 = p021.re == 0.0 && p021.im == 0.0
    let t1800 = Complex.tan (Complex.of 1.0 800.0)
    let o3 = t1800.re == 0.0 && t1800.im == 1.0
    let th20 = Complex.tanh (Complex.of 20.0 1.0)
    let o4 = th20.re == 1.0 && within_ulp th20.im 7.726035185161155e-18 8i32
    let e709 = Complex.exp (Complex.of 709.9 pi4)
    let o5 = c_within e709 1.4293471013865737e308 1.4293471013865737e308 8i32
    let ch710 = Complex.cosh (Complex.of 710.6 pi4)
    let o6 = c_within ch710 1.4391757976662107e308 1.4391757976662107e308 8i32
    let sh800 = Complex.sinh (Complex.of 800.0 0.0)
    let o7 = sh800.re == inf && sh800.im == 0.0
    let s800i = Complex.sin (Complex.of 0.0 800.0)
    let o8 = s800i.re == 0.0 && s800i.im == inf
    let c800i = Complex.cos (Complex.of 0.0 800.0)
    let o9 = c800i.re == inf && c800i.im == 0.0 && Math.signbit c800i.im
    let sq_sub = Complex.sqrt (Complex.of 0.0 5.0e-324)
    let o10 = c_within sq_sub 1.5717277847026288e-162 1.5717277847026288e-162 8i32
    let lg_sub = Complex.log (Complex.of 5.0e-324 5.0e-324)
    let o11 = c_within lg_sub (-744.0934983311013) pi4 8i32
    let dv_a = Complex.of 1.0e-25 1.0e308 / Complex.of 1.0e10 1.0e-320
    let o12 = within_ulp dv_a.re 1.000988867182683e-32 8i32
    let dv_b = Complex.of 1.0e308 1.5e-323 / Complex.of 1.0e-310 0.0
    let o13 = within_ulp dv_b.im 1.482196937523744e-13 8i32
    let dv_real = 1.0e-300 / Complex.of 3.5e-323 1.5e-323
    let dv_fn = Complex.div (Complex.of 1.0e-300 0.0) (Complex.of 3.5e-323 1.5e-323)
    let o14 = dv_real == dv && dv_fn == dv
    let e1450 = Complex.exp (Complex.of 1450.0 5.0e-324)
    let sh1450 = Complex.sinh (Complex.of 1450.0 5.0e-324)
    let o15 =
        e1450.re == inf && within_ulp e1450.im 2.6350169706336343e306 16i32 &&
        sh1450.re == inf && within_ulp sh1450.im 1.3175084853168172e306 16i32

    // Edge cases that must remain NaN / inf / exact
    let p00 = Complex.pow zero zero
    let e1 = p00.re == 1.0 && p00.im == 0.0
    let p0m1 = Complex.pow zero (Complex.of (-1.0) 0.0)
    let e2 = Complex.is_nan p0m1
    let p0nan = Complex.pow zero (Complex.of 2.0 nan)
    let e3 = Complex.is_nan p0nan
    let th_nan = Complex.tanh (Complex.of nan 0.0)
    let e4 = Math.is_nan th_nan.re
    let dv_inf = Complex.of 1.0e300 1.0e-10 / Complex.of 1.0e-20 1.0e-320
    let e5 = dv_inf.re == inf && within_ulp dv_inf.im (-9.999888670826832e19) 8i32

    // Normal range bit-exactness check against baseline formulas
    let zn = Complex.of 3.25 (-1.75)
    let wn = Complex.of (-2.5) 4.125
    let r_n = Math.hypot zn.re zn.im
    let sq_ref_u = Math.sqrt ((r_n + zn.re) * 0.5)
    let sq_ref_v = zn.im / (sq_ref_u + sq_ref_u)
    let sq_n = Complex.sqrt zn
    let lg_n = Complex.log zn
    let ex_n = Complex.exp zn
    let sh_n = Complex.sinh zn
    let ch_n = Complex.cosh zn
    let sn_n = Complex.sin zn
    let cs_n = Complex.cos zn
    let r_div = wn.re / wn.im
    let d_div = wn.im + wn.re * r_div
    let dv_n = zn / wn
    let norm_ok =
        sq_n.re == sq_ref_u && sq_n.im == sq_ref_v &&
        lg_n.re == Math.log r_n && lg_n.im == Math.atan2 zn.im zn.re &&
        ex_n.re == Math.exp zn.re * Math.cos zn.im && ex_n.im == Math.exp zn.re * Math.sin zn.im &&
        sh_n.re == Math.sinh zn.re * Math.cos zn.im && sh_n.im == Math.cosh zn.re * Math.sin zn.im &&
        ch_n.re == Math.cosh zn.re * Math.cos zn.im && ch_n.im == Math.sinh zn.re * Math.sin zn.im &&
        sn_n.re == Math.sin zn.re * Math.cosh zn.im && sn_n.im == Math.cos zn.re * Math.sinh zn.im &&
        cs_n.re == Math.cos zn.re * Math.cosh zn.im && cs_n.im == -(Math.sin zn.re * Math.sinh zn.im) &&
        dv_n.re == (zn.im + zn.re * r_div) / d_div && dv_n.im == (zn.im * r_div - zn.re) / d_div

    if !r1 then 1i32
    elif !r2 then 2i32
    elif !r3 then 3i32
    elif !r4 then 4i32
    elif !r5 then 5i32
    elif !r6 then 6i32
    elif !o1 then 11i32
    elif !o2 then 12i32
    elif !o3 then 13i32
    elif !o4 then 14i32
    elif !o5 then 15i32
    elif !o6 then 16i32
    elif !o7 then 17i32
    elif !o8 then 18i32
    elif !o9 then 19i32
    elif !o10 then 20i32
    elif !o11 then 21i32
    elif !o12 then 22i32
    elif !o13 then 23i32
    elif !o14 then 24i32
    elif !o15 then 25i32
    elif !e1 then 31i32
    elif !e2 then 32i32
    elif !e3 then 33i32
    elif !e4 then 34i32
    elif !e5 then 35i32
    elif !norm_ok then 41i32
    else 0i32
"#;

    let native_src = format!(
        "{lib_src}\ndef main :: unit -> i32 = \\() ->\n    do! IO.puts $\"{{check_gb50 0i32}}\"\n    0i32\n"
    );
    let bin = env!("CARGO_BIN_EXE_tsuzuri");
    let dir = std::env::temp_dir().join(format!(
        "tsuzuri-gb50-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let native_dir = dir.join("native");
    let wasm_dir = dir.join("wasm");
    std::fs::create_dir_all(&native_dir).unwrap();
    std::fs::create_dir_all(&wasm_dir).unwrap();
    let main_tz = native_dir.join("Main.tz");
    let lib_tz = wasm_dir.join("Main.tz");
    std::fs::write(&main_tz, &native_src).unwrap();
    std::fs::write(&lib_tz, lib_src).unwrap();

    for args in [
        vec!["run", "--no-cache", "-O0"],
        vec!["run", "--no-cache", "-O3"],
        vec!["run", "--no-cache", "--backend", "fast"],
    ] {
        let out = Command::new(bin)
            .args(&args)
            .arg(&main_tz)
            .output()
            .unwrap();
        let stdout = String::from_utf8_lossy(&out.stdout);
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(
            out.status.success(),
            "args={args:?}\nstdout:\n{stdout}\nstderr:\n{stderr}"
        );
        assert_eq!(
            stdout.trim(),
            "0",
            "args={args:?} failed case {}",
            stdout.trim()
        );
    }

    for opt in ["-O0", "-O3"] {
        let wasm_path = dir.join(format!("gb50{opt}.wasm"));
        let build = Command::new(bin)
            .args(["build", "--target", "wasm32", "--no-cache", opt, "-o"])
            .arg(&wasm_path)
            .arg(&lib_tz)
            .output()
            .unwrap();
        assert!(
            build.status.success(),
            "wasm build {opt} failed:\n{}",
            String::from_utf8_lossy(&build.stderr)
        );
        let js = r#"
const fs = require("node:fs");
const bytes = fs.readFileSync(process.argv[1]);
const mod = new WebAssembly.Module(bytes);
if (WebAssembly.Module.imports(mod).length !== 0) process.exit(2);
const inst = new WebAssembly.Instance(mod).exports;
process.stdout.write(String(inst.tz_check_gb50(0)));
"#;
        let node_run = Command::new("node")
            .args(["-e", js])
            .arg(&wasm_path)
            .output()
            .unwrap();
        assert!(
            node_run.status.success(),
            "wasm node run {opt} failed:\n{}",
            String::from_utf8_lossy(&node_run.stderr)
        );
        let got = String::from_utf8_lossy(&node_run.stdout);
        assert_eq!(got.trim(), "0", "wasm32 {opt} failed case {}", got.trim());
    }
    let _ = std::fs::remove_dir_all(&dir);
}
