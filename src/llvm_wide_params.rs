//! Rewrites WebAssembly functions whose flattened scalar parameter count exceeds V8's
//! 1,000-parameter limit (GC32) so aggregate parameters with more than 16 scalar leaves are
//! passed indirectly by pointer.
//!
//! The decision depends solely on the LLVM function signature `(return_type, param_types)` and
//! module type definitions, so `define`, `declare`, direct calls, indirect calls, and split
//! codegen units always agree on the calling convention.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;

use super::traps;

/// Maximum WebAssembly parameter count allowed before rewriting wide aggregate parameters.
const WASM_MAX_PARAMS: usize = 1000;

/// Aggregate parameters with strictly more than this many scalar leaves are passed by pointer
/// when a WebAssembly signature exceeds [`WASM_MAX_PARAMS`]. Matches `FLATTEN_LEAVES` in
/// `crates/tsuzuri-fast-backend/src/wasm/abi.rs`.
const WIDE_PARAM_SCALARS: usize = 16;

/// Aggregates larger than this byte threshold are copied with `@llvm.memcpy` / `@llvm.memset`
/// instead of first-class aggregate `load` / `store` (matching `LARGE_AGGREGATE_BYTES` in
/// `src/llvm_return_slot.rs`).
const MEMCPY_THRESHOLD_BYTES: usize = 4096;

/// Parsed `%name = type <body>` definitions and memoized scalar-leaf / size queries.
struct TypeTable<'a> {
    defs: BTreeMap<&'a str, &'a str>,
    ptr_bytes: usize,
    scalars: BTreeMap<String, usize>,
    layouts: BTreeMap<String, (usize, usize)>,
}

impl<'a> TypeTable<'a> {
    fn from_ir(ir: &'a str, ptr_bytes: usize) -> Self {
        let mut defs = BTreeMap::new();
        for line in ir.lines() {
            if line.starts_with('%')
                && let Some((name, body)) = line.split_once(" = type ")
            {
                defs.insert(name.trim(), body.trim());
            }
        }
        Self {
            defs,
            ptr_bytes,
            scalars: BTreeMap::new(),
            layouts: BTreeMap::new(),
        }
    }

    fn from_sections(sections: &'a [String], ptr_bytes: usize) -> Self {
        let mut defs = BTreeMap::new();
        for section in sections {
            for line in section.lines() {
                if line.starts_with('%')
                    && let Some((name, body)) = line.split_once(" = type ")
                {
                    defs.insert(name.trim(), body.trim());
                }
            }
        }
        Self {
            defs,
            ptr_bytes,
            scalars: BTreeMap::new(),
            layouts: BTreeMap::new(),
        }
    }

    fn is_aggregate(&self, ty: &str) -> bool {
        let ty = ty.trim();
        if ty.starts_with('[') || ty.starts_with('{') || ty.starts_with("<{") {
            return true;
        }
        if ty.starts_with('%')
            && let Some(&body) = self.defs.get(ty)
        {
            return body != "opaque" && self.is_aggregate(body);
        }
        false
    }

    fn scalar_count(&mut self, ty: &str) -> usize {
        let mut visiting = BTreeSet::new();
        self.scalar_count_inner(ty.trim(), &mut visiting)
    }

    fn scalar_count_inner(&mut self, ty: &str, visiting: &mut BTreeSet<String>) -> usize {
        let ty = ty.trim();
        if let Some(&cached) = self.scalars.get(ty) {
            return cached;
        }
        let count = match ty {
            "" | "void" | "opaque" => 0,
            "i128" => 2,
            "i1" | "i8" | "i16" | "i32" | "i64" | "half" | "float" | "double" | "ptr" => 1,
            _ if ty.starts_with('%') => {
                if !visiting.insert(ty.to_owned()) {
                    return 0;
                }
                let result = self
                    .defs
                    .get(ty)
                    .copied()
                    .map_or(0, |body| self.scalar_count_inner(body, visiting));
                visiting.remove(ty);
                result
            }
            _ if ty.starts_with("<{") && ty.ends_with("}>") => {
                let inner = &ty[2..ty.len() - 2];
                self.struct_scalar_count(inner, visiting)
            }
            _ if ty.starts_with('{') && ty.ends_with('}') => {
                let inner = &ty[1..ty.len() - 1];
                self.struct_scalar_count(inner, visiting)
            }
            _ if (ty.starts_with('[') && ty.ends_with(']'))
                || (ty.starts_with('<') && ty.ends_with('>')) =>
            {
                let inner = &ty[1..ty.len() - 1];
                if let Some((len_str, elem)) = inner.split_once(" x ")
                    && let Ok(len) = len_str.trim().parse::<usize>()
                {
                    let elem_count = self.scalar_count_inner(elem.trim(), visiting);
                    len.saturating_mul(elem_count)
                } else {
                    0
                }
            }
            _ if ty.starts_with('i') && ty[1..].bytes().all(|b| b.is_ascii_digit()) => {
                let bits = ty[1..].parse::<usize>().unwrap_or(64);
                bits.div_ceil(64).max(1)
            }
            _ => 1,
        };
        self.scalars.insert(ty.to_owned(), count);
        count
    }

    fn struct_scalar_count(&mut self, inner: &str, visiting: &mut BTreeSet<String>) -> usize {
        let Some(fields) = split_top_level(inner) else {
            return 0;
        };
        let mut total = 0usize;
        for field in fields {
            total = total.saturating_add(self.scalar_count_inner(field, visiting));
        }
        total
    }

    fn layout(&mut self, ty: &str) -> (usize, usize) {
        let mut visiting = BTreeSet::new();
        self.layout_inner(ty.trim(), &mut visiting)
    }

