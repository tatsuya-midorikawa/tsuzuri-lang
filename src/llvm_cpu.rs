//! Function multiversioning for `@cpu` (F08 Phase 3). A native build compiles a marked
//! function once more for each CPU level it names, with that level's LLVM target features, and
//! replaces it with a stub that runs the version `tsuzuri_cpu_pick` (`src/runtime/cpu.c`) picks.

use std::cell::Cell;

use super::*;
use crate::syntax::CPU_TARGETS;

/// The define-line attribute of a `@cpu` function: `"tz-cpu"="<levels>:<function id>"`.
pub(super) const MARK: &str = "\"tz-cpu\"=";

/// The LLVM target features of a level of `CPU_TARGETS`.
/// Every feature listed here is strictly gated by `tz_cpu_decode` in `src/runtime/cpu.c`
/// (F08, NC13 Phase 1, F21 x86-64-v3/v4 alignment).
fn features(level: u8) -> &'static str {
    match level {
        1 => "+sse4.2,+popcnt",
        2 => "+sse4.2,+popcnt,+avx,+avx2,+fma,+bmi,+bmi2,+lzcnt",
        3 => {
            "+sse4.2,+popcnt,+avx,+avx2,+fma,+bmi,+bmi2,+lzcnt,+avx512f,+avx512bw,+avx512cd,+avx512dq,+avx512vl"
        }
        4 => "+sve",
        _ => "+sve2",
    }
}

const SOFT_FMA_F32: &str = "@tz.builtin.Math.fma.f32";
const SOFT_FMA_F64: &str = "@tz.builtin.Math.fma.f64";
const PORTABLE_SWIZZLE_16: &str = "@tz.builtin.Simd.swizzle";
const PORTABLE_SWIZZLE_32: &str = "@tz.builtin.Simd.swizzle_lanes16";
/// Bitmask of x86-64 `@cpu` levels that guarantee SSSE3 `pshufb` (`sse4.2` = 1, `avx2` = 2, `avx512` = 3).
const X86_SSSE3_LEVELS: u8 = (1 << 1) | (1 << 2) | (1 << 3);
/// Bitmask of x86-64 `@cpu` levels that guarantee hardware FMA3 (`avx2` = 2, `avx512` = 3).
const X86_FMA_LEVELS: u8 = (1 << 2) | (1 << 3);

/// The features that `half` operations need in a version for `level`, after a comma. A
/// `target-features` attribute replaces the features the build was given, so a version would lose
/// the instructions that its `half` operations lower to, and LLVM would call `__extendhfsf2` and
/// `__truncsfhf2` instead (D10). The AArch64 levels (4 and 5) add none: `half` lowers to base
/// instructions there. A version without `half` keeps the level's features alone ([`uses_half`]).
fn f16_features(level: u8, f16: F16Path) -> &'static str {
    if level > 3 {
        return "";
    }
    match f16 {
        F16Path::Soft => "",
        F16Path::Conversions => ",+f16c",
        F16Path::Hardware => ",+avx512fp16,+f16c",
    }
}

/// Whether the function `text` has an instruction on `half`: the type is a word of its own there,
/// unlike in the symbol of a function that the program calls `half_add`.
fn uses_half(text: &str) -> bool {
    text.lines().any(|line| {
        line.split(|c: char| !(c.is_alphanumeric() || matches!(c, '_' | '.' | '@' | '%')))
            .any(|word| word == "half")
    })
}

fn level_name(level: u8) -> &'static str {
    CPU_TARGETS
        .iter()
        .find(|(_, target)| *target == level)
        .map_or("baseline", |(name, _)| name)
}

/// The levels `src/runtime/cpu.c` detects on the target of the IR being emitted: x86-64
/// (Linux and Windows), and AArch64 on a Linux kernel. Elsewhere a `@cpu` function keeps only
/// its portable version.
pub(super) fn host_levels() -> u8 {
    crate::target::current_platform().cpu_levels()
}

/// `@name` or `@"name"` as the quoted name of its version `suffix`.
fn versioned(name: &str, suffix: &str) -> String {
    let inner = &name[1..];
    let inner = inner
        .strip_prefix('"')
        .and_then(|inner| inner.strip_suffix('"'))
        .unwrap_or(inner);
    format!("@\"{inner}.cpu{suffix}\"")
}

/// The call on an instruction line, if any.
fn call_of(line: &str) -> Option<traps::Callable<'_>> {
    line.contains("call ")
        .then(|| traps::callable(line, false))
        .flatten()
}

