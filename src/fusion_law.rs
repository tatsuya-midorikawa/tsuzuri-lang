//! PR71 Phase 2: Single-law producer-consumer stream fusion on typed AST.
//!
//! Eliminates intermediate collections when a producer `P` is consumed by a single matching loop
//! or comprehension `C` in the same function:
//! - `P1` (builder): `let mut b = Vec.with_cap n` (bounded) or `Vec.empty()` (growing), used only
//!   via `Vec.__push_within` (bounded) or `Vec.push_mut` / `Vec.__push_mut` (growing), finished by
//!   `Vec.to_array`, `Vec.__into_array`, `Array.to_list (Vec.to_array|Vec.__into_array)`, or `b`.
//! - `P2` (comprehension): `NewArray(n, init)` or `NewList(n, init)`.
//! - `C1`: `for x in t do K` (`TypedExprKind::ForEach`).
//! - `C2`: `for i in 0 ..< t.length do K` (`ForRange`) where `t` is used only as `t[i]`.
//! - `C3`: `new [U](t.length, \i -> e)` where `t` is used only as `t[i]`.
//! - View (PS04): code that reads a `P2` result only by position (`t.length`, `t[k]`, the copy
//!   of `t[a ..< b]`), where each read computes its elements and `t` has no storage.
//!
//! A `P2` that only traps also fuses with a `C1` / `C2` that leaves early: every exit first runs
//! the elements it skips (the residual loop), so each trap of `P` stays where it was (PS04).
//!
//! Side conditions E1-E7 (single use, non-drop element type, `FUSION_FORBIDDEN_FOLD` /
//! `FUSION_FORBIDDEN_MAP`, early-exit safety, write/read disjointness, and WASM limited-heap
//! preservation via `Builtin::WasmHeapFits`) are enforced before rewriting. No std function names
//! are matched: producers and consumers are recognized solely by builtin enums and AST shapes.

use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::rc::Rc;

use crate::check::effects::{
    Effect, EffectSet, FUSION_FORBIDDEN_FOLD, FUSION_FORBIDDEN_MAP, FUSION_FORBIDDEN_NO_TRAP_PURE,
    FUSION_FORBIDDEN_RESIDUAL, FUSION_FORBIDDEN_SILENT_CONSUMER, FusionEffects,
};
use crate::check::{
    Builtin, BuiltinInstance, CheckedFunction, CheckedModule, FunctionRef, Local, ModuleOrigin,
    Type, TypeContext, TypedExpr, TypedExprKind, TypedForRange,
};
use crate::diagnostic::Span;
use crate::optimization_report::{self, Budget, FusionCheck, FusionTrace};
use crate::syntax::{BinaryOp, InlineHint, Provenance, UnaryOp};

use super::{call_specialization, ce_inline, escape, simplify, traps};
use crate::inlined::{Inlined, Origin};

const MAX_FORWARD_DEPTH: usize = 3;
const DUPLICATE_BODY_NODES: usize = 64;
const MAX_PASSES_PER_FN: usize = 8;

// PB59: test-only per-thread counter of block bindings visited during fusion and simplification.
// Compiled away to a no-op outside `#[cfg(test)]` so production code paths add zero branches.
#[cfg(test)]
thread_local! {
    static BINDING_VISITS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

#[cfg(test)]
#[inline(always)]
pub(crate) fn count_binding_visit(n: usize) {
    BINDING_VISITS.with(|cell| cell.set(cell.get().saturating_add(n)));
}

#[cfg(not(test))]
#[inline(always)]
pub(crate) fn count_binding_visit(_n: usize) {}

#[cfg(test)]
pub(crate) fn take_binding_visits() -> usize {
    BINDING_VISITS.with(|cell| cell.replace(0))
}

type Binding = (Local, TypedExpr);
type IndexFnBody = (Local, TypedExpr, Vec<Binding>, DropTiming);

struct InstantiatedCallback {
    params: Vec<Local>,
    body: TypedExpr,
    cap_bindings: Vec<Binding>,
    /// Drop timing of captures aliased directly to an enclosing local instead of moving them into
    /// a fresh binding (PS29), so E4 preserves the exact timing of the moved capture.
    aliased_drop_timing: DropTiming,
}
type IndexedBindings = HashMap<usize, usize>;

/// PR91 / PB59: scoped alias map chain avoiding O(N) cloning of outer alias tables on every nested
/// block or fusion step.
#[derive(Clone)]
enum AliasVal<'a> {
    Borrowed(&'a TypedExpr),
    Owned(Rc<TypedExpr>),
}

impl AliasVal<'_> {
    fn as_expr(&self) -> &TypedExpr {
        match self {
            AliasVal::Borrowed(e) => e,
            AliasVal::Owned(rc) => rc.as_ref(),
        }
    }
}

struct AliasEnv<'a> {
    parent: Option<&'a AliasEnv<'a>>,
    local: BTreeMap<usize, AliasVal<'a>>,
    /// Indexed block bindings (`id -> position`) backed by `bindings` visible strictly before `limit`.
    prefix: Option<(&'a IndexedBindings, &'a [Binding], usize)>,
}

impl<'a> AliasEnv<'a> {
    fn empty() -> AliasEnv<'static> {
        AliasEnv {
            parent: None,
            local: BTreeMap::new(),
            prefix: None,
        }
    }

    fn child<'b>(&'b self) -> AliasEnv<'b> {
        AliasEnv {
            parent: Some(self),
            local: BTreeMap::new(),
            prefix: None,
        }
    }

    fn with_prefix<'b>(
        &'b self,
        map: &'b IndexedBindings,
        bindings: &'b [Binding],
        limit: usize,
    ) -> AliasEnv<'b> {
        AliasEnv {
            parent: Some(self),
            local: BTreeMap::new(),
            prefix: Some((map, bindings, limit)),
        }
    }

    fn insert_borrowed(&mut self, id: usize, expr: &'a TypedExpr) {
        self.local.insert(id, AliasVal::Borrowed(expr));
    }

    fn insert_owned(&mut self, id: usize, expr: TypedExpr) {
        self.local.insert(id, AliasVal::Owned(Rc::new(expr)));
    }

    fn get(&self, id: usize) -> Option<&TypedExpr> {
        let mut cur = Some(self);
        while let Some(env) = cur {
            if let Some(val) = env.local.get(&id) {
                return Some(val.as_expr());
            }
            if let Some((map, bindings, limit)) = env.prefix
                && let Some(&pos) = map.get(&id)
                && pos < limit
            {
                return Some(&bindings[pos].1);
            }
            cur = env.parent;
        }
        None
    }

    fn collect_refs<'b>(&'b self, out: &mut BTreeMap<usize, &'b TypedExpr>) {
        if let Some(parent) = self.parent {
            parent.collect_refs(out);
        }
        if let Some((map, bindings, limit)) = self.prefix {
            for (&id, &pos) in map {
                if pos < limit {
                    out.insert(id, &bindings[pos].1);
                }
            }
        }
        for (&id, val) in &self.local {
            out.insert(id, val.as_expr());
        }
    }

    fn to_refs(&self) -> BTreeMap<usize, &TypedExpr> {
        let mut out = BTreeMap::new();
        self.collect_refs(&mut out);
        out
    }

    /// PB59: collects only the alias entries reachable from `roots` (closure/container aliases to
    /// arbitrary depth; non-function value aliases up to `is_safe_heap_fits_count`'s depth 8),
    /// avoiding O(N) `BTreeMap` copies of unrelated outer bindings on every fusion step.
    fn collect_reachable_refs<'b>(
        &'b self,
        roots: &[&TypedExpr],
        types: &TypeContext<'_>,
        out: &mut BTreeMap<usize, &'b TypedExpr>,
    ) {
        let mut queue: Vec<(usize, usize)> = Vec::new();
        let mut root_locals = BTreeSet::new();
        for root in roots {
            collect_locals(root, &mut root_locals);
        }
        for id in root_locals {
            queue.push((id, 0));
        }
        let mut seen_depth: HashMap<usize, usize> = HashMap::new();
        while let Some((id, depth)) = queue.pop() {
            if seen_depth.get(&id).is_some_and(|&d| d <= depth) {
                continue;
            }
            seen_depth.insert(id, depth);
            let Some(init) = self.get(id) else {
                continue;
            };
            out.insert(id, init);
            let reaches_fn = types.reaches(&init.ty, |t| {
                matches!(t, Type::Function(..) | Type::Once(..))
            });
            if !reaches_fn && depth >= 8 {
                continue;
            }
            let next_depth = if reaches_fn { depth } else { depth + 1 };
            let mut next = BTreeSet::new();
            collect_locals(init, &mut next);
            for nid in next {
                if !seen_depth.get(&nid).is_some_and(|&d| d <= next_depth) {
                    queue.push((nid, next_depth));
                }
            }
        }
    }
}

/// PB59: single-pass per-block summary table of local mentions, declarations, and trivial/slice
/// aliases so consumer lookup and alias checks run in O(uses of `t`) instead of scanning the
/// entire block suffix per binding.
struct BlockUseIndex {
    /// For each local id, sorted `(binding_idx, mention_count)` entries for `bindings[idx].1`.
    uses: HashMap<usize, Vec<(usize, usize)>>,
    /// Mention counts of locals in the block's `result` expression.
    result_uses: HashMap<usize, usize>,
    /// Number of declarations of each local id in `bindings`.
    decl_counts: HashMap<usize, usize>,
    /// For each target id `t`, sorted binding indices `i` where `bindings[i]` is an immutable
    /// trivial alias (`let y = t` or `let y = ref t`).
    trivial_aliases: HashMap<usize, Vec<usize>>,
    /// For each target id `t`, sorted binding indices `i` where `bindings[i]` is an immutable
    /// slice borrow of `t` (`let s = ref t[a ..< b]`).
    slice_aliases: HashMap<usize, Vec<usize>>,
}

fn count_all_locals(expr: &TypedExpr, out: &mut HashMap<usize, usize>) {
    if let TypedExprKind::Local(id) = expr.kind {
        *out.entry(id).or_insert(0) += 1;
        return;
    }
    let _ = expr.try_for_each_child(&mut |child| {
        count_all_locals(child, out);
        Ok(())
    });
}

impl BlockUseIndex {
    fn build(bindings: &[Binding], result: &TypedExpr, fn_mutated: &BTreeSet<usize>) -> Self {
        let mut index = Self {
            uses: HashMap::with_capacity(bindings.len()),
            result_uses: HashMap::new(),
            decl_counts: HashMap::with_capacity(bindings.len()),
            trivial_aliases: HashMap::new(),
            slice_aliases: HashMap::new(),
        };
        let mut scratch = HashMap::new();
        for (i, (local, init)) in bindings.iter().enumerate() {
            count_binding_visit(1);
            index.index_binding(i, local, init, fn_mutated, &mut scratch);
        }
        count_all_locals(result, &mut index.result_uses);
        index
    }

    fn index_binding(
        &mut self,
        i: usize,
        local: &Local,
        init: &TypedExpr,
        fn_mutated: &BTreeSet<usize>,
        scratch: &mut HashMap<usize, usize>,
    ) {
        *self.decl_counts.entry(local.id).or_insert(0) += 1;
        scratch.clear();
        count_all_locals(init, scratch);
        for (&id, &count) in scratch.iter() {
            self.uses.entry(id).or_default().push((i, count));
        }
        if !local.mutable && !fn_mutated.contains(&local.id) {
            if is_trivial_local_or_shared_ref(init, fn_mutated)
                && let TypedExprKind::Local(target) = peel_shared_ref(init).kind
            {
                self.trivial_aliases.entry(target).or_default().push(i);
            }
            if let TypedExprKind::Slice { value, .. } = &init.kind
                && let TypedExprKind::Local(target) = peel_shared_ref(value).kind
            {
                self.slice_aliases.entry(target).or_default().push(i);
            }
        }
    }

    fn replace_suffix(
        &mut self,
        start_idx: usize,
        old_tail: &[Binding],
        new_tail: &[Binding],
        new_result: &TypedExpr,
        fn_mutated: &BTreeSet<usize>,
    ) {
        let mut scratch = HashMap::new();
        for (local, init) in old_tail {
            if let Some(c) = self.decl_counts.get_mut(&local.id) {
                *c = c.saturating_sub(1);
            }
            scratch.clear();
            count_all_locals(init, &mut scratch);
            for &id in scratch.keys() {
                if let Some(vec) = self.uses.get_mut(&id) {
                    while vec.last().is_some_and(|&(idx, _)| idx >= start_idx) {
                        vec.pop();
                    }
                }
            }
            if !local.mutable && !fn_mutated.contains(&local.id) {
                if is_trivial_local_or_shared_ref(init, fn_mutated)
                    && let TypedExprKind::Local(target) = peel_shared_ref(init).kind
                    && let Some(vec) = self.trivial_aliases.get_mut(&target)
                {
                    while vec.last().is_some_and(|&idx| idx >= start_idx) {
                        vec.pop();
                    }
                }
                if let TypedExprKind::Slice { value, .. } = &init.kind
                    && let TypedExprKind::Local(target) = peel_shared_ref(value).kind
                    && let Some(vec) = self.slice_aliases.get_mut(&target)
                {
                    while vec.last().is_some_and(|&idx| idx >= start_idx) {
                        vec.pop();
                    }
                }
            }
        }
        for (rel, (local, init)) in new_tail.iter().enumerate() {
            self.index_binding(start_idx + rel, local, init, fn_mutated, &mut scratch);
        }
        self.result_uses.clear();
        count_all_locals(new_result, &mut self.result_uses);
    }

    fn is_used_after(&self, id: usize, pos: usize) -> bool {
        self.result_uses.contains_key(&id)
            || self
                .uses
                .get(&id)
                .is_some_and(|v| v.last().is_some_and(|&(idx, _)| idx > pos))
    }

    fn has_trivial_alias_after(&self, id: usize, pos: usize) -> bool {
        self.trivial_aliases
            .get(&id)
            .is_some_and(|v| v.last().is_some_and(|&idx| idx > pos))
    }

    fn has_slice_alias_after(&self, id: usize, pos: usize) -> bool {
        self.slice_aliases
            .get(&id)
            .is_some_and(|v| v.last().is_some_and(|&idx| idx > pos))
    }

    fn has_decl_after(&self, id: usize) -> bool {
        self.decl_counts.get(&id).copied().unwrap_or(0) > 1
    }

    fn uses_after(&self, id: usize, pos: usize) -> &[(usize, usize)] {
        let Some(vec) = self.uses.get(&id) else {
            return &[];
        };
        let start = vec.partition_point(|&(idx, _)| idx <= pos);
        &vec[start..]
    }

    fn result_mentions(&self, id: usize) -> usize {
        self.result_uses.get(&id).copied().unwrap_or(0)
    }

    fn total_mentions_after(&self, id: usize, pos: usize) -> usize {
        self.uses_after(id, pos)
            .iter()
            .map(|&(_, count)| count)
            .sum::<usize>()
            + self.result_mentions(id)
    }
}

/// Runs single-law fusion across all eligible functions in `module`: the module, and the functions
/// whose bodies the run fused, in id order (PB58: a size build keeps the passes' result for those).
/// Returns `Cow::Borrowed(module)` without computing `FusionEffects` when no candidate is found.
pub(super) fn run(
    module: &CheckedModule,
    options: simplify::Options,
) -> (Cow<'_, CheckedModule>, Vec<usize>) {
    if module.functions.is_empty() {
        return (Cow::Borrowed(module), Vec::new());
    }
    let mut recursive: Option<Vec<bool>> = None;
    let mut effects: Option<FusionEffects> = None;
    let mut next_local: Option<usize> = None;
    let mut inlined: Option<Inlined> = None;
    let mut new_bodies: Vec<Option<TypedExpr>> = Vec::with_capacity(module.functions.len());
    let mut fused = Vec::new();

    for id in 0..module.functions.len() {
        let func = &module.functions[id];
        if !has_fusion_candidate(func, module) {
            new_bodies.push(None);
            continue;
        }
        let rec = recursive.get_or_insert_with(|| escape::recursive_functions(module));
        let next_id = next_local
            .get_or_insert_with(|| ce_inline::max_local_id_in_module(module).saturating_add(1));
        let mut fn_local_types = BTreeMap::new();
        for p in &func.parameters {
            fn_local_types.insert(p.id, p.ty.clone());
        }
        collect_local_types(&func.body, &mut fn_local_types);
        let mut fn_captured_locals = BTreeSet::new();
        collect_captured_locals(&func.body, &mut fn_captured_locals);
        let mut fn_cons_locals = BTreeSet::new();
        collect_list_cons_locals(&func.body, module, &mut fn_cons_locals);
        let mut ctx = FusionCtx {
            module,
            recursive: rec,
            effects: &mut effects,
            options,
            next_local: next_id,
            inlined: inlined.get_or_insert_with(|| module.inlined.clone()),
            user_code: func.origin.module == ModuleOrigin::User,
            fn_params: func.parameters.iter().map(|p| p.id).collect(),
            fn_mutated: call_specialization::mutated_locals(func),
            fn_local_types,
            fn_captured_locals,
            fn_cons_locals,
            trace: FusionTrace::of(module, func),
        };
        let mut body: Cow<'_, TypedExpr> = Cow::Borrowed(&func.body);
        let mut fn_changed = false;
        let root_aliases = AliasEnv::empty();
        for pass in 0..MAX_PASSES_PER_FN {
            let Some(next) = ctx.rewrite_expr(body.as_ref(), &root_aliases, false) else {
                break;
            };
            // PS07 (FP-C21): apply a single lightweight local simplification pass to fused bodies
            // so known record/tuple projections and known constructor matches collapse immediately.
            let next = post_fusion_simplify(next, &ctx.types());
            body = Cow::Owned(next);
            fn_changed = true;
            ctx.fn_mutated = collect_mutated(body.as_ref());
            ctx.fn_local_types.clear();
            for p in &func.parameters {
                ctx.fn_local_types.insert(p.id, p.ty.clone());
            }
            collect_local_types(body.as_ref(), &mut ctx.fn_local_types);
            ctx.fn_captured_locals.clear();
            collect_captured_locals(body.as_ref(), &mut ctx.fn_captured_locals);
            ctx.fn_cons_locals.clear();
            collect_list_cons_locals(body.as_ref(), module, &mut ctx.fn_cons_locals);
            if pass + 1 == MAX_PASSES_PER_FN {
                optimization_report::budget(
                    module,
                    func,
                    Budget::FusionPasses,
                    MAX_PASSES_PER_FN,
                    None,
                );
            }
        }
        // PS09 (FP-D11 / FP-D18): after all producer-consumer fusion passes converge, turn
        // remaining standalone pure-predicate `Copy` growing filter builders into exact-size
        // 2-pass (`count` -> `Vec.with_cap` -> `Vec.__push_within` -> `Vec.__into_array`).
        if !options.wasm_limited_heap
            && options.effort == simplify::Effort::Full
            && !options.overflow
            && let Some(next) = ctx.rewrite_standalone_filter_two_pass(body.as_ref())
        {
            body = Cow::Owned(next);
            fn_changed = true;
        }
        // PS11 (FP-K03): turn `let s = String.split sep text; ... for i in 0 ..< s.length do
        // body(s[i])` into `for $item in s do body($item)` so `try_defer_split_loop` lowers the
        // fused pipeline directly to a zero-allocation SIMD split scan.
        if let Some(next) = ctx.rewrite_split_for_range_to_for_each(body.as_ref()) {
            body = Cow::Owned(next);
            fn_changed = true;
        }
        if fn_changed {
            fused.push(id);
            new_bodies.push(Some(body.into_owned()));
        } else {
            new_bodies.push(None);
        }
    }

    if fused.is_empty() {
        return (Cow::Borrowed(module), fused);
    }
    let mut cloned = module.clone();
    if let Some(inlined) = inlined {
        cloned.inlined = inlined;
    }
    for (id, body) in new_bodies.into_iter().enumerate() {
        if let Some(body) = body {
            cloned.replace_body(id, body);
        }
    }
    (Cow::Owned(cloned), fused)
}

struct FusionCtx<'a> {
    module: &'a CheckedModule,
    recursive: &'a [bool],
    effects: &'a mut Option<FusionEffects>,
    options: simplify::Options,
    next_local: &'a mut usize,
    /// The copies of the module and the ones that this run makes (PB57).
    inlined: &'a mut Inlined,
    /// Whether the program, not the standard library, wrote the function.
    user_code: bool,
    fn_params: BTreeSet<usize>,
    fn_mutated: BTreeSet<usize>,
    /// Local variable types declared in the current function (for E3/E6 outer-local checks).
    fn_local_types: BTreeMap<usize, Type>,
    /// Locals captured by any closure in the current function (excluded from outer-local E3/E6).
    fn_captured_locals: BTreeSet<usize>,
    /// Locals accumulated via `List.cons` in the current function (yield `List.rev` to PS01).
    fn_cons_locals: BTreeSet<usize>,
    /// The attempts of this function for `--report fusion` (GE19).
    trace: FusionTrace,
}

impl<'a> FusionCtx<'a> {
    fn types(&self) -> TypeContext<'_> {
        self.module.types()
    }

    /// PS08 (FP-D07 / FP-D10): standard heap-owned element types (`string`, arrays, records,
    /// unions) without user-defined or opaque/hidden destructors and without loans may be streamed
    /// per iteration and dropped at iteration end; types with user/hidden `Drop` or loans stay
    /// rejected because drop ordering or borrowing lifetimes would change.
    fn elem_drop_forbidden(&self, elem_ty: &Type) -> bool {
        let types = self.types();
        elem_ty.needs_drop(&types)
            && (crate::check::effects::has_hidden_or_user_drop(elem_ty, &types)
                || elem_ty.carries_loans(&types))
    }

    fn fresh_local_id(&mut self) -> usize {
        let id = *self.next_local;
        *self.next_local = self.next_local.saturating_add(1);
        id
    }

    fn fresh_local(&mut self, name: &str, ty: Type, mutable: bool, span: Span) -> Local {
        Local {
            id: self.fresh_local_id(),
            ty,
            name: name.to_string(),
            mutable,
            span,
            provenance: Provenance::Generated,
        }
    }

    /// PS11 (FP-K01): lowers a comprehension over a string's code units (`s.length` + `s[i]`)
    /// directly to `ForEach` on `s` so the emitter eliminates bounds checks and hoists the
    /// Latin-1 vs UTF-16 encoding check outside the loop.
    fn build_string_unit_for_each(
        &mut self,
        str_source: &TypedExpr,
        idx_id: usize,
        mut elem_body: TypedExpr,
        elem_local: Local,
        body: TypedExpr,
        span: Span,
    ) -> TypedExpr {
        let str_root_id = stable_string_place_id(str_source, &self.fn_mutated)
            .expect("string_unit_comprehension_source verified stable place");
        let unit_local = self.fresh_local("$fuse_cu", Type::Integer(16, false), false, span);
        let owner_local = self.fresh_local("$fuse_str", Type::String, false, span);
        replace_string_unit_index(
            &mut elem_body,
            str_root_id,
            idx_id,
            &self.fn_mutated,
            &local_at(&unit_local, span),
        );
        let loop_body = TypedExpr {
            kind: TypedExprKind::Block {
                bindings: vec![(elem_local, elem_body)],
                result: Box::new(body),
            },
            ty: Type::Unit,
            span,
        };
        TypedExpr {
            kind: TypedExprKind::ForEach(Box::new(crate::check::TypedForEach {
                owner: owner_local,
                local: unit_local,
                source: Box::new(str_source.clone()),
                body: Box::new(loop_body),
            })),
            ty: Type::Unit,
            span,
        }
    }

    /// Binds an inlined parameter to `init`. When `init` borrows (via `Borrow` or an unwrapped
    /// `BorrowOperand`) an owned non-place temporary that needs dropping (e.g. `ref (p ())`),
    /// materializes an owning local first so lexical scope drop frees the temporary at the end of
    /// the enclosing block instead of leaking it.
    fn push_param_binding(
        &mut self,
        out: &mut Vec<(Local, TypedExpr)>,
        fresh: Local,
        init: TypedExpr,
        moved_by_call: bool,
    ) -> Option<TypedExpr> {
        let borrow_needs_owner = if let TypedExprKind::Borrow(inner, _) = &init.kind {
            !inner.is_place() && inner.ty.needs_drop(&self.types())
        } else {
            false
        };
        if borrow_needs_owner && let TypedExprKind::Borrow(inner, mutable) = init.kind {
            let owner = self.fresh_local("$fuse_own", inner.ty.clone(), false, init.span);
            let borrow = TypedExpr {
                kind: TypedExprKind::Borrow(
                    Box::new(TypedExpr {
                        kind: TypedExprKind::Local(owner.id),
                        ty: inner.ty.clone(),
                        span: init.span,
                    }),
                    mutable,
                ),
                ty: init.ty.clone(),
                span: init.span,
            };
            out.push((owner, *inner));
            out.push((fresh, borrow.clone()));
            return Some(borrow);
        }
        if let Type::Reference(_, is_mut) = fresh.ty
            && !matches!(init.ty, Type::Reference(..))
        {
            let needs_owner =
                (moved_by_call || !init.is_place()) && init.ty.needs_drop(&self.types());
            let borrow = if needs_owner {
                let owner = self.fresh_local("$fuse_own", init.ty.clone(), false, init.span);
                let owner_ref = TypedExpr {
                    kind: TypedExprKind::Local(owner.id),
                    ty: init.ty.clone(),
                    span: init.span,
                };
                out.push((owner, init));
                TypedExpr {
                    kind: TypedExprKind::Borrow(Box::new(owner_ref), is_mut),
                    ty: fresh.ty.clone(),
                    span: fresh.span,
                }
            } else {
                let span = init.span;
                TypedExpr {
                    kind: TypedExprKind::Borrow(Box::new(init), is_mut),
                    ty: fresh.ty.clone(),
                    span,
                }
            };
            out.push((fresh, borrow.clone()));
            return Some(borrow);
        }
        out.push((fresh, init));
        None
    }

    fn delayed_drop_allowed(
        &mut self,
        timing: DropTiming,
        tail_bindings: &[Binding],
        result: Option<&TypedExpr>,
        extra_alloc: bool,
        aliases: &AliasEnv<'_>,
        span: Span,
    ) -> bool {
        let has_tail = !tail_bindings.is_empty()
            || result.is_some_and(|r| !matches!(r.kind, TypedExprKind::Unit));
        match timing {
            DropTiming::Unaffected => true,
            DropTiming::Observable => false,
            DropTiming::MemoryOnly => {
                if (!has_tail && !extra_alloc) || !self.options.wasm_limited_heap {
                    return true;
                }
                if extra_alloc {
                    return false;
                }
                let tail_expr = TypedExpr {
                    kind: TypedExprKind::Block {
                        bindings: tail_bindings.to_vec(),
                        result: Box::new(result.cloned().unwrap_or(TypedExpr {
                            kind: TypedExprKind::Unit,
                            ty: Type::Unit,
                            span,
                        })),
                    },
                    ty: Type::Unit,
                    span,
                };
                let types = self.module.types();
                let mut alias_refs = BTreeMap::new();
                aliases.collect_reachable_refs(&[&tail_expr], &types, &mut alias_refs);
                let fe = self.fusion_effects().clone();
                fe.expr_disjoint_from(
                    self.module,
                    &tail_expr,
                    EffectSet::of(&[Effect::Alloc]),
                    &alias_refs,
                )
            }
        }
    }

    /// `--report fusion` (GE19): E2 keeps the producer `expr`, whose elements have a destructor.
    fn report_drop_elements(&mut self, expr: &TypedExpr, elem_ty: &Type, aliases: &AliasEnv<'_>) {
        if self.trace.enabled()
            && !matches!(expr.kind, TypedExprKind::Array(_))
            && self.match_producer(expr, elem_ty, aliases).is_some()
        {
            self.trace
                .refuse(self.inlined, expr.span, FusionCheck::DropElement);
        }
    }

    /// `--report fusion` (GE19): the producer at `producer`, bound to `t_id`, has no consumer in
    /// the code after it: that code reads it more than once (E1), or in a way that is no consumer.
    fn report_unconsumed(
        &self,
        producer: Span,
        t_id: usize,
        after: &[(Local, TypedExpr)],
        result: &TypedExpr,
        use_hint: Option<(&BlockUseIndex, usize)>,
    ) {
        if self.trace.enabled() {
            let reads = if let Some((index, offset)) = use_hint {
                index.total_mentions_after(t_id, offset - 1)
            } else {
                count_binding_visit(after.len());
                after
                    .iter()
                    .map(|(_, init)| count_mentions(init, t_id))
                    .sum::<usize>()
                    + count_mentions(result, t_id)
            };
            let check = if reads > 1 {
                FusionCheck::SingleUse
            } else {
                FusionCheck::Consumer
            };
            self.trace.refuse(self.inlined, producer, check);
        }
    }

    /// Whether `expr` may write a line of the integer overflow report (PB57): the report is on,
    /// and `expr` has arithmetic that a function of the program wrote, or a call that may reach
    /// such arithmetic.
    fn reports_overflow(&self, expr: &TypedExpr) -> bool {
        self.options.overflow && self.has_reported_arithmetic(expr)
    }

    fn has_reported_arithmetic(&self, expr: &TypedExpr) -> bool {
        let wraps = |ty: &Type| matches!(ty, Type::Integer(..) | Type::FixedPoint(..));
        let reported = match &expr.kind {
            TypedExprKind::Binary(
                BinaryOp::Add | BinaryOp::Subtract | BinaryOp::Multiply | BinaryOp::Power,
                left,
                _,
            ) => wraps(&left.ty) && self.written_by_program(expr.span),
            TypedExprKind::Binary(BinaryOp::Divide, left, _) => {
                matches!(left.ty, Type::FixedPoint(..)) && self.written_by_program(expr.span)
            }
            TypedExprKind::Unary(UnaryOp::Negate, operand) => {
                wraps(&operand.ty) && self.written_by_program(expr.span)
            }
            // A builtin has no arithmetic of the program, unless it calls a function of it.
            TypedExprKind::Call(callee, arguments) => {
                !matches!(
                    callee.kind,
                    TypedExprKind::Function(FunctionRef::Builtin(_))
                ) || arguments.iter().any(|argument| {
                    self.types().reaches(&argument.ty, |part| {
                        matches!(part, Type::Function(..) | Type::Once(..))
                    })
                })
            }
            TypedExprKind::Binary(BinaryOp::Pipe, ..)
            | TypedExprKind::HostCall(..)
            | TypedExprKind::Parallel(..)
            | TypedExprKind::RoutineGo(..)
            | TypedExprKind::DynDispatch { .. }
            | TypedExprKind::NewArray(..)
            | TypedExprKind::NewList(..)
            | TypedExprKind::StructuralCompare(..)
            | TypedExprKind::StructuralHash(..)
            | TypedExprKind::StructuralDisplay(..)
            | TypedExprKind::Interpolated(..) => true,
            _ => false,
        };
        reported
            || expr
                .children()
                .into_iter()
                .any(|child| self.has_reported_arithmetic(child))
    }

    /// Whether a function of the program wrote the node at `span`, not the standard library
    /// and not a pass.
    fn written_by_program(&self, span: Span) -> bool {
        match self.inlined.origin(span) {
            Origin::Body => self.user_code,
            Origin::Function(id) => self.module.functions[id].origin.module == ModuleOrigin::User,
            Origin::Made => false,
        }
    }

    fn fusion_effects(&mut self) -> &FusionEffects {
        let module = self.module;
        let wasm_limited_heap = self.options.wasm_limited_heap;
        let wasm32 = self.options.wasm && !self.options.memory64;
        self.effects
            .get_or_insert_with(|| FusionEffects::of_target(module, wasm_limited_heap, wasm32))
    }

    fn can_expand_fn_ignoring_recursion(&self, id: usize) -> bool {
        let Some(f) = self.module.functions.get(id) else {
            return false;
        };
        if f.module.starts_with('$') && f.module != "$lambda" {
            return false;
        }
        if f.origin.inline == Some(InlineHint::Never) || f.origin.cold || f.origin.cpu != 0 {
            return false;
        }
        if !f.contracts.is_empty()
            || f.region_sources.is_some()
            || f.region_slots.is_some()
            || !f.callback_contracts.is_empty()
            || f.is_once
            || f.owned_captures
        {
            return false;
        }
        if matches!(
            f.body.kind,
            TypedExprKind::HostCall(..) | TypedExprKind::DynDispatch { .. } | TypedExprKind::Error
        ) {
            return false;
        }
        !body_blocks_expansion(&f.body)
    }

    fn can_expand_fn(&self, id: usize) -> bool {
        if self.recursive.get(id).copied().unwrap_or(true) {
            return false;
        }
        self.can_expand_fn_ignoring_recursion(id)
    }

    fn rewrite_expr(
        &mut self,
        expr: &TypedExpr,
        aliases: &AliasEnv<'_>,
        in_loop: bool,
    ) -> Option<TypedExpr> {
        // First try rewriting non-block nodes directly (consumer over producer).
        if !matches!(expr.kind, TypedExprKind::Block { .. })
            && let Some(fused) = self.try_fuse_node(expr, aliases, in_loop)
        {
            return Some(fused);
        }

        // Recurse into subexpressions, fusing all independent pipelines in a single pass
        // and only allocating new AST nodes when something actually changed (PR91).
        let span = expr.span;
        let ty = &expr.ty;
        match &expr.kind {
            TypedExprKind::Block { bindings, result } => {
                let mut block_changed = false;
                let mut owned_block: Option<(Vec<Binding>, TypedExpr)> = None;
                if let Some(fused) = self.try_fuse_in_block(bindings, result, ty, span, aliases) {
                    match fused.kind {
                        TypedExprKind::Block {
                            bindings: fb,
                            result: fr,
                        } => {
                            owned_block = Some((fb, *fr));
                            block_changed = true;
                        }
                        _ => return Some(fused),
                    }
                }
                let (cur_bindings, cur_result): (&[Binding], &TypedExpr) = match &owned_block {
                    Some((fb, fr)) => (fb.as_slice(), fr),
                    None => (bindings.as_slice(), result.as_ref()),
                };
                let mut inner_aliases = aliases.child();
                let mut out_bindings: Option<Vec<Binding>> = None;
                for (idx, (local, init)) in cur_bindings.iter().enumerate() {
                    if let Some(new_init) = self.rewrite_expr(init, &inner_aliases, in_loop) {
                        let vec = out_bindings.get_or_insert_with(|| cur_bindings.to_vec());
                        if !local.mutable && !self.fn_mutated.contains(&local.id) {
                            inner_aliases.insert_owned(local.id, new_init.clone());
                        }
                        vec[idx].1 = new_init;
                    } else if !local.mutable && !self.fn_mutated.contains(&local.id) {
                        inner_aliases.insert_borrowed(local.id, init);
                    }
                }
                let new_result = self.rewrite_expr(cur_result, &inner_aliases, in_loop);
                let changed = block_changed || out_bindings.is_some() || new_result.is_some();
                if !changed {
                    return None;
                }
                drop(inner_aliases);
                let (final_bindings, final_result) = match (out_bindings, owned_block, new_result) {
                    (Some(b), _, Some(r)) => (b, Box::new(r)),
                    (Some(b), Some((_, fr)), None) => (b, Box::new(fr)),
                    (Some(b), None, None) => (b, result.clone()),
                    (None, Some((fb, _)), Some(r)) => (fb, Box::new(r)),
                    (None, Some((fb, fr)), None) => (fb, Box::new(fr)),
                    (None, None, Some(r)) => (bindings.clone(), Box::new(r)),
                    (None, None, None) => unreachable!("checked changed above"),
                };
                Some(TypedExpr {
                    kind: TypedExprKind::Block {
                        bindings: final_bindings,
                        result: final_result,
                    },
                    ty: ty.clone(),
                    span,
                })
            }
            TypedExprKind::If {
                condition,
                then_branch,
                else_branch,
            } => {
                let c = self.rewrite_expr(condition, aliases, in_loop);
                let t = self.rewrite_expr(then_branch, aliases, in_loop);
                let e = self.rewrite_expr(else_branch, aliases, in_loop);
                (c.is_some() || t.is_some() || e.is_some()).then(|| TypedExpr {
                    kind: TypedExprKind::If {
                        condition: Box::new(c.unwrap_or_else(|| (**condition).clone())),
                        then_branch: Box::new(t.unwrap_or_else(|| (**then_branch).clone())),
                        else_branch: Box::new(e.unwrap_or_else(|| (**else_branch).clone())),
                    },
                    ty: ty.clone(),
                    span,
                })
            }
            TypedExprKind::While { condition, body } => {
                let c = self.rewrite_expr(condition, aliases, true);
                let b = self.rewrite_expr(body, aliases, true);
                (c.is_some() || b.is_some()).then(|| TypedExpr {
                    kind: TypedExprKind::While {
                        condition: Box::new(c.unwrap_or_else(|| (**condition).clone())),
                        body: Box::new(b.unwrap_or_else(|| (**body).clone())),
                    },
                    ty: ty.clone(),
                    span,
                })
            }
            TypedExprKind::ForEach(fe) => {
                let s = self.rewrite_expr(&fe.source, aliases, in_loop);
                let b = self.rewrite_expr(&fe.body, aliases, true);
                if s.is_none() && b.is_none() {
                    return None;
                }
                let mut next = fe.clone();
                if let Some(s) = s {
                    next.source = Box::new(s);
                }
                if let Some(b) = b {
                    next.body = Box::new(b);
                }
                Some(TypedExpr {
                    kind: TypedExprKind::ForEach(next),
                    ty: ty.clone(),
                    span,
                })
            }
            TypedExprKind::ForRange(fr) => self.rewrite_expr(&fr.body, aliases, true).map(|b| {
                let mut next = fr.clone();
                next.body = Box::new(b);
                TypedExpr {
                    kind: TypedExprKind::ForRange(next),
                    ty: ty.clone(),
                    span,
                }
            }),
            TypedExprKind::Match(m) => {
                let v = self.rewrite_expr(&m.value, aliases, in_loop);
                let mut new_arms: Option<Vec<_>> = None;
                for (i, arm) in m.arms.iter().enumerate() {
                    if let Some(b) = self.rewrite_expr(&arm.body, aliases, in_loop) {
                        let arms = new_arms.get_or_insert_with(|| m.arms.clone());
                        arms[i].body = b;
                    }
                }
                if v.is_none() && new_arms.is_none() {
                    return None;
                }
                let mut next = m.clone();
                if let Some(v) = v {
                    next.value = Box::new(v);
                }
                if let Some(arms) = new_arms {
                    next.arms = arms;
                }
                Some(TypedExpr {
                    kind: TypedExprKind::Match(next),
                    ty: ty.clone(),
                    span,
                })
            }
            TypedExprKind::Call(callee, args) => {
                let mut new_args: Option<Vec<TypedExpr>> = None;
                for (i, arg) in args.iter().enumerate() {
                    if let Some(a) = self.rewrite_expr(arg, aliases, in_loop) {
                        let out = new_args.get_or_insert_with(|| args.clone());
                        out[i] = a;
                    }
                }
                let new_callee = self.rewrite_expr(callee, aliases, in_loop);
                (new_args.is_some() || new_callee.is_some()).then(|| TypedExpr {
                    kind: TypedExprKind::Call(
                        Box::new(new_callee.unwrap_or_else(|| (**callee).clone())),
                        new_args.unwrap_or_else(|| args.clone()),
                    ),
                    ty: ty.clone(),
                    span,
                })
            }
            TypedExprKind::Binary(op, lhs, rhs) => {
                let l = self.rewrite_expr(lhs, aliases, in_loop);
                let r = self.rewrite_expr(rhs, aliases, in_loop);
                (l.is_some() || r.is_some()).then(|| TypedExpr {
                    kind: TypedExprKind::Binary(
                        *op,
                        Box::new(l.unwrap_or_else(|| (**lhs).clone())),
                        Box::new(r.unwrap_or_else(|| (**rhs).clone())),
                    ),
                    ty: ty.clone(),
                    span,
                })
            }
            TypedExprKind::Unary(op, inner) => {
                self.rewrite_expr(inner, aliases, in_loop)
                    .map(|i| TypedExpr {
                        kind: TypedExprKind::Unary(*op, Box::new(i)),
                        ty: ty.clone(),
                        span,
                    })
            }
            TypedExprKind::Assign(place, value) => {
                self.rewrite_expr(value, aliases, in_loop)
                    .map(|v| TypedExpr {
                        kind: TypedExprKind::Assign(place.clone(), Box::new(v)),
                        ty: ty.clone(),
                        span,
                    })
            }
            TypedExprKind::Borrow(inner, mutable) => self
                .rewrite_expr(inner, aliases, in_loop)
                .map(|i| TypedExpr {
                    kind: TypedExprKind::Borrow(Box::new(i), *mutable),
                    ty: ty.clone(),
                    span,
                }),
            TypedExprKind::BorrowOperand(inner) => {
                self.rewrite_expr(inner, aliases, in_loop)
                    .map(|i| TypedExpr {
                        kind: TypedExprKind::BorrowOperand(Box::new(i)),
                        ty: ty.clone(),
                        span,
                    })
            }
            TypedExprKind::Dereference(inner) => {
                self.rewrite_expr(inner, aliases, in_loop)
                    .map(|i| TypedExpr {
                        kind: TypedExprKind::Dereference(Box::new(i)),
                        ty: ty.clone(),
                        span,
                    })
            }
            TypedExprKind::Cast(inner) => {
                self.rewrite_expr(inner, aliases, in_loop)
                    .map(|i| TypedExpr {
                        kind: TypedExprKind::Cast(Box::new(i)),
                        ty: ty.clone(),
                        span,
                    })
            }
            TypedExprKind::Return(inner) => {
                self.rewrite_expr(inner, aliases, in_loop)
                    .map(|i| TypedExpr {
                        kind: TypedExprKind::Return(Box::new(i)),
                        ty: ty.clone(),
                        span,
                    })
            }
            TypedExprKind::Tuple(items) => {
                let mut out: Option<Vec<TypedExpr>> = None;
                for (i, item) in items.iter().enumerate() {
                    if let Some(v) = self.rewrite_expr(item, aliases, in_loop) {
                        out.get_or_insert_with(|| items.clone())[i] = v;
                    }
                }
                out.map(|items| TypedExpr {
                    kind: TypedExprKind::Tuple(items),
                    ty: ty.clone(),
                    span,
                })
            }
            TypedExprKind::Record(fields) => {
                let mut out: Option<Vec<(usize, TypedExpr)>> = None;
                for (i, (_, field)) in fields.iter().enumerate() {
                    if let Some(v) = self.rewrite_expr(field, aliases, in_loop) {
                        out.get_or_insert_with(|| fields.clone())[i].1 = v;
                    }
                }
                out.map(|fields| TypedExpr {
                    kind: TypedExprKind::Record(fields),
                    ty: ty.clone(),
                    span,
                })
            }
            TypedExprKind::Construct {
                union_id,
                case_id,
                payload: Some(p),
            } => self.rewrite_expr(p, aliases, in_loop).map(|np| TypedExpr {
                kind: TypedExprKind::Construct {
                    union_id: *union_id,
                    case_id: *case_id,
                    payload: Some(Box::new(np)),
                },
                ty: ty.clone(),
                span,
            }),
            TypedExprKind::Array(items) => {
                let mut out: Option<Vec<TypedExpr>> = None;
                for (i, item) in items.iter().enumerate() {
                    if let Some(v) = self.rewrite_expr(item, aliases, in_loop) {
                        out.get_or_insert_with(|| items.clone())[i] = v;
                    }
                }
                out.map(|items| TypedExpr {
                    kind: TypedExprKind::Array(items),
                    ty: ty.clone(),
                    span,
                })
            }
            TypedExprKind::List(items) => {
                let mut out: Option<Vec<TypedExpr>> = None;
                for (i, item) in items.iter().enumerate() {
                    if let Some(v) = self.rewrite_expr(item, aliases, in_loop) {
                        out.get_or_insert_with(|| items.clone())[i] = v;
                    }
                }
                out.map(|items| TypedExpr {
                    kind: TypedExprKind::List(items),
                    ty: ty.clone(),
                    span,
                })
            }
            TypedExprKind::NewArray(n, init) => {
                self.rewrite_expr(n, aliases, in_loop).map(|nn| TypedExpr {
                    kind: TypedExprKind::NewArray(Box::new(nn), init.clone()),
                    ty: ty.clone(),
                    span,
                })
            }
            TypedExprKind::NewList(n, init) => {
                self.rewrite_expr(n, aliases, in_loop).map(|nn| TypedExpr {
                    kind: TypedExprKind::NewList(Box::new(nn), init.clone()),
                    ty: ty.clone(),
                    span,
                })
            }
            _ => None,
        }
    }

    fn try_fuse_node(
        &mut self,
        expr: &TypedExpr,
        aliases: &AliasEnv<'_>,
        _in_loop: bool,
    ) -> Option<TypedExpr> {
        match &expr.kind {
            TypedExprKind::Block { bindings, result } => {
                self.try_fuse_in_block(bindings, result, &expr.ty, expr.span, aliases)
            }
            TypedExprKind::Call(callee, args) => {
                if let Some(flattened) = self.try_flatten_nested_chain(expr, aliases) {
                    return Some(flattened);
                }
                self.try_fuse_consumer_call(callee, args, false, &expr.ty, expr.span, aliases)
            }
            TypedExprKind::Binary(BinaryOp::Pipe, lhs, rhs) => {
                if let Some(flattened) = self.try_flatten_nested_chain(expr, aliases) {
                    return Some(flattened);
                }
                if let Some((callee, partial)) = pipe_call_parts(rhs) {
                    let mut args = partial.to_vec();
                    args.push((**lhs).clone());
                    self.try_fuse_consumer_call(callee, &args, true, &expr.ty, expr.span, aliases)
                } else {
                    None
                }
            }
            TypedExprKind::Index(base, index) => {
                self.try_fuse_indexed_producer(base, index, &expr.ty, expr.span, aliases)
            }
            TypedExprKind::ForEach(fe) => {
                self.try_fuse_for_each_producer(fe, &expr.ty, expr.span, aliases)
            }
            TypedExprKind::Match(m) => {
                self.try_fuse_partition_match(m, &expr.ty, expr.span, aliases)
            }
            TypedExprKind::Binary(op, _, _)
                if !matches!(op, BinaryOp::And | BinaryOp::Or | BinaryOp::Pipe) =>
            {
                self.try_fuse_horizontal_reductions_in_expr(expr, aliases)
            }
            TypedExprKind::Tuple(_) | TypedExprKind::Record(_) => {
                self.try_fuse_horizontal_reductions_in_expr(expr, aliases)
            }
            TypedExprKind::ForRange(_) | TypedExprKind::NewArray(..) => None,
            _ => None,
        }
    }

    /// PS26 Phase 1: flattens a nested chain of 3+ collection calls/pipes (e.g.
    /// `Array.map f5 (Array.map f4 (Array.map f3 ...))`) into sequential `let` bindings so
    /// backward block fusion keeps every upstream stage as a comprehension and fuses all stages
    /// into a single loop instead of splitting intermediate builders.
    fn try_flatten_nested_chain(
        &mut self,
        expr: &TypedExpr,
        aliases: &AliasEnv<'_>,
    ) -> Option<TypedExpr> {
        enum ChainStep {
            Call {
                callee: TypedExpr,
                args: Vec<TypedExpr>,
                arg_idx: usize,
                arg_ty: Type,
                arg_span: Span,
                ty: Type,
                span: Span,
            },
            Pipe {
                rhs: TypedExpr,
                lhs_ty: Type,
                lhs_span: Span,
                ty: Type,
                span: Span,
            },
        }
        fn rewrap_local(local: &Local, target_ty: Type, span: Span) -> TypedExpr {
            let base = local_at(local, span);
            if matches!(target_ty, Type::Reference(_, false))
                && !matches!(local.ty, Type::Reference(..))
            {
                TypedExpr {
                    kind: TypedExprKind::Borrow(Box::new(base), false),
                    ty: target_ty,
                    span,
                }
            } else {
                base
            }
        }
        fn is_hoist_safe_arg(expr: &TypedExpr, fn_mutated: &BTreeSet<usize>) -> bool {
            match &expr.kind {
                TypedExprKind::Int(_)
                | TypedExprKind::Float(_)
                | TypedExprKind::Bool(_)
                | TypedExprKind::Unit
                | TypedExprKind::String(_)
                | TypedExprKind::Function(_) => true,
                TypedExprKind::Local(id) => !fn_mutated.contains(id),
                TypedExprKind::Cast(inner)
                | TypedExprKind::Borrow(inner, false)
                | TypedExprKind::BorrowOperand(inner) => is_hoist_safe_arg(inner, fn_mutated),
                TypedExprKind::Closure(_, caps) => {
                    caps.iter().all(|cap| is_hoist_safe_arg(cap, fn_mutated))
                }
                _ => false,
            }
        }

        let mut steps: Vec<ChainStep> = Vec::new();
        let mut cur = expr;
        loop {
            match &cur.kind {
                TypedExprKind::Binary(BinaryOp::Pipe, lhs, rhs) => {
                    let Some((callee, _)) = pipe_call_parts(rhs) else {
                        break;
                    };
                    if !self.is_fusable_chain_callee(callee) {
                        break;
                    }
                    let inner = peel_shared_ref(lhs);
                    if matches!(inner.ty, Type::Reference(..))
                        || !matches!(
                            inner.kind,
                            TypedExprKind::Call(..)
                                | TypedExprKind::Binary(BinaryOp::Pipe, ..)
                                | TypedExprKind::Block { .. }
                                | TypedExprKind::NewArray(..)
                                | TypedExprKind::NewList(..)
                                | TypedExprKind::Dereference(..)
                        )
                    {
                        break;
                    }
                    let types = self.types();
                    if arg_lends_inner_temporary(self.module, lhs, &types) {
                        break;
                    }
                    let Some(elem_ty) = collection_elem_type(&inner.ty) else {
                        break;
                    };
                    if self.elem_drop_forbidden(&elem_ty) {
                        break;
                    }
                    steps.push(ChainStep::Pipe {
                        rhs: (**rhs).clone(),
                        lhs_ty: lhs.ty.clone(),
                        lhs_span: lhs.span,
                        ty: cur.ty.clone(),
                        span: cur.span,
                    });
                    cur = inner;
                }
                TypedExprKind::Call(callee, args) => {
                    if !self.is_fusable_chain_callee(callee) {
                        break;
                    }
                    let types = self.types();
                    let mut found = None;
                    for (idx, arg) in args.iter().enumerate().rev() {
                        let inner = peel_shared_ref(arg);
                        if matches!(inner.ty, Type::Reference(..))
                            || !matches!(
                                inner.kind,
                                TypedExprKind::Call(..)
                                    | TypedExprKind::Binary(BinaryOp::Pipe, ..)
                                    | TypedExprKind::Block { .. }
                                    | TypedExprKind::NewArray(..)
                                    | TypedExprKind::NewList(..)
                                    | TypedExprKind::Dereference(..)
                            )
                        {
                            continue;
                        }
                        let Some(elem_ty) = collection_elem_type(&inner.ty) else {
                            continue;
                        };
                        if self.elem_drop_forbidden(&elem_ty) {
                            continue;
                        }
                        if args[..idx]
                            .iter()
                            .all(|a| is_hoist_safe_arg(a, &self.fn_mutated))
                            && args
                                .iter()
                                .all(|a| !arg_lends_inner_temporary(self.module, a, &types))
                        {
                            found = Some((idx, inner, arg.ty.clone(), arg.span));
                            break;
                        }
                    }
                    let Some((arg_idx, inner, arg_ty, arg_span)) = found else {
                        break;
                    };
                    steps.push(ChainStep::Call {
                        callee: (**callee).clone(),
                        args: args.clone(),
                        arg_idx,
                        arg_ty,
                        arg_span,
                        ty: cur.ty.clone(),
                        span: cur.span,
                    });
                    cur = inner;
                }
                _ => break,
            }
        }
        // Only flatten chains with >= 2 extracted stages (3+ total nested calls/pipes).
        if steps.len() < 2 {
            return None;
        }
        let mut bindings: Vec<Binding> = Vec::with_capacity(steps.len());
        let mut prev_local = self.fresh_local("$fuse_ch", cur.ty.clone(), false, cur.span);
        bindings.push((prev_local.clone(), cur.clone()));
        let mut final_expr = None;
        let total = steps.len();
        for (pos, step) in steps.into_iter().rev().enumerate() {
            let is_last = pos + 1 == total;
            let built = match step {
                ChainStep::Call {
                    callee,
                    mut args,
                    arg_idx,
                    arg_ty,
                    arg_span,
                    ty,
                    span,
                } => {
                    args[arg_idx] = rewrap_local(&prev_local, arg_ty, arg_span);
                    TypedExpr {
                        kind: TypedExprKind::Call(Box::new(callee), args),
                        ty,
                        span,
                    }
                }
                ChainStep::Pipe {
                    rhs,
                    lhs_ty,
                    lhs_span,
                    ty,
                    span,
                } => {
                    let lhs = rewrap_local(&prev_local, lhs_ty, lhs_span);
                    TypedExpr {
                        kind: TypedExprKind::Binary(BinaryOp::Pipe, Box::new(lhs), Box::new(rhs)),
                        ty,
                        span,
                    }
                }
            };
            if is_last {
                final_expr = Some(built);
            } else {
                let next_local = self.fresh_local("$fuse_ch", built.ty.clone(), false, built.span);
                bindings.push((next_local.clone(), built));
                prev_local = next_local;
            }
        }
        let result = final_expr?;
        self.try_fuse_in_block(&bindings, &result, &expr.ty, expr.span, aliases)
    }

    fn is_fusable_chain_callee(&self, callee: &TypedExpr) -> bool {
        if let Some((builtin, _)) = resolve_callee_builtin(callee, self.module)
            && matches!(
                builtin,
                Builtin::ListMap
                    | Builtin::ListMapRef
                    | Builtin::ListFoldRef
                    | Builtin::ListToArray
            )
        {
            return true;
        }
        matches!(
            callee.kind,
            TypedExprKind::Function(FunctionRef::User(id)) if self.can_expand_fn_ignoring_recursion(id)
        )
    }

    /// Form 4 (PS08, FP-D02): `for y in P do K` where `P` is a direct producer expression in the
    /// `for` header (e.g. `for y in Array.map f xs do total = total + y`).
    fn try_fuse_for_each_producer(
        &mut self,
        fe: &crate::check::TypedForEach,
        result_ty: &Type,
        span: Span,
        aliases: &AliasEnv<'_>,
    ) -> Option<TypedExpr> {
        let source = peel_shared_ref(&fe.source);
        if matches!(source.kind, TypedExprKind::Local(_)) {
            return None;
        }
        let elem_ty = collection_elem_type(&source.ty)?;
        if self.elem_drop_forbidden(&elem_ty) {
            self.report_drop_elements(source, &elem_ty, aliases);
            return None;
        }
        if borrow_may_escape_iteration(&fe.body, Some(fe.local.id), self.module) {
            return None;
        }
        let producer = self.match_producer(source, &elem_ty, aliases)?;
        let t_local = self.fresh_local("$fuse_fe", source.ty.clone(), false, source.span);
        let plan = ConsumerPlan {
            between_bindings: Vec::new(),
            consumer: Consumer::ForEach {
                elem_local: fe.local.clone(),
                body: (*fe.body).clone(),
            },
            consumer_binding_local: None,
            tail_bindings: Vec::new(),
            result: None,
            delayed_drop: DropTiming::Unaffected,
        };
        let is_array_literal = producer.is_array_literal();
        let fused = self.try_execute_fusion(
            &[],
            &[],
            &t_local,
            producer,
            plan,
            result_ty,
            span,
            aliases,
            false,
        );
        if !is_array_literal || fused.is_some() {
            self.trace
                .finish(self.inlined, source.span, fused.is_some());
        }
        fused
    }

    /// Form 3 (PS04): `P[index]` reads one element of a comprehension that no local holds.
    fn try_fuse_indexed_producer(
        &mut self,
        base: &TypedExpr,
        index: &TypedExpr,
        result_ty: &Type,
        span: Span,
        aliases: &AliasEnv<'_>,
    ) -> Option<TypedExpr> {
        let base = peel_shared_ref(base);
        if matches!(base.kind, TypedExprKind::Local(_)) || !matches!(base.ty, Type::Array(_)) {
            return None;
        }
        let elem_ty = collection_elem_type(&base.ty)?;
        if elem_ty.needs_drop(&self.types()) {
            self.report_drop_elements(base, &elem_ty, aliases);
            return None;
        }
        let producer = self.match_producer(base, &elem_ty, aliases)?;
        let t_local = self.fresh_local("$fuse_t", base.ty.clone(), false, base.span);
        let read = TypedExpr {
            kind: TypedExprKind::Index(
                Box::new(TypedExpr {
                    kind: TypedExprKind::Local(t_local.id),
                    ty: base.ty.clone(),
                    span: base.span,
                }),
                Box::new(index.clone()),
            ),
            ty: result_ty.clone(),
            span,
        };
        let plan = self.find_view_consumer(&t_local, &producer, &[], &read, None)?;
        let is_array_literal = producer.is_array_literal();
        let fused = self.try_execute_fusion(
            &[],
            &[],
            &t_local,
            producer,
            plan,
            result_ty,
            span,
            aliases,
            false,
        );
        if !is_array_literal || fused.is_some() {
            self.trace.finish(self.inlined, base.span, fused.is_some());
        }
        fused
    }

    /// Form 1: in a `Block`, fuse all eligible `let t = P` + consumer `C` pairs in one pass
    /// (capped at the initial binding count, PR91) using a single-pass `BlockUseIndex` and
    /// in-place suffix splicing so long `let` chains stay linear in binding count (PB59).
    fn try_fuse_in_block(
        &mut self,
        bindings: &[(Local, TypedExpr)],
        result: &TypedExpr,
        block_ty: &Type,
        block_span: Span,
        outer_aliases: &AliasEnv<'_>,
    ) -> Option<TypedExpr> {
        let max_iters = bindings.len();
        if max_iters == 0 {
            return None;
        }
        let mut owned: Option<(Vec<Binding>, TypedExpr)> = None;
        let has_collection = bindings.iter().any(|(l, _)| {
            count_binding_visit(1);
            !l.mutable && !self.fn_mutated.contains(&l.id) && collection_elem_type(&l.ty).is_some()
        });
        if has_collection {
            let mut prefix_pos: IndexedBindings = HashMap::with_capacity(bindings.len());
            for (pos, (l, _)) in bindings.iter().enumerate() {
                if !l.mutable && !self.fn_mutated.contains(&l.id) {
                    prefix_pos.insert(l.id, pos);
                }
            }
            let mut use_index = BlockUseIndex::build(bindings, result, &self.fn_mutated);
            let mut failed_producers: std::collections::HashSet<usize> =
                std::collections::HashSet::new();
            let mut scan_limit = bindings.len();
            let mut iters_left = max_iters;

            while scan_limit > 0 && iters_left > 0 {
                let p_idx = scan_limit - 1;
                scan_limit = p_idx;
                count_binding_visit(1);

                let (cur_bindings, cur_result): (&[Binding], &TypedExpr) = match &owned {
                    Some((b, r)) => (b.as_slice(), r),
                    None => (bindings, result),
                };
                let (t_local, p_init) = &cur_bindings[p_idx];
                if t_local.mutable || self.fn_mutated.contains(&t_local.id) {
                    continue;
                }
                let Some(elem_ty) = collection_elem_type(&t_local.ty) else {
                    continue;
                };
                if failed_producers.contains(&t_local.id) {
                    continue;
                }
                if self.elem_drop_forbidden(&elem_ty) {
                    self.report_drop_elements(p_init, &elem_ty, outer_aliases);
                    continue;
                }

                let local_aliases = outer_aliases.with_prefix(&prefix_pos, cur_bindings, p_idx);

                // Match either a self-contained P1/P2 expression, a `Vec.to_array` /
                // `Vec.__into_array` of a preceding single-use P1 builder binding, or a flat P1
                // builder ending at `p_idx`.
                let (splice_start, pulled_outer, producer) =
                    if let Some(p) = self.match_producer(p_init, &elem_ty, &local_aliases) {
                        (p_idx, Vec::new(), p)
                    } else if p_idx > 0
                        && let Some((Builtin::VecToArray | Builtin::VecIntoArray, _, [vec_arg])) =
                            match_builtin_call(peel_shared_ref(p_init), self.module)
                        && let TypedExprKind::Local(v_id) = peel_shared_ref(vec_arg).kind
                        && cur_bindings[p_idx - 1].0.id == v_id
                        && !cur_bindings[p_idx - 1].0.mutable
                        && !self.fn_mutated.contains(&v_id)
                        && !use_index.is_used_after(v_id, p_idx)
                        && let Some(p) = self.match_p1(
                            &cur_bindings[p_idx - 1].1,
                            &elem_ty,
                            &outer_aliases.with_prefix(&prefix_pos, cur_bindings, p_idx - 1),
                        )
                    {
                        (p_idx - 1, Vec::new(), p)
                    } else if let Some((b_idx, pulled, b_id, p)) =
                        self.match_flat_p1(&cur_bindings[..p_idx], p_init, &elem_ty)
                    {
                        if use_index.is_used_after(b_id, p_idx) {
                            continue;
                        }
                        (b_idx, pulled, p)
                    } else {
                        continue;
                    };

                // Find the consumer statement or result that consumes `t_local.id` (directly,
                // inside a nested `Block` result left by `simplify::run`, or via a consumer call).
                let suffix = &cur_bindings[p_idx + 1..];
                let inlined_owned: Option<(Vec<Binding>, TypedExpr)> =
                    if use_index.has_trivial_alias_after(t_local.id, p_idx) {
                        Some(inline_aliases_of(
                            t_local.id,
                            suffix,
                            cur_result,
                            &self.fn_mutated,
                        ))
                    } else {
                        None
                    };
                let (after_bindings, after_res, use_hint): (
                    &[Binding],
                    &TypedExpr,
                    Option<(&BlockUseIndex, usize)>,
                ) = match &inlined_owned {
                    Some((b, r)) => (b.as_slice(), r, None),
                    None => (suffix, cur_result, Some((&use_index, p_idx + 1))),
                };

                let Some(plan) = self
                    .find_single_consumer(
                        t_local.id,
                        &producer,
                        after_bindings,
                        after_res,
                        &local_aliases,
                        use_hint,
                    )
                    .or_else(|| {
                        self.find_single_consumer_call(
                            t_local.id,
                            &t_local.ty,
                            &producer,
                            after_bindings,
                            after_res,
                            &local_aliases,
                            use_hint,
                        )
                    })
                    .or_else(|| {
                        if let TypedExprKind::Block {
                            bindings: inner_b,
                            result: inner_r,
                        } = &after_res.kind
                            && use_hint.is_none_or(|(idx, _)| idx.result_mentions(t_local.id) > 0)
                        {
                            let mut combined = after_bindings.to_vec();
                            combined.extend(inner_b.iter().cloned());
                            let (flat_after, flat_result) =
                                inline_aliases_of(t_local.id, &combined, inner_r, &self.fn_mutated);
                            self.find_single_consumer(
                                t_local.id,
                                &producer,
                                &flat_after,
                                &flat_result,
                                &local_aliases,
                                None,
                            )
                            .or_else(|| {
                                self.find_single_consumer_call(
                                    t_local.id,
                                    &t_local.ty,
                                    &producer,
                                    &flat_after,
                                    &flat_result,
                                    &local_aliases,
                                    None,
                                )
                            })
                        } else {
                            None
                        }
                    })
                    .or_else(|| {
                        self.find_view_consumer(
                            t_local,
                            &producer,
                            after_bindings,
                            after_res,
                            use_hint,
                        )
                    })
                else {
                    if !producer.is_array_literal() {
                        self.report_unconsumed(
                            p_init.span,
                            t_local.id,
                            after_bindings,
                            after_res,
                            use_hint,
                        );
                    }
                    failed_producers.insert(t_local.id);
                    continue;
                };

                let is_array_literal = producer.is_array_literal();
                let consumer_target_id = plan.consumer_binding_local.as_ref().map(|l| l.id);
                // Apply E1-E7 and build ONLY the replacement suffix (avoiding O(N) clones of
                // the untouched `cur_bindings[..splice_start]` prefix on every step).
                let fused = self.try_execute_fusion(
                    &pulled_outer,
                    &cur_bindings[..splice_start],
                    t_local,
                    producer,
                    plan,
                    block_ty,
                    block_span,
                    &local_aliases,
                    true,
                );
                if !is_array_literal || fused.is_some() {
                    self.trace
                        .finish(self.inlined, p_init.span, fused.is_some());
                }
                let Some(fused) = fused else {
                    failed_producers.insert(t_local.id);
                    continue;
                };
                iters_left -= 1;
                if let Some(cid) = consumer_target_id {
                    failed_producers.remove(&cid);
                }

                // Splice the replacement suffix into `owned` and update `prefix_pos` + `use_index`
                // incrementally in O(|old_suffix| + |new_suffix|).
                if splice_start == 0 && !matches!(fused.kind, TypedExprKind::Block { .. }) {
                    return Some(fused);
                }
                let (vec_b, res_e) =
                    owned.get_or_insert_with(|| (bindings.to_vec(), result.clone()));
                let (suffix_b, suffix_r) = match fused.kind {
                    TypedExprKind::Block {
                        bindings: sb,
                        result: sr,
                    } => (sb, *sr),
                    other => (
                        Vec::new(),
                        TypedExpr {
                            kind: other,
                            ty: fused.ty,
                            span: fused.span,
                        },
                    ),
                };
                let old_tail: Vec<Binding> = vec_b.drain(splice_start..).collect();
                for (l, _) in &old_tail {
                    if prefix_pos
                        .get(&l.id)
                        .is_some_and(|&pos| pos >= splice_start)
                    {
                        prefix_pos.remove(&l.id);
                    }
                }
                let mut next_scan = splice_start;
                for (rel, (l, _)) in suffix_b.iter().enumerate() {
                    let abs_pos = splice_start + rel;
                    if !l.mutable && !self.fn_mutated.contains(&l.id) {
                        prefix_pos.insert(l.id, abs_pos);
                        if collection_elem_type(&l.ty).is_some()
                            && !failed_producers.contains(&l.id)
                        {
                            next_scan = abs_pos + 1;
                        }
                    }
                }
                vec_b.extend(suffix_b);
                *res_e = suffix_r;
                use_index.replace_suffix(
                    splice_start,
                    &old_tail,
                    &vec_b[splice_start..],
                    res_e,
                    &self.fn_mutated,
                );
                scan_limit = next_scan;
            }
        }
        // PS09 (FP-D11): also check flattened 2-builder partition ending in a tuple `Match`
        // (after `simplify::run` flattens `Array.partition`'s block into the enclosing block).
        let part = match &owned {
            Some((b, r)) => {
                self.try_fuse_flat_partition_block(b, r, block_ty, block_span, outer_aliases)
            }
            None => self.try_fuse_flat_partition_block(
                bindings,
                result,
                block_ty,
                block_span,
                outer_aliases,
            ),
        };
        if part.is_some() {
            return part;
        }
        // PS09 (FP-D15 / FP-D08): fuse >= 2 adjacent independent pure reductions over the same
        // immutable array/slice in this block into a single pass.
        let horiz = match &owned {
            Some((b, r)) => self.try_fuse_horizontal_reductions_in_block(
                b,
                r,
                block_ty,
                block_span,
                outer_aliases,
            ),
            None => self.try_fuse_horizontal_reductions_in_block(
                bindings,
                result,
                block_ty,
                block_span,
                outer_aliases,
            ),
        };
        if horiz.is_some() {
            return horiz;
        }
        owned.map(|(b, r)| TypedExpr {
            kind: TypedExprKind::Block {
                bindings: b,
                result: Box::new(r),
            },
            ty: block_ty.clone(),
            span: block_span,
        })
    }

    /// Form 2: direct `consumer(..., P, ...)` or `P |> consumer ...`.
    fn try_fuse_consumer_call(
        &mut self,
        callee: &TypedExpr,
        args: &[TypedExpr],
        is_pipe: bool,
        result_ty: &Type,
        call_span: Span,
        aliases: &AliasEnv<'_>,
    ) -> Option<TypedExpr> {
        if !self.options.wasm_limited_heap
            && let Some((sep_opt, parts_arg)) = self.extract_string_join_call(callee, args)
        {
            return self.try_fuse_string_join_call(
                sep_opt, parts_arg, is_pipe, result_ty, call_span, aliases,
            );
        }
        if let Some((builtin, _)) = resolve_callee_builtin(callee, self.module)
            && matches!(
                builtin,
                Builtin::ListMap
                    | Builtin::ListMapRef
                    | Builtin::ListFoldRef
                    | Builtin::ListToArray
            )
        {
            return self.try_fuse_builtin_consumer_call(
                builtin, args, is_pipe, result_ty, call_span, aliases,
            );
        }
        let TypedExprKind::Function(FunctionRef::User(fn_id)) = callee.kind else {
            return None;
        };
        if !self.can_expand_fn_ignoring_recursion(fn_id) {
            return None;
        }
        let func = &self.module.functions[fn_id];
        if args.len() != func.parameters.len() {
            return None;
        }
        // Only consider arguments that are collections whose element type has no drop.
        for param_idx in (0..args.len()).rev() {
            let arg_expr = peel_shared_ref(&args[param_idx]);
            let Some(elem_ty) = collection_elem_type(&arg_expr.ty) else {
                continue;
            };
            if self.elem_drop_forbidden(&elem_ty) {
                self.report_drop_elements(arg_expr, &elem_ty, aliases);
                continue;
            }
            let Some(producer) = self.match_producer(arg_expr, &elem_ty, aliases) else {
                continue;
            };
            let types = self.types();
            if args.iter().enumerate().any(|(i, arg)| {
                i != param_idx && arg_lends_inner_temporary(self.module, arg, &types)
            }) {
                continue;
            }

            // Expand consumer body (peeling trivial forwarding wrappers, or recognizing a
            // forward-sequential self-tail-recursive consumer for FP-D14).
            let orig_moved: Vec<bool> = self.module.functions[fn_id]
                .parameters
                .iter()
                .map(|p| !matches!(p.ty, Type::Reference(..)))
                .collect();
            let Some((c_body, c_params)) =
                self.expand_consumer_fn_for_fusion(fn_id, args, param_idx, call_span)
            else {
                continue;
            };
            if c_params.len() != args.len() {
                continue;
            }
            let t_param = &c_params[param_idx];
            let mut setup_bindings: Vec<(Local, TypedExpr)> = Vec::new();
            let mut local_aliases = aliases.child();
            let mut param_map: BTreeMap<usize, usize> = BTreeMap::new();
            let mut mutated = BTreeSet::new();

            // Create fresh local IDs for all consumer parameters.
            let mut prod_start = 0usize;
            let mut last_start = 0usize;
            let mut last_len = 0usize;
            let mut prod_wrapped = false;
            for (i, param) in c_params.iter().enumerate() {
                let iter_start = setup_bindings.len();
                let fresh =
                    self.fresh_local(&param.name, param.ty.clone(), param.mutable, param.span);
                param_map.insert(param.id, fresh.id);
                if param.mutable {
                    mutated.insert(fresh.id);
                }
                if i == param_idx {
                    prod_start = iter_start;
                    let t_val = match (&param.ty, &arg_expr.ty) {
                        (Type::Reference(_, false), ty) if !matches!(ty, Type::Reference(..)) => {
                            let val_local = self.fresh_local(
                                &format!("$fuse_t_{}", param.name),
                                ty.clone(),
                                false,
                                param.span,
                            );
                            let borrow = TypedExpr {
                                kind: TypedExprKind::Borrow(
                                    Box::new(TypedExpr {
                                        kind: TypedExprKind::Local(val_local.id),
                                        ty: ty.clone(),
                                        span: param.span,
                                    }),
                                    false,
                                ),
                                ty: param.ty.clone(),
                                span: param.span,
                            };
                            setup_bindings.push((val_local, arg_expr.clone()));
                            setup_bindings.push((fresh, borrow));
                            prod_wrapped = true;
                            None
                        }
                        _ => Some(fresh),
                    };
                    if let Some(t_local) = t_val {
                        setup_bindings.push((t_local, arg_expr.clone()));
                    }
                } else {
                    let arg = args[i].clone();
                    let is_mut = fresh.mutable;
                    let fresh_id = fresh.id;
                    let alias = self.push_param_binding(
                        &mut setup_bindings,
                        fresh,
                        unborrow_operand(arg.clone()),
                        orig_moved[i],
                    );
                    if !is_mut {
                        local_aliases.insert_owned(fresh_id, alias.unwrap_or(arg));
                    }
                }
                if i + 1 == c_params.len() {
                    last_start = iter_start;
                    last_len = setup_bindings.len() - iter_start;
                }
            }

            // Order setup bindings cleanly: for `Call`, left-to-right; for `Pipe`, last argument
            // (`lhs`) first, then partial arguments in left-to-right order.
            let t_setup_idx = if is_pipe && last_start > 0 && last_len > 0 {
                setup_bindings.rotate_left(last_start);
                if prod_start == last_start {
                    0
                } else {
                    prod_start + last_len
                }
            } else {
                prod_start
            };

            let mut remapped_body = c_body;
            ce_inline::remap_expr(
                &mut remapped_body,
                &mut param_map,
                self.next_local,
                &mut mutated,
            );

            // Split the remapped consumer body into bindings + result.
            let (mut c_bindings, c_result) = match remapped_body.kind {
                TypedExprKind::Block { bindings, result } => (bindings, *result),
                _ => (Vec::new(), remapped_body),
            };

            // Determine the exact `t_local` bound to the producer (unwrap the `ref` alias if any).
            let (prod_local_id, extra_ref_alias) = if prod_wrapped {
                let prod_id = setup_bindings[t_setup_idx].0.id;
                let ref_id = setup_bindings[t_setup_idx + 1].0.id;
                (prod_id, Some(ref_id))
            } else {
                (setup_bindings[t_setup_idx].0.id, None)
            };
            if let Some(ref_id) = extra_ref_alias {
                // Substitute `ref_id` uses with `Borrow(Local(prod_local_id), false)` so E1 sees
                // a single `t` directly.
                let borrow_prod = TypedExpr {
                    kind: TypedExprKind::Borrow(
                        Box::new(TypedExpr {
                            kind: TypedExprKind::Local(prod_local_id),
                            ty: arg_expr.ty.clone(),
                            span: call_span,
                        }),
                        false,
                    ),
                    ty: t_param.ty.clone(),
                    span: call_span,
                };
                for (_, init) in &mut c_bindings {
                    substitute_local(init, ref_id, &borrow_prod);
                }
                let mut c_res = c_result;
                substitute_local(&mut c_res, ref_id, &borrow_prod);
                setup_bindings.remove(t_setup_idx + 1);
                let prefix = &setup_bindings[..t_setup_idx];
                let prod_local = &setup_bindings[t_setup_idx].0;
                let mut after = setup_bindings[t_setup_idx + 1..].to_vec();
                after.extend(c_bindings);
                let Some(plan) = self
                    .find_single_consumer(
                        prod_local_id,
                        &producer,
                        &after,
                        &c_res,
                        &local_aliases,
                        None,
                    )
                    .or_else(|| {
                        self.find_view_consumer(prod_local, &producer, &after, &c_res, None)
                    })
                else {
                    if !producer.is_array_literal() {
                        self.report_unconsumed(arg_expr.span, prod_local_id, &after, &c_res, None);
                    }
                    continue;
                };
                let is_array_literal = producer.is_array_literal();
                let fused = self.try_execute_fusion(
                    prefix,
                    &[],
                    prod_local,
                    producer,
                    plan,
                    result_ty,
                    call_span,
                    &local_aliases,
                    false,
                );
                if !is_array_literal || fused.is_some() {
                    self.trace
                        .finish(self.inlined, arg_expr.span, fused.is_some());
                }
                if fused.is_some() {
                    return fused;
                }
            } else {
                let prefix = &setup_bindings[..t_setup_idx];
                let prod_local = &setup_bindings[t_setup_idx].0;
                let mut after = setup_bindings[t_setup_idx + 1..].to_vec();
                after.extend(c_bindings);
                let Some(plan) = self
                    .find_single_consumer(
                        prod_local_id,
                        &producer,
                        &after,
                        &c_result,
                        &local_aliases,
                        None,
                    )
                    .or_else(|| {
                        self.find_view_consumer(prod_local, &producer, &after, &c_result, None)
                    })
                else {
                    if !producer.is_array_literal() {
                        self.report_unconsumed(
                            arg_expr.span,
                            prod_local_id,
                            &after,
                            &c_result,
                            None,
                        );
                    }
                    continue;
                };
                let is_array_literal = producer.is_array_literal();
                let fused = self.try_execute_fusion(
                    prefix,
                    &[],
                    prod_local,
                    producer,
                    plan,
                    result_ty,
                    call_span,
                    &local_aliases,
                    false,
                );
                if !is_array_literal || fused.is_some() {
                    self.trace
                        .finish(self.inlined, arg_expr.span, fused.is_some());
                }
                if fused.is_some() {
                    return fused;
                }
            }
        }
        None
    }

    /// The body and the parameters of `fn_id` as a copy in place of the call at `site`. Behind a
    /// forwarding wrapper they are the ones of the function that it calls, a copy in place of the
    /// call in the wrapper.
    /// Expands a consumer function for fusion: non-recursive functions use `expand_fn_for_fusion`,
    /// and forward-sequential self-tail-recursive array consumers (`FP-D14`, e.g. user-defined
    /// `my_fold f acc i xs`) are lowered into an equivalent `ForRange(0 ..< xs.length)` loop.
    fn expand_consumer_fn_for_fusion(
        &mut self,
        fn_id: usize,
        args: &[TypedExpr],
        param_idx: usize,
        site: Span,
    ) -> Option<(TypedExpr, Vec<Local>)> {
        if !self.recursive.get(fn_id).copied().unwrap_or(true) {
            return self.expand_fn_for_fusion(fn_id, site);
        }
        self.expand_self_tail_seq_consumer(fn_id, args, param_idx, site)
    }

    /// PS07 (FP-D14): recognizes a self-tail-recursive function whose sole recursion increments an
    /// `i64` index from `0` by `1` while reading `xs[i]` until `i >= xs.length`, and synthesizes an
    /// equivalent non-recursive `ForRange` consumer body over the same parameters.
    fn expand_self_tail_seq_consumer(
        &mut self,
        fn_id: usize,
        args: &[TypedExpr],
        param_idx: usize,
        site: Span,
    ) -> Option<(TypedExpr, Vec<Local>)> {
        if !self.can_expand_fn_ignoring_recursion(fn_id) {
            return None;
        }
        let func = &self.module.functions[fn_id];
        if func.parameters.len() != args.len() {
            return None;
        }
        let xs_param = &func.parameters[param_idx];
        let is_array_param = match &xs_param.ty {
            Type::Array(_) => true,
            Type::Reference(inner, false) => matches!(inner.as_ref(), Type::Array(_)),
            _ => false,
        };
        if xs_param.mutable || !is_array_param {
            return None;
        }
        let types = self.types();
        let plan = crate::self_tail::plan(fn_id, func, &types)?;
        if !plan.has_jumps()
            || plan.has_non_jump_self()
            || plan.param_role(param_idx) != crate::self_tail::ParamRole::Invariant
        {
            return None;
        }

        let mut root_body = &func.body;
        while let TypedExprKind::Block { bindings, result } = &root_body.kind
            && bindings.is_empty()
        {
            root_body = result.as_ref();
        }
        let TypedExprKind::If {
            condition,
            then_branch,
            else_branch,
        } = &root_body.kind
        else {
            return None;
        };

        let (idx_pos, len_expr, exit_in_then) =
            match_seq_bound_cond(condition, xs_param.id, &func.parameters, &plan, args)?;
        let idx_param = &func.parameters[idx_pos];
        let (exit_branch, step_branch) = if exit_in_then {
            (then_branch.as_ref(), else_branch.as_ref())
        } else {
            (else_branch.as_ref(), then_branch.as_ref())
        };

        if plan.has_jump_in(exit_branch)
            || expr_has_outer_break_or_return(exit_branch, false)
            || expr_mentions_local(exit_branch, xs_param.id)
            || expr_mentions_local(exit_branch, idx_param.id)
            || expr_has_outer_break_or_return(step_branch, false)
        {
            return None;
        }

        let mut carried_indices = Vec::new();
        for (i, param) in func.parameters.iter().enumerate() {
            if i == idx_pos {
                continue;
            }
            if plan.param_role(i) == crate::self_tail::ParamRole::Carried {
                if param.mutable || param.ty.carries_loans(&types) {
                    return None;
                }
                carried_indices.push(i);
            }
        }

        let mut state_locals = Vec::with_capacity(carried_indices.len());
        let mut state_bindings = Vec::with_capacity(carried_indices.len() + 1);
        let mut state_map = BTreeMap::new();
        for &k in &carried_indices {
            let p = &func.parameters[k];
            let state =
                self.fresh_local(&format!("$fuse_st_{}", p.name), p.ty.clone(), true, p.span);
            state_map.insert(p.id, local_at(&state, p.span));
            state_bindings.push((state.clone(), local_at(p, p.span)));
            state_locals.push(state);
        }

        let loop_idx = self.fresh_local(
            &format!("$fuse_idx_{}", idx_param.name),
            Type::I64,
            false,
            idx_param.span,
        );
        let mut loop_body = self.rewrite_self_tail_step(
            step_branch,
            &plan,
            func,
            xs_param.id,
            idx_pos,
            idx_param.id,
            &carried_indices,
            &state_locals,
        )?;

        for (&param_id, replacement) in &state_map {
            substitute_local(&mut loop_body, param_id, replacement);
        }
        substitute_local(
            &mut loop_body,
            idx_param.id,
            &local_at(&loop_idx, idx_param.span),
        );

        let mut exit_expr = exit_branch.clone();
        for (&param_id, replacement) in &state_map {
            substitute_local(&mut exit_expr, param_id, replacement);
        }

        let loop_span = root_body.span;
        let loop_expr = TypedExpr {
            kind: TypedExprKind::ForRange(Box::new(TypedForRange {
                local: loop_idx,
                start: Box::new(int_lit(0, loop_span)),
                finish: Box::new(len_expr.clone()),
                step: Box::new(int_lit(1, loop_span)),
                exclusive: true,
                descending: false,
                start_open: false,
                body: Box::new(loop_body),
            })),
            ty: Type::Unit,
            span: loop_span,
        };
        let loop_unit = self.fresh_local("$fuse_rec_loop", Type::Unit, false, loop_span);
        state_bindings.push((loop_unit, loop_expr));

        let mut body = TypedExpr {
            kind: TypedExprKind::Block {
                bindings: state_bindings,
                result: Box::new(exit_expr),
            },
            ty: func.body.ty.clone(),
            span: func.body.span,
        };
        let copy = self
            .inlined
            .copy(fn_id, traps::inherits_position(func), site);
        self.inlined.place(copy, &mut body);
        Some((body, func.parameters.clone()))
    }

    #[allow(clippy::too_many_arguments)]
    fn rewrite_self_tail_step(
        &mut self,
        expr: &TypedExpr,
        plan: &crate::self_tail::Plan,
        func: &CheckedFunction,
        xs_id: usize,
        idx_pos: usize,
        idx_id: usize,
        carried_indices: &[usize],
        state_locals: &[Local],
    ) -> Option<TypedExpr> {
        if let Some(call_plan) = plan.call(expr)
            && call_plan.is_jump()
        {
            let TypedExprKind::Call(_, call_args) = &expr.kind else {
                return None;
            };
            if call_args.len() != func.parameters.len() {
                return None;
            }
            if !is_idx_plus_one(&call_args[idx_pos], idx_id) {
                return None;
            }
            for i in 0..func.parameters.len() {
                if plan.param_role(i) == crate::self_tail::ParamRole::Invariant
                    && !call_plan.forwards(i)
                {
                    return None;
                }
            }
            for &k in carried_indices {
                let mut only_indexed = true;
                let mut idx_outside = false;
                inspect_indexed_uses(
                    &call_args[k],
                    xs_id,
                    idx_id,
                    &mut only_indexed,
                    &mut idx_outside,
                );
                if !only_indexed || borrow_may_escape_iteration(&call_args[k], None, self.module) {
                    return None;
                }
            }
            if carried_indices.is_empty() {
                return Some(unit_at(expr.span));
            }
            if carried_indices.len() == 1 {
                let next_val = call_args[carried_indices[0]].clone();
                return Some(TypedExpr {
                    kind: TypedExprKind::Assign(
                        Box::new(local_at(&state_locals[0], expr.span)),
                        Box::new(next_val),
                    ),
                    ty: Type::Unit,
                    span: expr.span,
                });
            }
            let mut bindings = Vec::with_capacity(carried_indices.len() * 2);
            let mut temps = Vec::with_capacity(carried_indices.len());
            for (&k, state) in carried_indices.iter().zip(state_locals.iter()) {
                let next_val = call_args[k].clone();
                let tmp = self.fresh_local(
                    &format!("$fuse_next_{}", state.name),
                    state.ty.clone(),
                    false,
                    next_val.span,
                );
                bindings.push((tmp.clone(), next_val));
                temps.push(tmp);
            }
            for (state, tmp) in state_locals.iter().zip(temps.iter()) {
                let assign = TypedExpr {
                    kind: TypedExprKind::Assign(
                        Box::new(local_at(state, expr.span)),
                        Box::new(local_at(tmp, expr.span)),
                    ),
                    ty: Type::Unit,
                    span: expr.span,
                };
                let u = self.fresh_local("$fuse_upd", Type::Unit, false, expr.span);
                bindings.push((u, assign));
            }
            return Some(TypedExpr {
                kind: TypedExprKind::Block {
                    bindings,
                    result: Box::new(unit_at(expr.span)),
                },
                ty: Type::Unit,
                span: expr.span,
            });
        }
        match &expr.kind {
            TypedExprKind::Block { bindings, result } => {
                for (_, init) in bindings {
                    if plan.has_jump_in(init) {
                        return None;
                    }
                    let mut only_indexed = true;
                    let mut idx_outside = false;
                    inspect_indexed_uses(init, xs_id, idx_id, &mut only_indexed, &mut idx_outside);
                    if !only_indexed || borrow_may_escape_iteration(init, None, self.module) {
                        return None;
                    }
                }
                let next_res = self.rewrite_self_tail_step(
                    result,
                    plan,
                    func,
                    xs_id,
                    idx_pos,
                    idx_id,
                    carried_indices,
                    state_locals,
                )?;
                Some(TypedExpr {
                    kind: TypedExprKind::Block {
                        bindings: bindings.clone(),
                        result: Box::new(next_res),
                    },
                    ty: Type::Unit,
                    span: expr.span,
                })
            }
            TypedExprKind::If {
                condition,
                then_branch,
                else_branch,
            } => {
                if plan.has_jump_in(condition) {
                    return None;
                }
                let mut only_indexed = true;
                let mut idx_outside = false;
                inspect_indexed_uses(
                    condition,
                    xs_id,
                    idx_id,
                    &mut only_indexed,
                    &mut idx_outside,
                );
                if !only_indexed || borrow_may_escape_iteration(condition, None, self.module) {
                    return None;
                }
                let then_step = self.rewrite_self_tail_step(
                    then_branch,
                    plan,
                    func,
                    xs_id,
                    idx_pos,
                    idx_id,
                    carried_indices,
                    state_locals,
                )?;
                let else_step = self.rewrite_self_tail_step(
                    else_branch,
                    plan,
                    func,
                    xs_id,
                    idx_pos,
                    idx_id,
                    carried_indices,
                    state_locals,
                )?;
                Some(TypedExpr {
                    kind: TypedExprKind::If {
                        condition: condition.clone(),
                        then_branch: Box::new(then_step),
                        else_branch: Box::new(else_step),
                    },
                    ty: Type::Unit,
                    span: expr.span,
                })
            }
            _ => None,
        }
    }

    fn expand_fn_for_fusion(
        &mut self,
        mut fn_id: usize,
        site: Span,
    ) -> Option<(TypedExpr, Vec<Local>)> {
        if !self.can_expand_fn(fn_id) {
            return None;
        }
        let func = &self.module.functions[fn_id];
        let mut copy = self
            .inlined
            .copy(fn_id, traps::inherits_position(func), site);
        // Peel trivial forwarding wrappers like `Array.filter p v = Array.where p v`.
        let mut cur_params = func.parameters.clone();
        let mut cur_body = func.body.clone();
        let mut leading_blocks: Vec<(Vec<Binding>, Vec<usize>)> = Vec::new();
        for _ in 0..MAX_FORWARD_DEPTH {
            let (call_expr, prefix_opt) = match &cur_body.kind {
                TypedExprKind::Call(..) => (&cur_body, None),
                TypedExprKind::Block { bindings, result }
                    if matches!(result.kind, TypedExprKind::Call(..)) =>
                {
                    (result.as_ref(), Some(bindings.clone()))
                }
                _ => break,
            };
            let TypedExprKind::Call(callee, call_args) = &call_expr.kind else {
                unreachable!()
            };
            let TypedExprKind::Function(FunctionRef::User(next_id)) = callee.kind else {
                break;
            };
            if next_id == fn_id || !self.can_expand_fn(next_id) {
                break;
            }
            let next_fn = &self.module.functions[next_id];
            if call_args.len() != next_fn.parameters.len() || call_args.len() != cur_params.len() {
                break;
            }
            let all_params = call_args
                .iter()
                .zip(cur_params.iter())
                .zip(next_fn.parameters.iter())
                .all(|((arg, param), next_param)| {
                    matches!(peel_shared_ref(arg).kind, TypedExprKind::Local(id) if id == param.id)
                        && (next_param.ty == param.ty
                            || (!matches!(param.ty, Type::Reference(..))
                                && matches!(
                                    &next_param.ty,
                                    Type::Reference(inner, false) if inner.as_ref() == &param.ty
                                )))
                });
            if !all_params {
                break;
            }
            if let Some(mut prefix) = prefix_opt {
                for (l, e) in &mut prefix {
                    l.span = self.inlined.placed(copy, l.span);
                    self.inlined.place(copy, e);
                }
                let hop_param_ids: Vec<usize> = cur_params.iter().map(|p| p.id).collect();
                leading_blocks.push((prefix, hop_param_ids));
            }
            fn_id = next_id;
            let forwarded = self.inlined.placed(copy, call_expr.span);
            copy = self
                .inlined
                .copy(next_id, traps::inherits_position(next_fn), forwarded);
            cur_params = next_fn.parameters.clone();
            cur_body = next_fn.body.clone();
        }
        self.inlined.place(copy, &mut cur_body);
        for parameter in &mut cur_params {
            parameter.span = self.inlined.placed(copy, parameter.span);
        }
        if !leading_blocks.is_empty() {
            let mut combined: Vec<Binding> = Vec::new();
            for (mut prefix, hop_param_ids) in leading_blocks {
                let mut remap: BTreeMap<usize, usize> = hop_param_ids
                    .into_iter()
                    .zip(cur_params.iter().map(|p| p.id))
                    .collect();
                for (local, init) in &mut prefix {
                    freshen_expr(init, &mut remap, self.next_local);
                    let new_id = *self.next_local;
                    *self.next_local = self.next_local.saturating_add(1);
                    remap.insert(local.id, new_id);
                    local.id = new_id;
                }
                combined.extend(prefix);
            }
            let result = match cur_body.kind {
                TypedExprKind::Block { bindings, result } => {
                    combined.extend(bindings);
                    *result
                }
                _ => cur_body,
            };
            let ty = result.ty.clone();
            let span = result.span;
            cur_body = TypedExpr {
                kind: TypedExprKind::Block {
                    bindings: combined,
                    result: Box::new(result),
                },
                ty,
                span,
            };
        }
        Some((cur_body, cur_params))
    }

    fn match_producer(
        &mut self,
        expr: &TypedExpr,
        elem_ty: &Type,
        aliases: &AliasEnv<'_>,
    ) -> Option<Producer> {
        // Preserve `Dereference(Slice)` so `match_p2` recognizes owned slice copies
        // (`deref (ref xs[a ..< b])`) without matching borrowed `Slice` bindings.
        let expr = if matches!(
            &expr.kind,
            TypedExprKind::Dereference(inner)
                if matches!(peel_shared_ref(inner).kind, TypedExprKind::Slice { .. })
        ) {
            expr
        } else {
            peel_shared_ref(expr)
        };
        // 1. Direct P2: `NewArray` / `NewList`.
        if let Some(p) = self.match_p2(expr, elem_ty, aliases) {
            return Some(p);
        }
        // 2. Direct P1: builder `Block`.
        if let Some(p) = self.match_p1(expr, elem_ty, aliases) {
            return Some(p);
        }
        // 2b. Small array literal `[e0, e1, ...]` as a bounded P1 builder (PS08 / FP-D04:
        // enables `Array.collect (\v -> [v, v + 1]) |> Array.sum` to fuse with 0 allocations).
        if let Some(p) = self.match_array_literal_p1(expr, elem_ty, aliases) {
            return Some(p);
        }
        // 3. Call to a producer-returning function (e.g. `Array.map`, `Array.filter`, `Array.scan`)
        //    or a builtin list producer (`List.map`, `List.mapr`, `List.rev`, `List.to_array`).
        if let TypedExprKind::Call(callee, args) = &expr.kind {
            if let Some((builtin, _)) = resolve_callee_builtin(callee, self.module) {
                if matches!(builtin, Builtin::VecToArray | Builtin::VecIntoArray)
                    && let [inner] = args.as_slice()
                {
                    return self.match_producer(inner, elem_ty, aliases);
                }
                if matches!(
                    builtin,
                    Builtin::ListMap
                        | Builtin::ListMapRef
                        | Builtin::ListReverse
                        | Builtin::ListToArray
                ) {
                    return self
                        .match_builtin_producer(builtin, args, elem_ty, aliases, false, expr.span);
                }
            }
            if let TypedExprKind::Function(FunctionRef::User(fn_id)) = callee.kind {
                return self.match_producer_call(fn_id, args, elem_ty, aliases, false, expr.span);
            }
        }
        if let TypedExprKind::Binary(BinaryOp::Pipe, lhs, rhs) = &expr.kind
            && let Some((callee, partial)) = pipe_call_parts(rhs)
        {
            let mut args = partial.to_vec();
            args.push((**lhs).clone());
            if let Some((builtin, _)) = resolve_callee_builtin(callee, self.module) {
                if matches!(builtin, Builtin::VecToArray | Builtin::VecIntoArray)
                    && let [inner] = args.as_slice()
                {
                    return self.match_producer(inner, elem_ty, aliases);
                }
                if matches!(
                    builtin,
                    Builtin::ListMap
                        | Builtin::ListMapRef
                        | Builtin::ListReverse
                        | Builtin::ListToArray
                ) {
                    return self
                        .match_builtin_producer(builtin, &args, elem_ty, aliases, true, expr.span);
                }
            }
            if let TypedExprKind::Function(FunctionRef::User(fn_id)) = callee.kind {
                return self.match_producer_call(fn_id, &args, elem_ty, aliases, true, expr.span);
            }
        }
        None
    }

    /// PS12 (FP-H01, FP-H04): matches builtin list producers (`List.map`, `List.mapr`, `List.rev`,
    /// `List.to_array`) as bounded `Producer::Builder` stages over `ForEach` (forward or reverse
    /// chunk scan via `List.__rev_scan`), preserving A31 / PR71 D9 loan safety.
    fn match_builtin_producer(
        &mut self,
        builtin: Builtin,
        args: &[TypedExpr],
        elem_ty: &Type,
        aliases: &AliasEnv<'_>,
        is_pipe: bool,
        site: Span,
    ) -> Option<Producer> {
        let types = self.types();
        if elem_ty.carries_loans(&types)
            || args
                .iter()
                .any(|arg| arg_lends_inner_temporary(self.module, arg, &types))
        {
            return None;
        }
        let (list_arg, callback_arg) = match (builtin, args) {
            (Builtin::ListMap | Builtin::ListMapRef, [f, xs]) => (xs, Some(f)),
            (Builtin::ListReverse | Builtin::ListToArray, [xs]) => (xs, None),
            _ => return None,
        };
        // PS01 (`llvm_accumulate`) promotes `cons`-accumulated locals followed by `List.rev` into
        // a forward `Vec`, eliminating both `List.cons` chunks and `List.rev`. Yield to PS01 when
        // the reversed list comes from a `List.cons` accumulator in this function.
        if builtin == Builtin::ListReverse && self.is_cons_accumulated_list(list_arg, aliases) {
            return None;
        }
        let src_elem_ty = collection_elem_type(&peel_shared_ref(list_arg).ty)?;
        let list_ty = Type::List(Box::new(src_elem_ty.clone()));
        let ref_list_ty = Type::Reference(Box::new(list_ty.clone()), false);

        // Bind the source list in `prefix_bindings` unless it is already an immutable local or
        // shared borrow of an immutable local (matching `match_producer_call`).
        let mut src_bindings: Vec<Binding> = Vec::new();
        let unb_list = unborrow_operand(list_arg.clone());
        let src_expr = if is_trivial_local_or_shared_ref(&unb_list, &self.fn_mutated) {
            unb_list
        } else {
            let src_local =
                self.fresh_local("$fuse_lsrc", ref_list_ty.clone(), false, list_arg.span);
            self.push_param_binding(&mut src_bindings, src_local.clone(), unb_list, false);
            local_at(&src_local, list_arg.span)
        };
        let src_deref = autoderef_expr(src_expr.clone());
        let cap_expr = TypedExpr {
            kind: TypedExprKind::Length(Box::new(src_deref.clone())),
            ty: Type::I64,
            span: site,
        };
        let b_local =
            self.fresh_local("$fuse_lb", Type::Vec(Box::new(elem_ty.clone())), true, site);
        let item_local = self.fresh_local("$fuse_lx", src_elem_ty.clone(), false, site);
        let owner_local = self.fresh_local("$enumerable", list_ty.clone(), false, site);

        let mut cb_bindings: Vec<Binding> = Vec::new();
        let mut cb_aliased_drop = DropTiming::Unaffected;
        let (for_source, push_val) = match builtin {
            Builtin::ListReverse => {
                let ref_arg = ensure_shared_ref(src_expr, &ref_list_ty, site);
                let rev_call = make_list_rev_scan(src_elem_ty.clone(), ref_arg, site);
                let rev_source = autoderef_expr(rev_call);
                (rev_source, local_at(&item_local, site))
            }
            Builtin::ListToArray => (src_deref, local_at(&item_local, site)),
            Builtin::ListMap | Builtin::ListMapRef => {
                let by_ref = builtin == Builtin::ListMapRef;
                let cb = callback_arg.expect("List.map/mapr takes callback");
                let arg_val = if by_ref {
                    TypedExpr {
                        kind: TypedExprKind::Borrow(Box::new(local_at(&item_local, site)), false),
                        ty: Type::Reference(Box::new(src_elem_ty.clone()), false),
                        span: site,
                    }
                } else {
                    local_at(&item_local, site)
                };
                let mapped = if let Some(inst) = self.instantiate_callback_fn(cb, 1, aliases, false)
                {
                    let InstantiatedCallback {
                        params,
                        mut body,
                        cap_bindings: caps,
                        aliased_drop_timing,
                    } = inst;
                    cb_bindings.extend(caps);
                    cb_aliased_drop = cb_aliased_drop.max(aliased_drop_timing);
                    let p = &params[0];
                    if p.mutable {
                        TypedExpr {
                            kind: TypedExprKind::Block {
                                bindings: vec![(p.clone(), arg_val)],
                                result: Box::new(body),
                            },
                            ty: elem_ty.clone(),
                            span: site,
                        }
                    } else {
                        substitute_local(&mut body, p.id, &arg_val);
                        body
                    }
                } else {
                    let f_local = self.fresh_local("$fuse_lf", cb.ty.clone(), false, cb.span);
                    self.push_param_binding(
                        &mut cb_bindings,
                        f_local.clone(),
                        unborrow_operand(cb.clone()),
                        true,
                    );
                    TypedExpr {
                        kind: TypedExprKind::Call(
                            Box::new(local_at(&f_local, cb.span)),
                            vec![arg_val],
                        ),
                        ty: elem_ty.clone(),
                        span: site,
                    }
                };
                if by_ref && borrow_may_escape_iteration(&mapped, Some(item_local.id), self.module)
                {
                    return None;
                }
                (src_deref, mapped)
            }
            _ => return None,
        };

        // Preserve argument evaluation order: for `Pipe`, list precedes callback; for `Call`,
        // callback precedes list.
        let mut prefix_bindings = Vec::with_capacity(src_bindings.len() + cb_bindings.len());
        if is_pipe {
            prefix_bindings.extend(src_bindings);
            prefix_bindings.extend(cb_bindings);
        } else {
            prefix_bindings.extend(cb_bindings);
            prefix_bindings.extend(src_bindings);
        }

        let push = make_vec_push_within(elem_ty.clone(), push_val, &b_local, site);
        let loop_expr = TypedExpr {
            kind: TypedExprKind::ForEach(Box::new(crate::check::TypedForEach {
                owner: owner_local,
                local: item_local,
                source: Box::new(for_source),
                body: Box::new(push),
            })),
            ty: Type::Unit,
            span: site,
        };
        let loop_local = self.fresh_local("$fuse_ll", Type::Unit, false, site);
        let body_bindings = vec![(loop_local, loop_expr)];
        let types = self.module.types();
        let delayed_drop = bindings_drop_timing(self.module, &prefix_bindings, aliases, &types)
            .max(cb_aliased_drop);
        Some(Producer::Builder {
            prefix_bindings,
            builder_id: b_local.id,
            cap: Some(cap_expr),
            prior_try_elem: None,
            cap_span: Some(site),
            body_bindings,
            elem_ty: elem_ty.clone(),
            push_count: 1,
            has_prior_heap_check: false,
            is_array_literal: false,
            exact_len: true,
            delayed_drop,
            span: site,
        })
    }

    fn is_cons_accumulated_list(&self, expr: &TypedExpr, aliases: &AliasEnv<'_>) -> bool {
        let peeled = peel_shared_ref(expr);
        if let TypedExprKind::Local(id) = peeled.kind {
            if self.fn_cons_locals.contains(&id) {
                return true;
            }
            if let Some(init) = aliases.get(id)
                && expr_uses_list_cons(init, self.module, true)
            {
                return true;
            }
        }
        expr_uses_list_cons(peeled, self.module, true)
    }

    /// PS12 (FP-H01): Form 2 fusion when the consumer is a builtin (`List.map`, `List.mapr`,
    /// `List.foldr`, `List.to_array`) applied directly or via `|>` to a producer expression.
    fn try_fuse_builtin_consumer_call(
        &mut self,
        builtin: Builtin,
        args: &[TypedExpr],
        is_pipe: bool,
        result_ty: &Type,
        call_span: Span,
        aliases: &AliasEnv<'_>,
    ) -> Option<TypedExpr> {
        let list_idx = match (builtin, args.len()) {
            (Builtin::ListMap | Builtin::ListMapRef, 2) => 1,
            (Builtin::ListFoldRef, 3) => 2,
            (Builtin::ListToArray, 1) => 0,
            _ => return None,
        };
        let arg_expr = peel_shared_ref(&args[list_idx]);
        let elem_ty = collection_elem_type(&arg_expr.ty)?;
        if self.elem_drop_forbidden(&elem_ty) {
            self.report_drop_elements(arg_expr, &elem_ty, aliases);
            return None;
        }
        let producer = self.match_producer(arg_expr, &elem_ty, aliases)?;
        if args.iter().enumerate().any(|(i, arg)| {
            i != list_idx && arg_lends_inner_temporary(self.module, arg, &self.types())
        }) {
            return None;
        }

        let t_local = self.fresh_local("$fuse_bt", arg_expr.ty.clone(), false, arg_expr.span);
        let t_id = t_local.id;

        if builtin == Builtin::ListFoldRef {
            // Evaluate arguments in call/pipe order, then expand `List.foldr` into a `ForEach`.
            let call = ConsumerCall {
                callee: ConsumerCallee::Builtin(builtin),
                args: args.to_vec(),
                param_idx: list_idx,
                is_pipe,
                site: call_span,
            };
            let ExpandedCall {
                arg_bindings,
                body,
                param_aliases,
            } = self.expand_consumer_call(&call, t_id, &t_local.ty)?;
            let mut local_aliases = aliases.child();
            for (param_id, arg_idx, alias) in param_aliases {
                match alias {
                    Some(alias) => local_aliases.insert_owned(param_id, alias),
                    None => local_aliases.insert_borrowed(param_id, &args[arg_idx]),
                }
            }
            let (c_bindings, c_result) = match body.kind {
                TypedExprKind::Block { bindings, result } => (bindings, *result),
                _ => (Vec::new(), body),
            };
            let (prefix, after): (Vec<Binding>, Vec<Binding>) = if is_pipe {
                let mut a = arg_bindings;
                a.extend(c_bindings);
                (Vec::new(), a)
            } else {
                (arg_bindings, c_bindings)
            };
            let Some(plan) =
                self.find_single_consumer(t_id, &producer, &after, &c_result, &local_aliases, None)
            else {
                if !producer.is_array_literal() {
                    self.report_unconsumed(arg_expr.span, t_id, &after, &c_result, None);
                }
                return None;
            };
            let is_array_literal = producer.is_array_literal();
            let fused = self.try_execute_fusion(
                &prefix,
                &[],
                &t_local,
                producer,
                plan,
                result_ty,
                call_span,
                &local_aliases,
                false,
            );
            if !is_array_literal || fused.is_some() {
                self.trace
                    .finish(self.inlined, arg_expr.span, fused.is_some());
            }
            return fused;
        }

        // `List.map` / `List.mapr` / `List.to_array` -> `Consumer::MapToList`.
        let out_elem_ty = collection_elem_type(result_ty)?;
        if out_elem_ty.carries_loans(&self.types()) {
            return None;
        }
        let (consumer, mut cap_prefix) = self.build_map_to_list_consumer(
            builtin,
            args.first().filter(|_| list_idx == 1),
            &elem_ty,
            &out_elem_ty,
            call_span,
            aliases,
        )?;
        // For non-pipe `List.map f P`, callback captures evaluate before `P` (`prefix`).
        // For pipe `P |> List.map f`, `P` evaluates before callback captures (`cap_bindings`).
        let (prefix, consumer) = if is_pipe {
            let consumer = match consumer {
                Consumer::MapToList {
                    mut cap_bindings,
                    aliased_drop_timing,
                    elem_local,
                    elem_body,
                    out_elem_ty,
                    by_ref,
                    to_array,
                    span,
                } => {
                    cap_prefix.append(&mut cap_bindings);
                    Consumer::MapToList {
                        cap_bindings: cap_prefix,
                        aliased_drop_timing,
                        elem_local,
                        elem_body,
                        out_elem_ty,
                        by_ref,
                        to_array,
                        span,
                    }
                }
                other => other,
            };
            (Vec::new(), consumer)
        } else {
            (cap_prefix, consumer)
        };
        let types = self.module.types();
        let cap_timing = match &consumer {
            Consumer::MapToList {
                cap_bindings,
                aliased_drop_timing,
                ..
            } => bindings_drop_timing(self.module, cap_bindings, aliases, &types)
                .max(*aliased_drop_timing),
            _ => DropTiming::Unaffected,
        };
        let plan = ConsumerPlan {
            between_bindings: Vec::new(),
            consumer,
            consumer_binding_local: None,
            tail_bindings: Vec::new(),
            result: None,
            delayed_drop: cap_timing,
        };
        let is_array_literal = producer.is_array_literal();
        let fused = self.try_execute_fusion(
            &prefix,
            &[],
            &t_local,
            producer,
            plan,
            result_ty,
            call_span,
            aliases,
            false,
        );
        if !is_array_literal || fused.is_some() {
            self.trace
                .finish(self.inlined, arg_expr.span, fused.is_some());
        }
        fused
    }

    fn build_map_to_list_consumer(
        &mut self,
        builtin: Builtin,
        callback: Option<&TypedExpr>,
        src_elem_ty: &Type,
        out_elem_ty: &Type,
        span: Span,
        aliases: &AliasEnv<'_>,
    ) -> Option<(Consumer, Vec<Binding>)> {
        let by_ref = builtin == Builtin::ListMapRef;
        let to_array = builtin == Builtin::ListToArray;
        let mut cap_bindings = Vec::new();
        let mut aliased_drop_timing = DropTiming::Unaffected;
        let (elem_local, elem_body) = if to_array {
            let l = self.fresh_local("$fuse_ce", src_elem_ty.clone(), false, span);
            let e = local_at(&l, span);
            (l, e)
        } else {
            let cb = callback?;
            if let Some(inst) = self.instantiate_callback_fn(cb, 1, aliases, false) {
                let InstantiatedCallback {
                    params,
                    body,
                    cap_bindings: caps,
                    aliased_drop_timing: drop_timing,
                } = inst;
                cap_bindings.extend(caps);
                aliased_drop_timing = aliased_drop_timing.max(drop_timing);
                (params.into_iter().next().unwrap(), body)
            } else {
                let param_ty = if by_ref {
                    Type::Reference(Box::new(src_elem_ty.clone()), false)
                } else {
                    src_elem_ty.clone()
                };
                let l = self.fresh_local("$fuse_ce", param_ty, false, span);
                let f_local = self.fresh_local("$fuse_cf", cb.ty.clone(), false, cb.span);
                self.push_param_binding(
                    &mut cap_bindings,
                    f_local.clone(),
                    unborrow_operand(cb.clone()),
                    true,
                );
                let call = TypedExpr {
                    kind: TypedExprKind::Call(
                        Box::new(local_at(&f_local, cb.span)),
                        vec![local_at(&l, span)],
                    ),
                    ty: out_elem_ty.clone(),
                    span,
                };
                (l, call)
            }
        };
        if by_ref && borrow_may_escape_iteration(&elem_body, Some(elem_local.id), self.module) {
            return None;
        }
        Some((
            Consumer::MapToList {
                cap_bindings: Vec::new(),
                aliased_drop_timing,
                elem_local,
                elem_body,
                out_elem_ty: out_elem_ty.clone(),
                by_ref,
                to_array,
                span,
            },
            cap_bindings,
        ))
    }

    /// PS11 (FP-K11): recognizes `String.__join sep parts`, `String.join sep parts`,
    /// `(String.join sep) parts`, or `String.concat parts` solely by inspecting `Builtin::StringJoin`
    /// in the callee or its thin wrapper body. Returns `(sep_opt, parts_arg)` where `None`
    /// represents an empty `""` separator.
    fn extract_string_join_call<'e>(
        &self,
        callee: &'e TypedExpr,
        args: &'e [TypedExpr],
    ) -> Option<(Option<&'e TypedExpr>, &'e TypedExpr)> {
        if args.len() == 2 && is_string_join_fn(callee, self.module) {
            return Some((Some(&args[0]), &args[1]));
        }
        if args.len() == 1 {
            if is_string_concat_fn(callee, self.module) {
                return Some((None, &args[0]));
            }
            if let TypedExprKind::Call(inner_callee, inner_args) = &callee.kind
                && inner_args.len() == 1
                && is_string_join_fn(inner_callee, self.module)
            {
                return Some((Some(&inner_args[0]), &args[0]));
            }
        }
        None
    }

    fn build_string_join_consumer(
        &mut self,
        sep_opt: Option<&TypedExpr>,
        span: Span,
    ) -> Option<(Consumer, Vec<Binding>)> {
        let mut sep_bindings = Vec::new();
        let effective_sep = sep_opt.filter(|s| {
            !matches!(
                peel_shared_ref(s).kind,
                TypedExprKind::String(ref lit) if lit.is_empty()
            )
        });
        let (first_local, sep_local) = if let Some(sep) = effective_sep {
            if arg_lends_inner_temporary(self.module, sep, &self.types()) {
                return None;
            }
            let sep_param_ty = Type::Reference(Box::new(Type::String), false);
            let sl = self.fresh_local("$fuse_jsep", sep_param_ty, false, sep.span);
            self.push_param_binding(
                &mut sep_bindings,
                sl.clone(),
                unborrow_operand(sep.clone()),
                false,
            );
            let fl = self.fresh_local("$fuse_jfirst", Type::Bool, true, span);
            (Some(fl), Some(sl))
        } else {
            (None, None)
        };
        let out_str = self.fresh_local("$fuse_jout", Type::String, true, span);
        let cap_local = self.fresh_local("$fuse_jcap", Type::I64, true, span);
        Some((
            Consumer::StringJoin {
                cap_bindings: Vec::new(),
                data: Box::new(StringJoinData {
                    out_str,
                    cap_local,
                    first_local,
                    sep_local,
                }),
                dummy: unit_at(span),
                span,
            },
            sep_bindings,
        ))
    }

    /// PS11 (FP-K11): Form 2 fusion when `String.join` / `String.__join` / `String.concat`
    /// consumes a `Producer::Builder` (`Vec<string>` from `Array.filter`, `List.to_array`,
    /// `Iter.to_array`, `Array.collect`, etc.) directly into a growable string accumulator.
    fn try_fuse_string_join_call(
        &mut self,
        sep_opt: Option<&TypedExpr>,
        parts_arg: &TypedExpr,
        is_pipe: bool,
        result_ty: &Type,
        call_span: Span,
        aliases: &AliasEnv<'_>,
    ) -> Option<TypedExpr> {
        if *result_ty != Type::String {
            return None;
        }
        let arg_expr = peel_shared_ref(parts_arg);
        let elem_ty = collection_elem_type(&arg_expr.ty)?;
        if elem_ty != Type::String {
            return None;
        }
        let producer = self.match_producer(arg_expr, &elem_ty, aliases)?;
        if !matches!(producer, Producer::Builder { .. }) {
            return None;
        }
        let (consumer, sep_bindings) = self.build_string_join_consumer(sep_opt, call_span)?;
        let (prefix, consumer) = if is_pipe {
            let Consumer::StringJoin {
                data, dummy, span, ..
            } = consumer
            else {
                unreachable!()
            };
            (
                Vec::new(),
                Consumer::StringJoin {
                    cap_bindings: sep_bindings,
                    data,
                    dummy,
                    span,
                },
            )
        } else {
            (sep_bindings, consumer)
        };
        let types = self.module.types();
        let cap_timing = match &consumer {
            Consumer::StringJoin { cap_bindings, .. } => {
                bindings_drop_timing(self.module, cap_bindings, aliases, &types)
            }
            _ => DropTiming::Unaffected,
        };
        let t_local = self.fresh_local("$fuse_jt", arg_expr.ty.clone(), false, arg_expr.span);
        let plan = ConsumerPlan {
            between_bindings: Vec::new(),
            consumer,
            consumer_binding_local: None,
            tail_bindings: Vec::new(),
            result: None,
            delayed_drop: cap_timing,
        };
        let is_array_literal = producer.is_array_literal();
        let fused = self.try_execute_fusion(
            &prefix,
            &[],
            &t_local,
            producer,
            plan,
            result_ty,
            call_span,
            aliases,
            false,
        );
        if !is_array_literal || fused.is_some() {
            self.trace
                .finish(self.inlined, arg_expr.span, fused.is_some());
        }
        fused
    }

    /// PS11 (FP-K03): rewrites `let s = String.split sep text; ... for i in 0 ..< s.length do
    /// body(s[i])` into `for $split_item in s do body($split_item)` when `i` only indexes `s[i]`
    /// and `s` is only accessed through `s[i]` or `s.length`, enabling `try_defer_split_loop` to
    /// lower the fused pipeline to a zero-allocation SIMD split scan.
    fn rewrite_split_for_range_to_for_each(&mut self, expr: &TypedExpr) -> Option<TypedExpr> {
        let mut out = expr.clone();
        let changed = self.rewrite_split_for_range_mut(&mut out);
        changed.then_some(out)
    }

    fn rewrite_split_for_range_mut(&mut self, expr: &mut TypedExpr) -> bool {
        let mut changed = false;
        debug_assert!(
            expr.try_for_each_child_mut(&mut |child| {
                changed |= self.rewrite_split_for_range_mut(child);
                Ok(())
            })
            .is_ok()
        );
        let TypedExprKind::Block { bindings, result } = &mut expr.kind else {
            return changed;
        };
        if self.try_rewrite_split_block(bindings, result) {
            return true;
        }
        changed
    }

    fn try_rewrite_split_block(
        &mut self,
        bindings: &mut Vec<Binding>,
        result: &mut TypedExpr,
    ) -> bool {
        let mut changed = false;
        let mut i = 0;
        while i < bindings.len() {
            let (s_id, s_span, is_split) = {
                let (local, init) = &bindings[i];
                let ok = !local.mutable
                    && !self.fn_mutated.contains(&local.id)
                    && local.ty == Type::Array(Box::new(Type::String))
                    && is_string_split_call(init, self.module);
                (local.id, local.span, ok)
            };
            if !is_split {
                i += 1;
                continue;
            }
            // Flatten tail `Block` results so `let s = String.split ...` and the fused `ForRange`
            // (which may live inside a nested `Block` left by earlier fusion passes) share one
            // binding list. LIFO drop order is unchanged because inner bindings follow outer ones.
            while let TypedExprKind::Block {
                bindings: inner_b,
                result: inner_r,
            } = &mut result.kind
            {
                let moved_b = std::mem::take(inner_b);
                let moved_r = *inner_r.clone();
                bindings.extend(moved_b);
                *result = moved_r;
            }
            let mut s_ids = BTreeSet::new();
            s_ids.insert(s_id);
            let mut ref_alias_positions = Vec::new();
            let mut len_aliases = BTreeSet::new();
            let mut len_alias_positions = Vec::new();
            let mut target_pos: Option<usize> = None;
            let mut in_result = false;
            for (idx, (l, e)) in bindings.iter().enumerate().skip(i + 1) {
                if !l.mutable
                    && !self.fn_mutated.contains(&l.id)
                    && matches!(peel_shared_ref(e).kind, TypedExprKind::Local(id) if s_ids.contains(&id))
                {
                    s_ids.insert(l.id);
                    ref_alias_positions.push((idx, l.id));
                    continue;
                }
                if !l.mutable
                    && !self.fn_mutated.contains(&l.id)
                    && s_ids.iter().any(|&sid| is_length_of(e, sid))
                {
                    len_aliases.insert(l.id);
                    len_alias_positions.push((idx, l.id));
                    continue;
                }
                if self.is_split_for_range(e, &s_ids, &len_aliases).is_some() {
                    target_pos = Some(idx);
                    break;
                }
            }
            if target_pos.is_none()
                && self
                    .is_split_for_range(result, &s_ids, &len_aliases)
                    .is_some()
            {
                in_result = true;
            }
            if target_pos.is_none() && !in_result {
                i += 1;
                continue;
            }
            let loop_expr = if let Some(pos) = target_pos {
                &mut bindings[pos].1
            } else {
                &mut *result
            };
            let matched_id = self
                .is_split_for_range(loop_expr, &s_ids, &len_aliases)
                .expect("verified split ForRange");
            let TypedExprKind::ForRange(fr) = &loop_expr.kind else {
                unreachable!()
            };
            let idx_id = fr.local.id;
            let mut body = (*fr.body).clone();
            let loop_span = loop_expr.span;
            let item_local = self.fresh_local("$fuse_sp", Type::String, false, loop_span);
            let owner_local = self.fresh_local(
                "$fuse_sp_arr",
                Type::Array(Box::new(Type::String)),
                false,
                s_span,
            );
            replace_indexed_access(
                &mut body,
                matched_id,
                idx_id,
                &local_at(&item_local, loop_span),
            );
            inline_trivial_split_item_alias(&mut body, item_local.id, &self.fn_mutated);
            *loop_expr = TypedExpr {
                kind: TypedExprKind::ForEach(Box::new(crate::check::TypedForEach {
                    owner: owner_local,
                    local: item_local,
                    source: TypedExpr {
                        kind: TypedExprKind::Local(s_id),
                        ty: Type::Array(Box::new(Type::String)),
                        span: s_span,
                    }
                    .into(),
                    body: Box::new(body),
                })),
                ty: Type::Unit,
                span: loop_span,
            };

            // On unlimited-heap targets, drop redundant `WasmHeapFits<T>(s.length)` checks left
            // by an earlier comprehension fusion when `sizeof(T) <= sizeof(string)` so
            // `try_defer_split_loop` does not run an extra pre-count pass just for a no-op check.
            if !self.options.wasm_limited_heap {
                let end = target_pos.unwrap_or(bindings.len());
                let mut k = i + 1;
                while k < end {
                    let drop_check = match_builtin_call(&bindings[k].1, self.module).is_some_and(
                        |(b, types, args)| {
                            b == Builtin::WasmHeapFits
                                && args.len() == 1
                                && s_ids
                                    .iter()
                                    .any(|&sid| is_length_of_or_alias(&args[0], sid, &len_aliases))
                                && types.first().is_some_and(type_fits_within_string_size)
                        },
                    );
                    if drop_check {
                        bindings[k].1 = unit_at(bindings[k].1.span);
                    }
                    k += 1;
                }
            }
            // Drop dead `let $fuse_n = s.length` and `let $fuse_p = ref s` bindings created when
            // inlining `ref [T]` consumers so `try_defer_split_loop` sees `s` used solely by the
            // rewritten `ForEach` without triggering an unnecessary pre-count pass.
            let mut dead_positions: Vec<(usize, usize)> = ref_alias_positions;
            dead_positions.extend(len_alias_positions);
            dead_positions.sort_unstable_by_key(|a| std::cmp::Reverse(a.0));
            for (pos, alias_id) in dead_positions {
                let used = bindings[pos + 1..]
                    .iter()
                    .any(|(_, e)| expr_mentions_local(e, alias_id))
                    || expr_mentions_local(result, alias_id);
                if !used {
                    bindings.remove(pos);
                }
            }
            changed = true;
            i += 1;
        }
        changed
    }

    fn is_split_for_range(
        &self,
        expr: &TypedExpr,
        s_ids: &BTreeSet<usize>,
        len_aliases: &BTreeSet<usize>,
    ) -> Option<usize> {
        let TypedExprKind::ForRange(fr) = &expr.kind else {
            return None;
        };
        if fr.descending
            || !fr.exclusive
            || fr.start_open
            || !is_int_lit(&fr.start, 0)
            || !is_int_lit(&fr.step, 1)
        {
            return None;
        }
        for &sid in s_ids {
            if !is_length_of_or_alias(&fr.finish, sid, len_aliases) {
                continue;
            }
            let mut only_indexed = true;
            let mut idx_outside = false;
            inspect_indexed_uses(
                &fr.body,
                sid,
                fr.local.id,
                &mut only_indexed,
                &mut idx_outside,
            );
            if only_indexed && !idx_outside {
                return Some(sid);
            }
        }
        None
    }

    fn match_producer_call(
        &mut self,
        fn_id: usize,
        args: &[TypedExpr],
        elem_ty: &Type,
        aliases: &AliasEnv<'_>,
        is_pipe: bool,
        site: Span,
    ) -> Option<Producer> {
        let types = self.types();
        if args
            .iter()
            .any(|arg| arg_lends_inner_temporary(self.module, arg, &types))
        {
            return None;
        }
        let orig_moved: Vec<bool> = self
            .module
            .functions
            .get(fn_id)?
            .parameters
            .iter()
            .map(|p| !matches!(p.ty, Type::Reference(..)))
            .collect();
        let (body, params) = self.expand_fn_for_fusion(fn_id, site)?;
        if params.len() != args.len() || orig_moved.len() != args.len() {
            return None;
        }
        // Instantiate body with fresh locals and bind arguments in a temporary prefix block.
        // Substitute trivial immutable `Local` / shared `Borrow(Local)` arguments directly so
        // downstream fusion passes see `t.length` and `t[i]` without an intervening alias binding.
        let body_mutated = collect_mutated(&body);
        let mut param_map: BTreeMap<usize, usize> = BTreeMap::new();
        let mut mutated = BTreeSet::new();
        let mut arg_bindings: Vec<(Local, TypedExpr)> = Vec::new();
        let mut inline_subs: Vec<(usize, TypedExpr)> = Vec::new();
        let mut local_aliases = aliases.child();
        let mut last_start = 0usize;
        let mut inline_drop = DropTiming::Unaffected;
        let types = self.module.types();
        for (i, (param, arg)) in params.iter().zip(args.iter()).enumerate() {
            if i + 1 == args.len() {
                last_start = arg_bindings.len();
            }
            let fresh = self.fresh_local(&param.name, param.ty.clone(), param.mutable, param.span);
            param_map.insert(param.id, fresh.id);
            if param.mutable {
                mutated.insert(fresh.id);
            } else {
                local_aliases.insert_borrowed(fresh.id, arg);
            }
            let moved_by_call = orig_moved[i];
            let peeled_own_to_ref = moved_by_call && matches!(param.ty, Type::Reference(_, false));
            let unb = unborrow_operand(arg.clone());
            if !peeled_own_to_ref
                && !param.mutable
                && !body_mutated.contains(&param.id)
                && is_trivial_local_or_shared_ref(&unb, &self.fn_mutated)
            {
                if moved_by_call {
                    inline_drop = inline_drop.max(expr_drop_timing(
                        self.module,
                        &unb,
                        aliases,
                        &types,
                        &mut BTreeSet::new(),
                        0,
                    ));
                }
                inline_subs.push((fresh.id, unb));
            } else {
                let is_mut = fresh.mutable;
                let fresh_id = fresh.id;
                if let Some(alias) =
                    self.push_param_binding(&mut arg_bindings, fresh, unb, moved_by_call)
                    && !is_mut
                {
                    local_aliases.insert_owned(fresh_id, alias);
                }
            }
        }
        if is_pipe && last_start > 0 && last_start < arg_bindings.len() {
            arg_bindings.rotate_left(last_start);
        }
        let arg_drop = inline_drop.max(bindings_drop_timing(
            self.module,
            &arg_bindings,
            aliases,
            &types,
        ));
        let mut body = body;
        ce_inline::remap_expr(&mut body, &mut param_map, self.next_local, &mut mutated);
        for (fresh_id, replacement) in inline_subs {
            substitute_local(&mut body, fresh_id, &replacement);
        }
        let mut prod = self
            .match_p2(&body, elem_ty, &local_aliases)
            .or_else(|| self.match_p1(&body, elem_ty, &local_aliases))
            .or_else(|| self.match_forwarded_producer(&body, elem_ty, &local_aliases))?;
        prod.prepend_prefix(arg_bindings, arg_drop);
        Some(prod)
    }

    /// A body that binds values and then returns the call of another producer (PS04: `List.take`
    /// asserts its range and calls the walk that builds the list). The bindings become the
    /// prefix of the producer of that call. `can_expand_fn` rejects recursive functions, so the
    /// chain of calls ends.
    fn match_forwarded_producer(
        &mut self,
        body: &TypedExpr,
        elem_ty: &Type,
        aliases: &AliasEnv<'_>,
    ) -> Option<Producer> {
        let mut leading_bindings = Vec::new();
        let mut inner = body;
        while let TypedExprKind::Block { bindings, result } = &inner.kind {
            leading_bindings.extend(bindings.iter().cloned());
            inner = result.as_ref();
        }
        if !matches!(
            inner.kind,
            TypedExprKind::Call(..) | TypedExprKind::Binary(BinaryOp::Pipe, ..)
        ) {
            return None;
        }
        let types = self.module.types();
        let leading_drop = bindings_drop_timing(self.module, &leading_bindings, aliases, &types);
        let mut call_aliases = aliases.child();
        for (local, init) in &leading_bindings {
            if !local.mutable {
                call_aliases.insert_borrowed(local.id, init);
            }
        }
        let mut prod = self.match_producer(inner, elem_ty, &call_aliases)?;
        drop(call_aliases);
        prod.prepend_prefix(leading_bindings, leading_drop);
        Some(prod)
    }

    fn match_p2(
        &mut self,
        expr: &TypedExpr,
        elem_ty: &Type,
        aliases: &AliasEnv<'_>,
    ) -> Option<Producer> {
        let mut leading_bindings = Vec::new();
        let mut inner = expr;
        while let TypedExprKind::Block { bindings, result } = &inner.kind {
            leading_bindings.extend(bindings.iter().cloned());
            inner = result.as_ref();
        }
        let slice_expr = match &inner.kind {
            TypedExprKind::Dereference(slice_inner) if matches!(inner.ty, Type::Array(_)) => {
                let candidate = peel_shared_ref(slice_inner);
                matches!(candidate.kind, TypedExprKind::Slice { .. }).then_some(candidate)
            }
            _ => None,
        };
        if let Some(slice_inner) = slice_expr
            && let TypedExprKind::Slice { value, .. } = &slice_inner.kind
        {
            let types = self.module.types();
            if elem_ty.needs_drop(&types) {
                return None;
            }
            // PS26 Phase 2A: register a slice copy (`Array.take`, `Array.skip`, `Array.sub`,
            // `Array.tail`, `deref (ref xs[a ..< b])`) as a range-bounded producer when the
            // sliced base is not itself an unfused upstream producer (so `Array.map |> Array.take`
            // keeps PS04's `view_copy` fusion order).
            let mut cur_base = peel_shared_ref(value);
            let mut seen_ids = BTreeSet::new();
            let mut base_is_upstream_producer = false;
            loop {
                match &cur_base.kind {
                    TypedExprKind::Local(src_id) => {
                        if !seen_ids.insert(*src_id) {
                            break;
                        }
                        let bound = leading_bindings
                            .iter()
                            .rev()
                            .find(|(l, _)| !l.mutable && l.id == *src_id)
                            .map(|(_, e)| e)
                            .or_else(|| aliases.get(*src_id));
                        let Some(bound) = bound else {
                            break;
                        };
                        if self.looks_like_producer_expr(bound) {
                            base_is_upstream_producer = true;
                            break;
                        }
                        cur_base = peel_shared_ref(bound);
                    }
                    TypedExprKind::Call(..)
                    | TypedExprKind::Binary(BinaryOp::Pipe, ..)
                    | TypedExprKind::NewArray(..)
                    | TypedExprKind::NewList(..)
                    | TypedExprKind::Block { .. } => {
                        base_is_upstream_producer = true;
                        break;
                    }
                    _ => break,
                }
            }
            if base_is_upstream_producer {
                return None;
            }
            let span = inner.span;
            let sl_local = self.fresh_local("$fuse_sl", slice_inner.ty.clone(), false, span);
            leading_bindings.push((sl_local.clone(), slice_inner.clone()));
            let sl_ref = autoderef_expr(local_at(&sl_local, span));
            let count = TypedExpr {
                kind: TypedExprKind::Length(Box::new(sl_ref.clone())),
                ty: Type::I64,
                span,
            };
            let idx_local = self.fresh_local("$fuse_si", Type::I64, false, span);
            let elem_body = TypedExpr {
                kind: TypedExprKind::Index(Box::new(sl_ref), Box::new(local_at(&idx_local, span))),
                ty: elem_ty.clone(),
                span,
            };
            let delayed_drop =
                bindings_drop_timing(self.module, &leading_bindings, aliases, &types);
            return Some(Producer::Comprehension {
                prefix_bindings: leading_bindings,
                capture_bindings: Vec::new(),
                count,
                idx_local,
                elem_body,
                elem_ty: elem_ty.clone(),
                delayed_drop,
                span,
            });
        }
        let (TypedExprKind::NewArray(count, init_fn) | TypedExprKind::NewList(count, init_fn)) =
            &inner.kind
        else {
            return None;
        };
        let types = self.module.types();
        let mut p2_aliases = aliases.child();
        let mut delayed_drop =
            bindings_drop_timing(self.module, &leading_bindings, aliases, &types);
        for (l, e) in &leading_bindings {
            if !l.mutable {
                p2_aliases.insert_borrowed(l.id, e);
            }
        }
        let (idx_local, elem_body, cap_bindings, aliased_drop) =
            self.instantiate_index_fn(init_fn, &p2_aliases, true)?;
        delayed_drop = delayed_drop
            .max(bindings_drop_timing(
                self.module,
                &cap_bindings,
                &p2_aliases,
                &types,
            ))
            .max(aliased_drop);
        drop(p2_aliases);
        Some(Producer::Comprehension {
            prefix_bindings: leading_bindings,
            capture_bindings: cap_bindings,
            count: count.as_ref().clone(),
            idx_local,
            elem_body,
            elem_ty: elem_ty.clone(),
            delayed_drop,
            span: inner.span,
        })
    }

    /// PS08 (FP-D04): matches a small non-empty array literal `[e0, e1, ...]` (1..=8 elements) as
    /// a bounded `Producer::Builder` whose pushes are the literal elements in left-to-right order.
    fn match_array_literal_p1(
        &mut self,
        expr: &TypedExpr,
        elem_ty: &Type,
        aliases: &AliasEnv<'_>,
    ) -> Option<Producer> {
        let TypedExprKind::Array(elems) = &expr.kind else {
            return None;
        };
        if elems.is_empty() || elems.len() > 8 {
            return None;
        }
        let b_local = self.fresh_local(
            "$fuse_lit",
            Type::Vec(Box::new(elem_ty.clone())),
            true,
            expr.span,
        );
        let mut body_bindings = Vec::with_capacity(elems.len());
        for elem in elems {
            let push = make_vec_push_within(elem_ty.clone(), elem.clone(), &b_local, elem.span);
            let unit = self.fresh_local("$fuse_lp", Type::Unit, false, elem.span);
            body_bindings.push((unit, push));
        }
        let types = self.module.types();
        let delayed_drop = bindings_drop_timing(self.module, &body_bindings, aliases, &types);
        Some(Producer::Builder {
            prefix_bindings: Vec::new(),
            builder_id: b_local.id,
            cap: Some(int_lit(elems.len() as u128, expr.span)),
            prior_try_elem: None,
            cap_span: Some(expr.span),
            body_bindings,
            elem_ty: elem_ty.clone(),
            push_count: elems.len(),
            has_prior_heap_check: false,
            is_array_literal: true,
            exact_len: true,
            delayed_drop,
            span: expr.span,
        })
    }

    fn looks_like_producer_expr(&self, expr: &TypedExpr) -> bool {
        let mut cur = peel_shared_ref(expr);
        while let TypedExprKind::Block { result, .. } = &cur.kind {
            cur = peel_shared_ref(result);
        }
        match &cur.kind {
            TypedExprKind::NewArray(..) | TypedExprKind::NewList(..) => true,
            TypedExprKind::Call(callee, _) => {
                if let Some((b, _)) = resolve_callee_builtin(callee, self.module)
                    && matches!(
                        b,
                        Builtin::VecToArray
                            | Builtin::VecIntoArray
                            | Builtin::ArrayToList
                            | Builtin::ListMap
                            | Builtin::ListMapRef
                            | Builtin::ListReverse
                            | Builtin::ListToArray
                    )
                {
                    return true;
                }
                matches!(
                    callee.kind,
                    TypedExprKind::Function(FunctionRef::User(id)) if self.can_expand_fn(id)
                )
            }
            TypedExprKind::Binary(BinaryOp::Pipe, _, rhs) => {
                pipe_call_parts(rhs).is_some_and(|(callee, _)| self.is_fusable_chain_callee(callee))
            }
            _ => false,
        }
    }

    fn match_p1(
        &mut self,
        expr: &TypedExpr,
        elem_ty: &Type,
        aliases: &AliasEnv<'_>,
    ) -> Option<Producer> {
        let mut outer_prefix: Vec<(Local, TypedExpr)> = Vec::new();
        let mut cur: Cow<'_, TypedExpr> = Cow::Borrowed(expr);
        let (bindings, result) = loop {
            if let Some((Builtin::VecToArray | Builtin::VecIntoArray, _, [inner])) =
                match_builtin_call(cur.as_ref(), self.module)
            {
                cur = Cow::Owned(inner.clone());
                continue;
            }
            if let TypedExprKind::Local(id) = cur.kind
                && outer_prefix.last().is_some_and(|(l, _)| {
                    l.id == id && !l.mutable && !self.fn_mutated.contains(&id)
                })
            {
                let (_, init) = outer_prefix.pop().unwrap();
                cur = Cow::Owned(init);
                continue;
            }
            let TypedExprKind::Block { bindings, result } = &cur.kind else {
                return None;
            };
            if bindings.iter().any(|(_, init)| {
                matches!(
                    match_builtin_call(init, self.module),
                    Some((
                        Builtin::VecWithCapacity | Builtin::VecTryCapacity | Builtin::VecEmpty,
                        _,
                        _
                    ))
                )
            }) {
                break (bindings.clone(), (**result).clone());
            }
            outer_prefix.extend(bindings.iter().cloned());
            cur = Cow::Owned((**result).clone());
        };
        let bindings = &bindings;
        let result = &result;
        if bindings.is_empty() {
            return None;
        }
        // Locate builder init `let mut b = Vec.with_cap n` or `Vec.empty()`.
        let mut found = None;
        for (idx, (local, init)) in bindings.iter().enumerate() {
            let Some((builtin, types, args)) = match_builtin_call(init, self.module) else {
                continue;
            };
            let (cap, prior_try_elem) = match (builtin, args) {
                (Builtin::VecWithCapacity, [n]) => (Some((n.clone(), init.span)), None),
                (Builtin::VecTryCapacity, [n]) => {
                    (Some((n.clone(), init.span)), types.get(1).cloned())
                }
                (Builtin::VecEmpty, []) => (None, None),
                _ => continue,
            };
            found = Some((idx, local.id, cap, prior_try_elem));
            break;
        }
        let (b_idx, b_id, cap, prior_try_elem) = found?;
        let bounded = cap.is_some();

        // Check `result` is a valid finish over `b_id` (allow a single-use trailing alias).
        let body_end = if match_builder_finish(result, b_id, self.module) {
            bindings.len()
        } else if let TypedExprKind::Local(res_id) = result.kind
            && let Some((last_local, last_init)) = bindings.last()
            && last_local.id == res_id
            && !last_local.mutable
            && match_builder_finish(last_init, b_id, self.module)
            && bindings.len() - 1 > b_idx
        {
            bindings.len() - 1
        } else {
            return None;
        };

        let mut prefix_bindings = outer_prefix;
        prefix_bindings.extend(bindings[..b_idx].iter().cloned());
        if prefix_bindings
            .iter()
            .any(|(_, e)| expr_mentions_local(e, b_id))
            || cap
                .as_ref()
                .is_some_and(|(c, _)| expr_mentions_local(c, b_id))
        {
            return None;
        }

        let body_bindings = bindings[b_idx + 1..body_end].to_vec();
        if body_bindings.is_empty() {
            return None;
        }

        // Verify every mention of `b_id` in `body_bindings` is strictly a matching push.
        // User code cannot call std-only `Vec.__push_within`, so a `Vec.with_cap` builder using
        // `Vec.push_mut` is accepted too, treated as growing (`cap = None`) for E7 / C3 safety.
        let mut push_count = 0usize;
        let mut saw_growing_push = false;
        let mut has_prior_heap_check = false;
        for (_, e) in &prefix_bindings {
            if is_wasm_heap_fits_call(e, self.module) {
                has_prior_heap_check = true;
            }
        }
        for (_, e) in &body_bindings {
            if is_wasm_heap_fits_call(e, self.module) {
                has_prior_heap_check = true;
            }
            if !validate_builder_uses(e, b_id, self.module, &mut push_count, &mut saw_growing_push)
            {
                return None;
            }
        }
        if push_count == 0 {
            return None;
        }
        let cap_span = cap.as_ref().map(|(_, s)| *s);
        let effective_cap = if bounded && !saw_growing_push {
            cap.map(|(c, _)| c)
        } else {
            if let Some((cap_expr, init_span)) = cap {
                let cap_span = cap_expr.span;
                let cap_local = self.fresh_local("$fuse_cap", Type::I64, false, cap_span);
                let cap_ref = TypedExpr {
                    kind: TypedExprKind::Local(cap_local.id),
                    ty: Type::I64,
                    span: cap_span,
                };
                let check = make_wasm_heap_fits_call(elem_ty.clone(), cap_ref, init_span);
                let check_local = self.fresh_local("$fuse_cap_chk", Type::Unit, false, init_span);
                prefix_bindings.push((cap_local, cap_expr));
                prefix_bindings.push((check_local, check));
            }
            None
        };

        let types = self.module.types();
        let mut p1_aliases = aliases.child();
        let mut delayed_drop = bindings_drop_timing_with_tail(
            self.module,
            &prefix_bindings,
            &body_bindings,
            aliases,
            &types,
        );
        for (l, e) in &prefix_bindings {
            if !l.mutable {
                p1_aliases.insert_borrowed(l.id, e);
            }
        }
        delayed_drop = delayed_drop.max(bindings_drop_timing(
            self.module,
            &body_bindings,
            &p1_aliases,
            &types,
        ));
        drop(p1_aliases);
        Some(Producer::Builder {
            prefix_bindings,
            builder_id: b_id,
            cap: effective_cap,
            prior_try_elem,
            cap_span,
            body_bindings,
            elem_ty: elem_ty.clone(),
            push_count,
            has_prior_heap_check,
            is_array_literal: false,
            exact_len: false,
            delayed_drop,
            span: expr.span,
        })
    }

    /// Matches a flat P1 builder whose `Vec.with_cap` / `Vec.empty`, pushes, and finish (`finish_expr`)
    /// are sibling bindings inside the same `Block`.
    fn match_flat_p1(
        &mut self,
        preceding: &[(Local, TypedExpr)],
        finish_expr: &TypedExpr,
        elem_ty: &Type,
    ) -> Option<(usize, Vec<Binding>, usize, Producer)> {
        if preceding.is_empty() {
            return None;
        }
        let mut found = None;
        for (idx, (local, init)) in preceding.iter().enumerate() {
            let Some((builtin, types, args)) = match_builtin_call(init, self.module) else {
                continue;
            };
            let (cap, prior_try_elem) = match (builtin, args) {
                (Builtin::VecWithCapacity, [n]) => (Some((n.clone(), init.span)), None),
                (Builtin::VecTryCapacity, [n]) => {
                    (Some((n.clone(), init.span)), types.get(1).cloned())
                }
                (Builtin::VecEmpty, []) => (None, None),
                _ => continue,
            };
            if match_builder_finish(finish_expr, local.id, self.module) {
                found = Some((idx, local.id, cap, prior_try_elem));
                break;
            }
        }
        let (b_idx, b_id, cap, prior_try_elem) = found?;
        let bounded = cap.is_some();
        if cap
            .as_ref()
            .is_some_and(|(c, _)| expr_mentions_local(c, b_id))
        {
            return None;
        }
        let mut body_bindings = preceding[b_idx + 1..].to_vec();
        if body_bindings.is_empty() {
            return None;
        }
        let mut pulled_prefix = Vec::new();
        if !bounded {
            let mut split = 0usize;
            for (_, e) in &body_bindings {
                if expr_mentions_local(e, b_id)
                    || contains_builder_push(e, self.module)
                    || is_wasm_heap_fits_call(e, self.module)
                {
                    break;
                }
                split += 1;
            }
            if split > 0 {
                pulled_prefix = body_bindings.drain(..split).collect();
            }
        }
        if body_bindings.is_empty() {
            return None;
        }
        let mut push_count = 0usize;
        let mut saw_growing_push = false;
        let mut has_prior_heap_check = false;
        for (_, e) in &body_bindings {
            if is_wasm_heap_fits_call(e, self.module) {
                has_prior_heap_check = true;
            }
            if !validate_builder_uses(e, b_id, self.module, &mut push_count, &mut saw_growing_push)
            {
                return None;
            }
        }
        if push_count == 0 {
            return None;
        }
        let cap_span = cap.as_ref().map(|(_, s)| *s);
        let mut prefix_bindings = Vec::new();
        let effective_cap = if bounded && !saw_growing_push {
            cap.map(|(c, _)| c)
        } else {
            if let Some((cap_expr, init_span)) = cap {
                let cap_span = cap_expr.span;
                let cap_local = self.fresh_local("$fuse_cap", Type::I64, false, cap_span);
                let cap_ref = TypedExpr {
                    kind: TypedExprKind::Local(cap_local.id),
                    ty: Type::I64,
                    span: cap_span,
                };
                let check = make_wasm_heap_fits_call(elem_ty.clone(), cap_ref, init_span);
                let check_local = self.fresh_local("$fuse_cap_chk", Type::Unit, false, init_span);
                prefix_bindings.push((cap_local, cap_expr));
                prefix_bindings.push((check_local, check));
            }
            None
        };

        Some((
            b_idx,
            pulled_prefix,
            b_id,
            Producer::Builder {
                prefix_bindings,
                builder_id: b_id,
                cap: effective_cap,
                prior_try_elem,
                cap_span,
                body_bindings,
                elem_ty: elem_ty.clone(),
                push_count,
                has_prior_heap_check,
                is_array_literal: false,
                exact_len: false,
                delayed_drop: DropTiming::Unaffected,
                span: finish_expr.span,
            },
        ))
    }

    /// A copy of the body of the callback `fn_id` in place of the calls that the comprehension
    /// at `site` makes.
    /// GE35: records a callback parameter substituted during fusion in `-g` builds.
    fn record_fused_substituted_param(&mut self, param: &Local, replacement: &TypedExpr) {
        let Some(value) = crate::inlined::param_value_from_expr(replacement) else {
            return;
        };
        let frames = self.inlined.frames(param.span);
        let Some(first) = frames.first() else {
            return;
        };
        let written = self.inlined.written(param.span);
        let Some(arg) = self.module.functions[first.callee]
            .parameters
            .iter()
            .enumerate()
            .find(|(_, orig)| {
                orig.provenance == Provenance::User
                    && orig.name != "_"
                    && orig.name == param.name
                    && orig.span == written
            })
            .map(|(index, _)| index + 1)
        else {
            return;
        };
        let chain: Vec<usize> = frames.iter().map(|frame| frame.copy).collect();
        self.inlined.record_params(
            chain,
            vec![crate::inlined::InlinedParam {
                arg,
                name: param.name.clone(),
                span: written,
                ty: param.ty.clone(),
                value,
            }],
        );
    }

    fn copy_of_callback(&mut self, fn_id: usize, site: Span) -> usize {
        let inherits = traps::inherits_position(&self.module.functions[fn_id]);
        self.inlined.copy(fn_id, inherits, site)
    }

    fn instantiate_index_fn(
        &mut self,
        init_fn: &TypedExpr,
        aliases: &AliasEnv<'_>,
        allow_mutated_local: bool,
    ) -> Option<IndexFnBody> {
        let InstantiatedCallback {
            params,
            body,
            cap_bindings,
            aliased_drop_timing,
        } = self.instantiate_callback_fn(init_fn, 1, aliases, allow_mutated_local)?;
        Some((
            params.into_iter().next().unwrap(),
            body,
            cap_bindings,
            aliased_drop_timing,
        ))
    }

    /// Instantiates a known closure or user function of `arity` arguments (chasing up to 8
    /// immutable local aliases), returning its fresh parameter locals, remapped body, capture
    /// bindings, and drop timing for any captures aliased directly to an enclosing local.
    fn instantiate_callback_fn(
        &mut self,
        fn_expr: &TypedExpr,
        arity: usize,
        aliases: &AliasEnv<'_>,
        allow_mutated_local: bool,
    ) -> Option<InstantiatedCallback> {
        // PS08 (FP-D06): chase immutable local aliases bound to a known closure/function so
        // `let f = \i -> ...; Array.init n f |> Array.sum` fuses directly.
        let mut resolved = fn_expr.peel_callable_cast();
        for _ in 0..8 {
            let TypedExprKind::Local(id) = resolved.kind else {
                break;
            };
            if self.fn_mutated.contains(&id) {
                return None;
            }
            let Some(bound) = aliases.get(id) else {
                break;
            };
            resolved = bound.peel_callable_cast();
        }
        match &resolved.kind {
            TypedExprKind::Closure(fn_id, captures) => {
                if !self.can_expand_fn(*fn_id) {
                    return None;
                }
                let func = &self.module.functions[*fn_id];
                let expected = captures.len() + arity;
                if func.parameters.len() != expected {
                    return None;
                }
                let copy = self.copy_of_callback(*fn_id, fn_expr.span);
                let types = self.module.types();
                let mut map = BTreeMap::new();
                let mut mutated = BTreeSet::new();
                let mut cap_bindings = Vec::new();
                let mut aliased_drop_timing = DropTiming::Unaffected;
                let mut debug_params = Vec::new();
                for (param_idx, (param, cap)) in func.parameters[..captures.len()]
                    .iter()
                    .zip(captures.iter())
                    .enumerate()
                {
                    let init = unborrow_operand(cap.clone());
                    // PS29: when an owned capture with a destructor (`needs_drop`) reads an
                    // enclosing local without mutating or consuming it, alias the parameter
                    // directly to the original local instead of emitting a moving `let c = orig`.
                    // That keeps stack-allocated array literals on the stack (`staying_array_locals`)
                    // while preserving E4's drop timing via `aliased_drop_timing`.
                    if !param.mutable
                        && param.ty.needs_drop(&types)
                        && param.ty == init.ty
                        && let TypedExprKind::Local(orig_id) = init.kind
                        && (allow_mutated_local || !self.fn_mutated.contains(&orig_id))
                        && func.body.consuming_use(param.id, &types).is_none()
                    {
                        let timing = expr_drop_timing(
                            self.module,
                            &init,
                            aliases,
                            &types,
                            &mut BTreeSet::new(),
                            0,
                        );
                        if allow_mutated_local || timing != DropTiming::Observable {
                            aliased_drop_timing = aliased_drop_timing.max(timing);
                            map.insert(param.id, orig_id);
                            if self.options.debug
                                && param.provenance == Provenance::User
                                && param.name != "_"
                            {
                                debug_params.push(crate::inlined::InlinedParam {
                                    arg: param_idx + 1,
                                    name: param.name.clone(),
                                    span: param.span,
                                    ty: param.ty.clone(),
                                    value: crate::inlined::ParamValue::Local(orig_id),
                                });
                            }
                            continue;
                        }
                    }
                    let span = self.inlined.placed(copy, param.span);
                    let fresh =
                        self.fresh_local(&param.name, param.ty.clone(), param.mutable, span);
                    map.insert(param.id, fresh.id);
                    if param.mutable {
                        mutated.insert(fresh.id);
                    }
                    self.push_param_binding(&mut cap_bindings, fresh, init, false);
                }
                let mut param_locals = Vec::with_capacity(arity);
                for param in &func.parameters[captures.len()..] {
                    let span = self.inlined.placed(copy, param.span);
                    let fresh =
                        self.fresh_local(&param.name, param.ty.clone(), param.mutable, span);
                    map.insert(param.id, fresh.id);
                    if param.mutable {
                        mutated.insert(fresh.id);
                    }
                    param_locals.push(fresh);
                }
                let mut body = func.body.clone();
                ce_inline::remap_expr(&mut body, &mut map, self.next_local, &mut mutated);
                if self.options.debug {
                    let chain = self.inlined.copy_chain(copy, fn_expr.span);
                    self.inlined.record_params(chain, debug_params);
                    self.inlined
                        .remap_nested_params(copy, fn_expr.span, &func.body, &map, |_| None);
                }
                self.inlined.place(copy, &mut body);
                Some(InstantiatedCallback {
                    params: param_locals,
                    body,
                    cap_bindings,
                    aliased_drop_timing,
                })
            }
            TypedExprKind::Function(FunctionRef::User(fn_id)) => {
                if !self.can_expand_fn(*fn_id) {
                    return None;
                }
                let func = &self.module.functions[*fn_id];
                if func.parameters.len() != arity {
                    return None;
                }
                let copy = self.copy_of_callback(*fn_id, fn_expr.span);
                let mut map = BTreeMap::new();
                let mut mutated = BTreeSet::new();
                let mut param_locals = Vec::with_capacity(arity);
                for param in &func.parameters {
                    let span = self.inlined.placed(copy, param.span);
                    let fresh =
                        self.fresh_local(&param.name, param.ty.clone(), param.mutable, span);
                    map.insert(param.id, fresh.id);
                    if param.mutable {
                        mutated.insert(fresh.id);
                    }
                    param_locals.push(fresh);
                }
                let mut body = func.body.clone();
                ce_inline::remap_expr(&mut body, &mut map, self.next_local, &mut mutated);
                if self.options.debug {
                    self.inlined
                        .remap_nested_params(copy, fn_expr.span, &func.body, &map, |_| None);
                }
                self.inlined.place(copy, &mut body);
                Some(InstantiatedCallback {
                    params: param_locals,
                    body,
                    cap_bindings: Vec::new(),
                    aliased_drop_timing: DropTiming::Unaffected,
                })
            }
            _ => None,
        }
    }

    fn find_single_consumer(
        &mut self,
        t_id: usize,
        producer: &Producer,
        after_bindings: &[(Local, TypedExpr)],
        result: &TypedExpr,
        aliases: &AliasEnv<'_>,
        use_hint: Option<(&BlockUseIndex, usize)>,
    ) -> Option<ConsumerPlan> {
        let allow_len = matches!(
            producer,
            Producer::Comprehension { .. }
                | Producer::Builder {
                    exact_len: true,
                    cap: Some(_),
                    ..
                }
        );

        // Count mentions of `t_id` in each binding and in `result`.
        let mut consumer_idx: Option<usize> = None;
        let mut consumer_in_block: Option<ConsumerPlan> = None;
        let mut init_zero_idx: Option<usize> = None;
        let mut reduce_from_one: Option<Consumer> = None;
        let mut in_result = false;
        let mut other_len_only = true;
        let mut len_aliases: BTreeSet<usize> = BTreeSet::new();
        let fast_hint = use_hint.filter(|(idx, _)| !idx.has_decl_after(t_id));

        let mut check_binding = |this: &mut Self, i: usize| -> bool {
            let (local, init) = &after_bindings[i];
            if consumer_idx.is_none() && !in_result {
                if init_zero_idx.is_none()
                    && let TypedExprKind::Index(base, idx) = &init.kind
                    && is_local_ref(base, t_id)
                    && is_int_lit(idx, 0)
                    && (allow_len || zero_scalar_lit(&local.ty, local.span).is_some())
                {
                    init_zero_idx = Some(i);
                    return true;
                }
                if let Some(i0) = init_zero_idx
                    && i == i0 + 1
                    && let Some(rfo) =
                        this.match_reduce_from_one(init, t_id, &after_bindings[i0].0, &len_aliases)
                {
                    consumer_idx = Some(i);
                    reduce_from_one = Some(rfo);
                    return true;
                }
                if init_zero_idx.is_none()
                    && this
                        .match_consumer(init, t_id, &len_aliases, aliases)
                        .is_some()
                {
                    consumer_idx = Some(i);
                    return true;
                }
                if init_zero_idx.is_none()
                    && let TypedExprKind::Block {
                        bindings: inner_b,
                        result: inner_r,
                    } = &init.kind
                {
                    let mut block_aliases = aliases.child();
                    for (l, e) in &after_bindings[..i] {
                        if !l.mutable {
                            block_aliases.insert_borrowed(l.id, e);
                        }
                    }
                    if let Some(inner_plan) = this.find_single_consumer(
                        t_id,
                        producer,
                        inner_b,
                        inner_r,
                        &block_aliases,
                        None,
                    ) {
                        consumer_idx = Some(i);
                        consumer_in_block = Some(inner_plan);
                        return true;
                    }
                }
            }
            let is_builder_len_alias =
                !allow_len && !local.mutable && is_length_of(init, t_id) && {
                    let alias_ok = |this: &mut Self, e: &TypedExpr| {
                        matches!(
                            match_builtin_call(e, this.module),
                            Some((Builtin::WasmHeapFits, _, [arg]))
                                if is_length_of_or_alias(
                                    arg,
                                    t_id,
                                    &BTreeSet::from([local.id]),
                                )
                        ) || (consumer_idx.is_none()
                            && this
                                .match_consumer(e, t_id, &BTreeSet::from([local.id]), aliases)
                                .is_some())
                    };
                    if let Some((idx, offset)) = fast_hint {
                        idx.uses_after(local.id, offset + i)
                            .iter()
                            .all(|&(abs_u, _)| alias_ok(this, &after_bindings[abs_u - offset].1))
                            && (idx.result_mentions(local.id) == 0 || alias_ok(this, result))
                    } else {
                        after_bindings[i + 1..].iter().all(|(_, e)| {
                            count_binding_visit(1);
                            !expr_mentions_local(e, local.id) || alias_ok(this, e)
                        }) && (!expr_mentions_local(result, local.id) || alias_ok(this, result))
                    }
                };
            let is_builder_heap_fits = !allow_len
                && matches!(
                    match_builtin_call(init, this.module),
                    Some((Builtin::WasmHeapFits, _, [arg]))
                        if is_length_of_or_alias(arg, t_id, &len_aliases)
                );
            let is_builder_len_assert = !allow_len
                && init_zero_idx.is_none()
                && consumer_idx.is_none()
                && is_len_positive_assert(init, t_id, this.module);
            if (allow_len && mentions_only_length(init, t_id))
                || is_builder_len_alias
                || is_builder_heap_fits
                || is_builder_len_assert
            {
                if !local.mutable && is_length_of(init, t_id) {
                    len_aliases.insert(local.id);
                }
                true
            } else {
                other_len_only = false;
                false
            }
        };

        if let Some((idx, offset)) = fast_hint {
            for &(abs_i, _) in idx.uses_after(t_id, offset - 1) {
                count_binding_visit(1);
                if !check_binding(self, abs_i - offset) {
                    break;
                }
            }
        } else {
            for (i, (local, init)) in after_bindings.iter().enumerate() {
                count_binding_visit(1);
                if local.id == t_id {
                    return None;
                }
                if count_mentions(init, t_id) == 0 {
                    continue;
                }
                if !check_binding(self, i) {
                    break;
                }
            }
        }
        if init_zero_idx.is_some() && reduce_from_one.is_none() {
            other_len_only = false;
        }
        let res_mentions = match fast_hint {
            Some((idx, _)) => idx.result_mentions(t_id),
            None => count_mentions(result, t_id),
        };
        if res_mentions > 0 {
            if consumer_idx.is_none()
                && init_zero_idx.is_none()
                && self
                    .match_consumer(result, t_id, &len_aliases, aliases)
                    .is_some()
            {
                in_result = true;
            } else if allow_len && mentions_only_length(result, t_id) {
                // Allowed: `t.length` replaced with `n`.
            } else {
                other_len_only = false;
            }
        }
        if !other_len_only || (consumer_idx.is_none() && !in_result) {
            // PS08 (FP-D04 / FP-K02): a `P1` builder whose result `t` is only read via `t.length`
            // (including `Array.len t` after call expansion) can be counted directly in an `i64`
            // counter without allocating the builder's `Vec`.
            if matches!(producer, Producer::Builder { .. }) {
                let mut saw_mention = false;
                let mut all_len_only = true;
                if let Some((idx, offset)) = fast_hint {
                    for &(abs_i, _) in idx.uses_after(t_id, offset - 1) {
                        count_binding_visit(1);
                        saw_mention = true;
                        if !mentions_only_length(&after_bindings[abs_i - offset].1, t_id) {
                            all_len_only = false;
                            break;
                        }
                    }
                } else {
                    for (l, init) in after_bindings {
                        count_binding_visit(1);
                        if l.id == t_id {
                            all_len_only = false;
                            break;
                        }
                        if count_mentions(init, t_id) > 0 {
                            saw_mention = true;
                            if !mentions_only_length(init, t_id) {
                                all_len_only = false;
                                break;
                            }
                        }
                    }
                }
                if all_len_only && res_mentions > 0 {
                    saw_mention = true;
                    if !mentions_only_length(result, t_id) {
                        all_len_only = false;
                    }
                }
                if saw_mention && all_len_only {
                    return Some(ConsumerPlan {
                        between_bindings: Vec::new(),
                        consumer: Consumer::Length {
                            dummy: unit_at(result.span),
                        },
                        consumer_binding_local: None,
                        tail_bindings: after_bindings.to_vec(),
                        result: Some(result.clone()),
                        delayed_drop: DropTiming::Unaffected,
                    });
                }
            }
            return None;
        }
        let types = self.module.types();
        if let (Some(i), Some(mut inner_plan)) = (consumer_idx, consumer_in_block) {
            let mut outer_aliases = aliases.child();
            for (l, e) in &after_bindings[..i] {
                if !l.mutable {
                    outer_aliases.insert_borrowed(l.id, e);
                }
            }
            let TypedExprKind::Block {
                bindings: inner_b, ..
            } = &after_bindings[i].1.kind
            else {
                unreachable!();
            };
            let inner_timing = inner_plan.delayed_drop.max(bindings_drop_timing(
                self.module,
                inner_b,
                &outer_aliases,
                &types,
            ));
            let outer_tail = &after_bindings[i + 1..];
            if !self.delayed_drop_allowed(
                inner_timing,
                outer_tail,
                Some(result),
                false,
                &outer_aliases,
                result.span,
            ) {
                return None;
            }
            let between_end = i;
            let mut between = after_bindings[..between_end].to_vec();
            between.extend(inner_plan.between_bindings);
            inner_plan.between_bindings = between;
            let outer_local = after_bindings[i].0.clone();
            if let Some(inner_res) = inner_plan.result.take() {
                let mut tail = inner_plan.tail_bindings;
                tail.push((outer_local, inner_res));
                tail.extend(after_bindings[i + 1..].iter().cloned());
                inner_plan.tail_bindings = tail;
            } else {
                inner_plan.consumer_binding_local = Some(outer_local);
                let mut tail = inner_plan.tail_bindings;
                tail.extend(after_bindings[i + 1..].iter().cloned());
                inner_plan.tail_bindings = tail;
            }
            inner_plan.result = Some(result.clone());
            inner_plan.delayed_drop = inner_timing;
            if !allow_len
                && !len_aliases.is_empty()
                && !self.builder_len_aliases_safe(&inner_plan, t_id, &len_aliases)
            {
                return None;
            }
            return Some(inner_plan);
        }
        let target_expr = match consumer_idx {
            Some(i) => &after_bindings[i].1,
            None => result,
        };
        let mut consumer_aliases = aliases.child();
        let between_end = if reduce_from_one.is_some() {
            init_zero_idx.unwrap()
        } else {
            consumer_idx.unwrap_or(after_bindings.len())
        };
        for (l, e) in &after_bindings[..between_end] {
            if !l.mutable {
                consumer_aliases.insert_borrowed(l.id, e);
            }
        }
        let consumer = match reduce_from_one {
            Some(rfo) => rfo,
            None => self.match_consumer(target_expr, t_id, &len_aliases, &consumer_aliases)?,
        };
        let after_start = consumer_idx.map_or(after_bindings.len(), |i| i + 1);
        let cap_timing = match &consumer {
            Consumer::NewArray {
                cap_bindings,
                aliased_drop_timing,
                ..
            }
            | Consumer::MapToList {
                cap_bindings,
                aliased_drop_timing,
                ..
            } => bindings_drop_timing(self.module, cap_bindings, &consumer_aliases, &types)
                .max(*aliased_drop_timing),
            Consumer::StringJoin { cap_bindings, .. } => {
                bindings_drop_timing(self.module, cap_bindings, &consumer_aliases, &types)
            }
            Consumer::ForEach { .. }
            | Consumer::ForRange { .. }
            | Consumer::ReduceFromOne { .. }
            | Consumer::View { .. }
            | Consumer::Length { .. } => DropTiming::Unaffected,
        };
        let tail_bindings = after_bindings[after_start..].to_vec();
        let outer_result = if in_result { None } else { Some(result) };
        if !self.delayed_drop_allowed(
            cap_timing,
            &tail_bindings,
            outer_result,
            false,
            &consumer_aliases,
            result.span,
        ) {
            return None;
        }
        let plan = ConsumerPlan {
            between_bindings: after_bindings[..between_end].to_vec(),
            consumer,
            consumer_binding_local: consumer_idx.map(|i| after_bindings[i].0.clone()),
            tail_bindings,
            result: outer_result.cloned(),
            delayed_drop: cap_timing,
        };
        if !allow_len
            && !len_aliases.is_empty()
            && !self.builder_len_aliases_safe(&plan, t_id, &len_aliases)
        {
            return None;
        }
        Some(plan)
    }

    /// Ensures every reference to a `Producer::Builder` `len = t.length` alias surviving in
    /// `between_bindings`, `tail_bindings`, or `result` is strictly either the alias binding
    /// itself or a direct `WasmHeapFits(_, alias)` call that `try_execute_fusion` strips/rewrites.
    fn builder_len_aliases_safe(
        &self,
        plan: &ConsumerPlan,
        t_id: usize,
        len_aliases: &BTreeSet<usize>,
    ) -> bool {
        let binding_ok = |(l, e): &(Local, TypedExpr)| -> bool {
            let mentions_alias = len_aliases.iter().any(|&id| expr_mentions_local(e, id));
            if !mentions_alias {
                return true;
            }
            (!l.mutable && is_length_of(e, t_id) && len_aliases.contains(&l.id))
                || matches!(
                    match_builtin_call(e, self.module),
                    Some((Builtin::WasmHeapFits, _, [arg]))
                        if is_length_of_or_alias(arg, t_id, len_aliases)
                )
        };
        plan.between_bindings.iter().all(binding_ok)
            && plan.tail_bindings.iter().all(binding_ok)
            && plan
                .result
                .as_ref()
                .is_none_or(|r| !len_aliases.iter().any(|&id| expr_mentions_local(r, id)))
    }

    /// Form 1b: when `t_id`'s sole use in `after_bindings` / `result` is as an argument to a
    /// consumer function call (e.g. `let t = Array.map f xs; Array.sum t`), expand that consumer
    /// call temporarily and extract its single `C1`/`C2`/`C3` plan.
    #[allow(clippy::too_many_arguments)]
    fn find_single_consumer_call(
        &mut self,
        t_id: usize,
        t_ty: &Type,
        producer: &Producer,
        after_bindings: &[(Local, TypedExpr)],
        result: &TypedExpr,
        aliases: &AliasEnv<'_>,
        use_hint: Option<(&BlockUseIndex, usize)>,
    ) -> Option<ConsumerPlan> {
        let allow_len = matches!(producer, Producer::Comprehension { .. });
        let mut consumer_idx: Option<usize> = None;
        let mut in_result = false;
        let fast_hint = use_hint.filter(|(idx, _)| !idx.has_decl_after(t_id));
        if let Some((idx, offset)) = fast_hint {
            for &(abs_i, _) in idx.uses_after(t_id, offset - 1) {
                count_binding_visit(1);
                let i = abs_i - offset;
                let init = &after_bindings[i].1;
                if consumer_idx.is_none()
                    && !in_result
                    && self.extract_consumer_call(init, t_id, false).is_some()
                {
                    consumer_idx = Some(i);
                } else if allow_len && mentions_only_length(init, t_id) {
                    continue;
                } else {
                    return None;
                }
            }
        } else {
            for (i, (local, init)) in after_bindings.iter().enumerate() {
                count_binding_visit(1);
                if local.id == t_id {
                    return None;
                }
                if count_mentions(init, t_id) == 0 {
                    continue;
                }
                if consumer_idx.is_none()
                    && !in_result
                    && self.extract_consumer_call(init, t_id, false).is_some()
                {
                    consumer_idx = Some(i);
                } else if allow_len && mentions_only_length(init, t_id) {
                    continue;
                } else {
                    return None;
                }
            }
        }
        let res_mentions = match fast_hint {
            Some((idx, _)) => idx.result_mentions(t_id),
            None => count_mentions(result, t_id),
        };
        if res_mentions > 0 {
            if consumer_idx.is_none() && self.extract_consumer_call(result, t_id, false).is_some() {
                in_result = true;
            } else if allow_len && mentions_only_length(result, t_id) {
                // Allowed: replaced with `n`.
            } else {
                return None;
            }
        }
        let target_expr = match consumer_idx {
            Some(i) => &after_bindings[i].1,
            None if in_result => result,
            None => return None,
        };
        let call = self.extract_consumer_call(target_expr, t_id, false)?;
        let ExpandedCall {
            arg_bindings,
            body: remapped,
            param_aliases,
        } = self.expand_consumer_call(&call, t_id, t_ty)?;
        let mut outer_aliases = aliases.child();
        let between_end = consumer_idx.unwrap_or(after_bindings.len());
        for (l, e) in &after_bindings[..between_end] {
            if !l.mutable {
                outer_aliases.insert_borrowed(l.id, e);
            }
        }
        let mut local_aliases = outer_aliases.child();
        for (param_id, arg_idx, alias) in param_aliases {
            match alias {
                Some(alias) => local_aliases.insert_owned(param_id, alias),
                None => local_aliases.insert_borrowed(param_id, &call.args[arg_idx]),
            }
        }
        let (c_bindings, c_result) = match remapped.kind {
            TypedExprKind::Block { bindings, result } => (bindings, *result),
            _ => (Vec::new(), remapped),
        };
        let mut inner_plan = self.find_single_consumer(
            t_id,
            producer,
            &c_bindings,
            &c_result,
            &local_aliases,
            None,
        )?;
        let types = self.module.types();
        let call_timing = inner_plan
            .delayed_drop
            .max(bindings_drop_timing(
                self.module,
                &arg_bindings,
                &outer_aliases,
                &types,
            ))
            .max(bindings_drop_timing(
                self.module,
                &c_bindings,
                &local_aliases,
                &types,
            ));
        drop(local_aliases);
        let (outer_tail, outer_res) = match consumer_idx {
            Some(i) => (&after_bindings[i + 1..], Some(result)),
            None => (&[][..], None),
        };
        if !self.delayed_drop_allowed(
            call_timing,
            outer_tail,
            outer_res,
            false,
            &outer_aliases,
            result.span,
        ) {
            return None;
        }
        inner_plan.delayed_drop = call_timing;
        let mut between = after_bindings[..between_end].to_vec();
        between.extend(arg_bindings);
        between.extend(inner_plan.between_bindings);
        inner_plan.between_bindings = between;
        if let Some(i) = consumer_idx {
            // Preserve the binding `let r = consumer_result` before the outer tail.
            let outer_local = after_bindings[i].0.clone();
            if let Some(inner_res) = inner_plan.result.take() {
                let mut tail = inner_plan.tail_bindings;
                tail.push((outer_local, inner_res));
                tail.extend(after_bindings[i + 1..].iter().cloned());
                inner_plan.tail_bindings = tail;
            } else {
                inner_plan.consumer_binding_local = Some(outer_local);
                let mut tail = inner_plan.tail_bindings;
                tail.extend(after_bindings[i + 1..].iter().cloned());
                inner_plan.tail_bindings = tail;
            }
            inner_plan.result = Some(result.clone());
        }
        Some(inner_plan)
    }

    /// The call in `expr` that receives `t_id` as exactly one argument. With `allow_len` the other
    /// arguments may read `t_id.length`.
    fn extract_consumer_call(
        &self,
        expr: &TypedExpr,
        t_id: usize,
        allow_len: bool,
    ) -> Option<ConsumerCall> {
        let (callee_expr, args, is_pipe) = match &expr.kind {
            TypedExprKind::Call(callee, args) => (callee.as_ref(), args.clone(), false),
            TypedExprKind::Binary(BinaryOp::Pipe, lhs, rhs) => {
                let (callee, partial) = pipe_call_parts(rhs)?;
                let mut args = partial.to_vec();
                args.push((**lhs).clone());
                (callee, args, true)
            }
            _ => return None,
        };
        let callee = if let Some((Builtin::ListFoldRef, _)) =
            resolve_callee_builtin(callee_expr, self.module)
        {
            ConsumerCallee::Builtin(Builtin::ListFoldRef)
        } else if let TypedExprKind::Function(FunctionRef::User(fn_id)) = callee_expr.kind {
            ConsumerCallee::User(fn_id)
        } else {
            return None;
        };
        let mut found = None;
        for (i, arg) in args.iter().enumerate() {
            let mentions = count_mentions(arg, t_id);
            if mentions == 0 {
                continue;
            }
            if found.is_none() && mentions == 1 && is_local_ref(arg, t_id) {
                found = Some(i);
            } else if !(allow_len && mentions_only_length(arg, t_id)) {
                return None;
            }
        }
        let param_idx = found?;
        if matches!(callee, ConsumerCallee::Builtin(Builtin::ListFoldRef))
            && (args.len() != 3 || param_idx != 2)
        {
            return None;
        }
        Some(ConsumerCall {
            callee,
            args,
            param_idx,
            is_pipe,
            site: expr.span,
        })
    }

    /// Instantiates the body of the consumer of `call`, which passes `t_id` as argument
    /// `param_idx`: the other arguments become bindings in evaluation order and `t_id` is read
    /// in place.
    fn expand_consumer_call(
        &mut self,
        call: &ConsumerCall,
        t_id: usize,
        t_ty: &Type,
    ) -> Option<ExpandedCall> {
        let ConsumerCall {
            ref callee,
            ref args,
            param_idx,
            is_pipe,
            site,
        } = *call;
        let types = self.types();
        if args
            .iter()
            .enumerate()
            .any(|(i, arg)| i != param_idx && arg_lends_inner_temporary(self.module, arg, &types))
        {
            return None;
        }
        if let ConsumerCallee::Builtin(Builtin::ListFoldRef) = callee {
            let elem_ty = collection_elem_type(t_ty)?;
            let folder = &args[0];
            let initial = &args[1];
            let state_ty = initial.ty.clone();
            let list_ty = Type::List(Box::new(elem_ty.clone()));
            let ref_elem_ty = Type::Reference(Box::new(elem_ty.clone()), false);

            let mut arg_bindings: Vec<Binding> = Vec::new();
            let mut param_aliases = Vec::new();
            let empty_aliases = AliasEnv::empty();
            let item_local = self.fresh_local("$fuse_frx", elem_ty.clone(), false, site);
            let owner_local = self.fresh_local("$enumerable", list_ty.clone(), false, site);
            let state_local = self.fresh_local("$fuse_frs", state_ty.clone(), true, initial.span);

            let item_ref = TypedExpr {
                kind: TypedExprKind::Borrow(Box::new(local_at(&item_local, site)), false),
                ty: ref_elem_ty,
                span: site,
            };
            let next_state = if let Some(InstantiatedCallback {
                params,
                body: mut fbody,
                cap_bindings: caps,
                ..
            }) = self.instantiate_callback_fn(folder, 2, &empty_aliases, false)
            {
                arg_bindings.extend(caps);
                let mut step_binds = Vec::new();
                let st_param = &params[0];
                let el_param = &params[1];
                let st_init = local_at(&state_local, site);
                if st_param.mutable {
                    step_binds.push((st_param.clone(), st_init));
                } else {
                    if self.options.debug {
                        self.record_fused_substituted_param(st_param, &st_init);
                    }
                    substitute_local(&mut fbody, st_param.id, &st_init);
                }
                if el_param.mutable {
                    step_binds.push((el_param.clone(), item_ref));
                } else {
                    if self.options.debug {
                        self.record_fused_substituted_param(el_param, &item_ref);
                    }
                    substitute_local(&mut fbody, el_param.id, &item_ref);
                }
                if step_binds.is_empty() {
                    fbody
                } else {
                    TypedExpr {
                        kind: TypedExprKind::Block {
                            bindings: step_binds,
                            result: Box::new(fbody),
                        },
                        ty: state_ty.clone(),
                        span: site,
                    }
                }
            } else {
                let f_local = self.fresh_local("$fuse_frf", folder.ty.clone(), false, folder.span);
                let f_id = f_local.id;
                let alias = self.push_param_binding(
                    &mut arg_bindings,
                    f_local.clone(),
                    unborrow_operand(folder.clone()),
                    true,
                );
                param_aliases.push((f_id, 0, alias));
                TypedExpr {
                    kind: TypedExprKind::Call(
                        Box::new(local_at(&f_local, folder.span)),
                        vec![local_at(&state_local, site), item_ref],
                    ),
                    ty: state_ty.clone(),
                    span: site,
                }
            };
            if borrow_may_escape_iteration(&next_state, Some(item_local.id), self.module) {
                return None;
            }
            let init_local = self.fresh_local("$fuse_fri", state_ty.clone(), false, initial.span);
            let init_id = init_local.id;
            let init_alias = self.push_param_binding(
                &mut arg_bindings,
                init_local.clone(),
                unborrow_operand(initial.clone()),
                true,
            );
            param_aliases.push((init_id, 1, init_alias));

            let t_src = autoderef_expr(TypedExpr {
                kind: TypedExprKind::Local(t_id),
                ty: t_ty.clone(),
                span: site,
            });
            let assign = TypedExpr {
                kind: TypedExprKind::Assign(
                    Box::new(local_at(&state_local, site)),
                    Box::new(next_state),
                ),
                ty: Type::Unit,
                span: site,
            };
            let loop_expr = TypedExpr {
                kind: TypedExprKind::ForEach(Box::new(crate::check::TypedForEach {
                    owner: owner_local,
                    local: item_local,
                    source: Box::new(t_src),
                    body: Box::new(assign),
                })),
                ty: Type::Unit,
                span: site,
            };
            let loop_local = self.fresh_local("$fuse_frl", Type::Unit, false, site);
            let body = TypedExpr {
                kind: TypedExprKind::Block {
                    bindings: vec![
                        (state_local.clone(), local_at(&init_local, initial.span)),
                        (loop_local, loop_expr),
                    ],
                    result: Box::new(local_at(&state_local, site)),
                },
                ty: state_ty,
                span: site,
            };
            return Some(ExpandedCall {
                arg_bindings,
                body,
                param_aliases,
            });
        }
        let ConsumerCallee::User(fn_id) = *callee else {
            return None;
        };
        let orig_moved: Vec<bool> = self
            .module
            .functions
            .get(fn_id)?
            .parameters
            .iter()
            .map(|p| !matches!(p.ty, Type::Reference(..)))
            .collect();
        let (c_body, c_params) =
            self.expand_consumer_fn_for_fusion(fn_id, args, param_idx, site)?;
        if c_params.len() != args.len() || orig_moved.len() != args.len() {
            return None;
        }
        let mut param_map = BTreeMap::new();
        let mut mutated = BTreeSet::new();
        let mut arg_bindings: Vec<(Local, TypedExpr)> = Vec::new();
        let mut param_aliases = Vec::new();
        let mut t_borrow: Option<TypedExpr> = None;
        let mut last_start = 0usize;
        for (i, (param, arg)) in c_params.iter().zip(args.iter()).enumerate() {
            if i + 1 == args.len() {
                last_start = arg_bindings.len();
            }
            if i == param_idx {
                // A `ref` parameter reads an owned `t_id` through a shared borrow.
                if matches!(param.ty, Type::Reference(_, false))
                    && !matches!(t_ty, Type::Reference(..))
                {
                    t_borrow = Some(TypedExpr {
                        kind: TypedExprKind::Borrow(
                            Box::new(TypedExpr {
                                kind: TypedExprKind::Local(t_id),
                                ty: t_ty.clone(),
                                span: param.span,
                            }),
                            false,
                        ),
                        ty: param.ty.clone(),
                        span: param.span,
                    });
                }
                param_map.insert(param.id, t_id);
            } else {
                let fresh =
                    self.fresh_local(&param.name, param.ty.clone(), param.mutable, param.span);
                param_map.insert(param.id, fresh.id);
                let is_mut = fresh.mutable;
                let fresh_id = fresh.id;
                if is_mut {
                    mutated.insert(fresh_id);
                }
                let alias = self.push_param_binding(
                    &mut arg_bindings,
                    fresh,
                    unborrow_operand(arg.clone()),
                    orig_moved[i],
                );
                if !is_mut {
                    param_aliases.push((fresh_id, i, alias));
                }
            }
        }
        if is_pipe && last_start > 0 && last_start < arg_bindings.len() {
            arg_bindings.rotate_left(last_start);
        }
        let mut body = c_body;
        ce_inline::remap_expr(&mut body, &mut param_map, self.next_local, &mut mutated);
        if let Some(borrow) = t_borrow {
            substitute_local(&mut body, t_id, &borrow);
        }
        Some(ExpandedCall {
            arg_bindings,
            body,
            param_aliases,
        })
    }

    /// PS09 (FP-D08): matches `for i in 1 ..< t.length do K` following `let mut acc = t[0]`.
    fn match_reduce_from_one(
        &self,
        expr: &TypedExpr,
        t_id: usize,
        init_local: &Local,
        len_aliases: &BTreeSet<usize>,
    ) -> Option<Consumer> {
        let TypedExprKind::ForRange(fr) = &expr.kind else {
            return None;
        };
        if fr.descending
            || !fr.exclusive
            || fr.start_open
            || !is_int_lit(&fr.start, 1)
            || !is_int_lit(&fr.step, 1)
            || !is_length_of_or_alias(&fr.finish, t_id, len_aliases)
        {
            return None;
        }
        let idx_id = fr.local.id;
        let mut only_indexed = true;
        let mut idx_outside_t = false;
        inspect_indexed_uses(
            &fr.body,
            t_id,
            idx_id,
            &mut only_indexed,
            &mut idx_outside_t,
        );
        if !only_indexed
            || borrow_may_escape_iteration(&fr.body, None, self.module)
            || expr_has_outer_break_or_return(&fr.body, false)
        {
            return None;
        }
        Some(Consumer::ReduceFromOne {
            init_local: init_local.clone(),
            idx_local: fr.local.clone(),
            body: (*fr.body).clone(),
        })
    }

    fn match_consumer(
        &mut self,
        expr: &TypedExpr,
        t_id: usize,
        len_aliases: &BTreeSet<usize>,
        aliases: &AliasEnv<'_>,
    ) -> Option<Consumer> {
        match &expr.kind {
            TypedExprKind::ForEach(fe)
                if is_local_ref(&fe.source, t_id)
                    && !expr_mentions_local(&fe.body, t_id)
                    && fe.local.id != t_id
                    && !borrow_may_escape_iteration(&fe.body, Some(fe.local.id), self.module) =>
            {
                Some(Consumer::ForEach {
                    elem_local: fe.local.clone(),
                    body: (*fe.body).clone(),
                })
            }
            TypedExprKind::ForRange(fr)
                if !fr.descending
                    && fr.exclusive
                    && !fr.start_open
                    && is_int_lit(&fr.start, 0)
                    && is_int_lit(&fr.step, 1)
                    && is_length_of_or_alias(&fr.finish, t_id, len_aliases) =>
            {
                let idx_id = fr.local.id;
                let mut only_indexed = true;
                let mut idx_outside_t = false;
                inspect_indexed_uses(
                    &fr.body,
                    t_id,
                    idx_id,
                    &mut only_indexed,
                    &mut idx_outside_t,
                );
                if !only_indexed || borrow_may_escape_iteration(&fr.body, None, self.module) {
                    return None;
                }
                Some(Consumer::ForRange {
                    idx_local: fr.local.clone(),
                    body: (*fr.body).clone(),
                    uses_index: idx_outside_t,
                })
            }
            TypedExprKind::NewArray(count, init_fn)
                if is_length_of_or_alias(count, t_id, len_aliases) =>
            {
                let (idx_local, mut body, cap_bindings, aliased_drop_timing) =
                    self.instantiate_index_fn(init_fn, aliases, false)?;
                // `cap_bindings` must not mention `t_id` other than via `t_id` as the array read
                // inside `body` (remember `Closure` captures `values`!).
                let mut only_indexed = true;
                let mut idx_outside_t = false;
                // Substitute any immutable capture holding `t_id` directly into `body`.
                let mut kept_caps = Vec::new();
                for (cap_l, cap_e) in cap_bindings {
                    if is_local_ref(&cap_e, t_id) {
                        substitute_local(&mut body, cap_l.id, &cap_e);
                    } else if expr_mentions_local(&cap_e, t_id) {
                        return None;
                    } else {
                        kept_caps.push((cap_l, cap_e));
                    }
                }
                inspect_indexed_uses(
                    &body,
                    t_id,
                    idx_local.id,
                    &mut only_indexed,
                    &mut idx_outside_t,
                );
                if !only_indexed || borrow_may_escape_iteration(&body, None, self.module) {
                    return None;
                }
                let Some(Type::Array(out_elem_ty)) = Some(&expr.ty) else {
                    return None;
                };
                if out_elem_ty.carries_loans(&self.types()) {
                    return None;
                }
                Some(Consumer::NewArray {
                    cap_bindings: kept_caps,
                    aliased_drop_timing,
                    idx_local,
                    elem_body: body,
                    out_elem_ty: out_elem_ty.as_ref().clone(),
                    uses_index: idx_outside_t,
                    span: expr.span,
                })
            }
            TypedExprKind::Call(..) | TypedExprKind::Binary(BinaryOp::Pipe, ..) => {
                let (callee, args) = match &expr.kind {
                    TypedExprKind::Call(callee, args) => {
                        (callee.as_ref(), Cow::Borrowed(args.as_slice()))
                    }
                    TypedExprKind::Binary(BinaryOp::Pipe, lhs, rhs) => {
                        let (callee, partial) = pipe_call_parts(rhs)?;
                        let mut all = partial.to_vec();
                        all.push((**lhs).clone());
                        (callee, Cow::Owned(all))
                    }
                    _ => unreachable!(),
                };
                if !self.options.wasm_limited_heap
                    && let Some((sep_opt, parts_arg)) =
                        self.extract_string_join_call(callee, args.as_ref())
                    && (is_local_ref(parts_arg, t_id)
                        || matches!(
                            match_builtin_call(peel_shared_ref(parts_arg), self.module),
                            Some((Builtin::VecToArray | Builtin::VecIntoArray, _, [inner]))
                                if is_local_ref(inner, t_id)
                        ))
                    && sep_opt.is_none_or(|s| !expr_mentions_local(s, t_id))
                {
                    let (consumer, sep_bindings) =
                        self.build_string_join_consumer(sep_opt, expr.span)?;
                    let Consumer::StringJoin {
                        data, dummy, span, ..
                    } = consumer
                    else {
                        unreachable!()
                    };
                    return Some(Consumer::StringJoin {
                        cap_bindings: sep_bindings,
                        data,
                        dummy,
                        span,
                    });
                }
                let (builtin, _) = resolve_callee_builtin(callee, self.module)?;
                let (list_arg, cb_arg) = match (builtin, args.as_ref()) {
                    (Builtin::ListMap | Builtin::ListMapRef, [f, xs])
                        if is_local_ref(xs, t_id) && !expr_mentions_local(f, t_id) =>
                    {
                        (xs, Some(f))
                    }
                    (Builtin::ListToArray, [xs]) if is_local_ref(xs, t_id) => (xs, None),
                    _ => return None,
                };
                let types = self.types();
                if let Some(cb) = cb_arg
                    && arg_lends_inner_temporary(self.module, cb, &types)
                {
                    return None;
                }
                let src_elem_ty = collection_elem_type(&peel_shared_ref(list_arg).ty)?;
                let out_elem_ty = collection_elem_type(&expr.ty)?;
                if out_elem_ty.carries_loans(&types) {
                    return None;
                }
                let (consumer, cap_bindings) = self.build_map_to_list_consumer(
                    builtin,
                    cb_arg,
                    &src_elem_ty,
                    &out_elem_ty,
                    expr.span,
                    aliases,
                )?;
                match consumer {
                    Consumer::MapToList {
                        aliased_drop_timing,
                        elem_local,
                        elem_body,
                        out_elem_ty,
                        by_ref,
                        to_array,
                        span,
                        ..
                    } => Some(Consumer::MapToList {
                        cap_bindings,
                        aliased_drop_timing,
                        elem_local,
                        elem_body,
                        out_elem_ty,
                        by_ref,
                        to_array,
                        span,
                    }),
                    other => Some(other),
                }
            }
            _ => None,
        }
    }

    /// Inspects `between_bindings` for values whose drop may execute a user `Drop` before `P`
    /// traps (GC35 D2). Moves unconditional Copy-local drops or whole statements unused by `K` and
    /// later intervening bindings to `deferred_drops` (emitted immediately after the fused loop);
    /// returns `None` when a hazard cannot be safely moved.
    #[allow(clippy::too_many_arguments)]
    fn rescue_between_drops(
        &mut self,
        between_bindings: &mut Vec<(Local, TypedExpr)>,
        k_body: &TypedExpr,
        tail_bindings: &[(Local, TypedExpr)],
        result: Option<&TypedExpr>,
        alias_refs: &BTreeMap<usize, &TypedExpr>,
        allow_move: bool,
    ) -> Option<Vec<(Local, TypedExpr)>> {
        if between_bindings.is_empty() {
            return Some(Vec::new());
        }
        let module = self.module;
        let types = module.types();
        let mut known_pure = BTreeSet::new();
        let mut changed = true;
        while changed {
            changed = false;
            for (&id, &init) in alias_refs {
                if !known_pure.contains(&id) && is_known_drop_free(init, &known_pure, &types) {
                    known_pure.insert(id);
                    changed = true;
                }
            }
        }
        let mut k_reads = BTreeSet::new();
        collect_locals(k_body, &mut k_reads);
        let k_mutated = collect_mutated(k_body);
        let mut tail_reads = BTreeSet::new();
        for (_, e) in tail_bindings {
            collect_locals(e, &mut tail_reads);
        }
        if let Some(res) = result {
            collect_locals(res, &mut tail_reads);
        }

        let original = std::mem::take(between_bindings);
        let per_reads: Vec<BTreeSet<usize>> = original
            .iter()
            .map(|(_, e)| {
                let mut r = BTreeSet::new();
                collect_locals(e, &mut r);
                r
            })
            .collect();
        let per_mutated: Vec<BTreeSet<usize>> =
            original.iter().map(|(_, e)| collect_mutated(e)).collect();
        let mut later_between_read_counts: BTreeMap<usize, usize> = BTreeMap::new();
        let mut later_between_mut_counts: BTreeMap<usize, usize> = BTreeMap::new();
        for reads in &per_reads {
            for &id in reads {
                *later_between_read_counts.entry(id).or_insert(0) += 1;
            }
        }
        for mutated in &per_mutated {
            for &id in mutated {
                *later_between_mut_counts.entry(id).or_insert(0) += 1;
            }
        }
        let mut kept: Vec<(Local, TypedExpr)> = Vec::with_capacity(original.len());
        let mut deferred: Vec<(Local, TypedExpr)> = Vec::new();
        for idx in 0..original.len() {
            for &id in &per_reads[idx] {
                if let Some(count) = later_between_read_counts.get_mut(&id) {
                    *count -= 1;
                    if *count == 0 {
                        later_between_read_counts.remove(&id);
                    }
                }
            }
            for &id in &per_mutated[idx] {
                if let Some(count) = later_between_mut_counts.get_mut(&id) {
                    *count -= 1;
                    if *count == 0 {
                        later_between_mut_counts.remove(&id);
                    }
                }
            }

            let (local, mut expr) = original[idx].clone();
            let mut hazard = DropScan {
                module,
                types: &types,
                known_pure: &known_pure,
                k_reads: &k_reads,
                tail_reads: &tail_reads,
                later_between_reads: &later_between_read_counts,
                k_mutated: &k_mutated,
                later_between_mutated: &later_between_mut_counts,
                inner_bound: BTreeSet::new(),
                copy_locals: Vec::new(),
                unmovable: false,
            };
            hazard.visit(&expr, DropDest::Keep, false);
            if hazard.copy_locals.is_empty() && !hazard.unmovable {
                if !local.mutable && is_known_drop_free(&expr, &known_pure, &types) {
                    known_pure.insert(local.id);
                }
                kept.push((local, expr));
                continue;
            }
            if !allow_move {
                return None;
            }
            let mut moved_whole = false;
            if !hazard.unmovable && !hazard.copy_locals.is_empty() {
                // Rescue 1: copy locals dropped unconditionally. When the statement is a `Block`
                // containing unused `let _held = vid` bindings, lift those bindings directly so no
                // extra clone is introduced; otherwise append a zero-length-span read after the
                // fused loop so `last_use.rs` treats the earlier read as a refcount-bumping clone.
                let mut moved_ids: BTreeSet<usize> = BTreeSet::new();
                if let TypedExprKind::Block { bindings, result } = &mut expr.kind {
                    let mut used_in_block = vec![false; bindings.len()];
                    let mut seen_locals = BTreeSet::new();
                    collect_locals(result, &mut seen_locals);
                    for bind_idx in (0..bindings.len()).rev() {
                        used_in_block[bind_idx] = seen_locals.contains(&bindings[bind_idx].0.id);
                        collect_locals(&bindings[bind_idx].1, &mut seen_locals);
                    }
                    let mut remaining = Vec::with_capacity(bindings.len());
                    for bind_idx in 0..bindings.len() {
                        let (bl, binit) = &bindings[bind_idx];
                        if !used_in_block[bind_idx]
                            && let TypedExprKind::Local(vid) = binit.kind
                            && hazard.copy_locals.iter().any(|&(cid, _, _)| cid == vid)
                        {
                            let zspan = Span {
                                start: binit.span.start,
                                end: binit.span.start,
                                source: binit.span.source,
                            };
                            deferred.push((
                                bl.clone(),
                                TypedExpr {
                                    kind: TypedExprKind::Local(vid),
                                    ty: binit.ty.clone(),
                                    span: zspan,
                                },
                            ));
                            moved_ids.insert(vid);
                            continue;
                        }
                        remaining.push((bl.clone(), binit.clone()));
                    }
                    *bindings = remaining;
                    if bindings.is_empty() {
                        let unwrapped = (**result).clone();
                        expr = unwrapped;
                    }
                }
                let mut seen_extra = BTreeSet::new();
                for (vid, vty, vspan) in hazard.copy_locals {
                    if !moved_ids.contains(&vid) && seen_extra.insert(vid) {
                        let zspan = Span {
                            start: vspan.start,
                            end: vspan.start,
                            source: vspan.source,
                        };
                        let drop_local = self.fresh_local("$fuse_drop", vty.clone(), false, zspan);
                        deferred.push((
                            drop_local,
                            TypedExpr {
                                kind: TypedExprKind::Local(vid),
                                ty: vty,
                                span: zspan,
                            },
                        ));
                    }
                }
                if !local.mutable && is_known_drop_free(&expr, &known_pure, &types) {
                    known_pure.insert(local.id);
                }
                kept.push((local, expr));
                continue;
            }
            // Rescue 2: whole statement unused by `K` and later intervening bindings, with no
            // read/write conflict against them.
            let expr_reads = &per_reads[idx];
            let expr_mutated = &per_mutated[idx];
            let k_or_later_reads =
                |id: usize| k_reads.contains(&id) || later_between_read_counts.contains_key(&id);
            let k_or_later_mutated =
                |id: usize| k_mutated.contains(&id) || later_between_mut_counts.contains_key(&id);
            let conflicts = k_or_later_reads(local.id)
                || expr_reads.iter().any(|&id| k_or_later_mutated(id))
                || expr_mutated.iter().any(|&id| k_or_later_reads(id));
            if !conflicts {
                deferred.push((local, expr));
                moved_whole = true;
            }
            if !moved_whole {
                return None;
            }
        }
        *between_bindings = kept;
        Some(deferred)
    }

    #[allow(clippy::too_many_arguments)]
    fn try_execute_fusion(
        &mut self,
        outer_prefix: &[(Local, TypedExpr)],
        enclosing_prefix: &[(Local, TypedExpr)],
        t_local: &Local,
        producer: Producer,
        mut plan: ConsumerPlan,
        block_ty: &Type,
        block_span: Span,
        aliases: &AliasEnv<'_>,
        inline_prefix_aliases: bool,
    ) -> Option<TypedExpr> {
        let t_id = t_local.id;
        self.trace
            .begin(self.inlined, plan.consumer.body_expr().span);

        // E7: WASM limited heap refuses to eliminate growing builders. `--report fusion` collects
        // on the native configuration, where this heap is not limited, so E7 has no `FusionCheck`.
        if self.options.wasm_limited_heap
            && matches!(&producer, Producer::Builder { cap: None, .. })
        {
            return None;
        }
        // PS11 (FP-K11): `Consumer::StringJoin` only fuses `Producer::Builder` (`Vec<string>`)
        // on unlimited-heap targets; `Producer::Comprehension` stays on `llvm_strings.rs`'s
        // `@tz.specialized.join.*` streaming buffer path.
        if matches!(plan.consumer, Consumer::StringJoin { .. })
            && (self.options.wasm_limited_heap
                || !matches!(producer, Producer::Builder { .. })
                || producer.elem_ty() != &Type::String)
        {
            return None;
        }

        self.trace.checking(FusionCheck::EarlyExit);
        // PB58: a build for size fuses only what runs in one loop, with one copy of the element
        // and of `K`: a copy at each exit or read can cost more than the array it saves.
        let one_copy = self.options.effort == simplify::Effort::Size;
        // E5 duplication limit for multi-push builders (total duplicated AST nodes, matching the
        // residual/view duplication bounds below so multi-element literals do not unroll large
        // consumers and bloat code).
        let k_body_nodes = plan.consumer.body_nodes();
        if let Producer::Builder { push_count, .. } = &producer
            && *push_count > 1
            && (one_copy || (*push_count).saturating_mul(k_body_nodes) > DUPLICATE_BODY_NODES)
        {
            return None;
        }

        let mut local_env = aliases.child();
        for (l, e) in outer_prefix {
            if !l.mutable {
                local_env.insert_borrowed(l.id, e);
            }
        }
        match &producer {
            Producer::Builder {
                prefix_bindings, ..
            } => {
                for (l, e) in prefix_bindings {
                    if !l.mutable {
                        local_env.insert_borrowed(l.id, e);
                    }
                }
            }
            Producer::Comprehension {
                prefix_bindings,
                capture_bindings,
                ..
            } => {
                for (l, e) in prefix_bindings.iter().chain(capture_bindings.iter()) {
                    if !l.mutable {
                        local_env.insert_borrowed(l.id, e);
                    }
                }
            }
        }
        for (l, e) in &plan.between_bindings {
            if !l.mutable {
                local_env.insert_borrowed(l.id, e);
            }
        }
        if let Consumer::NewArray { cap_bindings, .. }
        | Consumer::MapToList { cap_bindings, .. }
        | Consumer::StringJoin { cap_bindings, .. } = &plan.consumer
        {
            for (l, e) in cap_bindings {
                if !l.mutable {
                    local_env.insert_borrowed(l.id, e);
                }
            }
        }
        self.trace.checking(FusionCheck::DropTiming);
        // E4 (drop timing): locals lifted out of a producer call/block must not delay observable
        // drops (or memory-only drops before an allocation under wasm_limited_heap) past
        // `plan.tail_bindings`, `plan.result`, or `C3`'s output array allocation.
        if !self.delayed_drop_allowed(
            producer.delayed_drop(),
            &plan.tail_bindings,
            plan.result.as_ref(),
            matches!(
                plan.consumer,
                Consumer::NewArray { .. }
                    | Consumer::MapToList { .. }
                    | Consumer::StringJoin { .. }
                    | Consumer::View { .. }
            ),
            &local_env,
            block_span,
        ) {
            return None;
        }
        let is_view = matches!(plan.consumer, Consumer::View { .. });
        let is_len_consumer = matches!(plan.consumer, Consumer::Length { .. });
        // PS09 (FP-D08): duplicating `elem_body` once for `i = 0` in `ReduceFromOne` respects the
        // body-duplication budget (and smaller cap under `-Os`/`-Oz`).
        if let (Consumer::ReduceFromOne { .. }, Producer::Comprehension { elem_body, .. }) =
            (&plan.consumer, &producer)
        {
            let cap = if one_copy { 16 } else { DUPLICATE_BODY_NODES };
            if count_nodes(elem_body) > cap {
                return None;
            }
        }
        let has_early_exit = plan.consumer.has_outer_break_or_return();
        let has_continue = plan.consumer.has_outer_continue();

        self.trace.checking(FusionCheck::EarlyExit);
        // E5 (GA73): intervening statements must not exit early before P finishes running.
        let has_outer_exit = |e: &TypedExpr| {
            expr_has_outer_break_or_return(e, false) || expr_has_outer_continue(e, false)
        };
        if plan.between_bindings.iter().any(|(_, e)| has_outer_exit(e)) {
            return None;
        }
        if let Consumer::NewArray { cap_bindings, .. }
        | Consumer::MapToList { cap_bindings, .. }
        | Consumer::StringJoin { cap_bindings, .. } = &plan.consumer
            && cap_bindings.iter().any(|(_, e)| has_outer_exit(e))
        {
            return None;
        }

        // E5: for early exit, P must not itself exit early, all pushes must lie inside the
        // single outermost loop with no trailing statements after that loop, and P must not
        // assign any local outside P or any local read after the consumer loop (GA73).
        if has_early_exit {
            match &producer {
                Producer::Builder { body_bindings, .. } => {
                    if body_bindings.iter().any(|(_, e)| has_outer_exit(e))
                        || !builder_allows_early_exit(body_bindings, self.module)
                    {
                        return None;
                    }
                }
                Producer::Comprehension { elem_body, .. } => {
                    if has_outer_exit(elem_body) {
                        return None;
                    }
                }
            }
            let mut tail_reads = BTreeSet::new();
            for (_, e) in &plan.tail_bindings {
                collect_locals(e, &mut tail_reads);
            }
            if let Some(res) = &plan.result {
                collect_locals(res, &mut tail_reads);
            }
            if producer.assigns_outside_or_read_in_tail(&tail_reads) {
                return None;
            }
        }
        // E5: for `continue`, every push must sit in tail position of its loop body.
        if has_continue
            && let Producer::Builder { body_bindings, .. } = &producer
            && !builder_allows_continue(body_bindings, self.module)
        {
            return None;
        }

        self.trace.checking(FusionCheck::Aliasing);
        // E6 (structural): K and between_bindings must not write through `ref mut` except to
        // consumer-owned locals (or function-local uncaptured owned accumulators not read/written
        // by P), and must not assign any local read by P (PS08, FP-D02).
        let types = self.module.types();
        let p_reads = producer.read_locals();
        let mut c_allowed_mut_locals: BTreeSet<usize> = BTreeSet::new();
        let mut c_inner_decls = BTreeSet::new();
        for (l, e) in &plan.between_bindings {
            c_inner_decls.insert(l.id);
            collect_inner_decls(e, &mut c_inner_decls);
            if !p_reads.contains(&l.id) && !l.ty.carries_loans(&types) {
                c_allowed_mut_locals.insert(l.id);
            }
        }
        collect_inner_decls(plan.consumer.body_expr(), &mut c_inner_decls);
        let mut c_body_local_types = BTreeMap::new();
        collect_local_types(plan.consumer.body_expr(), &mut c_body_local_types);
        for (&id, ty) in &c_body_local_types {
            if c_inner_decls.contains(&id) && !p_reads.contains(&id) && !ty.carries_loans(&types) {
                c_allowed_mut_locals.insert(id);
            }
        }
        let mut outer_mut_candidates: Vec<(usize, Type)> = Vec::new();
        for &id in &self.fn_mutated {
            if let Some(ty) = self.fn_local_types.get(&id)
                && !c_inner_decls.contains(&id)
                && !self.fn_params.contains(&id)
                && !self.fn_captured_locals.contains(&id)
                && !p_reads.contains(&id)
                && !ty.carries_loans(&types)
            {
                c_allowed_mut_locals.insert(id);
                outer_mut_candidates.push((id, ty.clone()));
            }
        }
        if !plan.between_bindings.iter().all(|(_, e)| {
            !writes_through_ref_mut_except_set(e, &c_allowed_mut_locals)
                && !assigns_any(e, &p_reads)
        }) {
            return None;
        }
        if writes_through_ref_mut_except_set(plan.consumer.body_expr(), &c_allowed_mut_locals)
            || assigns_any(plan.consumer.body_expr(), &p_reads)
        {
            return None;
        }
        if let Consumer::NewArray { cap_bindings, .. }
        | Consumer::MapToList { cap_bindings, .. }
        | Consumer::StringJoin { cap_bindings, .. } = &plan.consumer
            && !cap_bindings.iter().all(|(_, e)| {
                !writes_through_ref_mut_except_set(e, &c_allowed_mut_locals)
                    && !assigns_any(e, &p_reads)
            })
        {
            return None;
        }
        // E6 (ownership): between_bindings and C3 cap_bindings must not consume any owned local
        // read by P (directly or through aliases). Only loan-carrying locals can borrow an outer
        // owner; non-loan-carrying owned values (such as `[i64]`) own their own storage directly
        // and need not chase upstream producer chains (PB59). When P reads a loan-carrying local
        // that is not declared inside P, has no initializer in `local_env`, and is not an
        // unmutated function parameter, its owner is unknown so every outer `needs_drop` local is
        // treated as an owner.
        let mut p_local_types = BTreeMap::new();
        producer.collect_local_types(&mut p_local_types);
        let mut p_inner = producer.declared_locals();
        let mut visited_p = BTreeSet::new();
        let mut queue: Vec<usize> = p_reads.iter().copied().collect();
        let mut owners = BTreeSet::new();
        let mut unknown_owners = false;
        while let Some(id) = queue.pop() {
            if !visited_p.insert(id) {
                continue;
            }
            if let Some(ty) = p_local_types.get(&id) {
                if ty.needs_drop(&types) {
                    owners.insert(id);
                }
                if ty.carries_loans(&types) {
                    if let Some(init) = local_env.get(id) {
                        collect_inner_decls(init, &mut p_inner);
                        collect_local_types(init, &mut p_local_types);
                        let mut next = BTreeSet::new();
                        collect_locals(init, &mut next);
                        for n_id in next {
                            if !visited_p.contains(&n_id) {
                                queue.push(n_id);
                            }
                        }
                    } else if !p_inner.contains(&id)
                        && !(self.fn_params.contains(&id) && !self.fn_mutated.contains(&id))
                    {
                        unknown_owners = true;
                    }
                }
            }
        }
        let consumes_p_owner = |e: &TypedExpr| -> bool {
            if unknown_owners {
                let mut e_types = BTreeMap::new();
                collect_local_types(e, &mut e_types);
                e_types.iter().any(|(&id, ty)| {
                    !c_inner_decls.contains(&id)
                        && ty.needs_drop(&types)
                        && e.consuming_use(id, &types).is_some()
                })
            } else {
                if owners.is_empty() {
                    return false;
                }
                let mut mentioned = BTreeSet::new();
                collect_locals(e, &mut mentioned);
                mentioned
                    .iter()
                    .any(|&id| owners.contains(&id) && e.consuming_use(id, &types).is_some())
            }
        };
        if plan
            .between_bindings
            .iter()
            .any(|(_, e)| consumes_p_owner(e))
        {
            return None;
        }
        if let Consumer::NewArray { cap_bindings, .. }
        | Consumer::MapToList { cap_bindings, .. }
        | Consumer::StringJoin { cap_bindings, .. } = &plan.consumer
            && cap_bindings.iter().any(|(_, e)| consumes_p_owner(e))
        {
            return None;
        }
        // Consumer `K` runs interleaved with `P` (or reads `P`'s inputs in a view or residual
        // loop), so `K` must not consume any owned local read by `P` (PS29).
        if consumes_p_owner(plan.consumer.body_expr()) {
            return None;
        }
        // E6 (reverse): P's body must not write through `ref mut` (outside its own builder) or
        // assign any local read by `between_bindings`, `cap_bindings`, or `K`.
        let mut c_reads = BTreeSet::new();
        for (_, e) in &plan.between_bindings {
            collect_locals(e, &mut c_reads);
        }
        collect_locals(plan.consumer.body_expr(), &mut c_reads);
        if let Consumer::NewArray { cap_bindings, .. }
        | Consumer::MapToList { cap_bindings, .. }
        | Consumer::StringJoin { cap_bindings, .. } = &plan.consumer
        {
            for (_, e) in cap_bindings {
                collect_locals(e, &mut c_reads);
            }
        }
        if let Producer::Builder { body_bindings, .. } = &producer
            && body_bindings.iter().any(|(l, _)| c_reads.contains(&l.id))
        {
            return None;
        }
        if producer.writes_to_any_or_ref_mut(&c_reads) {
            return None;
        }

        self.trace.checking(FusionCheck::Effects);
        // E3 & E4 & E5 (effects). Check producer silence first (GB89): pre-push `WasmHeapFits`
        // checks run once before any push or consumer statement and are stripped for the silence
        // test, while checks in/after the first push remain active.
        let fe = self.fusion_effects().clone();
        let p_check_block = match &producer {
            Producer::Comprehension {
                prefix_bindings,
                capture_bindings,
                count,
                idx_local,
                elem_body,
                ..
            } => {
                let mut checked_elem = elem_body.clone();
                // `base[i]` with `i` in `0 ..< base.length` is in bounds, for an array and for the
                // UTF-16 code units of a string (PS04).
                let bounded_base = match &peel_shared_ref(count).kind {
                    TypedExprKind::Length(base) => Some((
                        base,
                        collection_elem_type(&peel_shared_ref(base).ty)
                            .unwrap_or_else(|| elem_body.ty.clone()),
                    )),
                    TypedExprKind::StringLength(base) => Some((base, Type::Integer(16, false))),
                    _ => None,
                };
                if let Some((base, read_ty)) = bounded_base
                    && let TypedExprKind::Local(base_id) = peel_shared_ref(base).kind
                {
                    let dummy = TypedExpr {
                        kind: TypedExprKind::Local(usize::MAX - 1),
                        ty: read_ty,
                        span: block_span,
                    };
                    let mut base_ids = vec![base_id];
                    for (pl, pe) in prefix_bindings.iter().chain(capture_bindings.iter()) {
                        if !pl.mutable
                            && let TypedExprKind::Local(pid) = peel_shared_ref(pe).kind
                            && base_ids.contains(&pid)
                        {
                            base_ids.push(pl.id);
                        }
                    }
                    for bid in base_ids {
                        replace_indexed_access(&mut checked_elem, bid, idx_local.id, &dummy);
                    }
                }
                let p_check_bindings: Vec<(Local, TypedExpr)> = prefix_bindings
                    .iter()
                    .chain(capture_bindings.iter())
                    .filter(|(l, _)| l.mutable || l.ty != Type::Unit)
                    .map(|(l, e)| {
                        let init = if l.mutable || matches!(e.kind, TypedExprKind::Slice { .. }) {
                            // `Slice` in `prefix_bindings` executes once before `between_bindings`
                            // and the loop, so its bounds check cannot interleave with `K` (PS26).
                            TypedExpr {
                                kind: TypedExprKind::Local(usize::MAX - 2),
                                ty: l.ty.clone(),
                                span: e.span,
                            }
                        } else {
                            let mut init = e.clone();
                            strip_heap_checks(&mut init, self.module);
                            init
                        };
                        (l.clone(), init)
                    })
                    .collect();
                TypedExpr {
                    kind: TypedExprKind::Block {
                        bindings: p_check_bindings,
                        result: Box::new(checked_elem),
                    },
                    ty: Type::Unit,
                    span: block_span,
                }
            }
            Producer::Builder {
                prefix_bindings,
                body_bindings,
                ..
            } => {
                let mut p_check_bindings: Vec<(Local, TypedExpr)> = enclosing_prefix
                    .iter()
                    .chain(outer_prefix.iter())
                    .filter(|(l, _)| l.mutable)
                    .map(|(l, _)| {
                        (
                            l.clone(),
                            TypedExpr {
                                kind: TypedExprKind::Local(usize::MAX - 2),
                                ty: l.ty.clone(),
                                span: block_span,
                            },
                        )
                    })
                    .collect();
                // Keep immutable non-collection bindings (e.g. predicate closures) so
                // `FusionEffects` can resolve calls in `body_bindings`, while dummy-declaring
                // mutable locals and collection prefixes that stay before the fused loop (D4).
                for (l, e) in prefix_bindings {
                    if l.mutable || collection_elem_type(&l.ty).is_some() || l.ty == Type::Unit {
                        p_check_bindings.push((
                            l.clone(),
                            TypedExpr {
                                kind: TypedExprKind::Local(usize::MAX - 2),
                                ty: l.ty.clone(),
                                span: e.span,
                            },
                        ));
                    } else {
                        let mut init = e.clone();
                        strip_heap_checks(&mut init, self.module);
                        p_check_bindings.push((l.clone(), init));
                    }
                }
                let mut saw_push = false;
                for (l, e) in body_bindings {
                    let mut stripped = e.clone();
                    if contains_builder_push(e, self.module) {
                        saw_push = true;
                    } else if !saw_push {
                        strip_heap_checks(&mut stripped, self.module);
                    }
                    strip_builder_ops(&mut stripped, self.module);
                    p_check_bindings.push((l.clone(), stripped));
                }
                TypedExpr {
                    kind: TypedExprKind::Block {
                        bindings: p_check_bindings,
                        result: Box::new(TypedExpr {
                            kind: TypedExprKind::Unit,
                            ty: Type::Unit,
                            span: block_span,
                        }),
                    },
                    ty: Type::Unit,
                    span: block_span,
                }
            }
        };
        // PB59: materialize only the alias entries reachable from `p_check_block` (and later
        // `c_check_block` / `count`) instead of copying the entire enclosing block's bindings.
        let mut effect_aliases: BTreeMap<usize, &TypedExpr> = BTreeMap::new();
        local_env.collect_reachable_refs(&[&p_check_block], &types, &mut effect_aliases);
        // PB57: with the overflow report, arithmetic that the report covers is no silent code.
        // Like a trap of P, its report keeps its place before the code that follows P.
        let p_is_silent = fe.expr_disjoint_from(
            self.module,
            &p_check_block,
            FUSION_FORBIDDEN_FOLD,
            &effect_aliases,
        ) && !self.reports_overflow(&p_check_block);
        if !p_is_silent
            && !fe.expr_disjoint_from(
                self.module,
                &p_check_block,
                FUSION_FORBIDDEN_MAP,
                &effect_aliases,
            )
        {
            return None;
        }
        // PS04: a producer that only traps may be evaluated again. An early exit of `K` then runs
        // the elements it skips in a residual loop, and a view checks every element before its
        // first read, so each trap of P stays where it was.
        let p_trap_only = !p_is_silent
            && matches!(producer, Producer::Comprehension { .. })
            && fe.expr_disjoint_from(
                self.module,
                &p_check_block,
                FUSION_FORBIDDEN_RESIDUAL,
                &effect_aliases,
            );
        // PS26 Phase 2B: an exact-length `List.map` builder that only traps consumed by
        // `List.take k` (either fused into a silent fold like `List.sum`, or standalone building a
        // `Vec` prefix) preserves every producer trap before `List.take`'s length assert.
        let p_builder_trap_only = !p_is_silent
            && matches!(
                producer,
                Producer::Builder {
                    exact_len: true,
                    cap: Some(_),
                    ..
                }
            )
            && fe.expr_disjoint_from(
                self.module,
                &p_check_block,
                FUSION_FORBIDDEN_RESIDUAL,
                &effect_aliases,
            );
        let builder_take_prefix = if p_builder_trap_only && has_early_exit {
            match_take_prefix_consumer(
                &plan.consumer,
                &plan.between_bindings,
                t_id,
                self.module,
                &self.fn_mutated,
            )
            .filter(|info| {
                !info.has_builder_alloc
                    || (!one_copy
                        && matches!(
                            &producer,
                            Producer::Builder { body_bindings, .. }
                                if body_bindings
                                    .iter()
                                    .map(|(_, e)| count_nodes(e))
                                    .sum::<usize>()
                                    <= DUPLICATE_BODY_NODES
                        ))
            })
        } else {
            None
        };
        // The rules below refuse a P with another effect (E3), or a second evaluation (E5).
        if p_is_silent || p_trap_only || builder_take_prefix.is_some() {
            self.trace.checking(FusionCheck::EarlyExit);
        }
        if let (
            Consumer::View {
                sites,
                ranges,
                in_loop,
                ..
            },
            Producer::Comprehension { elem_body, .. },
        ) = (&plan.consumer, &producer)
        {
            // Each range of reads and the full check of a trapping P is one pass over the
            // elements. A second pass computes elements again, which only a cheap element allows,
            // and a read in a loop would run the full check of a trapping P next to that loop.
            let passes = *ranges + usize::from(!p_is_silent);
            if (one_copy && *sites + usize::from(!p_is_silent) > 1)
                || (!p_is_silent && (!p_trap_only || *in_loop))
                || (*sites > 1 && *sites * count_nodes(elem_body) > DUPLICATE_BODY_NODES)
                || (passes > 1 && !is_cheap_element(elem_body))
            {
                return None;
            }
        }
        let residual_exits = if has_early_exit && !p_is_silent && builder_take_prefix.is_none() {
            outer_exits(plan.consumer.body_expr(), false)
        } else {
            0
        };
        if residual_exits > 0 {
            let Producer::Comprehension { elem_body, .. } = &producer else {
                return None;
            };
            // A `WasmHeapFits` check or a drop deferred past the loop would be skipped by `return`.
            if one_copy
                || !p_trap_only
                || (residual_exits > 1
                    && residual_exits * count_nodes(elem_body) > DUPLICATE_BODY_NODES)
                || plan
                    .between_bindings
                    .iter()
                    .any(|(_, e)| contains_heap_fits(e, self.module))
            {
                return None;
            }
        }

        self.trace.checking(FusionCheck::Effects);
        // E3: wrap `between_bindings` + `K` (and `cap_bindings`) into a single `Block` so
        // `FusionEffects` sees `local_decls` for consumer-owned accumulators (e.g.
        // `let mut total = 0; total = total + v`). Replace `t[i]` in C2/C3 with a dummy local
        // because the fused loop reads the pushed element directly without bounds indexing.
        // When P is silent, residual `WasmHeapFits` checks in `between_bindings`/K are stripped
        // before E3 because they cannot overtake a trap or early exit in P (GB89).
        // When P is not silent, direct `WasmHeapFits` checks in `between_bindings` are deferred
        // past the fused loop (GD14), so only their count expression is checked here.
        let mut c_check_bindings: Vec<(Local, TypedExpr)> = Vec::new();
        // PS08 (FP-D02): dummy-declare eligible outer mutable locals (owned, uncaptured, not
        // read/written by P) that `between_bindings` or `K` mutate so `FusionEffects` sees them
        // as consumer-local accumulators rather than external mutations. When P is not silent,
        // only drop-free outer locals are eligible so a producer trap cannot alter drop timing.
        let mut c_mutated = BTreeSet::new();
        for (_, e) in &plan.between_bindings {
            collect_mutated_into(e, &mut c_mutated);
        }
        collect_mutated_into(plan.consumer.body_expr(), &mut c_mutated);
        for (id, ty) in &outer_mut_candidates {
            if c_mutated.contains(id) && (p_is_silent || !ty.needs_drop(&types)) {
                c_check_bindings.push((
                    Local {
                        id: *id,
                        name: String::new(),
                        ty: ty.clone(),
                        mutable: true,
                        span: block_span,
                        provenance: Provenance::Generated,
                    },
                    TypedExpr {
                        kind: TypedExprKind::Local(usize::MAX - 2),
                        ty: ty.clone(),
                        span: block_span,
                    },
                ));
            }
        }
        if p_is_silent {
            c_check_bindings.extend(plan.between_bindings.iter().cloned());
        } else {
            let is_p2 = matches!(producer, Producer::Comprehension { .. });
            c_check_bindings.extend(plan.between_bindings.iter().map(|(l, e)| {
                if let Some((Builtin::WasmHeapFits, _, [cap_arg])) =
                    match_builtin_call(e, self.module)
                {
                    (l.clone(), cap_arg.clone())
                } else if is_p2 && is_len_positive_assert(e, t_id, self.module) {
                    // `assert (n > 0)` only traps when `n == 0` (0 iterations of `P`), so hoisting
                    // it before `P2` preserves exact trap ordering.
                    (l.clone(), unit_at(e.span))
                } else if builder_take_prefix.is_some()
                    && is_take_bounds_assert(e, t_id, self.module).is_some()
                {
                    // PS26 Phase 2B: `List.take`'s length assert either runs after the full-scan
                    // fused loop or after the producer pre-check loop, preserving exact trap order.
                    (l.clone(), unit_at(e.span))
                } else {
                    (l.clone(), e.clone())
                }
            }));
        }
        let mut c_check_body = plan.consumer.body_expr().clone();
        match &plan.consumer {
            Consumer::ForRange { idx_local, .. }
            | Consumer::NewArray { idx_local, .. }
            | Consumer::ReduceFromOne { idx_local, .. } => {
                let dummy = TypedExpr {
                    kind: TypedExprKind::Local(usize::MAX),
                    ty: producer.elem_ty().clone(),
                    span: block_span,
                };
                replace_indexed_access(&mut c_check_body, t_id, idx_local.id, &dummy);
            }
            Consumer::ForEach { .. }
            | Consumer::MapToList { .. }
            | Consumer::StringJoin { .. }
            | Consumer::View { .. }
            | Consumer::Length { .. } => {}
        }
        if let Consumer::ReduceFromOne { init_local, .. } = &plan.consumer {
            c_check_bindings.push((
                init_local.clone(),
                TypedExpr {
                    kind: TypedExprKind::Local(usize::MAX - 3),
                    ty: init_local.ty.clone(),
                    span: init_local.span,
                },
            ));
        }
        if let Consumer::NewArray { cap_bindings, .. }
        | Consumer::MapToList { cap_bindings, .. }
        | Consumer::StringJoin { cap_bindings, .. } = &plan.consumer
        {
            c_check_bindings.extend(cap_bindings.clone());
        }
        if let Consumer::MapToList { elem_local, .. } = &plan.consumer {
            c_check_bindings.push((
                elem_local.clone(),
                TypedExpr {
                    kind: TypedExprKind::Local(usize::MAX),
                    ty: elem_local.ty.clone(),
                    span: block_span,
                },
            ));
        }
        let mut c_check_block = TypedExpr {
            kind: TypedExprKind::Block {
                bindings: c_check_bindings,
                result: Box::new(c_check_body),
            },
            ty: Type::Unit,
            span: block_span,
        };
        if p_is_silent {
            strip_heap_checks(&mut c_check_block, self.module);
        }
        // PB57: the loop runs `K` between the elements of P, so a report of `K` would come
        // before a trap or a report of a later element. A view runs after all of P.
        if !is_view && !is_len_consumer && !p_is_silent && self.reports_overflow(&c_check_block) {
            return None;
        }
        // PS08 (FP-D01 / FP-D03): `FUSION_FORBIDDEN_SILENT_CONSUMER` allows `Trap` and short-lived
        // pure `Alloc` ONLY for the terminal consumer of a silent (or trap-free pure allocating
        // without early exits) producer whose length is exact/bounded before the loop; `WasmHeapFits`
        // stays before the loop on wasm32. `FUSION_FORBIDDEN_FOLD` stays unchanged everywhere else.
        let producer_bounded = match &producer {
            Producer::Comprehension { .. } => true,
            Producer::Builder { cap, .. } => cap.is_some(),
        };
        let p_is_trap_free_pure = !p_is_silent
            && !has_early_exit
            && producer_bounded
            && fe.expr_disjoint_from(
                self.module,
                &p_check_block,
                FUSION_FORBIDDEN_NO_TRAP_PURE,
                &effect_aliases,
            )
            && !self.reports_overflow(&p_check_block);
        let c_forbidden = if is_view || is_len_consumer {
            FUSION_FORBIDDEN_MAP
        } else if (p_is_silent && producer_bounded) || p_is_trap_free_pure {
            FUSION_FORBIDDEN_SILENT_CONSUMER
        } else if builder_take_prefix
            .as_ref()
            .is_some_and(|info| info.has_builder_alloc)
        {
            // Pre-check loop evaluates all producer traps before `between_bindings` and `K`.
            FUSION_FORBIDDEN_SILENT_CONSUMER
        } else if p_is_silent
            && (matches!(plan.consumer, Consumer::MapToList { .. })
                || (!self.options.wasm_limited_heap
                    && matches!(
                        plan.consumer,
                        Consumer::NewArray { .. } | Consumer::StringJoin { .. }
                    )))
        {
            FUSION_FORBIDDEN_NO_TRAP_PURE
        } else if p_is_silent {
            FUSION_FORBIDDEN_RESIDUAL
        } else {
            FUSION_FORBIDDEN_FOLD
        };
        local_env.collect_reachable_refs(&[&c_check_block], &types, &mut effect_aliases);
        // PB61: when `--coverage` is active, a producer or consumer containing coverage counters
        // (directly or transitively through counted callees) must never drop, duplicate, or cut
        // short those counters via early exit, view/length rewriting, or mid-pipeline traps (e.g.
        // caught by `Domain.run`).
        let p_counted = self.options.coverage
            && has_coverage_counter(&p_check_block, self.module, &effect_aliases);
        let c_counted = self.options.coverage
            && has_coverage_counter(&c_check_block, self.module, &effect_aliases);
        if p_counted
            && (is_view || is_len_consumer || has_early_exit || builder_take_prefix.is_some())
        {
            return None;
        }
        if c_counted
            && !fe.expr_disjoint_from(
                self.module,
                &p_check_block,
                EffectSet::of(&[Effect::Trap]),
                &effect_aliases,
            )
        {
            return None;
        }
        let c_forbidden = if p_counted {
            c_forbidden.union(EffectSet::of(&[Effect::Trap]))
        } else {
            c_forbidden
        };
        if !fe.expr_disjoint_from(self.module, &c_check_block, c_forbidden, &effect_aliases) {
            return None;
        }
        // A view allocates nothing, so it keeps the size check of P only where the check can trap
        // (the length of an array that already holds elements of that size cannot).
        let view_size_is_safe = match &producer {
            Producer::Comprehension { count, elem_ty, .. } if is_view => {
                local_env.collect_reachable_refs(&[count], &types, &mut effect_aliases);
                fe.expr_disjoint_from(
                    self.module,
                    &make_wasm_heap_fits_call(elem_ty.clone(), count.clone(), block_span),
                    EffectSet::of(&[Effect::Trap]),
                    &effect_aliases,
                )
            }
            Producer::Comprehension { .. } | Producer::Builder { .. } => false,
        };

        self.trace.checking(FusionCheck::DropTiming);
        // GC35 D2: when P may trap and the program has user `Drop` implementations, ensure
        // intervening statements cannot run a `Drop` before P's trap by rescuing movable drops
        // to just after the fused loop (or aborting fusion when unmovable).
        let mut deferred_drops: Vec<(Local, TypedExpr)> = Vec::new();
        if !p_is_silent && !is_view && !self.module.user_drops.is_empty() {
            let has_heap_fits = plan
                .between_bindings
                .iter()
                .any(|(_, e)| contains_heap_fits(e, self.module));
            let allow_move = !has_heap_fits
                && !matches!(
                    plan.consumer,
                    Consumer::NewArray { .. } | Consumer::MapToList { .. }
                );
            let mut between_for_rescue = plan.between_bindings.clone();
            let between_roots: Vec<&TypedExpr> =
                between_for_rescue.iter().map(|(_, e)| e).collect();
            local_env.collect_reachable_refs(&between_roots, &types, &mut effect_aliases);
            deferred_drops = self.rescue_between_drops(
                &mut between_for_rescue,
                plan.consumer.body_expr(),
                &plan.tail_bindings,
                plan.result.as_ref(),
                &effect_aliases,
                allow_move,
            )?;
            plan.between_bindings = between_for_rescue;
            if residual_exits > 0 && !deferred_drops.is_empty() {
                return None;
            }
        }

        // All checks passed! Construct the fused expression.
        let mut out_bindings: Vec<(Local, TypedExpr)> = outer_prefix.to_vec();
        let new_start = out_bindings.len();
        let mut trailing_heap_checks: Vec<TypedExpr> = Vec::new();
        let mut deferred_between_checks: Vec<TypedExpr> = Vec::new();

        // For P2, replace any other `t.length` references in between/tail/result with `n`.
        let n_expr_for_replace = match &producer {
            Producer::Comprehension { count, .. } => {
                if is_simple_atom(count, &self.fn_mutated) {
                    Some(count.clone())
                } else {
                    None
                }
            }
            Producer::Builder { .. } => None,
        };

        let fused_expr = match producer {
            Producer::Comprehension {
                prefix_bindings,
                capture_bindings,
                mut count,
                idx_local,
                mut elem_body,
                elem_ty,
                delayed_drop: _,
                span: p_span,
            } => {
                // PB59: inline trivial immutable aliases of non-parameter locals inside
                // `prefix_bindings` and `capture_bindings` (e.g. `let $values = ref a_prev` or
                // `let $cap = ref a_prev` from expanding `Array.map`) directly into `count` and
                // `elem_body` so the next fusion stage does not run `inline_aliases_of` across
                // the entire block suffix.
                let mut prefix_subs: Vec<(usize, TypedExpr)> = Vec::new();
                for (l, mut init) in prefix_bindings {
                    for (alias_id, rep) in &prefix_subs {
                        substitute_local(&mut init, *alias_id, rep);
                    }
                    if inline_prefix_aliases
                        && !l.mutable
                        && !self.fn_mutated.contains(&l.id)
                        && is_trivial_local_or_shared_ref(&init, &self.fn_mutated)
                        && let TypedExprKind::Local(target_id) = peel_shared_ref(&init).kind
                        && !self.fn_params.contains(&target_id)
                        && !out_bindings.iter().any(|(ol, _)| ol.id == target_id)
                    {
                        prefix_subs.push((l.id, init));
                    } else {
                        out_bindings.push((l, init));
                    }
                }
                if !prefix_subs.is_empty() {
                    for (alias_id, rep) in &prefix_subs {
                        substitute_local(&mut count, *alias_id, rep);
                        substitute_local(&mut elem_body, *alias_id, rep);
                    }
                }
                let n_local = if is_simple_atom(&count, &self.fn_mutated) {
                    None
                } else {
                    let l = self.fresh_local("$fuse_n", Type::I64, false, p_span);
                    out_bindings.push((l.clone(), count.clone()));
                    Some(l)
                };
                let mut cap_subs: Vec<(usize, TypedExpr)> = Vec::new();
                for (l, mut init) in capture_bindings {
                    for (alias_id, rep) in prefix_subs.iter().chain(cap_subs.iter()) {
                        substitute_local(&mut init, *alias_id, rep);
                    }
                    if inline_prefix_aliases
                        && !l.mutable
                        && !self.fn_mutated.contains(&l.id)
                        && is_trivial_local_or_shared_ref(&init, &self.fn_mutated)
                        && let TypedExprKind::Local(target_id) = peel_shared_ref(&init).kind
                        && !self.fn_params.contains(&target_id)
                        && !out_bindings.iter().any(|(ol, _)| ol.id == target_id)
                    {
                        cap_subs.push((l.id, init));
                    } else {
                        out_bindings.push((l, init));
                    }
                }
                for (alias_id, rep) in &cap_subs {
                    substitute_local(&mut elem_body, *alias_id, rep);
                }
                let n_ref = n_local.as_ref().map_or(count.clone(), |l| TypedExpr {
                    kind: TypedExprKind::Local(l.id),
                    ty: Type::I64,
                    span: p_span,
                });
                let len_replacement = n_expr_for_replace.unwrap_or_else(|| n_ref.clone());
                for (_, e) in &mut plan.between_bindings {
                    replace_length_of(e, t_id, &len_replacement);
                }
                for (_, e) in &mut deferred_drops {
                    replace_length_of(e, t_id, &len_replacement);
                }
                for (_, e) in &mut plan.tail_bindings {
                    replace_length_of(e, t_id, &len_replacement);
                }
                if let Some(res) = &mut plan.result {
                    replace_length_of(res, t_id, &len_replacement);
                }

                // E7 & native AllocationSize: validate length/byte-size before `between_bindings`
                // and the fused loop so P's allocation check precedes intervening statements (GB89).
                if !view_size_is_safe {
                    let check = make_wasm_heap_fits_call(elem_ty.clone(), n_ref.clone(), p_span);
                    let u = self.fresh_local("$fuse_wf", Type::Unit, false, p_span);
                    out_bindings.push((u, check));
                }

                // PS04: a view over a P that may trap evaluates every element here, where P ran,
                // so the elements it computes again at its reads cannot trap.
                if is_view && !p_is_silent {
                    let pre_check = self.producer_check_loop(
                        &idx_local,
                        &elem_body,
                        int_lit(0, p_span),
                        n_ref.clone(),
                        p_span,
                    );
                    let u = self.fresh_local("$fuse_pre", Type::Unit, false, p_span);
                    out_bindings.push((u, pre_check));
                }

                // Move `between_bindings` before the fused loop, deferring direct `WasmHeapFits`
                // checks past the loop when P is not silent (GD14). A view keeps them in place:
                // its P has already run.
                if p_is_silent || is_view {
                    out_bindings.extend(plan.between_bindings);
                } else {
                    self.emit_between_deferring_heap_fits(
                        plan.between_bindings,
                        &mut out_bindings,
                        &mut deferred_between_checks,
                    );
                }

                match plan.consumer {
                    Consumer::NewArray {
                        cap_bindings,
                        aliased_drop_timing: _,
                        idx_local: c_idx,
                        elem_body: mut c_body,
                        out_elem_ty,
                        uses_index: _,
                        span: c_span,
                    } => {
                        out_bindings.extend(cap_bindings);
                        // Compose P2 + C3 directly into `NewArray(n, \i -> c_body[t[i] := p_elem])`.
                        let mut elem_p = elem_body;
                        let c_idx_expr = TypedExpr {
                            kind: TypedExprKind::Local(c_idx.id),
                            ty: Type::I64,
                            span: c_span,
                        };
                        substitute_local(&mut elem_p, idx_local.id, &c_idx_expr);
                        // Bind the producer element once, unconditionally, before `c_body` so
                        // producer traps run even on skipped branches and reads are not duplicated.
                        let p_val = self.fresh_local("$fuse_p", elem_ty.clone(), false, p_span);
                        let p_ref = TypedExpr {
                            kind: TypedExprKind::Local(p_val.id),
                            ty: elem_ty.clone(),
                            span: p_span,
                        };
                        replace_indexed_access(&mut c_body, t_id, c_idx.id, &p_ref);
                        let out_cap = if out_elem_ty == elem_ty {
                            make_vec_with_cap(out_elem_ty.clone(), n_ref.clone(), p_span)
                        } else if p_is_silent {
                            make_vec_with_cap(out_elem_ty.clone(), n_ref.clone(), c_span)
                        } else {
                            make_vec_try_cap(
                                out_elem_ty.clone(),
                                elem_ty.clone(),
                                n_ref.clone(),
                                c_span,
                            )
                        };
                        let (builder, array) = self.bounded_builder_loop(
                            out_elem_ty,
                            out_cap,
                            c_idx,
                            int_lit(0, c_span),
                            n_ref,
                            vec![(p_val, elem_p)],
                            c_body,
                            true,
                            c_span,
                        );
                        out_bindings.extend(builder);
                        array
                    }
                    Consumer::MapToList {
                        cap_bindings,
                        aliased_drop_timing: _,
                        elem_local,
                        elem_body: mut c_body,
                        out_elem_ty,
                        by_ref,
                        to_array,
                        span: c_span,
                    } => {
                        out_bindings.extend(cap_bindings);
                        let p_val = self.fresh_local("$fuse_p", elem_ty.clone(), false, p_span);
                        let arg_val = if by_ref {
                            TypedExpr {
                                kind: TypedExprKind::Borrow(
                                    Box::new(local_at(&p_val, p_span)),
                                    false,
                                ),
                                ty: Type::Reference(Box::new(elem_ty.clone()), false),
                                span: p_span,
                            }
                        } else {
                            local_at(&p_val, p_span)
                        };
                        let mut loop_bindings = vec![(p_val, elem_body)];
                        if elem_local.mutable {
                            loop_bindings.push((elem_local, arg_val));
                        } else {
                            substitute_local(&mut c_body, elem_local.id, &arg_val);
                        }
                        let out_cap = if out_elem_ty == elem_ty {
                            make_vec_with_cap(out_elem_ty.clone(), n_ref.clone(), p_span)
                        } else if p_is_silent {
                            make_vec_with_cap(out_elem_ty.clone(), n_ref.clone(), c_span)
                        } else {
                            make_vec_try_cap(
                                out_elem_ty.clone(),
                                elem_ty.clone(),
                                n_ref.clone(),
                                c_span,
                            )
                        };
                        let (builder, result) = self.bounded_builder_loop(
                            out_elem_ty,
                            out_cap,
                            idx_local,
                            int_lit(0, c_span),
                            n_ref,
                            loop_bindings,
                            c_body,
                            to_array,
                            c_span,
                        );
                        out_bindings.extend(builder);
                        result
                    }
                    Consumer::ForEach { elem_local, body } => {
                        let mut k_body = body;
                        if residual_exits > 0 {
                            let source_array = residual_slice_source(
                                &count,
                                &idx_local,
                                &elem_body,
                                &out_bindings[new_start..],
                                &self.fn_mutated,
                                &types,
                            );
                            let residual = Residual {
                                idx_local: &idx_local,
                                elem_body: &elem_body,
                                counter: idx_local.id,
                                finish: &n_ref,
                                source_array,
                                span: p_span,
                            };
                            self.insert_residual_loops(&mut k_body, false, &residual);
                        }
                        if residual_exits == 0
                            && let Some(str_source) = string_unit_comprehension_source(
                                &count,
                                idx_local.id,
                                &elem_body,
                                &self.fn_mutated,
                            )
                        {
                            let val_local =
                                self.fresh_local(&elem_local.name, elem_ty.clone(), false, p_span);
                            substitute_local(
                                &mut k_body,
                                elem_local.id,
                                &local_at(&val_local, p_span),
                            );
                            self.build_string_unit_for_each(
                                str_source,
                                idx_local.id,
                                elem_body,
                                val_local,
                                k_body,
                                p_span,
                            )
                        } else {
                            let val_local =
                                self.fresh_local(&elem_local.name, elem_ty.clone(), false, p_span);
                            substitute_local(
                                &mut k_body,
                                elem_local.id,
                                &local_at(&val_local, p_span),
                            );
                            let loop_body = TypedExpr {
                                kind: TypedExprKind::Block {
                                    bindings: vec![(val_local, elem_body)],
                                    result: Box::new(k_body),
                                },
                                ty: Type::Unit,
                                span: p_span,
                            };
                            TypedExpr {
                                kind: TypedExprKind::ForRange(Box::new(TypedForRange {
                                    local: idx_local,
                                    start: Box::new(int_lit(0, p_span)),
                                    step: Box::new(int_lit(1, p_span)),
                                    finish: Box::new(n_ref),
                                    body: Box::new(loop_body),
                                    descending: false,
                                    exclusive: true,
                                    start_open: false,
                                })),
                                ty: Type::Unit,
                                span: p_span,
                            }
                        }
                    }
                    Consumer::ForRange {
                        idx_local: c_idx,
                        mut body,
                        uses_index,
                    } => {
                        if residual_exits > 0 {
                            let source_array = residual_slice_source(
                                &count,
                                &idx_local,
                                &elem_body,
                                &out_bindings[new_start..],
                                &self.fn_mutated,
                                &types,
                            );
                            let residual = Residual {
                                idx_local: &idx_local,
                                elem_body: &elem_body,
                                counter: c_idx.id,
                                finish: &n_ref,
                                source_array,
                                span: p_span,
                            };
                            self.insert_residual_loops(&mut body, false, &residual);
                        }
                        let elem_tmp = self.fresh_local("$fuse_v", elem_ty.clone(), false, p_span);
                        replace_indexed_access(
                            &mut body,
                            t_id,
                            c_idx.id,
                            &local_at(&elem_tmp, p_span),
                        );
                        if residual_exits == 0
                            && !uses_index
                            && let Some(str_source) = string_unit_comprehension_source(
                                &count,
                                idx_local.id,
                                &elem_body,
                                &self.fn_mutated,
                            )
                        {
                            self.build_string_unit_for_each(
                                str_source,
                                idx_local.id,
                                elem_body,
                                elem_tmp,
                                body,
                                p_span,
                            )
                        } else {
                            let mut p_elem = elem_body;
                            substitute_local(&mut p_elem, idx_local.id, &local_at(&c_idx, p_span));
                            let loop_body = TypedExpr {
                                kind: TypedExprKind::Block {
                                    bindings: vec![(elem_tmp, p_elem)],
                                    result: Box::new(body),
                                },
                                ty: Type::Unit,
                                span: p_span,
                            };
                            TypedExpr {
                                kind: TypedExprKind::ForRange(Box::new(TypedForRange {
                                    local: c_idx,
                                    start: Box::new(int_lit(0, p_span)),
                                    step: Box::new(int_lit(1, p_span)),
                                    finish: Box::new(n_ref),
                                    body: Box::new(loop_body),
                                    descending: false,
                                    exclusive: true,
                                    start_open: false,
                                })),
                                ty: Type::Unit,
                                span: p_span,
                            }
                        }
                    }
                    Consumer::ReduceFromOne {
                        init_local,
                        idx_local: c_idx,
                        mut body,
                    } => {
                        // PS09 (FP-D08): `between_bindings` already emitted `assert (n > 0)` at
                        // its original span; initialize `init_local = elem(0)` and loop `1 ..< n`.
                        let mut elem_zero = elem_body.clone();
                        let mut zero_map = BTreeMap::new();
                        let mut zero_mutated = BTreeSet::new();
                        ce_inline::remap_expr(
                            &mut elem_zero,
                            &mut zero_map,
                            self.next_local,
                            &mut zero_mutated,
                        );
                        substitute_local(&mut elem_zero, idx_local.id, &int_lit(0, p_span));
                        out_bindings.push((init_local, elem_zero));

                        let elem_tmp = self.fresh_local("$fuse_v", elem_ty.clone(), false, p_span);
                        let mut p_elem = elem_body;
                        let c_idx_expr = TypedExpr {
                            kind: TypedExprKind::Local(c_idx.id),
                            ty: Type::I64,
                            span: p_span,
                        };
                        substitute_local(&mut p_elem, idx_local.id, &c_idx_expr);
                        replace_indexed_access(
                            &mut body,
                            t_id,
                            c_idx.id,
                            &TypedExpr {
                                kind: TypedExprKind::Local(elem_tmp.id),
                                ty: elem_ty.clone(),
                                span: p_span,
                            },
                        );
                        let loop_body = TypedExpr {
                            kind: TypedExprKind::Block {
                                bindings: vec![(elem_tmp, p_elem)],
                                result: Box::new(body),
                            },
                            ty: Type::Unit,
                            span: p_span,
                        };
                        TypedExpr {
                            kind: TypedExprKind::ForRange(Box::new(TypedForRange {
                                local: c_idx,
                                start: Box::new(int_lit(1, p_span)),
                                step: Box::new(int_lit(1, p_span)),
                                finish: Box::new(n_ref),
                                body: Box::new(loop_body),
                                descending: false,
                                exclusive: true,
                                start_open: false,
                            })),
                            ty: Type::Unit,
                            span: p_span,
                        }
                    }
                    Consumer::View { mut region, .. } => {
                        let source = ViewSource {
                            t_id,
                            n: &n_ref,
                            idx_local: &idx_local,
                            elem_body: &elem_body,
                            elem_ty: &elem_ty,
                        };
                        self.rewrite_view_reads(&mut region, &source, None);
                        region
                    }
                    Consumer::Length { .. } => {
                        unreachable!("length consumer only matches a builder producer")
                    }
                    Consumer::StringJoin { .. } => {
                        unreachable!("StringJoin consumer only matches a builder producer")
                    }
                }
            }
            Producer::Builder {
                prefix_bindings,
                builder_id,
                cap,
                prior_try_elem,
                cap_span,
                mut body_bindings,
                elem_ty,
                push_count: _,
                has_prior_heap_check,
                is_array_literal: _,
                exact_len,
                delayed_drop: _,
                span: p_span,
            } => {
                out_bindings.extend(prefix_bindings);

                // PS26 Phase 2B: when an exact-length builder (e.g. `List.map`) has known
                // capacity `cap`, materialize `cap` once if non-trivial and replace `t.length`
                // mentions across `between_bindings` / `tail_bindings` / `result`.
                let exact_len_ref = if exact_len && let Some(cap_expr) = &cap {
                    if is_simple_atom(cap_expr, &self.fn_mutated) {
                        Some(cap_expr.clone())
                    } else {
                        let l = self.fresh_local("$fuse_n", Type::I64, false, p_span);
                        out_bindings.push((l.clone(), cap_expr.clone()));
                        Some(local_at(&l, p_span))
                    }
                } else {
                    None
                };
                if let Some(len_ref) = &exact_len_ref {
                    for (_, e) in &mut plan.between_bindings {
                        replace_length_of(e, t_id, len_ref);
                    }
                    for (_, e) in &mut deferred_drops {
                        replace_length_of(e, t_id, len_ref);
                    }
                    for (_, e) in &mut plan.tail_bindings {
                        replace_length_of(e, t_id, len_ref);
                    }
                    if let Some(res) = &mut plan.result {
                        replace_length_of(res, t_id, len_ref);
                    }
                }

                // E7 & native AllocationSize: validate bounded builder capacity before
                // `between_bindings` (first check, or 2nd+ when P is silent); defer only when P
                // may trap/diverge (GB89).
                if let Some(cap_expr) = exact_len_ref.clone().or_else(|| cap.clone()) {
                    let check = make_wasm_heap_fits_call(elem_ty.clone(), cap_expr, p_span);
                    if has_prior_heap_check && !p_is_silent {
                        trailing_heap_checks.push(check);
                    } else {
                        let u = self.fresh_local("$fuse_wf", Type::Unit, false, p_span);
                        out_bindings.push((u, check));
                    }
                }

                // PS26 Phase 2B: when a trapping `List.map` is consumed by standalone `List.take`
                // (`has_builder_alloc`), evaluate every producer element once in a pre-check loop
                // before `List.take`'s length assert and output `Vec.with_cap`.
                let mut deferred_take_asserts: Vec<(Local, TypedExpr)> = Vec::new();
                if let Some(take_info) = &builder_take_prefix {
                    if take_info.has_builder_alloc {
                        let mut pre_check_bindings = body_bindings.clone();
                        let mut map = BTreeMap::new();
                        let mut mutated = BTreeSet::new();
                        for (l, e) in &mut pre_check_bindings {
                            let fresh = self.fresh_local(&l.name, l.ty.clone(), l.mutable, l.span);
                            ce_inline::remap_expr(e, &mut map, self.next_local, &mut mutated);
                            map.insert(l.id, fresh.id);
                            *l = fresh;
                            strip_builder_pushes_for(e, builder_id, self.module, self.next_local);
                        }
                        out_bindings.extend(pre_check_bindings);
                    } else {
                        // Single-pass `List.map (trapping) |> List.take |> List.sum`: defer the
                        // `List.take` bounds assert past the fused loop and rewrite the prefix
                        // `break` into `if index < k then { ... }` so every element's trap runs.
                        plan.between_bindings.retain(|(l, e)| {
                            if is_take_bounds_assert_any(e, self.module) {
                                deferred_take_asserts.push((l.clone(), e.clone()));
                                return false;
                            }
                            true
                        });
                        if let Consumer::ForEach { body, .. } = &mut plan.consumer {
                            rewrite_take_break_to_guard(
                                body,
                                take_info.idx_id,
                                &take_info.count_expr,
                            );
                        }
                    }
                }

                // Any `let len = t.length` and `WasmHeapFits(T, t.length | len)` left in
                // `between_bindings` or `tail_bindings` by an earlier comprehension fusion pass
                // cannot read `t.length` once builder `t` is eliminated: drop unused length
                // aliases and drop/defer/rewrite the `WasmHeapFits` checks against the emitted
                // item counter.
                let mut builder_len_aliases = BTreeSet::new();
                plan.between_bindings.retain(|(l, e)| {
                    if !l.mutable && is_length_of(e, t_id) {
                        builder_len_aliases.insert(l.id);
                        return false;
                    }
                    true
                });
                plan.tail_bindings.retain(|(l, e)| {
                    if !l.mutable && is_length_of(e, t_id) {
                        builder_len_aliases.insert(l.id);
                        return false;
                    }
                    true
                });
                let mut deferred_len_checks: Vec<(Type, Span)> = Vec::new();
                plan.between_bindings.retain(|(_, e)| {
                    if let Some((Builtin::WasmHeapFits, check_types, [arg])) =
                        match_builtin_call(e, self.module)
                        && is_length_of_or_alias(arg, t_id, &builder_len_aliases)
                    {
                        if let Some(check_ty) = check_types.first()
                            && (self.options.wasm_limited_heap || *check_ty != elem_ty)
                        {
                            deferred_len_checks.push((check_ty.clone(), e.span));
                        }
                        return false;
                    }
                    true
                });
                let mut has_tail_len_checks = false;
                plan.tail_bindings.retain(|(_, e)| {
                    if let Some((Builtin::WasmHeapFits, check_types, [arg])) =
                        match_builtin_call(e, self.module)
                        && is_length_of_or_alias(arg, t_id, &builder_len_aliases)
                    {
                        if let Some(check_ty) = check_types.first()
                            && (self.options.wasm_limited_heap || *check_ty != elem_ty)
                        {
                            has_tail_len_checks = true;
                            return true;
                        }
                        return false;
                    }
                    true
                });

                // PS09 (FP-D08): defer `assert (t.length > 0)` from `between_bindings` until after
                // `P1`'s loop so it checks the emitted element count `$fuse_oi > 0` at its exact
                // original trap span.
                let mut deferred_len_asserts: Vec<(Local, TypedExpr)> = Vec::new();
                if matches!(plan.consumer, Consumer::ReduceFromOne { .. }) {
                    plan.between_bindings.retain(|(l, e)| {
                        if is_len_positive_assert(e, t_id, self.module) {
                            deferred_len_asserts.push((l.clone(), e.clone()));
                            return false;
                        }
                        true
                    });
                }

                if p_is_silent {
                    out_bindings.extend(plan.between_bindings);
                } else {
                    self.emit_between_deferring_heap_fits(
                        plan.between_bindings,
                        &mut out_bindings,
                        &mut deferred_between_checks,
                    );
                }

                if let Consumer::ReduceFromOne { init_local, .. } = &plan.consumer {
                    let placeholder = zero_scalar_lit(&init_local.ty, init_local.span)
                        .expect("ReduceFromOne over P1 requires scalar zero literal");
                    out_bindings.push((init_local.clone(), placeholder));
                }

                // PS11 (FP-K11): initialize streaming string accumulator locals for
                // `Consumer::StringJoin` over `P1`.
                if let Consumer::StringJoin {
                    cap_bindings,
                    data,
                    span: c_span,
                    ..
                } = &plan.consumer
                {
                    out_bindings.extend(cap_bindings.clone());
                    out_bindings.push((data.out_str.clone(), empty_string_lit(*c_span)));
                    out_bindings.push((data.cap_local.clone(), int_lit(0, *c_span)));
                    if let Some(fl) = &data.first_local {
                        out_bindings.push((fl.clone(), bool_lit(true, *c_span)));
                    }
                }

                // For C3 / `List.map` / `List.mapr` / `List.to_array` over P1, allocate the
                // rebuilt output builder right before P1's loop.
                let out_builder = match &plan.consumer {
                    Consumer::NewArray {
                        cap_bindings,
                        out_elem_ty,
                        span: c_span,
                        ..
                    } => Some((cap_bindings, out_elem_ty, *c_span, true)),
                    Consumer::MapToList {
                        cap_bindings,
                        out_elem_ty,
                        to_array,
                        span: c_span,
                        ..
                    } => Some((cap_bindings, out_elem_ty, *c_span, *to_array)),
                    _ => None,
                }
                .map(|(cap_bindings, out_elem_ty, c_span, to_array)| {
                    out_bindings.extend(cap_bindings.clone());
                    let ob = self.fresh_local(
                        "$fuse_out",
                        Type::Vec(Box::new(out_elem_ty.clone())),
                        true,
                        c_span,
                    );
                    let first_elem = prior_try_elem.as_ref().unwrap_or(&elem_ty);
                    let first_span = cap_span.unwrap_or(p_span);
                    let init = match &cap {
                        Some(n) => {
                            if out_elem_ty == first_elem {
                                make_vec_with_cap(out_elem_ty.clone(), n.clone(), first_span)
                            } else if p_is_silent {
                                make_vec_with_cap(out_elem_ty.clone(), n.clone(), c_span)
                            } else {
                                make_vec_try_cap(
                                    out_elem_ty.clone(),
                                    first_elem.clone(),
                                    n.clone(),
                                    c_span,
                                )
                            }
                        }
                        None => make_vec_empty(out_elem_ty.clone(), c_span),
                    };
                    out_bindings.push((ob.clone(), init));
                    (ob, out_elem_ty.clone(), cap.is_some(), to_array)
                });

                // For C2/C3 with `uses_index`, `Consumer::Length` (PS08 FP-D04 / FP-K02), or
                // deferred `WasmHeapFits(T, t.length)` checks, add a 0-based counter incremented
                // per emitted item.
                let needs_counter = !deferred_len_checks.is_empty()
                    || has_tail_len_checks
                    || matches!(
                        &plan.consumer,
                        Consumer::ForRange {
                            uses_index: true,
                            ..
                        } | Consumer::NewArray {
                            uses_index: true,
                            ..
                        } | Consumer::ReduceFromOne { .. }
                            | Consumer::Length { .. }
                    );
                let out_idx_local = if needs_counter {
                    let l = self.fresh_local("$fuse_oi", Type::I64, true, p_span);
                    out_bindings.push((l.clone(), int_lit(0, p_span)));
                    Some(l)
                } else {
                    None
                };

                // Replace every push to `builder_id` in `body_bindings` with consumer step `K`.
                let hoist_leading_break = p_is_silent
                    || builder_take_prefix
                        .as_ref()
                        .is_some_and(|info| info.has_builder_alloc);
                for (_, init) in &mut body_bindings {
                    self.replace_builder_pushes(
                        init,
                        builder_id,
                        &elem_ty,
                        t_id,
                        &plan.consumer,
                        out_builder.as_ref(),
                        out_idx_local.as_ref(),
                        hoist_leading_break,
                    );
                }
                out_bindings.extend(body_bindings);
                out_bindings.extend(deferred_take_asserts);
                if let Some(cnt_local) = &out_idx_local {
                    for (assert_local, mut assert_expr) in deferred_len_asserts {
                        let cnt_ref = local_at(cnt_local, assert_expr.span);
                        replace_length_of(&mut assert_expr, t_id, &cnt_ref);
                        out_bindings.push((assert_local, assert_expr));
                    }
                    for (check_ty, check_span) in deferred_len_checks {
                        trailing_heap_checks.push(make_wasm_heap_fits_call(
                            check_ty,
                            local_at(cnt_local, check_span),
                            check_span,
                        ));
                    }
                    if has_tail_len_checks {
                        for (_, e) in &mut plan.tail_bindings {
                            if let Some((Builtin::WasmHeapFits, check_types, [arg])) =
                                match_builtin_call(e, self.module)
                                && is_length_of_or_alias(arg, t_id, &builder_len_aliases)
                                && let Some(check_ty) = check_types.first().cloned()
                            {
                                let check_span = e.span;
                                *e = make_wasm_heap_fits_call(
                                    check_ty,
                                    local_at(cnt_local, check_span),
                                    check_span,
                                );
                            }
                        }
                    }
                }

                if let Some((ob, out_elem_ty, bounded, to_array)) = out_builder {
                    if !to_array {
                        make_list_of_vec_move(out_elem_ty, &ob, p_span)
                    } else if bounded {
                        make_vec_into_array(out_elem_ty, &ob, p_span)
                    } else {
                        make_vec_to_array(out_elem_ty, &ob, p_span)
                    }
                } else if let Consumer::StringJoin {
                    data, span: c_span, ..
                } = &plan.consumer
                {
                    let fit_local = self.fresh_local("$fuse_jfit", Type::Unit, false, *c_span);
                    out_bindings.push((
                        fit_local,
                        make_accum_string_fit(&data.cap_local, &data.out_str, *c_span),
                    ));
                    local_at(&data.out_str, *c_span)
                } else if is_len_consumer {
                    let cnt_local = out_idx_local.expect("Consumer::Length initializes counter");
                    let cnt_ref = local_at(&cnt_local, p_span);
                    if cap.is_none() {
                        // Preserve wasm32 static heap-limit trap for the omitted builder.
                        let check =
                            make_wasm_heap_fits_call(elem_ty.clone(), cnt_ref.clone(), p_span);
                        let u = self.fresh_local("$fuse_wf_cnt", Type::Unit, false, p_span);
                        out_bindings.push((u, check));
                    }
                    for (_, e) in &mut plan.tail_bindings {
                        replace_length_of(e, t_id, &cnt_ref);
                    }
                    out_bindings.extend(std::mem::take(&mut plan.tail_bindings));
                    let mut res = plan.result.take().unwrap_or_else(|| unit_at(p_span));
                    replace_length_of(&mut res, t_id, &cnt_ref);
                    res
                } else {
                    TypedExpr {
                        kind: TypedExprKind::Unit,
                        ty: Type::Unit,
                        span: p_span,
                    }
                }
            }
        };

        trailing_heap_checks.extend(deferred_between_checks);
        // PR91: update `fn_mutated` incrementally with only the newly synthesized statements so
        // subsequent fusions in the same pass see fresh mutable locals without rescanning the
        // whole function.
        for (_, e) in &out_bindings[new_start..] {
            collect_mutated_into(e, &mut self.fn_mutated);
        }
        collect_mutated_into(&fused_expr, &mut self.fn_mutated);

        if !deferred_drops.is_empty() || !trailing_heap_checks.is_empty() {
            if let Some(c_local) = plan.consumer_binding_local {
                out_bindings.push((c_local, fused_expr));
                out_bindings.extend(deferred_drops);
                for check in trailing_heap_checks {
                    let u = self.fresh_local("$fuse_wf2", Type::Unit, false, block_span);
                    out_bindings.push((u, check));
                }
                out_bindings.extend(plan.tail_bindings);
                let result = plan.result.unwrap_or(TypedExpr {
                    kind: TypedExprKind::Unit,
                    ty: Type::Unit,
                    span: block_span,
                });
                return Some(TypedExpr {
                    kind: TypedExprKind::Block {
                        bindings: out_bindings,
                        result: Box::new(result),
                    },
                    ty: block_ty.clone(),
                    span: block_span,
                });
            } else {
                let res_local =
                    self.fresh_local("$fuse_res", fused_expr.ty.clone(), false, block_span);
                out_bindings.push((res_local.clone(), fused_expr));
                out_bindings.extend(deferred_drops);
                for check in trailing_heap_checks {
                    let u = self.fresh_local("$fuse_wf2", Type::Unit, false, block_span);
                    out_bindings.push((u, check));
                }
                return Some(TypedExpr {
                    kind: TypedExprKind::Block {
                        bindings: out_bindings,
                        result: Box::new(TypedExpr {
                            kind: TypedExprKind::Local(res_local.id),
                            ty: res_local.ty,
                            span: block_span,
                        }),
                    },
                    ty: block_ty.clone(),
                    span: block_span,
                });
            }
        }

        if let Some(c_local) = plan.consumer_binding_local {
            out_bindings.push((c_local, fused_expr));
            out_bindings.extend(plan.tail_bindings);
            let result = plan.result.unwrap_or(TypedExpr {
                kind: TypedExprKind::Unit,
                ty: Type::Unit,
                span: block_span,
            });
            Some(TypedExpr {
                kind: TypedExprKind::Block {
                    bindings: out_bindings,
                    result: Box::new(result),
                },
                ty: block_ty.clone(),
                span: block_span,
            })
        } else if out_bindings.is_empty() {
            Some(fused_expr)
        } else {
            Some(TypedExpr {
                kind: TypedExprKind::Block {
                    bindings: out_bindings,
                    result: Box::new(fused_expr),
                },
                ty: block_ty.clone(),
                span: block_span,
            })
        }
    }

    fn emit_between_deferring_heap_fits(
        &mut self,
        between: Vec<(Local, TypedExpr)>,
        out_bindings: &mut Vec<(Local, TypedExpr)>,
        deferred: &mut Vec<TypedExpr>,
    ) {
        for (local, init) in between {
            if let Some((Builtin::WasmHeapFits, types, [cap_arg])) =
                match_builtin_call(&init, self.module)
                && let Some(elem_ty) = types.first().cloned()
            {
                let cap_span = cap_arg.span;
                let cap_expr = cap_arg.clone();
                let check_span = init.span;
                let cap_local = self.fresh_local("$fuse_wf_cap", Type::I64, false, cap_span);
                let cap_ref = TypedExpr {
                    kind: TypedExprKind::Local(cap_local.id),
                    ty: Type::I64,
                    span: cap_span,
                };
                out_bindings.push((cap_local, cap_expr));
                out_bindings.push((
                    local,
                    TypedExpr {
                        kind: TypedExprKind::Unit,
                        ty: Type::Unit,
                        span: check_span,
                    },
                ));
                deferred.push(make_wasm_heap_fits_call(elem_ty, cap_ref, check_span));
            } else {
                out_bindings.push((local, init));
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn replace_builder_pushes(
        &mut self,
        expr: &mut TypedExpr,
        builder_id: usize,
        elem_ty: &Type,
        t_id: usize,
        consumer: &Consumer,
        out_builder: Option<&(Local, Type, bool, bool)>,
        out_idx_local: Option<&Local>,
        hoist_leading_break: bool,
    ) {
        if let Some((builtin, _types, args)) = match_builtin_call(expr, self.module)
            && matches!(
                builtin,
                Builtin::VecPushWithinStd | Builtin::VecPushMut | Builtin::VecPushMutStd
            )
            && let [val_arg, ref_arg] = args
            && is_mut_local_ref(ref_arg, builder_id)
        {
            let span = expr.span;
            let val_expr = val_arg.clone();
            *expr = self.instantiate_consumer_step(
                val_expr,
                elem_ty,
                t_id,
                consumer,
                out_builder,
                out_idx_local,
                hoist_leading_break,
                span,
            );
            return;
        }
        let _ = expr.try_for_each_child_mut(&mut |child| {
            self.replace_builder_pushes(
                child,
                builder_id,
                elem_ty,
                t_id,
                consumer,
                out_builder,
                out_idx_local,
                hoist_leading_break,
            );
            Ok(())
        });
    }

    #[allow(clippy::too_many_arguments)]
    fn instantiate_consumer_step(
        &mut self,
        val_expr: TypedExpr,
        elem_ty: &Type,
        t_id: usize,
        consumer: &Consumer,
        out_builder: Option<&(Local, Type, bool, bool)>,
        out_idx_local: Option<&Local>,
        hoist_leading_break: bool,
        span: Span,
    ) -> TypedExpr {
        let mut bindings = Vec::new();
        // PS26 Phase 2B: for a silent (or already pre-checked) producer consumed by a prefix
        // `ForEach` starting with `if index == k then break` (where the guard does not read the
        // element), evaluate the guard BEFORE `val_expr` so `List.map f |> List.take k` computes
        // `f` on only the first `k` elements.
        let mut hoisted_guard = false;
        if hoist_leading_break
            && out_idx_local.is_none()
            && let Consumer::ForEach { elem_local, body } = consumer
            && let TypedExprKind::Block {
                bindings: k_binds, ..
            } = &body.kind
            && let Some((g_local, g_init)) = k_binds.first()
            && g_local.ty == Type::Unit
            && is_guarded_break_stmt(g_init)
            && !expr_mentions_local(g_init, elem_local.id)
        {
            let fresh_g = self.fresh_local(&g_local.name, g_local.ty.clone(), false, g_local.span);
            bindings.push((fresh_g, g_init.clone()));
            hoisted_guard = true;
        }
        let val_local = self.fresh_local("$fuse_v", elem_ty.clone(), false, span);
        bindings.push((val_local.clone(), val_expr));

        // If a filtered output index counter is active, capture & advance it before `K` so even
        // `continue` inside `K` leaves the counter incremented.
        let cur_idx_expr = out_idx_local.map(|oi| {
            let cur = self.fresh_local("$fuse_ci", Type::I64, false, span);
            bindings.push((
                cur.clone(),
                TypedExpr {
                    kind: TypedExprKind::Local(oi.id),
                    ty: Type::I64,
                    span,
                },
            ));
            // The counter is no arithmetic of the program: the overflow report leaves it out.
            let counted = self.inlined.made(span);
            let inc = TypedExpr {
                kind: TypedExprKind::Assign(
                    Box::new(TypedExpr {
                        kind: TypedExprKind::Local(oi.id),
                        ty: Type::I64,
                        span,
                    }),
                    Box::new(TypedExpr {
                        kind: TypedExprKind::Binary(
                            BinaryOp::Add,
                            Box::new(TypedExpr {
                                kind: TypedExprKind::Local(oi.id),
                                ty: Type::I64,
                                span,
                            }),
                            Box::new(int_lit(1, span)),
                        ),
                        ty: Type::I64,
                        span: counted,
                    }),
                ),
                ty: Type::Unit,
                span,
            };
            let u = self.fresh_local("$fuse_inc", Type::Unit, false, span);
            bindings.push((u, inc));
            TypedExpr {
                kind: TypedExprKind::Local(cur.id),
                ty: Type::I64,
                span,
            }
        });

        let result = match consumer {
            Consumer::ForEach { elem_local, body } => {
                let mut k = body.clone();
                if hoisted_guard
                    && let TypedExprKind::Block {
                        bindings: k_binds, ..
                    } = &mut k.kind
                    && !k_binds.is_empty()
                {
                    k_binds.remove(0);
                }
                let mut map = BTreeMap::new();
                let mut mutated = BTreeSet::new();
                let replacement = TypedExpr {
                    kind: TypedExprKind::Local(val_local.id),
                    ty: elem_ty.clone(),
                    span,
                };
                ce_inline::remap_expr(&mut k, &mut map, self.next_local, &mut mutated);
                substitute_local(&mut k, elem_local.id, &replacement);
                k
            }
            Consumer::ForRange {
                idx_local, body, ..
            } => {
                let mut k = body.clone();
                let mut map = BTreeMap::new();
                let mut mutated = BTreeSet::new();
                ce_inline::remap_expr(&mut k, &mut map, self.next_local, &mut mutated);
                replace_indexed_access(
                    &mut k,
                    t_id,
                    idx_local.id,
                    &TypedExpr {
                        kind: TypedExprKind::Local(val_local.id),
                        ty: elem_ty.clone(),
                        span,
                    },
                );
                if let Some(ci) = cur_idx_expr {
                    substitute_local(&mut k, idx_local.id, &ci);
                }
                k
            }
            Consumer::NewArray {
                idx_local,
                elem_body,
                ..
            } => {
                let (ob, out_elem_ty, bounded, _) = out_builder.expect("C3 has rebuilt builder");
                let mut k = elem_body.clone();
                let mut map = BTreeMap::new();
                let mut mutated = BTreeSet::new();
                ce_inline::remap_expr(&mut k, &mut map, self.next_local, &mut mutated);
                replace_indexed_access(
                    &mut k,
                    t_id,
                    idx_local.id,
                    &TypedExpr {
                        kind: TypedExprKind::Local(val_local.id),
                        ty: elem_ty.clone(),
                        span,
                    },
                );
                if let Some(ci) = cur_idx_expr {
                    substitute_local(&mut k, idx_local.id, &ci);
                }
                if *bounded {
                    make_vec_push_within(out_elem_ty.clone(), k, ob, span)
                } else {
                    make_vec_push_mut(out_elem_ty.clone(), k, ob, span)
                }
            }
            Consumer::MapToList {
                elem_local,
                elem_body,
                by_ref,
                ..
            } => {
                let (ob, out_elem_ty, bounded, _) =
                    out_builder.expect("MapToList has rebuilt builder");
                let mut k = elem_body.clone();
                let mut map = BTreeMap::new();
                let mut mutated = BTreeSet::new();
                ce_inline::remap_expr(&mut k, &mut map, self.next_local, &mut mutated);
                let arg_val = if *by_ref {
                    TypedExpr {
                        kind: TypedExprKind::Borrow(Box::new(local_at(&val_local, span)), false),
                        ty: Type::Reference(Box::new(elem_ty.clone()), false),
                        span,
                    }
                } else {
                    local_at(&val_local, span)
                };
                if elem_local.mutable {
                    let fresh_p = self.fresh_local(
                        &elem_local.name,
                        elem_local.ty.clone(),
                        true,
                        elem_local.span,
                    );
                    substitute_local(&mut k, elem_local.id, &local_at(&fresh_p, span));
                    bindings.push((fresh_p, arg_val));
                } else {
                    substitute_local(&mut k, elem_local.id, &arg_val);
                }
                if *bounded {
                    make_vec_push_within(out_elem_ty.clone(), k, ob, span)
                } else {
                    make_vec_push_mut(out_elem_ty.clone(), k, ob, span)
                }
            }
            Consumer::ReduceFromOne {
                init_local,
                idx_local,
                body,
            } => {
                let ci = cur_idx_expr.expect("ReduceFromOne over P1 initializes element counter");
                let mut k = body.clone();
                let mut map = BTreeMap::new();
                let mut mutated = BTreeSet::new();
                ce_inline::remap_expr(&mut k, &mut map, self.next_local, &mut mutated);
                replace_indexed_access(
                    &mut k,
                    t_id,
                    idx_local.id,
                    &TypedExpr {
                        kind: TypedExprKind::Local(val_local.id),
                        ty: elem_ty.clone(),
                        span,
                    },
                );
                substitute_local(&mut k, idx_local.id, &ci);
                let is_first = TypedExpr {
                    kind: TypedExprKind::Binary(
                        BinaryOp::Equal,
                        Box::new(ci),
                        Box::new(int_lit(0, span)),
                    ),
                    ty: Type::Bool,
                    span,
                };
                let init_assign = TypedExpr {
                    kind: TypedExprKind::Assign(
                        Box::new(local_at(init_local, span)),
                        Box::new(local_at(&val_local, span)),
                    ),
                    ty: Type::Unit,
                    span,
                };
                TypedExpr {
                    kind: TypedExprKind::If {
                        condition: Box::new(is_first),
                        then_branch: Box::new(init_assign),
                        else_branch: Box::new(k),
                    },
                    ty: Type::Unit,
                    span,
                }
            }
            Consumer::StringJoin { data, .. } => {
                let piece_ref = TypedExpr {
                    kind: TypedExprKind::Borrow(Box::new(local_at(&val_local, span)), false),
                    ty: Type::Reference(Box::new(Type::String), false),
                    span,
                };
                let append_piece =
                    make_accum_string_append(piece_ref, &data.cap_local, &data.out_str, span);
                if let (Some(fl), Some(sl)) = (&data.first_local, &data.sep_local) {
                    let sep_ref = if matches!(sl.ty, Type::Reference(..)) {
                        local_at(sl, span)
                    } else {
                        TypedExpr {
                            kind: TypedExprKind::Borrow(Box::new(local_at(sl, span)), false),
                            ty: Type::Reference(Box::new(Type::String), false),
                            span,
                        }
                    };
                    let clear_first = TypedExpr {
                        kind: TypedExprKind::Assign(
                            Box::new(local_at(fl, span)),
                            Box::new(bool_lit(false, span)),
                        ),
                        ty: Type::Unit,
                        span,
                    };
                    let append_sep =
                        make_accum_string_append(sep_ref, &data.cap_local, &data.out_str, span);
                    let sep_step = TypedExpr {
                        kind: TypedExprKind::If {
                            condition: Box::new(local_at(fl, span)),
                            then_branch: Box::new(clear_first),
                            else_branch: Box::new(append_sep),
                        },
                        ty: Type::Unit,
                        span,
                    };
                    let step_u = self.fresh_local("$fuse_js", Type::Unit, false, span);
                    bindings.push((step_u, sep_step));
                }
                append_piece
            }
            Consumer::Length { .. } => unit_at(span),
            Consumer::View { .. } => unreachable!("a view consumer reads a comprehension"),
        };

        TypedExpr {
            kind: TypedExprKind::Block {
                bindings,
                result: Box::new(result),
            },
            ty: Type::Unit,
            span,
        }
    }

    /// A copy of the producer element expression `elem_body` with fresh locals, at `index`.
    fn producer_elem_at(
        &mut self,
        idx_local: &Local,
        elem_body: &TypedExpr,
        index: &TypedExpr,
    ) -> TypedExpr {
        let mut elem = elem_body.clone();
        let mut map = BTreeMap::new();
        let mut mutated = BTreeSet::new();
        ce_inline::remap_expr(&mut elem, &mut map, self.next_local, &mut mutated);
        substitute_local(&mut elem, idx_local.id, index);
        elem
    }

    /// `for i in start ..< finish do { let _ = elem_body(i) }`: evaluates producer elements for
    /// their traps only (PS04).
    fn producer_check_loop(
        &mut self,
        idx_local: &Local,
        elem_body: &TypedExpr,
        start: TypedExpr,
        finish: TypedExpr,
        span: Span,
    ) -> TypedExpr {
        let counter = self.fresh_local(&idx_local.name, Type::I64, false, span);
        let elem = self.producer_elem_at(idx_local, elem_body, &local_at(&counter, span));
        let unused = self.fresh_local("$fuse_rv", elem.ty.clone(), false, span);
        let body = TypedExpr {
            kind: TypedExprKind::Block {
                bindings: vec![(unused, elem)],
                result: Box::new(unit_at(span)),
            },
            ty: Type::Unit,
            span,
        };
        TypedExpr {
            kind: TypedExprKind::ForRange(Box::new(TypedForRange {
                local: counter,
                start: Box::new(start),
                step: Box::new(int_lit(1, span)),
                finish: Box::new(finish),
                body: Box::new(body),
                descending: false,
                exclusive: true,
                start_open: false,
            })),
            ty: Type::Unit,
            span,
        }
    }

    /// PS04: before every `return` and every `break` of the fused loop in its body `expr`, runs the
    /// producer elements after the current one, in index order. The exits are the ones
    /// `outer_exits` counts; `K` has no other edge out of the loop, because it neither traps nor
    /// raises (`FUSION_FORBIDDEN_FOLD`).
    fn insert_residual_loops(
        &mut self,
        expr: &mut TypedExpr,
        in_nested_loop: bool,
        residual: &Residual<'_>,
    ) {
        match &mut expr.kind {
            TypedExprKind::Return(value) => {
                self.insert_residual_loops(value, in_nested_loop, residual);
                let span = expr.span;
                let held = self.fresh_local("$fuse_ret", value.ty.clone(), false, span);
                let returned = std::mem::replace(value.as_mut(), local_at(&held, span));
                let rest = self.residual_loop(residual);
                let step = self.fresh_local("$fuse_rest", Type::Unit, false, span);
                let exit = std::mem::replace(expr, unit_at(span));
                *expr = TypedExpr {
                    ty: exit.ty.clone(),
                    kind: TypedExprKind::Block {
                        bindings: vec![(held, returned), (step, rest)],
                        result: Box::new(exit),
                    },
                    span,
                };
            }
            TypedExprKind::Break if !in_nested_loop => {
                let span = expr.span;
                let rest = self.residual_loop(residual);
                let step = self.fresh_local("$fuse_rest", Type::Unit, false, span);
                let exit = std::mem::replace(expr, unit_at(span));
                *expr = TypedExpr {
                    ty: exit.ty.clone(),
                    kind: TypedExprKind::Block {
                        bindings: vec![(step, rest)],
                        result: Box::new(exit),
                    },
                    span,
                };
            }
            TypedExprKind::ForEach(fe) => {
                self.insert_residual_loops(&mut fe.source, in_nested_loop, residual);
                self.insert_residual_loops(&mut fe.body, true, residual);
            }
            TypedExprKind::ForRange(fr) => {
                self.insert_residual_loops(&mut fr.start, in_nested_loop, residual);
                self.insert_residual_loops(&mut fr.finish, in_nested_loop, residual);
                self.insert_residual_loops(&mut fr.step, in_nested_loop, residual);
                self.insert_residual_loops(&mut fr.body, true, residual);
            }
            TypedExprKind::While { condition, body } => {
                self.insert_residual_loops(condition, in_nested_loop, residual);
                self.insert_residual_loops(body, true, residual);
            }
            TypedExprKind::Lambda(_) => {}
            _ => {
                let _ = expr.try_for_each_child_mut(&mut |child| {
                    self.insert_residual_loops(child, in_nested_loop, residual);
                    Ok(())
                });
            }
        }
    }

    fn residual_loop(&mut self, residual: &Residual<'_>) -> TypedExpr {
        let span = residual.span;
        let next = TypedExpr {
            kind: TypedExprKind::Binary(
                BinaryOp::Add,
                Box::new(TypedExpr {
                    kind: TypedExprKind::Local(residual.counter),
                    ty: Type::I64,
                    span,
                }),
                Box::new(int_lit(1, span)),
            ),
            ty: Type::I64,
            span: self.inlined.made(span),
        };
        // PS26 Phase 3: when `elem_body` reads only `src[idx_local]` over a sliceable array whose
        // length is `finish`, iterate over `ref src[counter + 1 ..< finish]` so LLVM shares the
        // pointer and countdown induction variable between the main loop and the residual loop.
        if let Some((src_id, src_array, src_elem_ty)) = &residual.source_array {
            let slice_ty =
                Type::Reference(Box::new(Type::Array(Box::new(src_elem_ty.clone()))), false);
            let slice_span = self.inlined.made(span);
            let slice_expr = TypedExpr {
                kind: TypedExprKind::Slice {
                    value: Box::new(autoderef_expr((*src_array).clone())),
                    start: Some(Box::new(next)),
                    end: Some(Box::new(residual.finish.clone())),
                },
                ty: slice_ty.clone(),
                span: slice_span,
            };
            let sl_local = self.fresh_local("$fuse_rsl", slice_ty.clone(), false, slice_span);
            let rx = self.fresh_local("$fuse_rx", src_elem_ty.clone(), false, span);
            let mut elem = residual.elem_body.clone();
            let mut map = BTreeMap::new();
            let mut mutated = BTreeSet::new();
            ce_inline::remap_expr(&mut elem, &mut map, self.next_local, &mut mutated);
            replace_indexed_access(
                &mut elem,
                *src_id,
                residual.idx_local.id,
                &local_at(&rx, span),
            );
            let unused = self.fresh_local("$fuse_rv", elem.ty.clone(), false, span);
            let body = TypedExpr {
                kind: TypedExprKind::Block {
                    bindings: vec![(unused, elem)],
                    result: Box::new(unit_at(span)),
                },
                ty: Type::Unit,
                span,
            };
            let for_each = TypedExpr {
                kind: TypedExprKind::ForEach(Box::new(crate::check::TypedForEach {
                    owner: self.fresh_local("$enumerable", slice_ty, false, slice_span),
                    local: rx,
                    source: Box::new(autoderef_expr(local_at(&sl_local, slice_span))),
                    body: Box::new(body),
                })),
                ty: Type::Unit,
                span,
            };
            return TypedExpr {
                kind: TypedExprKind::Block {
                    bindings: vec![(sl_local, slice_expr)],
                    result: Box::new(for_each),
                },
                ty: Type::Unit,
                span,
            };
        }
        self.producer_check_loop(
            residual.idx_local,
            residual.elem_body,
            next,
            residual.finish.clone(),
            span,
        )
    }

    /// `let mut out = builder; for counter in start ..< finish do { loop_bindings; let v = elem;
    /// push v }` and the `Vec.__into_array out` that finishes it. This bounded builder stands for a
    /// comprehension, because fusion cannot synthesize the function of a new `NewArray`.
    #[allow(clippy::too_many_arguments)]
    fn bounded_builder_loop(
        &mut self,
        out_elem_ty: Type,
        builder: TypedExpr,
        counter: Local,
        start: TypedExpr,
        finish: TypedExpr,
        mut loop_bindings: Vec<Binding>,
        elem: TypedExpr,
        to_array: bool,
        span: Span,
    ) -> (Vec<Binding>, TypedExpr) {
        let out = self.fresh_local(
            "$fuse_out",
            Type::Vec(Box::new(out_elem_ty.clone())),
            true,
            span,
        );
        let value = self.fresh_local("$fuse_v", out_elem_ty.clone(), false, span);
        let push = make_vec_push_within(out_elem_ty.clone(), local_at(&value, span), &out, span);
        loop_bindings.push((value, elem));
        let body = TypedExpr {
            kind: TypedExprKind::Block {
                bindings: loop_bindings,
                result: Box::new(push),
            },
            ty: Type::Unit,
            span,
        };
        let fill = TypedExpr {
            kind: TypedExprKind::ForRange(Box::new(TypedForRange {
                local: counter,
                start: Box::new(start),
                step: Box::new(int_lit(1, span)),
                finish: Box::new(finish),
                body: Box::new(body),
                descending: false,
                exclusive: true,
                start_open: false,
            })),
            ty: Type::Unit,
            span,
        };
        let step = self.fresh_local("$fuse_loop", Type::Unit, false, span);
        let finished = if to_array {
            make_vec_into_array(out_elem_ty, &out, span)
        } else {
            make_list_of_vec_move(out_elem_ty, &out, span)
        };
        (vec![(out, builder), (step, fill)], finished)
    }

    /// PS04: a consumer that reads the comprehension array `t` only by position. It is tried after
    /// the loop consumers C1-C3 and covers the statements from the first to the last read of `t`.
    fn find_view_consumer(
        &mut self,
        t: &Local,
        producer: &Producer,
        after: &[Binding],
        result: &TypedExpr,
        use_hint: Option<(&BlockUseIndex, usize)>,
    ) -> Option<ConsumerPlan> {
        let Producer::Comprehension {
            idx_local, elem_ty, ..
        } = producer
        else {
            return None;
        };
        if idx_local.ty != Type::I64
            || !matches!(t.ty, Type::Array(_))
            || elem_ty.needs_drop(&self.types())
        {
            return None;
        }
        let fast_hint = use_hint.filter(|(idx, _)| !idx.has_decl_after(t.id));
        if fast_hint.is_none() && after.iter().any(|(l, _)| l.id == t.id) {
            return None;
        }
        let reads = |e: &TypedExpr| !mentions_only_length(e, t.id);

        // PB59: when `BlockUseIndex` is available and no slice alias exists, locate `first`/`last`
        // in O(uses of `t`) and reject non-view single-statement / result readers BEFORE cloning
        // `after.to_vec()`.
        if let Some((idx, offset)) = fast_hint {
            let uses = idx.uses_after(t.id, offset - 1);
            let mut first: Option<usize> = None;
            let mut last: Option<usize> = None;
            for &(abs_i, _) in uses {
                count_binding_visit(1);
                let rel = abs_i - offset;
                if reads(&after[rel].1) {
                    if first.is_none() {
                        first = Some(rel);
                    }
                    last = Some(rel);
                }
            }
            let res_reads = idx.result_mentions(t.id) > 0 && reads(result);
            if first.is_none() && !res_reads {
                return None;
            }
            if !idx.has_slice_alias_after(t.id, offset - 1)
                && ((first.is_none() && res_reads)
                    || (first.is_some() && first == last && !res_reads))
            {
                let cut = first.unwrap_or(after.len());
                let mut region = match first {
                    Some(i) => after[i].1.clone(),
                    None => result.clone(),
                };
                for &(abs_i, _) in uses {
                    let rel = abs_i - offset;
                    if rel >= cut {
                        break;
                    }
                    let (l, init) = &after[rel];
                    if !l.mutable && !self.fn_mutated.contains(&l.id) && is_length_of(init, t.id) {
                        substitute_local(&mut region, l.id, init);
                    }
                }
                let mut builders = Vec::new();
                self.normalize_view_consumer(&mut region, t, 0, &mut builders);
                let mut scan = ViewScan {
                    t_id: t.id,
                    elem_ty,
                    sites: 0,
                    ranges: 0,
                    in_loop: false,
                    varying: BTreeSet::new(),
                };
                if !scan.accepts(&region, ViewPos::Once) || scan.sites == 0 {
                    return None;
                }
                let mut checked = region.clone();
                for builder_id in builders {
                    strip_builder_pushes_for(
                        &mut checked,
                        builder_id,
                        self.module,
                        self.next_local,
                    );
                }
                let (between_bindings, consumer_binding_local, tail_bindings, plan_result) =
                    match first {
                        Some(i) => (
                            after[..i].to_vec(),
                            Some(after[i].0.clone()),
                            after[i + 1..].to_vec(),
                            Some(result.clone()),
                        ),
                        None => (after.to_vec(), None, Vec::new(), None),
                    };
                return Some(ConsumerPlan {
                    between_bindings,
                    consumer: Consumer::View {
                        region,
                        checked,
                        sites: scan.sites,
                        ranges: scan.ranges,
                        in_loop: scan.in_loop,
                    },
                    consumer_binding_local,
                    tail_bindings,
                    result: plan_result,
                    delayed_drop: DropTiming::Unaffected,
                });
            }
        } else if !reads(result)
            && !after.iter().any(|(_, e)| {
                count_binding_visit(1);
                reads(e)
            })
        {
            return None;
        }
        let mut after = after.to_vec();
        let mut result = result.clone();
        forward_slice_alias(&mut after, &mut result, t.id);
        let first = after.iter().position(|(_, e)| {
            count_binding_visit(1);
            reads(e)
        });
        let last = after.iter().rposition(|(_, e)| {
            count_binding_visit(1);
            reads(e)
        });
        let (mut region, consumer_binding_local, tail_bindings, plan_result) =
            match (first, last, reads(&result)) {
                (None, _, false) => return None,
                (None, _, true) => (result, None, Vec::new(), None),
                (Some(i), Some(j), false) if i == j => {
                    let tail = after.split_off(i + 1);
                    let (local, init) = after.pop()?;
                    (init, Some(local), tail, Some(result))
                }
                (Some(i), ..) => {
                    let (ty, span) = (result.ty.clone(), result.span);
                    let region = TypedExpr {
                        kind: TypedExprKind::Block {
                            bindings: after.split_off(i),
                            result: Box::new(result),
                        },
                        ty,
                        span,
                    };
                    (region, None, Vec::new(), None)
                }
            };
        // `let len = t.length` before the reads: the reads see `t.length` itself.
        for (l, init) in &after {
            if !l.mutable && !self.fn_mutated.contains(&l.id) && is_length_of(init, t.id) {
                substitute_local(&mut region, l.id, init);
            }
        }
        let mut builders = Vec::new();
        self.normalize_view_consumer(&mut region, t, 0, &mut builders);
        let mut scan = ViewScan {
            t_id: t.id,
            elem_ty,
            sites: 0,
            ranges: 0,
            in_loop: false,
            varying: BTreeSet::new(),
        };
        if !scan.accepts(&region, ViewPos::Once) || scan.sites == 0 {
            return None;
        }
        let mut checked = region.clone();
        for builder_id in builders {
            strip_builder_pushes_for(&mut checked, builder_id, self.module, self.next_local);
        }
        Some(ConsumerPlan {
            between_bindings: after,
            consumer: Consumer::View {
                region,
                checked,
                sites: scan.sites,
                ranges: scan.ranges,
                in_loop: scan.in_loop,
            },
            consumer_binding_local,
            tail_bindings,
            result: plan_result,
            delayed_drop: DropTiming::Unaffected,
        })
    }

    /// Prepares a consumer of `t` for `ViewScan` (PS04): expands in place each call that receives
    /// `t`, replaces a comprehension over a closure that captures `t` with its builder loop
    /// (recording the builder in `builders`), drops the aliases of `t`, and forwards
    /// `let s = ref t[a ..< b]` into a directly following `deref s`.
    fn normalize_view_consumer(
        &mut self,
        expr: &mut TypedExpr,
        t: &Local,
        depth: usize,
        builders: &mut Vec<usize>,
    ) {
        if depth <= MAX_FORWARD_DEPTH {
            if let Some(consumer) = self.extract_consumer_call(expr, t.id, true)
                && let Some(call) = self.expand_consumer_call(&consumer, t.id, &t.ty)
            {
                *expr = TypedExpr {
                    kind: TypedExprKind::Block {
                        bindings: call.arg_bindings,
                        result: Box::new(call.body),
                    },
                    ty: expr.ty.clone(),
                    span: expr.span,
                };
                self.normalize_view_consumer(expr, t, depth + 1, builders);
                return;
            }
            if let Some((looped, builder_id)) = self.view_comprehension_loop(expr, t.id) {
                *expr = looped;
                builders.push(builder_id);
            }
        }
        if let TypedExprKind::Block { bindings, result } = &mut expr.kind {
            let (inlined, inlined_result) =
                inline_aliases_of(t.id, bindings, result, &self.fn_mutated);
            *bindings = inlined;
            **result = inlined_result;
        }
        let _ = expr.try_for_each_child_mut(&mut |child| {
            self.normalize_view_consumer(child, t, depth, builders);
            Ok(())
        });
        if let TypedExprKind::Block { bindings, result } = &mut expr.kind {
            forward_slice_alias(bindings, result, t.id);
        }
    }

    /// `new [U](count, \i -> body)` whose closure captures `t`, as the bounded builder loop that
    /// `ViewScan` reads, with the id of its builder.
    fn view_comprehension_loop(
        &mut self,
        expr: &TypedExpr,
        t_id: usize,
    ) -> Option<(TypedExpr, usize)> {
        let TypedExprKind::NewArray(count, init_fn) = &expr.kind else {
            return None;
        };
        let TypedExprKind::Closure(_, captures) = &init_fn.peel_callable_cast().kind else {
            return None;
        };
        let Type::Array(out_elem_ty) = &expr.ty else {
            return None;
        };
        if !captures.iter().any(|c| expr_mentions_local(c, t_id))
            || out_elem_ty.carries_loans(&self.types())
        {
            return None;
        }
        let empty_aliases = AliasEnv::empty();
        let (idx_local, mut body, cap_bindings, _) =
            self.instantiate_index_fn(init_fn, &empty_aliases, false)?;
        let span = expr.span;
        let mut bindings = Vec::new();
        // `count` is evaluated once, before the captures, as the comprehension evaluates it.
        let count = if is_simple_atom(count, &self.fn_mutated) || is_length_of(count, t_id) {
            count.as_ref().clone()
        } else {
            let held = self.fresh_local("$fuse_m", Type::I64, false, count.span);
            let held_ref = local_at(&held, count.span);
            bindings.push((held, count.as_ref().clone()));
            held_ref
        };
        for (cap_local, cap_init) in cap_bindings {
            if is_local_ref(&cap_init, t_id) {
                substitute_local(&mut body, cap_local.id, &cap_init);
            } else {
                bindings.push((cap_local, cap_init));
            }
        }
        if borrow_may_escape_iteration(&body, None, self.module) {
            return None;
        }
        let builder = make_vec_with_cap(out_elem_ty.as_ref().clone(), count.clone(), span);
        let (fill, array) = self.bounded_builder_loop(
            out_elem_ty.as_ref().clone(),
            builder,
            idx_local,
            int_lit(0, span),
            count,
            Vec::new(),
            body,
            true,
            span,
        );
        let builder_id = fill[0].0.id;
        bindings.extend(fill);
        Some((
            TypedExpr {
                kind: TypedExprKind::Block {
                    bindings,
                    result: Box::new(array),
                },
                ty: expr.ty.clone(),
                span,
            },
            builder_id,
        ))
    }

    /// Replaces the reads of a view consumer with the producer's elements (PS04). `full_counter`
    /// is the counter of the enclosing `for c in 0 ..< t.length`.
    fn rewrite_view_reads(
        &mut self,
        expr: &mut TypedExpr,
        source: &ViewSource<'_>,
        full_counter: Option<usize>,
    ) {
        let replacement = match view_read(expr, source.t_id) {
            Some(ViewRead::Length) => Some(source.n.clone()),
            Some(ViewRead::Pick(index)) => {
                let proven =
                    full_counter.is_some_and(|c| index_in_full_range(index, c, source.t_id));
                let mut index = index.clone();
                replace_length_of(&mut index, source.t_id, source.n);
                Some(self.view_pick(source, index, proven, expr.span))
            }
            Some(ViewRead::Copy(slice)) => {
                let TypedExprKind::Slice { start, end, .. } = &slice.kind else {
                    unreachable!("`view_read` returns a slice")
                };
                let mut bounds = [start, end].map(|bound| bound.as_deref().cloned());
                for bound in bounds.iter_mut().flatten() {
                    replace_length_of(bound, source.t_id, source.n);
                }
                let [start, end] = bounds;
                Some(self.view_copy(source, start, end, slice.span, expr.span))
            }
            None => None,
        };
        if let Some(replacement) = replacement {
            *expr = replacement;
            return;
        }
        if let TypedExprKind::ForRange(fr) = &mut expr.kind {
            let full = (!fr.descending
                && fr.exclusive
                && !fr.start_open
                && is_int_lit(&fr.start, 0)
                && is_int_lit(&fr.step, 1)
                && is_length_of(&fr.finish, source.t_id))
            .then_some(fr.local.id);
            self.rewrite_view_reads(&mut fr.start, source, full_counter);
            self.rewrite_view_reads(&mut fr.step, source, full_counter);
            self.rewrite_view_reads(&mut fr.finish, source, full_counter);
            self.rewrite_view_reads(&mut fr.body, source, full);
            return;
        }
        let _ = expr.try_for_each_child_mut(&mut |child| {
            self.rewrite_view_reads(child, source, full_counter);
            Ok(())
        });
    }

    /// `t[index]` on a view: the producer element at `index`, after the bounds check of the read
    /// unless the index is `proven` in `0 ..< n`.
    fn view_pick(
        &mut self,
        source: &ViewSource<'_>,
        index: TypedExpr,
        proven: bool,
        span: Span,
    ) -> TypedExpr {
        let at = self.fresh_local("$fuse_at", Type::I64, false, index.span);
        let at_ref = local_at(&at, index.span);
        let elem = self.producer_elem_at(source.idx_local, source.elem_body, &at_ref);
        let value = if proven {
            elem
        } else {
            let in_bounds = and_expr(
                compare_expr(BinaryOp::LessEqual, int_lit(0, span), at_ref.clone()),
                compare_expr(BinaryOp::Less, at_ref.clone(), source.n.clone()),
            );
            TypedExpr {
                kind: TypedExprKind::If {
                    condition: Box::new(in_bounds),
                    then_branch: Box::new(elem),
                    else_branch: Box::new(out_of_bounds_read(source.elem_ty, at_ref, span)),
                },
                ty: source.elem_ty.clone(),
                span,
            }
        };
        TypedExpr {
            kind: TypedExprKind::Block {
                bindings: vec![(at, index)],
                result: Box::new(value),
            },
            ty: source.elem_ty.clone(),
            span,
        }
    }

    /// `deref (ref t[start ..< end])` on a view: a bounded builder over the producer elements of
    /// the range, after the bounds check `start <= end <= n` of the slice.
    fn view_copy(
        &mut self,
        source: &ViewSource<'_>,
        start: Option<TypedExpr>,
        end: Option<TypedExpr>,
        slice_span: Span,
        span: Span,
    ) -> TypedExpr {
        let checked = start.is_some() || end.is_some();
        let from = self.fresh_local("$fuse_from", Type::I64, false, slice_span);
        let to = self.fresh_local("$fuse_to", Type::I64, false, slice_span);
        let from_ref = local_at(&from, slice_span);
        let to_ref = local_at(&to, slice_span);
        let mut bindings = vec![
            (from, start.unwrap_or_else(|| int_lit(0, slice_span))),
            (to, end.unwrap_or_else(|| source.n.clone())),
        ];
        if checked {
            let in_bounds = and_expr(
                compare_expr(
                    BinaryOp::LessEqual,
                    int_lit(0, slice_span),
                    from_ref.clone(),
                ),
                and_expr(
                    compare_expr(BinaryOp::LessEqual, from_ref.clone(), to_ref.clone()),
                    compare_expr(BinaryOp::LessEqual, to_ref.clone(), source.n.clone()),
                ),
            );
            let unused = self.fresh_local("$fuse_oob", source.elem_ty.clone(), false, slice_span);
            let failed = TypedExpr {
                kind: TypedExprKind::Block {
                    bindings: vec![(
                        unused,
                        out_of_bounds_read(source.elem_ty, int_lit(0, slice_span), slice_span),
                    )],
                    result: Box::new(unit_at(slice_span)),
                },
                ty: Type::Unit,
                span: slice_span,
            };
            let check = TypedExpr {
                kind: TypedExprKind::If {
                    condition: Box::new(in_bounds),
                    then_branch: Box::new(unit_at(slice_span)),
                    else_branch: Box::new(failed),
                },
                ty: Type::Unit,
                span: slice_span,
            };
            let step = self.fresh_local("$fuse_chk", Type::Unit, false, slice_span);
            bindings.push((step, check));
        }
        let count = TypedExpr {
            kind: TypedExprKind::Binary(
                BinaryOp::Subtract,
                Box::new(to_ref.clone()),
                Box::new(from_ref.clone()),
            ),
            ty: Type::I64,
            span: self.inlined.made(span),
        };
        let counter = self.fresh_local(&source.idx_local.name, Type::I64, false, span);
        let elem = self.producer_elem_at(
            source.idx_local,
            source.elem_body,
            &local_at(&counter, span),
        );
        let (fill, array) = self.bounded_builder_loop(
            source.elem_ty.clone(),
            make_vec_with_cap(source.elem_ty.clone(), count, span),
            counter,
            from_ref,
            to_ref,
            Vec::new(),
            elem,
            true,
            span,
        );
        bindings.extend(fill);
        TypedExpr {
            kind: TypedExprKind::Block {
                bindings,
                result: Box::new(array),
            },
            ty: Type::Array(Box::new(source.elem_ty.clone())),
            span,
        }
    }

    /// PS09 (FP-D11): fuses a flattened 2-builder partition block whose `Vec.with_cap`/`Vec.empty`
    /// bindings and loop sit in the outer `Block` right before `Match { value: Tuple([fin0, fin1]) }`.
    fn try_fuse_flat_partition_block(
        &mut self,
        bindings: &[(Local, TypedExpr)],
        result: &TypedExpr,
        block_ty: &Type,
        block_span: Span,
        aliases: &AliasEnv<'_>,
    ) -> Option<TypedExpr> {
        let TypedExprKind::Match(m) = &result.kind else {
            return None;
        };
        let TypedExprKind::Tuple(items) = &m.value.kind else {
            return None;
        };
        if items.len() != 2 || bindings.len() < 3 {
            return None;
        }
        // Locate the earliest of the two builder init bindings (`b0`, `b1`) referenced by `items`.
        let mut first_b_idx: Option<usize> = None;
        for (idx, (local, init)) in bindings.iter().enumerate() {
            if matches!(
                match_builtin_call(init, self.module),
                Some((Builtin::VecWithCapacity | Builtin::VecEmpty, _, _))
            ) && (match_builder_finish(&items[0], local.id, self.module)
                || match_builder_finish(&items[1], local.id, self.module))
            {
                first_b_idx = Some(idx);
                break;
            }
        }
        let split = first_b_idx?;
        let synthetic_val = TypedExpr {
            kind: TypedExprKind::Block {
                bindings: bindings[split..].to_vec(),
                result: m.value.clone(),
            },
            ty: m.value.ty.clone(),
            span: m.value.span,
        };
        let mut synth_match = m.clone();
        *synth_match.value = synthetic_val;
        let fused = self.try_fuse_partition_match(&synth_match, block_ty, block_span, aliases)?;
        if split == 0 {
            return Some(fused);
        }
        let mut out_bindings = bindings[..split].to_vec();
        match fused.kind {
            TypedExprKind::Block {
                bindings: fb,
                result: fr,
            } => {
                out_bindings.extend(fb);
                Some(TypedExpr {
                    kind: TypedExprKind::Block {
                        bindings: out_bindings,
                        result: fr,
                    },
                    ty: block_ty.clone(),
                    span: block_span,
                })
            }
            _ => Some(TypedExpr {
                kind: TypedExprKind::Block {
                    bindings: out_bindings,
                    result: Box::new(fused),
                },
                ty: block_ty.clone(),
                span: block_span,
            }),
        }
    }

    /// PS09 (FP-D11): fuses a 2-builder tuple producer (`let (a, b) = Array.partition pred xs` or
    /// `Array.partition_with`) destructured by a single-arm irrefutable `Match` when each side
    /// (`a`, `b`) is either unused or consumed once by an unconditional pure non-early-exiting
    /// reduction loop, eliminating both intermediate array allocations in a single pass.
    fn try_fuse_partition_match(
        &mut self,
        m: &crate::check::TypedMatch,
        result_ty: &Type,
        span: Span,
        aliases: &AliasEnv<'_>,
    ) -> Option<TypedExpr> {
        if m.arms.len() != 1 {
            return None;
        }
        let arm = &m.arms[0];
        if arm.guard.is_some() || arm.alternatives.len() != 1 {
            return None;
        }
        let alt = &arm.alternatives[0];
        if expr_mentions_local(&arm.body, m.local.id) {
            return None;
        }
        let Type::Tuple(tup_elems) = &m.value.ty else {
            return None;
        };
        if tup_elems.len() != 2 {
            return None;
        }
        let elem_ty0 = collection_elem_type(&tup_elems[0])?;
        let elem_ty1 = collection_elem_type(&tup_elems[1])?;
        if self.elem_drop_forbidden(&elem_ty0) || self.elem_drop_forbidden(&elem_ty1) {
            return None;
        }

        // Map `Field(Local(m.local.id), 0 | 1)` pattern bindings (from either `alt.steps`
        // `PatternStep::Bind` or `alt.bindings`) to `t0` / `t1`.
        let mut t0_local: Option<Local> = None;
        let mut t1_local: Option<Local> = None;
        let mut step_binds: Vec<(&Local, &TypedExpr)> = Vec::new();
        for step in &alt.steps {
            match step {
                crate::check::PatternStep::Bind(l, e) => step_binds.push((l, e)),
                crate::check::PatternStep::Test(_) => return None,
            }
        }
        for (binding, init) in &alt.bindings {
            step_binds.push((binding, init));
        }
        for (binding, init) in step_binds {
            if binding.mutable || self.fn_mutated.contains(&binding.id) {
                return None;
            }
            let TypedExprKind::Field(base, field_idx) = &peel_shared_ref(init).kind else {
                return None;
            };
            if !matches!(peel_shared_ref(base).kind, TypedExprKind::Local(id) if id == m.local.id) {
                return None;
            }
            match *field_idx {
                0 if t0_local.is_none() => t0_local = Some(binding.clone()),
                1 if t1_local.is_none() => t1_local = Some(binding.clone()),
                _ => return None,
            }
        }

        let producer = self.match_two_builder_tuple(&m.value)?;
        if self.options.wasm_limited_heap && (producer.cap0.is_none() || producer.cap1.is_none()) {
            return None;
        }

        let alias_refs = aliases.to_refs();
        let mut prod_check_bindings = Vec::with_capacity(producer.body_bindings.len());
        for (l, e) in &producer.body_bindings {
            let mut stripped = e.clone();
            strip_builder_ops(&mut stripped, self.module);
            prod_check_bindings.push((l.clone(), stripped));
        }
        let prod_block = TypedExpr {
            kind: TypedExprKind::Block {
                bindings: prod_check_bindings,
                result: Box::new(unit_at(span)),
            },
            ty: Type::Unit,
            span,
        };
        let prod_mutated = collect_mutated(&prod_block);
        let module = self.module;
        if !self.fusion_effects().expr_disjoint_from(
            module,
            &prod_block,
            FUSION_FORBIDDEN_FOLD,
            &alias_refs,
        ) {
            return None;
        }

        // First check if `arm.body` is a flattened `Block` with sibling `ForEach(t0)` /
        // `ForEach(t1)` loops (e.g. `sum_by evens - sum_by odds` after `simplify::run`).
        if let Some(flat_fused) = self.try_fuse_flat_partition_arm(
            &producer,
            &elem_ty0,
            &elem_ty1,
            t0_local.as_ref(),
            t1_local.as_ref(),
            &arm.body,
            &prod_mutated,
            &alias_refs,
            result_ty,
            span,
        ) {
            return Some(flat_fused);
        }

        let c0 = match &t0_local {
            Some(local) if expr_mentions_local(&arm.body, local.id) => self
                .extract_partition_consumer(
                    &arm.body,
                    local.id,
                    producer.push_count0,
                    &prod_mutated,
                    &alias_refs,
                )?,
            _ => PartitionConsumer::Discard,
        };
        let c1 = match &t1_local {
            Some(local) if expr_mentions_local(&arm.body, local.id) => self
                .extract_partition_consumer(
                    &arm.body,
                    local.id,
                    producer.push_count1,
                    &prod_mutated,
                    &alias_refs,
                )?,
            _ => PartitionConsumer::Discard,
        };

        // Ensure the two consumers are disjoint (neither targets the other nor shares an
        // accumulator or mentions the other's bound array).
        if let (PartitionConsumer::Fold(f0), PartitionConsumer::Fold(f1)) = (&c0, &c1) {
            if f0.target_addr == f1.target_addr {
                return None;
            }
            let t0_id = t0_local.as_ref().unwrap().id;
            let t1_id = t1_local.as_ref().unwrap().id;
            if f0
                .init_bindings
                .iter()
                .any(|(_, e)| expr_mentions_local(e, t1_id))
                || expr_mentions_local(&f0.step_body, t1_id)
                || expr_mentions_local(&f0.result_expr, t1_id)
                || f1
                    .init_bindings
                    .iter()
                    .any(|(_, e)| expr_mentions_local(e, t0_id))
                || expr_mentions_local(&f1.step_body, t0_id)
                || expr_mentions_local(&f1.result_expr, t0_id)
            {
                return None;
            }
        }

        // Build fused block: optional producer prefix, WASM heap checks, consumer init bindings,
        // rewritten producer loop, and rewritten arm body.
        let mut out_bindings: Vec<Binding> = producer.prefix_bindings.clone();
        for (cap_opt, elem_ty) in [(&producer.cap0, &elem_ty0), (&producer.cap1, &elem_ty1)] {
            if let Some((cap_expr, init_span)) = cap_opt {
                let cap_local = self.fresh_local("$fuse_pcap", Type::I64, false, cap_expr.span);
                let cap_ref = TypedExpr {
                    kind: TypedExprKind::Local(cap_local.id),
                    ty: Type::I64,
                    span: cap_expr.span,
                };
                let check = make_wasm_heap_fits_call(elem_ty.clone(), cap_ref, *init_span);
                let check_local = self.fresh_local("$fuse_pchk", Type::Unit, false, *init_span);
                out_bindings.push((cap_local, cap_expr.clone()));
                out_bindings.push((check_local, check));
            }
        }

        let mut replacements: BTreeMap<usize, TypedExpr> = BTreeMap::new();
        if let PartitionConsumer::Fold(fold) = &c0 {
            out_bindings.extend(fold.init_bindings.iter().cloned());
            replacements.insert(fold.target_addr, fold.result_expr.clone());
        }
        if let PartitionConsumer::Fold(fold) = &c1 {
            out_bindings.extend(fold.init_bindings.iter().cloned());
            replacements.insert(fold.target_addr, fold.result_expr.clone());
        }

        for (local, mut expr) in producer.body_bindings {
            self.replace_two_builder_pushes(
                &mut expr,
                producer.b0_id,
                &elem_ty0,
                &c0,
                producer.b1_id,
                &elem_ty1,
                &c1,
            );
            out_bindings.push((local, expr));
        }

        let mut new_result = arm.body.clone();
        replace_exprs_by_addr(&arm.body, &mut new_result, &replacements);
        Some(TypedExpr {
            kind: TypedExprKind::Block {
                bindings: out_bindings,
                result: Box::new(new_result),
            },
            ty: result_ty.clone(),
            span,
        })
    }

    #[allow(clippy::too_many_arguments)]
    fn try_fuse_flat_partition_arm(
        &mut self,
        producer: &TwoBuilderProducer,
        elem_ty0: &Type,
        elem_ty1: &Type,
        t0_local: Option<&Local>,
        t1_local: Option<&Local>,
        arm_body: &TypedExpr,
        prod_mutated: &BTreeSet<usize>,
        alias_refs: &BTreeMap<usize, &TypedExpr>,
        result_ty: &Type,
        span: Span,
    ) -> Option<TypedExpr> {
        let TypedExprKind::Block { bindings, result } = &arm_body.kind else {
            return None;
        };
        let mut consumed_indices: BTreeSet<usize> = BTreeSet::new();
        let extract_side = |t_opt: Option<&Local>,
                            push_count: usize,
                            this: &mut Self,
                            consumed: &mut BTreeSet<usize>|
         -> Option<(PartitionConsumer, Vec<Binding>)> {
            let Some(t_local) = t_opt else {
                return Some((PartitionConsumer::Discard, Vec::new()));
            };
            if !expr_mentions_local(arm_body, t_local.id) {
                return Some((PartitionConsumer::Discard, Vec::new()));
            }
            if expr_mentions_local(result, t_local.id) {
                return None;
            }
            // Locate the single `ForEach(t_local, ...)` binding in `arm_body.bindings`.
            let mut loop_idx: Option<usize> = None;
            for (idx, (_, e)) in bindings.iter().enumerate() {
                if expr_mentions_local(e, t_local.id) {
                    if loop_idx.is_some() {
                        return None;
                    }
                    loop_idx = Some(idx);
                }
            }
            let l_idx = loop_idx?;
            if l_idx == 0 || consumed.contains(&l_idx) || consumed.contains(&(l_idx - 1)) {
                return None;
            }
            let (acc_local, acc_init) = &bindings[l_idx - 1];
            let (_, loop_expr) = &bindings[l_idx];
            if !acc_local.mutable || expr_mentions_local(acc_init, t_local.id) {
                return None;
            }
            let TypedExprKind::ForEach(fe) = &loop_expr.kind else {
                return None;
            };
            if !matches!(peel_shared_ref(&fe.source).kind, TypedExprKind::Local(id) if id == t_local.id)
                || expr_mentions_local(&fe.body, t_local.id)
                || has_any_loop_jump(&fe.body)
                || push_count.saturating_mul(count_nodes(&fe.body)) > DUPLICATE_BODY_NODES
            {
                return None;
            }
            // Ensure `acc_local` is not mutated outside this loop.
            let mut allowed_muts: BTreeSet<usize> = BTreeSet::from([acc_local.id]);
            collect_declared_ids(&fe.body, &mut allowed_muts);
            if !collect_mutated(&fe.body).is_subset(&allowed_muts) {
                return None;
            }
            for (idx, (_, e)) in bindings.iter().enumerate() {
                if idx != l_idx - 1 && idx != l_idx && collect_mutated(e).contains(&acc_local.id) {
                    return None;
                }
            }
            if collect_mutated(result).contains(&acc_local.id) {
                return None;
            }
            if prod_mutated
                .iter()
                .any(|id| expr_mentions_local(acc_init, *id) || expr_mentions_local(&fe.body, *id))
            {
                return None;
            }
            let check_block = TypedExpr {
                kind: TypedExprKind::Block {
                    bindings: vec![(acc_local.clone(), acc_init.clone())],
                    result: fe.body.clone(),
                },
                ty: fe.body.ty.clone(),
                span: fe.body.span,
            };
            let module = this.module;
            if !this.fusion_effects().expr_disjoint_from(
                module,
                &check_block,
                FUSION_FORBIDDEN_NO_TRAP_PURE,
                alias_refs,
            ) {
                return None;
            }
            consumed.insert(l_idx - 1);
            consumed.insert(l_idx);
            Some((
                PartitionConsumer::Fold(Box::new(PartitionFold {
                    target_addr: 0,
                    init_bindings: vec![(acc_local.clone(), acc_init.clone())],
                    elem_local: fe.local.clone(),
                    step_body: (*fe.body).clone(),
                    result_expr: TypedExpr {
                        kind: TypedExprKind::Local(acc_local.id),
                        ty: acc_local.ty.clone(),
                        span: acc_local.span,
                    },
                })),
                vec![(acc_local.clone(), acc_init.clone())],
            ))
        };

        let (c0, inits0) =
            extract_side(t0_local, producer.push_count0, self, &mut consumed_indices)?;
        let (c1, inits1) =
            extract_side(t1_local, producer.push_count1, self, &mut consumed_indices)?;

        // Ensure neither side's init/step reads the other side's accumulator or bound array.
        if let (PartitionConsumer::Fold(f0), PartitionConsumer::Fold(f1)) = (&c0, &c1) {
            let a0 = f0.init_bindings[0].0.id;
            let a1 = f1.init_bindings[0].0.id;
            if expr_mentions_local(&f0.init_bindings[0].1, a1)
                || expr_mentions_local(&f0.step_body, a1)
                || expr_mentions_local(&f1.init_bindings[0].1, a0)
                || expr_mentions_local(&f1.step_body, a0)
            {
                return None;
            }
        }

        let mut out_bindings: Vec<Binding> = producer.prefix_bindings.clone();
        for (cap_opt, elem_ty) in [(&producer.cap0, elem_ty0), (&producer.cap1, elem_ty1)] {
            if let Some((cap_expr, init_span)) = cap_opt {
                let cap_local = self.fresh_local("$fuse_pcap", Type::I64, false, cap_expr.span);
                let cap_ref = TypedExpr {
                    kind: TypedExprKind::Local(cap_local.id),
                    ty: Type::I64,
                    span: cap_expr.span,
                };
                let check = make_wasm_heap_fits_call(elem_ty.clone(), cap_ref, *init_span);
                let check_local = self.fresh_local("$fuse_pchk", Type::Unit, false, *init_span);
                out_bindings.push((cap_local, cap_expr.clone()));
                out_bindings.push((check_local, check));
            }
        }
        out_bindings.extend(inits0);
        out_bindings.extend(inits1);
        for (local, mut expr) in producer.body_bindings.clone() {
            self.replace_two_builder_pushes(
                &mut expr,
                producer.b0_id,
                elem_ty0,
                &c0,
                producer.b1_id,
                elem_ty1,
                &c1,
            );
            out_bindings.push((local, expr));
        }
        for (idx, binding) in bindings.iter().enumerate() {
            if !consumed_indices.contains(&idx) {
                out_bindings.push(binding.clone());
            }
        }
        Some(TypedExpr {
            kind: TypedExprKind::Block {
                bindings: out_bindings,
                result: result.clone(),
            },
            ty: result_ty.clone(),
            span,
        })
    }

    fn match_two_builder_tuple(&mut self, expr: &TypedExpr) -> Option<TwoBuilderProducer> {
        let TypedExprKind::Block { bindings, result } = &expr.kind else {
            return None;
        };
        let TypedExprKind::Tuple(items) = &result.kind else {
            return None;
        };
        let [fin0, fin1] = items.as_slice() else {
            return None;
        };
        type BuilderSlot = (usize, usize, Option<(TypedExpr, Span)>);
        let mut b0_info: Option<BuilderSlot> = None;
        let mut b1_info: Option<BuilderSlot> = None;
        for (idx, (local, init)) in bindings.iter().enumerate() {
            let Some((builtin, _, args)) = match_builtin_call(init, self.module) else {
                continue;
            };
            let cap = match (builtin, args) {
                (Builtin::VecWithCapacity, [n]) => Some((n.clone(), init.span)),
                (Builtin::VecEmpty, []) => None,
                _ => continue,
            };
            if b0_info.is_none() && match_builder_finish(fin0, local.id, self.module) {
                b0_info = Some((idx, local.id, cap));
            } else if b1_info.is_none() && match_builder_finish(fin1, local.id, self.module) {
                b1_info = Some((idx, local.id, cap));
            }
        }
        let (idx0, b0_id, cap0) = b0_info?;
        let (idx1, b1_id, cap1) = b1_info?;
        if b0_id == b1_id {
            return None;
        }
        let first_body = idx0.max(idx1) + 1;
        if first_body >= bindings.len() {
            return None;
        }
        // Any bindings before `first_body` other than `idx0`/`idx1` stay in `prefix_bindings`.
        let mut prefix_bindings = Vec::new();
        for (idx, b) in bindings[..first_body].iter().enumerate() {
            if idx != idx0 && idx != idx1 {
                if expr_mentions_local(&b.1, b0_id) || expr_mentions_local(&b.1, b1_id) {
                    return None;
                }
                prefix_bindings.push(b.clone());
            }
        }
        if cap0
            .as_ref()
            .is_some_and(|(c, _)| expr_mentions_local(c, b0_id) || expr_mentions_local(c, b1_id))
            || cap1.as_ref().is_some_and(|(c, _)| {
                expr_mentions_local(c, b0_id) || expr_mentions_local(c, b1_id)
            })
        {
            return None;
        }
        let body_bindings = bindings[first_body..].to_vec();
        let mut push_count0 = 0usize;
        let mut saw_growing0 = false;
        let mut push_count1 = 0usize;
        let mut saw_growing1 = false;
        for (_, e) in &body_bindings {
            if !validate_builder_uses(e, b0_id, self.module, &mut push_count0, &mut saw_growing0)
                || !validate_builder_uses(
                    e,
                    b1_id,
                    self.module,
                    &mut push_count1,
                    &mut saw_growing1,
                )
            {
                return None;
            }
        }
        if push_count0 == 0 || push_count1 == 0 {
            return None;
        }
        if (cap0.is_some() && saw_growing0) || (cap1.is_some() && saw_growing1) {
            return None;
        }
        Some(TwoBuilderProducer {
            prefix_bindings,
            b0_id,
            b1_id,
            cap0,
            cap1,
            body_bindings,
            push_count0,
            push_count1,
        })
    }

    fn extract_partition_consumer(
        &mut self,
        arm_body: &TypedExpr,
        t_id: usize,
        push_count: usize,
        prod_mutated: &BTreeSet<usize>,
        alias_refs: &BTreeMap<usize, &TypedExpr>,
    ) -> Option<PartitionConsumer> {
        // Find the unique unconditionally-evaluated subexpression that consumes `t_id`.
        let target = find_unconditional_consumer_site(arm_body, t_id)?;
        // Verify `t_id` is NOT mentioned anywhere else in `arm_body`.
        if count_mentions(arm_body, t_id) != count_mentions(target, t_id) {
            return None;
        }
        let target_addr = target as *const TypedExpr as usize;

        // Expand a 1-arg consumer call (e.g. `Array.sum (ref evens)`) if needed.
        let expanded_storage: Option<TypedExpr> = match &target.kind {
            TypedExprKind::Call(callee, args)
                if args.len() == 1
                    && matches!(peel_shared_ref(&args[0]).kind, TypedExprKind::Local(id) if id == t_id) =>
            {
                let TypedExprKind::Function(FunctionRef::User(fn_id)) = callee.kind else {
                    return None;
                };
                if count_nodes(&self.module.functions[fn_id].body) > DUPLICATE_BODY_NODES {
                    return None;
                }
                let (mut body, params) = self.expand_fn_for_fusion(fn_id, target.span)?;
                if params.len() != 1 {
                    return None;
                }
                let mut remap = BTreeMap::new();
                freshen_expr(&mut body, &mut remap, self.next_local);
                let param_id = remap.get(&params[0].id).copied().unwrap_or(params[0].id);
                substitute_local(&mut body, param_id, &args[0]);
                Some(body)
            }
            _ => None,
        };
        let consumer_expr = expanded_storage.as_ref().unwrap_or(target);
        let TypedExprKind::Block { bindings, result } = &consumer_expr.kind else {
            return None;
        };
        if bindings.is_empty() {
            return None;
        }
        // Inline any immutable alias binding (`let values = ref evens`) inside the consumer block.
        let (inlined_b, inlined_r) = inline_aliases_of(t_id, bindings, result, &self.fn_mutated);
        let (_, loop_expr) = inlined_b.last()?;
        let init_bindings = &inlined_b[..inlined_b.len() - 1];
        if init_bindings
            .iter()
            .any(|(_, e)| expr_mentions_local(e, t_id))
            || expr_mentions_local(&inlined_r, t_id)
        {
            return None;
        }
        let result = &inlined_r;

        let (elem_local, step_body) = match &loop_expr.kind {
            TypedExprKind::ForEach(fe)
                if matches!(peel_shared_ref(&fe.source).kind, TypedExprKind::Local(id) if id == t_id)
                    && !expr_mentions_local(&fe.body, t_id) =>
            {
                (fe.local.clone(), (*fe.body).clone())
            }
            _ => return None,
        };

        if has_any_loop_jump(&step_body)
            || push_count.saturating_mul(count_nodes(&step_body)) > DUPLICATE_BODY_NODES
        {
            return None;
        }
        let mut check_bindings: Vec<Binding> = init_bindings.to_vec();
        check_bindings.push((
            self.fresh_local("$pchk_step", Type::Unit, false, step_body.span),
            step_body.clone(),
        ));
        let check_block = TypedExpr {
            kind: TypedExprKind::Block {
                bindings: check_bindings,
                result: Box::new(unit_at(step_body.span)),
            },
            ty: Type::Unit,
            span: step_body.span,
        };
        let module = self.module;
        if !self.fusion_effects().expr_disjoint_from(
            module,
            &check_block,
            FUSION_FORBIDDEN_NO_TRAP_PURE,
            alias_refs,
        ) {
            return None;
        }
        // Only allow mutations to locals declared in `init_bindings` or inside `step_body`.
        let mut allowed_muts: BTreeSet<usize> = init_bindings.iter().map(|(l, _)| l.id).collect();
        collect_declared_ids(&step_body, &mut allowed_muts);
        let step_muts = collect_mutated(&step_body);
        if !step_muts.is_subset(&allowed_muts) {
            return None;
        }
        if prod_mutated.iter().any(|id| {
            init_bindings
                .iter()
                .any(|(_, e)| expr_mentions_local(e, *id))
                || expr_mentions_local(&step_body, *id)
                || expr_mentions_local(result, *id)
        }) {
            return None;
        }
        // Freshen init_bindings, elem_local, step_body, and result so they cannot collide.
        let mut remap = BTreeMap::new();
        let mut fresh_inits = Vec::with_capacity(init_bindings.len());
        for (l, e) in init_bindings {
            let mut fe = e.clone();
            freshen_expr(&mut fe, &mut remap, self.next_local);
            let mut fl = l.clone();
            let nid = self.fresh_local_id();
            remap.insert(l.id, nid);
            fl.id = nid;
            fresh_inits.push((fl, fe));
        }
        let mut fresh_elem = elem_local;
        let eid = self.fresh_local_id();
        remap.insert(fresh_elem.id, eid);
        fresh_elem.id = eid;
        let mut fresh_step = step_body;
        freshen_expr(&mut fresh_step, &mut remap, self.next_local);
        let mut fresh_res = result.clone();
        freshen_expr(&mut fresh_res, &mut remap, self.next_local);

        Some(PartitionConsumer::Fold(Box::new(PartitionFold {
            target_addr,
            init_bindings: fresh_inits,
            elem_local: fresh_elem,
            step_body: fresh_step,
            result_expr: fresh_res,
        })))
    }

    #[allow(clippy::too_many_arguments)]
    fn replace_two_builder_pushes(
        &mut self,
        expr: &mut TypedExpr,
        b0_id: usize,
        elem_ty0: &Type,
        c0: &PartitionConsumer,
        b1_id: usize,
        elem_ty1: &Type,
        c1: &PartitionConsumer,
    ) {
        if let Some((builtin, _, args)) = match_builtin_call(expr, self.module)
            && matches!(
                builtin,
                Builtin::VecPushWithinStd | Builtin::VecPushMut | Builtin::VecPushMutStd
            )
            && let [val_arg, ref_arg] = args
        {
            let target = if is_mut_local_ref(ref_arg, b0_id) {
                Some((elem_ty0, c0))
            } else if is_mut_local_ref(ref_arg, b1_id) {
                Some((elem_ty1, c1))
            } else {
                None
            };
            if let Some((elem_ty, consumer)) = target {
                let span = expr.span;
                let val_expr = val_arg.clone();
                *expr = match consumer {
                    PartitionConsumer::Discard => {
                        let tmp = self.fresh_local("$fuse_disc", elem_ty.clone(), false, span);
                        TypedExpr {
                            kind: TypedExprKind::Block {
                                bindings: vec![(tmp, val_expr)],
                                result: Box::new(unit_at(span)),
                            },
                            ty: Type::Unit,
                            span,
                        }
                    }
                    PartitionConsumer::Fold(fold) => {
                        let mut remap = BTreeMap::new();
                        let mut local = fold.elem_local.clone();
                        let nid = self.fresh_local_id();
                        remap.insert(local.id, nid);
                        local.id = nid;
                        let mut step = fold.step_body.clone();
                        freshen_expr(&mut step, &mut remap, self.next_local);
                        TypedExpr {
                            kind: TypedExprKind::Block {
                                bindings: vec![(local, val_expr)],
                                result: Box::new(step),
                            },
                            ty: Type::Unit,
                            span,
                        }
                    }
                };
                return;
            }
        }
        let _ = expr.try_for_each_child_mut(&mut |child| {
            self.replace_two_builder_pushes(child, b0_id, elem_ty0, c0, b1_id, elem_ty1, c1);
            Ok(())
        });
    }

    /// PS09 (FP-D15 / FP-D08): fuses >= 2 adjacent independent pure scalar reductions over the
    /// same immutable array/slice in a `Block` (`let lo = ...; let hi = ...; let sum = ...`) into
    /// a single pass.
    fn try_fuse_horizontal_reductions_in_block(
        &mut self,
        bindings: &[(Local, TypedExpr)],
        result: &TypedExpr,
        block_ty: &Type,
        block_span: Span,
        aliases: &AliasEnv<'_>,
    ) -> Option<TypedExpr> {
        if self.options.overflow || bindings.len() < 2 {
            return None;
        }
        let alias_refs = aliases.to_refs();
        // First handle flattened sibling reductions (`acc = init; _ = ForEach(src, ...); [r = acc]`)
        // produced when `simplify::run` inlines and flattens `Array.fold` calls into the block.
        if let Some(flat_fused) = self.try_fuse_flat_horizontal_reductions(
            bindings,
            result,
            block_ty,
            block_span,
            &alias_refs,
        ) {
            return Some(flat_fused);
        }
        let mut out_bindings: Vec<Binding> = Vec::with_capacity(bindings.len());
        let mut changed = false;
        let mut i = 0usize;
        while i < bindings.len() {
            let (l0, e0) = &bindings[i];
            if !l0.mutable
                && !self.fn_mutated.contains(&l0.id)
                && let Some(r0) = self.extract_horiz_reduction(e0, &alias_refs)
            {
                let src_id = r0.src_id;
                let mut group = vec![(l0.clone(), r0)];
                let mut bound_ids: BTreeSet<usize> = BTreeSet::from([l0.id]);
                let mut j = i + 1;
                while j < bindings.len() {
                    let (lj, ej) = &bindings[j];
                    if lj.mutable
                        || self.fn_mutated.contains(&lj.id)
                        || bound_ids.iter().any(|&bid| expr_mentions_local(ej, bid))
                    {
                        break;
                    }
                    let Some(rj) = self.extract_horiz_reduction(ej, &alias_refs) else {
                        break;
                    };
                    if rj.src_id != src_id {
                        break;
                    }
                    bound_ids.insert(lj.id);
                    group.push((lj.clone(), rj));
                    j += 1;
                }
                if group.len() >= 2 {
                    let (loop_bindings, res_pairs) = self.fuse_horizontal_group(
                        group.into_iter().map(|(l, r)| (Some(l), r)).collect(),
                        block_span,
                    );
                    out_bindings.extend(loop_bindings);
                    out_bindings.extend(res_pairs);
                    changed = true;
                    i = j;
                    continue;
                }
            }
            out_bindings.push(bindings[i].clone());
            i += 1;
        }
        if !changed {
            return None;
        }
        Some(TypedExpr {
            kind: TypedExprKind::Block {
                bindings: out_bindings,
                result: Box::new(result.clone()),
            },
            ty: block_ty.clone(),
            span: block_span,
        })
    }

    /// PS09 (FP-D15 / FP-D08): fuses >= 2 pure reductions over the same immutable array/slice
    /// inside a pure expression tree (`(Array.min xs) ^ (Array.max xs) ^ (Array.sum xs)`).
    fn try_fuse_horizontal_reductions_in_expr(
        &mut self,
        expr: &TypedExpr,
        aliases: &AliasEnv<'_>,
    ) -> Option<TypedExpr> {
        if self.options.overflow {
            return None;
        }
        let alias_refs = aliases.to_refs();
        let mut leaves: Vec<&TypedExpr> = Vec::new();
        if !collect_pure_expr_leaves(expr, &mut leaves) || leaves.len() < 2 {
            return None;
        }
        // Group leaves that are horizontal reductions by `src_id` in left-to-right order.
        let mut by_src: BTreeMap<usize, Vec<(usize, HorizReduction)>> = BTreeMap::new();
        for leaf in leaves {
            if let Some(hr) = self.extract_horiz_reduction(leaf, &alias_refs) {
                let addr = leaf as *const TypedExpr as usize;
                by_src.entry(hr.src_id).or_default().push((addr, hr));
            }
        }
        let (_, group) = by_src.into_iter().find(|(_, v)| v.len() >= 2)?;
        let mut addrs = Vec::with_capacity(group.len());
        let mut items = Vec::with_capacity(group.len());
        for (addr, hr) in group {
            let tmp = self.fresh_local("$h_res", hr.result_expr.ty.clone(), false, expr.span);
            addrs.push((addr, tmp.clone()));
            items.push((Some(tmp), hr));
        }
        let (mut bindings, res_pairs) = self.fuse_horizontal_group(items, expr.span);
        bindings.extend(res_pairs);
        let replacements: BTreeMap<usize, TypedExpr> = addrs
            .into_iter()
            .map(|(addr, local)| {
                (
                    addr,
                    TypedExpr {
                        kind: TypedExprKind::Local(local.id),
                        ty: local.ty,
                        span: local.span,
                    },
                )
            })
            .collect();
        let mut new_result = expr.clone();
        replace_exprs_by_addr(expr, &mut new_result, &replacements);
        Some(TypedExpr {
            kind: TypedExprKind::Block {
                bindings,
                result: Box::new(new_result),
            },
            ty: expr.ty.clone(),
            span: expr.span,
        })
    }

    /// PS09 (FP-D15): fuses >= 2 adjacent flattened reductions (`acc = init; _ = ForEach(src, ...);
    /// [optional let r = acc]`) in the same `Block` into a single loop.
    fn try_fuse_flat_horizontal_reductions(
        &mut self,
        bindings: &[(Local, TypedExpr)],
        result: &TypedExpr,
        block_ty: &Type,
        block_span: Span,
        alias_refs: &BTreeMap<usize, &TypedExpr>,
    ) -> Option<TypedExpr> {
        // Attempt to match a single flattened reduction starting at `bindings[pos]`, allowing an
        // optional immutable `let $arg = src[0]` binding before `let mut acc = $arg; for ...`
        // (left when `simplify::run` inlines `Array.fold f xs[0] xs`).
        let match_at = |this: &mut Self, pos: usize| -> Option<(usize, Local, HorizReduction)> {
            if pos + 1 >= bindings.len() {
                return None;
            }
            let (acc_pos, acc_init_override) = if !bindings[pos].0.mutable
                && !this.fn_mutated.contains(&bindings[pos].0.id)
                && pos + 2 < bindings.len()
                && bindings[pos + 1].0.mutable
                && matches!(bindings[pos + 1].1.kind, TypedExprKind::Local(id) if id == bindings[pos].0.id)
                && matches!(bindings[pos + 2].1.kind, TypedExprKind::ForEach(_))
                && !bindings[pos + 2..]
                    .iter()
                    .any(|(_, e)| expr_mentions_local(e, bindings[pos].0.id))
                && !expr_mentions_local(result, bindings[pos].0.id)
            {
                (pos + 1, Some(bindings[pos].1.clone()))
            } else {
                (pos, None)
            };
            let (acc, raw_init) = &bindings[acc_pos];
            let init = acc_init_override.as_ref().unwrap_or(raw_init);
            let (_, loop_e) = &bindings[acc_pos + 1];
            if !acc.mutable || !matches!(loop_e.kind, TypedExprKind::ForEach(_)) {
                return None;
            }
            // Check optional `let res = acc` binding right after the loop.
            let (next_pos, out_local) = if acc_pos + 2 < bindings.len()
                && !bindings[acc_pos + 2].0.mutable
                && !this.fn_mutated.contains(&bindings[acc_pos + 2].0.id)
                && matches!(bindings[acc_pos + 2].1.kind, TypedExprKind::Local(id) if id == acc.id)
                && !bindings[acc_pos + 3..]
                    .iter()
                    .any(|(_, e)| expr_mentions_local(e, acc.id))
                && !expr_mentions_local(result, acc.id)
            {
                (acc_pos + 3, bindings[acc_pos + 2].0.clone())
            } else {
                // Keep `acc` directly as the target binding if no later binding mutates it.
                if bindings[acc_pos + 2..]
                    .iter()
                    .any(|(_, e)| collect_mutated(e).contains(&acc.id))
                    || collect_mutated(result).contains(&acc.id)
                {
                    return None;
                }
                (acc_pos + 2, acc.clone())
            };
            let synth = TypedExpr {
                kind: TypedExprKind::Block {
                    bindings: vec![(acc.clone(), init.clone()), bindings[acc_pos + 1].clone()],
                    result: Box::new(TypedExpr {
                        kind: TypedExprKind::Local(acc.id),
                        ty: acc.ty.clone(),
                        span: acc.span,
                    }),
                },
                ty: acc.ty.clone(),
                span: loop_e.span,
            };
            let hr = this.extract_horiz_reduction(&synth, alias_refs)?;
            Some((next_pos, out_local, hr))
        };

        let mut out_bindings: Vec<Binding> = Vec::with_capacity(bindings.len());
        let mut changed = false;
        let mut i = 0usize;
        while i < bindings.len() {
            if let Some((mut j, l0, r0)) = match_at(self, i) {
                let src_id = r0.src_id;
                let mut bound_ids: BTreeSet<usize> = BTreeSet::from([l0.id, bindings[i].0.id]);
                let mut group = vec![(Some(l0), r0)];
                while let Some((next_j, lj, rj)) = match_at(self, j) {
                    if rj.src_id != src_id
                        || bound_ids.iter().any(|&bid| {
                            expr_mentions_local(&rj.acc_init, bid)
                                || expr_mentions_local(&rj.step_body, bid)
                        })
                    {
                        break;
                    }
                    bound_ids.insert(lj.id);
                    bound_ids.insert(bindings[j].0.id);
                    group.push((Some(lj), rj));
                    j = next_j;
                }
                if group.len() >= 2 {
                    let (loop_bindings, res_pairs) = self.fuse_horizontal_group(group, block_span);
                    out_bindings.extend(loop_bindings);
                    out_bindings.extend(res_pairs);
                    changed = true;
                    i = j;
                    continue;
                }
            }
            out_bindings.push(bindings[i].clone());
            i += 1;
        }
        if !changed {
            return None;
        }
        Some(TypedExpr {
            kind: TypedExprKind::Block {
                bindings: out_bindings,
                result: Box::new(result.clone()),
            },
            ty: block_ty.clone(),
            span: block_span,
        })
    }

    fn extract_horiz_reduction(
        &mut self,
        expr: &TypedExpr,
        alias_refs: &BTreeMap<usize, &TypedExpr>,
    ) -> Option<HorizReduction> {
        if expr.ty.needs_drop(&self.types()) {
            return None;
        }
        // Optionally expand a 1-arg user reduction call like `Array.min xs` / `Array.sum xs`.
        let expanded_storage: Option<TypedExpr> = match &expr.kind {
            TypedExprKind::Call(callee, args) if args.len() == 1 => {
                let TypedExprKind::Function(FunctionRef::User(fn_id)) = callee.kind else {
                    return None;
                };
                if count_nodes(&self.module.functions[fn_id].body) > DUPLICATE_BODY_NODES {
                    return None;
                }
                let src = peel_shared_ref(&args[0]);
                if !matches!(src.kind, TypedExprKind::Local(_))
                    || collection_elem_type(&src.ty).is_none()
                {
                    return None;
                }
                let (mut body, params) = self.expand_fn_for_fusion(fn_id, expr.span)?;
                if params.len() != 1 {
                    return None;
                }
                let mut remap = BTreeMap::new();
                freshen_expr(&mut body, &mut remap, self.next_local);
                let param_id = remap.get(&params[0].id).copied().unwrap_or(params[0].id);
                substitute_local(&mut body, param_id, &args[0]);
                Some(body)
            }
            _ => None,
        };
        let types = self.types();
        let body_expr = expanded_storage.as_ref().unwrap_or(expr);
        let TypedExprKind::Block { bindings, result } = &body_expr.kind else {
            return None;
        };
        if bindings.len() < 2 || bindings.len() > 3 {
            return None;
        }
        let (_, loop_expr) = bindings.last()?;
        let pre = &bindings[..bindings.len() - 1];
        let (len_assert, acc_local, acc_init) = match pre {
            [(acc, init)] => (None, acc.clone(), init.clone()),
            [(tmp, tmp_init), (acc, init)]
                if !tmp.mutable
                    && acc.mutable
                    && matches!(init.kind, TypedExprKind::Local(id) if id == tmp.id) =>
            {
                (None, acc.clone(), tmp_init.clone())
            }
            [(_, assert_e), (acc, init)] => (Some(assert_e.clone()), acc.clone(), init.clone()),
            _ => return None,
        };
        if !acc_local.mutable || acc_local.ty.needs_drop(&types) {
            return None;
        }
        if !matches!(result.kind, TypedExprKind::Local(id) if id == acc_local.id) {
            return None;
        }

        let (src_id, src_expr, elem_ty, starts_at_one, elem_local, step_body) = match &loop_expr
            .kind
        {
            TypedExprKind::ForEach(fe) => {
                let src = peel_shared_ref(&fe.source);
                let TypedExprKind::Local(src_id) = src.kind else {
                    return None;
                };
                let elem_ty = array_or_slice_elem_type(&src.ty)?;
                if elem_ty.needs_drop(&types)
                    || self.fn_mutated.contains(&src_id)
                    || expr_mentions_local(&fe.body, src_id)
                {
                    return None;
                }
                (
                    src_id,
                    fe.source.as_ref().clone(),
                    elem_ty,
                    false,
                    fe.local.clone(),
                    (*fe.body).clone(),
                )
            }
            TypedExprKind::ForRange(fr) => {
                if fr.descending
                    || !fr.exclusive
                    || fr.start_open
                    || !is_int_lit(&fr.start, 1)
                    || !is_int_lit(&fr.step, 1)
                {
                    return None;
                }
                let TypedExprKind::Length(len_base) = &fr.finish.kind else {
                    return None;
                };
                let src = peel_shared_ref(len_base);
                let TypedExprKind::Local(src_id) = src.kind else {
                    return None;
                };
                let elem_ty = array_or_slice_elem_type(&src.ty)?;
                if elem_ty.needs_drop(&types) || self.fn_mutated.contains(&src_id) {
                    return None;
                }
                // Expect `let value = src[index]; step_body` (shape of `Array.min`/`Array.max`).
                let TypedExprKind::Block {
                    bindings: b_b,
                    result: b_r,
                } = &fr.body.kind
                else {
                    return None;
                };
                let [(v_local, v_init)] = b_b.as_slice() else {
                    return None;
                };
                let TypedExprKind::Index(idx_base, idx_expr) = &v_init.kind else {
                    return None;
                };
                if !matches!(peel_shared_ref(idx_base).kind, TypedExprKind::Local(id) if id == src_id)
                    || !matches!(idx_expr.kind, TypedExprKind::Local(id) if id == fr.local.id)
                {
                    return None;
                }
                if expr_mentions_local(b_r, src_id) || expr_mentions_local(b_r, fr.local.id) {
                    return None;
                }
                (
                    src_id,
                    len_base.as_ref().clone(),
                    elem_ty,
                    true,
                    v_local.clone(),
                    (**b_r).clone(),
                )
            }
            _ => return None,
        };

        if let Some(a) = &len_assert
            && !is_len_positive_assert(a, src_id, self.module)
        {
            return None;
        }
        // `acc_init` must be either pure non-trapping OR `src[0]`.
        let init_is_src0 = is_index_zero_of(&acc_init, src_id);
        if starts_at_one && !init_is_src0 && len_assert.is_none() {
            return None;
        }
        let step_check_init = if init_is_src0 {
            zero_scalar_lit(&acc_local.ty, acc_local.span)?
        } else {
            acc_init.clone()
        };
        let step_check_block = TypedExpr {
            kind: TypedExprKind::Block {
                bindings: vec![(acc_local.clone(), step_check_init)],
                result: Box::new(step_body.clone()),
            },
            ty: step_body.ty.clone(),
            span: step_body.span,
        };
        let module = self.module;
        let fe = self.fusion_effects();
        if has_any_loop_jump(&step_body)
            || count_nodes(&step_body) > DUPLICATE_BODY_NODES
            || !fe.expr_disjoint_from(
                module,
                &step_check_block,
                FUSION_FORBIDDEN_NO_TRAP_PURE,
                alias_refs,
            )
        {
            return None;
        }
        let mut allowed_muts: BTreeSet<usize> = BTreeSet::from([acc_local.id]);
        collect_declared_ids(&step_body, &mut allowed_muts);
        let step_muts = collect_mutated(&step_body);
        if !step_muts.is_subset(&allowed_muts) {
            return None;
        }

        // Freshen `acc_local`, `elem_local`, `step_body`, and `result` so sibling reductions
        // never collide on local IDs.
        let mut remap = BTreeMap::new();
        let mut fresh_acc = acc_local;
        let aid = self.fresh_local_id();
        remap.insert(fresh_acc.id, aid);
        fresh_acc.id = aid;
        let mut fresh_elem = elem_local;
        let eid = self.fresh_local_id();
        remap.insert(fresh_elem.id, eid);
        fresh_elem.id = eid;
        let mut fresh_step = step_body;
        freshen_expr(&mut fresh_step, &mut remap, self.next_local);
        let fresh_res = TypedExpr {
            kind: TypedExprKind::Local(aid),
            ty: fresh_acc.ty.clone(),
            span: result.span,
        };

        Some(HorizReduction {
            src_id,
            src_expr,
            elem_ty,
            len_assert,
            starts_at_one,
            acc_local: fresh_acc,
            acc_init,
            elem_local: fresh_elem,
            step_body: fresh_step,
            result_expr: fresh_res,
        })
    }

    fn fuse_horizontal_group(
        &mut self,
        group: Vec<(Option<Local>, HorizReduction)>,
        span: Span,
    ) -> (Vec<Binding>, Vec<Binding>) {
        let any_starts_at_one = group.iter().any(|(_, hr)| hr.starts_at_one);
        let src_expr = group[0].1.src_expr.clone();
        let elem_ty = group[0].1.elem_ty.clone();
        let mut bindings: Vec<Binding> = Vec::new();
        let mut res_pairs: Vec<Binding> = Vec::new();

        if any_starts_at_one {
            // Emit the first length assert (if any) once before any `src[0]` read.
            if let Some(first_assert) = group.iter().find_map(|(_, hr)| hr.len_assert.clone()) {
                let chk = self.fresh_local("$h_chk", Type::Unit, false, first_assert.span);
                bindings.push((chk, first_assert));
            }
            for (_, hr) in &group {
                bindings.push((hr.acc_local.clone(), hr.acc_init.clone()));
            }
            // Run index 0 once for any reduction that started at 0 (e.g. `Array.sum`).
            let zero_steps: Vec<&HorizReduction> = group
                .iter()
                .filter_map(|(_, hr)| (!hr.starts_at_one).then_some(hr))
                .collect();
            if !zero_steps.is_empty() {
                let v0 = self.fresh_local("$h_v0", elem_ty.clone(), false, span);
                let v0_ref = TypedExpr {
                    kind: TypedExprKind::Local(v0.id),
                    ty: elem_ty.clone(),
                    span,
                };
                bindings.push((
                    v0,
                    TypedExpr {
                        kind: TypedExprKind::Index(
                            Box::new(src_expr.clone()),
                            Box::new(int_lit(0, span)),
                        ),
                        ty: elem_ty.clone(),
                        span,
                    },
                ));
                for hr in zero_steps {
                    let mut step0 = hr.step_body.clone();
                    let mut remap = BTreeMap::new();
                    freshen_expr(&mut step0, &mut remap, self.next_local);
                    substitute_local(&mut step0, hr.elem_local.id, &v0_ref);
                    let u = self.fresh_local("$h_s0", Type::Unit, false, span);
                    bindings.push((u, step0));
                }
            }
            // Single `1 ..< src.length` loop updating all accumulators together.
            let idx_local = self.fresh_local("$h_i", Type::I64, false, span);
            let elem_local = self.fresh_local("$h_v", elem_ty.clone(), false, span);
            let elem_ref = TypedExpr {
                kind: TypedExprKind::Local(elem_local.id),
                ty: elem_ty.clone(),
                span,
            };
            let mut loop_bindings: Vec<Binding> = vec![(
                elem_local,
                TypedExpr {
                    kind: TypedExprKind::Index(
                        Box::new(src_expr.clone()),
                        Box::new(TypedExpr {
                            kind: TypedExprKind::Local(idx_local.id),
                            ty: Type::I64,
                            span,
                        }),
                    ),
                    ty: elem_ty,
                    span,
                },
            )];
            for (target, hr) in group {
                let mut step = hr.step_body;
                substitute_local(&mut step, hr.elem_local.id, &elem_ref);
                let u = self.fresh_local("$h_step", Type::Unit, false, span);
                loop_bindings.push((u, step));
                if let Some(local) = target {
                    res_pairs.push((local, hr.result_expr));
                }
            }
            let loop_body = TypedExpr {
                kind: TypedExprKind::Block {
                    bindings: loop_bindings,
                    result: Box::new(unit_at(span)),
                },
                ty: Type::Unit,
                span,
            };
            let loop_expr = TypedExpr {
                kind: TypedExprKind::ForRange(Box::new(TypedForRange {
                    local: idx_local,
                    start: Box::new(int_lit(1, span)),
                    step: Box::new(int_lit(1, span)),
                    finish: Box::new(TypedExpr {
                        kind: TypedExprKind::Length(Box::new(src_expr)),
                        ty: Type::I64,
                        span,
                    }),
                    body: Box::new(loop_body),
                    descending: false,
                    exclusive: true,
                    start_open: false,
                })),
                ty: Type::Unit,
                span,
            };
            let loop_unit = self.fresh_local("$h_loop", Type::Unit, false, span);
            bindings.push((loop_unit, loop_expr));
        } else {
            for (_, hr) in &group {
                bindings.push((hr.acc_local.clone(), hr.acc_init.clone()));
            }
            let owner = self.fresh_local("$h_own", src_expr.ty.clone(), false, span);
            let elem_local = self.fresh_local("$h_v", elem_ty.clone(), false, span);
            let elem_ref = TypedExpr {
                kind: TypedExprKind::Local(elem_local.id),
                ty: elem_ty,
                span,
            };
            let mut loop_bindings: Vec<Binding> = Vec::with_capacity(group.len());
            for (target, hr) in group {
                let mut step = hr.step_body;
                substitute_local(&mut step, hr.elem_local.id, &elem_ref);
                let u = self.fresh_local("$h_step", Type::Unit, false, span);
                loop_bindings.push((u, step));
                if let Some(local) = target {
                    res_pairs.push((local, hr.result_expr));
                }
            }
            let loop_body = TypedExpr {
                kind: TypedExprKind::Block {
                    bindings: loop_bindings,
                    result: Box::new(unit_at(span)),
                },
                ty: Type::Unit,
                span,
            };
            let loop_expr = TypedExpr {
                kind: TypedExprKind::ForEach(Box::new(crate::check::TypedForEach {
                    owner,
                    local: elem_local,
                    source: Box::new(src_expr),
                    body: Box::new(loop_body),
                })),
                ty: Type::Unit,
                span,
            };
            let loop_unit = self.fresh_local("$h_loop", Type::Unit, false, span);
            bindings.push((loop_unit, loop_expr));
        }
        (bindings, res_pairs)
    }

    /// PS09 (FP-D11 / FP-D18): rewrites remaining standalone growing pure-predicate `Copy` filter
    /// builders (`Vec.empty()` + loop with single `if cond then Vec.push_mut(val, b)` +
    /// `Vec.to_array(b)`) into exact-size 2-pass (`count` -> `Vec.with_cap count` ->
    /// `Vec.__push_within` -> `Vec.__into_array`), eliminating doubling `realloc` copies.
    fn rewrite_standalone_filter_two_pass(&mut self, expr: &TypedExpr) -> Option<TypedExpr> {
        let mut out = expr.clone();
        let changed = self.rewrite_filter_two_pass_mut(&mut out);
        changed.then_some(out)
    }

    fn rewrite_filter_two_pass_mut(&mut self, expr: &mut TypedExpr) -> bool {
        let mut changed = false;
        let _ = expr.try_for_each_child_mut(&mut |child| {
            changed |= self.rewrite_filter_two_pass_mut(child);
            Ok(())
        });
        let TypedExprKind::Block { bindings, result } = &mut expr.kind else {
            return changed;
        };
        if let Some((new_bindings, new_result)) = self.try_rewrite_filter_block(bindings, result) {
            *bindings = new_bindings;
            **result = new_result;
            return true;
        }
        changed
    }

    fn try_rewrite_filter_block(
        &mut self,
        bindings: &[Binding],
        result: &TypedExpr,
    ) -> Option<(Vec<Binding>, TypedExpr)> {
        let empty_aliases: BTreeMap<usize, &TypedExpr> = BTreeMap::new();
        for b_idx in 0..bindings.len() {
            let (b_local, b_init) = &bindings[b_idx];
            if !b_local.name.starts_with("$fuse_") {
                continue;
            }
            let Some((Builtin::VecEmpty, _, [])) = match_builtin_call(b_init, self.module) else {
                continue;
            };
            let Type::Vec(elem_ty) = &b_local.ty else {
                continue;
            };
            if elem_ty.needs_drop(&self.types()) {
                continue;
            }
            let b_id = b_local.id;
            // Expect the immediately following binding to be the filter loop, and the finish to be
            // either the block result (`Vec.to_array b`) or the next binding (`let arr = Vec.to_array b`).
            let loop_idx = b_idx + 1;
            if loop_idx >= bindings.len() {
                continue;
            }
            let (_, loop_expr) = &bindings[loop_idx];
            let finish_in_result = loop_idx + 1 == bindings.len()
                && matches!(
                    match_builtin_call(result, self.module),
                    Some((Builtin::VecToArray, _, [arg]))
                        if matches!(peel_shared_ref(arg).kind, TypedExprKind::Local(id) if id == b_id)
                );
            let finish_in_binding = !finish_in_result
                && loop_idx + 1 < bindings.len()
                && matches!(
                    match_builtin_call(&bindings[loop_idx + 1].1, self.module),
                    Some((Builtin::VecToArray, _, [arg]))
                        if matches!(peel_shared_ref(arg).kind, TypedExprKind::Local(id) if id == b_id)
                );
            if !finish_in_result && !finish_in_binding {
                continue;
            }
            // Ensure `b_id` is not used anywhere after the finish.
            if finish_in_binding
                && (bindings[loop_idx + 2..]
                    .iter()
                    .any(|(_, e)| expr_mentions_local(e, b_id))
                    || expr_mentions_local(result, b_id))
            {
                continue;
            }
            let Some((count_body, fill_body)) = self.split_pure_filter_loop(
                loop_expr,
                b_id,
                elem_ty,
                &bindings[..b_idx],
                &empty_aliases,
            ) else {
                continue;
            };
            let span = b_init.span;
            let count_local = self.fresh_local("$f2_n", Type::I64, true, span);
            let count_ref = TypedExpr {
                kind: TypedExprKind::Local(count_local.id),
                ty: Type::I64,
                span,
            };
            let mut count_loop = count_body;
            let mut remap = BTreeMap::new();
            freshen_expr(&mut count_loop, &mut remap, self.next_local);
            substitute_local(&mut count_loop, usize::MAX, &count_ref);
            let count_step = self.fresh_local("$f2_cnt", Type::Unit, false, span);
            let mut new_bindings = bindings[..b_idx].to_vec();
            new_bindings.push((count_local.clone(), int_lit(0, span)));
            new_bindings.push((count_step, count_loop));
            new_bindings.push((
                b_local.clone(),
                make_vec_with_cap(elem_ty.as_ref().clone(), count_ref, span),
            ));
            new_bindings.push((bindings[loop_idx].0.clone(), fill_body));
            let new_finish = make_vec_into_array(elem_ty.as_ref().clone(), b_local, span);
            let new_result = if finish_in_result {
                new_finish
            } else {
                new_bindings.push((bindings[loop_idx + 1].0.clone(), new_finish));
                new_bindings.extend_from_slice(&bindings[loop_idx + 2..]);
                result.clone()
            };
            return Some((new_bindings, new_result));
        }
        None
    }

    /// Validates a single-branch pure-predicate filter loop over an immutable array/slice or
    /// `0 ..< arr.length` range, returning `(count_loop, fill_loop)` where `count_loop` increments
    /// sentinel local `usize::MAX` and `fill_loop` uses `Vec.__push_within`.
    fn split_pure_filter_loop(
        &mut self,
        loop_expr: &TypedExpr,
        b_id: usize,
        elem_ty: &Type,
        prior_bindings: &[Binding],
        alias_refs: &BTreeMap<usize, &TypedExpr>,
    ) -> Option<(TypedExpr, TypedExpr)> {
        let (loop_body, range_arr_idx): (&TypedExpr, Option<(usize, usize)>) = match &loop_expr.kind
        {
            TypedExprKind::ForEach(fe) => {
                let src = peel_shared_ref(&fe.source);
                let TypedExprKind::Local(src_id) = src.kind else {
                    return None;
                };
                if self.fn_mutated.contains(&src_id) || array_or_slice_elem_type(&src.ty).is_none()
                {
                    return None;
                }
                (&fe.body, None)
            }
            TypedExprKind::ForRange(fr) => {
                if fr.descending
                    || !fr.exclusive
                    || fr.start_open
                    || !is_int_lit(&fr.start, 0)
                    || !is_int_lit(&fr.step, 1)
                {
                    return None;
                }
                let finish_resolved = match &fr.finish.kind {
                    TypedExprKind::Local(id) => prior_bindings
                        .iter()
                        .rev()
                        .find(|(l, _)| l.id == *id && !l.mutable && !self.fn_mutated.contains(id))
                        .map(|(_, e)| e)
                        .unwrap_or(&fr.finish),
                    _ => &fr.finish,
                };
                let TypedExprKind::Length(len_base) = &finish_resolved.kind else {
                    return None;
                };
                let src = peel_shared_ref(len_base);
                let TypedExprKind::Local(src_id) = src.kind else {
                    return None;
                };
                if self.fn_mutated.contains(&src_id) || array_or_slice_elem_type(&src.ty).is_none()
                {
                    return None;
                }
                (&fr.body, Some((src_id, fr.local.id)))
            }
            _ => return None,
        };

        // Ensure `b_id` appears in `loop_body` ONLY as a single growing push inside an `if`.
        let mut push_count = 0usize;
        let mut saw_growing = false;
        if !validate_builder_uses(
            loop_body,
            b_id,
            self.module,
            &mut push_count,
            &mut saw_growing,
        ) || push_count != 1
            || !saw_growing
            || has_any_loop_jump(loop_body)
        {
            return None;
        }

        // Peel nested `Block`s to collect all pure setup bindings before the `If`.
        let mut setup_bindings: Vec<Binding> = Vec::new();
        let mut if_expr: &TypedExpr = loop_body;
        while let TypedExprKind::Block { bindings, result } = &if_expr.kind {
            setup_bindings.extend(bindings.iter().cloned());
            if_expr = result.as_ref();
        }
        let TypedExprKind::If {
            condition,
            then_branch,
            else_branch,
        } = &if_expr.kind
        else {
            return None;
        };
        let (push_in_then, push_pre, push_val, push_ref_local, push_span) =
            if let Some((pre, v, l, s)) = match_growing_push(then_branch, b_id, self.module)
                && is_noop_unit(else_branch)
            {
                (true, pre, v, l, s)
            } else if let Some((pre, v, l, s)) = match_growing_push(else_branch, b_id, self.module)
                && is_noop_unit(then_branch)
            {
                (false, pre, v, l, s)
            } else {
                return None;
            };

        // Validate that setup bindings + `condition` are cheap (<= 32 nodes), pure, and
        // non-trapping (allowing `arr[fr.local]` when bounded by `0 ..< arr.length`).
        let mut setup_nodes = count_nodes(condition);
        for (l, e) in &setup_bindings {
            if l.mutable || expr_mentions_local(e, b_id) {
                return None;
            }
            setup_nodes += count_nodes(e);
            if !self.is_filter_pass1_pure(e, range_arr_idx, alias_refs) {
                return None;
            }
        }
        if setup_nodes > 32
            || expr_mentions_local(condition, b_id)
            || !self.is_filter_pass1_pure(condition, range_arr_idx, alias_refs)
        {
            return None;
        }
        let mut allowed_muts: BTreeSet<usize> = BTreeSet::from([b_id]);
        collect_declared_ids(loop_body, &mut allowed_muts);
        if !collect_mutated(loop_body).is_subset(&allowed_muts) {
            return None;
        }

        // Build Pass 1 body (increment sentinel local `usize::MAX`).
        let inc_span = self.inlined.made(push_span);
        let inc_expr = TypedExpr {
            kind: TypedExprKind::Assign(
                Box::new(TypedExpr {
                    kind: TypedExprKind::Local(usize::MAX),
                    ty: Type::I64,
                    span: inc_span,
                }),
                Box::new(TypedExpr {
                    kind: TypedExprKind::Binary(
                        BinaryOp::Add,
                        Box::new(TypedExpr {
                            kind: TypedExprKind::Local(usize::MAX),
                            ty: Type::I64,
                            span: inc_span,
                        }),
                        Box::new(int_lit(1, inc_span)),
                    ),
                    ty: Type::I64,
                    span: inc_span,
                }),
            ),
            ty: Type::Unit,
            span: inc_span,
        };
        let count_if = TypedExpr {
            kind: TypedExprKind::If {
                condition: condition.clone(),
                then_branch: Box::new(if push_in_then {
                    inc_expr.clone()
                } else {
                    unit_at(if_expr.span)
                }),
                else_branch: Box::new(if push_in_then {
                    unit_at(if_expr.span)
                } else {
                    inc_expr
                }),
            },
            ty: Type::Unit,
            span: if_expr.span,
        };
        let count_inner = if setup_bindings.is_empty() {
            count_if
        } else {
            TypedExpr {
                kind: TypedExprKind::Block {
                    bindings: setup_bindings.to_vec(),
                    result: Box::new(count_if),
                },
                ty: Type::Unit,
                span: loop_body.span,
            }
        };

        // Build Pass 2 body (replace `Vec.push_mut` with `Vec.__push_within`).
        let fill_push_call = make_vec_push_within(
            elem_ty.clone(),
            push_val.clone(),
            &push_ref_local,
            push_span,
        );
        let fill_push = if push_pre.is_empty() {
            fill_push_call
        } else {
            TypedExpr {
                kind: TypedExprKind::Block {
                    bindings: push_pre,
                    result: Box::new(fill_push_call),
                },
                ty: Type::Unit,
                span: push_span,
            }
        };
        let fill_if = TypedExpr {
            kind: TypedExprKind::If {
                condition: condition.clone(),
                then_branch: Box::new(if push_in_then {
                    fill_push.clone()
                } else {
                    unit_at(if_expr.span)
                }),
                else_branch: Box::new(if push_in_then {
                    unit_at(if_expr.span)
                } else {
                    fill_push
                }),
            },
            ty: Type::Unit,
            span: if_expr.span,
        };
        let fill_inner = if setup_bindings.is_empty() {
            fill_if
        } else {
            TypedExpr {
                kind: TypedExprKind::Block {
                    bindings: setup_bindings.to_vec(),
                    result: Box::new(fill_if),
                },
                ty: Type::Unit,
                span: loop_body.span,
            }
        };

        let (count_loop, fill_loop) = match &loop_expr.kind {
            TypedExprKind::ForEach(fe) => {
                let mut c = fe.clone();
                c.body = Box::new(count_inner);
                let mut f = fe.clone();
                f.body = Box::new(fill_inner);
                (
                    TypedExpr {
                        kind: TypedExprKind::ForEach(c),
                        ty: Type::Unit,
                        span: loop_expr.span,
                    },
                    TypedExpr {
                        kind: TypedExprKind::ForEach(f),
                        ty: Type::Unit,
                        span: loop_expr.span,
                    },
                )
            }
            TypedExprKind::ForRange(fr) => {
                let mut c = fr.clone();
                c.body = Box::new(count_inner);
                let mut f = fr.clone();
                f.body = Box::new(fill_inner);
                (
                    TypedExpr {
                        kind: TypedExprKind::ForRange(c),
                        ty: Type::Unit,
                        span: loop_expr.span,
                    },
                    TypedExpr {
                        kind: TypedExprKind::ForRange(f),
                        ty: Type::Unit,
                        span: loop_expr.span,
                    },
                )
            }
            _ => return None,
        };
        Some((count_loop, fill_loop))
    }

    fn is_filter_pass1_pure(
        &mut self,
        expr: &TypedExpr,
        range_arr_idx: Option<(usize, usize)>,
        alias_refs: &BTreeMap<usize, &TypedExpr>,
    ) -> bool {
        // PB61: 2-pass filter evaluates the predicate twice, which would double coverage counts.
        if self.options.coverage && has_coverage_counter(expr, self.module, alias_refs) {
            return false;
        }
        if let Some((arr_id, idx_id)) = range_arr_idx
            && let TypedExprKind::Index(base, idx) = &expr.kind
            && matches!(peel_shared_ref(base).kind, TypedExprKind::Local(id) if id == arr_id)
            && matches!(idx.kind, TypedExprKind::Local(id) if id == idx_id)
        {
            return true;
        }
        let module = self.module;
        if self.fusion_effects().expr_disjoint_from(
            module,
            expr,
            FUSION_FORBIDDEN_NO_TRAP_PURE,
            alias_refs,
        ) {
            return true;
        }
        // Allow pure expressions whose only trapping child is the in-bounds `arr[fr.local]` read.
        if range_arr_idx.is_some() {
            match &expr.kind {
                TypedExprKind::Unary(..) | TypedExprKind::Field(..) | TypedExprKind::Cast(_) => {
                    return expr
                        .children()
                        .into_iter()
                        .all(|c| self.is_filter_pass1_pure(c, range_arr_idx, alias_refs));
                }
                TypedExprKind::Binary(op, ..)
                    if !matches!(op, BinaryOp::Divide | BinaryOp::Remainder) =>
                {
                    return expr
                        .children()
                        .into_iter()
                        .all(|c| self.is_filter_pass1_pure(c, range_arr_idx, alias_refs));
                }
                TypedExprKind::Block { bindings, result } => {
                    return bindings.iter().all(|(l, e)| {
                        !l.mutable && self.is_filter_pass1_pure(e, range_arr_idx, alias_refs)
                    }) && self.is_filter_pass1_pure(result, range_arr_idx, alias_refs);
                }
                _ => {}
            }
        }
        false
    }
}

struct TwoBuilderProducer {
    prefix_bindings: Vec<Binding>,
    b0_id: usize,
    b1_id: usize,
    cap0: Option<(TypedExpr, Span)>,
    cap1: Option<(TypedExpr, Span)>,
    body_bindings: Vec<Binding>,
    push_count0: usize,
    push_count1: usize,
}

struct PartitionFold {
    target_addr: usize,
    init_bindings: Vec<Binding>,
    elem_local: Local,
    step_body: TypedExpr,
    result_expr: TypedExpr,
}

enum PartitionConsumer {
    Discard,
    Fold(Box<PartitionFold>),
}

struct HorizReduction {
    src_id: usize,
    src_expr: TypedExpr,
    elem_ty: Type,
    len_assert: Option<TypedExpr>,
    starts_at_one: bool,
    acc_local: Local,
    acc_init: TypedExpr,
    elem_local: Local,
    step_body: TypedExpr,
    result_expr: TypedExpr,
}

fn array_or_slice_elem_type(ty: &Type) -> Option<Type> {
    match ty {
        Type::Array(elem) | Type::ArrayView(elem) => Some(elem.as_ref().clone()),
        Type::Reference(inner, false) => array_or_slice_elem_type(inner),
        _ => None,
    }
}

fn has_any_loop_jump(expr: &TypedExpr) -> bool {
    match &expr.kind {
        TypedExprKind::Break
        | TypedExprKind::Continue
        | TypedExprKind::Return(_)
        | TypedExprKind::Reraise
        | TypedExprKind::Try(_) => true,
        TypedExprKind::Lambda(_) => false,
        _ => expr.children().into_iter().any(has_any_loop_jump),
    }
}

fn collect_declared_ids(expr: &TypedExpr, out: &mut BTreeSet<usize>) {
    match &expr.kind {
        TypedExprKind::Block { bindings, .. } => {
            out.extend(bindings.iter().map(|(l, _)| l.id));
        }
        TypedExprKind::ForEach(fe) => {
            out.insert(fe.owner.id);
            out.insert(fe.local.id);
        }
        TypedExprKind::ForRange(fr) => {
            out.insert(fr.local.id);
        }
        TypedExprKind::Match(m) => {
            out.insert(m.local.id);
            for arm in &m.arms {
                for alt in &arm.alternatives {
                    out.extend(alt.bindings.iter().map(|(l, _)| l.id));
                }
            }
        }
        _ => {}
    }
    for child in expr.children() {
        collect_declared_ids(child, out);
    }
}

fn is_index_zero_of(expr: &TypedExpr, src_id: usize) -> bool {
    matches!(
        &expr.kind,
        TypedExprKind::Index(base, idx)
            if matches!(peel_shared_ref(base).kind, TypedExprKind::Local(id) if id == src_id)
                && is_int_lit(idx, 0)
    )
}

fn is_noop_unit(expr: &TypedExpr) -> bool {
    match &expr.kind {
        TypedExprKind::Unit => true,
        TypedExprKind::Block { bindings, result } => bindings.is_empty() && is_noop_unit(result),
        _ => false,
    }
}

fn match_growing_push<'e>(
    expr: &'e TypedExpr,
    b_id: usize,
    module: &'e CheckedModule,
) -> Option<(Vec<Binding>, &'e TypedExpr, Local, Span)> {
    let mut pre: Vec<Binding> = Vec::new();
    let mut inner = expr;
    while let TypedExprKind::Block { bindings, result } = &inner.kind {
        for (l, e) in bindings {
            if expr_mentions_local(e, b_id) {
                return None;
            }
            pre.push((l.clone(), e.clone()));
        }
        inner = result.as_ref();
    }
    let (builtin, _, args) = match_builtin_call(inner, module)?;
    if !matches!(builtin, Builtin::VecPushMut | Builtin::VecPushMutStd) {
        return None;
    }
    let [val_arg, ref_arg] = args else {
        return None;
    };
    if !is_mut_local_ref(ref_arg, b_id) {
        return None;
    }
    let vec_ty = match &ref_arg.ty {
        Type::Reference(inner_ty, true) => inner_ty.as_ref().clone(),
        _ => return None,
    };
    let local = Local {
        id: b_id,
        ty: vec_ty,
        name: "$b".into(),
        mutable: true,
        span: ref_arg.span,
        provenance: Provenance::Generated,
    };
    Some((pre, val_arg, local, inner.span))
}

fn find_unconditional_consumer_site(expr: &TypedExpr, t_id: usize) -> Option<&TypedExpr> {
    if !expr_mentions_local(expr, t_id) {
        return None;
    }
    match &expr.kind {
        TypedExprKind::Block { bindings, result } => {
            // If this block itself is the reduction (`[..inits, ForEach(t_id | alias, ...)]`),
            // return it directly.
            if let Some((_, last)) = bindings.last()
                && let TypedExprKind::ForEach(fe) = &last.kind
                && let TypedExprKind::Local(src_id) = peel_shared_ref(&fe.source).kind
                && (src_id == t_id || bindings.iter().any(|(l, e)| {
                    !l.mutable
                        && l.id == src_id
                        && matches!(peel_shared_ref(e).kind, TypedExprKind::Local(id) if id == t_id)
                }))
            {
                return Some(expr);
            }
            let mut found = None;
            for (_, init) in bindings {
                if expr_mentions_local(init, t_id) {
                    if found.is_some() {
                        return None;
                    }
                    found = find_unconditional_consumer_site(init, t_id);
                    found?;
                }
            }
            if expr_mentions_local(result, t_id) {
                if found.is_some() {
                    return None;
                }
                return find_unconditional_consumer_site(result, t_id);
            }
            found
        }
        TypedExprKind::Call(_, args)
            if args.len() == 1
                && matches!(peel_shared_ref(&args[0]).kind, TypedExprKind::Local(id) if id == t_id) =>
        {
            Some(expr)
        }
        TypedExprKind::Binary(op, lhs, rhs) if !matches!(op, BinaryOp::And | BinaryOp::Or) => {
            match (
                expr_mentions_local(lhs, t_id),
                expr_mentions_local(rhs, t_id),
            ) {
                (true, false) => find_unconditional_consumer_site(lhs, t_id),
                (false, true) => find_unconditional_consumer_site(rhs, t_id),
                _ => None,
            }
        }
        TypedExprKind::Unary(_, inner) | TypedExprKind::Cast(inner) => {
            find_unconditional_consumer_site(inner, t_id)
        }
        TypedExprKind::Tuple(items) => {
            let mut found = None;
            for item in items {
                if expr_mentions_local(item, t_id) {
                    if found.is_some() {
                        return None;
                    }
                    found = find_unconditional_consumer_site(item, t_id);
                    found?;
                }
            }
            found
        }
        TypedExprKind::Record(fields) => {
            let mut found = None;
            for (_, value) in fields {
                if expr_mentions_local(value, t_id) {
                    if found.is_some() {
                        return None;
                    }
                    found = find_unconditional_consumer_site(value, t_id);
                    found?;
                }
            }
            found
        }
        _ => None,
    }
}

fn collect_pure_expr_leaves<'e>(expr: &'e TypedExpr, out: &mut Vec<&'e TypedExpr>) -> bool {
    match &expr.kind {
        TypedExprKind::Binary(op, lhs, rhs)
            if !matches!(
                op,
                BinaryOp::And
                    | BinaryOp::Or
                    | BinaryOp::Pipe
                    | BinaryOp::Divide
                    | BinaryOp::Remainder
            ) =>
        {
            collect_pure_expr_leaves(lhs, out) && collect_pure_expr_leaves(rhs, out)
        }
        TypedExprKind::Unary(_, inner) | TypedExprKind::Cast(inner) => {
            collect_pure_expr_leaves(inner, out)
        }
        TypedExprKind::Tuple(items) => items.iter().all(|i| collect_pure_expr_leaves(i, out)),
        TypedExprKind::Record(fields) => {
            fields.iter().all(|(_, v)| collect_pure_expr_leaves(v, out))
        }
        _ => {
            out.push(expr);
            true
        }
    }
}

fn replace_exprs_by_addr(
    orig: &TypedExpr,
    cloned: &mut TypedExpr,
    replacements: &BTreeMap<usize, TypedExpr>,
) {
    let addr = orig as *const TypedExpr as usize;
    if let Some(rep) = replacements.get(&addr) {
        *cloned = rep.clone();
        return;
    }
    let orig_children = orig.children();
    let mut idx = 0usize;
    let _ = cloned.try_for_each_child_mut(&mut |child| {
        if let Some(&o_child) = orig_children.get(idx) {
            replace_exprs_by_addr(o_child, child, replacements);
        }
        idx += 1;
        Ok(())
    });
}

enum ConsumerCallee {
    User(usize),
    Builtin(Builtin),
}

/// A call that receives a temporary as exactly one argument (`FusionCtx::extract_consumer_call`).
struct ConsumerCall {
    callee: ConsumerCallee,
    args: Vec<TypedExpr>,
    /// The position of the temporary among `args`.
    param_idx: usize,
    is_pipe: bool,
    /// The span of the call, which the copy of the consumer's body is placed at.
    site: Span,
}

/// The instantiated body of a consumer call (`FusionCtx::expand_consumer_call`).
struct ExpandedCall {
    arg_bindings: Vec<Binding>,
    body: TypedExpr,
    /// The fresh id of each immutable parameter, the index of its argument, and the borrow that
    /// `push_param_binding` made of it.
    param_aliases: Vec<(usize, usize, Option<TypedExpr>)>,
}

/// The producer elements that a residual loop evaluates: `elem_body` at each index after
/// `counter` and before `finish`.
struct Residual<'a> {
    idx_local: &'a Local,
    elem_body: &'a TypedExpr,
    counter: usize,
    finish: &'a TypedExpr,
    source_array: Option<(usize, &'a TypedExpr, Type)>,
    span: Span,
}

/// The producer of a view: element `idx_local` of `0 ..< n` is `elem_body`.
struct ViewSource<'a> {
    t_id: usize,
    n: &'a TypedExpr,
    idx_local: &'a Local,
    elem_body: &'a TypedExpr,
    elem_ty: &'a Type,
}

/// How a view consumer reads the producer local `t` (PS04).
enum ViewRead<'e> {
    /// `t.length`.
    Length,
    /// `t[index]`, with the index.
    Pick(&'e TypedExpr),
    /// `deref (ref t[start ..< end])`: a copy of a range, with the slice.
    Copy(&'e TypedExpr),
}

fn view_read(expr: &TypedExpr, t_id: usize) -> Option<ViewRead<'_>> {
    match &expr.kind {
        TypedExprKind::Length(base) if is_local_ref(base, t_id) => Some(ViewRead::Length),
        TypedExprKind::Index(base, index) if is_local_ref(base, t_id) => {
            Some(ViewRead::Pick(index))
        }
        TypedExprKind::Dereference(slice) => match &slice.kind {
            TypedExprKind::Slice { value, .. } if is_local_ref(value, t_id) => {
                Some(ViewRead::Copy(slice))
            }
            _ => None,
        },
        _ => None,
    }
}

/// Where an expression of a view consumer runs relative to its loops.
#[derive(Clone, Copy)]
enum ViewPos {
    Once,
    /// In the body of one `for` over a range, with the id of its counter.
    Counted(usize),
    Repeated,
}

/// Decides whether a consumer reads `t` only by position, and each element at most once per read
/// site: a read in a loop must index by the counter of the single enclosing range loop, at a
/// distance that the loop does not change, so a view never computes an element more often than the comprehension did.
struct ViewScan<'a> {
    t_id: usize,
    elem_ty: &'a Type,
    /// The reads of elements.
    sites: usize,
    /// The reads among `sites` that cover a range of elements: a read in a loop, a copy.
    ranges: usize,
    in_loop: bool,
    /// The locals that an iteration of the enclosing range loop declares or changes.
    varying: BTreeSet<usize>,
}

impl ViewScan<'_> {
    fn accepts(&mut self, expr: &TypedExpr, pos: ViewPos) -> bool {
        let t_id = self.t_id;
        // A bound or index that counts from the end needs the length of a real array.
        let plain = |bound: &TypedExpr| {
            bound.ty == Type::I64
                && !matches!(bound.kind, TypedExprKind::FromEnd { .. })
                && mentions_only_length(bound, t_id)
        };
        match view_read(expr, t_id) {
            Some(ViewRead::Length) => return true,
            Some(ViewRead::Pick(index)) => {
                if expr.ty != *self.elem_ty || !plain(index) {
                    return false;
                }
                match pos {
                    ViewPos::Once => {}
                    ViewPos::Counted(counter)
                        if moves_with_counter(index, counter, &self.varying) =>
                    {
                        self.in_loop = true;
                        self.ranges += 1;
                    }
                    ViewPos::Counted(_) | ViewPos::Repeated => return false,
                }
                self.sites += 1;
                return true;
            }
            Some(ViewRead::Copy(slice)) => {
                let TypedExprKind::Slice { start, end, .. } = &slice.kind else {
                    unreachable!("`view_read` returns a slice")
                };
                let copies_elements =
                    matches!(&expr.ty, Type::Array(elem) if elem.as_ref() == self.elem_ty);
                if !copies_elements
                    || !matches!(pos, ViewPos::Once)
                    || !start.iter().chain(end).all(|bound| plain(bound))
                {
                    return false;
                }
                self.sites += 1;
                self.ranges += 1;
                return true;
            }
            None => {}
        }
        match &expr.kind {
            TypedExprKind::Local(id) => *id != t_id,
            // A reference to an element would outlive the value that a view computes for it.
            TypedExprKind::Borrow(inner, _)
            | TypedExprKind::BorrowOperand(inner)
            | TypedExprKind::ReferenceOperand(inner)
                if lends_place_of(inner, t_id) =>
            {
                false
            }
            TypedExprKind::Assign(place, value) => {
                !expr_mentions_local(place, t_id) && self.accepts(value, pos)
            }
            TypedExprKind::Closure(_, captures) => {
                !captures.iter().any(|c| expr_mentions_local(c, t_id))
            }
            TypedExprKind::Lambda(lambda) => {
                !lambda.captures.iter().any(|c| c.id == t_id)
                    && !expr_mentions_local(&lambda.body, t_id)
            }
            TypedExprKind::ForRange(fr) => {
                let body_pos = match pos {
                    ViewPos::Once => {
                        self.varying = collect_mutated(&fr.body);
                        collect_inner_decls(expr, &mut self.varying);
                        ViewPos::Counted(fr.local.id)
                    }
                    ViewPos::Counted(_) | ViewPos::Repeated => ViewPos::Repeated,
                };
                self.accepts(&fr.start, pos)
                    && self.accepts(&fr.step, pos)
                    && self.accepts(&fr.finish, pos)
                    && self.accepts(&fr.body, body_pos)
            }
            TypedExprKind::ForEach(fe) => {
                self.accepts(&fe.source, pos) && self.accepts(&fe.body, ViewPos::Repeated)
            }
            TypedExprKind::While { condition, body } => {
                self.accepts(condition, ViewPos::Repeated) && self.accepts(body, ViewPos::Repeated)
            }
            _ => expr
                .children()
                .into_iter()
                .all(|child| self.accepts(child, pos)),
        }
    }
}

/// Whether the place `place` is `t` or lies in `t`, through any shared reference to it.
fn lends_place_of(mut place: &TypedExpr, t_id: usize) -> bool {
    loop {
        match &place.kind {
            TypedExprKind::Local(id) => return *id == t_id,
            TypedExprKind::Field(inner, _)
            | TypedExprKind::Index(inner, _)
            | TypedExprKind::Dereference(inner)
            | TypedExprKind::Borrow(inner, false)
            | TypedExprKind::BorrowOperand(inner)
            | TypedExprKind::ReferenceOperand(inner) => place = inner,
            _ => return false,
        }
    }
}

/// Whether `index` is `counter` plus or minus terms that every iteration computes the same value
/// for, so that each iteration reads another element.
fn moves_with_counter(index: &TypedExpr, counter: usize, varying: &BTreeSet<usize>) -> bool {
    match &index.kind {
        TypedExprKind::Local(id) => *id == counter,
        TypedExprKind::Binary(BinaryOp::Add | BinaryOp::Subtract, left, right) => {
            (moves_with_counter(left, counter, varying) && is_loop_invariant(right, varying))
                || (is_loop_invariant(left, varying) && moves_with_counter(right, counter, varying))
        }
        _ => false,
    }
}

/// Whether `expr` has the same value in every iteration of a loop that declares or changes the
/// locals `varying`: arithmetic on literals, lengths and other locals. A call may return another
/// value each time, and a mutable reference may lead to a value that a callee changes.
fn is_loop_invariant(expr: &TypedExpr, varying: &BTreeSet<usize>) -> bool {
    match &expr.kind {
        TypedExprKind::Int(_) => true,
        TypedExprKind::Local(id) => {
            !varying.contains(id) && !matches!(expr.ty, Type::Reference(_, true))
        }
        TypedExprKind::Length(inner)
        | TypedExprKind::Field(inner, _)
        | TypedExprKind::Dereference(inner)
        | TypedExprKind::Borrow(inner, false)
        | TypedExprKind::BorrowOperand(inner)
        | TypedExprKind::ReferenceOperand(inner)
        | TypedExprKind::Unary(_, inner) => is_loop_invariant(inner, varying),
        TypedExprKind::Binary(_, left, right) => {
            is_loop_invariant(left, varying) && is_loop_invariant(right, varying)
        }
        _ => false,
    }
}

/// Whether `index` is `counter` or `t.length - 1 - counter`: in `0 ..< t.length` for a `counter`
/// in that range.
fn index_in_full_range(index: &TypedExpr, counter: usize, t_id: usize) -> bool {
    let is_counter = |e: &TypedExpr| matches!(e.kind, TypedExprKind::Local(id) if id == counter);
    if is_counter(index) {
        return true;
    }
    matches!(
        &index.kind,
        TypedExprKind::Binary(BinaryOp::Subtract, last, right)
            if is_counter(right)
                && matches!(
                    &last.kind,
                    TypedExprKind::Binary(BinaryOp::Subtract, length, one)
                        if is_length_of(length, t_id) && is_int_lit(one, 1)
                )
    )
}

/// Replaces `let s = ref t[a ..< b]` and a directly following statement `deref s`, the only use
/// of `s`, with `deref (ref t[a ..< b])`.
fn forward_slice_alias(bindings: &mut Vec<Binding>, result: &mut TypedExpr, t_id: usize) {
    let mut at = 0;
    while at < bindings.len() {
        count_binding_visit(1);
        let (alias, init) = &bindings[at];
        let alias_id = alias.id;
        let next = match bindings.get(at + 1) {
            Some((_, next)) => next,
            None => &*result,
        };
        // The count of the uses reads every later statement, so it is the last condition.
        let forwards = !alias.mutable
            && matches!(&init.kind, TypedExprKind::Slice { value, .. } if is_local_ref(value, t_id))
            && matches!(
                &next.kind,
                TypedExprKind::Dereference(inner)
                    if matches!(inner.kind, TypedExprKind::Local(id) if id == alias_id)
            )
            && bindings[at + 1..]
                .iter()
                .map(|(_, e)| {
                    count_binding_visit(1);
                    count_mentions(e, alias_id)
                })
                .sum::<usize>()
                + count_mentions(result, alias_id)
                == 1;
        if !forwards {
            at += 1;
            continue;
        }
        let (_, slice) = bindings.remove(at);
        let next = match bindings.get_mut(at) {
            Some((_, next)) => next,
            None => &mut *result,
        };
        if let TypedExprKind::Dereference(inner) = &mut next.kind {
            **inner = slice;
        }
    }
}

fn local_at(local: &Local, span: Span) -> TypedExpr {
    TypedExpr {
        kind: TypedExprKind::Local(local.id),
        ty: local.ty.clone(),
        span,
    }
}

fn unit_at(span: Span) -> TypedExpr {
    TypedExpr {
        kind: TypedExprKind::Unit,
        ty: Type::Unit,
        span,
    }
}

fn compare_expr(op: BinaryOp, left: TypedExpr, right: TypedExpr) -> TypedExpr {
    let span = left.span;
    TypedExpr {
        kind: TypedExprKind::Binary(op, Box::new(left), Box::new(right)),
        ty: Type::Bool,
        span,
    }
}

fn and_expr(left: TypedExpr, right: TypedExpr) -> TypedExpr {
    compare_expr(BinaryOp::And, left, right)
}

/// A read that fails the bounds check of an array at `span`: element `index` of an empty array,
/// which owns no storage. It reports the trap of the read or slice that a view replaced.
fn out_of_bounds_read(elem_ty: &Type, index: TypedExpr, span: Span) -> TypedExpr {
    let empty = TypedExpr {
        kind: TypedExprKind::Array(Vec::new()),
        ty: Type::Array(Box::new(elem_ty.clone())),
        span,
    };
    TypedExpr {
        kind: TypedExprKind::Index(Box::new(empty), Box::new(index)),
        ty: elem_ty.clone(),
        span,
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
enum DropTiming {
    #[default]
    Unaffected,
    MemoryOnly,
    Observable,
}

fn type_drop_timing(ty: &Type, types: &TypeContext<'_>) -> DropTiming {
    if !ty.needs_drop(types) {
        return DropTiming::Unaffected;
    }
    if ty.stores_some(types, |part| {
        part.runs_on_drop(types)
            || matches!(part, Type::Shared(..))
            || part.is_objc_object()
            || part.is_objc_block(types)
            || part.is_com_interface()
    }) {
        DropTiming::Observable
    } else {
        DropTiming::MemoryOnly
    }
}

fn expr_drop_timing(
    module: &CheckedModule,
    expr: &TypedExpr,
    aliases: &AliasEnv<'_>,
    types: &TypeContext<'_>,
    visited: &mut BTreeSet<usize>,
    depth: usize,
) -> DropTiming {
    if !expr.ty.needs_drop(types) {
        return DropTiming::Unaffected;
    }
    if expr.ty.has_user_drop(types)
        || matches!(expr.ty, Type::Shared(..))
        || expr.ty.is_objc_object()
        || expr.ty.is_objc_block(types)
        || expr.ty.is_com_interface()
    {
        return DropTiming::Observable;
    }
    let ty_timing = type_drop_timing(&expr.ty, types);
    if ty_timing != DropTiming::Observable {
        return ty_timing;
    }
    match &expr.kind {
        TypedExprKind::Function(_) => DropTiming::Unaffected,
        TypedExprKind::Closure(_, fields) | TypedExprKind::Tuple(fields) => {
            let mut worst = DropTiming::Unaffected;
            for field in fields {
                worst = worst.max(expr_drop_timing(
                    module, field, aliases, types, visited, depth,
                ));
                if worst == DropTiming::Observable {
                    break;
                }
            }
            worst
        }
        TypedExprKind::Record(fields) => {
            let mut worst = DropTiming::Unaffected;
            for (_, field) in fields {
                worst = worst.max(expr_drop_timing(
                    module, field, aliases, types, visited, depth,
                ));
                if worst == DropTiming::Observable {
                    break;
                }
            }
            worst
        }
        TypedExprKind::Construct { payload, .. } => match payload {
            Some(inner) => expr_drop_timing(module, inner, aliases, types, visited, depth),
            None => DropTiming::Unaffected,
        },
        TypedExprKind::Local(id) => {
            if !visited.insert(*id) {
                return DropTiming::Observable;
            }
            let timing = match aliases.get(*id) {
                Some(init) => expr_drop_timing(module, init, aliases, types, visited, depth),
                None => DropTiming::Observable,
            };
            visited.remove(id);
            timing
        }
        TypedExprKind::Borrow(inner, _)
        | TypedExprKind::BorrowOperand(inner)
        | TypedExprKind::Dereference(inner)
        | TypedExprKind::ReferenceOperand(inner)
        | TypedExprKind::Cast(inner) => {
            expr_drop_timing(module, inner, aliases, types, visited, depth)
        }
        TypedExprKind::If {
            then_branch,
            else_branch,
            ..
        } => {
            let t = expr_drop_timing(module, then_branch, aliases, types, visited, depth);
            if t == DropTiming::Observable {
                return DropTiming::Observable;
            }
            t.max(expr_drop_timing(
                module,
                else_branch,
                aliases,
                types,
                visited,
                depth,
            ))
        }
        TypedExprKind::Block { bindings, result } => {
            let mut block_aliases = aliases.child();
            for (l, e) in bindings {
                if !l.mutable {
                    block_aliases.insert_borrowed(l.id, e);
                }
            }
            expr_drop_timing(module, result, &block_aliases, types, visited, depth)
        }
        TypedExprKind::Call(callee, args) if depth < 6 => {
            call_drop_timing(module, (callee, args, None), aliases, types, visited, depth)
        }
        TypedExprKind::Binary(BinaryOp::Pipe, lhs, rhs) if depth < 6 => match &rhs.kind {
            TypedExprKind::Call(callee, args) => call_drop_timing(
                module,
                (callee, args, Some(lhs)),
                aliases,
                types,
                visited,
                depth,
            ),
            _ => call_drop_timing(
                module,
                (rhs, &[], Some(lhs)),
                aliases,
                types,
                visited,
                depth,
            ),
        },
        _ => DropTiming::Observable,
    }
}

fn call_drop_timing(
    module: &CheckedModule,
    call: (&TypedExpr, &[TypedExpr], Option<&TypedExpr>),
    aliases: &AliasEnv<'_>,
    types: &TypeContext<'_>,
    visited: &mut BTreeSet<usize>,
    depth: usize,
) -> DropTiming {
    let (callee, args, pipe_lhs) = call;
    let TypedExprKind::Function(FunctionRef::User(fn_id)) = callee.kind else {
        return DropTiming::Observable;
    };
    let func = &module.functions[fn_id];
    let total_args = args.len() + usize::from(pipe_lhs.is_some());
    if func.parameters.len() != total_args {
        return DropTiming::Observable;
    }
    let mut local_timings = BTreeMap::new();
    for (param, arg) in func.parameters.iter().zip(args.iter().chain(pipe_lhs)) {
        if !param.mutable {
            let t = expr_drop_timing(module, arg, aliases, types, visited, depth + 1);
            local_timings.insert(param.id, t);
        }
    }
    ctor_body_drop_timing(module, &func.body, &local_timings, types, depth + 1)
}

fn ctor_body_drop_timing(
    module: &CheckedModule,
    expr: &TypedExpr,
    local_timings: &BTreeMap<usize, DropTiming>,
    types: &TypeContext<'_>,
    depth: usize,
) -> DropTiming {
    if !expr.ty.needs_drop(types) {
        return DropTiming::Unaffected;
    }
    if expr.ty.has_user_drop(types)
        || matches!(expr.ty, Type::Shared(..))
        || expr.ty.is_objc_object()
        || expr.ty.is_objc_block(types)
        || expr.ty.is_com_interface()
    {
        return DropTiming::Observable;
    }
    let ty_timing = type_drop_timing(&expr.ty, types);
    if ty_timing != DropTiming::Observable {
        return ty_timing;
    }
    match &expr.kind {
        TypedExprKind::Function(_) => DropTiming::Unaffected,
        TypedExprKind::Closure(_, fields) | TypedExprKind::Tuple(fields) => {
            let mut worst = DropTiming::Unaffected;
            for field in fields {
                worst = worst.max(ctor_body_drop_timing(
                    module,
                    field,
                    local_timings,
                    types,
                    depth,
                ));
                if worst == DropTiming::Observable {
                    break;
                }
            }
            worst
        }
        TypedExprKind::Record(fields) => {
            let mut worst = DropTiming::Unaffected;
            for (_, field) in fields {
                worst = worst.max(ctor_body_drop_timing(
                    module,
                    field,
                    local_timings,
                    types,
                    depth,
                ));
                if worst == DropTiming::Observable {
                    break;
                }
            }
            worst
        }
        TypedExprKind::Construct { payload, .. } => match payload {
            Some(inner) => ctor_body_drop_timing(module, inner, local_timings, types, depth),
            None => DropTiming::Unaffected,
        },
        TypedExprKind::Local(id) => local_timings
            .get(id)
            .copied()
            .unwrap_or(DropTiming::Observable),
        TypedExprKind::Borrow(inner, _)
        | TypedExprKind::BorrowOperand(inner)
        | TypedExprKind::Dereference(inner)
        | TypedExprKind::ReferenceOperand(inner)
        | TypedExprKind::Cast(inner) => {
            ctor_body_drop_timing(module, inner, local_timings, types, depth)
        }
        TypedExprKind::If {
            then_branch,
            else_branch,
            ..
        } => {
            let t = ctor_body_drop_timing(module, then_branch, local_timings, types, depth);
            if t == DropTiming::Observable {
                return DropTiming::Observable;
            }
            t.max(ctor_body_drop_timing(
                module,
                else_branch,
                local_timings,
                types,
                depth,
            ))
        }
        TypedExprKind::Block { bindings, result } => {
            let mut child = local_timings.clone();
            for (l, e) in bindings {
                if !l.mutable {
                    let t = ctor_body_drop_timing(module, e, &child, types, depth);
                    child.insert(l.id, t);
                }
            }
            ctor_body_drop_timing(module, result, &child, types, depth)
        }
        TypedExprKind::Call(callee, args) if depth < 6 => {
            ctor_call_drop_timing(module, callee, args, None, local_timings, types, depth)
        }
        TypedExprKind::Binary(BinaryOp::Pipe, lhs, rhs) if depth < 6 => match &rhs.kind {
            TypedExprKind::Call(callee, args) => {
                ctor_call_drop_timing(module, callee, args, Some(lhs), local_timings, types, depth)
            }
            _ => ctor_call_drop_timing(module, rhs, &[], Some(lhs), local_timings, types, depth),
        },
        _ => DropTiming::Observable,
    }
}

fn ctor_call_drop_timing(
    module: &CheckedModule,
    callee: &TypedExpr,
    args: &[TypedExpr],
    pipe_lhs: Option<&TypedExpr>,
    local_timings: &BTreeMap<usize, DropTiming>,
    types: &TypeContext<'_>,
    depth: usize,
) -> DropTiming {
    let TypedExprKind::Function(FunctionRef::User(fn_id)) = callee.kind else {
        return DropTiming::Observable;
    };
    let func = &module.functions[fn_id];
    let total_args = args.len() + usize::from(pipe_lhs.is_some());
    if func.parameters.len() != total_args {
        return DropTiming::Observable;
    }
    let mut next_timings = BTreeMap::new();
    for (param, arg) in func.parameters.iter().zip(args.iter().chain(pipe_lhs)) {
        if !param.mutable {
            let t = ctor_body_drop_timing(module, arg, local_timings, types, depth + 1);
            next_timings.insert(param.id, t);
        }
    }
    ctor_body_drop_timing(module, &func.body, &next_timings, types, depth + 1)
}

fn place_root_local(expr: &TypedExpr) -> Option<usize> {
    let mut cur = expr;
    loop {
        match &cur.kind {
            TypedExprKind::Local(id) => return Some(*id),
            TypedExprKind::Field(base, _)
            | TypedExprKind::Index(base, _)
            | TypedExprKind::Dereference(base)
            | TypedExprKind::BorrowOperand(base)
            | TypedExprKind::ReferenceOperand(base)
            | TypedExprKind::Borrow(base, _) => cur = base,
            _ => return None,
        }
    }
}

fn place_indices_preserve_drop_timing(
    module: &CheckedModule,
    expr: &TypedExpr,
    target_id: usize,
    types: &TypeContext<'_>,
    depth: usize,
) -> bool {
    let mut cur = expr;
    loop {
        match &cur.kind {
            TypedExprKind::Index(base, idx) => {
                if !mut_expr_preserves_drop_timing(module, idx, target_id, types, depth) {
                    return false;
                }
                cur = base;
            }
            TypedExprKind::Field(base, _)
            | TypedExprKind::Dereference(base)
            | TypedExprKind::BorrowOperand(base)
            | TypedExprKind::ReferenceOperand(base)
            | TypedExprKind::Borrow(base, _) => cur = base,
            _ => return true,
        }
    }
}

fn mut_ref_pointee_of_local(expr: &TypedExpr, target_id: usize) -> Option<&Type> {
    match &expr.kind {
        TypedExprKind::Borrow(inner, true) if place_root_local(inner) == Some(target_id) => {
            Some(&inner.ty)
        }
        TypedExprKind::BorrowOperand(inner) | TypedExprKind::ReferenceOperand(inner) => {
            mut_ref_pointee_of_local(inner, target_id)
        }
        _ => match &expr.ty {
            Type::Reference(inner, true) if place_root_local(expr) == Some(target_id) => {
                Some(inner.as_ref())
            }
            _ => None,
        },
    }
}

fn mut_call_preserves_drop_timing(
    module: &CheckedModule,
    callee: &TypedExpr,
    args: &[TypedExpr],
    pipe_lhs: Option<&TypedExpr>,
    target_id: usize,
    types: &TypeContext<'_>,
    depth: usize,
) -> bool {
    if !mut_expr_preserves_drop_timing(module, callee, target_id, types, depth) {
        return false;
    }
    let callee_fn = match callee.kind {
        TypedExprKind::Function(FunctionRef::User(fn_id)) => Some(&module.functions[fn_id]),
        _ => None,
    };
    for (idx, arg) in args.iter().chain(pipe_lhs).enumerate() {
        if let Some(pointee_ty) = mut_ref_pointee_of_local(arg, target_id) {
            if !place_indices_preserve_drop_timing(module, arg, target_id, types, depth) {
                return false;
            }
            if type_drop_timing(pointee_ty, types) != DropTiming::Observable {
                continue;
            }
            let Some(func) = callee_fn else {
                return false;
            };
            if depth >= 6 || idx >= func.parameters.len() {
                return false;
            }
            if !mut_expr_preserves_drop_timing(
                module,
                &func.body,
                func.parameters[idx].id,
                types,
                depth + 1,
            ) {
                return false;
            }
        } else if !mut_expr_preserves_drop_timing(module, arg, target_id, types, depth) {
            return false;
        }
    }
    true
}

fn mut_expr_preserves_drop_timing(
    module: &CheckedModule,
    expr: &TypedExpr,
    target_id: usize,
    types: &TypeContext<'_>,
    depth: usize,
) -> bool {
    if !expr_mentions_local(expr, target_id) {
        return true;
    }
    match &expr.kind {
        TypedExprKind::Assign(lhs, rhs) => {
            if place_root_local(lhs) == Some(target_id)
                && type_drop_timing(&lhs.ty, types) == DropTiming::Observable
            {
                return false;
            }
            place_indices_preserve_drop_timing(module, lhs, target_id, types, depth)
                && mut_expr_preserves_drop_timing(module, rhs, target_id, types, depth)
        }
        TypedExprKind::Call(callee, args) => {
            mut_call_preserves_drop_timing(module, callee, args, None, target_id, types, depth)
        }
        TypedExprKind::Binary(BinaryOp::Pipe, lhs, rhs) => match &rhs.kind {
            TypedExprKind::Call(callee, args) => mut_call_preserves_drop_timing(
                module,
                callee,
                args,
                Some(lhs),
                target_id,
                types,
                depth,
            ),
            _ => {
                mut_call_preserves_drop_timing(module, rhs, &[], Some(lhs), target_id, types, depth)
            }
        },
        TypedExprKind::Borrow(inner, true) if place_root_local(inner) == Some(target_id) => {
            type_drop_timing(&inner.ty, types) != DropTiming::Observable
                && place_indices_preserve_drop_timing(module, inner, target_id, types, depth)
        }
        TypedExprKind::Borrow(inner, false) | TypedExprKind::Dereference(inner)
            if place_root_local(inner) == Some(target_id) =>
        {
            place_indices_preserve_drop_timing(module, inner, target_id, types, depth)
        }
        TypedExprKind::Local(id) if *id == target_id => {
            !matches!(expr.ty, Type::Reference(_, true))
        }
        _ => {
            let mut preserved = true;
            debug_assert!(
                expr.try_for_each_child(&mut |child| {
                    if preserved
                        && !mut_expr_preserves_drop_timing(module, child, target_id, types, depth)
                    {
                        preserved = false;
                    }
                    Ok(())
                })
                .is_ok()
            );
            preserved
        }
    }
}

fn bindings_drop_timing(
    module: &CheckedModule,
    bindings: &[Binding],
    aliases: &AliasEnv<'_>,
    types: &TypeContext<'_>,
) -> DropTiming {
    bindings_drop_timing_with_tail(module, bindings, &[], aliases, types)
}

fn bindings_drop_timing_with_tail(
    module: &CheckedModule,
    bindings: &[Binding],
    tail_bindings: &[Binding],
    aliases: &AliasEnv<'_>,
    types: &TypeContext<'_>,
) -> DropTiming {
    let mut local_aliases = aliases.child();
    let mut worst = DropTiming::Unaffected;
    for (idx, (local, init)) in bindings.iter().enumerate() {
        let mut timing =
            expr_drop_timing(module, init, &local_aliases, types, &mut BTreeSet::new(), 0);
        if local.mutable
            && timing != DropTiming::Observable
            && type_drop_timing(&local.ty, types) == DropTiming::Observable
        {
            let preserved = bindings[idx + 1..]
                .iter()
                .chain(tail_bindings.iter())
                .all(|(_, e)| mut_expr_preserves_drop_timing(module, e, local.id, types, 0));
            if !preserved {
                timing = DropTiming::Observable;
            }
        }
        worst = worst.max(timing);
        if !local.mutable {
            local_aliases.insert_borrowed(local.id, init);
        }
        if worst == DropTiming::Observable {
            break;
        }
    }
    worst
}

enum Producer {
    Builder {
        prefix_bindings: Vec<(Local, TypedExpr)>,
        builder_id: usize,
        cap: Option<TypedExpr>,
        prior_try_elem: Option<Type>,
        cap_span: Option<Span>,
        body_bindings: Vec<(Local, TypedExpr)>,
        elem_ty: Type,
        push_count: usize,
        has_prior_heap_check: bool,
        is_array_literal: bool,
        exact_len: bool,
        delayed_drop: DropTiming,
        span: Span,
    },
    Comprehension {
        prefix_bindings: Vec<(Local, TypedExpr)>,
        capture_bindings: Vec<(Local, TypedExpr)>,
        count: TypedExpr,
        idx_local: Local,
        elem_body: TypedExpr,
        elem_ty: Type,
        delayed_drop: DropTiming,
        span: Span,
    },
}

impl Producer {
    /// Puts `bindings`, which run before the producer, in front of its prefix.
    fn prepend_prefix(&mut self, mut bindings: Vec<(Local, TypedExpr)>, drop: DropTiming) {
        let (Producer::Builder {
            prefix_bindings,
            delayed_drop,
            ..
        }
        | Producer::Comprehension {
            prefix_bindings,
            delayed_drop,
            ..
        }) = self;
        bindings.append(prefix_bindings);
        *prefix_bindings = bindings;
        *delayed_drop = (*delayed_drop).max(drop);
    }

    fn is_array_literal(&self) -> bool {
        matches!(
            self,
            Producer::Builder {
                is_array_literal: true,
                ..
            }
        )
    }

    fn delayed_drop(&self) -> DropTiming {
        match self {
            Producer::Builder { delayed_drop, .. }
            | Producer::Comprehension { delayed_drop, .. } => *delayed_drop,
        }
    }

    fn elem_ty(&self) -> &Type {
        match self {
            Producer::Builder { elem_ty, .. } | Producer::Comprehension { elem_ty, .. } => elem_ty,
        }
    }

    fn read_locals(&self) -> BTreeSet<usize> {
        let mut out = BTreeSet::new();
        match self {
            Producer::Builder {
                prefix_bindings,
                cap,
                body_bindings,
                ..
            } => {
                for (_, e) in prefix_bindings {
                    collect_locals(e, &mut out);
                }
                if let Some(c) = cap {
                    collect_locals(c, &mut out);
                }
                for (_, e) in body_bindings {
                    collect_locals(e, &mut out);
                }
            }
            Producer::Comprehension {
                prefix_bindings,
                capture_bindings,
                count,
                elem_body,
                ..
            } => {
                for (_, e) in prefix_bindings.iter().chain(capture_bindings.iter()) {
                    collect_locals(e, &mut out);
                }
                collect_locals(count, &mut out);
                collect_locals(elem_body, &mut out);
            }
        }
        out
    }

    fn collect_local_types(&self, out: &mut BTreeMap<usize, Type>) {
        match self {
            Producer::Builder {
                prefix_bindings,
                cap,
                body_bindings,
                ..
            } => {
                for (_, e) in prefix_bindings {
                    collect_local_types(e, out);
                }
                if let Some(c) = cap {
                    collect_local_types(c, out);
                }
                for (_, e) in body_bindings {
                    collect_local_types(e, out);
                }
            }
            Producer::Comprehension {
                prefix_bindings,
                capture_bindings,
                count,
                elem_body,
                ..
            } => {
                for (_, e) in prefix_bindings.iter().chain(capture_bindings.iter()) {
                    collect_local_types(e, out);
                }
                collect_local_types(count, out);
                collect_local_types(elem_body, out);
            }
        }
    }

    fn declared_locals(&self) -> BTreeSet<usize> {
        let mut out = BTreeSet::new();
        match self {
            Producer::Builder {
                builder_id,
                body_bindings,
                ..
            } => {
                out.insert(*builder_id);
                for (l, e) in body_bindings {
                    out.insert(l.id);
                    collect_inner_decls(e, &mut out);
                }
            }
            Producer::Comprehension {
                idx_local,
                elem_body,
                ..
            } => {
                out.insert(idx_local.id);
                collect_inner_decls(elem_body, &mut out);
            }
        }
        out
    }

    fn assigns_outside_or_read_in_tail(&self, tail_reads: &BTreeSet<usize>) -> bool {
        match self {
            Producer::Builder {
                builder_id,
                prefix_bindings,
                body_bindings,
                ..
            } => {
                let mut inner = BTreeSet::new();
                inner.insert(*builder_id);
                for (l, e) in prefix_bindings.iter().chain(body_bindings.iter()) {
                    inner.insert(l.id);
                    collect_inner_decls(e, &mut inner);
                }
                body_bindings
                    .iter()
                    .any(|(_, e)| assigns_outside_or_in(e, &inner, tail_reads))
            }
            Producer::Comprehension {
                idx_local,
                elem_body,
                ..
            } => {
                let mut inner = BTreeSet::new();
                inner.insert(idx_local.id);
                collect_inner_decls(elem_body, &mut inner);
                assigns_outside_or_in(elem_body, &inner, tail_reads)
            }
        }
    }

    fn writes_to_any_or_ref_mut(&self, reads: &BTreeSet<usize>) -> bool {
        match self {
            Producer::Builder {
                prefix_bindings,
                builder_id,
                body_bindings,
                ..
            } => {
                let mut inner = BTreeSet::new();
                inner.insert(*builder_id);
                let mut allowed = BTreeSet::new();
                allowed.insert(*builder_id);
                for (l, e) in prefix_bindings {
                    inner.insert(l.id);
                    collect_inner_decls(e, &mut inner);
                    if !reads.contains(&l.id) && !matches!(l.ty, Type::Reference(_, true)) {
                        allowed.insert(l.id);
                    }
                }
                for (l, e) in body_bindings {
                    inner.insert(l.id);
                    collect_inner_decls(e, &mut inner);
                }
                body_bindings.iter().any(|(_, e)| {
                    writes_through_ref_mut_except_set(e, &allowed)
                        || assigns_outer_in(e, reads, &inner)
                })
            }
            Producer::Comprehension {
                idx_local,
                elem_body,
                ..
            } => {
                let mut inner = BTreeSet::new();
                inner.insert(idx_local.id);
                collect_inner_decls(elem_body, &mut inner);
                writes_through_ref_mut_except_set(elem_body, &BTreeSet::new())
                    || assigns_outer_in(elem_body, reads, &inner)
            }
        }
    }
}

enum Consumer {
    ForEach {
        elem_local: Local,
        body: TypedExpr,
    },
    ForRange {
        idx_local: Local,
        body: TypedExpr,
        uses_index: bool,
    },
    /// PS09 (FP-D08): `assert (t.length > 0); let mut acc = t[0]; for i in 1 ..< t.length do K`.
    ReduceFromOne {
        init_local: Local,
        idx_local: Local,
        body: TypedExpr,
    },
    NewArray {
        cap_bindings: Vec<(Local, TypedExpr)>,
        aliased_drop_timing: DropTiming,
        idx_local: Local,
        elem_body: TypedExpr,
        out_elem_ty: Type,
        uses_index: bool,
        span: Span,
    },
    /// PS12 (FP-H01): `List.map`, `List.mapr`, or `List.to_array` consuming a producer directly
    /// into a single-chunk list (via `List.__of_vec_move`) or array (via `Vec.__into_array`).
    MapToList {
        cap_bindings: Vec<(Local, TypedExpr)>,
        aliased_drop_timing: DropTiming,
        elem_local: Local,
        elem_body: TypedExpr,
        out_elem_ty: Type,
        by_ref: bool,
        to_array: bool,
        span: Span,
    },
    /// PS04: statements that read the comprehension `t` only by position (`t.length`, `t[i]`,
    /// `deref (ref t[a ..< b])`). They stay in place and evaluate the elements they read.
    View {
        region: TypedExpr,
        /// `region` without the pushes of the builders that normalization synthesized, for E3-E6.
        checked: TypedExpr,
        /// The counts of `ViewScan`.
        sites: usize,
        ranges: usize,
        in_loop: bool,
    },
    /// PS08 (FP-D04 / FP-K02): a `P1` builder whose result is only read via `.length` / `Array.len`.
    Length {
        dummy: TypedExpr,
    },
    /// PS11 (FP-K11): `String.join sep parts` / `String.__join sep parts` / `String.concat parts`
    /// consuming a `P1` `Vec<string>` builder directly into a growable string accumulator.
    StringJoin {
        cap_bindings: Vec<(Local, TypedExpr)>,
        data: Box<StringJoinData>,
        dummy: TypedExpr,
        span: Span,
    },
}

struct StringJoinData {
    out_str: Local,
    cap_local: Local,
    first_local: Option<Local>,
    sep_local: Option<Local>,
}

impl Consumer {
    fn body_expr(&self) -> &TypedExpr {
        match self {
            Consumer::ForEach { body, .. }
            | Consumer::ForRange { body, .. }
            | Consumer::ReduceFromOne { body, .. } => body,
            Consumer::NewArray { elem_body, .. } | Consumer::MapToList { elem_body, .. } => {
                elem_body
            }
            Consumer::View { checked, .. } => checked,
            Consumer::Length { dummy } | Consumer::StringJoin { dummy, .. } => dummy,
        }
    }

    fn body_nodes(&self) -> usize {
        count_nodes(self.body_expr())
    }

    fn has_outer_break_or_return(&self) -> bool {
        matches!(
            self,
            Consumer::ForEach { .. } | Consumer::ForRange { .. } | Consumer::ReduceFromOne { .. }
        ) && expr_has_outer_break_or_return(self.body_expr(), false)
    }

    fn has_outer_continue(&self) -> bool {
        matches!(
            self,
            Consumer::ForEach { .. } | Consumer::ForRange { .. } | Consumer::ReduceFromOne { .. }
        ) && expr_has_outer_continue(self.body_expr(), false)
    }
}

struct ConsumerPlan {
    between_bindings: Vec<(Local, TypedExpr)>,
    consumer: Consumer,
    consumer_binding_local: Option<Local>,
    tail_bindings: Vec<(Local, TypedExpr)>,
    result: Option<TypedExpr>,
    delayed_drop: DropTiming,
}

fn has_fusion_candidate(func: &CheckedFunction, module: &CheckedModule) -> bool {
    fn scan(expr: &TypedExpr, module: &CheckedModule) -> bool {
        match &expr.kind {
            TypedExprKind::ForEach(_)
            | TypedExprKind::ForRange(_)
            | TypedExprKind::NewArray(..)
            | TypedExprKind::NewList(..) => return true,
            TypedExprKind::Call(callee, args) => {
                if let Some((b, _, _)) = match_builtin_call(expr, module)
                    && matches!(
                        b,
                        Builtin::VecWithCapacity
                            | Builtin::VecTryCapacity
                            | Builtin::VecEmpty
                            | Builtin::ListMap
                            | Builtin::ListMapRef
                            | Builtin::ListReverse
                            | Builtin::ListFoldRef
                            | Builtin::ListToArray
                    )
                {
                    return true;
                }
                if args
                    .iter()
                    .any(|a| collection_elem_type(&peel_shared_ref(a).ty).is_some())
                    && matches!(callee.kind, TypedExprKind::Function(FunctionRef::User(_)))
                {
                    return true;
                }
            }
            TypedExprKind::Binary(BinaryOp::Pipe, lhs, rhs)
                if collection_elem_type(&peel_shared_ref(lhs).ty).is_some()
                    && pipe_call_parts(rhs).is_some() =>
            {
                return true;
            }
            _ => {}
        }
        expr.children().into_iter().any(|c| scan(c, module))
    }
    scan(&func.body, module)
}

fn pipe_call_parts(rhs: &TypedExpr) -> Option<(&TypedExpr, &[TypedExpr])> {
    match &rhs.kind {
        TypedExprKind::Call(callee, partial) => Some((callee.as_ref(), partial.as_slice())),
        TypedExprKind::Function(_) => Some((rhs, &[])),
        _ => None,
    }
}

fn collection_elem_type(ty: &Type) -> Option<Type> {
    match ty {
        Type::Array(elem) | Type::List(elem) | Type::Vec(elem) => Some(elem.as_ref().clone()),
        Type::Reference(inner, false) => collection_elem_type(inner),
        _ => None,
    }
}

fn match_builtin_call<'e>(
    expr: &'e TypedExpr,
    module: &'e CheckedModule,
) -> Option<(Builtin, &'e [Type], &'e [TypedExpr])> {
    let TypedExprKind::Call(callee, args) = &expr.kind else {
        return None;
    };
    match &callee.kind {
        TypedExprKind::Function(FunctionRef::Builtin(inst)) => {
            Some((inst.builtin, &inst.types, args.as_slice()))
        }
        TypedExprKind::Function(FunctionRef::User(id)) => {
            let func = module.functions.get(*id)?;
            let inst = call_specialization::builtin_wrapper(func)?;
            if args.len() == inst.builtin.scheme().parameters.len() {
                Some((inst.builtin, &inst.types, args.as_slice()))
            } else {
                None
            }
        }
        _ => None,
    }
}

fn is_wasm_heap_fits_call(expr: &TypedExpr, module: &CheckedModule) -> bool {
    matches!(
        match_builtin_call(expr, module),
        Some((Builtin::WasmHeapFits, _, _))
    )
}

fn resolve_callee_builtin<'e>(
    callee: &'e TypedExpr,
    module: &'e CheckedModule,
) -> Option<(Builtin, &'e [Type])> {
    match &callee.kind {
        TypedExprKind::Function(FunctionRef::Builtin(inst)) => Some((inst.builtin, &inst.types)),
        TypedExprKind::Function(FunctionRef::User(id)) => {
            let func = module.functions.get(*id)?;
            let inst = call_specialization::builtin_wrapper(func)?;
            Some((inst.builtin, &inst.types))
        }
        _ => None,
    }
}

fn autoderef_expr(expr: TypedExpr) -> TypedExpr {
    let span = expr.span;
    if let Type::Reference(inner, _) = &expr.ty {
        let inner_ty = (**inner).clone();
        TypedExpr {
            kind: TypedExprKind::Dereference(Box::new(expr)),
            ty: inner_ty,
            span,
        }
    } else {
        expr
    }
}

fn ensure_shared_ref(expr: TypedExpr, ref_ty: &Type, span: Span) -> TypedExpr {
    if matches!(expr.ty, Type::Reference(_, false)) {
        expr
    } else {
        TypedExpr {
            kind: TypedExprKind::Borrow(Box::new(expr), false),
            ty: ref_ty.clone(),
            span,
        }
    }
}

fn match_builder_finish(expr: &TypedExpr, builder_id: usize, module: &CheckedModule) -> bool {
    let is_builder = |expr: &TypedExpr| matches!(peel_shared_ref(expr).kind, TypedExprKind::Local(id) if id == builder_id);
    let to_array_of_builder = |expr: &TypedExpr| {
        matches!(
            match_builtin_call(peel_shared_ref(expr), module),
            Some((Builtin::VecToArray | Builtin::VecIntoArray, _, [arg])) if is_builder(arg)
        )
    };
    if is_builder(expr) || to_array_of_builder(expr) {
        return true;
    }
    match match_builtin_call(peel_shared_ref(expr), module) {
        Some((Builtin::ListOfVecMove, _, [arg])) if is_builder(arg) => true,
        Some((Builtin::ArrayToList, _, [inner])) if to_array_of_builder(inner) => true,
        _ => false,
    }
}

fn validate_builder_uses(
    expr: &TypedExpr,
    b_id: usize,
    module: &CheckedModule,
    push_count: &mut usize,
    saw_growing_push: &mut bool,
) -> bool {
    if let Some((builtin, _, args)) = match_builtin_call(expr, module) {
        let is_push = matches!(
            builtin,
            Builtin::VecPushWithinStd | Builtin::VecPushMut | Builtin::VecPushMutStd
        );
        if is_push
            && let [val_arg, ref_arg] = args
            && is_mut_local_ref(ref_arg, b_id)
        {
            if expr_mentions_local(val_arg, b_id) {
                return false;
            }
            if matches!(builtin, Builtin::VecPushMut | Builtin::VecPushMutStd) {
                *saw_growing_push = true;
            }
            *push_count += 1;
            return true;
        }
    }
    match &expr.kind {
        TypedExprKind::Local(id) => *id != b_id,
        TypedExprKind::Closure(_, caps) => caps.iter().all(|c| !expr_mentions_local(c, b_id)),
        TypedExprKind::Lambda(lam) => {
            !lam.captures.iter().any(|c| c.id == b_id) && !expr_mentions_local(&lam.body, b_id)
        }
        TypedExprKind::Match(m) => {
            validate_builder_uses(&m.value, b_id, module, push_count, saw_growing_push)
                && m.arms.iter().all(|arm| {
                    arm.alternatives.iter().all(|alt| {
                        alt.steps
                            .iter()
                            .all(|step| !expr_mentions_local(step.expression(), b_id))
                            && alt
                                .bindings
                                .iter()
                                .all(|(_, v)| !expr_mentions_local(v, b_id))
                    }) && arm
                        .guard
                        .as_ref()
                        .is_none_or(|g| !expr_mentions_local(g, b_id))
                        && validate_builder_uses(
                            &arm.body,
                            b_id,
                            module,
                            push_count,
                            saw_growing_push,
                        )
                })
        }
        _ => expr
            .children()
            .into_iter()
            .all(|c| validate_builder_uses(c, b_id, module, push_count, saw_growing_push)),
    }
}

fn pushing_loop_body<'a>(expr: &'a TypedExpr, module: &CheckedModule) -> Option<&'a TypedExpr> {
    match &expr.kind {
        TypedExprKind::ForEach(fe) => {
            (!contains_builder_push(&fe.source, module)).then_some(&fe.body)
        }
        TypedExprKind::ForRange(fr) => (!contains_builder_push(&fr.start, module)
            && !contains_builder_push(&fr.step, module)
            && !contains_builder_push(&fr.finish, module))
        .then_some(&fr.body),
        TypedExprKind::While { condition, body } => {
            (!contains_builder_push(condition, module)).then_some(body)
        }
        _ => None,
    }
}

fn builder_allows_early_exit(body_bindings: &[(Local, TypedExpr)], module: &CheckedModule) -> bool {
    // Allow zero or more non-push bindings before a single outermost loop; no pushes outside the
    // loop, no pushes in loop headers or nested loops, and no bindings after that loop (GD68).
    let mut loop_idx = None;
    for (i, (_, e)) in body_bindings.iter().enumerate() {
        let is_loop = matches!(
            e.kind,
            TypedExprKind::ForEach(_) | TypedExprKind::ForRange(_) | TypedExprKind::While { .. }
        );
        if is_loop {
            if loop_idx.is_some() {
                return false;
            }
            loop_idx = Some(i);
            if i != body_bindings.len() - 1 {
                return false;
            }
        } else if contains_builder_push(e, module) {
            return false;
        }
    }
    let Some(i) = loop_idx else {
        return false;
    };
    let Some(loop_body) = pushing_loop_body(&body_bindings[i].1, module) else {
        return false;
    };
    !contains_push_in_nested_loop(loop_body, false, module)
}

fn contains_builder_push(expr: &TypedExpr, module: &CheckedModule) -> bool {
    if let Some((b, _, _)) = match_builtin_call(expr, module)
        && matches!(
            b,
            Builtin::VecPushWithinStd | Builtin::VecPushMut | Builtin::VecPushMutStd
        )
    {
        return true;
    }
    expr.children()
        .into_iter()
        .any(|c| contains_builder_push(c, module))
}

fn contains_push_in_nested_loop(expr: &TypedExpr, nested: bool, module: &CheckedModule) -> bool {
    if nested && contains_builder_push(expr, module) {
        return true;
    }
    match &expr.kind {
        TypedExprKind::ForEach(fe) => {
            contains_push_in_nested_loop(&fe.source, nested, module)
                || contains_push_in_nested_loop(&fe.body, true, module)
        }
        TypedExprKind::ForRange(fr) => {
            contains_push_in_nested_loop(&fr.start, nested, module)
                || contains_push_in_nested_loop(&fr.step, nested, module)
                || contains_push_in_nested_loop(&fr.finish, nested, module)
                || contains_push_in_nested_loop(&fr.body, true, module)
        }
        TypedExprKind::While { condition, body } => {
            contains_push_in_nested_loop(condition, nested, module)
                || contains_push_in_nested_loop(body, true, module)
        }
        _ => expr
            .children()
            .into_iter()
            .any(|c| contains_push_in_nested_loop(c, nested, module)),
    }
}

fn builder_allows_continue(body_bindings: &[(Local, TypedExpr)], module: &CheckedModule) -> bool {
    // Every push must sit in tail position of a builder-owned loop body whose header has no push,
    // so `continue` cannot leave the loop or skip code after the emitted consumer step.
    body_bindings
        .iter()
        .all(|(_, e)| expr_allows_continue(e, module))
}

fn expr_allows_continue(expr: &TypedExpr, module: &CheckedModule) -> bool {
    if !contains_builder_push(expr, module) {
        return true;
    }
    match &expr.kind {
        TypedExprKind::ForEach(_) | TypedExprKind::ForRange(_) | TypedExprKind::While { .. } => {
            pushing_loop_body(expr, module).is_some_and(|body| pushes_only_at_tail(body, module))
        }
        TypedExprKind::If {
            condition,
            then_branch,
            else_branch,
        } => {
            !contains_builder_push(condition, module)
                && expr_allows_continue(then_branch, module)
                && expr_allows_continue(else_branch, module)
        }
        TypedExprKind::Match(m) => {
            !contains_builder_push(&m.value, module)
                && m.arms.iter().all(|arm| {
                    arm.alternatives.iter().all(|alt| {
                        alt.steps
                            .iter()
                            .all(|step| !contains_builder_push(step.expression(), module))
                            && alt
                                .bindings
                                .iter()
                                .all(|(_, v)| !contains_builder_push(v, module))
                    }) && arm
                        .guard
                        .as_ref()
                        .is_none_or(|g| !contains_builder_push(g, module))
                        && expr_allows_continue(&arm.body, module)
                })
        }
        TypedExprKind::Block { bindings, result } => {
            bindings
                .iter()
                .all(|(_, e)| expr_allows_continue(e, module))
                && expr_allows_continue(result, module)
        }
        _ => false,
    }
}

fn pushes_only_at_tail(expr: &TypedExpr, module: &CheckedModule) -> bool {
    if let Some((b, _, _)) = match_builtin_call(expr, module)
        && matches!(
            b,
            Builtin::VecPushWithinStd | Builtin::VecPushMut | Builtin::VecPushMutStd
        )
    {
        return true;
    }
    if !contains_builder_push(expr, module) {
        return true;
    }
    match &expr.kind {
        TypedExprKind::Block { bindings, result } => {
            bindings
                .iter()
                .all(|(_, e)| !contains_builder_push(e, module))
                && pushes_only_at_tail(result, module)
        }
        TypedExprKind::If {
            condition,
            then_branch,
            else_branch,
        } => {
            !contains_builder_push(condition, module)
                && pushes_only_at_tail(then_branch, module)
                && pushes_only_at_tail(else_branch, module)
        }
        TypedExprKind::Match(m) => {
            !contains_builder_push(&m.value, module)
                && m.arms
                    .iter()
                    .all(|arm| pushes_only_at_tail(&arm.body, module))
        }
        _ => false,
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum DropDest {
    Read,
    Keep,
    Drop,
}

fn is_known_drop_free(
    expr: &TypedExpr,
    known_pure: &BTreeSet<usize>,
    types: &TypeContext<'_>,
) -> bool {
    if !crate::check::effects::has_hidden_or_user_drop(&expr.ty, types) {
        return true;
    }
    match &expr.kind {
        TypedExprKind::Function(_) | TypedExprKind::Lambda(_) => true,
        TypedExprKind::Closure(_, captures) => captures
            .iter()
            .all(|capture| is_known_drop_free(capture, known_pure, types)),
        TypedExprKind::Record(fields) => fields
            .iter()
            .all(|(_, value)| is_known_drop_free(value, known_pure, types)),
        TypedExprKind::Tuple(items) | TypedExprKind::Array(items) | TypedExprKind::List(items) => {
            items
                .iter()
                .all(|item| is_known_drop_free(item, known_pure, types))
        }
        TypedExprKind::Construct { payload, .. } => payload
            .as_deref()
            .is_none_or(|item| is_known_drop_free(item, known_pure, types)),
        TypedExprKind::Local(id) => known_pure.contains(id),
        TypedExprKind::Cast(inner)
        | TypedExprKind::Borrow(inner, _)
        | TypedExprKind::BorrowOperand(inner)
        | TypedExprKind::ReferenceOperand(inner) => is_known_drop_free(inner, known_pure, types),
        _ => false,
    }
}

struct DropScan<'a> {
    module: &'a CheckedModule,
    types: &'a TypeContext<'a>,
    known_pure: &'a BTreeSet<usize>,
    k_reads: &'a BTreeSet<usize>,
    tail_reads: &'a BTreeSet<usize>,
    later_between_reads: &'a BTreeMap<usize, usize>,
    k_mutated: &'a BTreeSet<usize>,
    later_between_mutated: &'a BTreeMap<usize, usize>,
    inner_bound: BTreeSet<usize>,
    copy_locals: Vec<(usize, Type, Span)>,
    unmovable: bool,
}

impl DropScan<'_> {
    fn visit(&mut self, expr: &TypedExpr, dest: DropDest, in_branch: bool) {
        use TypedExprKind as K;
        if self.unmovable {
            return;
        }
        // Check leaf/dropped value hazards at `DropDest::Drop`.
        if dest == DropDest::Drop
            && crate::check::effects::has_hidden_or_user_drop(&expr.ty, self.types)
            && !is_known_drop_free(expr, self.known_pure, self.types)
        {
            match &expr.kind {
                K::Block { bindings, result } => {
                    for (local, init) in bindings {
                        self.visit(init, DropDest::Drop, in_branch);
                        self.inner_bound.insert(local.id);
                    }
                    self.visit(result, DropDest::Drop, in_branch);
                    return;
                }
                K::If {
                    condition,
                    then_branch,
                    else_branch,
                } => {
                    self.visit(condition, DropDest::Read, in_branch);
                    self.visit(then_branch, DropDest::Drop, true);
                    self.visit(else_branch, DropDest::Drop, true);
                    return;
                }
                K::Match(m) => {
                    self.visit(&m.value, DropDest::Drop, in_branch);
                    for arm in &m.arms {
                        for alt in &arm.alternatives {
                            for (_, init) in &alt.bindings {
                                self.visit(init, DropDest::Drop, true);
                            }
                        }
                        if let Some(guard) = &arm.guard {
                            self.visit(guard, DropDest::Read, true);
                        }
                        self.visit(&arm.body, DropDest::Drop, true);
                    }
                    return;
                }
                K::Field(..) | K::Index(..) if expr.ty.is_copy(self.types) => {
                    // Reading a Copy field or element produces a copy, not the last owner.
                    let _ = expr.try_for_each_child(&mut |child| {
                        self.visit(child, DropDest::Read, in_branch);
                        Ok(())
                    });
                    return;
                }
                K::Local(id) if expr.ty.is_copy(self.types) => {
                    if self.k_reads.contains(id)
                        || self.later_between_reads.contains_key(id)
                        || self.tail_reads.contains(id)
                    {
                        return;
                    }
                    if !in_branch
                        && !self.inner_bound.contains(id)
                        && !self.k_mutated.contains(id)
                        && !self.later_between_mutated.contains_key(id)
                    {
                        self.copy_locals.push((*id, expr.ty.clone(), expr.span));
                    } else {
                        self.unmovable = true;
                    }
                    return;
                }
                _ => {
                    self.unmovable = true;
                    return;
                }
            }
        }
        match &expr.kind {
            K::Block { bindings, result } => {
                for (local, init) in bindings {
                    self.visit(init, DropDest::Drop, in_branch);
                    self.inner_bound.insert(local.id);
                }
                self.visit(result, dest, in_branch);
            }
            K::If {
                condition,
                then_branch,
                else_branch,
            } => {
                self.visit(condition, DropDest::Read, in_branch);
                self.visit(then_branch, dest, true);
                self.visit(else_branch, dest, true);
            }
            K::Match(m) => {
                self.visit(&m.value, DropDest::Drop, in_branch);
                for arm in &m.arms {
                    for alt in &arm.alternatives {
                        for step in &alt.steps {
                            self.visit(step.expression(), DropDest::Read, true);
                        }
                        for (_, init) in &alt.bindings {
                            self.visit(init, DropDest::Drop, true);
                        }
                    }
                    if let Some(guard) = &arm.guard {
                        self.visit(guard, DropDest::Read, true);
                    }
                    self.visit(&arm.body, dest, true);
                }
            }
            K::Call(callee, args) => {
                if let Some((builtin, types, _)) = match_builtin_call(expr, self.module)
                    && matches!(
                        builtin,
                        Builtin::VecClearMut
                            | Builtin::VecTruncateMut
                            | Builtin::VecSetUnchecked
                            | Builtin::ArrayWrite
                            | Builtin::AnchorRead
                            | Builtin::AnchorReadShared
                            | Builtin::AnchorReleaseShared
                    )
                    && (builtin == Builtin::AnchorReleaseShared
                        || types.first().is_some_and(|elem| {
                            crate::check::effects::has_hidden_or_user_drop(elem, self.types)
                        }))
                {
                    self.unmovable = true;
                    return;
                }
                self.visit(callee, DropDest::Read, in_branch);
                for arg in args {
                    let arg_dest = if matches!(arg.ty, Type::Reference(..)) {
                        DropDest::Read
                    } else {
                        DropDest::Drop
                    };
                    self.visit(arg, arg_dest, in_branch);
                }
            }
            K::Binary(BinaryOp::Pipe, left, right) => {
                let left_dest = if matches!(left.ty, Type::Reference(..)) {
                    DropDest::Read
                } else {
                    DropDest::Drop
                };
                self.visit(left, left_dest, in_branch);
                self.visit(right, DropDest::Read, in_branch);
            }
            K::Assign(place, value) => {
                if !matches!(place.kind, K::Local(_))
                    && crate::check::effects::has_hidden_or_user_drop(&place.ty, self.types)
                {
                    self.unmovable = true;
                    return;
                }
                let val_dest = if matches!(place.kind, K::Local(_)) {
                    DropDest::Keep
                } else {
                    DropDest::Drop
                };
                self.visit(place, DropDest::Read, in_branch);
                self.visit(value, val_dest, in_branch);
            }
            K::Borrow(inner, _)
            | K::BorrowOperand(inner)
            | K::ReferenceOperand(inner)
            | K::Dereference(inner)
            | K::Field(inner, _)
            | K::Length(inner)
            | K::StringLength(inner)
            | K::Cast(inner)
            | K::Unary(_, inner) => {
                self.visit(inner, DropDest::Read, in_branch);
            }
            K::Index(array, index) => {
                self.visit(array, DropDest::Read, in_branch);
                self.visit(index, DropDest::Read, in_branch);
            }
            K::Record(fields) => {
                for (_, value) in fields {
                    self.visit(value, dest, in_branch);
                }
            }
            K::Tuple(items) | K::Array(items) | K::List(items) => {
                for item in items {
                    self.visit(item, dest, in_branch);
                }
            }
            K::Construct {
                payload: Some(item),
                ..
            } => {
                self.visit(item, dest, in_branch);
            }
            K::Closure(_, captures) => {
                for capture in captures {
                    self.visit(capture, dest, in_branch);
                }
            }
            K::SelectWait(_) => {
                self.unmovable = true;
            }
            K::Local(_) | K::Lambda(_) | K::Function(_) => {}
            _ => {
                let _ = expr.try_for_each_child(&mut |child| {
                    self.visit(child, DropDest::Drop, true);
                    Ok(())
                });
            }
        }
    }
}

fn contains_heap_fits(expr: &TypedExpr, module: &CheckedModule) -> bool {
    if matches!(
        match_builtin_call(expr, module),
        Some((Builtin::WasmHeapFits, _, _))
    ) {
        return true;
    }
    let mut found = false;
    let _ = expr.try_for_each_child(&mut |child| {
        if contains_heap_fits(child, module) {
            found = true;
        }
        Ok(())
    });
    found
}

fn strip_heap_checks(expr: &mut TypedExpr, module: &CheckedModule) {
    if let Some((Builtin::WasmHeapFits, _, args)) = match_builtin_call(expr, module) {
        let mut replacement = match args {
            [cap_arg] => cap_arg.clone(),
            _ => TypedExpr {
                kind: TypedExprKind::Unit,
                ty: Type::Unit,
                span: expr.span,
            },
        };
        strip_heap_checks(&mut replacement, module);
        *expr = replacement;
        return;
    }
    let _ = expr.try_for_each_child_mut(&mut |child| {
        strip_heap_checks(child, module);
        Ok(())
    });
}

fn strip_builder_ops(expr: &mut TypedExpr, module: &CheckedModule) {
    if let Some((b, _, args)) = match_builtin_call(expr, module)
        && matches!(
            b,
            Builtin::VecPushWithinStd | Builtin::VecPushMut | Builtin::VecPushMutStd
        )
    {
        let mut replacement = match args {
            [val_arg, _ref_arg] => val_arg.clone(),
            _ => TypedExpr {
                kind: TypedExprKind::Unit,
                ty: Type::Unit,
                span: expr.span,
            },
        };
        strip_builder_ops(&mut replacement, module);
        *expr = replacement;
        return;
    }
    let _ = expr.try_for_each_child_mut(&mut |child| {
        strip_builder_ops(child, module);
        Ok(())
    });
}

fn arg_lends_inner_temporary(
    module: &CheckedModule,
    arg: &TypedExpr,
    types: &TypeContext<'_>,
) -> bool {
    let expr = match &arg.kind {
        TypedExprKind::BorrowOperand(inner) => inner.as_ref(),
        _ => arg,
    };
    let check = match &expr.kind {
        TypedExprKind::Borrow(inner, false) => inner.as_ref(),
        _ => expr,
    };
    super::simplify::lends_temporary(module, check, types)
}

fn unborrow_operand(mut expr: TypedExpr) -> TypedExpr {
    while let TypedExprKind::BorrowOperand(inner) = expr.kind {
        expr = *inner;
    }
    expr
}

fn peel_shared_ref(mut expr: &TypedExpr) -> &TypedExpr {
    loop {
        match &expr.kind {
            TypedExprKind::Borrow(inner, false)
            | TypedExprKind::BorrowOperand(inner)
            | TypedExprKind::Dereference(inner)
            | TypedExprKind::ReferenceOperand(inner) => expr = inner,
            _ => return expr,
        }
    }
}

fn is_local_ref(expr: &TypedExpr, target: usize) -> bool {
    matches!(peel_shared_ref(expr).kind, TypedExprKind::Local(id) if id == target)
}

fn is_mut_local_ref(expr: &TypedExpr, target: usize) -> bool {
    match &expr.kind {
        TypedExprKind::Borrow(inner, true) => {
            matches!(inner.kind, TypedExprKind::Local(id) if id == target)
        }
        TypedExprKind::BorrowOperand(inner) => is_mut_local_ref(inner, target),
        TypedExprKind::Local(id) => *id == target,
        _ => false,
    }
}

fn is_length_of(expr: &TypedExpr, target: usize) -> bool {
    matches!(&peel_shared_ref(expr).kind, TypedExprKind::Length(inner) if is_local_ref(inner, target))
}

fn is_length_of_or_alias(expr: &TypedExpr, target: usize, len_aliases: &BTreeSet<usize>) -> bool {
    is_length_of(expr, target)
        || matches!(peel_shared_ref(expr).kind, TypedExprKind::Local(id) if len_aliases.contains(&id))
}

fn zero_scalar_lit(ty: &Type, span: Span) -> Option<TypedExpr> {
    let kind = match ty {
        Type::Integer(..) | Type::Char | Type::Utf8Char => TypedExprKind::Int(0),
        Type::Binary(_) => TypedExprKind::Float("0.0".to_owned()),
        Type::Bool => TypedExprKind::Bool(false),
        _ => return None,
    };
    Some(TypedExpr {
        kind,
        ty: ty.clone(),
        span,
    })
}

fn is_len_positive_assert(expr: &TypedExpr, t_id: usize, module: &CheckedModule) -> bool {
    let Some((Builtin::Assert, _, [cond])) = match_builtin_call(expr, module) else {
        return false;
    };
    match &cond.kind {
        TypedExprKind::Binary(BinaryOp::Greater, lhs, rhs) => {
            is_length_of(lhs, t_id) && is_int_lit(rhs, 0)
        }
        TypedExprKind::Binary(BinaryOp::Less, lhs, rhs) => {
            is_int_lit(lhs, 0) && is_length_of(rhs, t_id)
        }
        TypedExprKind::Binary(BinaryOp::NotEqual, lhs, rhs) => {
            (is_length_of(lhs, t_id) && is_int_lit(rhs, 0))
                || (is_int_lit(lhs, 0) && is_length_of(rhs, t_id))
        }
        _ => false,
    }
}

/// PS26 Phase 2B: matches `assert (count >= 0 && count <= t.length)` from `List.take`.
fn is_take_bounds_assert(
    expr: &TypedExpr,
    t_id: usize,
    module: &CheckedModule,
) -> Option<TypedExpr> {
    let (Builtin::Assert, _, [cond]) = match_builtin_call(expr, module)? else {
        return None;
    };
    let TypedExprKind::Binary(BinaryOp::And, lhs, rhs) = &cond.kind else {
        return None;
    };
    let count_l = match &lhs.kind {
        TypedExprKind::Binary(BinaryOp::GreaterEqual, a, b) if is_int_lit(b, 0) => a.as_ref(),
        TypedExprKind::Binary(BinaryOp::LessEqual, a, b) if is_int_lit(a, 0) => b.as_ref(),
        _ => return None,
    };
    let count_r = match &rhs.kind {
        TypedExprKind::Binary(BinaryOp::LessEqual, a, b) if is_length_of(b, t_id) => a.as_ref(),
        TypedExprKind::Binary(BinaryOp::GreaterEqual, a, b) if is_length_of(a, t_id) => b.as_ref(),
        _ => return None,
    };
    if same_simple_expr(count_l, count_r) {
        Some(count_l.clone())
    } else {
        None
    }
}

/// Matches `assert (count >= 0 && count <= _)` after `t.length` has already been replaced.
fn is_take_bounds_assert_any(expr: &TypedExpr, module: &CheckedModule) -> bool {
    let Some((Builtin::Assert, _, [cond])) = match_builtin_call(expr, module) else {
        return false;
    };
    let TypedExprKind::Binary(BinaryOp::And, lhs, rhs) = &cond.kind else {
        return false;
    };
    let count_l = match &lhs.kind {
        TypedExprKind::Binary(BinaryOp::GreaterEqual, a, b) if is_int_lit(b, 0) => a.as_ref(),
        TypedExprKind::Binary(BinaryOp::LessEqual, a, b) if is_int_lit(a, 0) => b.as_ref(),
        _ => return false,
    };
    let count_r = match &rhs.kind {
        TypedExprKind::Binary(BinaryOp::LessEqual, a, _) => a.as_ref(),
        TypedExprKind::Binary(BinaryOp::GreaterEqual, _, b) => b.as_ref(),
        _ => return false,
    };
    same_simple_expr(count_l, count_r)
}

fn same_simple_expr(a: &TypedExpr, b: &TypedExpr) -> bool {
    match (&peel_shared_ref(a).kind, &peel_shared_ref(b).kind) {
        (TypedExprKind::Local(x), TypedExprKind::Local(y)) => x == y,
        (TypedExprKind::Int(x), TypedExprKind::Int(y)) => x == y,
        _ => false,
    }
}

fn is_guarded_break_stmt(expr: &TypedExpr) -> bool {
    matches!(
        &expr.kind,
        TypedExprKind::If {
            then_branch,
            else_branch,
            ..
        } if matches!(then_branch.kind, TypedExprKind::Break) && is_noop_unit(else_branch)
    )
}

struct TakePrefixInfo {
    idx_id: usize,
    count_expr: TypedExpr,
    has_builder_alloc: bool,
}

/// PS26 Phase 2B: recognizes `List.take count` (either standalone with `Vec.with_cap` or fused
/// with a silent fold such as `List.sum`) consuming an exact-length trapping `List.map` builder.
fn match_take_prefix_consumer(
    consumer: &Consumer,
    between_bindings: &[Binding],
    t_id: usize,
    module: &CheckedModule,
    fn_mutated: &BTreeSet<usize>,
) -> Option<TakePrefixInfo> {
    let Consumer::ForEach { elem_local, body } = consumer else {
        return None;
    };
    let assert_count = between_bindings
        .iter()
        .find_map(|(_, e)| is_take_bounds_assert(e, t_id, module))?;
    if !is_simple_atom(&assert_count, fn_mutated) {
        return None;
    }
    let TypedExprKind::Block {
        bindings: k_binds,
        result: k_res,
    } = &body.kind
    else {
        return None;
    };
    let (g_local, g_init) = k_binds.first()?;
    if g_local.ty != Type::Unit || expr_mentions_local(g_init, elem_local.id) {
        return None;
    }
    let TypedExprKind::If {
        condition,
        then_branch,
        else_branch,
    } = &g_init.kind
    else {
        return None;
    };
    if !matches!(then_branch.kind, TypedExprKind::Break) || !is_noop_unit(else_branch) {
        return None;
    }
    let idx_id = match &condition.kind {
        TypedExprKind::Binary(BinaryOp::Equal, lhs, rhs) => {
            if let TypedExprKind::Local(id) = peel_shared_ref(lhs).kind
                && same_simple_expr(rhs, &assert_count)
            {
                id
            } else if let TypedExprKind::Local(id) = peel_shared_ref(rhs).kind
                && same_simple_expr(lhs, &assert_count)
            {
                id
            } else {
                return None;
            }
        }
        _ => return None,
    };
    // Verify `idx_id` is initialized to 0 in `between_bindings` without prior mutation,
    // no other `break`/`return`/`continue` exists in `K`, and `K` updates `idx_id` via
    // exactly one unconditional top-level unit increment (`idx = idx + 1`).
    let has_zero_init = between_bindings
        .iter()
        .any(|(l, e)| l.id == idx_id && l.mutable && is_int_lit(e, 0));
    if !has_zero_init
        || between_bindings
            .iter()
            .any(|(_, e)| collect_mutated(e).contains(&idx_id))
    {
        return None;
    }
    if k_binds[1..]
        .iter()
        .any(|(_, e)| expr_has_outer_break_or_return(e, false) || expr_has_outer_continue(e, false))
        || expr_has_outer_break_or_return(k_res, false)
        || expr_has_outer_continue(k_res, false)
    {
        return None;
    }
    let mut unit_increments = 0usize;
    for stmt in k_binds[1..]
        .iter()
        .map(|(_, e)| e)
        .chain(std::iter::once(k_res.as_ref()))
    {
        let is_unit_inc = matches!(
            &stmt.kind,
            TypedExprKind::Assign(place, val)
                if matches!(place.kind, TypedExprKind::Local(id) if id == idx_id)
                    && is_idx_plus_one(val, idx_id)
        );
        if is_unit_inc {
            unit_increments += 1;
        } else if collect_mutated(stmt).contains(&idx_id) {
            return None;
        }
    }
    if unit_increments != 1 {
        return None;
    }
    let has_builder_alloc = between_bindings.iter().any(|(_, e)| {
        matches!(
            match_builtin_call(e, module),
            Some((
                Builtin::VecWithCapacity | Builtin::VecTryCapacity | Builtin::VecEmpty,
                _,
                _
            ))
        )
    });
    Some(TakePrefixInfo {
        idx_id,
        count_expr: assert_count,
        has_builder_alloc,
    })
}

fn rewrite_take_break_to_guard(body: &mut TypedExpr, idx_id: usize, count_expr: &TypedExpr) {
    let span = body.span;
    let TypedExprKind::Block { bindings, result } = &mut body.kind else {
        return;
    };
    if bindings.is_empty() {
        return;
    }
    bindings.remove(0);
    let rest_bindings = std::mem::take(bindings);
    let rest_result = std::mem::replace(result.as_mut(), unit_at(span));
    let then_block = TypedExpr {
        kind: TypedExprKind::Block {
            bindings: rest_bindings,
            result: Box::new(rest_result),
        },
        ty: Type::Unit,
        span,
    };
    let cond = TypedExpr {
        kind: TypedExprKind::Binary(
            BinaryOp::Less,
            Box::new(TypedExpr {
                kind: TypedExprKind::Local(idx_id),
                ty: Type::I64,
                span,
            }),
            Box::new(count_expr.clone()),
        ),
        ty: Type::Bool,
        span,
    };
    *body = TypedExpr {
        kind: TypedExprKind::If {
            condition: Box::new(cond),
            then_branch: Box::new(then_block),
            else_branch: Box::new(unit_at(span)),
        },
        ty: Type::Unit,
        span,
    };
}

/// PS26 Phase 3: when a comprehension iterates `0 ..< src.length` and `elem_body` uses
/// `idx_local` solely to index `src[idx_local]` (or an immutable capture alias of `src`) on a
/// sliceable array of drop-free elements, returns `(elem_src_id, src_expr, src_elem_ty)` so the
/// residual loop can iterate over `ref src[counter + 1 ..< finish]` and share the main loop's
/// induction variable.
fn residual_slice_source<'a>(
    count: &'a TypedExpr,
    idx_local: &Local,
    elem_body: &TypedExpr,
    prefix_and_caps: &'a [Binding],
    fn_mutated: &BTreeSet<usize>,
    types: &TypeContext<'_>,
) -> Option<(usize, &'a TypedExpr, Type)> {
    let TypedExprKind::Length(base) = &peel_shared_ref(count).kind else {
        return None;
    };
    let base_ref = peel_shared_ref(base);
    let TypedExprKind::Local(src_id) = base_ref.kind else {
        return None;
    };
    if fn_mutated.contains(&src_id) {
        return None;
    }
    let src_elem_ty = match &base_ref.ty {
        Type::Array(elem) => (**elem).clone(),
        Type::Reference(inner, false) => match inner.as_ref() {
            Type::Array(elem) => (**elem).clone(),
            _ => return None,
        },
        _ => return None,
    };
    if src_elem_ty.needs_drop(types) {
        return None;
    }
    let mut candidate_ids = vec![src_id];
    for (pl, pe) in prefix_and_caps {
        if !pl.mutable
            && let TypedExprKind::Local(pid) = peel_shared_ref(pe).kind
            && candidate_ids.contains(&pid)
            && !candidate_ids.contains(&pl.id)
        {
            candidate_ids.push(pl.id);
        }
    }
    for cand_id in candidate_ids {
        if !expr_mentions_local(elem_body, cand_id) {
            continue;
        }
        let mut only_indexed = true;
        let mut idx_outside = false;
        inspect_indexed_uses(
            elem_body,
            cand_id,
            idx_local.id,
            &mut only_indexed,
            &mut idx_outside,
        );
        if only_indexed && !idx_outside {
            return Some((cand_id, base_ref, src_elem_ty));
        }
    }
    None
}

fn is_int_lit(expr: &TypedExpr, expected: u128) -> bool {
    matches!(peel_shared_ref(expr).kind, TypedExprKind::Int(v) if v == expected)
}

fn is_simple_atom(expr: &TypedExpr, fn_mutated: &BTreeSet<usize>) -> bool {
    match expr.kind {
        TypedExprKind::Int(_) => true,
        TypedExprKind::Local(id) => !fn_mutated.contains(&id),
        _ => false,
    }
}

fn is_trivial_local_or_shared_ref(expr: &TypedExpr, fn_mutated: &BTreeSet<usize>) -> bool {
    match &expr.kind {
        TypedExprKind::Local(id) => !fn_mutated.contains(id),
        TypedExprKind::Borrow(inner, false) => {
            matches!(inner.kind, TypedExprKind::Local(id) if !fn_mutated.contains(&id))
        }
        _ => false,
    }
}

/// Drops immutable copy/shared-borrow aliases of `t_id` (e.g. `let values = t; ...`) by
/// substituting their uses with the underlying `Local(t_id)` / `Borrow(Local(t_id), false)`.
fn inline_aliases_of(
    t_id: usize,
    after: &[(Local, TypedExpr)],
    result: &TypedExpr,
    fn_mutated: &BTreeSet<usize>,
) -> (Vec<(Local, TypedExpr)>, TypedExpr) {
    let mut subs: BTreeMap<usize, TypedExpr> = BTreeMap::new();
    let mut out: Vec<(Local, TypedExpr)> = Vec::with_capacity(after.len());
    for (local, init) in after {
        count_binding_visit(1);
        let mut expr = init.clone();
        for (&alias_id, rep) in &subs {
            substitute_local(&mut expr, alias_id, rep);
        }
        if !local.mutable
            && !fn_mutated.contains(&local.id)
            && is_trivial_local_or_shared_ref(&expr, fn_mutated)
            && is_local_ref(&expr, t_id)
        {
            subs.insert(local.id, expr);
        } else {
            out.push((local.clone(), expr));
        }
    }
    let mut out_res = result.clone();
    for (&alias_id, rep) in &subs {
        substitute_local(&mut out_res, alias_id, rep);
    }
    (out, out_res)
}

/// PS07 (FP-D14): matches a forward array-length termination guard (`i >= xs.length`,
/// `i == xs.length`, `i < xs.length`, `i != xs.length`, or their commuted forms) where `i` is a
/// carried `i64` parameter initialized to `0` at the call site.
fn match_seq_bound_cond<'a>(
    cond: &'a TypedExpr,
    xs_id: usize,
    params: &[Local],
    plan: &crate::self_tail::Plan,
    args: &[TypedExpr],
) -> Option<(usize, &'a TypedExpr, bool)> {
    let TypedExprKind::Binary(op, lhs, rhs) = &cond.kind else {
        return None;
    };
    let find_idx = |expr: &TypedExpr| -> Option<usize> {
        let TypedExprKind::Local(id) = expr.kind else {
            return None;
        };
        let pos = params.iter().position(|p| p.id == id)?;
        if params[pos].mutable
            || params[pos].ty != Type::I64
            || plan.param_role(pos) != crate::self_tail::ParamRole::Carried
            || !is_int_lit(&args[pos], 0)
        {
            return None;
        }
        Some(pos)
    };
    let (idx_pos, len_expr, idx_on_left) = if let Some(pos) = find_idx(lhs)
        && is_length_of(rhs, xs_id)
    {
        (pos, rhs.as_ref(), true)
    } else if let Some(pos) = find_idx(rhs)
        && is_length_of(lhs, xs_id)
    {
        (pos, lhs.as_ref(), false)
    } else {
        return None;
    };
    let exit_in_then = match (op, idx_on_left) {
        (BinaryOp::GreaterEqual | BinaryOp::Equal, true)
        | (BinaryOp::LessEqual | BinaryOp::Equal, false) => true,
        (BinaryOp::Less | BinaryOp::NotEqual, true)
        | (BinaryOp::Greater | BinaryOp::NotEqual, false) => false,
        _ => return None,
    };
    Some((idx_pos, len_expr, exit_in_then))
}

fn is_idx_plus_one(expr: &TypedExpr, idx_id: usize) -> bool {
    let TypedExprKind::Binary(BinaryOp::Add, lhs, rhs) = &expr.kind else {
        return false;
    };
    (matches!(lhs.kind, TypedExprKind::Local(id) if id == idx_id) && is_int_lit(rhs, 1))
        || (is_int_lit(lhs, 1) && matches!(rhs.kind, TypedExprKind::Local(id) if id == idx_id))
}

/// PB61: whether `expr` contains a `TypedExprKind::CoverageCounter` node directly or transitively
/// through referenced user functions, closures, local aliases, or unresolved indirect calls.
fn has_coverage_counter<'a>(
    expr: &'a TypedExpr,
    module: &'a CheckedModule,
    aliases: &BTreeMap<usize, &'a TypedExpr>,
) -> bool {
    let resolves_direct_callee = |mut target: &'a TypedExpr| -> bool {
        let mut seen = BTreeSet::new();
        loop {
            target = peel_shared_ref(target);
            match &target.kind {
                TypedExprKind::Function(_)
                | TypedExprKind::Closure(_, _)
                | TypedExprKind::Construct { .. } => return true,
                TypedExprKind::Local(id) if seen.insert(*id) => {
                    let Some(next) = aliases.get(id) else {
                        return false;
                    };
                    target = next;
                }
                TypedExprKind::Call(inner, _) => target = inner,
                _ => return false,
            }
        }
    };
    let mut pending = vec![expr];
    let mut visited_fns = BTreeSet::new();
    let mut visited_locals = BTreeSet::new();
    while let Some(node) = pending.pop() {
        match &node.kind {
            TypedExprKind::CoverageCounter(_) => return true,
            TypedExprKind::Function(FunctionRef::User(id)) | TypedExprKind::Closure(id, _) => {
                if let Some(function) = module.functions.get(*id) {
                    if crate::coverage::counted(function) {
                        return true;
                    }
                    if visited_fns.insert(*id) {
                        pending.push(&function.body);
                    }
                }
            }
            TypedExprKind::Local(id) => {
                if visited_locals.insert(*id)
                    && let Some(aliased) = aliases.get(id)
                {
                    pending.push(aliased);
                }
            }
            TypedExprKind::Call(callee, _) | TypedExprKind::Binary(BinaryOp::Pipe, _, callee)
                if !resolves_direct_callee(callee) =>
            {
                return true;
            }
            _ => {}
        }
        pending.extend(node.children());
    }
    false
}

fn is_post_fusion_pure(expr: &TypedExpr, types: &TypeContext<'_>) -> bool {
    if expr.ty.needs_drop(types) {
        return false;
    }
    match &expr.kind {
        TypedExprKind::Int(_)
        | TypedExprKind::Float(_)
        | TypedExprKind::Bool(_)
        | TypedExprKind::Unit
        | TypedExprKind::Local(_)
        | TypedExprKind::Function(_) => true,
        TypedExprKind::Construct { payload, .. } => payload
            .as_deref()
            .is_none_or(|p| is_post_fusion_pure(p, types)),
        TypedExprKind::Tuple(items) => items.iter().all(|e| is_post_fusion_pure(e, types)),
        TypedExprKind::Record(fields) => fields.iter().all(|(_, e)| is_post_fusion_pure(e, types)),
        _ => false,
    }
}

/// PS07 (FP-C21): single-pass lightweight local cleanup on a function body after fusion:
/// eliminates known tuple/record projections, known constructor matches (`Maybe.Some`, etc.),
/// empty non-drop wrapper blocks, and dead pure immutable bindings.
fn post_fusion_simplify(mut expr: TypedExpr, types: &TypeContext<'_>) -> TypedExpr {
    let _ = expr.try_for_each_child_mut(&mut |child| {
        let taken = std::mem::replace(child, unit_at(child.span));
        *child = post_fusion_simplify(taken, types);
        Ok(())
    });
    match expr.kind {
        TypedExprKind::Field(base, idx) => match base.kind {
            TypedExprKind::Tuple(mut items)
                if idx < items.len()
                    && items
                        .iter()
                        .enumerate()
                        .all(|(i, e)| i == idx || is_post_fusion_pure(e, types)) =>
            {
                items.swap_remove(idx)
            }
            TypedExprKind::Record(mut fields)
                if fields
                    .iter()
                    .all(|(f_idx, e)| *f_idx == idx || is_post_fusion_pure(e, types)) =>
            {
                if let Some(pos) = fields.iter().position(|(f_idx, _)| *f_idx == idx) {
                    fields.swap_remove(pos).1
                } else {
                    TypedExpr {
                        kind: TypedExprKind::Field(
                            Box::new(TypedExpr {
                                kind: TypedExprKind::Record(fields),
                                ty: base.ty,
                                span: base.span,
                            }),
                            idx,
                        ),
                        ty: expr.ty,
                        span: expr.span,
                    }
                }
            }
            other => TypedExpr {
                kind: TypedExprKind::Field(
                    Box::new(TypedExpr {
                        kind: other,
                        ty: base.ty,
                        span: base.span,
                    }),
                    idx,
                ),
                ty: expr.ty,
                span: expr.span,
            },
        },
        TypedExprKind::Match(m) => {
            if let TypedExprKind::Construct {
                case_id,
                ref payload,
                ..
            } = m.value.kind
                && !m.value.ty.has_user_drop(types)
                && m.arms.iter().all(|a| a.guard.is_none())
            {
                let mut selected: Option<usize> = None;
                let mut decidable = true;
                for (arm_idx, arm) in m.arms.iter().enumerate() {
                    if arm.alternatives.len() != 1 {
                        decidable = false;
                        break;
                    }
                    let alt = &arm.alternatives[0];
                    if alt.steps.is_empty() {
                        selected = Some(arm_idx);
                        break;
                    }
                    if alt.steps.len() == 1
                        && let crate::check::PatternStep::Test(test) = &alt.steps[0]
                        && let TypedExprKind::Binary(BinaryOp::Equal, lhs, rhs) = &test.kind
                        && let TypedExprKind::UnionTag(inner) = &lhs.kind
                        && is_local_ref(inner, m.local.id)
                        && let TypedExprKind::Int(tag) = rhs.kind
                    {
                        if tag == case_id as u128 {
                            selected = Some(arm_idx);
                            break;
                        }
                        continue;
                    }
                    decidable = false;
                    break;
                }
                if decidable && let Some(arm_idx) = selected {
                    let arm = &m.arms[arm_idx];
                    let alt = &arm.alternatives[0];
                    let bindings_ok = if alt.bindings.is_empty() {
                        payload
                            .as_deref()
                            .is_none_or(|p| is_post_fusion_pure(p, types))
                    } else if alt.bindings.len() == 1 {
                        let (b, proj) = &alt.bindings[0];
                        !arm.borrowed.contains(&b.id)
                            && payload.is_some()
                            && matches!(
                                &proj.kind,
                                TypedExprKind::UnionPayload { value, case_id: cid }
                                    if *cid == case_id && is_local_ref(value, m.local.id)
                            )
                    } else {
                        false
                    };
                    if bindings_ok && !expr_mentions_local(&arm.body, m.local.id) {
                        let m_unboxed = *m;
                        let mut arm = m_unboxed.arms.into_iter().nth(arm_idx).unwrap();
                        let mut alt = arm.alternatives.pop().unwrap();
                        if let Some((b, _)) = alt.bindings.pop()
                            && let TypedExprKind::Construct {
                                payload: Some(p), ..
                            } = m_unboxed.value.kind
                        {
                            return TypedExpr {
                                kind: TypedExprKind::Block {
                                    bindings: vec![(b, *p)],
                                    result: Box::new(arm.body),
                                },
                                ty: expr.ty,
                                span: expr.span,
                            };
                        }
                        return arm.body;
                    }
                }
            }
            TypedExpr {
                kind: TypedExprKind::Match(m),
                ty: expr.ty,
                span: expr.span,
            }
        }
        TypedExprKind::Block {
            mut bindings,
            result,
        } => {
            if !bindings.is_empty() {
                let mut used = BTreeSet::new();
                collect_locals(&result, &mut used);
                let mut kept = Vec::with_capacity(bindings.len());
                for (local, init) in bindings.drain(..).rev() {
                    if !local.mutable
                        && !used.contains(&local.id)
                        && is_post_fusion_pure(&init, types)
                    {
                        continue;
                    }
                    collect_locals(&init, &mut used);
                    kept.push((local, init));
                }
                kept.reverse();
                bindings = kept;
            }
            if bindings.is_empty() && !result.ty.needs_drop(types) {
                return *result;
            }
            TypedExpr {
                kind: TypedExprKind::Block { bindings, result },
                ty: expr.ty,
                span: expr.span,
            }
        }
        other => TypedExpr {
            kind: other,
            ty: expr.ty,
            span: expr.span,
        },
    }
}

fn count_mentions(expr: &TypedExpr, target: usize) -> usize {
    let here = usize::from(matches!(expr.kind, TypedExprKind::Local(id) if id == target));
    here + expr
        .children()
        .into_iter()
        .map(|c| count_mentions(c, target))
        .sum::<usize>()
}

fn expr_mentions_local(expr: &TypedExpr, target: usize) -> bool {
    count_mentions(expr, target) > 0
}

fn mentions_only_length(expr: &TypedExpr, target: usize) -> bool {
    if let TypedExprKind::Length(inner) = &expr.kind
        && is_local_ref(inner, target)
    {
        return true;
    }
    match &expr.kind {
        TypedExprKind::Local(id) => *id != target,
        _ => expr
            .children()
            .into_iter()
            .all(|c| mentions_only_length(c, target)),
    }
}

fn inspect_indexed_uses(
    expr: &TypedExpr,
    t_id: usize,
    idx_id: usize,
    only_indexed: &mut bool,
    idx_outside_t: &mut bool,
) {
    if !*only_indexed {
        return;
    }
    if let TypedExprKind::Index(base, idx) = &expr.kind
        && is_local_ref(base, t_id)
        && is_local_ref(idx, idx_id)
    {
        return;
    }
    match &expr.kind {
        TypedExprKind::Local(id) => {
            if *id == t_id {
                *only_indexed = false;
            } else if *id == idx_id {
                *idx_outside_t = true;
            }
        }
        TypedExprKind::Assign(place, value) => {
            if expr_mentions_local(place, t_id) || expr_mentions_local(place, idx_id) {
                *only_indexed = false;
                return;
            }
            inspect_indexed_uses(value, t_id, idx_id, only_indexed, idx_outside_t);
        }
        TypedExprKind::Closure(_, caps) => {
            if caps.iter().any(|c| expr_mentions_local(c, t_id)) {
                *only_indexed = false;
                return;
            }
            if caps.iter().any(|c| expr_mentions_local(c, idx_id)) {
                *idx_outside_t = true;
            }
        }
        TypedExprKind::Lambda(lam) => {
            if lam.captures.iter().any(|c| c.id == t_id) || expr_mentions_local(&lam.body, t_id) {
                *only_indexed = false;
                return;
            }
            if lam.captures.iter().any(|c| c.id == idx_id) || expr_mentions_local(&lam.body, idx_id)
            {
                *idx_outside_t = true;
            }
        }
        _ => {
            for child in expr.children() {
                inspect_indexed_uses(child, t_id, idx_id, only_indexed, idx_outside_t);
            }
        }
    }
}

fn replace_indexed_access(
    expr: &mut TypedExpr,
    t_id: usize,
    idx_id: usize,
    replacement: &TypedExpr,
) {
    if let TypedExprKind::Index(base, idx) = &expr.kind
        && is_local_ref(base, t_id)
        && is_local_ref(idx, idx_id)
    {
        *expr = replacement.clone();
        return;
    }
    let _ = expr.try_for_each_child_mut(&mut |child| {
        replace_indexed_access(child, t_id, idx_id, replacement);
        Ok(())
    });
}

fn replace_length_of(expr: &mut TypedExpr, t_id: usize, replacement: &TypedExpr) {
    if matches!(&expr.kind, TypedExprKind::Length(base) if is_local_ref(base, t_id)) {
        *expr = replacement.clone();
        return;
    }
    let _ = expr.try_for_each_child_mut(&mut |child| {
        replace_length_of(child, t_id, replacement);
        Ok(())
    });
}

fn substitute_local(expr: &mut TypedExpr, target: usize, replacement: &TypedExpr) {
    if matches!(expr.kind, TypedExprKind::Local(id) if id == target) {
        *expr = replacement.clone();
        return;
    }
    let _ = expr.try_for_each_child_mut(&mut |child| {
        substitute_local(child, target, replacement);
        Ok(())
    });
}

fn collect_locals(expr: &TypedExpr, out: &mut BTreeSet<usize>) {
    if let TypedExprKind::Local(id) = expr.kind {
        out.insert(id);
    }
    for child in expr.children() {
        collect_locals(child, out);
    }
}

fn collect_local_types(expr: &TypedExpr, out: &mut BTreeMap<usize, Type>) {
    if let TypedExprKind::Local(id) = expr.kind {
        out.entry(id).or_insert_with(|| expr.ty.clone());
    }
    for child in expr.children() {
        collect_local_types(child, out);
    }
}

fn place_root_id(mut place: &TypedExpr) -> Option<usize> {
    loop {
        match &place.kind {
            TypedExprKind::Local(id) => return Some(*id),
            TypedExprKind::Field(inner, _)
            | TypedExprKind::Index(inner, _)
            | TypedExprKind::Dereference(inner) => place = inner,
            _ => return None,
        }
    }
}

fn collect_mutated_into(expr: &TypedExpr, out: &mut BTreeSet<usize>) {
    match &expr.kind {
        TypedExprKind::Assign(place, val) => {
            if let Some(id) = place_root_id(place) {
                out.insert(id);
            }
            collect_mutated_into(place, out);
            collect_mutated_into(val, out);
        }
        TypedExprKind::Borrow(inner, true) => {
            if let Some(id) = place_root_id(inner) {
                out.insert(id);
            }
            collect_mutated_into(inner, out);
        }
        _ => {
            for child in expr.children() {
                collect_mutated_into(child, out);
            }
        }
    }
}

fn collect_mutated(expr: &TypedExpr) -> BTreeSet<usize> {
    let mut out = BTreeSet::new();
    collect_mutated_into(expr, &mut out);
    out
}

fn writes_through_ref_mut_except_set(expr: &TypedExpr, allowed_locals: &BTreeSet<usize>) -> bool {
    match &expr.kind {
        TypedExprKind::Borrow(inner, true) => {
            if let TypedExprKind::Local(id) = &inner.kind
                && allowed_locals.contains(id)
            {
                return false;
            }
            true
        }
        TypedExprKind::Assign(place, val) => {
            let mut root = place.as_ref();
            while let TypedExprKind::Field(base, _) = &root.kind {
                root = base;
            }
            let local_ok = match &root.kind {
                TypedExprKind::Local(id) => {
                    matches!(place.kind, TypedExprKind::Local(_)) || allowed_locals.contains(id)
                }
                _ => false,
            };
            !local_ok || writes_through_ref_mut_except_set(val, allowed_locals)
        }
        _ => expr
            .children()
            .into_iter()
            .any(|c| writes_through_ref_mut_except_set(c, allowed_locals)),
    }
}

fn expr_uses_list_cons(expr: &TypedExpr, module: &CheckedModule, inspect_closures: bool) -> bool {
    if matches!(
        match_builtin_call(expr, module),
        Some((Builtin::ListCons, _, _))
    ) {
        return true;
    }
    if inspect_closures
        && let TypedExprKind::Closure(fn_id, _) = expr.kind
        && let Some(func) = module.functions.get(fn_id)
        && expr_uses_list_cons(&func.body, module, false)
    {
        return true;
    }
    expr.children()
        .into_iter()
        .any(|c| expr_uses_list_cons(c, module, inspect_closures))
}

fn collect_list_cons_locals(expr: &TypedExpr, module: &CheckedModule, out: &mut BTreeSet<usize>) {
    if let TypedExprKind::Assign(place, value) = &expr.kind
        && let Some(id) = place_root_id(place)
        && expr_uses_list_cons(value, module, false)
    {
        out.insert(id);
    }
    for child in expr.children() {
        collect_list_cons_locals(child, module, out);
    }
}

fn collect_captured_locals(expr: &TypedExpr, out: &mut BTreeSet<usize>) {
    if let TypedExprKind::Closure(_, captures) = &expr.kind {
        for cap in captures {
            collect_locals(cap, out);
        }
    }
    for child in expr.children() {
        collect_captured_locals(child, out);
    }
}

pub(super) fn collect_inner_decls(expr: &TypedExpr, out: &mut BTreeSet<usize>) {
    match &expr.kind {
        TypedExprKind::Block { bindings, result } => {
            for (l, e) in bindings {
                out.insert(l.id);
                collect_inner_decls(e, out);
            }
            collect_inner_decls(result, out);
        }
        TypedExprKind::ForRange(fr) => {
            out.insert(fr.local.id);
            collect_inner_decls(&fr.body, out);
        }
        TypedExprKind::ForEach(fe) => {
            out.insert(fe.owner.id);
            out.insert(fe.local.id);
            collect_inner_decls(&fe.body, out);
        }
        TypedExprKind::Match(m) => {
            out.insert(m.local.id);
            for arm in &m.arms {
                for alt in &arm.alternatives {
                    for (l, _) in &alt.bindings {
                        out.insert(l.id);
                    }
                }
                if let Some(g) = &arm.guard {
                    collect_inner_decls(g, out);
                }
                collect_inner_decls(&arm.body, out);
            }
        }
        _ => {
            for c in expr.children() {
                collect_inner_decls(c, out);
            }
        }
    }
}

fn assigns_outside_or_in(
    expr: &TypedExpr,
    inner: &BTreeSet<usize>,
    tail_reads: &BTreeSet<usize>,
) -> bool {
    match &expr.kind {
        TypedExprKind::Assign(place, val) => {
            let mut target = place.as_ref();
            loop {
                match &target.kind {
                    TypedExprKind::Local(id) => {
                        if !inner.contains(id) || tail_reads.contains(id) {
                            return true;
                        }
                        break;
                    }
                    TypedExprKind::Field(inner_p, _)
                    | TypedExprKind::Index(inner_p, _)
                    | TypedExprKind::Dereference(inner_p) => target = inner_p,
                    _ => break,
                }
            }
            assigns_outside_or_in(val, inner, tail_reads)
        }
        _ => expr
            .children()
            .into_iter()
            .any(|c| assigns_outside_or_in(c, inner, tail_reads)),
    }
}

fn assigns_outer_in(expr: &TypedExpr, reads: &BTreeSet<usize>, inner: &BTreeSet<usize>) -> bool {
    match &expr.kind {
        TypedExprKind::Assign(place, val) => {
            let mut target = place.as_ref();
            loop {
                match &target.kind {
                    TypedExprKind::Local(id) => {
                        if !inner.contains(id) && reads.contains(id) {
                            return true;
                        }
                        break;
                    }
                    TypedExprKind::Field(inner_p, _)
                    | TypedExprKind::Index(inner_p, _)
                    | TypedExprKind::Dereference(inner_p) => target = inner_p,
                    _ => break,
                }
            }
            assigns_outer_in(val, reads, inner)
        }
        _ => expr
            .children()
            .into_iter()
            .any(|c| assigns_outer_in(c, reads, inner)),
    }
}

fn borrow_may_escape_iteration(
    expr: &TypedExpr,
    elem_id: Option<usize>,
    module: &CheckedModule,
) -> bool {
    let types = module.types();
    let mut inner = BTreeSet::new();
    if let Some(id) = elem_id {
        inner.insert(id);
    }
    collect_inner_decls(expr, &mut inner);
    fn walk(
        expr: &TypedExpr,
        inner: &BTreeSet<usize>,
        elem_id: Option<usize>,
        types: &crate::check::TypeContext<'_>,
    ) -> bool {
        match &expr.kind {
            TypedExprKind::Assign(place, val) => {
                let mut root = place.as_ref();
                loop {
                    match &root.kind {
                        TypedExprKind::Local(id) => {
                            if !inner.contains(id) && place.ty.carries_loans(types) {
                                return true;
                            }
                            break;
                        }
                        TypedExprKind::Field(p, _)
                        | TypedExprKind::Index(p, _)
                        | TypedExprKind::Dereference(p) => root = p,
                        _ => break,
                    }
                }
                walk(val, inner, elem_id, types)
            }
            TypedExprKind::Closure(_, captures) => captures.iter().any(|c| {
                c.ty.carries_loans(types) || elem_id.is_some_and(|id| expr_mentions_local(c, id))
            }),
            TypedExprKind::Return(val) if val.ty.carries_loans(types) => true,
            _ => expr
                .children()
                .into_iter()
                .any(|c| walk(c, inner, elem_id, types)),
        }
    }
    walk(expr, &inner, elem_id, &types)
}

fn assigns_any(expr: &TypedExpr, reads: &BTreeSet<usize>) -> bool {
    match &expr.kind {
        TypedExprKind::Assign(place, val) => {
            let mut target = place.as_ref();
            loop {
                match &target.kind {
                    TypedExprKind::Local(id) => {
                        if reads.contains(id) {
                            return true;
                        }
                        break;
                    }
                    TypedExprKind::Field(inner, _)
                    | TypedExprKind::Index(inner, _)
                    | TypedExprKind::Dereference(inner) => target = inner,
                    _ => break,
                }
            }
            assigns_any(val, reads)
        }
        _ => expr.children().into_iter().any(|c| assigns_any(c, reads)),
    }
}

fn expr_has_outer_break_or_return(expr: &TypedExpr, in_nested_loop: bool) -> bool {
    outer_exits(expr, in_nested_loop) > 0
}

/// The number of `return` expressions and of `break` expressions of the enclosing loop in `expr`:
/// the edges on which a loop body `expr` leaves its loop early.
pub(super) fn outer_exits(expr: &TypedExpr, in_nested_loop: bool) -> usize {
    match &expr.kind {
        TypedExprKind::Return(value) => 1 + outer_exits(value, in_nested_loop),
        TypedExprKind::Break => usize::from(!in_nested_loop),
        TypedExprKind::ForEach(fe) => {
            outer_exits(&fe.source, in_nested_loop) + outer_exits(&fe.body, true)
        }
        TypedExprKind::ForRange(fr) => {
            outer_exits(&fr.start, in_nested_loop)
                + outer_exits(&fr.finish, in_nested_loop)
                + outer_exits(&fr.step, in_nested_loop)
                + outer_exits(&fr.body, true)
        }
        TypedExprKind::While { condition, body } => {
            outer_exits(condition, in_nested_loop) + outer_exits(body, true)
        }
        TypedExprKind::Lambda(_) => 0,
        _ => expr
            .children()
            .into_iter()
            .map(|c| outer_exits(c, in_nested_loop))
            .sum(),
    }
}

pub(super) fn expr_has_outer_continue(expr: &TypedExpr, in_nested_loop: bool) -> bool {
    match &expr.kind {
        TypedExprKind::Continue => !in_nested_loop,
        TypedExprKind::ForEach(fe) => {
            expr_has_outer_continue(&fe.source, in_nested_loop)
                || expr_has_outer_continue(&fe.body, true)
        }
        TypedExprKind::ForRange(fr) => {
            expr_has_outer_continue(&fr.start, in_nested_loop)
                || expr_has_outer_continue(&fr.finish, in_nested_loop)
                || expr_has_outer_continue(&fr.step, in_nested_loop)
                || expr_has_outer_continue(&fr.body, true)
        }
        TypedExprKind::While { condition, body } => {
            expr_has_outer_continue(condition, in_nested_loop)
                || expr_has_outer_continue(body, true)
        }
        TypedExprKind::Lambda(_) => false,
        _ => expr
            .children()
            .into_iter()
            .any(|c| expr_has_outer_continue(c, in_nested_loop)),
    }
}

// GB31: if fusion is later extended inside `try` bodies, it must also check `TypedExprKind::Checked` like `llvm_ce_inline::raises`.
fn body_blocks_expansion(expr: &TypedExpr) -> bool {
    matches!(
        expr.kind,
        TypedExprKind::Return(_)
            | TypedExprKind::Try(_)
            | TypedExprKind::Reraise
            | TypedExprKind::RaisedException
            | TypedExprKind::RoutineGo(_)
            | TypedExprKind::SelectWait(_)
    ) || expr.children().into_iter().any(body_blocks_expansion)
}

fn count_nodes(expr: &TypedExpr) -> usize {
    1 + expr.children().into_iter().map(count_nodes).sum::<usize>()
}

/// Whether a producer element is cheap enough to compute twice (PS04): at most
/// `DUPLICATE_BODY_NODES` nodes of straight-line code, without a loop or a call, whose cost the
/// node count does not bound.
fn is_cheap_element(elem_body: &TypedExpr) -> bool {
    fn straight_line(expr: &TypedExpr) -> bool {
        !matches!(
            expr.kind,
            TypedExprKind::Call(..)
                | TypedExprKind::ForEach(_)
                | TypedExprKind::ForRange(_)
                | TypedExprKind::While { .. }
        ) && expr.children().into_iter().all(straight_line)
    }
    count_nodes(elem_body) <= DUPLICATE_BODY_NODES && straight_line(elem_body)
}

fn int_lit(val: u128, span: Span) -> TypedExpr {
    TypedExpr {
        kind: TypedExprKind::Int(val),
        ty: Type::I64,
        span,
    }
}

/// Builtins synthesized directly by `fusion_law` and `accumulate` (covered by `emit_typed_builtin`'s
/// fallback).
pub(super) const SYNTHESIZED_BUILTINS: &[Builtin] = &[
    Builtin::VecWithCapacity,
    Builtin::VecTryCapacity,
    Builtin::VecCapMissing,
    Builtin::VecCapFailed,
    Builtin::VecPushWithinStd,
    Builtin::VecIntoArray,
    Builtin::VecEmpty,
    Builtin::VecPushMut,
    Builtin::VecToArray,
    Builtin::AccumArrayPush,
    Builtin::AccumArrayExtend,
    Builtin::AccumArrayFit,
    Builtin::AccumStringAppend,
    Builtin::AccumStringFit,
    Builtin::ArrayToList,
    Builtin::ListOfVecMove,
    Builtin::ListRevScan,
];

pub(super) fn make_builtin_call(
    builtin: Builtin,
    types: Vec<Type>,
    params: Vec<Type>,
    result: Type,
    args: Vec<TypedExpr>,
    span: Span,
) -> TypedExpr {
    debug_assert!(
        builtin == Builtin::WasmHeapFits || SYNTHESIZED_BUILTINS.contains(&builtin),
        "synthesized builtin {builtin:?} missing from SYNTHESIZED_BUILTINS"
    );
    let fn_ty = Type::function(params, result.clone());
    TypedExpr {
        kind: TypedExprKind::Call(
            Box::new(TypedExpr {
                kind: TypedExprKind::Function(FunctionRef::Builtin(BuiltinInstance {
                    builtin,
                    types,
                })),
                ty: fn_ty,
                span,
            }),
            args,
        ),
        ty: result,
        span,
    }
}

fn make_wasm_heap_fits_call(elem_ty: Type, count: TypedExpr, span: Span) -> TypedExpr {
    make_builtin_call(
        Builtin::WasmHeapFits,
        vec![elem_ty],
        vec![Type::I64],
        Type::Unit,
        vec![count],
        span,
    )
}

fn make_vec_with_cap(elem_ty: Type, cap: TypedExpr, span: Span) -> TypedExpr {
    let vec_ty = Type::Vec(Box::new(elem_ty.clone()));
    make_builtin_call(
        Builtin::VecWithCapacity,
        vec![elem_ty],
        vec![Type::I64],
        vec_ty,
        vec![cap],
        span,
    )
}

fn make_vec_try_cap(elem_ty: Type, first_elem_ty: Type, cap: TypedExpr, span: Span) -> TypedExpr {
    let vec_ty = Type::Vec(Box::new(elem_ty.clone()));
    make_builtin_call(
        Builtin::VecTryCapacity,
        vec![elem_ty, first_elem_ty],
        vec![Type::I64],
        vec_ty,
        vec![cap],
        span,
    )
}

fn make_vec_cap_missing(
    elem_ty: Type,
    first_elem_ty: Type,
    vec_local: &Local,
    span: Span,
) -> TypedExpr {
    let vec_ty = Type::Vec(Box::new(elem_ty.clone()));
    let ref_ty = Type::Reference(Box::new(vec_ty.clone()), false);
    let borrow = TypedExpr {
        kind: TypedExprKind::Borrow(
            Box::new(TypedExpr {
                kind: TypedExprKind::Local(vec_local.id),
                ty: vec_ty,
                span,
            }),
            false,
        ),
        ty: ref_ty.clone(),
        span,
    };
    make_builtin_call(
        Builtin::VecCapMissing,
        vec![elem_ty, first_elem_ty],
        vec![ref_ty],
        Type::Bool,
        vec![borrow],
        span,
    )
}

fn make_vec_cap_failed(elem_ty: Type, cap: TypedExpr, span: Span) -> TypedExpr {
    make_builtin_call(
        Builtin::VecCapFailed,
        vec![elem_ty],
        vec![Type::I64],
        Type::Unit,
        vec![cap],
        span,
    )
}

/// GD14: inserts `if Vec.__cap_missing (ref out) then <push-free cloned loop>; <trailing
/// WasmHeapFits>; Vec.__cap_failed n` immediately after each surviving `Vec.__try_cap` binding so
/// traps in the producer loop fire before a deferred output allocation failure.
pub(super) fn recover_allocations(module: Cow<'_, CheckedModule>) -> Cow<'_, CheckedModule> {
    if !module
        .functions
        .iter()
        .any(|f| expr_has_try_cap(&f.body, &module))
    {
        return module;
    }
    let mut next_local = ce_inline::max_local_id_in_module(&module).saturating_add(1);
    let mut owned = module.into_owned();
    let snapshot = owned.clone();
    for func in &mut owned.functions {
        if expr_has_try_cap(&func.body, &snapshot) {
            recover_expr(&mut func.body, &[], &snapshot, &mut next_local);
        }
    }
    Cow::Owned(owned)
}

fn expr_has_try_cap(expr: &TypedExpr, module: &CheckedModule) -> bool {
    if matches!(
        match_builtin_call(expr, module),
        Some((Builtin::VecTryCapacity, _, _))
    ) {
        return true;
    }
    expr.children()
        .into_iter()
        .any(|c| expr_has_try_cap(c, module))
}

fn fresh_recovery_local(
    next_local: &mut usize,
    name: &str,
    ty: Type,
    mutable: bool,
    span: Span,
) -> Local {
    let id = *next_local;
    *next_local = next_local.saturating_add(1);
    Local {
        id,
        ty,
        name: name.to_string(),
        mutable,
        span,
        provenance: Provenance::Generated,
    }
}

fn recover_expr(
    expr: &mut TypedExpr,
    trailing_checks: &[TypedExpr],
    module: &CheckedModule,
    next_local: &mut usize,
) {
    if let TypedExprKind::Block { bindings, result } = &mut expr.kind {
        let old = std::mem::take(bindings);
        let mut out: Vec<(Local, TypedExpr)> = Vec::with_capacity(old.len() + 2);
        let mut i = 0;
        while i < old.len() {
            let (local, mut init) = old[i].clone();
            if let Some((Builtin::VecTryCapacity, types, args)) = match_builtin_call(&init, module)
                && types.len() == 2
                && args.len() == 1
            {
                let out_elem = types[0].clone();
                let first_elem = types[1].clone();
                let call_span = init.span;
                let cap_expr = args[0].clone();
                let cap_ref = if matches!(
                    cap_expr.kind,
                    TypedExprKind::Local(_) | TypedExprKind::Int(_)
                ) {
                    cap_expr
                } else {
                    let cap_span = cap_expr.span;
                    let cap_local =
                        fresh_recovery_local(next_local, "$fuse_rcap", Type::I64, false, cap_span);
                    let r = TypedExpr {
                        kind: TypedExprKind::Local(cap_local.id),
                        ty: Type::I64,
                        span: cap_span,
                    };
                    if let TypedExprKind::Call(_, call_args) = &mut init.kind {
                        call_args[0] = r.clone();
                    }
                    out.push((cap_local, cap_expr));
                    r
                };
                // Collect bindings through the last reference to `local.id`, plus any immediately
                // following `WasmHeapFits` checks inside this block.
                let mut last_use = i;
                for (j, (_, bj)) in old.iter().enumerate().skip(i + 1) {
                    if expr_mentions_local(bj, local.id) {
                        last_use = j;
                    }
                }
                let mut extra_checks: Vec<TypedExpr> = Vec::new();
                let mut k = last_use + 1;
                while k < old.len() && is_wasm_heap_fits_call(&old[k].1, module) {
                    extra_checks.push(old[k].1.clone());
                    k += 1;
                }
                let mut cloned: Vec<(Local, TypedExpr)> = old[i + 1..=last_use]
                    .iter()
                    .map(|(l, e)| {
                        let mut stripped = e.clone();
                        strip_builder_pushes_for(&mut stripped, local.id, module, next_local);
                        (l.clone(), stripped)
                    })
                    .collect();
                let mut remap = BTreeMap::new();
                for (l, e) in &mut cloned {
                    freshen_expr(e, &mut remap, next_local);
                    let new_id = *next_local;
                    *next_local = next_local.saturating_add(1);
                    remap.insert(l.id, new_id);
                    l.id = new_id;
                }
                for check in extra_checks
                    .into_iter()
                    .chain(trailing_checks.iter().cloned())
                {
                    let mut check = check;
                    freshen_expr(&mut check, &mut remap, next_local);
                    let u = fresh_recovery_local(
                        next_local,
                        "$fuse_rwf",
                        Type::Unit,
                        false,
                        check.span,
                    );
                    cloned.push((u, check));
                }
                let failed = make_vec_cap_failed(out_elem.clone(), cap_ref, call_span);
                let then_branch = TypedExpr {
                    kind: TypedExprKind::Block {
                        bindings: cloned,
                        result: Box::new(failed),
                    },
                    ty: Type::Unit,
                    span: call_span,
                };
                let cond = make_vec_cap_missing(out_elem, first_elem, &local, call_span);
                let chk_local =
                    fresh_recovery_local(next_local, "$fuse_rchk", Type::Unit, false, call_span);
                let recovery = TypedExpr {
                    kind: TypedExprKind::If {
                        condition: Box::new(cond),
                        then_branch: Box::new(then_branch),
                        else_branch: Box::new(TypedExpr {
                            kind: TypedExprKind::Unit,
                            ty: Type::Unit,
                            span: call_span,
                        }),
                    },
                    ty: Type::Unit,
                    span: call_span,
                };
                out.push((local, init));
                out.push((chk_local, recovery));
                i += 1;
                continue;
            }
            // If `init` wraps a `Vec.__try_cap` block, pass any immediately following
            // `WasmHeapFits` bindings down so they also run before `Vec.__cap_failed`.
            let mut sub_checks = Vec::new();
            if expr_has_try_cap(&init, module) {
                let mut k = i + 1;
                while k < old.len() && is_wasm_heap_fits_call(&old[k].1, module) {
                    sub_checks.push(old[k].1.clone());
                    k += 1;
                }
                if k == old.len() {
                    sub_checks.extend(trailing_checks.iter().cloned());
                }
            }
            recover_expr(&mut init, &sub_checks, module, next_local);
            out.push((local, init));
            i += 1;
        }
        *bindings = out;
        recover_expr(result, trailing_checks, module, next_local);
        return;
    }
    let _ = expr.try_for_each_child_mut(&mut |child| {
        recover_expr(child, &[], module, next_local);
        Ok(())
    });
}

fn strip_builder_pushes_for(
    expr: &mut TypedExpr,
    target_id: usize,
    module: &CheckedModule,
    next_local: &mut usize,
) {
    if let Some((b, _, args)) = match_builtin_call(expr, module)
        && matches!(
            b,
            Builtin::VecPushWithinStd | Builtin::VecPushMut | Builtin::VecPushMutStd
        )
        && let [val_arg, ref_arg] = args
        && is_mut_local_ref(ref_arg, target_id)
    {
        let mut val = val_arg.clone();
        strip_builder_pushes_for(&mut val, target_id, module, next_local);
        let span = expr.span;
        if val.ty == Type::Unit {
            *expr = val;
        } else {
            let tmp = fresh_recovery_local(next_local, "$fuse_drop", val.ty.clone(), false, span);
            *expr = TypedExpr {
                kind: TypedExprKind::Block {
                    bindings: vec![(tmp, val)],
                    result: Box::new(TypedExpr {
                        kind: TypedExprKind::Unit,
                        ty: Type::Unit,
                        span,
                    }),
                },
                ty: Type::Unit,
                span,
            };
        }
        return;
    }
    let _ = expr.try_for_each_child_mut(&mut |child| {
        strip_builder_pushes_for(child, target_id, module, next_local);
        Ok(())
    });
}

fn freshen_expr(expr: &mut TypedExpr, remap: &mut BTreeMap<usize, usize>, next_local: &mut usize) {
    let fresh = |id: &mut usize, remap: &mut BTreeMap<usize, usize>, next_local: &mut usize| {
        let new_id = *next_local;
        *next_local = next_local.saturating_add(1);
        remap.insert(*id, new_id);
        *id = new_id;
    };
    match &mut expr.kind {
        TypedExprKind::Local(id) => {
            if let Some(&mapped) = remap.get(id) {
                *id = mapped;
            }
        }
        TypedExprKind::Block { bindings, result } => {
            let mut saved = Vec::new();
            for (local, init) in bindings.iter_mut() {
                freshen_expr(init, remap, next_local);
                let prev = remap.get(&local.id).copied();
                saved.push((local.id, prev));
                fresh(&mut local.id, remap, next_local);
            }
            freshen_expr(result, remap, next_local);
            for (orig, prev) in saved.into_iter().rev() {
                match prev {
                    Some(p) => {
                        remap.insert(orig, p);
                    }
                    None => {
                        remap.remove(&orig);
                    }
                }
            }
        }
        TypedExprKind::ForRange(fr) => {
            freshen_expr(&mut fr.start, remap, next_local);
            freshen_expr(&mut fr.step, remap, next_local);
            freshen_expr(&mut fr.finish, remap, next_local);
            let orig = fr.local.id;
            let prev = remap.get(&orig).copied();
            fresh(&mut fr.local.id, remap, next_local);
            freshen_expr(&mut fr.body, remap, next_local);
            match prev {
                Some(p) => {
                    remap.insert(orig, p);
                }
                None => {
                    remap.remove(&orig);
                }
            }
        }
        TypedExprKind::ForEach(fe) => {
            freshen_expr(&mut fe.source, remap, next_local);
            let orig_owner = fe.owner.id;
            let prev_owner = remap.get(&orig_owner).copied();
            fresh(&mut fe.owner.id, remap, next_local);
            let orig_local = fe.local.id;
            let prev_local = remap.get(&orig_local).copied();
            fresh(&mut fe.local.id, remap, next_local);
            freshen_expr(&mut fe.body, remap, next_local);
            match prev_local {
                Some(p) => {
                    remap.insert(orig_local, p);
                }
                None => {
                    remap.remove(&orig_local);
                }
            }
            match prev_owner {
                Some(p) => {
                    remap.insert(orig_owner, p);
                }
                None => {
                    remap.remove(&orig_owner);
                }
            }
        }
        TypedExprKind::Match(m) => {
            freshen_expr(&mut m.value, remap, next_local);
            let orig_m = m.local.id;
            let prev_m = remap.get(&orig_m).copied();
            fresh(&mut m.local.id, remap, next_local);
            for arm in &mut m.arms {
                let mut saved = Vec::new();
                let mut arm_bound: BTreeMap<usize, usize> = BTreeMap::new();
                for alt in &mut arm.alternatives {
                    for step in &mut alt.steps {
                        match step {
                            crate::check::PatternStep::Test(e) => {
                                freshen_expr(e, remap, next_local)
                            }
                            crate::check::PatternStep::Bind(l, e) => {
                                freshen_expr(e, remap, next_local);
                                let new_id = *arm_bound.entry(l.id).or_insert_with(|| {
                                    let id = *next_local;
                                    *next_local = next_local.saturating_add(1);
                                    saved.push((l.id, remap.insert(l.id, id)));
                                    id
                                });
                                l.id = new_id;
                            }
                        }
                    }
                    for (l, e) in &mut alt.bindings {
                        freshen_expr(e, remap, next_local);
                        let new_id = *arm_bound.entry(l.id).or_insert_with(|| {
                            let id = *next_local;
                            *next_local = next_local.saturating_add(1);
                            saved.push((l.id, remap.insert(l.id, id)));
                            id
                        });
                        l.id = new_id;
                    }
                }
                arm.borrowed = arm
                    .borrowed
                    .iter()
                    .map(|id| remap.get(id).copied().unwrap_or(*id))
                    .collect();
                if let Some(g) = &mut arm.guard {
                    freshen_expr(g, remap, next_local);
                }
                freshen_expr(&mut arm.body, remap, next_local);
                for (orig, prev) in saved.into_iter().rev() {
                    match prev {
                        Some(p) => {
                            remap.insert(orig, p);
                        }
                        None => {
                            remap.remove(&orig);
                        }
                    }
                }
            }
            match prev_m {
                Some(p) => {
                    remap.insert(orig_m, p);
                }
                None => {
                    remap.remove(&orig_m);
                }
            }
        }
        _ => {
            let _ = expr.try_for_each_child_mut(&mut |child| {
                freshen_expr(child, remap, next_local);
                Ok(())
            });
        }
    }
}

pub(super) fn make_vec_empty(elem_ty: Type, span: Span) -> TypedExpr {
    let vec_ty = Type::Vec(Box::new(elem_ty.clone()));
    make_builtin_call(
        Builtin::VecEmpty,
        vec![elem_ty],
        vec![],
        vec_ty,
        vec![],
        span,
    )
}

fn make_vec_push_within(
    elem_ty: Type,
    value: TypedExpr,
    vec_local: &Local,
    span: Span,
) -> TypedExpr {
    let vec_ty = Type::Vec(Box::new(elem_ty.clone()));
    let ref_ty = Type::Reference(Box::new(vec_ty.clone()), true);
    let ref_arg = TypedExpr {
        kind: TypedExprKind::Borrow(
            Box::new(TypedExpr {
                kind: TypedExprKind::Local(vec_local.id),
                ty: vec_ty,
                span,
            }),
            true,
        ),
        ty: ref_ty.clone(),
        span,
    };
    make_builtin_call(
        Builtin::VecPushWithinStd,
        vec![elem_ty.clone()],
        vec![elem_ty, ref_ty],
        Type::Unit,
        vec![value, ref_arg],
        span,
    )
}

pub(super) fn make_vec_push_mut(
    elem_ty: Type,
    value: TypedExpr,
    vec_local: &Local,
    span: Span,
) -> TypedExpr {
    let vec_ty = Type::Vec(Box::new(elem_ty.clone()));
    let ref_ty = Type::Reference(Box::new(vec_ty.clone()), true);
    let ref_arg = TypedExpr {
        kind: TypedExprKind::Borrow(
            Box::new(TypedExpr {
                kind: TypedExprKind::Local(vec_local.id),
                ty: vec_ty,
                span,
            }),
            true,
        ),
        ty: ref_ty.clone(),
        span,
    };
    make_builtin_call(
        Builtin::VecPushMut,
        vec![elem_ty.clone()],
        vec![elem_ty, ref_ty],
        Type::Unit,
        vec![value, ref_arg],
        span,
    )
}

pub(super) fn make_vec_into_array(elem_ty: Type, vec_local: &Local, span: Span) -> TypedExpr {
    let vec_ty = Type::Vec(Box::new(elem_ty.clone()));
    let arr_ty = Type::Array(Box::new(elem_ty.clone()));
    make_builtin_call(
        Builtin::VecIntoArray,
        vec![elem_ty],
        vec![vec_ty.clone()],
        arr_ty,
        vec![TypedExpr {
            kind: TypedExprKind::Local(vec_local.id),
            ty: vec_ty,
            span,
        }],
        span,
    )
}

fn make_vec_to_array(elem_ty: Type, vec_local: &Local, span: Span) -> TypedExpr {
    let vec_ty = Type::Vec(Box::new(elem_ty.clone()));
    let arr_ty = Type::Array(Box::new(elem_ty.clone()));
    make_builtin_call(
        Builtin::VecToArray,
        vec![elem_ty],
        vec![vec_ty.clone()],
        arr_ty,
        vec![TypedExpr {
            kind: TypedExprKind::Local(vec_local.id),
            ty: vec_ty,
            span,
        }],
        span,
    )
}

fn make_list_of_vec_move(elem_ty: Type, vec_local: &Local, span: Span) -> TypedExpr {
    let vec_ty = Type::Vec(Box::new(elem_ty.clone()));
    let list_ty = Type::List(Box::new(elem_ty.clone()));
    make_builtin_call(
        Builtin::ListOfVecMove,
        vec![elem_ty],
        vec![vec_ty.clone()],
        list_ty,
        vec![TypedExpr {
            kind: TypedExprKind::Local(vec_local.id),
            ty: vec_ty,
            span,
        }],
        span,
    )
}

fn make_list_rev_scan(elem_ty: Type, list_ref: TypedExpr, span: Span) -> TypedExpr {
    let ref_list_ty = Type::Reference(Box::new(Type::List(Box::new(elem_ty.clone()))), false);
    make_builtin_call(
        Builtin::ListRevScan,
        vec![elem_ty],
        vec![ref_list_ty.clone()],
        ref_list_ty,
        vec![list_ref],
        span,
    )
}

/// Returns the root local ID of a stable immutable string place (`s` or `deref r` / `ref_op r`).
fn stable_string_place_id(expr: &TypedExpr, mutated: &BTreeSet<usize>) -> Option<usize> {
    if expr.ty != Type::String {
        return None;
    }
    match &expr.kind {
        TypedExprKind::Local(id) if !mutated.contains(id) => Some(*id),
        TypedExprKind::Dereference(inner) | TypedExprKind::ReferenceOperand(inner)
            if matches!(inner.ty, Type::Reference(_, false)) =>
        {
            match inner.kind {
                TypedExprKind::Local(id) if !mutated.contains(&id) => Some(id),
                _ => None,
            }
        }
        _ => None,
    }
}

/// Checks whether `elem_body` uses `idx_id` exclusively as `s[idx_id]` where `s` is the string
/// place with root `str_root_id`, returning `true` if at least one such index occurs and no other
/// mention of `idx_id` exists.
fn idx_only_indexes_string(
    expr: &TypedExpr,
    str_root_id: usize,
    idx_id: usize,
    mutated: &BTreeSet<usize>,
    saw_index: &mut bool,
) -> bool {
    match &expr.kind {
        TypedExprKind::Index(base, idx)
            if stable_string_place_id(base, mutated) == Some(str_root_id)
                && matches!(idx.kind, TypedExprKind::Local(id) if id == idx_id) =>
        {
            *saw_index = true;
            true
        }
        TypedExprKind::Local(id) if *id == idx_id => false,
        _ => expr
            .children()
            .into_iter()
            .all(|child| idx_only_indexes_string(child, str_root_id, idx_id, mutated, saw_index)),
    }
}

/// PS11 (FP-K01): recognizes a comprehension whose length is `s.length` (`StringLength(s)`) and
/// whose body only uses `idx_id` through `s[idx_id]` (such as `String.chars` or `String.chars |>
/// Array.map f`).
fn string_unit_comprehension_source<'e>(
    count: &'e TypedExpr,
    idx_id: usize,
    elem_body: &TypedExpr,
    mutated: &BTreeSet<usize>,
) -> Option<&'e TypedExpr> {
    let TypedExprKind::StringLength(str_source) = &count.kind else {
        return None;
    };
    let str_root_id = stable_string_place_id(str_source, mutated)?;
    let mut saw_index = false;
    if idx_only_indexes_string(elem_body, str_root_id, idx_id, mutated, &mut saw_index) && saw_index
    {
        Some(str_source.as_ref())
    } else {
        None
    }
}

fn replace_string_unit_index(
    expr: &mut TypedExpr,
    str_root_id: usize,
    idx_id: usize,
    mutated: &BTreeSet<usize>,
    replacement: &TypedExpr,
) {
    if let TypedExprKind::Index(base, idx) = &expr.kind
        && stable_string_place_id(base, mutated) == Some(str_root_id)
        && matches!(idx.kind, TypedExprKind::Local(id) if id == idx_id)
    {
        *expr = replacement.clone();
        return;
    }
    debug_assert!(
        expr.try_for_each_child_mut(&mut |child| {
            replace_string_unit_index(child, str_root_id, idx_id, mutated, replacement);
            Ok(())
        })
        .is_ok()
    );
}

fn empty_string_lit(span: Span) -> TypedExpr {
    TypedExpr {
        kind: TypedExprKind::String(crate::syntax::StringLiteral::Utf16(Vec::new())),
        ty: Type::String,
        span,
    }
}

fn bool_lit(value: bool, span: Span) -> TypedExpr {
    TypedExpr {
        kind: TypedExprKind::Bool(value),
        ty: Type::Bool,
        span,
    }
}

fn make_accum_string_append(
    text_ref: TypedExpr,
    cap_local: &Local,
    out_local: &Local,
    span: Span,
) -> TypedExpr {
    let ref_str = Type::Reference(Box::new(Type::String), false);
    let ref_mut_i64 = Type::Reference(Box::new(Type::I64), true);
    let ref_mut_str = Type::Reference(Box::new(Type::String), true);
    let cap_ref = TypedExpr {
        kind: TypedExprKind::Borrow(Box::new(local_at(cap_local, span)), true),
        ty: ref_mut_i64.clone(),
        span,
    };
    let out_ref = TypedExpr {
        kind: TypedExprKind::Borrow(Box::new(local_at(out_local, span)), true),
        ty: ref_mut_str.clone(),
        span,
    };
    make_builtin_call(
        Builtin::AccumStringAppend,
        Vec::new(),
        vec![ref_str, ref_mut_i64, ref_mut_str],
        Type::Unit,
        vec![text_ref, cap_ref, out_ref],
        span,
    )
}

fn make_accum_string_fit(cap_local: &Local, out_local: &Local, span: Span) -> TypedExpr {
    let ref_mut_i64 = Type::Reference(Box::new(Type::I64), true);
    let ref_mut_str = Type::Reference(Box::new(Type::String), true);
    let cap_ref = TypedExpr {
        kind: TypedExprKind::Borrow(Box::new(local_at(cap_local, span)), true),
        ty: ref_mut_i64.clone(),
        span,
    };
    let out_ref = TypedExpr {
        kind: TypedExprKind::Borrow(Box::new(local_at(out_local, span)), true),
        ty: ref_mut_str.clone(),
        span,
    };
    make_builtin_call(
        Builtin::AccumStringFit,
        Vec::new(),
        vec![ref_mut_i64, ref_mut_str],
        Type::Unit,
        vec![cap_ref, out_ref],
        span,
    )
}

pub(super) fn is_string_join_fn(callee: &TypedExpr, module: &CheckedModule) -> bool {
    if crate::kg::sites::called_builtin(module, callee) == Some(Builtin::StringJoin) {
        return true;
    }
    let TypedExprKind::Function(FunctionRef::User(id)) = &callee.kind else {
        return false;
    };
    let func = &module.functions[*id];
    if func.parameters.len() != 2 {
        return false;
    }
    let p0 = func.parameters[0].id;
    let p1 = func.parameters[1].id;
    let mut body = &func.body;
    while let TypedExprKind::Block { bindings, result } = &body.kind
        && bindings.is_empty()
    {
        body = result.as_ref();
    }
    let (inner_callee, arg0, arg1) = match &body.kind {
        TypedExprKind::Call(inner, args) if args.len() == 2 => (inner.as_ref(), &args[0], &args[1]),
        TypedExprKind::Call(outer_callee, outer_args)
            if outer_args.len() == 1
                && matches!(
                    &outer_callee.kind,
                    TypedExprKind::Call(_, inner_args) if inner_args.len() == 1
                ) =>
        {
            let TypedExprKind::Call(inner, inner_args) = &outer_callee.kind else {
                unreachable!()
            };
            (inner.as_ref(), &inner_args[0], &outer_args[0])
        }
        _ => return false,
    };
    crate::kg::sites::called_builtin(module, inner_callee) == Some(Builtin::StringJoin)
        && matches!(peel_shared_ref(arg0).kind, TypedExprKind::Local(id) if id == p0)
        && matches!(peel_shared_ref(arg1).kind, TypedExprKind::Local(id) if id == p1)
}

pub(super) fn is_string_concat_fn(callee: &TypedExpr, module: &CheckedModule) -> bool {
    let TypedExprKind::Function(FunctionRef::User(id)) = &callee.kind else {
        return false;
    };
    let func = &module.functions[*id];
    if func.parameters.len() != 1 {
        return false;
    }
    let p0 = func.parameters[0].id;
    let mut empty_locals = BTreeSet::new();
    let mut body = &func.body;
    while let TypedExprKind::Block { bindings, result } = &body.kind {
        for (local, init) in bindings {
            if !local.mutable && matches!(&init.kind, TypedExprKind::String(lit) if lit.is_empty())
            {
                empty_locals.insert(local.id);
            } else {
                return false;
            }
        }
        body = result.as_ref();
    }
    let (inner_callee, arg0, arg1) = match &body.kind {
        TypedExprKind::Call(inner, args) if args.len() == 2 => (inner.as_ref(), &args[0], &args[1]),
        TypedExprKind::Call(outer_callee, outer_args)
            if outer_args.len() == 1
                && matches!(
                    &outer_callee.kind,
                    TypedExprKind::Call(_, inner_args) if inner_args.len() == 1
                ) =>
        {
            let TypedExprKind::Call(inner, inner_args) = &outer_callee.kind else {
                unreachable!()
            };
            (inner.as_ref(), &inner_args[0], &outer_args[0])
        }
        _ => return false,
    };
    let sep_is_empty = match &peel_shared_ref(arg0).kind {
        TypedExprKind::String(lit) => lit.is_empty(),
        TypedExprKind::Local(lid) => empty_locals.contains(lid),
        _ => false,
    };
    is_string_join_fn(inner_callee, module)
        && sep_is_empty
        && matches!(peel_shared_ref(arg1).kind, TypedExprKind::Local(id) if id == p0)
}

fn expr_contains_builtin(expr: &TypedExpr, target: Builtin, module: &CheckedModule) -> bool {
    if let TypedExprKind::Call(callee, _) = &expr.kind
        && crate::kg::sites::called_builtin(module, callee) == Some(target)
    {
        return true;
    }
    expr.children()
        .into_iter()
        .any(|c| expr_contains_builtin(c, target, module))
}

fn is_string_split_call(expr: &TypedExpr, module: &CheckedModule) -> bool {
    let callee = match &expr.kind {
        TypedExprKind::Call(callee, args) if args.len() == 2 => callee.as_ref(),
        TypedExprKind::Call(outer, args) if args.len() == 1 => {
            let TypedExprKind::Call(inner, partial) = &outer.kind else {
                return false;
            };
            if partial.len() != 1 {
                return false;
            }
            inner.as_ref()
        }
        TypedExprKind::Binary(BinaryOp::Pipe, _, rhs) => {
            let TypedExprKind::Call(inner, partial) = &rhs.kind else {
                return false;
            };
            if partial.len() != 1 {
                return false;
            }
            inner.as_ref()
        }
        _ => return false,
    };
    let TypedExprKind::Function(FunctionRef::User(id)) = callee.kind else {
        return false;
    };
    let func = &module.functions[id];
    func.parameters.len() == 2
        && func.signature.result == Type::Array(Box::new(Type::String))
        && expr_contains_builtin(&func.body, Builtin::StringSplitSingle, module)
}

fn collapse_deref_borrow_local(expr: &mut TypedExpr, item_id: usize) {
    debug_assert!(
        expr.try_for_each_child_mut(&mut |child| {
            collapse_deref_borrow_local(child, item_id);
            Ok(())
        })
        .is_ok()
    );
    if let TypedExprKind::Dereference(inner) | TypedExprKind::ReferenceOperand(inner) = &expr.kind
        && let TypedExprKind::Borrow(target, false) = &inner.kind
        && matches!(target.kind, TypedExprKind::Local(id) if id == item_id)
    {
        *expr = (**target).clone();
    }
}

fn inline_trivial_split_item_alias(
    body: &mut TypedExpr,
    item_id: usize,
    mutated: &BTreeSet<usize>,
) {
    collapse_deref_borrow_local(body, item_id);
    let TypedExprKind::Block { bindings, result } = &mut body.kind else {
        return;
    };
    let mut kept = Vec::with_capacity(bindings.len());
    let mut aliases: Vec<(usize, TypedExpr)> = Vec::new();
    for (local, mut init) in std::mem::take(bindings) {
        for (aid, repl) in &aliases {
            substitute_local(&mut init, *aid, repl);
        }
        collapse_deref_borrow_local(&mut init, item_id);
        let is_alias = !local.mutable
            && !mutated.contains(&local.id)
            && matches!(peel_shared_ref(&init).kind, TypedExprKind::Local(id) if id == item_id);
        if is_alias {
            aliases.push((local.id, init));
        } else {
            kept.push((local, init));
        }
    }
    for (aid, repl) in &aliases {
        substitute_local(result, *aid, repl);
    }
    collapse_deref_borrow_local(result, item_id);
    *bindings = kept;
}

fn type_fits_within_string_size(ty: &Type) -> bool {
    matches!(
        ty,
        Type::Unit
            | Type::Bool
            | Type::Char
            | Type::Utf8Char
            | Type::Integer(..)
            | Type::Binary(..)
            | Type::Decimal(..)
            | Type::String
            | Type::Utf8String
            | Type::Reference(..)
            | Type::Array(_)
            | Type::List(_)
    )
}