    fn layout_inner(&mut self, ty: &str, visiting: &mut BTreeSet<String>) -> (usize, usize) {
        let ty = ty.trim();
        if let Some(&cached) = self.layouts.get(ty) {
            return cached;
        }
        let result = match ty {
            "" | "void" | "opaque" => (0, 1),
            "ptr" => (self.ptr_bytes, self.ptr_bytes),
            "i1" | "i8" => (1, 1),
            "i16" | "half" => (2, 2),
            "i32" | "float" => (4, 4),
            "i64" | "double" => (8, 8),
            "i128" => (16, 16),
            _ if ty.starts_with('%') => {
                if !visiting.insert(ty.to_owned()) {
                    return (0, 1);
                }
                let val = self
                    .defs
                    .get(ty)
                    .copied()
                    .map_or((0, 1), |body| self.layout_inner(body, visiting));
                visiting.remove(ty);
                val
            }
            _ if ty.starts_with("<{") && ty.ends_with("}>") => {
                let inner = &ty[2..ty.len() - 2];
                let mut size = 0usize;
                if let Some(fields) = split_top_level(inner) {
                    for field in fields {
                        let (fsz, _) = self.layout_inner(field, visiting);
                        size = size.saturating_add(fsz);
                    }
                }
                (size, 1)
            }
            _ if ty.starts_with('{') && ty.ends_with('}') => {
                let inner = &ty[1..ty.len() - 1];
                let mut size = 0usize;
                let mut align = 1usize;
                if let Some(fields) = split_top_level(inner) {
                    for field in fields {
                        let (fsz, fal) = self.layout_inner(field, visiting);
                        let fal = fal.max(1);
                        size = size.next_multiple_of(fal).saturating_add(fsz);
                        align = align.max(fal);
                    }
                }
                (size.next_multiple_of(align), align)
            }
            _ if ty.starts_with('[') && ty.ends_with(']') => {
                let inner = &ty[1..ty.len() - 1];
                if let Some((len_str, elem)) = inner.split_once(" x ")
                    && let Ok(len) = len_str.trim().parse::<usize>()
                {
                    let (esz, eal) = self.layout_inner(elem.trim(), visiting);
                    let stride = esz.next_multiple_of(eal.max(1));
                    (len.saturating_mul(stride), eal.max(1))
                } else {
                    (0, 1)
                }
            }
            _ if ty.starts_with('<') && ty.ends_with('>') => {
                let inner = &ty[1..ty.len() - 1];
                if let Some((len_str, elem)) = inner.split_once(" x ")
                    && let Ok(len) = len_str.trim().parse::<usize>()
                {
                    let elem = elem.trim();
                    let bytes = if elem == "i1" {
                        len.div_ceil(8)
                    } else {
                        let (esz, _) = self.layout_inner(elem, visiting);
                        len.saturating_mul(esz)
                    };
                    let align = bytes.next_power_of_two().clamp(1, 32);
                    (bytes, align)
                } else {
                    (0, 1)
                }
            }
            _ if ty.starts_with('i') && ty[1..].bytes().all(|b| b.is_ascii_digit()) => {
                let bits = ty[1..].parse::<usize>().unwrap_or(64);
                let bytes = bits.div_ceil(8).max(1);
                let align = bytes.next_power_of_two().min(16);
                (bytes, align)
            }
            _ => (8, 8),
        };
        self.layouts.insert(ty.to_owned(), result);
        result
    }

    fn wasm_param_count(&mut self, ret_type: &str, param_types: &[&str]) -> usize {
        let mut total = 0usize;
        for ty in param_types {
            total = total.saturating_add(self.scalar_count(ty));
        }
        if self.scalar_count(ret_type) >= 2 {
            total = total.saturating_add(1);
        }
        total
    }

    /// Returns which parameter indices of `(ret_type, param_types)` must be passed indirectly
    /// under GC32's WebAssembly wide-parameter rule. Empty when no rewrite is needed.
    fn wasm_indirect_params(&mut self, ret_type: &str, param_types: &[&str]) -> Vec<bool> {
        if self.wasm_param_count(ret_type, param_types) <= WASM_MAX_PARAMS {
            return Vec::new();
        }
        let mask: Vec<bool> = param_types
            .iter()
            .map(|ty| self.is_aggregate(ty) && self.scalar_count(ty) > WIDE_PARAM_SCALARS)
            .collect();
        if mask.iter().any(|&indirect| indirect) {
            mask
        } else {
            Vec::new()
        }
    }

    fn should_memcpy(&mut self, ty: &str) -> bool {
        self.layout(ty).0 > MEMCPY_THRESHOLD_BYTES
    }
}

/// Fast check used by `emit_program_sections_direct` to decide whether split sections must fall
/// back to full-module IR so [`rewrite_wasm`] can rewrite wide WebAssembly signatures.
pub(super) fn sections_need_wasm_rewrite(sections: &[String], memory64: bool) -> bool {
    let ptr_bytes = if memory64 { 8 } else { 4 };
    let mut types = TypeTable::from_sections(sections, ptr_bytes);
    for section in sections {
        if text_needs_wasm_rewrite(section, &mut types) {
            return true;
        }
    }
    false
}

fn text_needs_wasm_rewrite(ir: &str, types: &mut TypeTable<'_>) -> bool {
    for line in ir.lines() {
        if line.starts_with("define ") {
            if let Some(hdr) = parse_header_line(line) {
                let param_tys: Vec<&str> = hdr.params.iter().map(|p| p.ty).collect();
                if !types
                    .wasm_indirect_params(hdr.ret_type, &param_tys)
                    .is_empty()
                {
                    return true;
                }
            }
        } else if line.starts_with("declare ") {
            if let Some(hdr) = parse_header_line(line) {
                let param_tys: Vec<&str> = hdr.params.iter().map(|p| p.ty).collect();
                if !types
                    .wasm_indirect_params(hdr.ret_type, &param_tys)
                    .is_empty()
                {
                    return true;
                }
            }
        } else if line.starts_with(' ')
            && line.contains("call ")
            && let Some(call) = traps::callable(line, false)
            && !call.name.starts_with("@llvm.")
            && let Some(parsed) = parse_call_line(line, &call)
        {
            let param_tys: Vec<&str> = parsed.args.iter().map(|a| a.ty).collect();
            if !types
                .wasm_indirect_params(parsed.ret_type, &param_tys)
                .is_empty()
            {
                return true;
            }
        }
    }
    false
}