/// Replaces the functions marked by `FunctionEmitter::emit` with their versions for the
/// `levels` (bit `L` for level `L`) they name. The versions that run with other instruction
/// sets pass vectors wider than 128 bits (and `<32 x i1>` under AVX2/AVX-512 on x86-64, GB39)
/// in other registers, so every function that such a version calls with one gets a version of
/// the same level too.
pub(super) fn multiversion(
    ir: String,
    module: &CheckedModule,
    levels: u8,
    f16: F16Path,
) -> Result<String, Diagnostic> {
    if !ir.contains(MARK) {
        return Ok(ir);
    }
    let mut bodies = BTreeMap::new();
    let mut start = None;
    let mut offset = 0;
    for line in ir.split_inclusive('\n') {
        if line.starts_with("define ") {
            start = Some(offset);
        }
        offset += line.len();
        if line.starts_with('}')
            && let Some(begin) = start.take()
            && let Some(callable) = traps::callable(&ir[begin..offset], true)
        {
            bodies.insert(callable.name, &ir[begin..offset]);
        }
    }
    let wide = simd::wide_types(&ir);
    let wide_avx = simd::wide_types_for(&ir, &simd::WIDE_BOUNDARY_VECTORS);
    // Functions in `bodies` that transitively reach the software `Math.fma` wrappers (`f32`/`f64`),
    // so x86-64 `+fma` clones (`avx2`/`avx512`) lower them to `@llvm.fma.f32`/`@llvm.fma.f64` while
    // baseline and `sse4.2` clones stay on `@tsuzuri_soft_fma` (NC13 Phase 1).
    let mut reaches_fma = BTreeSet::new();
    let mut reaches_swizzle = BTreeSet::new();
    let want_fma = bodies.contains_key(SOFT_FMA_F32) || bodies.contains_key(SOFT_FMA_F64);
    let want_swizzle = (levels & X86_SSSE3_LEVELS) != 0
        && (bodies.contains_key(PORTABLE_SWIZZLE_16) || bodies.contains_key(PORTABLE_SWIZZLE_32));
    if want_fma || want_swizzle {
        let mut callers: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
        for (&caller, &text) in &bodies {
            if caller == SOFT_FMA_F32 || caller == SOFT_FMA_F64 {
                continue;
            }
            for line in text.lines().skip(1) {
                if let Some(call) = call_of(line) {
                    callers.entry(call.name).or_default().push(caller);
                }
            }
        }
        if want_fma {
            let mut queue = Vec::new();
            for target in [SOFT_FMA_F32, SOFT_FMA_F64] {
                if let Some(direct) = callers.get(target) {
                    for &caller in direct {
                        if reaches_fma.insert(caller) {
                            queue.push(caller);
                        }
                    }
                }
            }
            while let Some(callee) = queue.pop() {
                if let Some(direct) = callers.get(callee) {
                    for &caller in direct {
                        if reaches_fma.insert(caller) {
                            queue.push(caller);
                        }
                    }
                }
            }
        }
        if want_swizzle {
            let mut queue = Vec::new();
            for target in [PORTABLE_SWIZZLE_16, PORTABLE_SWIZZLE_32] {
                if bodies.contains_key(target) && reaches_swizzle.insert(target) {
                    queue.push(target);
                }
            }
            while let Some(callee) = queue.pop() {
                if let Some(direct) = callers.get(callee) {
                    for &caller in direct {
                        if reaches_swizzle.insert(caller) {
                            queue.push(caller);
                        }
                    }
                }
            }
        }
    }
    // Each marked function's levels and the functions that need versions with it.
    let mut roots = BTreeMap::new();
    let mut members: BTreeMap<&str, u8> = BTreeMap::new();
    for (&name, &text) in &bodies {
        let define = text.lines().next().unwrap_or_default();
        let Some((_, mark)) = define.split_once(MARK) else {
            continue;
        };
        let (marked, id) = mark
            .trim_start_matches('"')
            .split_once('"')
            .and_then(|(mark, _)| mark.split_once(':'))
            .and_then(|(marked, id)| Some((marked.parse::<u8>().ok()?, id.parse::<usize>().ok()?)))
            .expect("FunctionEmitter::emit writes the levels and the function id");
        let chosen = marked & levels;
        roots.insert(name, chosen);
        if chosen == 0 {
            continue;
        }
        let mut collect_for_mask = |mask: u8,
                                    vectors: &[&str],
                                    boundary_wide: &BTreeSet<&str>,
                                    follow_fma: bool,
                                    follow_swizzle: bool|
         -> Result<(), Diagnostic> {
            if mask == 0 {
                return Ok(());
            }
            let mut pending = vec![name];
            let mut seen = BTreeSet::from([name]);
            while let Some(function) = pending.pop() {
                for line in bodies[function].lines().skip(1) {
                    let Some(call) = call_of(line) else {
                        continue;
                    };
                    // An LLVM intrinsic (`@llvm.vector.reduce.add.v8i32` from `Simd.sum_lanes`) is
                    // lowered inside each version with that version's features: no ABI boundary,
                    // and no body to version.
                    let wide_edge = !call.name.starts_with("@llvm.")
                        && simd::holds_wide_vector_for(
                            &line[..=call.close],
                            boundary_wide,
                            vectors,
                        );
                    if wide_edge && !bodies.contains_key(call.name) {
                        if parse_indirect_call(line, &call).is_none() {
                            return Err(Diagnostic::of(
                                DiagnosticKind::CpuFunctionWideVectorBoundary,
                                "a '@cpu' function cannot pass a SIMD vector wider than 128 bits through a function value or an extern: its versions pass such vectors in different registers; call a named Tsuzuri function",
                                module.functions[id].span,
                            ));
                        }
                        continue;
                    }
                    let fma_edge = follow_fma
                        && reaches_fma.contains(call.name)
                        && bodies.contains_key(call.name);
                    let swizzle_edge = follow_swizzle
                        && reaches_swizzle.contains(call.name)
                        && bodies.contains_key(call.name);
                    if (wide_edge || fma_edge || swizzle_edge) && seen.insert(call.name) {
                        pending.push(call.name);
                        if call.name != name {
                            *members.entry(call.name).or_default() |= mask;
                        }
                    }
                }
            }
            Ok(())
        };
        collect_for_mask(
            chosen & !X86_SSSE3_LEVELS,
            &simd::WIDE_BOUNDARY_VECTORS[..6],
            &wide,
            false,
            false,
        )?;
        collect_for_mask(
            chosen & (1 << 1),
            &simd::WIDE_BOUNDARY_VECTORS[..6],
            &wide,
            false,
            !reaches_swizzle.is_empty(),
        )?;
        collect_for_mask(
            chosen & X86_FMA_LEVELS,
            &simd::WIDE_BOUNDARY_VECTORS,
            &wide_avx,
            !reaches_fma.is_empty(),
            !reaches_swizzle.is_empty(),
        )?;
    }
    members.retain(|callee, _| !roots.contains_key(callee));
    // The version of each function at each level, for renaming calls in other versions.
    let has_version = |name: &str, level: u8| {
        roots
            .get(name)
            .or_else(|| members.get(name))
            .is_some_and(|levels| levels & (1 << level) != 0)
    };
    let mut used_fma32 = Cell::new(false);
    let mut used_fma64 = Cell::new(false);
    let mut used_ssse3_swizzle = Cell::new(false);
    let mut used_avx2_swizzle = Cell::new(false);
    let mut relays = Relays::default();
    let mut output = String::with_capacity(ir.len() * 2);
    let mut choices = String::new();
    let mut metadata = String::new();
    let mut next_metadata = ir
        .lines()
        .filter_map(|line| {
            line.strip_prefix('!')?
                .split_once(" = ")?
                .0
                .parse::<usize>()
                .ok()
        })
        .max()
        .map_or(0, |id| id + 1);
    let mut start = None;
    for line in ir.split_inclusive('\n') {
        if line.starts_with("define ") {
            start = Some(output.len());
        }
        output.push_str(line);
        if !line.starts_with('}') {
            continue;
        }
        let Some(begin) = start.take() else {
            continue;
        };
        let text = output.split_off(begin);
        let Some(callable) = traps::callable(&text, true) else {
            output.push_str(&text);
            continue;
        };
        let name = callable.name;
        let Some(&chosen) = roots.get(name) else {
            output.push_str(&text);
            continue;
        };
        let baseline = versioned(name, ".baseline");
        if chosen == 0 {
            output.push_str(&version(&text, name, name, None, false, None, &|_, _| None));
            continue;
        }
        let choice = versioned(name, "");
        let _ = writeln!(choices, "{choice} = internal global i32 -1");
        // The stub gets a subprogram of its own, so the portable version, which keeps the
        // original one, inlines into it with an inline location.
        let debug = text
            .lines()
            .next()
            .and_then(|define| define.split_once(" !dbg !"))
            .and_then(|(_, id)| id.split(|c: char| !c.is_ascii_digit()).next())
            .and_then(|id| {
                let prefix = format!("!{id} = distinct !DISubprogram(");
                ir.lines().find(|line| line.starts_with(&prefix))
            })
            .map(|subprogram| {
                let (_, fields) = subprogram.split_once(" = ").unwrap();
                let fields = match fields.split_once(", retainedNodes: !") {
                    Some((head, tail)) => format!(
                        "{head}{}",
                        tail.trim_start_matches(|c: char| c.is_ascii_digit())
                    ),
                    None => fields.to_owned(),
                };
                let line = fields
                    .split_once(" line: ")
                    .and_then(|(_, line)| line.split(|c: char| !c.is_ascii_digit()).next())
                    .unwrap_or("0");
                let ids = (next_metadata, next_metadata + 1);
                next_metadata += 2;
                let _ = writeln!(
                    metadata,
                    "!{} = {fields}\n!{} = !DILocation(line: {line}, scope: !{})",
                    ids.0, ids.1, ids.0
                );
                ids
            });
        output.push_str(&stub(&text, name, &choice, chosen, &baseline, debug));
        output.push_str(&version(
            &text,
            name,
            &baseline,
            None,
            false,
            None,
            &|callee, _| (callee == name).then(|| baseline.clone()),
        ));
        for level in (1..8).filter(|level| chosen & (1 << level) != 0) {
            let boundary_wide = if (X86_FMA_LEVELS & (1 << level)) != 0 {
                &wide_avx
            } else {
                &wide
            };
            output.push_str(&version_at(
                &text,
                name,
                level,
                true,
                f16,
                &wide,
                boundary_wide,
                &reaches_fma,
                &reaches_swizzle,
                &has_version,
                &used_fma32,
                &used_fma64,
                &used_ssse3_swizzle,
                &used_avx2_swizzle,
                &mut relays,
            ));
        }
    }
    // The runtime text at the end may lack a final newline; the driver finds `cpu.c`'s use by a
    // line that starts with the declaration.
    if !output.ends_with('\n') {
        output.push('\n');
    }
    for (&name, &chosen) in &members {
        for level in (1..8).filter(|level| chosen & (1 << level) != 0) {
            let boundary_wide = if (X86_FMA_LEVELS & (1 << level)) != 0 {
                &wide_avx
            } else {
                &wide
            };
            output.push_str(&version_at(
                bodies[name],
                name,
                level,
                false,
                f16,
                &wide,
                boundary_wide,
                &reaches_fma,
                &reaches_swizzle,
                &has_version,
                &used_fma32,
                &used_fma64,
                &used_ssse3_swizzle,
                &used_avx2_swizzle,
                &mut relays,
            ));
        }
    }
    for relay in &relays.defs {
        output.push_str(relay);
    }
    output.push_str(&choices);
    output.push_str(&metadata);
    if !output.contains("declare i32 @tsuzuri_cpu_pick(i64)") && !choices.is_empty() {
        output.push_str("declare i32 @tsuzuri_cpu_pick(i64)\n");
    }
    if *used_fma32.get_mut() && !output.contains("declare float @llvm.fma.f32(") {
        output.push_str("declare float @llvm.fma.f32(float, float, float)\n");
    }
    if *used_fma64.get_mut() && !output.contains("declare double @llvm.fma.f64(") {
        output.push_str("declare double @llvm.fma.f64(double, double, double)\n");
    }
    if *used_ssse3_swizzle.get_mut() {
        for decl in [
            "declare <16 x i8> @llvm.uadd.sat.v16i8(<16 x i8>, <16 x i8>)",
            "declare <16 x i8> @llvm.x86.ssse3.pshuf.b.128(<16 x i8>, <16 x i8>)",
        ] {
            if !output.contains(decl) {
                output.push_str(decl);
                output.push('\n');
            }
        }
    }
    if *used_avx2_swizzle.get_mut() {
        for decl in [
            "declare <32 x i8> @llvm.uadd.sat.v32i8(<32 x i8>, <32 x i8>)",
            "declare <32 x i8> @llvm.x86.avx2.pshuf.b(<32 x i8>, <32 x i8>)",
        ] {
            if !output.contains(decl) {
                output.push_str(decl);
                output.push('\n');
            }
        }
    }
    Ok(output)
}

