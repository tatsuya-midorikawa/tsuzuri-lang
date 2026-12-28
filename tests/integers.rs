use tsuzuri::{analyze, check::Type, llvm};

#[test]
fn integer_builtin_signatures_and_constraints() {
    for (source, expected) in [
        ("Int.count_ones 255i8u", Type::I64),
        ("Int.leading_zeros 0i128", Type::I64),
        ("Int.rotate_left 1i32 33", Type::Integer(32, true)),
        ("Int.unsigned_abs (-128i8)", Type::Integer(8, false)),
        ("Int.abs_diff (-128i8) 127i8", Type::Integer(8, false)),
        ("Int.widening_mul 2i64 3i64", Type::Integer(128, true)),
        ("Int.saturating_mul 100i8 100i8", Type::Integer(8, true)),
    ] {
        let module = analyze(source).unwrap();
        assert_eq!(
            module.functions[module.entry.unwrap()].signature.result,
            expected
        );
    }
    analyze("def count :: Integer<'a> => 'a -> i64\nfn count value = Int.count_ones value")
        .unwrap();
    for (source, code) in [
        ("Int.is_power_of_two 1i64", "E1005"),
        ("Int.unsigned_abs 1i64u", "E1005"),
        ("Int.widening_mul 1i128 2i128", "E1005"),
        ("Int.count_ones 1.0", "E1005"),
        ("instance UnsignedInteger<i64> {}", "E1016"),
        (
            "def absolute :: SignedInteger<'a> => 'a -> 'b\nfn absolute value = Int.unsigned_abs value",
            "E1015",
        ),
    ] {
        let error = analyze(source).expect_err(source);
        assert_eq!(error.code, code, "{source}\n{}", error.message);
    }
}

/// The bit and selection builtins, written over `left` and `right`.
const SELECTION_EXPRESSIONS: [&str; 11] = [
    "Int.min left right",
    "Int.max left right",
    "Int.clamp left right right",
    "Int.count_ones left",
    "Int.leading_zeros left",
    "Int.trailing_zeros left",
    "Int.rotate_left left (-1)",
    "Int.rotate_right left 65",
    "Int.swap_bytes left",
    "Int.reverse_bits left",
    "Int.abs_diff left right",
];

#[test]
fn integer_bit_and_selection_intrinsics_are_typed_and_deterministic() {
    for bits in [8, 16, 32, 64, 128] {
        for suffix in ["", "u"] {
            let ty = format!("i{bits}{suffix}");
            for expression in SELECTION_EXPRESSIONS {
                let module = analyze(&format!(
                    "def run :: {ty} -> {ty} -> i64\nfn run left right = ({expression}) as i64"
                ))
                .unwrap();
                for wasm in [false, true] {
                    let ir = llvm::emit_target(&module, llvm::Entry::Library, wasm).unwrap();
                    assert_eq!(
                        ir,
                        llvm::emit_target(&module, llvm::Entry::Library, wasm).unwrap()
                    );
                    if expression.contains("zeros") {
                        assert!(ir.contains("i1 false)"));
                    }
                }
            }
        }
    }
}

/// Number formatting links `numeric.ll`, which declares `llvm.smin.i32`, `llvm.smax.i32`, and
/// `llvm.ctlz.i32` itself. The generated code declares the same intrinsics for `i32` and `i32u`;
/// LLVM rejects the second `declare` even when only its attribute group differs (D12).
#[test]
fn integer_intrinsics_beside_number_formatting_declare_each_symbol_once() {
    for bits in [8, 16, 32, 64, 128] {
        for suffix in ["", "u"] {
            let ty = format!("i{bits}{suffix}");
            // One module per type holds every expression: its declarations are the union of the
            // expressions' and meet the runtime's once, and the type checker runs once.
            let library: String = SELECTION_EXPRESSIONS
                .iter()
                .enumerate()
                .map(|(index, expression)| {
                    format!(
                        "def run{index} :: {ty} -> {ty} -> string\nfn run{index} left right = str (({expression}) as i64)\n"
                    )
                })
                .collect();
            // A float is shown by the numeric runtime, which declares the same intrinsics as the
            // integer expressions; integers alone are shown by the integer formatter (D2).
            let library = format!("{library}def shown :: f64 -> string\nfn shown x = str x\n");
            // The top-level result is shown through `@tsuzuri_soft_format` in the console entry.
            let total = SELECTION_EXPRESSIONS
                .iter()
                .map(|expression| format!("(({expression}) as i64)"))
                .collect::<Vec<_>>()
                .join(" + ");
            let console = format!("let left: {ty} = 5\nlet right: {ty} = 9\n({total}) as f64\n");
            let programs = [
                (llvm::Entry::Library, analyze(&library).unwrap()),
                (llvm::Entry::Console, analyze(&console).unwrap()),
            ];
            for (entry, module) in &programs {
                for wasm in [false, true] {
                    let ir = llvm::emit_target(module, *entry, wasm).unwrap();
                    assert_eq!(ir, llvm::emit_target(module, *entry, wasm).unwrap());
                    assert!(
                        ir.contains("define weak hidden i32 @tsuzuri_soft_format("),
                        "{ty}: {entry:?}: numeric.ll is linked"
                    );
                    assert_eq!(
                        llvm::duplicate_declarations(&ir),
                        Vec::<String>::new(),
                        "{ty}: {entry:?} wasm={wasm}"
                    );
                }
            }
        }
    }
}

#[test]
fn checked_saturating_and_power_lowering_preserves_maybe_layout() {
    for bits in [8, 16, 32, 64, 128] {
        for suffix in ["", "u"] {
            let ty = format!("i{bits}{suffix}");
            for operation in [
                "checked_add",
                "checked_sub",
                "checked_mul",
                "checked_div",
                "checked_rem",
                "checked_pow",
                "checked_gcd",
                "checked_lcm",
                "saturating_add",
                "saturating_sub",
                "saturating_mul",
                "wrapping_pow",
            ] {
                let right = if operation.ends_with("pow") {
                    "3"
                } else {
                    "right"
                };
                let expression = format!("Int.{operation} left {right}");
                let body = if operation.starts_with("checked_") {
                    format!("match {expression} with | Some value -> value as i64 | None -> 0")
                } else {
                    format!("({expression}) as i64")
                };
                let module = analyze(&format!(
                    "def run :: {ty} -> {ty} -> i64\nfn run left right = {body}"
                ))
                .unwrap();
                for wasm in [false, true] {
                    let ir = llvm::emit_target(&module, llvm::Entry::Library, wasm).unwrap();
                    assert_eq!(
                        ir,
                        llvm::emit_target(&module, llvm::Entry::Library, wasm).unwrap()
                    );
                    assert!(!ir.contains("mul.with.overflow.i128"));
                    if operation == "checked_lcm" && bits < 128 {
                        let expected_call =
                            format!("call {{ i{bits}, i1 }} @llvm.umul.with.overflow.i{bits}(");
                        assert_eq!(
                            ir.matches(&expected_call).count(),
                            1,
                            "{ty} wasm={wasm}: expected one {expected_call}"
                        );
                    }
                }
            }
        }
    }
}