/// Rewrites any WebAssembly function signature with more than 1,000 flattened scalar parameters so
/// aggregate parameters with more than 16 scalar leaves are passed by pointer (GC32).
/// Returns `ir` unchanged (without copying) when no signature exceeds the threshold.
pub(super) fn rewrite_wasm(ir: String, memory64: bool) -> String {
    let ptr_bytes = if memory64 { 8 } else { 4 };
    let mut types = TypeTable::from_ir(&ir, ptr_bytes);
    if !text_needs_wasm_rewrite(&ir, &mut types) {
        return ir;
    }

    let width = if memory64 { "i64" } else { "i32" };
    let mut output = String::with_capacity(ir.len() + ir.len() / 16);
    let mut used_memcpy = false;
    let mut used_memset = false;

    let mut lines = ir.split_inclusive('\n').peekable();
    while let Some(line) = lines.next() {
        if line.starts_with("declare ") {
            if let Some(rewritten) = rewrite_declare_line(line, &mut types) {
                output.push_str(&rewritten);
            } else {
                output.push_str(line);
            }
        } else if line.starts_with("define ") {
            let mut fn_lines = vec![line];
            for body_line in lines.by_ref() {
                fn_lines.push(body_line);
                if body_line.starts_with('}') {
                    break;
                }
            }
            rewrite_function(
                &fn_lines,
                &mut types,
                width,
                &mut used_memcpy,
                &mut used_memset,
                &mut output,
            );
        } else {
            output.push_str(line);
        }
    }

    if used_memcpy || used_memset {
        if !output.ends_with('\n') {
            output.push('\n');
        }
        if used_memcpy {
            let decl = format!(
                "declare void @llvm.memcpy.p0.p0.{width}(ptr noalias writeonly, ptr noalias readonly, {width}, i1 immarg)\n"
            );
            if !output.contains(&format!("@llvm.memcpy.p0.p0.{width}(")) {
                output.push_str(&decl);
            }
        }
        if used_memset {
            let decl = format!(
                "declare void @llvm.memset.p0.{width}(ptr writeonly, i8, {width}, i1 immarg)\n"
            );
            if !output.contains(&format!("@llvm.memset.p0.{width}(")) {
                output.push_str(&decl);
            }
        }
    }

    output
}

fn rewrite_declare_line(line: &str, types: &mut TypeTable<'_>) -> Option<String> {
    let hdr = parse_header_line(line)?;
    let param_tys: Vec<&str> = hdr.params.iter().map(|p| p.ty).collect();
    let indirect = types.wasm_indirect_params(hdr.ret_type, &param_tys);
    if indirect.is_empty() {
        return None;
    }
    let mut out = String::with_capacity(line.len());
    out.push_str(&line[..=hdr.open]);
    for (idx, param) in hdr.params.iter().enumerate() {
        if idx > 0 {
            out.push_str(", ");
        }
        if indirect[idx] {
            out.push_str("ptr");
        } else {
            out.push_str(param.raw);
        }
    }
    out.push_str(&line[hdr.close..]);
    Some(out)
}