/// The version of `name` for `level`: its calls that pass wide vectors, its calls to itself, and
/// on x86-64 `+fma` levels (`avx2`/`avx512`) its calls reaching `Math.fma` go to the versions of
/// the same level (or directly to `@llvm.fma.*`).
#[expect(clippy::too_many_arguments)]
fn version_at<'a>(
    text: &str,
    name: &str,
    level: u8,
    dispatched_root: bool,
    f16: F16Path,
    wide_numeric: &BTreeSet<&'a str>,
    wide: &BTreeSet<&'a str>,
    reaches_fma: &BTreeSet<&str>,
    reaches_swizzle: &BTreeSet<&str>,
    has_version: &dyn Fn(&str, u8) -> bool,
    used_fma32: &Cell<bool>,
    used_fma64: &Cell<bool>,
    used_ssse3_swizzle: &Cell<bool>,
    used_avx2_swizzle: &Cell<bool>,
    relays: &mut Relays,
) -> String {
    let suffix = format!(".{}", level_name(level));
    let f16 = if uses_half(text) { f16 } else { F16Path::Soft };
    let hw_fma = (X86_FMA_LEVELS & (1 << level)) != 0;
    let x86_ssse3 = (X86_SSSE3_LEVELS & (1 << level)) != 0;
    let target_features = format!("{}{}", features(level), f16_features(level, f16));
    if x86_ssse3 && name == PORTABLE_SWIZZLE_16 {
        used_ssse3_swizzle.set(true);
        let rewritten = version(
            text,
            name,
            &versioned(name, &suffix),
            Some(&target_features),
            false,
            None,
            &|_, _| None,
        );
        let define = rewritten.lines().next().unwrap_or_default();
        return format!(
            "{define}\nentry:\n  %m = call <16 x i8> @llvm.uadd.sat.v16i8(<16 x i8> %arg1, <16 x i8> <i8 112, i8 112, i8 112, i8 112, i8 112, i8 112, i8 112, i8 112, i8 112, i8 112, i8 112, i8 112, i8 112, i8 112, i8 112, i8 112>)\n  %r = call <16 x i8> @llvm.x86.ssse3.pshuf.b.128(<16 x i8> %arg0, <16 x i8> %m)\n  ret <16 x i8> %r\n}}\n"
        );
    }
    if x86_ssse3 && name == PORTABLE_SWIZZLE_32 {
        let rewritten = version(
            text,
            name,
            &versioned(name, &suffix),
            Some(&target_features),
            false,
            None,
            &|_, _| None,
        );
        let define = rewritten.lines().next().unwrap_or_default();
        if hw_fma {
            used_avx2_swizzle.set(true);
            let bias32 = vec!["i8 112"; 32].join(", ");
            return format!(
                "{define}\nentry:\n  %m = call <32 x i8> @llvm.uadd.sat.v32i8(<32 x i8> %arg1, <32 x i8> <{bias32}>)\n  %r = call <32 x i8> @llvm.x86.avx2.pshuf.b(<32 x i8> %arg0, <32 x i8> %m)\n  ret <32 x i8> %r\n}}\n"
            );
        }
        used_ssse3_swizzle.set(true);
        let lo = (0..16)
            .map(|i| format!("i32 {i}"))
            .collect::<Vec<_>>()
            .join(", ");
        let hi = (16..32)
            .map(|i| format!("i32 {i}"))
            .collect::<Vec<_>>()
            .join(", ");
        let cat = (0..32)
            .map(|i| format!("i32 {i}"))
            .collect::<Vec<_>>()
            .join(", ");
        let bias16 = vec!["i8 112"; 16].join(", ");
        return format!(
            "{define}\nentry:\n  %tl = shufflevector <32 x i8> %arg0, <32 x i8> poison, <16 x i32> <{lo}>\n  %th = shufflevector <32 x i8> %arg0, <32 x i8> poison, <16 x i32> <{hi}>\n  %il = shufflevector <32 x i8> %arg1, <32 x i8> poison, <16 x i32> <{lo}>\n  %ih = shufflevector <32 x i8> %arg1, <32 x i8> poison, <16 x i32> <{hi}>\n  %ml = call <16 x i8> @llvm.uadd.sat.v16i8(<16 x i8> %il, <16 x i8> <{bias16}>)\n  %mh = call <16 x i8> @llvm.uadd.sat.v16i8(<16 x i8> %ih, <16 x i8> <{bias16}>)\n  %rl = call <16 x i8> @llvm.x86.ssse3.pshuf.b.128(<16 x i8> %tl, <16 x i8> %ml)\n  %rh = call <16 x i8> @llvm.x86.ssse3.pshuf.b.128(<16 x i8> %th, <16 x i8> %mh)\n  %r = shufflevector <16 x i8> %rl, <16 x i8> %rh, <32 x i32> <{cat}>\n  ret <32 x i8> %r\n}}\n"
        );
    }
    let boundary_vectors: &[&str] = if hw_fma {
        &simd::WIDE_BOUNDARY_VECTORS
    } else {
        &simd::WIDE_BOUNDARY_VECTORS[..6]
    };
    version(
        text,
        name,
        &versioned(name, &suffix),
        Some(&target_features),
        dispatched_root,
        Some(RelayContext {
            wide_numeric,
            boundary_wide: wide,
            boundary_vectors,
            relays,
        }),
        &|callee, line| {
            if hw_fma && callee == SOFT_FMA_F32 {
                used_fma32.set(true);
                return Some("@llvm.fma.f32".to_owned());
            }
            if hw_fma && callee == SOFT_FMA_F64 {
                used_fma64.set(true);
                return Some("@llvm.fma.f64".to_owned());
            }
            ((callee == name
                || simd::holds_wide_vector_for(line, wide, boundary_vectors)
                || (hw_fma && reaches_fma.contains(callee))
                || (x86_ssse3 && reaches_swizzle.contains(callee)))
                && has_version(callee, level))
            .then(|| versioned(callee, &suffix))
        },
    )
}