/// D20: `Bytes` ASCII integer writers and parsers coexist cleanly with float number formatting
/// (`numeric.ll`) and `Int.leading_zeros` without duplicate declarations, deterministically on
/// both native and WebAssembly targets.
#[test]
fn ascii_writers_beside_number_formatting_declare_each_symbol_once() {
    let source = r#"
def format_mix :: own i64 -> own i64u -> own f64 -> string
fn format_mix signed_val unsigned_val float_val =
    let mut buf = new [ubyte](64, \_ -> 0ubyte)
    let p1 = Bytes.put_i64 0 signed_val (ref mut buf)
    let p2 = Bytes.put_u64 p1 unsigned_val (ref mut buf)
    let p3 = Bytes.put_hex p2 unsigned_val (ref mut buf)
    let p4 = Bytes.put_hex_up p3 unsigned_val (ref mut buf)
    let lz = Int.leading_zeros unsigned_val
    $"{p4}:{lz}:{float_val}"
"#;
    let module = analyze(source).unwrap();
    for wasm in [false, true] {
        let ir = llvm::emit_target(&module, llvm::Entry::Library, wasm).unwrap();
        assert_eq!(
            ir,
            llvm::emit_target(&module, llvm::Entry::Library, wasm).unwrap()
        );
        assert!(ir.contains("define weak hidden i32 @tsuzuri_soft_format("));
        assert!(ir.contains("@tz.integer.digits_u64("));
        assert!(ir.contains("@tz.integer.pairs"));
        assert_eq!(
            llvm::duplicate_declarations(&ir),
            Vec::<String>::new(),
            "wasm={wasm}"
        );
    }
}

#[test]
fn d23_flexible_shift_rhs_all_widths_inference_and_edge_cases() {
    // Every (LHS integer width, RHS integer width) pair compiles deterministically for native & WASM.
    let widths = [
        "i8", "i16", "i32", "i64", "i128", "i8u", "i16u", "i32u", "i64u", "i128u",
    ];
    let mut source = String::new();
    for (li, lhs) in widths.iter().enumerate() {
        for (ri, rhs) in widths.iter().enumerate() {
            source.push_str(&format!(
                "def s_{li}_{ri} :: {lhs} -> {rhs} -> {lhs}\nfn s_{li}_{ri} x n = (x <<< n) ^ (x >>> n)\n"
            ));
        }
    }
    source.push_str("s_0_3 1i8 2i64 as i64\n");
    let module = analyze(&source).unwrap_or_else(|e| panic!("{}: {}", e.code, e.message));
    for wasm in [false, true] {
        let ir = llvm::emit_target(&module, llvm::Entry::Library, wasm).unwrap();
        assert_eq!(
            ir,
            llvm::emit_target(&module, llvm::Entry::Library, wasm).unwrap()
        );
        assert!(llvm::duplicate_declarations(&ir).is_empty());
    }

    // Type inference preservation & flexible literal / DEFLATE / A40 / SIMD / generic / const patterns.
    for (src, expected) in [
        ("1 <<< 8", Type::Integer(32, true)),
        ("let x: i32u = 1 <<< 8\nx", Type::Integer(32, false)),
        ("let n = 4i64\n1 <<< n", Type::I64),
        (
            "let n = 4i64\nlet x: i16u = 1 <<< n\nx",
            Type::Integer(16, false),
        ),
        (
            "let bitbuf: i64u = 0x1234i64u\nlet entry: i32u = 0x104i32u\nbitbuf >>> (entry & 255)",
            Type::Integer(64, false),
        ),
        (
            "let mut bitbuf: i64u = 0i64u\nlet len: i64 = 5\nbitbuf |= 1 <<< len\nbitbuf",
            Type::Integer(64, false),
        ),
        (
            "let x = 1i16u\nlet n = 3i64\n((ref x) <<< n) ^ (x >>> (ref n)) ^ ((ref x) <<< (ref n))",
            Type::Integer(16, false),
        ),
        (
            "let v: i32x4 = Simd.splat 1i32\nlet n: i64 = 3\nSimd.sum_lanes ((v <<< n) ^ (v >>> 1))",
            Type::Integer(32, true),
        ),
        (
            "def sh :: Integer<'a> => 'a -> i64 -> 'a\nfn sh x n = x <<< n\nsh 1i16u 4",
            Type::Integer(16, false),
        ),
        (
            "const C: i16u = (1i16u <<< 5i64) ^ (256i16u >>> (-12i8))\nC",
            Type::Integer(16, false),
        ),
        ("let x: i8u = 1i8u\nx <<< 300", Type::Integer(8, false)),
        ("let x: i8u = 1i8u\nx <<< (-1)", Type::Integer(8, false)),
    ] {
        let module = analyze(src).unwrap_or_else(|e| panic!("{src}\n{}: {}", e.code, e.message));
        assert_eq!(
            module.functions[module.entry.unwrap()].signature.result,
            expected,
            "{src}"
        );
        for wasm in [false, true] {
            let ir = llvm::emit_target(&module, llvm::Entry::Library, wasm).unwrap();
            assert_eq!(
                ir,
                llvm::emit_target(&module, llvm::Entry::Library, wasm).unwrap()
            );
        }
    }

    // Rejections: non-integer LHS/RHS and calling a Bits<'a> shift helper with a non-integer Bits type.
    for (bad, code) in [
        ("1i64 <<< \"a\"", "E1003"),
        ("1i64 <<< 2.0", "E1003"),
        ("1i64 <<< true", "E1003"),
        ("1.0 <<< 2", "E1005"),
        ("true <<< 1", "E1003"),
        ("let f: f32x4 = Simd.splat 1.0f32\nf <<< 2i64", "E1003"),
        (
            "record Flags { raw: i64 }\ninstance Bits<Flags> {\n    fn bit_and a b = Flags { raw: a.raw & b.raw }\n    fn bit_or a b = Flags { raw: a.raw | b.raw }\n    fn bit_xor a b = Flags { raw: a.raw ^ b.raw }\n    fn bit_not a = Flags { raw: ~a.raw }\n    fn shl a b = Flags { raw: a.raw <<< b.raw }\n    fn shr a b = Flags { raw: a.raw >>> b.raw }\n    fn ushr a b = Flags { raw: Bits.ushr a.raw b.raw }\n}\ndef bad :: Bits<'a> => 'a -> i64 -> 'a\nfn bad x n = x <<< n\nbad (Flags { raw: 1 }) 2\n",
            "E1005",
        ),
    ] {
        let err = analyze(bad).expect_err(bad);
        assert_eq!(err.code, code, "{bad}\n{}", err.message);
    }
}