fn rewrite_function(
    fn_lines: &[&str],
    types: &mut TypeTable<'_>,
    width: &str,
    used_memcpy: &mut bool,
    used_memset: &mut bool,
    output: &mut String,
) {
    let define = fn_lines[0];
    let Some(hdr) = parse_header_line(define) else {
        for l in fn_lines {
            output.push_str(l);
        }
        return;
    };
    let param_tys: Vec<&str> = hdr.params.iter().map(|p| p.ty).collect();
    let header_indirect = types.wasm_indirect_params(hdr.ret_type, &param_tys);

    // Quick check: does this function need header rewriting or any call rewriting?
    let mut has_call_rewrite = false;
    for &line in &fn_lines[1..] {
        if line.starts_with(' ')
            && line.contains("call ")
            && let Some(call) = traps::callable(line, false)
            && !call.name.starts_with("@llvm.")
            && let Some(parsed) = parse_call_line(line, &call)
        {
            let tys: Vec<&str> = parsed.args.iter().map(|a| a.ty).collect();
            if !types.wasm_indirect_params(parsed.ret_type, &tys).is_empty() {
                has_call_rewrite = true;
                break;
            }
        }
    }
    if header_indirect.is_empty() && !has_call_rewrite {
        for l in fn_lines {
            output.push_str(l);
        }
        return;
    }

    // Rewrite define header if needed and record caller-visible indirect param pointers.
    let mut own_indirect_params: BTreeMap<usize, (String, String)> = BTreeMap::new();
    let mut param_name_to_ptr: BTreeMap<String, (String, String)> = BTreeMap::new();
    if header_indirect.is_empty() {
        output.push_str(define);
    } else {
        output.push_str(&define[..=hdr.open]);
        for (idx, param) in hdr.params.iter().enumerate() {
            if idx > 0 {
                output.push_str(", ");
            }
            if header_indirect[idx] {
                let ptr_name = format!("%tz.wp.arg.{idx}");
                own_indirect_params.insert(idx, (param.ty.to_owned(), ptr_name.clone()));
                if let Some(orig_name) = param.name {
                    param_name_to_ptr.insert(
                        orig_name.to_owned(),
                        (param.ty.to_owned(), ptr_name.clone()),
                    );
                }
                let _ = write!(output, "ptr {ptr_name}");
            } else {
                output.push_str(param.raw);
            }
        }
        output.push_str(&define[hdr.close..]);
    }

    let body_lines = &fn_lines[1..];
    // Count SSA uses across all body lines (excluding LHS of `=`).
    let uses = count_ssa_uses(body_lines);

    // Check which indirect parameters can be forwarded directly via `memcpy` instead of loaded at
    // entry: when `should_memcpy(ty)` is true and the parameter's only use in the body is either:
    //   1. `store <ty> %param, ptr %dst ...` (replaced in-place with `memcpy(%dst, %ptr, sizeof)`),
    //   2. or passed directly as a rewritten argument to a call (handled at the call site).
    let mut single_store_forward: BTreeMap<usize, (String, String, String)> = BTreeMap::new();
    let mut elided_entry_loads: BTreeSet<String> = BTreeSet::new();
    for (orig_name, (ty, ptr_name)) in &param_name_to_ptr {
        if !types.should_memcpy(ty) {
            continue;
        }
        if uses.get(orig_name).copied().unwrap_or(0) != 1 {
            continue;
        }
        for (line_idx, &line) in body_lines.iter().enumerate() {
            if let Some(st) = parse_store_line(line)
                && st.ty == ty
                && st.val == orig_name
            {
                single_store_forward
                    .insert(line_idx, (ty.clone(), st.dst.to_owned(), ptr_name.clone()));
                elided_entry_loads.insert(orig_name.clone());
                break;
            }
        }
    }

    // Pre-scan call sites to identify pure-gap single-use `load` instructions that can be elided
    // into `memcpy` directly from the load's source pointer when `should_memcpy(ty)` is true.
    let mut elided_loads: BTreeSet<usize> = BTreeSet::new();
    let mut call_load_sources: BTreeMap<(usize, usize), String> = BTreeMap::new();
    // Map SSA name -> (line_idx, ty, src_ptr) for `load` lines.
    let mut load_defs: BTreeMap<&str, (usize, &str, &str)> = BTreeMap::new();
    for (idx, &line) in body_lines.iter().enumerate() {
        if let Some(ld) = parse_load_line(line) {
            load_defs.insert(ld.lhs, (idx, ld.ty, ld.src));
        }
        if line.starts_with(' ')
            && line.contains("call ")
            && let Some(call) = traps::callable(line, false)
            && !call.name.starts_with("@llvm.")
            && let Some(parsed) = parse_call_line(line, &call)
        {
            let tys: Vec<&str> = parsed.args.iter().map(|a| a.ty).collect();
            let indirect = types.wasm_indirect_params(parsed.ret_type, &tys);
            if indirect.is_empty() {
                continue;
            }
            for (arg_idx, arg) in parsed.args.iter().enumerate() {
                if !indirect[arg_idx] || !types.should_memcpy(arg.ty) {
                    continue;
                }
                if let Some(&(load_idx, load_ty, load_src)) = load_defs.get(arg.val)
                    && load_ty == arg.ty
                    && uses.get(arg.val).copied().unwrap_or(0) == 1
                    && is_pure_gap(body_lines, load_idx, idx)
                {
                    elided_loads.insert(load_idx);
                    call_load_sources.insert((idx, arg_idx), load_src.to_owned());
                } else if let Some((param_ty, ptr_name)) = param_name_to_ptr.get(arg.val)
                    && param_ty == arg.ty
                    && uses.get(arg.val).copied().unwrap_or(0) == 1
                {
                    // Single-use indirect param forwarded straight to a call.
                    elided_entry_loads.insert(arg.val.to_owned());
                    call_load_sources.insert((idx, arg_idx), ptr_name.clone());
                }
            }
        }
    }

    let mut next_id = 0usize;
    let mut fresh = |prefix: &str| {
        let name = format!("%tz.wp.{prefix}.{next_id}");
        next_id += 1;
        name
    };

    // Reusable entry-block allocas keyed by `(llvm_type, occurrence_within_single_call)`.
    let mut slot_map: BTreeMap<(String, usize), String> = BTreeMap::new();
    let mut entry_allocas = String::new();
    let mut get_slot = |ty: &str, occ: usize, fresh: &mut dyn FnMut(&str) -> String| -> String {
        let key = (ty.to_owned(), occ);
        if let Some(existing) = slot_map.get(&key) {
            return existing.clone();
        }
        let slot = fresh("slot");
        let _ = writeln!(entry_allocas, "  {slot} = alloca {ty}");
        slot_map.insert(key, slot.clone());
        slot
    };

    // Entry-block loads for indirect parameters that were not elided via single-use forwarding.
    let mut entry_loads = String::new();
    for (orig_name, (ty, ptr_name)) in &param_name_to_ptr {
        if !elided_entry_loads.contains(orig_name) {
            let _ = writeln!(entry_loads, "  {orig_name} = load {ty}, ptr {ptr_name}");
        }
    }

    let mut rewritten_body =
        String::with_capacity(body_lines.iter().map(|l| l.len()).sum::<usize>() + 256);

    for (line_idx, &line) in body_lines.iter().enumerate() {
        if elided_loads.contains(&line_idx) {
            continue;
        }
        if let Some((ty, dst, src_ptr)) = single_store_forward.get(&line_idx) {
            let dbg = trailing_dbg(line);
            emit_memcpy(
                ty,
                dst,
                src_ptr,
                width,
                &dbg,
                &mut fresh,
                &mut rewritten_body,
            );
            *used_memcpy = true;
            continue;
        }
        if line.starts_with(' ')
            && line.contains("call ")
            && let Some(call) = traps::callable(line, false)
            && !call.name.starts_with("@llvm.")
            && let Some(parsed) = parse_call_line(line, &call)
        {
            let tys: Vec<&str> = parsed.args.iter().map(|a| a.ty).collect();
            let indirect = types.wasm_indirect_params(parsed.ret_type, &tys);
            if !indirect.is_empty() {
                let dbg = trailing_dbg(line);
                let is_musttail = parsed.tail_marker == "musttail";
                let mut type_occ: BTreeMap<&str, usize> = BTreeMap::new();
                let mut new_args: Vec<String> = Vec::with_capacity(parsed.args.len());

                if is_musttail {
                    // `musttail` cannot pass a pointer to a local `alloca`. Reuse the caller's
                    // own incoming indirect parameter pointers (`own_indirect_params`), staging
                    // through a temporary slot if a memcpy source aliases another incoming param.
                    let mut staged_copies: Vec<(String, String, String)> = Vec::new();
                    let own_ptrs: BTreeSet<&str> = own_indirect_params
                        .values()
                        .map(|(_, p)| p.as_str())
                        .collect();
                    for (arg_idx, arg) in parsed.args.iter().enumerate() {
                        if !indirect[arg_idx] {
                            new_args.push(arg.raw.to_owned());
                            continue;
                        }
                        let (_, dst_ptr) = own_indirect_params
                            .get(&arg_idx)
                            .expect("guaranteed musttail callee matches caller parameter types");
                        if arg.val == "zeroinitializer" && types.should_memcpy(arg.ty) {
                            emit_memset_zero(
                                arg.ty,
                                dst_ptr,
                                width,
                                &dbg,
                                &mut fresh,
                                &mut rewritten_body,
                            );
                            *used_memset = true;
                        } else if let Some(src_ptr) = call_load_sources.get(&(line_idx, arg_idx)) {
                            if src_ptr == dst_ptr {
                                // Already in place.
                            } else if own_ptrs.contains(src_ptr.as_str()) {
                                let occ = *type_occ.entry(arg.ty).or_insert(0);
                                *type_occ.get_mut(arg.ty).unwrap() += 1;
                                let tmp = get_slot(arg.ty, occ, &mut fresh);
                                emit_memcpy(
                                    arg.ty,
                                    &tmp,
                                    src_ptr,
                                    width,
                                    &dbg,
                                    &mut fresh,
                                    &mut rewritten_body,
                                );
                                *used_memcpy = true;
                                staged_copies.push((arg.ty.to_owned(), dst_ptr.clone(), tmp));
                            } else {
                                emit_memcpy(
                                    arg.ty,
                                    dst_ptr,
                                    src_ptr,
                                    width,
                                    &dbg,
                                    &mut fresh,
                                    &mut rewritten_body,
                                );
                                *used_memcpy = true;
                            }
                        } else {
                            let _ = writeln!(
                                rewritten_body,
                                "  store {} {}, ptr {dst_ptr}{dbg}",
                                arg.ty, arg.val
                            );
                        }
                        new_args.push(format!("ptr {dst_ptr}"));
                    }
                    for (ty, dst_ptr, tmp) in staged_copies {
                        emit_memcpy(
                            &ty,
                            &dst_ptr,
                            &tmp,
                            width,
                            &dbg,
                            &mut fresh,
                            &mut rewritten_body,
                        );
                    }
                } else {
                    for (arg_idx, arg) in parsed.args.iter().enumerate() {
                        if !indirect[arg_idx] {
                            new_args.push(arg.raw.to_owned());
                            continue;
                        }
                        let occ = *type_occ.entry(arg.ty).or_insert(0);
                        *type_occ.get_mut(arg.ty).unwrap() += 1;
                        let slot = get_slot(arg.ty, occ, &mut fresh);
                        if arg.val == "zeroinitializer" && types.should_memcpy(arg.ty) {
                            emit_memset_zero(
                                arg.ty,
                                &slot,
                                width,
                                &dbg,
                                &mut fresh,
                                &mut rewritten_body,
                            );
                            *used_memset = true;
                        } else if let Some(src_ptr) = call_load_sources.get(&(line_idx, arg_idx)) {
                            emit_memcpy(
                                arg.ty,
                                &slot,
                                src_ptr,
                                width,
                                &dbg,
                                &mut fresh,
                                &mut rewritten_body,
                            );
                            *used_memcpy = true;
                        } else {
                            let _ = writeln!(
                                rewritten_body,
                                "  store {} {}, ptr {slot}{dbg}",
                                arg.ty, arg.val
                            );
                        }
                        new_args.push(format!("ptr {slot}"));
                    }
                }

                // Emit the rewritten call instruction. Non-musttail `tail call` drops `tail`
                // because it now passes pointers to local stack allocas.
                let prefix = if parsed.tail_marker == "tail" {
                    let call_kw = parsed.call_kw;
                    let before = &line[..call_kw];
                    let stripped = before.strip_suffix("tail ").unwrap_or(before);
                    format!("{stripped}{}", &line[call_kw..=call.open])
                } else {
                    line[..=call.open].to_owned()
                };
                rewritten_body.push_str(&prefix);
                rewritten_body.push_str(&new_args.join(", "));
                rewritten_body.push_str(&line[call.close..]);
                continue;
            }
        }
        rewritten_body.push_str(line);
    }

    // Splice `entry_allocas` right at the start of the entry block (so all static allocas stay
    // grouped for SROA and `with_stack_checks`), and `entry_loads` immediately after existing
    // leading static allocas in the entry block.
    splice_entry_prologue(&rewritten_body, &entry_allocas, &entry_loads, output);
}