/// Portable relay functions emitted for indirect calls that pass wide vectors across `@cpu`
/// version boundaries (GB55 D1). Each distinct call signature gets one `noinline` portable relay.
#[derive(Default)]
struct Relays {
    by_key: BTreeMap<RelayKey, String>,
    defs: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct RelayKey {
    cc: String,
    ret_attrs: String,
    ret_type: String,
    args: Vec<(String, String)>,
}

struct RelayContext<'a, 'b> {
    wide_numeric: &'b BTreeSet<&'a str>,
    boundary_wide: &'b BTreeSet<&'a str>,
    boundary_vectors: &'b [&'b str],
    relays: &'b mut Relays,
}

struct IndirectCall<'a> {
    lhs: Option<&'a str>,
    cc: &'a str,
    ret_attrs: &'a str,
    ret_type: &'a str,
    callee: &'a str,
    args: Vec<(&'a str, &'a str, &'a str)>,
}

fn wide_align_suffix(ty: &str, wide_numeric: &BTreeSet<&str>) -> &'static str {
    if simd::holds_wide_vector(ty, wide_numeric) {
        ", align 16"
    } else {
        ""
    }
}

fn relay_pack_type(args: &[(String, String)]) -> String {
    let mut pack = String::from("{ ");
    for (index, (ty, _)) in args.iter().enumerate() {
        if index > 0 {
            pack.push_str(", ");
        }
        pack.push_str(ty);
    }
    pack.push_str(" }");
    pack
}