/// D24: `Int.select` type-checks for all 10 integer types, lowers to a single branchless `select`
/// instruction with zero basic-block splits, works in `const def` / partial / higher-order positions,
/// and preserves strict left-to-right eager evaluation across native and WebAssembly at `-O0` and `-O3`.
#[test]
fn d24_int_select_branchless_ir_types_and_eager_runtime() {
    use tsuzuri::driver::{Target, TestOptions, run_tests};

    let types = [
        ("i8", "i8"),
        ("i16", "i16"),
        ("i32", "i32"),
        ("i64", "i64"),
        ("i128", "i128"),
        ("i8u", "i8"),
        ("i16u", "i16"),
        ("i32u", "i32"),
        ("i64u", "i64"),
        ("i128u", "i128"),
    ];
    let mut ir_source = String::from(
        "@no_alloc @no_copy @no_trap @terminates\n\
         pure def poly_pick :: Integer<'a> => own bool -> own 'a -> own 'a -> 'a\n\
         fn poly_pick c a b = Int.select c a b\n\
         export def higher :: i64 -> i64 = \\x ->\n\
             let f = Int.select true 10i64\n\
             let g = Int.select\n\
             (f x) + (g false x 20i64)\n",
    );
    for (tz_ty, _) in types {
        ir_source.push_str(&format!(
            "def pick_{tz_ty} :: bool -> {tz_ty} -> {tz_ty} -> {tz_ty} = \\c a b -> Int.select c a b\n"
        ));
    }
    ir_source.push_str("export def run_picks :: bool -> i64 = \\c ->\n");
    let mut sum_exprs = Vec::new();
    for (tz_ty, _) in types {
        sum_exprs.push(format!(
            "((pick_{tz_ty} c (1 as {tz_ty}) (2 as {tz_ty})) as i64)"
        ));
    }
    ir_source.push_str(&format!("    {}\n", sum_exprs.join(" + ")));
    let ir_mod = analyze(&ir_source).unwrap_or_else(|e| panic!("{}: {}", e.code, e.message));
    for wasm in [false, true] {
        let ir = llvm::emit_target(&ir_mod, llvm::Entry::Library, wasm).unwrap();
        assert_eq!(
            ir,
            llvm::emit_target(&ir_mod, llvm::Entry::Library, wasm).unwrap()
        );
        assert!(llvm::duplicate_declarations(&ir).is_empty(), "{ir}");
        assert!(!ir.contains("@tz.builtin.Int.select"), "{ir}");
        for (tz_ty, llvm_ty) in types {
            let needle = format!("@tz.fn.Main.pick_{tz_ty}(");
            let start = ir
                .find(&needle)
                .unwrap_or_else(|| panic!("missing {needle}\n{ir}"));
            let end = start + ir[start..].find("\n}\n").unwrap();
            let body = &ir[start..end];
            assert!(
                body.contains(&format!(
                    "select i1 %arg0, {llvm_ty} %arg1, {llvm_ty} %arg2"
                )),
                "expected single select in {tz_ty}:\n{body}"
            );
            assert!(
                !body.contains("br i1 "),
                "pick_{tz_ty} must have zero conditional branches:\n{body}"
            );
        }
        let wrap_body = ir
            .split("\n}\n")
            .find(|chunk| {
                chunk
                    .lines()
                    .any(|l| l.starts_with("define ") && l.contains("@tz.fn.$builtin.Int.select."))
            })
            .unwrap_or_else(|| panic!("missing wrapper\n{ir}"));
        assert!(wrap_body.contains("select i1 "), "{wrap_body}");
        assert!(!wrap_body.contains("br i1 "), "{wrap_body}");
    }

    // Rejections: non-bool condition, mismatched integer types, floats/strings, wrong arity.
    for (bad, code) in [
        ("Int.select 1 2 3", "E1003"),
        ("Int.select true 1i32 2i64", "E1003"),
        ("Int.select true 1i64 2i64u", "E1003"),
        ("Int.select true 1.0 2.0", "E1005"),
        ("Int.select true \"a\" \"b\"", "E1005"),
        ("Int.select true 1 2 3", "E1003"),
    ] {
        let err = analyze(bad).expect_err(bad);
        assert_eq!(err.code, code, "{bad}\n{}", err.message);
    }

    let run_src = r#"
const C_TRUE: i64 = Int.select true 123456789i64 (-987654321i64)
const C_FALSE: i128u = Int.select false 1i128u 340282366920938463463374607431768211455i128u
const def const_max :: i32 -> i32 -> i32 = \a b -> Int.select (a >= b) a b

@no_alloc @no_copy @no_trap @terminates
pure def poly_abs_max :: SignedInteger<'a> => own 'a -> own 'a -> 'a
fn poly_abs_max a b =
    let aa = Int.select (a < (0 as 'a)) (Int.wrapping_neg a) a
    let bb = Int.select (b < (0 as 'a)) (Int.wrapping_neg b) b
    Int.select (aa >= bb) aa bb

test "Int.select all 10 integer widths, const eval, pipe, and higher-order" =
    let ok_s =
        Int.select true (-128i8) 127i8 == -128i8
        && Int.select false (-128i8) 127i8 == 127i8
        && Int.select true (-32768i16) 32767i16 == -32768i16
        && Int.select false (-32768i16) 32767i16 == 32767i16
        && Int.select true (-2147483648i32) 2147483647i32 == -2147483648i32
        && Int.select false (-2147483648i32) 2147483647i32 == 2147483647i32
        && Int.select true (-9223372036854775808i64) 9223372036854775807i64 == -9223372036854775808i64
        && Int.select false (-9223372036854775808i64) 9223372036854775807i64 == 9223372036854775807i64
        && Int.select true (-170141183460469231731687303715884105728i128) 170141183460469231731687303715884105727i128 == -170141183460469231731687303715884105728i128
        && Int.select false (-170141183460469231731687303715884105728i128) 170141183460469231731687303715884105727i128 == 170141183460469231731687303715884105727i128
    let ok_u =
        Int.select true 255i8u 0i8u == 255i8u
        && Int.select false 255i8u 0i8u == 0i8u
        && Int.select true 65535i16u 1i16u == 65535i16u
        && Int.select false 65535i16u 1i16u == 1i16u
        && Int.select true 4294967295i32u 2i32u == 4294967295i32u
        && Int.select false 4294967295i32u 2i32u == 2i32u
        && Int.select true 18446744073709551615i64u 3i64u == 18446744073709551615i64u
        && Int.select false 18446744073709551615i64u 3i64u == 3i64u
        && Int.select true 340282366920938463463374607431768211455i128u 4i128u == 340282366920938463463374607431768211455i128u
        && Int.select false 340282366920938463463374607431768211455i128u 4i128u == 4i128u
    let piped_t = 99i64 |> Int.select true 77i64
    let piped_f = 99i64 |> Int.select false 77i64
    let fn_val = Int.select
    let part = Int.select false 10i32
    let ok_misc =
        C_TRUE == 123456789i64
        && C_FALSE == 340282366920938463463374607431768211455i128u
        && const_max (-5i32) 12i32 == 12i32
        && poly_abs_max (-50i16) 30i16 == 50i16
        && piped_t == 77i64 && piped_f == 99i64
        && fn_val true 5i64 6i64 == 5i64
        && part 42i32 == 42i32
    Test.is_true (ok_s && ok_u && ok_misc)

test "Int.select evaluates all 3 arguments eagerly left-to-right" =
    let mut trace1 = 0
    let v1 = Int.select ({ trace1 = trace1 * 10 + 1; true }) ({ trace1 = trace1 * 10 + 2; 10 }) ({ trace1 = trace1 * 10 + 3; 20 })
    let mut trace2 = 0
    let v2 = Int.select ({ trace2 = trace2 * 10 + 1; false }) ({ trace2 = trace2 * 10 + 2; 10 }) ({ trace2 = trace2 * 10 + 3; 20 })
    Test.is_true (
        v1 == 10 && trace1 == 123
        && v2 == 20 && trace2 == 123
    )
"#;
    let run_mod = analyze(run_src).unwrap_or_else(|e| panic!("{}: {}", e.code, e.message));
    for target in [Target::Native, Target::Wasm32] {
        for optimization in [0, 3] {
            let report = run_tests(
                &run_mod,
                &TestOptions {
                    target,
                    optimization,
                    ..Default::default()
                },
            )
            .unwrap_or_else(|e| panic!("{}: {}", e.code, e.message));
            assert_eq!(report.results.len(), 2);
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
    #[cfg(all(feature = "fast-backend", unix))]
    {
        let report = run_tests(
            &run_mod,
            &TestOptions {
                target: Target::Native,
                optimization: 0,
                backend: tsuzuri::driver::Backend::Fast,
                ..Default::default()
            },
        )
        .unwrap_or_else(|e| panic!("fast-backend Native: {}: {}", e.code, e.message));
        assert_eq!(report.results.len(), 2);
        for result in &report.results {
            assert!(
                result.failure.is_none(),
                "fast-backend Native {}: {:?}\n{}",
                result.case.name,
                result.failure,
                result.output
            );
        }
    }

    // Eager evaluation also triggers traps in the unselected arm, and in strict left-to-right order.
    let trap_src = r#"
test "unselected when_false still traps when cond is true" =
    let zero = 0
    ignore (Int.select true 10 (1 / zero))

test "unselected when_true still traps when cond is false" =
    let zero = 0
    ignore (Int.select false (1 / zero) 20)

test "when_true traps before when_false even when cond is false" =
    let zero = 0
    ignore (Int.select false ({ assert false; 1 }) (1 / zero))
"#;
    let trap_mod = analyze(trap_src).unwrap_or_else(|e| panic!("{}: {}", e.code, e.message));
    let native_traps = run_tests(
        &trap_mod,
        &TestOptions {
            target: Target::Native,
            optimization: 3,
            trap_sources: vec![("Main".into(), trap_src.into())],
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(native_traps.results.len(), 3);
    for (idx, expected) in [
        (0, "integer division by zero"),
        (1, "integer division by zero"),
        (2, "assertion failed"),
    ] {
        let res = &native_traps.results[idx];
        assert!(res.failure.is_some(), "{} did not trap", res.case.name);
        let combined = format!(
            "{} {}",
            res.failure.as_deref().unwrap_or_default(),
            res.output
        );
        assert!(
            combined.contains(expected),
            "{}: expected {expected:?} in {combined:?}",
            res.case.name
        );
    }
    let wasm_traps = run_tests(
        &trap_mod,
        &TestOptions {
            target: Target::Wasm32,
            optimization: 3,
            ..Default::default()
        },
    )
    .unwrap();
    for result in &wasm_traps.results {
        assert!(
            result.failure.is_some(),
            "{} did not trap",
            result.case.name
        );
    }
}

#[test]
fn pr98_specialized_u64_i64_decimal_latin1_parser_boundaries_and_ir() {
    use tsuzuri::driver::{Target, TestOptions, run_tests};

    let source = r#"
def parse_u64 :: ref string -> Maybe<i64u> = \s -> Parse.parse s
def parse_i64 :: ref string -> Maybe<i64> = \s -> Parse.parse s

test "PR98 Phase 3 u64/i64 decimal fast parser covers 1..=20 digits, overflows, signs, prefixes, and underscores" =
    // 1..=3 digits
    Test.equal (ref (Maybe.Some 0i64u)) (ref (parse_u64 (ref "0")))
    Test.equal (ref (Maybe.Some 9i64u)) (ref (parse_u64 (ref "9")))
    Test.equal (ref (Maybe.Some 42i64u)) (ref (parse_u64 (ref "42")))
    Test.equal (ref (Maybe.Some 999i64u)) (ref (parse_u64 (ref "999")))
    Test.equal (ref (Maybe.Some 0i64)) (ref (parse_i64 (ref "0")))
    Test.equal (ref (Maybe.Some 9i64)) (ref (parse_i64 (ref "9")))
    Test.equal (ref (Maybe.Some 42i64)) (ref (parse_i64 (ref "42")))
    Test.equal (ref (Maybe.Some 999i64)) (ref (parse_i64 (ref "999")))

    // 4..=7 digits (i32 SWAR + 0..=3 tail)
    Test.equal (ref (Maybe.Some 1000i64u)) (ref (parse_u64 (ref "1000")))
    Test.equal (ref (Maybe.Some 12345i64u)) (ref (parse_u64 (ref "12345")))
    Test.equal (ref (Maybe.Some 654321i64u)) (ref (parse_u64 (ref "654321")))
    Test.equal (ref (Maybe.Some 9999999i64u)) (ref (parse_u64 (ref "9999999")))
    Test.equal (ref (Maybe.Some 1234i64)) (ref (parse_i64 (ref "1234")))
    Test.equal (ref (Maybe.Some 7654321i64)) (ref (parse_i64 (ref "7654321")))

    // 8..=19 digits (i64 SWAR 1x/2x + tail)
    Test.equal (ref (Maybe.Some 10000000i64u)) (ref (parse_u64 (ref "10000000")))
    Test.equal (ref (Maybe.Some 123456789i64u)) (ref (parse_u64 (ref "123456789")))
    Test.equal (ref (Maybe.Some 123456789012i64u)) (ref (parse_u64 (ref "123456789012")))
    Test.equal (ref (Maybe.Some 123456789012345i64u)) (ref (parse_u64 (ref "123456789012345")))
    Test.equal (ref (Maybe.Some 1234567890123456i64u)) (ref (parse_u64 (ref "1234567890123456")))
    Test.equal (ref (Maybe.Some 9999999999999999999i64u)) (ref (parse_u64 (ref "9999999999999999999")))
    Test.equal (ref (Maybe.Some 9223372036854775807i64)) (ref (parse_i64 (ref "9223372036854775807")))
    Test.equal (ref Maybe.None) (ref (parse_i64 (ref "9223372036854775808")))
    Test.equal (ref Maybe.None) (ref (parse_i64 (ref "9999999999999999999")))
    Test.equal (ref (Maybe.Some (-9223372036854775807i64 - 1i64))) (ref (parse_i64 (ref "-9223372036854775808")))
    Test.equal (ref Maybe.None) (ref (parse_i64 (ref "-9223372036854775809")))

    // 20-digit u64 boundaries (u64::MAX, u64::MAX + 1, overflow)
    Test.equal (ref (Maybe.Some 10000000000000000000i64u)) (ref (parse_u64 (ref "10000000000000000000")))
    Test.equal (ref (Maybe.Some 18446744073709551615i64u)) (ref (parse_u64 (ref "18446744073709551615")))
    Test.equal (ref Maybe.None) (ref (parse_u64 (ref "18446744073709551616")))
    Test.equal (ref Maybe.None) (ref (parse_u64 (ref "18446744073709551620")))
    Test.equal (ref Maybe.None) (ref (parse_u64 (ref "99999999999999999999")))

    // Fallback paths: signs, prefixes, leading zeros, underscores, invalid inputs, UTF-16
    Test.equal (ref (Maybe.Some 31i64u)) (ref (parse_u64 (ref "0x1f")))
    Test.equal (ref (Maybe.Some 11i64u)) (ref (parse_u64 (ref "0b1011")))
    Test.equal (ref (Maybe.Some 7i64u)) (ref (parse_u64 (ref "007")))
    Test.equal (ref (Maybe.Some 42i64u)) (ref (parse_u64 (ref "+42")))
    Test.equal (ref Maybe.None) (ref (parse_u64 (ref "-1")))
    Test.equal (ref (Maybe.Some 1000i64u)) (ref (parse_u64 (ref "1_000")))
    Test.equal (ref (Maybe.Some 1000000000000000000i64u)) (ref (parse_u64 (ref "1_000_000_000_000_000_000")))
    Test.equal (ref (Maybe.Some 1844674407370955165i64u)) (ref (parse_u64 (ref "184467440737095516_5")))
    Test.equal (ref (Maybe.Some (-42i64))) (ref (parse_i64 (ref "-42")))
    Test.equal (ref (Maybe.Some 1000i64)) (ref (parse_i64 (ref "1_000")))
    Test.equal (ref (Maybe.Some 31i64)) (ref (parse_i64 (ref "0x1f")))
    Test.equal (ref Maybe.None) (ref (parse_u64 (ref "")))
    Test.equal (ref Maybe.None) (ref (parse_i64 (ref "")))
    Test.equal (ref Maybe.None) (ref (parse_i64 (ref "-")))
    Test.equal (ref Maybe.None) (ref (parse_u64 (ref "123a")))
    Test.equal (ref Maybe.None) (ref (parse_u64 (ref "_1")))
    Test.equal (ref Maybe.None) (ref (parse_u64 (ref "1_")))
    Test.equal (ref Maybe.None) (ref (parse_u64 (ref "123😀")))
"#;

    let module = analyze(source).unwrap_or_else(|e| panic!("{}: {}", e.code, e.message));
    for wasm in [false, true] {
        let ir = llvm::emit_target(&module, llvm::Entry::Library, wasm).unwrap();
        assert_eq!(
            ir,
            llvm::emit_target(&module, llvm::Entry::Library, wasm).unwrap()
        );
        assert!(
            ir.contains("call { i64, i1 } @tz.integer.parse_u64.latin1("),
            "wasm={wasm}"
        );
        assert!(
            ir.contains("call { i64, i1 } @tz.integer.parse_i64.latin1("),
            "wasm={wasm}"
        );
        let u64_start = ir
            .find("define internal { i64, i1 } @tz.integer.parse_u64.latin1(")
            .unwrap();
        let u64_body = &ir[u64_start..u64_start + ir[u64_start..].find("\n}\n").unwrap() + 3];
        assert!(
            !u64_body.contains("udiv ") && !u64_body.contains("alloca "),
            "parse_u64.latin1 must have zero udiv and zero alloca:\n{u64_body}"
        );
        let i64_start = ir
            .find("define internal { i64, i1 } @tz.integer.parse_i64.latin1(")
            .unwrap();
        let i64_body = &ir[i64_start..i64_start + ir[i64_start..].find("\n}\n").unwrap() + 3];
        assert!(
            !i64_body.contains("udiv ") && !i64_body.contains("alloca "),
            "parse_i64.latin1 must have zero udiv and zero alloca:\n{i64_body}"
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

#[test]
fn d33_carrying_add_borrowing_sub_and_mul_wide() {
    use tsuzuri::driver::{Target, TestOptions, run_tests};

    // 1. Type signatures and UnsignedInteger constraint checks (all 5 unsigned widths).
    for (suffix, bits) in [
        ("i8u", 8u16),
        ("i16u", 16),
        ("i32u", 32),
        ("i64u", 64),
        ("i128u", 128),
    ] {
        let u = Type::Integer(bits, false);
        for (source, expected) in [
            (
                format!(
                    "def check :: unit -> (i{bits}u * bool) = \\_ -> Int.carrying_add 1{suffix} 2{suffix} false"
                ),
                Type::Tuple(vec![u.clone(), Type::Bool]),
            ),
            (
                format!(
                    "def check :: unit -> (i{bits}u * bool) = \\_ -> Int.borrowing_sub 2{suffix} 1{suffix} true"
                ),
                Type::Tuple(vec![u.clone(), Type::Bool]),
            ),
            (
                format!(
                    "def check :: unit -> (i{bits}u * i{bits}u) = \\_ -> Int.mul_wide 3{suffix} 4{suffix}"
                ),
                Type::Tuple(vec![u.clone(), u.clone()]),
            ),
        ] {
            let module = analyze(&source).unwrap_or_else(|e| panic!("{source}: {}", e.message));
            let func = module
                .functions
                .iter()
                .find(|f| f.name == "check")
                .expect("check function");
            assert_eq!(func.signature.result, expected, "{source}");
        }
    }

    // Signed integers, floats, and strings are rejected with E1005; mismatched arg types with E1003.
    for (source, code) in [
        ("Int.carrying_add 1i8 2i8 false", "E1005"),
        ("Int.carrying_add 1i16 2i16 false", "E1005"),
        ("Int.carrying_add 1i32 2i32 false", "E1005"),
        ("Int.carrying_add 1i64 2i64 false", "E1005"),
        ("Int.carrying_add 1i128 2i128 false", "E1005"),
        ("Int.borrowing_sub 1i64 2i64 false", "E1005"),
        ("Int.mul_wide 1i64 2i64", "E1005"),
        ("Int.mul_wide 1i128 2i128", "E1005"),
        ("Int.carrying_add 1.0 2.0 false", "E1005"),
        ("Int.mul_wide \"a\" \"b\"", "E1005"),
        ("Int.carrying_add 1i64u 2i64u 0i64u", "E1003"),
        ("Int.borrowing_sub 1i64u 2i32u false", "E1003"),
        ("Int.mul_wide 1i64u 2i32u", "E1003"),
    ] {
        let error = analyze(source).expect_err(source);
        assert_eq!(error.code, code, "{source}\n{}", error.message);
    }

    // 2. Effect annotations, polymorphic wrappers, IR determinism, intrinsic deduplication, and no i256.
    let ir_src = r#"
@no_alloc
@no_copy
@no_trap
@terminates
pure def step_mix :: i64u -> i64u -> i64u -> (i64u * i64u) = \lo hi x ->
    let (p_lo, p_hi) = Int.mul_wide (lo ^ x) 0x9e3779b97f4a7c15i64u
    let (next_lo, c1) = Int.carrying_add p_lo hi false
    let (next_hi, _) = Int.carrying_add p_hi x c1
    (next_lo, next_hi)

@no_alloc
@no_copy
@no_trap
@terminates
pure def sub128 :: i64u -> i64u -> i64u -> i64u -> (i64u * i64u * bool) = \a_lo a_hi b_lo b_hi ->
    let (d_lo, b1) = Int.borrowing_sub a_lo b_lo false
    let (d_hi, b2) = Int.borrowing_sub a_hi b_hi b1
    (d_lo, d_hi, b2)

@no_alloc
@no_copy
@no_trap
@terminates
pure def mul128_wide :: i128u -> i128u -> (i128u * i128u) = \a b -> Int.mul_wide a b

@no_alloc
@no_copy
@no_trap
@terminates
pure def add128_carry :: i128u -> i128u -> bool -> (i128u * bool) = \a b c ->
    Int.carrying_add a b c

@no_alloc
@no_copy
@no_trap
@terminates
pure def sub128_borrow :: i128u -> i128u -> bool -> (i128u * bool) = \a b c ->
    Int.borrowing_sub a b c
"#;
    let ir_mod = analyze(ir_src).unwrap_or_else(|e| panic!("{}: {}", e.code, e.message));
    for wasm in [false, true] {
        let ir = llvm::emit_target(&ir_mod, llvm::Entry::Library, wasm).unwrap();
        assert_eq!(
            ir,
            llvm::emit_target(&ir_mod, llvm::Entry::Library, wasm).unwrap(),
            "IR must be deterministic (wasm={wasm})"
        );
        assert_eq!(
            ir.matches("declare { i64, i1 } @llvm.uadd.with.overflow.i64(i64, i64)")
                .count(),
            1,
            "deduplicated uadd.with.overflow.i64 (wasm={wasm})"
        );
        assert_eq!(
            ir.matches("declare { i64, i1 } @llvm.usub.with.overflow.i64(i64, i64)")
                .count(),
            1,
            "deduplicated usub.with.overflow.i64 (wasm={wasm})"
        );
        assert_eq!(
            ir.matches("declare { i128, i1 } @llvm.uadd.with.overflow.i128(i128, i128)")
                .count(),
            1,
            "deduplicated uadd.with.overflow.i128 (wasm={wasm})"
        );
        assert_eq!(
            ir.matches("declare { i128, i1 } @llvm.usub.with.overflow.i128(i128, i128)")
                .count(),
            1,
            "deduplicated usub.with.overflow.i128 (wasm={wasm})"
        );
        assert!(
            llvm::duplicate_declarations(&ir).is_empty(),
            "duplicate declarations (wasm={wasm})"
        );
        assert!(
            !ir.contains("i256"),
            "i128u mul_wide must not emit i256 IR (wasm={wasm})"
        );
        assert!(
            !ir.contains("@tz.builtin.Int.carrying_add")
                && !ir.contains("@tz.builtin.Int.borrowing_sub")
                && !ir.contains("@tz.builtin.Int.mul_wide"),
            "full applications should be lowered inline (wasm={wasm})"
        );
        for fn_name in [
            "@tz.fn.Main.step_mix(",
            "@tz.fn.Main.sub128(",
            "@tz.fn.Main.mul128_wide(",
            "@tz.fn.Main.add128_carry(",
            "@tz.fn.Main.sub128_borrow(",
        ] {
            let start = ir
                .find(fn_name)
                .unwrap_or_else(|| panic!("missing {fn_name} (wasm={wasm})"));
            let end = start + ir[start..].find("\n}\n").unwrap();
            let body = &ir[start..end];
            assert!(
                !body.contains("Int.carrying_add")
                    && !body.contains("Int.borrowing_sub")
                    && !body.contains("Int.mul_wide"),
                "{fn_name} must lower calls inline without helper calls (wasm={wasm}):\n{body}"
            );
        }
    }

    // 3. Full runtime + const eval + higher-order / partial / pipe + evaluation-order tests.
    let run_src = r#"
const U8_MAX: ubyte = 255i8u
const U16_MAX: i16u = 65535i16u
const U32_MAX: i32u = 4294967295i32u
const U64_MAX: i64u = 18446744073709551615i64u
const U128_MAX: i128u = 340282366920938463463374607431768211455i128u

const def c_add_u64 :: i64u -> i64u -> bool -> (i64u * bool) = \a b c ->
    Int.carrying_add a b c

const def c_sub_u64 :: i64u -> i64u -> bool -> (i64u * bool) = \a b c ->
    Int.borrowing_sub a b c

const def c_mul_u128 :: i128u -> i128u -> (i128u * i128u) = \a b ->
    Int.mul_wide a b

const C_U8_ADD: (ubyte * bool) = Int.carrying_add U8_MAX U8_MAX true
const C_U8_SUB: (ubyte * bool) = Int.borrowing_sub 0i8u 0i8u true
const C_U8_MUL: (ubyte * ubyte) = Int.mul_wide U8_MAX U8_MAX

const C_U16_ADD: (i16u * bool) = Int.carrying_add U16_MAX 0i16u true
const C_U16_SUB: (i16u * bool) = Int.borrowing_sub 0i16u U16_MAX true
const C_U16_MUL: (i16u * i16u) = Int.mul_wide U16_MAX U16_MAX

const C_U32_ADD: (i32u * bool) = Int.carrying_add U32_MAX 1i32u false
const C_U32_SUB: (i32u * bool) = Int.borrowing_sub 10i32u 10i32u true
const C_U32_MUL: (i32u * i32u) = Int.mul_wide U32_MAX U32_MAX

const C_U64_ADD: (i64u * bool) = c_add_u64 U64_MAX U64_MAX true
const C_U64_SUB: (i64u * bool) = c_sub_u64 0i64u 1i64u false
const C_U64_MUL: (i64u * i64u) = Int.mul_wide U64_MAX U64_MAX

const C_U128_ADD: (i128u * bool) = Int.carrying_add U128_MAX U128_MAX true
const C_U128_SUB: (i128u * bool) = Int.borrowing_sub 0i128u 0i128u true
const C_U128_MUL: (i128u * i128u) = c_mul_u128 U128_MAX U128_MAX
const C_U128_MUL_POW2: (i128u * i128u) = c_mul_u128 (1i128u <<< 64) (1i128u <<< 64)

def id_u8 :: ubyte -> ubyte = \x -> x
def id_u16 :: i16u -> i16u = \x -> x
def id_u32 :: i32u -> i32u = \x -> x
def id_u64 :: i64u -> i64u = \x -> x
def id_u128 :: i128u -> i128u = \x -> x

test "D33 const evaluation matches mathematical values across all 5 widths" =
    Test.equal (ref (255i8u, true)) (ref C_U8_ADD)
    Test.equal (ref (255i8u, true)) (ref C_U8_SUB)
    Test.equal (ref (1i8u, 254i8u)) (ref C_U8_MUL)

    Test.equal (ref (0i16u, true)) (ref C_U16_ADD)
    Test.equal (ref (0i16u, true)) (ref C_U16_SUB)
    Test.equal (ref (1i16u, 65534i16u)) (ref C_U16_MUL)

    Test.equal (ref (0i32u, true)) (ref C_U32_ADD)
    Test.equal (ref (U32_MAX, true)) (ref C_U32_SUB)
    Test.equal (ref (1i32u, 4294967294i32u)) (ref C_U32_MUL)

    Test.equal (ref (U64_MAX, true)) (ref C_U64_ADD)
    Test.equal (ref (U64_MAX, true)) (ref C_U64_SUB)
    Test.equal (ref (1i64u, 18446744073709551614i64u)) (ref C_U64_MUL)

    Test.equal (ref (U128_MAX, true)) (ref C_U128_ADD)
    Test.equal (ref (U128_MAX, true)) (ref C_U128_SUB)
    Test.equal (ref (1i128u, U128_MAX - 1i128u)) (ref C_U128_MUL)
    Test.equal (ref (0i128u, 1i128u)) (ref C_U128_MUL_POW2)

test "D33 runtime boundary values across ubyte, i16u, i32u, i64u, i128u" =
    // ubyte
    let u8_0 = id_u8 0i8u
    let u8_1 = id_u8 1i8u
    let u8_max = id_u8 U8_MAX
    Test.equal (ref (0i8u, false)) (ref (Int.carrying_add u8_0 u8_0 false))
    Test.equal (ref (1i8u, false)) (ref (Int.carrying_add u8_0 u8_0 true))
    Test.equal (ref (0i8u, true)) (ref (Int.carrying_add u8_max u8_0 true))
    Test.equal (ref (0i8u, true)) (ref (Int.carrying_add u8_max u8_1 false))
    Test.equal (ref (255i8u, true)) (ref (Int.carrying_add u8_max u8_max true))
    Test.equal (ref (254i8u, true)) (ref (Int.carrying_add u8_max u8_max false))
    Test.equal (ref (0i8u, false)) (ref (Int.borrowing_sub u8_0 u8_0 false))
    Test.equal (ref (255i8u, true)) (ref (Int.borrowing_sub u8_0 u8_0 true))
    Test.equal (ref (255i8u, true)) (ref (Int.borrowing_sub u8_0 u8_1 false))
    Test.equal (ref (254i8u, true)) (ref (Int.borrowing_sub u8_0 u8_1 true))
    Test.equal (ref (0i8u, true)) (ref (Int.borrowing_sub u8_0 u8_max true))
    Test.equal (ref (255i8u, true)) (ref (Int.borrowing_sub u8_max u8_max true))
    Test.equal (ref (0i8u, 0i8u)) (ref (Int.mul_wide u8_max u8_0))
    Test.equal (ref (255i8u, 0i8u)) (ref (Int.mul_wide u8_max u8_1))
    Test.equal (ref (1i8u, 254i8u)) (ref (Int.mul_wide u8_max u8_max))
    Test.equal (ref (0i8u, 64i8u)) (ref (Int.mul_wide (id_u8 128i8u) (id_u8 128i8u)))

    // i16u
    let u16_0 = id_u16 0i16u
    let u16_max = id_u16 U16_MAX
    Test.equal (ref (0i16u, true)) (ref (Int.carrying_add u16_max u16_0 true))
    Test.equal (ref (U16_MAX, true)) (ref (Int.carrying_add u16_max u16_max true))
    Test.equal (ref (0i16u, true)) (ref (Int.borrowing_sub u16_0 u16_max true))
    Test.equal (ref (U16_MAX, true)) (ref (Int.borrowing_sub u16_max u16_max true))
    Test.equal (ref (1i16u, 65534i16u)) (ref (Int.mul_wide u16_max u16_max))

    // i32u
    let u32_0 = id_u32 0i32u
    let u32_max = id_u32 U32_MAX
    Test.equal (ref (0i32u, true)) (ref (Int.carrying_add u32_max u32_0 true))
    Test.equal (ref (U32_MAX, true)) (ref (Int.carrying_add u32_max u32_max true))
    Test.equal (ref (0i32u, true)) (ref (Int.borrowing_sub u32_0 u32_max true))
    Test.equal (ref (U32_MAX, true)) (ref (Int.borrowing_sub u32_max u32_max true))
    Test.equal (ref (1i32u, 4294967294i32u)) (ref (Int.mul_wide u32_max u32_max))

    // i64u
    let u64_0 = id_u64 0i64u
    let u64_1 = id_u64 1i64u
    let u64_max = id_u64 U64_MAX
    Test.equal (ref (0i64u, true)) (ref (Int.carrying_add u64_max u64_0 true))
    Test.equal (ref (U64_MAX, true)) (ref (Int.carrying_add u64_max u64_max true))
    Test.equal (ref (0i64u, true)) (ref (Int.borrowing_sub u64_0 u64_max true))
    Test.equal (ref (U64_MAX, true)) (ref (Int.borrowing_sub u64_0 u64_0 true))
    Test.equal (ref (0i64u, false)) (ref (Int.borrowing_sub u64_max u64_max false))
    Test.equal (ref (U64_MAX, true)) (ref (Int.borrowing_sub u64_max u64_max true))
    Test.equal (ref (1i64u, U64_MAX - 1i64u)) (ref (Int.mul_wide u64_max u64_max))
    Test.equal (ref (0i64u, 0i64u)) (ref (Int.mul_wide u64_max u64_0))
    Test.equal (ref (U64_MAX, 0i64u)) (ref (Int.mul_wide u64_max u64_1))
    Test.equal (ref (0i64u, 1i64u)) (ref (Int.mul_wide (id_u64 0x100000000i64u) (id_u64 0x100000000i64u)))

    // i128u (including cross-64-bit limb carries and full 256-bit product)
    let u128_0 = id_u128 0i128u
    let u128_1 = id_u128 1i128u
    let u128_max = id_u128 U128_MAX
    let pow64 = id_u128 (1i128u <<< 64)
    let low64_max = id_u128 18446744073709551615i128u
    Test.equal (ref (0i128u, false)) (ref (Int.carrying_add u128_0 u128_0 false))
    Test.equal (ref (0i128u, true)) (ref (Int.carrying_add u128_max u128_0 true))
    Test.equal (ref (U128_MAX, true)) (ref (Int.carrying_add u128_max u128_max true))
    Test.equal (ref (U128_MAX, true)) (ref (Int.borrowing_sub u128_0 u128_0 true))
    Test.equal (ref (0i128u, true)) (ref (Int.borrowing_sub u128_0 u128_max true))
    Test.equal (ref (U128_MAX, true)) (ref (Int.borrowing_sub u128_max u128_max true))
    Test.equal (ref (0i128u, 0i128u)) (ref (Int.mul_wide u128_max u128_0))
    Test.equal (ref (U128_MAX, 0i128u)) (ref (Int.mul_wide u128_max u128_1))
    Test.equal (ref (1i128u, U128_MAX - 1i128u)) (ref (Int.mul_wide u128_max u128_max))
    Test.equal (ref (0i128u, 1i128u)) (ref (Int.mul_wide pow64 pow64))
    Test.equal (ref (1i128u + (18446744073709551614i128u <<< 64), 0i128u)) (ref (Int.mul_wide low64_max low64_max))
    // Asymmetric limb test: (2^64 + 3) * (2^64 + 5) = 2^128 + 8*2^64 + 15
    Test.equal (ref ((8i128u <<< 64) + 15i128u, 1i128u)) (ref (Int.mul_wide (pow64 + 3i128u) (pow64 + 5i128u)))
    // High-bit limb carry into hi: (2^127) * (2^127) = 2^254 = (0, 2^126)
    let pow127 = id_u128 (1i128u <<< 127)
    Test.equal (ref (0i128u, 1i128u <<< 126)) (ref (Int.mul_wide pow127 pow127))

test "D33 higher-order, partial application, pipe, and left-to-right evaluation order" =
    let f_add = Int.carrying_add
    let f_sub = Int.borrowing_sub
    let f_mul = Int.mul_wide
    let add_max = Int.carrying_add (id_u64 U64_MAX)
    let sub_zero = Int.borrowing_sub (id_u64 0i64u)
    let mul_max = Int.mul_wide (id_u64 U64_MAX)

    Test.equal (ref (U64_MAX, true)) (ref (f_add U64_MAX U64_MAX true))
    Test.equal (ref (0i64u, true)) (ref (add_max 0i64u true))
    Test.equal (ref (0i64u, true)) (ref (true |> Int.carrying_add U64_MAX 0i64u))
    Test.equal (ref (U64_MAX, true)) (ref (f_sub 0i64u 0i64u true))
    Test.equal (ref (0i64u, true)) (ref (sub_zero U64_MAX true))
    Test.equal (ref (1i64u, U64_MAX - 1i64u)) (ref (f_mul U64_MAX U64_MAX))
    Test.equal (ref (1i64u, U64_MAX - 1i64u)) (ref (mul_max U64_MAX))

    let mut trace = 0
    let r1 = Int.carrying_add ({ trace = trace * 10 + 1; U64_MAX }) ({ trace = trace * 10 + 2; 0i64u }) ({ trace = trace * 10 + 3; true })
    let mut trace2 = 0
    let r2 = Int.borrowing_sub ({ trace2 = trace2 * 10 + 1; 0i64u }) ({ trace2 = trace2 * 10 + 2; 0i64u }) ({ trace2 = trace2 * 10 + 3; true })
    let mut trace3 = 0
    let r3 = Int.mul_wide ({ trace3 = trace3 * 10 + 1; U64_MAX }) ({ trace3 = trace3 * 10 + 2; U64_MAX })
    Test.equal (ref (0i64u, true)) (ref r1)
    Test.equal (ref 123) (ref trace)
    Test.equal (ref (U64_MAX, true)) (ref r2)
    Test.equal (ref 123) (ref trace2)
    Test.equal (ref (1i64u, U64_MAX - 1i64u)) (ref r3)
    Test.equal (ref 12) (ref trace3)
"#;

    let run_mod = analyze(run_src).unwrap_or_else(|e| panic!("{}: {}", e.code, e.message));
    for target in [Target::Native, Target::Wasm32] {
        for optimization in [0, 3] {
            let report = run_tests(
                &run_mod,
                &TestOptions {
                    target,
                    optimization,
                    ..Default::default()
                },
            )
            .unwrap_or_else(|e| panic!("{target:?} -O{optimization}: {}", e.message));
            assert_eq!(report.results.len(), 3);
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

    #[cfg(all(feature = "fast-backend", unix))]
    {
        let report = run_tests(
            &run_mod,
            &TestOptions {
                target: Target::Native,
                optimization: 0,
                backend: tsuzuri::driver::Backend::Fast,
                ..Default::default()
            },
        )
        .unwrap_or_else(|e| panic!("fast-backend Native: {}: {}", e.code, e.message));
        assert_eq!(report.results.len(), 3);
        for result in &report.results {
            assert!(
                result.failure.is_none(),
                "fast-backend Native {}: {:?}\n{}",
                result.case.name,
                result.failure,
                result.output
            );
        }
    }

    // Also verify Wasm32 fast-backend lowering for u8..u128 carrying_add, borrowing_sub, mul_wide.
    #[cfg(all(
        feature = "fast-backend",
        not(all(target_os = "windows", target_arch = "aarch64"))
    ))]
    {
        use tsuzuri::driver::{Backend, BuildOptions, Emit, OptLevel};
        let scratch =
            std::env::temp_dir().join(format!("tsuzuri-d33-wasm-fast-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&scratch);
        std::fs::create_dir_all(&scratch).unwrap();
        let wasm_src = r#"
export def d33_check :: own i64 -> i64
fn d33_check x =
    let u64_max = 18446744073709551615i64u
    let u128_max = 340282366920938463463374607431768211455i128u
    let (a_sum, a_c) = Int.carrying_add u64_max (x as i64u) true
    let (s_diff, s_b) = Int.borrowing_sub 0i64u (x as i64u) true
    let (m_lo, m_hi) = Int.mul_wide u64_max u64_max
    let (w_lo, w_hi) = Int.mul_wide u128_max u128_max
    let (c128_v, c128_c) = Int.carrying_add u128_max u128_max true
    let (b128_v, b128_b) = Int.borrowing_sub 0i128u 0i128u true
    if a_sum == (x as i64u) && a_c
        && s_diff == (u64_max - (x as i64u)) && s_b
        && m_lo == 1i64u && m_hi == u64_max - 1i64u
        && w_lo == 1i128u && w_hi == u128_max - 1i128u
        && c128_v == u128_max && c128_c
        && b128_v == u128_max && b128_b
    then 1i64
    else 0i64
"#;
        std::fs::write(scratch.join("Main.tz"), wasm_src).unwrap();
        let project = tsuzuri::driver::Project::load(&scratch).unwrap();
        let built_mod = project.analyze().unwrap();
        let wasm_path = scratch.join("d33.wasm");
        tsuzuri::driver::build(
            &built_mod,
            &project,
            &wasm_path,
            BuildOptions {
                emit: Emit::Wasm,
                target: Target::Wasm32,
                optimization: OptLevel::O0,
                backend: Backend::Fast,
                cache: false,
                ..BuildOptions::default()
            },
        )
        .unwrap_or_else(|e| panic!("Fast Wasm32 -O0: {}", e.message));
        let js = "\
const fs = require('node:fs');
const assert = require('node:assert/strict');
const bytes = fs.readFileSync(process.argv[1]);
const inst = new WebAssembly.Instance(new WebAssembly.Module(bytes));
assert.equal(inst.exports.tz_d33_check(42n), 1n);
";
        let out = std::process::Command::new("node")
            .arg("-e")
            .arg(js)
            .arg(&wasm_path)
            .output()
            .expect("node executes fast-backend wasm");
        let _ = std::fs::remove_dir_all(&scratch);
        assert!(
            out.status.success(),
            "Fast Wasm32 -O0 failed:\nstdout: {}\nstderr: {}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
    }
}