fn splice_entry_prologue(body: &str, allocas: &str, loads: &str, output: &mut String) {
    if allocas.is_empty() && loads.is_empty() {
        output.push_str(body);
        return;
    }
    let mut offset = 0usize;
    let mut lines = body.split_inclusive('\n').peekable();
    // Copy entry label if present.
    if let Some(&first) = lines.peek()
        && !first.starts_with(char::is_whitespace)
        && first.trim_end().ends_with(':')
    {
        output.push_str(first);
        offset += first.len();
        lines.next();
    }
    output.push_str(allocas);
    // Keep existing leading static `alloca` lines grouped ahead of `entry_loads`.
    if !loads.is_empty() {
        while let Some(&line) = lines.peek() {
            let trimmed = line.trim_start();
            if trimmed.starts_with('%') && trimmed.contains(" = alloca ") {
                output.push_str(line);
                offset += line.len();
                lines.next();
            } else {
                break;
            }
        }
        output.push_str(loads);
    }
    output.push_str(&body[offset..]);
}

fn emit_memcpy(
    ty: &str,
    dst: &str,
    src: &str,
    width: &str,
    dbg: &str,
    fresh: &mut dyn FnMut(&str) -> String,
    out: &mut String,
) {
    let gep = fresh("gep");
    let sz = fresh("sz");
    let _ = writeln!(out, "  {gep} = getelementptr {ty}, ptr null, i32 1");
    let _ = writeln!(out, "  {sz} = ptrtoint ptr {gep} to {width}");
    let _ = writeln!(
        out,
        "  call void @llvm.memcpy.p0.p0.{width}(ptr {dst}, ptr {src}, {width} {sz}, i1 false){dbg}"
    );
}