impl Relays {
    fn get_or_insert(&mut self, key: RelayKey, wide_numeric: &BTreeSet<&str>) -> String {
        if let Some(existing) = self.by_key.get(&key) {
            return existing.clone();
        }
        let name = format!("@\"tz.cpu.relay.{}\"", self.defs.len());
        let has_args = !key.args.is_empty();
        let has_ret = key.ret_type != "void";
        let mut params = String::from("ptr %f");
        if has_args {
            params.push_str(", ptr %a");
        }
        if has_ret {
            params.push_str(", ptr %out");
        }
        let mut def = format!("define internal void {name}({params}) noinline {{\nentry:\n");
        let pack = has_args.then(|| relay_pack_type(&key.args));
        let mut call_args = String::new();
        for (index, (ty, attrs)) in key.args.iter().enumerate() {
            let align = wide_align_suffix(ty, wide_numeric);
            let ptr = if index == 0 {
                "%a".to_owned()
            } else {
                let gep = format!("%p{index}");
                let _ = writeln!(
                    def,
                    "  {gep} = getelementptr inbounds {}, ptr %a, i32 0, i32 {index}",
                    pack.as_deref().unwrap()
                );
                gep
            };
            let _ = writeln!(def, "  %a{index} = load {ty}, ptr {ptr}{align}");
            if index > 0 {
                call_args.push_str(", ");
            }
            call_args.push_str(ty);
            if !attrs.is_empty() {
                call_args.push(' ');
                call_args.push_str(attrs);
            }
            let _ = write!(call_args, " %a{index}");
        }
        let mut call_prefix = String::new();
        if !key.cc.is_empty() {
            call_prefix.push_str(&key.cc);
            call_prefix.push(' ');
        }
        if !key.ret_attrs.is_empty() {
            call_prefix.push_str(&key.ret_attrs);
            call_prefix.push(' ');
        }
        if has_ret {
            let ret_align = wide_align_suffix(&key.ret_type, wide_numeric);
            let _ = writeln!(
                def,
                "  %r = call {call_prefix}{} %f({call_args})",
                key.ret_type
            );
            let _ = writeln!(def, "  store {} %r, ptr %out{ret_align}", key.ret_type);
        } else {
            let _ = writeln!(def, "  call {call_prefix}void %f({call_args})");
        }
        def.push_str("  ret void\n}\n");
        self.defs.push(def);
        self.by_key.insert(key, name.clone());
        name
    }
}

/// Parses an LLVM IR type at the beginning of `text`, returning `(type, rest)`.
pub(super) fn parse_llvm_type(text: &str) -> Option<(&str, &str)> {
    let bytes = text.as_bytes();
    let &first = bytes.first()?;
    let end = match first {
        b'<' | b'{' | b'[' => {
            let close = match first {
                b'<' => b'>',
                b'{' => b'}',
                _ => b']',
            };
            let mut depth = 0usize;
            let mut cursor = 0usize;
            while cursor < bytes.len() {
                match bytes[cursor] {
                    b'"' => {
                        cursor += 1;
                        while cursor < bytes.len() && bytes[cursor] != b'"' {
                            if bytes[cursor] == b'\\' {
                                cursor += 1;
                            }
                            cursor += 1;
                        }
                        if cursor >= bytes.len() {
                            return None;
                        }
                    }
                    b if b == first => depth += 1,
                    b if b == close => {
                        depth -= 1;
                        if depth == 0 {
                            cursor += 1;
                            break;
                        }
                    }
                    _ => {}
                }
                cursor += 1;
            }
            if depth != 0 {
                return None;
            }
            cursor
        }
        b'%' => {
            let mut cursor = 1;
            if bytes.get(cursor) == Some(&b'"') {
                cursor += 1;
                while cursor < bytes.len() && bytes[cursor] != b'"' {
                    if bytes[cursor] == b'\\' {
                        cursor += 1;
                    }
                    cursor += 1;
                }
                if cursor >= bytes.len() {
                    return None;
                }
                cursor += 1;
            } else {
                while bytes.get(cursor).is_some_and(|b| {
                    b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b'$' | b'-')
                }) {
                    cursor += 1;
                }
            }
            if cursor == 1 {
                return None;
            }
            cursor
        }
        _ => {
            let mut cursor = 0;
            while bytes
                .get(cursor)
                .is_some_and(|b| b.is_ascii_alphanumeric() || *b == b'_')
            {
                cursor += 1;
            }
            if cursor == 0 {
                return None;
            }
            cursor
        }
    };
    Some((&text[..end], text[end..].trim_start()))
}

pub(super) fn split_top_level_args(text: &str) -> Option<Vec<&str>> {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return Some(Vec::new());
    }
    let bytes = trimmed.as_bytes();
    let mut parts = Vec::new();
    let mut start = 0usize;
    let mut paren = 0usize;
    let mut brace = 0usize;
    let mut bracket = 0usize;
    let mut angle = 0usize;
    let mut cursor = 0usize;
    while cursor < bytes.len() {
        match bytes[cursor] {
            b'"' => {
                cursor += 1;
                while cursor < bytes.len() && bytes[cursor] != b'"' {
                    if bytes[cursor] == b'\\' {
                        cursor += 1;
                    }
                    cursor += 1;
                }
                if cursor >= bytes.len() {
                    return None;
                }
            }
            b'(' => paren += 1,
            b')' => paren = paren.checked_sub(1)?,
            b'{' => brace += 1,
            b'}' => brace = brace.checked_sub(1)?,
            b'[' => bracket += 1,
            b']' => bracket = bracket.checked_sub(1)?,
            b'<' => angle += 1,
            b'>' => angle = angle.checked_sub(1)?,
            b',' if paren == 0 && brace == 0 && bracket == 0 && angle == 0 => {
                parts.push(trimmed[start..cursor].trim());
                start = cursor + 1;
            }
            _ => {}
        }
        cursor += 1;
    }
    if paren != 0 || brace != 0 || bracket != 0 || angle != 0 {
        return None;
    }
    parts.push(trimmed[start..].trim());
    Some(parts)
}

fn is_param_attr_word(word: &str) -> bool {
    matches!(
        word,
        "noundef"
            | "readonly"
            | "writeonly"
            | "readnone"
            | "nocapture"
            | "noalias"
            | "nonnull"
            | "signext"
            | "zeroext"
            | "returned"
            | "nofree"
            | "nosync"
            | "immarg"
            | "inreg"
            | "nest"
            | "swiftself"
            | "swifterror"
    )
}

pub(super) fn split_param_attrs_and_tail(rest: &str) -> Option<(&str, &str)> {
    let mut cursor = 0usize;
    let bytes = rest.as_bytes();
    while cursor < bytes.len() {
        let slice = &rest[cursor..];
        let token_len = slice
            .find(|c: char| c.is_ascii_whitespace() || c == '(')
            .unwrap_or(slice.len());
        let word = &slice[..token_len];
        if slice.as_bytes().get(token_len) == Some(&b'(')
            && matches!(
                word,
                "sret"
                    | "byval"
                    | "byref"
                    | "preallocated"
                    | "inalloca"
                    | "dereferenceable"
                    | "dereferenceable_or_null"
                    | "align"
                    | "captures"
                    | "range"
                    | "initializes"
            )
        {
            let mut depth = 0usize;
            let mut end = token_len;
            while end < slice.len() {
                match slice.as_bytes()[end] {
                    b'(' => depth += 1,
                    b')' => {
                        depth -= 1;
                        if depth == 0 {
                            end += 1;
                            break;
                        }
                    }
                    _ => {}
                }
                end += 1;
            }
            if depth != 0 {
                return None;
            }
            cursor += end;
            while bytes.get(cursor).is_some_and(u8::is_ascii_whitespace) {
                cursor += 1;
            }
        } else if word == "align" {
            let after_word = slice[token_len..].trim_start();
            let digits = after_word.bytes().take_while(u8::is_ascii_digit).count();
            if digits == 0 {
                return None;
            }
            let consumed = slice.len() - after_word.len() + digits;
            cursor += consumed;
            while bytes.get(cursor).is_some_and(u8::is_ascii_whitespace) {
                cursor += 1;
            }
        } else if is_param_attr_word(word) {
            cursor += token_len;
            while bytes.get(cursor).is_some_and(u8::is_ascii_whitespace) {
                cursor += 1;
            }
        } else {
            break;
        }
    }
    Some((rest[..cursor].trim(), rest[cursor..].trim()))
}

fn split_param_attrs_and_value(rest: &str) -> Option<(&str, &str)> {
    split_param_attrs_and_tail(rest).filter(|(_, value)| !value.is_empty())
}