fn emit_memset_zero(
    ty: &str,
    dst: &str,
    width: &str,
    dbg: &str,
    fresh: &mut dyn FnMut(&str) -> String,
    out: &mut String,
) {
    let gep = fresh("gep");
    let sz = fresh("sz");
    let _ = writeln!(out, "  {gep} = getelementptr {ty}, ptr null, i32 1");
    let _ = writeln!(out, "  {sz} = ptrtoint ptr {gep} to {width}");
    let _ = writeln!(
        out,
        "  call void @llvm.memset.p0.{width}(ptr {dst}, i8 0, {width} {sz}, i1 false){dbg}"
    );
}

fn trailing_dbg(line: &str) -> String {
    let trimmed = line.trim_end_matches(['\r', '\n']);
    if let Some((_, dbg)) = trimmed.rsplit_once(", !dbg !") {
        format!(", !dbg !{dbg}")
    } else {
        String::new()
    }
}

fn is_pure_gap(body_lines: &[&str], load_idx: usize, call_idx: usize) -> bool {
    for &line in &body_lines[load_idx + 1..call_idx] {
        if !line.starts_with(char::is_whitespace) {
            // Basic block label or closing brace.
            return false;
        }
        let trimmed = line.trim_start();
        if trimmed.is_empty() || trimmed.starts_with(';') {
            continue;
        }
        let Some((_, rhs)) = trimmed.split_once(" = ") else {
            return false;
        };
        let op = rhs.split_whitespace().next().unwrap_or_default();
        if !matches!(
            op,
            "load"
                | "extractvalue"
                | "insertvalue"
                | "getelementptr"
                | "bitcast"
                | "inttoptr"
                | "ptrtoint"
                | "zext"
                | "sext"
                | "trunc"
                | "add"
                | "sub"
                | "mul"
                | "icmp"
                | "fcmp"
                | "select"
                | "and"
                | "or"
                | "xor"
                | "shl"
                | "lshr"
                | "ashr"
                | "phi"
        ) {
            return false;
        }
    }
    true
}

fn count_ssa_uses(body_lines: &[&str]) -> BTreeMap<String, usize> {
    let mut uses = BTreeMap::new();
    for &line in body_lines {
        let trimmed = line.trim_start();
        if trimmed.is_empty() || trimmed.starts_with(';') {
            continue;
        }
        let rhs = trimmed.split_once(" = ").map_or(trimmed, |(_, r)| r);
        let bytes = rhs.as_bytes();
        let mut i = 0;
        while i < bytes.len() {
            if bytes[i] == b'%' {
                let start = i;
                i += 1;
                if bytes.get(i) == Some(&b'"') {
                    i += 1;
                    while i < bytes.len() && bytes[i] != b'"' {
                        i += 1;
                    }
                    if i < bytes.len() {
                        i += 1;
                    }
                } else {
                    while i < bytes.len()
                        && (bytes[i].is_ascii_alphanumeric()
                            || matches!(bytes[i], b'.' | b'_' | b'$' | b'-'))
                    {
                        i += 1;
                    }
                }
                let token = &rhs[start..i];
                *uses.entry(token.to_owned()).or_insert(0) += 1;
            } else {
                i += 1;
            }
        }
    }
    uses
}

struct ParsedParam<'a> {
    raw: &'a str,
    ty: &'a str,
    name: Option<&'a str>,
}

struct ParsedHeader<'a> {
    ret_type: &'a str,
    open: usize,
    close: usize,
    params: Vec<ParsedParam<'a>>,
}

struct ParsedArg<'a> {
    raw: &'a str,
    ty: &'a str,
    val: &'a str,
}

struct ParsedCall<'a> {
    call_kw: usize,
    tail_marker: &'a str,
    ret_type: &'a str,
    args: Vec<ParsedArg<'a>>,
}

struct ParsedLoad<'a> {
    lhs: &'a str,
    ty: &'a str,
    src: &'a str,
}

struct ParsedStore<'a> {
    ty: &'a str,
    val: &'a str,
    dst: &'a str,
}

fn parse_load_line(line: &str) -> Option<ParsedLoad<'_>> {
    let trimmed = line.trim();
    let (lhs, rhs) = trimmed.split_once(" = load ")?;
    let rhs = rhs.strip_prefix("volatile ").unwrap_or(rhs);
    if rhs.starts_with("atomic ") {
        return None;
    }
    let (ty, rest) = parse_llvm_type(rhs)?;
    let rest = rest.strip_prefix(',')?.trim_start();
    let rest = rest.strip_prefix("ptr ")?;
    let src = rest
        .split(|c: char| c == ',' || c.is_ascii_whitespace())
        .next()?;
    if src.is_empty() {
        return None;
    }
    Some(ParsedLoad {
        lhs: lhs.trim(),
        ty,
        src,
    })
}

fn parse_store_line(line: &str) -> Option<ParsedStore<'_>> {
    let trimmed = line.trim();
    let rhs = trimmed.strip_prefix("store ")?;
    let rhs = rhs.strip_prefix("volatile ").unwrap_or(rhs);
    if rhs.starts_with("atomic ") {
        return None;
    }
    let (ty, rest) = parse_llvm_type(rhs)?;
    let comma = find_top_level_comma(rest)?;
    let val = rest[..comma].trim();
    let after = rest[comma + 1..].trim_start();
    let after = after.strip_prefix("ptr ")?;
    let dst = after
        .split(|c: char| c == ',' || c.is_ascii_whitespace())
        .next()?;
    if val.is_empty() || dst.is_empty() {
        return None;
    }
    Some(ParsedStore { ty, val, dst })
}

fn find_top_level_comma(text: &str) -> Option<usize> {
    let bytes = text.as_bytes();
    let mut paren = 0usize;
    let mut brace = 0usize;
    let mut bracket = 0usize;
    let mut angle = 0usize;
    let mut i = 0usize;
    while i < bytes.len() {
        match bytes[i] {
            b'"' => {
                i += 1;
                while i < bytes.len() && bytes[i] != b'"' {
                    if bytes[i] == b'\\' {
                        i += 1;
                    }
                    i += 1;
                }
            }
            b'(' => paren += 1,
            b')' => paren = paren.saturating_sub(1),
            b'{' => brace += 1,
            b'}' => brace = brace.saturating_sub(1),
            b'[' => bracket += 1,
            b']' => bracket = bracket.saturating_sub(1),
            b'<' => angle += 1,
            b'>' => angle = angle.saturating_sub(1),
            b',' if paren == 0 && brace == 0 && bracket == 0 && angle == 0 => return Some(i),
            _ => {}
        }
        i += 1;
    }
    None
}

fn strip_header_prefixes(mut text: &str) -> &str {
    loop {
        text = text.trim_start();
        let word_end = text
            .find(|c: char| c.is_ascii_whitespace() || c == '(')
            .unwrap_or(text.len());
        let word = &text[..word_end];
        if text.as_bytes().get(word_end) == Some(&b'(')
            && matches!(
                word,
                "dereferenceable" | "dereferenceable_or_null" | "align" | "range"
            )
        {
            if let Some(after) = skip_balanced_parens(&text[word_end..]) {
                text = after;
                continue;
            }
            break;
        }
        if matches!(
            word,
            "define"
                | "declare"
                | "private"
                | "internal"
                | "available_externally"
                | "linkonce"
                | "weak"
                | "common"
                | "appending"
                | "extern_weak"
                | "linkonce_odr"
                | "weak_odr"
                | "external"
                | "dso_local"
                | "dso_preemptable"
                | "default"
                | "hidden"
                | "protected"
                | "dllimport"
                | "dllexport"
                | "ccc"
                | "fastcc"
                | "coldcc"
                | "webkit_jscc"
                | "anyregcc"
                | "preserve_mostcc"
                | "preserve_allcc"
                | "cxx_fast_tlscc"
                | "swiftcc"
                | "tailcc"
                | "cfguard_checkcc"
                | "ghccc"
                | "x86_stdcallcc"
                | "x86_fastcallcc"
                | "x86_thiscallcc"
                | "win64cc"
                | "aarch64_vector_pcs"
                | "zeroext"
                | "signext"
                | "inreg"
                | "noalias"
                | "nonnull"
                | "noundef"
        ) {
            text = &text[word_end..];
            continue;
        }
        if word == "cc" {
            let after_cc = text[word_end..].trim_start();
            let digits = after_cc.bytes().take_while(u8::is_ascii_digit).count();
            if digits > 0 {
                text = &after_cc[digits..];
                continue;
            }
        }
        break;
    }
    text.trim()
}

fn skip_balanced_parens(text: &str) -> Option<&str> {
    let bytes = text.as_bytes();
    if bytes.first() != Some(&b'(') {
        return None;
    }
    let mut depth = 0usize;
    for (idx, &b) in bytes.iter().enumerate() {
        match b {
            b'(' => depth += 1,
            b')' => {
                depth -= 1;
                if depth == 0 {
                    return Some(&text[idx + 1..]);
                }
            }
            _ => {}
        }
    }
    None
}

fn parse_header_line(line: &str) -> Option<ParsedHeader<'_>> {
    let call = traps::callable(line, true)?;
    let at = call.name.as_ptr() as usize - line.as_ptr() as usize;
    let ret_type = strip_header_prefixes(&line[..at]);
    if ret_type.is_empty() {
        return None;
    }
    let raw_params = split_top_level(&line[call.open + 1..call.close])?;
    let mut params = Vec::with_capacity(raw_params.len());
    for raw in raw_params {
        if raw == "..." {
            return None;
        }
        let (ty, rest) = parse_llvm_type(raw)?;
        let (_, tail) = split_param_attrs_and_tail(rest)?;
        let name = if tail.starts_with('%') {
            Some(tail)
        } else {
            None
        };
        params.push(ParsedParam { raw, ty, name });
    }
    Some(ParsedHeader {
        ret_type,
        open: call.open,
        close: call.close,
        params,
    })
}