fn parse_indirect_call<'a>(line: &'a str, call: &traps::Callable<'a>) -> Option<IndirectCall<'a>> {
    if !call.name.starts_with('%') {
        return None;
    }
    let at = call.name.as_ptr() as usize - line.as_ptr() as usize;
    let call_kw = line[..at].rfind("call ")?;
    let before = line[..call_kw].trim();
    let (lhs, tail_marker) = match before.split_once('=') {
        Some((lhs, rest)) => (Some(lhs.trim()), rest.trim()),
        None => (None, before),
    };
    if tail_marker == "musttail" || !matches!(tail_marker, "" | "tail" | "notail") {
        return None;
    }
    let mut header = line[call_kw + 5..at].trim();
    let cc = if let Some(rest) = header.strip_prefix("fastcc")
        && rest.starts_with(char::is_whitespace)
    {
        header = rest.trim_start();
        "fastcc"
    } else {
        ""
    };
    let mut ret_attr_end = 0usize;
    loop {
        let slice = &header[ret_attr_end..];
        let Some((word, rest)) = slice.split_once(char::is_whitespace) else {
            break;
        };
        if matches!(
            word,
            "noundef" | "signext" | "zeroext" | "noalias" | "nonnull"
        ) {
            ret_attr_end = header.len() - rest.trim_start().len();
        } else {
            break;
        }
    }
    let ret_attrs = header[..ret_attr_end].trim();
    let ret_type = header[ret_attr_end..].trim();
    if ret_type.is_empty() {
        return None;
    }
    let raw_args = split_top_level_args(&line[call.open + 1..call.close])?;
    let mut args = Vec::with_capacity(raw_args.len());
    for raw in raw_args {
        let (ty, rest) = parse_llvm_type(raw)?;
        let (attrs, value) = split_param_attrs_and_value(rest)?;
        args.push((ty, attrs, value));
    }
    Some(IndirectCall {
        lhs,
        cc,
        ret_attrs,
        ret_type,
        callee: call.name,
        args,
    })
}

/// `text`, the function `name`, renamed to `renamed` without the `@cpu` mark. A version for a
/// level has that level's target `features` and no debug information, which belongs to the
/// portable version. `rename` maps a callee and its call line to the callee to call instead.
fn version(
    text: &str,
    name: &str,
    renamed: &str,
    features: Option<&str>,
    dispatched_root: bool,
    mut relay: Option<RelayContext<'_, '_>>,
    rename: &dyn Fn(&str, &str) -> Option<String>,
) -> String {
    let mut output = String::with_capacity(text.len());
    let mut lines = text.split_inclusive('\n');
    let define = lines.next().unwrap_or_default();
    let mut define = define.replacen(name, renamed, 1);
    if let Some((head, mark)) = define.split_once(&format!(" {MARK}")) {
        let tail = mark
            .trim_start_matches('"')
            .split_once('"')
            .map_or("", |(_, tail)| tail);
        define = format!("{head}{tail}");
    }
    if let Some(features) = features {
        if dispatched_root {
            define = define.replace(" alwaysinline", " inlinehint");
        }
        define = without_debug(&define, " !dbg !");
        let body = define
            .trim_end()
            .strip_suffix('{')
            .unwrap_or(&define)
            .trim_end();
        define = format!("{body} \"target-features\"=\"{features}\" {{\n");
    }
    output.push_str(&define);
    let mut body = String::with_capacity(text.len());
    let mut entry_allocas = String::new();
    let mut relay_slot = 0usize;
    for line in lines {
        if features.is_some()
            && (line.contains("@llvm.dbg.declare(") || line.contains("@llvm.dbg.value("))
        {
            continue;
        }
        let line = if features.is_some() {
            without_debug(line, ", !dbg !")
        } else {
            line.to_owned()
        };
        if let Some(ctx) = relay.as_mut()
            && let Some(call) = call_of(&line)
            && call.name.starts_with('%')
            && simd::holds_wide_vector_for(
                &line[..=call.close],
                ctx.boundary_wide,
                ctx.boundary_vectors,
            )
            && let Some(parsed) = parse_indirect_call(&line, &call)
        {
            let key = RelayKey {
                cc: parsed.cc.to_owned(),
                ret_attrs: parsed.ret_attrs.to_owned(),
                ret_type: parsed.ret_type.to_owned(),
                args: parsed
                    .args
                    .iter()
                    .map(|(ty, attrs, _)| ((*ty).to_owned(), (*attrs).to_owned()))
                    .collect(),
            };
            let relay_name = ctx.relays.get_or_insert(key.clone(), ctx.wide_numeric);
            let slot = relay_slot;
            relay_slot += 1;
            let has_args = !parsed.args.is_empty();
            let has_ret = parsed.ret_type != "void";
            let mut relay_call_args = format!("ptr {}", parsed.callee);
            if has_args {
                let pack = relay_pack_type(&key.args);
                let _ = writeln!(
                    entry_allocas,
                    "  %tz.relay.a.{slot} = alloca {pack}, align 16"
                );
                for (index, (ty, _, value)) in parsed.args.iter().enumerate() {
                    let align = wide_align_suffix(ty, ctx.wide_numeric);
                    let ptr = if index == 0 {
                        format!("%tz.relay.a.{slot}")
                    } else {
                        let gep = format!("%tz.relay.p.{slot}.{index}");
                        let _ = writeln!(
                            body,
                            "  {gep} = getelementptr inbounds {pack}, ptr %tz.relay.a.{slot}, i32 0, i32 {index}"
                        );
                        gep
                    };
                    let _ = writeln!(body, "  store {ty} {value}, ptr {ptr}{align}");
                }
                let _ = write!(relay_call_args, ", ptr %tz.relay.a.{slot}");
            }
            if has_ret {
                let _ = writeln!(
                    entry_allocas,
                    "  %tz.relay.r.{slot} = alloca {}, align 16",
                    parsed.ret_type
                );
                let _ = write!(relay_call_args, ", ptr %tz.relay.r.{slot}");
            }
            let _ = writeln!(body, "  call void {relay_name}({relay_call_args})");
            if has_ret && let Some(lhs) = parsed.lhs {
                let ret_align = wide_align_suffix(parsed.ret_type, ctx.wide_numeric);
                let _ = writeln!(
                    body,
                    "  {lhs} = load {}, ptr %tz.relay.r.{slot}{ret_align}",
                    parsed.ret_type
                );
            }
            continue;
        }
        match call_of(&line).and_then(|call| {
            let replacement = rename(call.name, &line[..=call.close])?;
            let at = call.name.as_ptr() as usize - line.as_ptr() as usize;
            Some((at, call.name.len(), call.open, call.close, replacement))
        }) {
            Some((at, length, open, close, replacement)) => {
                body.push_str(&line[..at]);
                body.push_str(&replacement);
                if replacement.starts_with("@llvm.fma.") {
                    // Trap instrumentation (`--trap-info`, `--trap-mode return`, `tsuzuri test`)
                    // appends a 4th `, i32 ...` context argument to `@tz.builtin.Math.fma.*` calls
                    // before `multiversion`; LLVM's `@llvm.fma.*` intrinsic takes 3 arguments.
                    let args = &line[open + 1..close];
                    let trimmed = if args.matches(',').count() >= 3 {
                        args.rsplit_once(", i32 ").map_or(args, |(three, _)| three)
                    } else {
                        args
                    };
                    body.push('(');
                    body.push_str(trimmed);
                    body.push_str(&line[close..]);
                } else {
                    body.push_str(&line[at + length..]);
                }
            }
            None => body.push_str(&line),
        }
    }
    if entry_allocas.is_empty() {
        output.push_str(&body);
    } else if let Some(first_end) = body.find('\n')
        && !body[..first_end].starts_with(char::is_whitespace)
        && body[..first_end].trim_end().ends_with(':')
    {
        output.push_str(&body[..=first_end]);
        output.push_str(&entry_allocas);
        output.push_str(&body[first_end + 1..]);
    } else {
        output.push_str(&entry_allocas);
        output.push_str(&body);
    }
    output
}