fn parse_call_line<'a>(line: &'a str, call: &traps::Callable<'a>) -> Option<ParsedCall<'a>> {
    let at = call.name.as_ptr() as usize - line.as_ptr() as usize;
    let call_kw = line[..at].rfind("call ")?;
    let before = line[..call_kw].trim();
    let tail_marker = match before.split_once('=') {
        Some((_, rest)) => rest.trim(),
        None => before,
    };
    if !matches!(tail_marker, "" | "tail" | "musttail" | "notail") {
        return None;
    }
    let ret_type = strip_header_prefixes(&line[call_kw + 5..at]);
    if ret_type.is_empty() {
        return None;
    }
    let raw_args = split_top_level(&line[call.open + 1..call.close])?;
    let mut args = Vec::with_capacity(raw_args.len());
    for raw in raw_args {
        let (ty, rest) = parse_llvm_type(raw)?;
        let (_, val) = split_param_attrs_and_tail(rest)?;
        if val.is_empty() {
            return None;
        }
        args.push(ParsedArg { raw, ty, val });
    }
    Some(ParsedCall {
        call_kw,
        tail_marker,
        ret_type,
        args,
    })
}

fn parse_llvm_type(text: &str) -> Option<(&str, &str)> {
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

fn split_top_level(text: &str) -> Option<Vec<&str>> {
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

fn split_param_attrs_and_tail(rest: &str) -> Option<(&str, &str)> {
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
            let after = skip_balanced_parens(&slice[token_len..])?;
            cursor = rest.len() - after.len();
            while bytes.get(cursor).is_some_and(u8::is_ascii_whitespace) {
                cursor += 1;
            }
        } else if word == "align" {
            let after_word = slice[token_len..].trim_start();
            let digits = after_word.bytes().take_while(u8::is_ascii_digit).count();
            if digits == 0 {
                return None;
            }
            cursor += slice.len() - after_word.len() + digits;
            while bytes.get(cursor).is_some_and(u8::is_ascii_whitespace) {
                cursor += 1;
            }
        } else if matches!(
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
        ) {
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wasm_threshold_boundary_1000_unchanged_1001_rewritten() {
        // 998 + ptr + i1 = 1000 scalar params -> unchanged
        let ir_1000 = "\
define internal i64 @tz.apply.f([998 x i8] %arg, ptr %env, i1 %borrow) {
entry:
  ret i64 0
}
";
        assert_eq!(rewrite_wasm(ir_1000.to_owned(), false), ir_1000);

        // 999 + ptr + i1 = 1001 scalar params -> rewritten
        let ir_1001 = "\
define internal i64 @tz.apply.f([999 x i8] %arg, ptr %env, i1 %borrow) {
entry:
  ret i64 0
}
";
        let out = rewrite_wasm(ir_1001.to_owned(), false);
        assert!(
            out.contains("define internal i64 @tz.apply.f(ptr %tz.wp.arg.0, ptr %env, i1 %borrow)")
        );
        assert!(out.contains("%arg = load [999 x i8], ptr %tz.wp.arg.0"));

        // 998 + ptr + i1 = 1000 params, PLUS 2-scalar aggregate return (+1 hidden sret) = 1001 -> rewritten
        let ir_agg_ret = "\
define internal { i64, i64 } @tz.apply.g([998 x i8] %arg, ptr %env, i1 %borrow) {
entry:
  ret { i64, i64 } zeroinitializer
}
";
        let out_ret = rewrite_wasm(ir_agg_ret.to_owned(), false);
        assert!(out_ret.contains(
            "define internal { i64, i64 } @tz.apply.g(ptr %tz.wp.arg.0, ptr %env, i1 %borrow)"
        ));
    }

    #[test]
    fn rewrites_large_memcpy_and_reuses_slots_across_calls() {
        let ir = "\
define internal i64 @tz.apply.big([20000 x i8] %arg, ptr %env, i1 %borrow) {
entry:
  %slot = alloca [20000 x i8], align 1
  store [20000 x i8] %arg, ptr %slot
  ret i64 1
}
define internal i64 @caller(ptr %f, ptr %p1, ptr %p2, ptr %env) {
entry:
  %v1 = load [20000 x i8], ptr %p1
  %r1 = call i64 %f([20000 x i8] %v1, ptr %env, i1 true)
  %v2 = load [20000 x i8], ptr %p2
  %r2 = call i64 %f([20000 x i8] %v2, ptr %env, i1 true)
  %sum = add i64 %r1, %r2
  ret i64 %sum
}
";
        let out = rewrite_wasm(ir.to_owned(), false);
        // No first-class aggregate loads or stores of `[20000 x i8]` remain.
        assert!(!out.contains("load [20000 x i8]"), "{out}");
        assert!(!out.contains("store [20000 x i8]"), "{out}");
        assert!(out.contains("@llvm.memcpy.p0.p0.i32"), "{out}");
        // Both calls in @caller reuse the single entry alloca slot.
        let caller_body = out.split("define internal i64 @caller").nth(1).unwrap();
        assert_eq!(
            caller_body.matches("alloca [20000 x i8]").count(),
            1,
            "{out}"
        );
    }

    #[test]
    fn rewrites_musttail_without_local_alloca() {
        let ir = "\
%Maybe500 = type { i8, [500 x i8] }
define internal fastcc i64 @ping(%Maybe500 %a, %Maybe500 %b, i64 %n) {
entry:
  %r = musttail call fastcc i64 @pong(%Maybe500 %b, %Maybe500 %a, i64 %n)
  ret i64 %r
}
define internal fastcc i64 @pong(%Maybe500 %a, %Maybe500 %b, i64 %n) {
entry:
  %r = musttail call fastcc i64 @ping(%Maybe500 %b, %Maybe500 %a, i64 %n)
  ret i64 %r
}
";
        let out = rewrite_wasm(ir.to_owned(), false);
        assert!(
            out.contains(
                "define internal fastcc i64 @ping(ptr %tz.wp.arg.0, ptr %tz.wp.arg.1, i64 %n)"
            ),
            "{out}"
        );
        assert!(
            out.contains(
                "musttail call fastcc i64 @pong(ptr %tz.wp.arg.0, ptr %tz.wp.arg.1, i64 %n)"
            ),
            "{out}"
        );
        assert!(!out.contains("alloca %Maybe500"), "{out}");
    }
}