/// `line` without each `marker` and the metadata number after it.
fn without_debug(line: &str, marker: &str) -> String {
    let mut output = String::with_capacity(line.len());
    let mut rest = line;
    while let Some(at) = rest.find(marker) {
        output.push_str(&rest[..at]);
        rest = rest[at + marker.len()..].trim_start_matches(|c: char| c.is_ascii_digit());
    }
    output.push_str(rest);
    output
}

/// The function that keeps the name of the marked function: it calls the version that
/// `tsuzuri_cpu_pick` picks once for the CPU and `TSUZURI_CPU_FORCE`. `debug` is the stub's
/// subprogram and the location of its calls.
fn stub(
    text: &str,
    name: &str,
    choice: &str,
    levels: u8,
    baseline: &str,
    debug: Option<(usize, usize)>,
) -> String {
    let define = text.lines().next().unwrap_or_default();
    let callable = traps::callable(define, true).expect("a define line names its function");
    let at = callable.name.as_ptr() as usize - define.as_ptr() as usize;
    let after_linkage = define[..at]
        .strip_prefix("define internal ")
        .unwrap_or(&define[..at])
        .trim();
    let (cc, result) = match after_linkage.strip_prefix("fastcc ") {
        Some(rest) => ("fastcc ", rest.trim_start()),
        None => ("", after_linkage),
    };
    let return_type = result.strip_prefix("noundef ").unwrap_or(result);
    let parameters = &define[callable.open + 1..callable.close];
    let (subprogram, location) = debug.map_or_else(
        || (String::new(), String::new()),
        |(subprogram, location)| {
            (
                format!(" !dbg !{subprogram}"),
                format!(", !dbg !{location}"),
            )
        },
    );
    let mut stub_hints = String::new();
    let post_params = &define[callable.close + 1..];
    for attr in [" alwaysinline", " inlinehint", " noinline", " cold"] {
        if post_params.contains(attr) {
            stub_hints.push_str(attr);
        }
    }
    let mut stub = format!(
        "define internal {cc}{result} {name}({parameters}) nounwind{stub_hints}{subprogram} {{\n\
         entry:\n  \
         %tz.choice = load atomic i32, ptr {choice} monotonic, align 4\n  \
         %tz.known = icmp sge i32 %tz.choice, 0\n  \
         br i1 %tz.known, label %tz.dispatch, label %tz.pick\n\
         tz.pick:\n  \
         %tz.picked = call i32 @tsuzuri_cpu_pick(i64 {levels}){location}\n  \
         store atomic i32 %tz.picked, ptr {choice} monotonic, align 4\n  \
         br label %tz.dispatch\n\
         tz.dispatch:\n  \
         %tz.level = phi i32 [ %tz.choice, %entry ], [ %tz.picked, %tz.pick ]\n  \
         switch i32 %tz.level, label %tz.level0 [\n"
    );
    let chosen: Vec<u8> = (1..8).filter(|level| levels & (1 << level) != 0).collect();
    for level in &chosen {
        let _ = writeln!(stub, "    i32 {level}, label %tz.level{level}");
    }
    stub.push_str("  ]\n");
    for level in chosen.into_iter().chain([0]) {
        let callee = if level == 0 {
            baseline.to_owned()
        } else {
            versioned(name, &format!(".{}", level_name(level)))
        };
        let _ = writeln!(stub, "tz.level{level}:");
        if return_type == "void" {
            let _ = writeln!(
                stub,
                "  tail call {cc}void {callee}({parameters}){location}\n  ret void"
            );
        } else {
            let _ = writeln!(
                stub,
                "  %tz.result{level} = tail call {cc}{result} {callee}({parameters}){location}\n  ret {return_type} %tz.result{level}"
            );
        }
    }
    stub.push_str("}\n\n");
    stub
}
