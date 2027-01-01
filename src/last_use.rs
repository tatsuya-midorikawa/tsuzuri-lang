//! Bounded backwards liveness on concrete IR, shared by emission and the Copy inventory.
use std::collections::{BTreeMap, BTreeSet};

use crate::check::{
    CheckedFunction, CheckedModule, FunctionRef, PatternStep, Type, TypeContext, TypedExpr,
    TypedExprKind, TypedMatchArm,
};
use crate::diagnostic::Span;
use crate::llvm::call_specialization::{field_root, may_change};
use crate::optimization_report::{self, Budget};
use crate::syntax::BinaryOp;

/// A position of the typed body, the key of the analyses that the emitter asks while it writes.
pub(crate) type SpanKey = (Option<usize>, usize, usize);
type ReadKey = (SpanKey, usize);
/// The most expressions that an analysis of one body visits; a larger body gets no results. The emitter analyses a body
/// with `consuming_calls` and `copies::sites` without it, and the emitter must not give up where `copies::sites` does
/// not: it would copy reads that the inventory lists as moves. So the analysis with `consuming_calls` never counts more
/// visits than the other, and what only it does (`Analysis::lend`) counts none.
pub(crate) const BUDGET: usize = 100_000;

/// PS07 (FP-M08): compact dense mapping from AST local IDs to `0..n` bit positions so liveness
/// sets use flat `Vec<u64>` bitsets instead of `BTreeSet<usize>` allocations on every branch.
struct LocalIndex {
    ids: Vec<usize>,
    flat: Option<(usize, Vec<u32>)>,
}

impl LocalIndex {
    fn from_function(function: &CheckedFunction) -> Self {
        let mut ids: Vec<usize> = function.parameters.iter().map(|p| p.id).collect();
        collect_expr_local_ids(&function.body, &mut ids);
        Self::from_ids(ids)
    }

    fn from_ids(mut ids: Vec<usize>) -> Self {
        ids.sort_unstable();
        ids.dedup();
        let flat = if let (Some(&min_id), Some(&max_id)) = (ids.first(), ids.last())
            && max_id - min_id <= 65_536
        {
            let mut table = vec![u32::MAX; max_id - min_id + 1];
            for (slot, &id) in ids.iter().enumerate() {
                table[id - min_id] = slot as u32;
            }
            Some((min_id, table))
        } else {
            None
        };
        Self { ids, flat }
    }

    #[inline]
    fn slot(&self, id: usize) -> Option<usize> {
        if let Some((min_id, table)) = &self.flat {
            let offset = id.checked_sub(*min_id)?;
            let entry = *table.get(offset)?;
            (entry != u32::MAX).then_some(entry as usize)
        } else {
            self.ids.binary_search(&id).ok()
        }
    }

    #[inline]
    fn word_count(&self) -> usize {
        (self.ids.len() * 2).div_ceil(64)
    }

    #[inline]
    fn empty_live(&self) -> Live {
        Live {
            words: vec![0u64; self.word_count()],
        }
    }

    #[inline]
    fn held_bit(&self, slot: usize) -> usize {
        self.ids.len() + slot
    }
}

fn collect_expr_local_ids(root_expr: &TypedExpr, ids: &mut Vec<usize>) {
    let mut stack = vec![root_expr];
    while let Some(expr) = stack.pop() {
        match &expr.kind {
            TypedExprKind::Local(id) => ids.push(*id),
            TypedExprKind::Block { bindings, .. } => {
                ids.extend(bindings.iter().map(|(l, _)| l.id));
            }
            TypedExprKind::ForEach(fe) => {
                ids.push(fe.owner.id);
                ids.push(fe.local.id);
            }
            TypedExprKind::ForRange(fr) => {
                ids.push(fr.local.id);
            }
            TypedExprKind::Match(m) => {
                ids.push(m.local.id);
                for arm in &m.arms {
                    for alt in &arm.alternatives {
                        ids.extend(alt.bindings.iter().map(|(b, _)| b.id));
                        for step in &alt.steps {
                            if let PatternStep::Bind(local, _) = step {
                                ids.push(local.id);
                            }
                        }
                    }
                }
            }
            TypedExprKind::Lambda(lam) => {
                ids.extend(lam.captures.iter().map(|l| l.id));
                ids.extend(lam.parameters.iter().map(|l| l.id));
            }
            _ => {}
        }
        let _ = expr.try_for_each_child(&mut |child| {
            stack.push(child);
            Ok(())
        });
    }
}

/// Compact bitset over `2 * num_locals` bits: `0..n` tracks live locals and `n..2*n` tracks
/// `held(local)` (a call has read its function value from the local and has not applied it yet).
#[derive(Clone, Debug, PartialEq, Eq)]
struct Live {
    words: Vec<u64>,
}

impl Live {
    #[inline]
    fn set_bit(&mut self, bit: usize) {
        self.words[bit >> 6] |= 1u64 << (bit & 63);
    }

    #[inline]
    fn clear_bit(&mut self, bit: usize) {
        self.words[bit >> 6] &= !(1u64 << (bit & 63));
    }

    #[inline]
    fn test_bit(&self, bit: usize) -> bool {
        (self.words[bit >> 6] >> (bit & 63)) & 1 != 0
    }

    #[inline]
    fn insert(&mut self, id: usize, index: &LocalIndex) {
        if let Some(slot) = index.slot(id) {
            self.set_bit(slot);
        }
    }

    #[inline]
    fn insert_held(&mut self, id: usize, index: &LocalIndex) -> bool {
        let Some(slot) = index.slot(id) else {
            return false;
        };
        let bit = index.held_bit(slot);
        let was_set = self.test_bit(bit);
        self.set_bit(bit);
        !was_set
    }

    #[inline]
    fn remove(&mut self, id: usize, index: &LocalIndex) {
        if let Some(slot) = index.slot(id) {
            self.clear_bit(slot);
        }
    }

    #[inline]
    fn remove_held(&mut self, id: usize, index: &LocalIndex) {
        if let Some(slot) = index.slot(id) {
            self.clear_bit(index.held_bit(slot));
        }
    }

    #[inline]
    fn unread(&self, id: usize, index: &LocalIndex) -> bool {
        match index.slot(id) {
            Some(slot) => !self.test_bit(slot) && !self.test_bit(index.held_bit(slot)),
            None => true,
        }
    }

    #[inline]
    fn union_with(&mut self, other: &Self) {
        for (dst, &src) in self.words.iter_mut().zip(&other.words) {
            *dst |= src;
        }
    }

    #[inline]
    fn is_subset_of(&self, other: &Self) -> bool {
        self.words
            .iter()
            .zip(&other.words)
            .all(|(&a, &b)| (a & !b) == 0)
    }
}

#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct LastUses {
    /// Whether a call consumes the function value that it reads at the last use (PR65).
    consuming_calls: bool,
    /// The locals that a call never consumes: their closures move none of their captures.
    pub(crate) called_in_place: BTreeSet<usize>,
    reads: BTreeSet<ReadKey>,
    borrow_last_uses: BTreeSet<ReadKey>,
    bindings: BTreeSet<SpanKey>,
    /// Pattern bindings of heap-bearing or large `Copy` types that are read-only in their arm
    /// while the scrutinee remains stable, so emission keeps them as in-place views (PR56).
    readonly_views: BTreeSet<usize>,
}

const LARGE_COPY_VIEW_THRESHOLD: usize = 32;

pub(crate) fn key(span: Span) -> SpanKey {
    (span.source, span.start, span.end)
}

impl LastUses {
    /// The last uses in `function`; those of the function values in fields, for the calls that would
    /// consume them, only if `consuming_calls` (PR65).
    pub(crate) fn analyze(
        function: &CheckedFunction,
        module: &CheckedModule,
        consuming_calls: bool,
    ) -> Self {
        Self::with_budget(function, module, consuming_calls, BUDGET).unwrap_or_else(|| {
            optimization_report::budget(module, function, Budget::LastUse, BUDGET, None);
            Self::analyze_partitioned(function, module, consuming_calls, BUDGET)
        })
    }

    /// `None` where the analysis gives up: it needs more than `budget` visits, or the body is nested too deeply.
    pub(in crate::llvm) fn with_budget(
        function: &CheckedFunction,
        module: &CheckedModule,
        consuming_calls: bool,
        budget: usize,
    ) -> Option<Self> {
        let index = LocalIndex::from_function(function);
        let return_live = index.empty_live();
        let mut analysis = Analysis {
            module,
            index: &index,
            consuming_calls,
            applies_locals: false,
            lent: Vec::new(),
            excluded: BTreeSet::new(),
            b3_roots: BTreeMap::new(),
            b3_roots_bits: BTreeMap::new(),
            call_borrowed_roots: BTreeMap::new(),
            inplace_borrow_aliases: BTreeMap::new(),
            loops: Vec::new(),
            return_live,
            recording: true,
            reads: BTreeMap::new(),
            borrow_reads: BTreeMap::new(),
            bindings: BTreeMap::new(),
            tail_candidates: BTreeMap::new(),
            budget,
            exhausted: false,
        };
        if function.owned_captures {
            analysis.excluded.extend(
                function.parameters[..function.capture_count]
                    .iter()
                    .map(|local| local.id),
            );
        }
        if !analysis.classify_borrows(function, &function.body) {
            return None;
        }
        let mut live = index.empty_live();
        analysis.visit(&function.body, &mut live, 0);
        if analysis.exhausted {
            return None;
        }
        Some(finalize_last_uses(
            function,
            module,
            consuming_calls,
            analysis.reads,
            analysis.borrow_reads,
            analysis.bindings,
            analysis.tail_candidates,
        ))
    }

    /// PS07 (FP-M08): partitioned local fallback when whole-function `with_budget` exhausts
    /// `BUDGET` (e.g. a very large function or a function containing a deeply nested loop).
    /// Analyzes independent top-level statements / `match` arms / `if` branches individually with
    /// conservative outer liveness and vetoes spans from any sub-unit that still exceeds `budget`.
    fn analyze_partitioned(
        function: &CheckedFunction,
        module: &CheckedModule,
        consuming_calls: bool,
        unit_budget: usize,
    ) -> Self {
        if expr_has_contract_result(&function.body) {
            return Self::default();
        }
        let index = LocalIndex::from_function(function);
        let mut outer_excluded: BTreeSet<usize> = BTreeSet::new();
        if function.owned_captures {
            outer_excluded.extend(
                function.parameters[..function.capture_count]
                    .iter()
                    .map(|local| local.id),
            );
        }
        collect_conservative_outer_excluded(&function.body, &mut outer_excluded);

        let mut merged_reads: BTreeMap<ReadKey, bool> = BTreeMap::new();
        let mut merged_borrow_reads: BTreeMap<ReadKey, bool> = BTreeMap::new();
        let mut merged_bindings: BTreeMap<SpanKey, bool> = BTreeMap::new();
        let mut merged_tail_candidates: BTreeMap<SpanKey, Option<(usize, Vec<usize>)>> =
            BTreeMap::new();
        let mut vetoed_spans: BTreeSet<SpanKey> = BTreeSet::new();

        let empty_live = index.empty_live();
        partition_and_analyze(
            function,
            module,
            &index,
            &function.body,
            &empty_live,
            &outer_excluded,
            consuming_calls,
            unit_budget,
            0,
            &mut merged_reads,
            &mut merged_borrow_reads,
            &mut merged_bindings,
            &mut merged_tail_candidates,
            &mut vetoed_spans,
        );

        for span in &vetoed_spans {
            merged_reads.retain(|(s, _), _| s != span);
            merged_borrow_reads.retain(|(s, _), _| s != span);
            merged_bindings.remove(span);
            merged_tail_candidates.remove(span);
        }

        finalize_last_uses(
            function,
            module,
            consuming_calls,
            merged_reads,
            merged_borrow_reads,
            merged_bindings,
            merged_tail_candidates,
        )
    }

    /// Whether `expression` reads a local for the last time: all of it, or the function value in a
    /// field of it that a call consumes (`consuming_calls`).
    pub(crate) fn moves_read(&self, expression: &TypedExpr) -> bool {
        field_root(expression).is_some_and(|(local, _)| self.moves_read_at(expression.span, local))
    }

    /// Whether a call of the function value in `callee` consumes it where a read would move it.
    pub(crate) fn consumes(&self, callee: &TypedExpr) -> bool {
        self.consuming_calls
            && !matches!(callee.kind, TypedExprKind::Local(id) if self.called_in_place.contains(&id))
    }

    pub(crate) fn moves_read_at(&self, span: Span, local: usize) -> bool {
        self.reads.contains(&(key(span), local))
    }

    /// PM33: whether a shared borrow of array local `local` at `span` is its last live use.
    pub(crate) fn borrows_last_at(&self, span: Span, local: usize) -> bool {
        self.borrow_last_uses.contains(&(key(span), local))
    }

    pub(crate) fn moves_binding(&self, span: Span) -> bool {
        self.bindings.contains(&key(span))
    }

    pub(crate) fn views_readonly_copy(&self, binding_id: usize) -> bool {
        self.readonly_views.contains(&binding_id)
    }
}

fn finalize_last_uses(
    function: &CheckedFunction,
    module: &CheckedModule,
    consuming_calls: bool,
    reads: BTreeMap<ReadKey, bool>,
    borrow_reads: BTreeMap<ReadKey, bool>,
    bindings_map: BTreeMap<SpanKey, bool>,
    tail_candidates: BTreeMap<SpanKey, Option<(usize, Vec<usize>)>>,
) -> LastUses {
    let mut bindings: BTreeSet<SpanKey> = bindings_map
        .into_iter()
        .filter_map(|(k, last)| last.then_some(k))
        .collect();
    let mut readonly_views = collect_readonly_copy_views(function, module, &bindings);
    for (tail_span, candidate) in tail_candidates {
        let Some((tail_id, siblings)) = candidate else {
            continue;
        };
        if readonly_views.contains(&tail_id) {
            continue;
        }
        bindings.insert(tail_span);
        for sibling_id in siblings {
            readonly_views.remove(&sibling_id);
        }
    }
    LastUses {
        consuming_calls,
        called_in_place: BTreeSet::new(),
        reads: reads
            .into_iter()
            .filter_map(|(k, last)| last.then_some(k))
            .collect(),
        borrow_last_uses: borrow_reads
            .into_iter()
            .filter_map(|(k, last)| last.then_some(k))
            .collect(),
        bindings,
        readonly_views,
    }
}

fn expr_has_contract_result(root_expr: &TypedExpr) -> bool {
    let mut stack = vec![root_expr];
    while let Some(expr) = stack.pop() {
        if let TypedExprKind::Block { bindings, .. } = &expr.kind
            && bindings.iter().any(|(l, _)| {
                l.name == "$contract.result" && l.provenance == crate::syntax::Provenance::Generated
            })
        {
            return true;
        }
        let _ = expr.try_for_each_child(&mut |child| {
            stack.push(child);
            Ok(())
        });
    }
    false
}

fn collect_conservative_outer_excluded(root_expr: &TypedExpr, out: &mut BTreeSet<usize>) {
    let mut stack = vec![root_expr];
    while let Some(expr) = stack.pop() {
        match &expr.kind {
            TypedExprKind::Borrow(inner, _)
            | TypedExprKind::BorrowOperand(inner)
            | TypedExprKind::Slice { value: inner, .. } => {
                if let Some(id) = root(inner) {
                    out.insert(id);
                }
            }
            TypedExprKind::ForEach(fe) => {
                out.extend([fe.owner.id, fe.local.id]);
                if let Some(id) = root(&fe.source) {
                    out.insert(id);
                }
            }
            TypedExprKind::ForRange(fr) => {
                out.insert(fr.local.id);
            }
            TypedExprKind::Lambda(lam) => {
                out.extend(lam.captures.iter().map(|l| l.id));
            }
            _ => {}
        }
        let _ = expr.try_for_each_child(&mut |child| {
            stack.push(child);
            Ok(())
        });
    }
}

fn collect_declared_locals(root_expr: &TypedExpr, out: &mut BTreeSet<usize>) {
    let mut stack = vec![root_expr];
    while let Some(expr) = stack.pop() {
        match &expr.kind {
            TypedExprKind::Block { bindings, .. } => {
                out.extend(bindings.iter().map(|(l, _)| l.id));
            }
            TypedExprKind::ForEach(fe) => {
                out.extend([fe.owner.id, fe.local.id]);
            }
            TypedExprKind::ForRange(fr) => {
                out.insert(fr.local.id);
            }
            TypedExprKind::Match(m) => {
                out.insert(m.local.id);
                for arm in &m.arms {
                    for alt in &arm.alternatives {
                        out.extend(alt.bindings.iter().map(|(b, _)| b.id));
                        for step in &alt.steps {
                            if let PatternStep::Bind(local, _) = step {
                                out.insert(local.id);
                            }
                        }
                    }
                }
            }
            TypedExprKind::Lambda(lam) => {
                out.extend(lam.parameters.iter().map(|l| l.id));
            }
            _ => {}
        }
        let _ = expr.try_for_each_child(&mut |child| {
            stack.push(child);
            Ok(())
        });
    }
}

fn collect_expr_mentions(root_expr: &TypedExpr, index: &LocalIndex, out: &mut Live) {
    let mut stack = vec![root_expr];
    while let Some(expr) = stack.pop() {
        if let TypedExprKind::Local(id) = expr.kind {
            out.insert(id, index);
        }
        let _ = expr.try_for_each_child(&mut |child| {
            stack.push(child);
            Ok(())
        });
    }
}

fn collect_expr_spans(root_expr: &TypedExpr, out: &mut BTreeSet<SpanKey>) {
    let mut stack = vec![root_expr];
    while let Some(expr) = stack.pop() {
        out.insert(key(expr.span));
        if let TypedExprKind::Match(m) = &expr.kind {
            for arm in &m.arms {
                for alt in &arm.alternatives {
                    for (binding, _) in &alt.bindings {
                        out.insert(key(binding.span));
                    }
                }
            }
        }
        let _ = expr.try_for_each_child(&mut |child| {
            stack.push(child);
            Ok(())
        });
    }
}

#[allow(clippy::too_many_arguments)]
fn partition_and_analyze(
    function: &CheckedFunction,
    module: &CheckedModule,
    index: &LocalIndex,
    expr: &TypedExpr,
    live_out: &Live,
    outer_excluded: &BTreeSet<usize>,
    consuming_calls: bool,
    unit_budget: usize,
    partition_depth: usize,
    merged_reads: &mut BTreeMap<ReadKey, bool>,
    merged_borrow_reads: &mut BTreeMap<ReadKey, bool>,
    merged_bindings: &mut BTreeMap<SpanKey, bool>,
    merged_tail_candidates: &mut BTreeMap<SpanKey, Option<(usize, Vec<usize>)>>,
    vetoed_spans: &mut BTreeSet<SpanKey>,
) {
    // At depth > 0, first try analyzing this sub-unit as a whole within `unit_budget`.
    if partition_depth > 0 {
        let mut unit_declared = BTreeSet::new();
        collect_declared_locals(expr, &mut unit_declared);
        let mut analysis = Analysis {
            module,
            index,
            consuming_calls,
            applies_locals: false,
            lent: Vec::new(),
            excluded: outer_excluded
                .iter()
                .copied()
                .filter(|id| !unit_declared.contains(id))
                .collect(),
            b3_roots: BTreeMap::new(),
            b3_roots_bits: BTreeMap::new(),
            call_borrowed_roots: BTreeMap::new(),
            inplace_borrow_aliases: BTreeMap::new(),
            loops: Vec::new(),
            return_live: index.empty_live(),
            recording: true,
            reads: BTreeMap::new(),
            borrow_reads: BTreeMap::new(),
            bindings: BTreeMap::new(),
            tail_candidates: BTreeMap::new(),
            budget: unit_budget,
            exhausted: false,
        };
        if analysis.classify_borrows(function, expr) {
            let mut live = live_out.clone();
            analysis.visit(expr, &mut live, 0);
            if !analysis.exhausted {
                for (k, v) in analysis.reads {
                    merged_reads
                        .entry(k)
                        .and_modify(|old| *old &= v)
                        .or_insert(v);
                }
                for (k, v) in analysis.borrow_reads {
                    merged_borrow_reads
                        .entry(k)
                        .and_modify(|old| *old &= v)
                        .or_insert(v);
                }
                for (k, v) in analysis.bindings {
                    merged_bindings
                        .entry(k)
                        .and_modify(|old| *old &= v)
                        .or_insert(v);
                }
                for (k, v) in analysis.tail_candidates {
                    merged_tail_candidates
                        .entry(k)
                        .and_modify(|slot| {
                            if slot != &v {
                                *slot = None;
                            }
                        })
                        .or_insert(v);
                }
                return;
            }
        }
    }

    if partition_depth >= 3 {
        collect_expr_spans(expr, vetoed_spans);
        return;
    }

    match &expr.kind {
        TypedExprKind::Block { bindings, result } => {
            let mut live_after = live_out.clone();
            partition_and_analyze(
                function,
                module,
                index,
                result,
                &live_after,
                outer_excluded,
                consuming_calls,
                unit_budget,
                partition_depth + 1,
                merged_reads,
                merged_borrow_reads,
                merged_bindings,
                merged_tail_candidates,
                vetoed_spans,
            );
            collect_expr_mentions(result, index, &mut live_after);
            for (local, init) in bindings.iter().rev() {
                live_after.remove(local.id, index);
                partition_and_analyze(
                    function,
                    module,
                    index,
                    init,
                    &live_after,
                    outer_excluded,
                    consuming_calls,
                    unit_budget,
                    partition_depth + 1,
                    merged_reads,
                    merged_borrow_reads,
                    merged_bindings,
                    merged_tail_candidates,
                    vetoed_spans,
                );
                collect_expr_mentions(init, index, &mut live_after);
            }
        }
        TypedExprKind::If {
            condition,
            then_branch,
            else_branch,
        } => {
            partition_and_analyze(
                function,
                module,
                index,
                then_branch,
                live_out,
                outer_excluded,
                consuming_calls,
                unit_budget,
                partition_depth + 1,
                merged_reads,
                merged_borrow_reads,
                merged_bindings,
                merged_tail_candidates,
                vetoed_spans,
            );
            partition_and_analyze(
                function,
                module,
                index,
                else_branch,
                live_out,
                outer_excluded,
                consuming_calls,
                unit_budget,
                partition_depth + 1,
                merged_reads,
                merged_borrow_reads,
                merged_bindings,
                merged_tail_candidates,
                vetoed_spans,
            );
            let mut cond_live = live_out.clone();
            collect_expr_mentions(then_branch, index, &mut cond_live);
            collect_expr_mentions(else_branch, index, &mut cond_live);
            partition_and_analyze(
                function,
                module,
                index,
                condition,
                &cond_live,
                outer_excluded,
                consuming_calls,
                unit_budget,
                partition_depth + 1,
                merged_reads,
                merged_borrow_reads,
                merged_bindings,
                merged_tail_candidates,
                vetoed_spans,
            );
        }
        TypedExprKind::Match(m) => {
            // Conservatively veto pattern bindings of a partitioned match while still analyzing
            // each arm body independently.
            collect_expr_spans(&m.value, vetoed_spans);
            for arm in &m.arms {
                if let Some(guard) = &arm.guard {
                    collect_expr_spans(guard, vetoed_spans);
                }
                for alt in &arm.alternatives {
                    for (binding, proj) in &alt.bindings {
                        vetoed_spans.insert(key(binding.span));
                        collect_expr_spans(proj, vetoed_spans);
                    }
                    for step in &alt.steps {
                        collect_expr_spans(step.expression(), vetoed_spans);
                    }
                }
                let mut arm_excluded = outer_excluded.clone();
                arm_excluded.insert(m.local.id);
                for alt in &arm.alternatives {
                    for (binding, _) in &alt.bindings {
                        arm_excluded.insert(binding.id);
                    }
                }
                partition_and_analyze(
                    function,
                    module,
                    index,
                    &arm.body,
                    live_out,
                    &arm_excluded,
                    consuming_calls,
                    unit_budget,
                    partition_depth + 1,
                    merged_reads,
                    merged_borrow_reads,
                    merged_bindings,
                    merged_tail_candidates,
                    vetoed_spans,
                );
            }
        }
        _ => {
            collect_expr_spans(expr, vetoed_spans);
        }
    }
}

fn root(mut expression: &TypedExpr) -> Option<usize> {
    loop {
        use TypedExprKind::*;
        match &expression.kind {
            Local(id) => return Some(*id),
            Field(value, _) | Index(value, _) | ListTail(value, _) | UnionPayload { value, .. } => {
                expression = value
            }
            _ => return None,
        }
    }
}

fn expr_addr(expression: &TypedExpr) -> usize {
    std::ptr::from_ref(expression).addr()
}

fn has_open_type(ty: &Type, types: &TypeContext<'_>) -> bool {
    let mut seen = BTreeSet::new();
    fn walk<'a>(ty: &'a Type, types: &TypeContext<'a>, seen: &mut BTreeSet<usize>) -> bool {
        match ty {
            Type::Error
            | Type::Variable(_)
            | Type::Infer(_)
            | Type::Partial(_)
            | Type::Application(..) => true,
            Type::Array(inner)
            | Type::ArrayView(inner)
            | Type::List(inner)
            | Type::Vec(inner)
            | Type::Shared(inner, _)
            | Type::Once(inner)
            | Type::FnPtr(inner)
            | Type::Reference(inner, _) => walk(inner, types, seen),
            Type::FixedArray(element, length) => {
                walk(element, types, seen) || walk(length, types, seen)
            }
            Type::FixedPoint(_, scale) => walk(scale, types, seen),
            Type::Tuple(elements) => elements.iter().any(|t| walk(t, types, seen)),
            Type::Function(parameters, result) => {
                parameters.iter().any(|t| walk(t, types, seen)) || walk(result, types, seen)
            }
            Type::Record(id, arguments) => {
                arguments.iter().any(|t| walk(t, types, seen))
                    || (arguments.is_empty()
                        && seen.insert(*id)
                        && types.records[*id]
                            .fields
                            .iter()
                            .any(|(_, ft)| walk(ft, types, seen)))
            }
            Type::Union(id, arguments) => {
                arguments.iter().any(|t| walk(t, types, seen))
                    || (arguments.is_empty()
                        && seen.insert(usize::MAX - *id)
                        && types.unions[*id]
                            .cases
                            .iter()
                            .filter_map(|(_, payload)| payload.as_ref())
                            .any(|pt| walk(pt, types, seen)))
            }
            _ => false,
        }
    }
    walk(ty, types, &mut seen)
}

/// PM10 B1: whether a call result of concrete `ty` may hold a loan.
fn result_holds_loan(ty: &Type, types: &TypeContext<'_>) -> bool {
    has_open_type(ty, types) || crate::ownership::type_holds_loan(ty, types)
}

/// PM10 B1: whether a value of concrete `ty` reaches any place where a borrow could be stored:
/// (i) `ref mut` to a loan-holding type (`without_views` turns `[T..]` into `[T]`),
/// (ii) a function value, `dyn` value, or `Owned.Function`, or
/// (iii) a mutable cell whose contents may hold a loan (`Type::is_mutable_cell`).
fn can_store_loan(ty: &Type, types: &TypeContext<'_>) -> bool {
    if has_open_type(ty, types) {
        return true;
    }
    let plain = crate::ownership::without_views(ty);
    types.reaches(&plain, |part| {
        matches!(part, Type::Function(..) | Type::Dyn(_))
            || part.is_owned_function(types)
            || part.is_mutable_cell(types)
            || matches!(
                part,
                Type::Reference(target, true) if crate::ownership::type_holds_loan(target, types)
            )
    })
}

fn is_direct_non_extern_callee(callee: &TypedExpr, module: &CheckedModule) -> bool {
    match &callee.kind {
        TypedExprKind::Function(FunctionRef::Builtin(_)) | TypedExprKind::Method(..) => true,
        TypedExprKind::Function(FunctionRef::User(id)) | TypedExprKind::GenericFunction(id, _) => {
            !matches!(module.functions[*id].body.kind, TypedExprKind::HostCall(..))
        }
        _ => false,
    }
}

fn is_pure_sort_callee<'a>(mut callee: &'a TypedExpr, module: &'a CheckedModule) -> bool {
    fn forwards_param(mut expr: &TypedExpr, param: &crate::check::Local) -> bool {
        if expr.ty != param.ty {
            return false;
        }
        loop {
            match &expr.kind {
                TypedExprKind::Local(id) => return *id == param.id,
                TypedExprKind::Borrow(inner, _)
                | TypedExprKind::BorrowOperand(inner)
                | TypedExprKind::Dereference(inner)
                | TypedExprKind::ReferenceOperand(inner) => expr = inner,
                _ => return false,
            }
        }
    }
    let mut visited = BTreeSet::new();
    loop {
        match &callee.kind {
            TypedExprKind::Function(FunctionRef::Builtin(instance)) => {
                return matches!(
                    instance.builtin,
                    crate::check::Builtin::ArraySortBy | crate::check::Builtin::ArraySortWith
                );
            }
            TypedExprKind::Function(FunctionRef::User(id)) => {
                if !visited.insert(*id) {
                    return false;
                }
                let Some(function) = module.functions.get(*id) else {
                    return false;
                };
                if function.capture_count != 0
                    || function.parameters.len() != 2
                    || !matches!(function.parameters[1].ty, Type::Reference(..))
                    || function.read_by_default.first().copied().unwrap_or(false)
                {
                    return false;
                }
                let TypedExprKind::Call(inner, args) = &function.body.kind else {
                    return false;
                };
                if args.len() != 2
                    || !forwards_param(&args[0], &function.parameters[0])
                    || !forwards_param(&args[1], &function.parameters[1])
                {
                    return false;
                }
                callee = inner;
            }
            _ => return false,
        }
    }
}

/// PS09 (FP-D17): metadata for a `NewArray(xs.length, Closure(fn_id, [ref xs, ...]))` whose
/// initializer only reads `xs[i]` at the current loop index `i`, enabling in-place buffer reuse
/// when `xs` is a last-used owned array of matching element layout.
pub(in crate::llvm) struct InplaceNewArrayInfo {
    pub(in crate::llvm) src_id: usize,
    pub(in crate::llvm) src_elem: Type,
    pub(in crate::llvm) fn_id: usize,
    pub(in crate::llvm) src_cap_idx: usize,
    /// True when `src_param[idx_param]` occurs once by-value (not borrowed, not inside a nested
    /// loop or lambda), so `old = load A, ptr data[i]` can move directly into the body with 0
    /// element clones.
    pub(in crate::llvm) single_by_value_read: bool,
    /// True when the initializer body is literally `src_param[idx_param]` (identity map).
    pub(in crate::llvm) is_identity: bool,
}

/// Resolves an immutable shared-borrow alias (`let values = ref xs`) to its underlying owned
/// `Type::Array(elem)` local `(xs_id, elem_ty)`, or returns `(id, elem_ty)` directly when `expr`
/// already names an owned array local.
fn resolve_array_src_with_aliases(
    expr: &TypedExpr,
    aliases: &BTreeMap<usize, (usize, Type, usize)>,
) -> Option<(usize, Type, Option<usize>)> {
    let peeled = peel_shared_borrow(expr);
    let TypedExprKind::Local(id) = peeled.kind else {
        return None;
    };
    if let Type::Array(elem) = &peeled.ty {
        return Some((id, elem.as_ref().clone(), None));
    }
    if let Some((root_id, elem_ty, borrow_addr)) = aliases.get(&id) {
        return Some((*root_id, elem_ty.clone(), Some(*borrow_addr)));
    }
    None
}

pub(in crate::llvm) fn new_array_inplace_source_with_aliases(
    length: &TypedExpr,
    initializer: &TypedExpr,
    module: &CheckedModule,
    aliases: &BTreeMap<usize, (usize, Type, usize)>,
) -> Option<(InplaceNewArrayInfo, Option<usize>)> {
    let TypedExprKind::Length(len_target) = &length.kind else {
        return None;
    };
    let (src_id, src_elem, len_alias_addr) = resolve_array_src_with_aliases(len_target, aliases)?;
    let TypedExprKind::Closure(fn_id, caps) = &initializer.kind else {
        return None;
    };
    let mut src_cap_idx: Option<usize> = None;
    let mut cap_alias_addr: Option<usize> = len_alias_addr;
    for (idx, cap) in caps.iter().enumerate() {
        let cap_matches =
            matches!(
                cap.kind,
                TypedExprKind::Local(_)
                    | TypedExprKind::Borrow(_, false)
                    | TypedExprKind::BorrowOperand(_)
            ) && resolve_array_src_with_aliases(cap, aliases).is_some_and(|(rid, _, addr)| {
                if rid == src_id {
                    cap_alias_addr = cap_alias_addr.or(addr);
                    true
                } else {
                    false
                }
            });
        if cap_matches {
            if src_cap_idx.is_some() {
                return None;
            }
            src_cap_idx = Some(idx);
        } else if expr_mentions_id(cap, src_id) {
            return None;
        }
    }
    let src_cap_idx = src_cap_idx?;
    let func = module.functions.get(*fn_id)?;
    if func.capture_count != caps.len() || func.parameters.len() != caps.len() + 1 {
        return None;
    }
    let src_param_id = func.parameters[src_cap_idx].id;
    let idx_param_id = func.parameters[caps.len()].id;
    let mut count = 0usize;
    let mut all_by_value = true;
    if !analyze_inplace_index_reads(
        &func.body,
        src_param_id,
        idx_param_id,
        false,
        false,
        &mut count,
        &mut all_by_value,
    ) {
        return None;
    }
    let is_identity = matches!(
        &func.body.kind,
        TypedExprKind::Index(base, idx)
            if matches!(peel_shared_borrow(base).kind, TypedExprKind::Local(id) if id == src_param_id)
                && matches!(idx.kind, TypedExprKind::Local(id) if id == idx_param_id)
    );
    Some((
        InplaceNewArrayInfo {
            src_id,
            src_elem,
            fn_id: *fn_id,
            src_cap_idx,
            single_by_value_read: count == 1 && all_by_value,
            is_identity,
        },
        cap_alias_addr,
    ))
}

/// PS09 (FP-D17): recognizes a fused exact-size `Vec.with_cap` builder over an owned array
/// `src_id` (`let $n = src.length; ...; let mut b = Vec.with_cap $n; for i in 0 ..< $n do { ...
/// Vec.__push_within(val, b) }; ... Vec.__into_array(b)`) where every read of `src` inside the
/// loop is `src[i]` before the single unconditional push at the end of the loop body.
pub(in crate::llvm) fn match_inplace_vec_builder_in_block(
    bindings: &[(crate::check::Local, TypedExpr)],
    result: &TypedExpr,
    b_idx: usize,
    module: &CheckedModule,
    aliases: &BTreeMap<usize, (usize, Type, usize)>,
) -> Option<(usize, Type, Type, Option<usize>)> {
    let (b_local, b_init) = bindings.get(b_idx)?;
    let Type::Vec(dst_elem) = &b_local.ty else {
        return None;
    };
    let TypedExprKind::Call(callee, args) = &b_init.kind else {
        return None;
    };
    let is_with_cap = match &callee.kind {
        TypedExprKind::Function(FunctionRef::Builtin(inst)) => {
            inst.builtin == crate::check::Builtin::VecWithCapacity
        }
        TypedExprKind::Function(FunctionRef::User(id)) => {
            crate::llvm::call_specialization::builtin_wrapper(&module.functions[*id])
                .is_some_and(|inst| inst.builtin == crate::check::Builtin::VecWithCapacity)
        }
        _ => false,
    };
    let [cap_arg] = args.as_slice() else {
        return None;
    };
    if !is_with_cap {
        return None;
    }
    // Resolve `cap_arg` to `Length(src)` (directly or via an earlier immutable binding `$n = src.length`).
    let len_expr = match &cap_arg.kind {
        TypedExprKind::Local(id) => bindings[..b_idx]
            .iter()
            .rev()
            .find(|(l, _)| l.id == *id && !l.mutable)
            .map(|(_, e)| e)
            .unwrap_or(cap_arg),
        _ => cap_arg,
    };
    let TypedExprKind::Length(len_target) = &len_expr.kind else {
        return None;
    };
    let (src_id, src_elem, alias_addr) = resolve_array_src_with_aliases(len_target, aliases)?;
    // Expect the immediately following binding to be `ForRange(0 ..< cap_arg)` whose body ends
    // with a single unconditional `Vec.__push_within(val, b)`.
    let (_, loop_expr) = bindings.get(b_idx + 1)?;
    let TypedExprKind::ForRange(fr) = &loop_expr.kind else {
        return None;
    };
    if fr.descending
        || !fr.exclusive
        || fr.start_open
        || !matches!(fr.start.kind, TypedExprKind::Int(0))
        || !matches!(fr.step.kind, TypedExprKind::Int(1))
    {
        return None;
    }
    let finish_matches = match (&fr.finish.kind, &cap_arg.kind) {
        (TypedExprKind::Local(a), TypedExprKind::Local(b)) => a == b,
        (TypedExprKind::Length(a), TypedExprKind::Length(b)) => {
            resolve_array_src_with_aliases(a, aliases).map(|(r, _, _)| r) == Some(src_id)
                && resolve_array_src_with_aliases(b, aliases).map(|(r, _, _)| r) == Some(src_id)
        }
        _ => false,
    };
    if !finish_matches {
        return None;
    }
    // Check that `fr.body` ends with a single unconditional `Vec.__push_within(_, ref mut b)`,
    // never mentions `b` elsewhere, and only reads `src_id` (or its alias) at index `fr.local.id`.
    let mut inner = fr.body.as_ref();
    let mut body_pre: Vec<&TypedExpr> = Vec::new();
    while let TypedExprKind::Block {
        bindings: bb,
        result: br,
    } = &inner.kind
    {
        for (_, e) in bb {
            body_pre.push(e);
        }
        inner = br.as_ref();
    }
    let TypedExprKind::Call(p_callee, p_args) = &inner.kind else {
        return None;
    };
    let is_push_within = match &p_callee.kind {
        TypedExprKind::Function(FunctionRef::Builtin(inst)) => {
            inst.builtin == crate::check::Builtin::VecPushWithinStd
        }
        TypedExprKind::Function(FunctionRef::User(id)) => {
            crate::llvm::call_specialization::builtin_wrapper(&module.functions[*id])
                .is_some_and(|inst| inst.builtin == crate::check::Builtin::VecPushWithinStd)
        }
        _ => false,
    };
    let [push_val, push_ref] = p_args.as_slice() else {
        return None;
    };
    if !is_push_within
        || !matches!(&push_ref.kind, TypedExprKind::Borrow(t, true) if matches!(t.kind, TypedExprKind::Local(id) if id == b_local.id))
        || expr_mentions_id(push_val, b_local.id)
        || body_pre.iter().any(|e| expr_mentions_id(e, b_local.id))
    {
        return None;
    }
    // Verify every access to `src_id` (and any alias of `src_id`) inside `body_pre` and `push_val`
    // is strictly `Index(_, Local(fr.local.id))`.
    let mut src_ids = vec![src_id];
    for (&aid, &(rid, _, _)) in aliases {
        if rid == src_id {
            src_ids.push(aid);
        }
    }
    for &sid in &src_ids {
        for e in body_pre.iter().copied().chain(std::iter::once(push_val)) {
            let mut cnt = 0usize;
            let mut bv = true;
            if !analyze_inplace_index_reads(e, sid, fr.local.id, false, false, &mut cnt, &mut bv) {
                return None;
            }
        }
    }
    // Verify `b_local` is consumed by `Vec.__into_array(b_local)` right after the loop (either
    // in `result` or `bindings[b_idx + 2]`) and neither `b_local` nor `src_id` is used after.
    let is_into_array = |e: &TypedExpr| -> bool {
        let TypedExprKind::Call(c, a) = &e.kind else {
            return false;
        };
        let ok_b = match &c.kind {
            TypedExprKind::Function(FunctionRef::Builtin(inst)) => {
                inst.builtin == crate::check::Builtin::VecIntoArray
            }
            TypedExprKind::Function(FunctionRef::User(id)) => {
                crate::llvm::call_specialization::builtin_wrapper(&module.functions[*id])
                    .is_some_and(|inst| inst.builtin == crate::check::Builtin::VecIntoArray)
            }
            _ => false,
        };
        ok_b && matches!(a.as_slice(), [arg] if matches!(arg.kind, TypedExprKind::Local(id) if id == b_local.id))
    };
    let finish_in_result = b_idx + 2 == bindings.len() && is_into_array(result);
    let finish_in_next = !finish_in_result
        && b_idx + 2 < bindings.len()
        && is_into_array(&bindings[b_idx + 2].1)
        && !bindings[b_idx + 3..]
            .iter()
            .any(|(_, e)| expr_mentions_id(e, b_local.id))
        && !expr_mentions_id(result, b_local.id);
    if !finish_in_result && !finish_in_next {
        return None;
    }
    // Also ensure `src_id` (and aliases) are not mentioned in bindings after the loop or `result`.
    if bindings[b_idx + 2..]
        .iter()
        .any(|(_, e)| src_ids.iter().any(|&sid| expr_mentions_id(e, sid)))
        || src_ids.iter().any(|&sid| expr_mentions_id(result, sid))
    {
        return None;
    }
    Some((src_id, src_elem, dst_elem.as_ref().clone(), alias_addr))
}

fn peel_shared_borrow(mut expr: &TypedExpr) -> &TypedExpr {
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

fn expr_mentions_id(expr: &TypedExpr, target: usize) -> bool {
    let mut stack = vec![expr];
    while let Some(node) = stack.pop() {
        if matches!(node.kind, TypedExprKind::Local(id) if id == target) {
            return true;
        }
        let _ = node.try_for_each_child(&mut |child| {
            stack.push(child);
            Ok(())
        });
    }
    false
}

/// Verifies that every occurrence of `src_param_id` inside `body` is strictly `src_param[idx_param]`,
/// counting occurrences and whether the single occurrence is a non-loop by-value read.
fn analyze_inplace_index_reads(
    expr: &TypedExpr,
    src_param_id: usize,
    idx_param_id: usize,
    in_loop_or_lambda: bool,
    under_borrow_or_proj: bool,
    count: &mut usize,
    all_by_value: &mut bool,
) -> bool {
    match &expr.kind {
        TypedExprKind::Local(id) if *id == src_param_id => false,
        TypedExprKind::Index(base, idx) if matches!(peel_shared_borrow(base).kind, TypedExprKind::Local(id) if id == src_param_id) =>
        {
            if !matches!(idx.kind, TypedExprKind::Local(id) if id == idx_param_id) {
                return false;
            }
            *count += 1;
            if in_loop_or_lambda || under_borrow_or_proj {
                *all_by_value = false;
            }
            true
        }
        TypedExprKind::Borrow(inner, _)
        | TypedExprKind::BorrowOperand(inner)
        | TypedExprKind::Field(inner, _)
        | TypedExprKind::Length(inner)
        | TypedExprKind::Slice { value: inner, .. } => {
            if let TypedExprKind::Slice { start, end, .. } = &expr.kind {
                if let Some(s) = start
                    && !analyze_inplace_index_reads(
                        s,
                        src_param_id,
                        idx_param_id,
                        in_loop_or_lambda,
                        false,
                        count,
                        all_by_value,
                    )
                {
                    return false;
                }
                if let Some(e) = end
                    && !analyze_inplace_index_reads(
                        e,
                        src_param_id,
                        idx_param_id,
                        in_loop_or_lambda,
                        false,
                        count,
                        all_by_value,
                    )
                {
                    return false;
                }
            }
            analyze_inplace_index_reads(
                inner,
                src_param_id,
                idx_param_id,
                in_loop_or_lambda,
                true,
                count,
                all_by_value,
            )
        }
        TypedExprKind::ForEach(fe) => {
            analyze_inplace_index_reads(
                &fe.source,
                src_param_id,
                idx_param_id,
                in_loop_or_lambda,
                true,
                count,
                all_by_value,
            ) && analyze_inplace_index_reads(
                &fe.body,
                src_param_id,
                idx_param_id,
                true,
                false,
                count,
                all_by_value,
            )
        }
        TypedExprKind::ForRange(fr) => {
            analyze_inplace_index_reads(
                &fr.start,
                src_param_id,
                idx_param_id,
                in_loop_or_lambda,
                false,
                count,
                all_by_value,
            ) && analyze_inplace_index_reads(
                &fr.step,
                src_param_id,
                idx_param_id,
                in_loop_or_lambda,
                false,
                count,
                all_by_value,
            ) && analyze_inplace_index_reads(
                &fr.finish,
                src_param_id,
                idx_param_id,
                in_loop_or_lambda,
                false,
                count,
                all_by_value,
            ) && analyze_inplace_index_reads(
                &fr.body,
                src_param_id,
                idx_param_id,
                true,
                false,
                count,
                all_by_value,
            )
        }
        TypedExprKind::While { condition, body } => {
            analyze_inplace_index_reads(
                condition,
                src_param_id,
                idx_param_id,
                true,
                false,
                count,
                all_by_value,
            ) && analyze_inplace_index_reads(
                body,
                src_param_id,
                idx_param_id,
                true,
                false,
                count,
                all_by_value,
            )
        }
        TypedExprKind::Lambda(lam) => {
            !lam.captures.iter().any(|c| c.id == src_param_id)
                && !expr_mentions_id(&lam.body, src_param_id)
        }
        TypedExprKind::Closure(_, caps) => caps.iter().all(|c| !expr_mentions_id(c, src_param_id)),
        TypedExprKind::Assign(place, val) => {
            !expr_mentions_id(place, src_param_id)
                && analyze_inplace_index_reads(
                    val,
                    src_param_id,
                    idx_param_id,
                    in_loop_or_lambda,
                    false,
                    count,
                    all_by_value,
                )
        }
        TypedExprKind::If {
            condition,
            then_branch,
            else_branch,
        } => {
            if !analyze_inplace_index_reads(
                condition,
                src_param_id,
                idx_param_id,
                in_loop_or_lambda,
                false,
                count,
                all_by_value,
            ) {
                return false;
            }
            let after_cond = *count;
            let mut then_count = 0usize;
            let mut else_count = 0usize;
            let mut then_bv = true;
            let mut else_bv = true;
            if !analyze_inplace_index_reads(
                then_branch,
                src_param_id,
                idx_param_id,
                in_loop_or_lambda,
                under_borrow_or_proj,
                &mut then_count,
                &mut then_bv,
            ) || !analyze_inplace_index_reads(
                else_branch,
                src_param_id,
                idx_param_id,
                in_loop_or_lambda,
                under_borrow_or_proj,
                &mut else_count,
                &mut else_bv,
            ) {
                return false;
            }
            *count = after_cond + then_count + else_count;
            *all_by_value &= then_bv && else_bv;
            true
        }
        _ => {
            let mut ok = true;
            let _ = expr.try_for_each_child(&mut |child| {
                if ok
                    && !analyze_inplace_index_reads(
                        child,
                        src_param_id,
                        idx_param_id,
                        in_loop_or_lambda,
                        false,
                        count,
                        all_by_value,
                    )
                {
                    ok = false;
                }
                Ok(())
            });
            ok
        }
    }
}

fn is_immut_param_callee(callee: &TypedExpr, immut_params: &BTreeSet<usize>) -> bool {
    let mut expr = callee;
    if let TypedExprKind::BorrowOperand(inner) = &expr.kind {
        expr = inner;
    }
    match &expr.kind {
        TypedExprKind::Local(id) => immut_params.contains(id),
        TypedExprKind::Dereference(inner) => {
            matches!(&inner.kind, TypedExprKind::Local(id) if immut_params.contains(id))
        }
        _ => false,
    }
}

struct LoopContext {
    exit: Live,
    head: Live,
}

struct Analysis<'a> {
    module: &'a CheckedModule,
    index: &'a LocalIndex,
    consuming_calls: bool,
    /// Whether some call applies a function value that a local holds.
    applies_locals: bool,
    /// The locals of which a call around this point may use a part where it is, after this argument. If
    /// a call here took a function out of one, that call would have to copy the part before.
    lent: Vec<usize>,
    excluded: BTreeSet<usize>,
    b3_roots: BTreeMap<usize, BTreeSet<usize>>,
    b3_roots_bits: BTreeMap<usize, Live>,
    call_borrowed_roots: BTreeMap<usize, Live>,
    /// PS09 (FP-D17): immutable `let alias = ref xs` bindings to owned arrays (`alias_id -> (xs_id, elem_ty, borrow_expr_addr)`).
    inplace_borrow_aliases: BTreeMap<usize, (usize, Type, usize)>,
    loops: Vec<LoopContext>,
    return_live: Live,
    recording: bool,
    reads: BTreeMap<ReadKey, bool>,
    borrow_reads: BTreeMap<ReadKey, bool>,
    bindings: BTreeMap<SpanKey, bool>,
    /// Candidate list tail handoffs (PR68): `None` disqualifies the tail span.
    tail_candidates: BTreeMap<SpanKey, Option<(usize, Vec<usize>)>>,
    budget: usize,
    exhausted: bool,
}

impl Analysis<'_> {
    fn spend(&mut self, depth: usize) -> bool {
        if depth > crate::syntax::MAX_NESTING || self.budget == 0 {
            self.exhausted = true;
            return false;
        }
        self.budget -= 1;
        true
    }

    fn mark_live(&self, live: &mut Live, id: usize) {
        live.insert(id, self.index);
        if let Some(roots) = self.b3_roots_bits.get(&id) {
            live.union_with(roots);
        }
    }

    /// Unwraps a chain of `Borrow` / `BorrowOperand` / `Slice` nodes (including the intermediate
    /// `Dereference` inserted by `Checker::reborrow_operand` when coercing `ref mut data` or
    /// `ref mut out[0..]` to `ref mut [T..]`) to its underlying place `root`, returning the root
    /// local and the addresses of every borrow/slice node in the chain.
    fn borrow_chain(&self, mut expression: &TypedExpr) -> Option<(usize, Vec<usize>)> {
        let mut chain = Vec::new();
        loop {
            match &expression.kind {
                TypedExprKind::BorrowOperand(value) if self.lent_union_match(value) => break,
                TypedExprKind::Borrow(value, _)
                | TypedExprKind::BorrowOperand(value)
                | TypedExprKind::Slice { value, .. } => {
                    chain.push(expr_addr(expression));
                    expression = value;
                }
                TypedExprKind::Dereference(inner)
                    if !chain.is_empty()
                        && matches!(
                            inner.kind,
                            TypedExprKind::Borrow(..)
                                | TypedExprKind::BorrowOperand(_)
                                | TypedExprKind::Slice { .. }
                        ) =>
                {
                    expression = inner;
                }
                _ => break,
            }
        }
        if chain.is_empty() {
            return None;
        }
        root(expression).map(|id| (id, chain))
    }

    fn count_local(&mut self, expression: &TypedExpr, target: usize, depth: usize) -> usize {
        let mut count = 0;
        let mut pending = vec![(expression, depth)];
        while let Some((expr, d)) = pending.pop() {
            if !self.spend(d) {
                return usize::MAX;
            }
            if matches!(expr.kind, TypedExprKind::Local(id) if id == target) {
                count += 1;
            }
            let _ = expr.try_for_each_child(&mut |child| {
                pending.push((child, d + 1));
                Ok(())
            });
        }
        count
    }

    /// PM10 Phase 2: classifies every borrow in `root_expr` under rules B1–B4 (within budget B5).
    fn classify_borrows(&mut self, function: &CheckedFunction, root_expr: &TypedExpr) -> bool {
        let types = self.module.types();
        let immut_params: BTreeSet<usize> = if function.capture_count == 0 {
            function.parameters[function.capture_count..]
                .iter()
                .filter(|p| !p.mutable)
                .map(|p| p.id)
                .collect()
        } else {
            BTreeSet::new()
        };
        let own_loan_params: BTreeSet<usize> = function
            .parameters
            .iter()
            .filter(|p| result_holds_loan(&p.ty, &types))
            .map(|p| p.id)
            .collect();

        let mut assigned = BTreeSet::new();
        let mut total_uses: BTreeMap<usize, usize> = BTreeMap::new();
        let mut all_borrows: Vec<(&TypedExpr, usize)> = Vec::new();
        let mut calls: Vec<(&TypedExpr, usize)> = Vec::new();
        let mut new_arrays: Vec<&TypedExpr> = Vec::new();
        let mut blocks: Vec<&TypedExpr> = Vec::new();
        let mut b3_bindings: Vec<(usize, &Type, &TypedExpr, usize)> = Vec::new();
        let mut raw_borrow_aliases: Vec<(usize, usize, Type, usize)> = Vec::new();

        let mut pending = vec![(root_expr, 0usize)];
        while let Some((expression, depth)) = pending.pop() {
            if !self.spend(depth) {
                return false;
            }
            use TypedExprKind::*;
            match &expression.kind {
                Local(id) => {
                    *total_uses.entry(*id).or_default() += 1;
                }
                Assign(place, _) => {
                    if let Some(id) = root(place) {
                        assigned.insert(id);
                    }
                }
                Borrow(..) | BorrowOperand(_) | Slice { .. } => {
                    if let Some((id, _)) = self.borrow_chain(expression) {
                        all_borrows.push((expression, id));
                    }
                }
                Call(callee, _) => {
                    self.applies_locals |= root(callee).is_some();
                    calls.push((expression, depth));
                }
                Binary(BinaryOp::Pipe, _, callee) => {
                    self.applies_locals |= root(callee).is_some();
                    calls.push((expression, depth));
                }
                NewArray(..) => {
                    new_arrays.push(expression);
                }
                Block { bindings, .. } => {
                    blocks.push(expression);
                    for (local, init) in bindings {
                        if matches!(init.kind, Call(..)) {
                            b3_bindings.push((local.id, &local.ty, init, depth + 1));
                        } else if !local.mutable
                            && let Some((r_id, chain)) = self.borrow_chain(init)
                            && chain.len() == 1
                            && matches!(
                                init.kind,
                                TypedExprKind::Borrow(ref inner, false)
                                    | TypedExprKind::BorrowOperand(ref inner)
                                    if matches!(inner.kind, TypedExprKind::Local(_))
                                        && matches!(inner.ty, Type::Array(_))
                            )
                            && let Type::Array(elem) = &peel_shared_borrow(init).ty
                        {
                            raw_borrow_aliases.push((
                                local.id,
                                r_id,
                                elem.as_ref().clone(),
                                chain[0],
                            ));
                        }
                    }
                }
                ForEach(fe) => {
                    self.excluded.extend([fe.owner.id, fe.local.id]);
                    if let Some(id) = root(&fe.source) {
                        self.excluded.insert(id);
                    }
                }
                ForRange(fr) => {
                    self.excluded.insert(fr.local.id);
                }
                Match(m) => {
                    self.excluded.insert(m.local.id);
                    for arm in &m.arms {
                        for alternative in &arm.alternatives {
                            for (binding, _) in &alternative.bindings {
                                if arm.views(binding, &types) {
                                    self.excluded.insert(binding.id);
                                }
                            }
                            for step in &alternative.steps {
                                if let PatternStep::Bind(local, _) = step {
                                    self.excluded.insert(local.id);
                                }
                            }
                        }
                    }
                }
                Lambda(lam) => {
                    self.excluded
                        .extend(lam.captures.iter().map(|local| local.id));
                }
                _ => {}
            }
            let _ = expression.try_for_each_child(&mut |child| {
                pending.push((child, depth + 1));
                Ok(())
            });
        }

        // B1: direct borrow arguments of calls whose result holds no loan and whose other arguments
        // and callee cannot store a loan.
        let mut approved_borrows = BTreeSet::new();
        let mut b1_sole_uses: BTreeMap<usize, usize> = BTreeMap::new();
        let mut call_b1_args: BTreeMap<usize, Vec<usize>> = BTreeMap::new();

        for &(call_expr, depth) in &calls {
            let (arguments, direct_ok, param_ok, is_sort_call) = match &call_expr.kind {
                TypedExprKind::Call(callee, arguments) => {
                    let direct_ok = is_direct_non_extern_callee(callee, self.module);
                    let param_ok = !direct_ok && is_immut_param_callee(callee, &immut_params);
                    let is_sort = (arguments.len() == 2
                        && is_pure_sort_callee(callee, self.module))
                        || (arguments.len() == 1
                            && matches!(&callee.kind, TypedExprKind::Call(inner, partial) if partial.len() == 1 && is_pure_sort_callee(inner, self.module)));
                    (
                        arguments.iter().collect::<Vec<_>>(),
                        direct_ok,
                        param_ok,
                        is_sort,
                    )
                }
                TypedExprKind::Binary(BinaryOp::Pipe, argument, callee) => {
                    if let TypedExprKind::Call(inner, partial) = &callee.kind {
                        let is_sort = partial.len() == 1 && is_pure_sort_callee(inner, self.module);
                        let Some(sat) = crate::llvm::call_specialization::as_saturated_direct_call(
                            call_expr,
                            self.module,
                        ) else {
                            continue;
                        };
                        let direct_ok = !matches!(
                            self.module.functions[sat.function].body.kind,
                            TypedExprKind::HostCall(..)
                        );
                        (sat.arguments, direct_ok, false, is_sort)
                    } else {
                        if let TypedExprKind::Function(FunctionRef::User(id)) = callee.kind
                            && self.module.functions[id].parameters.len() != 1
                        {
                            continue;
                        }
                        let direct_ok = is_direct_non_extern_callee(callee, self.module);
                        let param_ok = !direct_ok && is_immut_param_callee(callee, &immut_params);
                        (vec![argument.as_ref()], direct_ok, param_ok, false)
                    }
                }
                _ => continue,
            };
            if result_holds_loan(&call_expr.ty, &types) {
                continue;
            }
            if !direct_ok && !param_ok {
                continue;
            }
            let can_store: Vec<bool> = arguments
                .iter()
                .map(|arg| can_store_loan(&arg.ty, &types))
                .collect();
            let store_count = can_store.iter().filter(|&&s| s).count();
            for (idx, arg) in arguments.iter().enumerate() {
                let Some((r_id, chain)) = self.borrow_chain(arg) else {
                    continue;
                };
                if param_ok && own_loan_params.contains(&r_id) {
                    continue;
                }
                // PM33: a synchronous sort builtin (`Array.__sort_with` / `Array.__sort_with_value`
                // and its 2-arg wrapper `Array.sort_with`) never lets its comparator store a loan
                // of the input array, so the array borrow is B1-safe.
                let sort_array_arg = is_sort_call && idx + 1 == arguments.len();
                let others_can_store = !sort_array_arg && store_count > usize::from(can_store[idx]);
                if others_can_store {
                    continue;
                }
                approved_borrows.extend(chain);
                call_b1_args
                    .entry(expr_addr(call_expr))
                    .or_default()
                    .push(r_id);
                let occ = self.count_local(arg, r_id, depth + 1);
                if self.exhausted {
                    return false;
                }
                if occ == 1 {
                    *b1_sole_uses.entry(r_id).or_default() += 1;
                }
            }
        }

        // PS09 (FP-D17): collect immutable `let values = ref xs` borrow aliases whose root is
        // never assigned, then approve synchronous `NewArray` and fused exact-size `Vec.with_cap`
        // builders that only read `xs[i]` at the current index.
        let mut alias_map: BTreeMap<usize, (usize, Type, usize)> = BTreeMap::new();
        for (alias_id, root_id, elem_ty, borrow_addr) in raw_borrow_aliases {
            if !assigned.contains(&alias_id) && !assigned.contains(&root_id) {
                alias_map.insert(alias_id, (root_id, elem_ty, borrow_addr));
            }
        }
        for na_expr in new_arrays {
            if result_holds_loan(&na_expr.ty, &types) {
                continue;
            }
            let TypedExprKind::NewArray(length, initializer) = &na_expr.kind else {
                continue;
            };
            let Some((info, alias_addr)) =
                new_array_inplace_source_with_aliases(length, initializer, self.module, &alias_map)
            else {
                continue;
            };
            if let Some(addr) = alias_addr {
                // Only approve the alias borrow when the alias is ONLY used inside this `NewArray`
                // (`length` and `caps[src_cap_idx]`, total 2 mentions).
                let alias_id = match &length.kind {
                    TypedExprKind::Length(t) => match peel_shared_borrow(t).kind {
                        TypedExprKind::Local(id) if alias_map.contains_key(&id) => Some(id),
                        _ => None,
                    },
                    _ => None,
                };
                if let Some(aid) = alias_id
                    && total_uses.get(&aid).copied().unwrap_or(0) <= 2
                {
                    approved_borrows.insert(addr);
                    call_b1_args
                        .entry(expr_addr(na_expr))
                        .or_default()
                        .push(info.src_id);
                }
            }
            if let TypedExprKind::Length(len_target) = &length.kind
                && let Some((r_id, len_chain)) = self.borrow_chain(len_target)
                && r_id == info.src_id
            {
                approved_borrows.extend(len_chain);
            }
            if let TypedExprKind::Closure(_, caps) = &initializer.kind
                && let Some((r_id, cap_chain)) = self.borrow_chain(&caps[info.src_cap_idx])
                && r_id == info.src_id
            {
                approved_borrows.extend(cap_chain);
                call_b1_args
                    .entry(expr_addr(na_expr))
                    .or_default()
                    .push(r_id);
            }
        }
        for block_expr in blocks {
            let TypedExprKind::Block { bindings, result } = &block_expr.kind else {
                continue;
            };
            for b_idx in 0..bindings.len() {
                if let Some((src_id, _, _, alias_addr)) = match_inplace_vec_builder_in_block(
                    bindings,
                    result,
                    b_idx,
                    self.module,
                    &alias_map,
                ) {
                    if let Some(addr) = alias_addr {
                        approved_borrows.insert(addr);
                    }
                    // Approve any direct shared borrow of `src_id` inside `$n = src.length` or
                    // the `ForRange` loop body.
                    for (_, e) in &bindings[..=b_idx + 1] {
                        if let Some((r_id, chain)) = self.borrow_chain(e)
                            && r_id == src_id
                        {
                            approved_borrows.extend(chain);
                        }
                        if let TypedExprKind::Length(inner) = &e.kind
                            && let Some((r_id, chain)) = self.borrow_chain(inner)
                            && r_id == src_id
                        {
                            approved_borrows.extend(chain);
                        }
                    }
                    call_b1_args
                        .entry(expr_addr(&bindings[b_idx].1))
                        .or_default()
                        .push(src_id);
                }
            }
        }
        self.inplace_borrow_aliases = alias_map;

        // B3: `let L = call(...)` where `call` returns a loan-carrying value, has no other
        // loan-storing argument/callee, `L` is never reassigned and has no user `Drop`, and every
        // occurrence of `L` in the function is a sole-root borrow in a B1 (or outer B3) call.
        // Walk in reverse order so inner/later window bindings validate before outer/earlier ones.
        for &(local_id, local_ty, init_expr, depth) in b3_bindings.iter().rev() {
            if assigned.contains(&local_id) || has_open_type(local_ty, &types) {
                continue;
            }
            let plain_local = crate::ownership::without_views(local_ty);
            if types.reaches(&plain_local, |part| part.has_user_drop(&types)) {
                continue;
            }
            let uses = total_uses.get(&local_id).copied().unwrap_or(0);
            let approved = b1_sole_uses.get(&local_id).copied().unwrap_or(0);
            if uses != approved {
                continue;
            }
            let TypedExprKind::Call(callee, arguments) = &init_expr.kind else {
                continue;
            };
            if !result_holds_loan(&init_expr.ty, &types) {
                continue;
            }
            let direct_ok = is_direct_non_extern_callee(callee, self.module);
            let param_ok = !direct_ok && is_immut_param_callee(callee, &immut_params);
            if !direct_ok && !param_ok {
                continue;
            }
            // If `L` is used in any `param_ok` B1 call, ensure none of the roots borrowed here
            // come from `own_loan_params`.
            let can_store: Vec<bool> = arguments
                .iter()
                .map(|arg| can_store_loan(&arg.ty, &types))
                .collect();
            let store_count = can_store.iter().filter(|&&s| s).count();
            let mut candidate_args: Vec<(&TypedExpr, usize, Vec<usize>)> = Vec::new();
            let mut all_borrow_args_ok = true;
            for (idx, arg) in arguments.iter().enumerate() {
                if let Some((r_id, chain)) = self.borrow_chain(arg) {
                    if own_loan_params.contains(&r_id) || store_count > usize::from(can_store[idx])
                    {
                        all_borrow_args_ok = false;
                        break;
                    }
                    candidate_args.push((arg, r_id, chain));
                } else if can_store[idx] {
                    all_borrow_args_ok = false;
                    break;
                }
            }
            if !all_borrow_args_ok || candidate_args.is_empty() {
                continue;
            }
            let mut roots_set = BTreeSet::new();
            for (arg, r_id, chain) in &candidate_args {
                approved_borrows.extend(chain.iter().copied());
                roots_set.insert(*r_id);
                let occ = self.count_local(arg, *r_id, depth + 1);
                if self.exhausted {
                    return false;
                }
                if occ == 1 {
                    *b1_sole_uses.entry(*r_id).or_default() += 1;
                }
            }
            call_b1_args
                .entry(expr_addr(init_expr))
                .or_default()
                .extend(roots_set.iter().copied());
            self.b3_roots.insert(local_id, roots_set);
        }

        // Transitively close `b3_roots` (for chained windows `L2` borrowing `L1` borrowing `data`).
        let b3_keys: Vec<usize> = self.b3_roots.keys().copied().collect();
        loop {
            let mut changed = false;
            for &k in &b3_keys {
                let current: Vec<usize> = self.b3_roots[&k].iter().copied().collect();
                let mut extra: BTreeSet<usize> = BTreeSet::new();
                for r in current {
                    if let Some(sub) = self.b3_roots.get(&r) {
                        extra.extend(sub);
                    }
                }
                let entry = self.b3_roots.get_mut(&k).unwrap();
                let before = entry.len();
                entry.extend(extra);
                if entry.len() != before {
                    changed = true;
                }
            }
            if !changed {
                break;
            }
        }
        for (&local_id, roots) in &self.b3_roots {
            let mut bits = self.index.empty_live();
            for &r_id in roots {
                bits.insert(r_id, self.index);
            }
            self.b3_roots_bits.insert(local_id, bits);
        }

        // B4: any borrow expression not approved by B1 or B3 excludes its root (and transitive B3
        // backing roots) across the whole function.
        for (borrow_expr, r_id) in all_borrows {
            if !approved_borrows.contains(&expr_addr(borrow_expr)) {
                self.excluded.insert(r_id);
                if let Some(backing) = self.b3_roots.get(&r_id) {
                    self.excluded.extend(backing);
                }
            }
        }

        // B2: record the roots (and transitive B3 backing roots) live at each call execution point.
        for (call_addr, raw_roots) in call_b1_args {
            let mut expanded = self.index.empty_live();
            for r_id in raw_roots {
                expanded.insert(r_id, self.index);
                if let Some(backing) = self.b3_roots_bits.get(&r_id) {
                    expanded.union_with(backing);
                }
            }
            self.call_borrowed_roots.insert(call_addr, expanded);
        }
        true
    }

    fn record(&mut self, expression: &TypedExpr, id: usize, last: bool) {
        let types = self.module.types();
        if self.recording && expression.ty.is_copy(&types) && expression.ty.needs_drop(&types) {
            let last = last && !self.excluded.contains(&id);
            self.reads
                .entry((key(expression.span), id))
                .and_modify(|old| *old &= last)
                .or_insert(last);
        }
    }

    /// PM33: records whether a shared borrow of an array local passed as the final argument of a
    /// call or pipe is its last live use (checked against `live` *before* `call_borrowed_roots`
    /// adds this call's own borrowed roots, and ensuring no sibling argument or callee uses `id`
    /// directly or via a transitive B3 borrow).
    fn record_borrow_last_use(&mut self, argument: &TypedExpr, live: &Live, others: &[&TypedExpr]) {
        if !self.recording {
            return;
        }
        let inner = match &argument.kind {
            TypedExprKind::Borrow(inner, false) | TypedExprKind::BorrowOperand(inner)
                if matches!(inner.ty, Type::Array(_) | Type::List(_)) =>
            {
                inner
            }
            _ => return,
        };
        let TypedExprKind::Local(id) = inner.kind else {
            return;
        };
        let used_in_others = others.iter().any(|expr| {
            let mut stack = vec![*expr];
            while let Some(node) = stack.pop() {
                if let TypedExprKind::Local(other_id) = node.kind
                    && (other_id == id
                        || self
                            .b3_roots
                            .get(&other_id)
                            .is_some_and(|roots| roots.contains(&id)))
                {
                    return true;
                }
                let _ = node.try_for_each_child(&mut |child| {
                    stack.push(child);
                    Ok(())
                });
            }
            false
        });
        let last = live.unread(id, self.index)
            && !self.lent.contains(&id)
            && !self.excluded.contains(&id)
            && !used_in_others;
        self.borrow_reads
            .entry((key(inner.span), id))
            .and_modify(|old| *old &= last)
            .or_insert(last);
    }

    /// Whether `operand`, lent to a call, is a `match`, an `if` or a block whose value is an
    /// anonymous union: one of its branches is the value, such as a widening (review round 3).
    fn lent_union_match(&self, operand: &TypedExpr) -> bool {
        matches!(
            operand.kind,
            TypedExprKind::Match(..) | TypedExprKind::If { .. } | TypedExprKind::Block { .. }
        ) && matches!(&operand.ty, Type::Union(id, _) if self.module.unions[*id].is_anonymous())
    }

    fn opaque(&mut self, expression: &TypedExpr, live: &mut Live, depth: usize) {
        let mut pending = vec![(expression, depth)];
        while let Some((expression, depth)) = pending.pop() {
            if !self.spend(depth) {
                return;
            }
            match expression.kind {
                TypedExprKind::Local(id) => {
                    self.record(expression, id, false);
                    self.mark_live(live, id);
                }
                // Like an opaque read of a local, this vetoes a last use at the same position.
                TypedExprKind::Field(..)
                    if self.consuming_calls && matches!(expression.ty, Type::Function(..)) =>
                {
                    if let Some((id, _)) = field_root(expression) {
                        self.record(expression, id, false);
                    }
                }
                TypedExprKind::Break | TypedExprKind::Continue => {
                    if let Some(context) = self.loops.last() {
                        live.union_with(&context.exit);
                        live.union_with(&context.head);
                    }
                }
                TypedExprKind::Return(_) => {
                    live.union_with(&self.return_live);
                }
                _ => {}
            }
            // An opaque match must veto colliding binding spans too.
            if self.recording
                && let TypedExprKind::Match(m) = &expression.kind
            {
                for arm in &m.arms {
                    for alternative in &arm.alternatives {
                        for (binding, _) in &alternative.bindings {
                            self.bindings.insert(key(binding.span), false);
                        }
                    }
                }
            }
            let _ = expression.try_for_each_child(&mut |child| {
                pending.push((child, depth + 1));
                Ok(())
            });
        }
    }

    /// Visits the function that a call applies. A field of a local is read there for the last time if
    /// nothing reads the local again.
    fn callee(&mut self, callee: &TypedExpr, live: &mut Live, depth: usize) {
        if self.consuming_calls
            && let Some((id, _)) = field_root(callee)
        {
            self.record(
                callee,
                id,
                live.unread(id, self.index) && !self.lent.contains(&id),
            );
            match &callee.kind {
                TypedExprKind::Field(record, _) => self.opaque(record, live, depth),
                _ => self.mark_live(live, id),
            }
        } else {
            self.visit(callee, live, depth);
        }
    }

    /// Adds to `lent` what a call of `callee` may use where it is for each of its `arguments` but the last, which no
    /// argument follows. The result is the length of `lent` after each of them, so that an argument finds lent what
    /// the ones before it lend. Only the emitter lends (`consuming_calls`), so this spends none of the budget
    /// (`BUDGET`): the emitter must not give up where `copies::sites` does not.
    fn lend(&mut self, callee: &TypedExpr, arguments: &[TypedExpr]) -> Vec<usize> {
        let mut lent_after = Vec::new();
        if let Some((_, earlier)) = arguments.split_last()
            && self.consuming_calls
            && self.applies_locals
        {
            let builtin = crate::kg::sites::called_builtin(self.module, callee).is_some();
            for argument in earlier {
                let callback = builtin && matches!(argument.ty, Type::Function(..));
                self.lend_roots(argument, callback);
                lent_after.push(self.lent.len());
            }
        }
        lent_after
    }

    /// Adds to `lent` the roots of what the closures in `argument` capture and, if `argument` is the function value
    /// that a builtin calls (`callback`), the root of `argument` itself.
    fn lend_roots(&mut self, argument: &TypedExpr, callback: bool) {
        use TypedExprKind::*;
        let mut pending = vec![(argument, callback)];
        while let Some((expression, lent)) = pending.pop() {
            match &expression.kind {
                Closure(_, captures) => {
                    pending.extend(captures.iter().map(|capture| (capture, true)));
                }
                Record(fields) => pending.extend(fields.iter().map(|(_, value)| (value, false))),
                // A partial application captures its arguments. A function that makes a record passes
                // closures on.
                Call(function, arguments) => {
                    if let Function(FunctionRef::User(id)) = function.kind {
                        let partial = arguments.len() < self.module.functions[id].parameters.len();
                        pending.extend(arguments.iter().map(|argument| (argument, partial)));
                    }
                }
                _ if lent => self.lent.extend(root(expression)),
                _ => {}
            }
        }
    }

    fn visit(&mut self, expression: &TypedExpr, live: &mut Live, depth: usize) {
        if !self.spend(depth) {
            return;
        }
        use TypedExprKind::*;
        match &expression.kind {
            Int(_)
            | Float(_)
            | String(_)
            | ByteString(_)
            | Bool(_)
            | Unit
            | Function(_)
            | Static(_)
            | Error
            | Construct { payload: None, .. } => {}
            Local(id) => {
                self.record(expression, *id, live.unread(*id, self.index));
                self.mark_live(live, *id);
            }
            Unary(_, value)
            | Cast(value)
            | SaturatingIndex(value)
            | FromEnd { offset: value, .. }
            | Checked(value)
            | Construct {
                payload: Some(value),
                ..
            } => self.visit(value, live, depth + 1),
            // These read storage rather than consuming its root. Never mark the root as a move.
            Field(..)
            | Length(_)
            | StringLength(_)
            | UnionTag(_)
            | UnionPayload { .. }
            | ListTail(..)
            | Dereference(_)
            | ReferenceOperand(_)
            | Index(..) => self.opaque(expression, live, depth),
            Binary(BinaryOp::And | BinaryOp::Or, a, b) => {
                let mut conditional = live.clone();
                self.visit(b, &mut conditional, depth + 1);
                live.union_with(&conditional);
                self.visit(a, live, depth + 1);
            }
            Binary(BinaryOp::Pipe, argument, callee) => {
                self.record_borrow_last_use(argument, live, &[callee]);
                if let Some(roots) = self.call_borrowed_roots.get(&expr_addr(expression)) {
                    live.union_with(roots);
                }
                let outer = self.lent.len();
                if self.consuming_calls && self.applies_locals {
                    let callback = crate::kg::sites::called_builtin(self.module, callee).is_some()
                        && matches!(argument.ty, Type::Function(..));
                    self.lend_roots(argument, callback);
                }
                self.callee(callee, live, depth + 1);
                self.lent.truncate(outer);
                self.visit(argument, live, depth + 1);
            }
            // A25: the temporary that a read parameter borrows is evaluated as a value before
            // the call (`operand_borrow`). When it is a `match` that makes an anonymous union,
            // as a widening is (`Checker::retag`), or an `if` or a block whose branch is one,
            // it is read as any other value, so an owned payload moves into the wider value.
            // Every other lent operand stays opaque, which keeps the reads of programs without
            // anonymous unions as they were.
            BorrowOperand(value) if self.lent_union_match(value) => {
                self.visit(value, live, depth + 1)
            }
            Borrow(value, false) if !value.is_place() && self.lent_union_match(value) => {
                self.visit(value, live, depth + 1)
            }
            Binary(_, a, b) => {
                self.visit(b, live, depth + 1);
                self.visit(a, live, depth + 1);
            }
            Call(callee, arguments) => {
                if let Some(last_arg) = arguments.last() {
                    let mut others: Vec<&TypedExpr> = Vec::with_capacity(arguments.len());
                    others.push(callee);
                    others.extend(arguments[..arguments.len() - 1].iter());
                    self.record_borrow_last_use(last_arg, live, &others);
                }
                if let Some(roots) = self.call_borrowed_roots.get(&expr_addr(expression)) {
                    live.union_with(roots);
                }
                let outer = self.lent.len();
                let lent_after = self.lend(callee, arguments);
                for (index, argument) in arguments.iter().enumerate().skip(1).rev() {
                    // The arguments before this one lend, the ones after it do not.
                    let lent = lent_after.get(index - 1).copied().unwrap_or(outer);
                    self.lent.truncate(lent);
                    self.visit(argument, live, depth + 1);
                }
                self.lent.truncate(outer);
                if let Some(first) = arguments.first() {
                    // The call applies its function after this argument. Where an argument may change what
                    // holds the function, the call works on a copy (`FunctionEmitter::borrows_callee`).
                    let function = root(callee).filter(|_| {
                        !arguments
                            .iter()
                            .any(|argument| may_change(callee, argument, self.module))
                    });
                    let entered =
                        function.is_some_and(|function| live.insert_held(function, self.index));
                    self.visit(first, live, depth + 1);
                    if entered && let Some(function) = function {
                        live.remove_held(function, self.index);
                    }
                }
                self.callee(callee, live, depth + 1);
            }
            Record(fields) => {
                for (_, value) in fields.iter().rev() {
                    self.visit(value, live, depth + 1);
                }
            }
            Tuple(values) | Array(values) | List(values) | Closure(_, values) => {
                for value in values.iter().rev() {
                    self.visit(value, live, depth + 1);
                }
            }
            Assign(place, value) => {
                if let Local(id) = place.kind {
                    live.remove(id, self.index);
                } else {
                    self.opaque(place, live, depth + 1);
                }
                self.visit(value, live, depth + 1);
            }
            Block { bindings, result } => {
                self.visit(result, live, depth + 1);
                let mut prev_live: Option<Live> = None;
                for (b_idx, (local, value)) in bindings.iter().enumerate().rev() {
                    live.remove(local.id, self.index);
                    if self.recording
                        && let Some((src_id, _, _, _)) = match_inplace_vec_builder_in_block(
                            bindings,
                            result,
                            b_idx,
                            self.module,
                            &self.inplace_borrow_aliases,
                        )
                    {
                        let after_loop = prev_live.as_ref().unwrap_or(live);
                        let last = after_loop.unread(src_id, self.index)
                            && !self.lent.contains(&src_id)
                            && !self.excluded.contains(&src_id);
                        self.borrow_reads
                            .entry((key(value.span), src_id))
                            .and_modify(|old| *old &= last)
                            .or_insert(last);
                    }
                    // Save liveness right before visiting a `ForRange` loop so the preceding
                    // `Vec.with_cap` binding can check whether `src_id` is dead after the loop.
                    prev_live =
                        matches!(value.kind, TypedExprKind::ForRange(_)).then(|| live.clone());
                    if local.name == "$contract.result"
                        && local.provenance == crate::syntax::Provenance::Generated
                    {
                        let saved = std::mem::replace(&mut self.return_live, live.clone());
                        self.visit(value, live, depth + 1);
                        self.return_live = saved;
                    } else {
                        self.visit(value, live, depth + 1);
                    }
                }
            }
            If {
                condition,
                then_branch,
                else_branch,
            } => {
                let mut other = live.clone();
                self.visit(then_branch, live, depth + 1);
                self.visit(else_branch, &mut other, depth + 1);
                live.union_with(&other);
                self.visit(condition, live, depth + 1);
            }
            While { condition, body } => {
                self.loop_expression(Some(condition), body, &[], live, depth)
            }
            ForRange(fr) => {
                self.loop_expression(None, &fr.body, &[fr.local.id], live, depth);
                for value in [&fr.finish, &fr.step, &fr.start] {
                    self.visit(value, live, depth + 1);
                }
            }
            ForEach(fe) => {
                self.loop_expression(None, &fe.body, &[fe.owner.id, fe.local.id], live, depth);
                self.opaque(&fe.source, live, depth + 1);
            }
            Break | Continue => {
                if let Some(context) = self.loops.last() {
                    *live = if matches!(expression.kind, Break) {
                        &context.exit
                    } else {
                        &context.head
                    }
                    .clone();
                }
            }
            Return(value) => {
                *live = self.return_live.clone();
                self.visit(value, live, depth + 1);
            }
            Match(m) => {
                let (local, value, arms) = (&m.local, &m.value, &m.arms);
                let exit = live.clone();
                // Visit each arm body once: `fall` only feeds guards and pattern tests, never arm bodies.
                let bodies: Vec<Live> = arms
                    .iter()
                    .map(|arm| {
                        let mut body = exit.clone();
                        self.visit(&arm.body, &mut body, depth + 1);
                        body
                    })
                    .collect();
                let outer = std::mem::replace(&mut self.recording, false);
                let mut fall = self.index.empty_live();
                loop {
                    let next = self.match_headers(arms, &bodies, &fall, depth);
                    if next.is_subset_of(&fall) || self.exhausted {
                        break;
                    }
                    fall.union_with(&next);
                }
                self.recording = outer;
                *live = self.match_headers(arms, &bodies, &fall, depth);
                live.remove(local.id, self.index);
                if self.recording {
                    let owned: Vec<bool> = bodies
                        .iter()
                        .map(|body| {
                            !value.is_place()
                                || matches!(value.kind, Local(id) if body.unread(id, self.index) && !self.excluded.contains(&id))
                        })
                        .collect();
                    self.record_bindings(local.id, arms, &owned);
                }
                // Matching reads the place but does not take the whole value.
                if let Local(id) = value.kind {
                    self.mark_live(live, id);
                } else {
                    self.visit(value, live, depth + 1);
                }
            }
            NewArray(length, initializer) => {
                if self.recording
                    && let Some((info, _)) = new_array_inplace_source_with_aliases(
                        length,
                        initializer,
                        self.module,
                        &self.inplace_borrow_aliases,
                    )
                {
                    let last = live.unread(info.src_id, self.index)
                        && !self.lent.contains(&info.src_id)
                        && !self.excluded.contains(&info.src_id);
                    self.borrow_reads
                        .entry((key(expression.span), info.src_id))
                        .and_modify(|old| *old &= last)
                        .or_insert(last);
                }
                if let Some(roots) = self.call_borrowed_roots.get(&expr_addr(expression)) {
                    live.union_with(roots);
                }
                self.opaque(initializer, live, depth + 1);
                self.opaque(length, live, depth + 1);
            }
            _ => self.opaque(expression, live, depth),
        }
    }

    fn loop_expression(
        &mut self,
        condition: Option<&TypedExpr>,
        body: &TypedExpr,
        killed: &[usize],
        live: &mut Live,
        depth: usize,
    ) {
        let exit = live.clone();
        let outer = std::mem::replace(&mut self.recording, false);
        let mut head = self.index.empty_live();
        loop {
            let next = self.loop_round(condition, body, killed, &exit, &head, depth);
            if next.is_subset_of(&head) || self.exhausted {
                break;
            }
            head.union_with(&next);
        }
        self.recording = outer;
        self.loop_round(condition, body, killed, &exit, &head, depth);
        *live = head;
    }

    fn loop_round(
        &mut self,
        condition: Option<&TypedExpr>,
        body: &TypedExpr,
        killed: &[usize],
        exit: &Live,
        head: &Live,
        depth: usize,
    ) -> Live {
        self.loops.push(LoopContext {
            exit: exit.clone(),
            head: head.clone(),
        });
        let mut live = head.clone();
        self.visit(body, &mut live, depth + 1);
        // A jump in the condition leaves the loop around this one.
        self.loops.pop();
        for &id in killed {
            live.remove(id, self.index);
        }
        live.union_with(exit);
        if let Some(condition) = condition {
            self.visit(condition, &mut live, depth + 1);
        }
        live
    }

    fn match_headers(
        &mut self,
        arms: &[TypedMatchArm],
        bodies: &[Live],
        fall: &Live,
        depth: usize,
    ) -> Live {
        let mut entries = self.index.empty_live();
        for (arm, body) in arms.iter().zip(bodies) {
            let mut body = body.clone();
            if let Some(guard) = &arm.guard {
                body.union_with(fall);
                // Bindings still alias the subject here. An explicit consuming read of its
                // root must not move storage needed by the pending binding materialization.
                self.opaque(guard, &mut body, depth + 1);
            }
            for alternative in &arm.alternatives {
                let mut entry = body.clone();
                for (binding, projection) in alternative.bindings.iter().rev() {
                    entry.remove(binding.id, self.index);
                    self.opaque(projection, &mut entry, depth + 1);
                }
                for step in alternative.steps.iter().rev() {
                    match step {
                        PatternStep::Bind(local, value) => {
                            entry.remove(local.id, self.index);
                            self.opaque(value, &mut entry, depth + 1);
                        }
                        PatternStep::Test(value) => {
                            entry.union_with(fall);
                            self.opaque(value, &mut entry, depth + 1);
                        }
                    }
                }
                entries.union_with(&entry);
            }
        }
        entries
    }

    fn record_bindings(&mut self, subject: usize, arms: &[TypedMatchArm], owned: &[bool]) {
        let types = self.module.types();
        for (arm, &owned) in arms.iter().zip(owned) {
            let disjoint = arm.alternatives.iter().all(|alternative| {
                let paths: Option<Vec<_>> = alternative
                    .bindings
                    .iter()
                    .map(|(_, value)| projection(value, subject, self.module))
                    .collect();
                let Some(paths) = paths else { return false };
                // Nested union-field bindings stay copied until the emitter supports partial-union moves.
                paths
                    .iter()
                    .all(|path| !path.windows(2).any(|steps| steps[0].0))
                    && paths.iter().enumerate().all(|(i, path)| {
                        paths[..i]
                            .iter()
                            .all(|other| !path.starts_with(other) && !other.starts_with(path))
                    })
            });
            for alternative in &arm.alternatives {
                for (binding, _) in &alternative.bindings {
                    let movable = binding.ty.is_copy(&types) && binding.ty.needs_drop(&types);
                    // Only the take of a Copy value that needs a drop reads a binding's decision.
                    // A retagging gives the binding of a member that names a type variable the span
                    // of its array members' bindings, and an instance may make that member a type
                    // that is not both (`Maybe<i64>`, `Maybe<string>`): its binding must not take
                    // their move (A25, Copilot review round 2). Other bindings keep their vote.
                    if !movable && binding.retags_payload() {
                        continue;
                    }
                    let moves = owned && disjoint && !arm.borrowed.contains(&binding.id) && movable;
                    self.bindings
                        .entry(key(binding.span))
                        .and_modify(|old| *old &= moves)
                        .or_insert(moves);
                }
            }
            self.record_tail_candidate(subject, arm, owned, &types);
        }
    }

    fn record_tail_candidate(
        &mut self,
        subject: usize,
        arm: &TypedMatchArm,
        owned: bool,
        types: &TypeContext<'_>,
    ) {
        let valid = if arm.alternatives.len() == 1 {
            let bindings = &arm.alternatives[0].bindings;
            let mut tail = None;
            let mut multiple = false;
            for (index, (binding, proj)) in bindings.iter().enumerate() {
                if let Some(depth) = list_tail_depth(proj, subject) {
                    if tail.is_some() {
                        multiple = true;
                        break;
                    }
                    tail = Some((index, binding, depth));
                }
            }
            if !multiple
                && let Some((tail_index, tail_binding, depth)) = tail
                && !tail_binding.retags_payload()
                && tail_binding.ty.needs_drop(types)
                && !arm.views(tail_binding, types)
                && {
                    let copy_tail = tail_binding.ty.is_copy(types);
                    let subject_ok = if copy_tail {
                        owned
                    } else {
                        !arm.borrowed.contains(&tail_binding.id)
                    };
                    subject_ok
                        && bindings.iter().enumerate().all(|(i, (_, proj))| {
                            i == tail_index || is_list_prefix(proj, subject, Some(depth), types)
                        })
                }
            {
                let siblings = bindings
                    .iter()
                    .enumerate()
                    .filter(|(i, _)| *i != tail_index)
                    .map(|(_, (binding, _))| binding.id)
                    .collect();
                Some((key(tail_binding.span), tail_binding.id, siblings))
            } else {
                None
            }
        } else {
            None
        };
        if let Some((tail_key, tail_id, siblings)) = valid {
            self.tail_candidates
                .entry(tail_key)
                .and_modify(|slot| {
                    if !matches!(slot, Some((existing, _)) if *existing == tail_id) {
                        *slot = None;
                    }
                })
                .or_insert(Some((tail_id, siblings)));
        } else {
            for alternative in &arm.alternatives {
                for (binding, proj) in &alternative.bindings {
                    if list_tail_depth(proj, subject).is_some() {
                        self.tail_candidates.insert(key(binding.span), None);
                    }
                }
            }
        }
    }
}

/// Returns the total `ListTail` step count if `expr` is a non-empty chain of `ListTail` projections
/// directly over `Local(subject)`.
pub(crate) fn list_tail_depth(mut expr: &TypedExpr, subject: usize) -> Option<usize> {
    let mut count = 0usize;
    loop {
        match &expr.kind {
            TypedExprKind::ListTail(inner, n) => {
                count = count.checked_add(*n)?;
                expr = inner;
            }
            TypedExprKind::Local(id) if *id == subject && count > 0 => return Some(count),
            _ => return None,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum ListPrefixStep {
    Element(usize),
    Field(usize),
    Payload(usize),
}

/// Extracts the element/field/payload path of `expr` relative to `Local(subject)` when it projects
/// into one of the first `k` elements (or any literal element index when `k` is `None`), without
/// stepping through a type with user `Drop`.
pub(crate) fn list_prefix_path(
    expr: &TypedExpr,
    subject: usize,
    k: Option<usize>,
    types: &TypeContext<'_>,
) -> Option<Vec<ListPrefixStep>> {
    match &expr.kind {
        TypedExprKind::Index(base, index) => {
            if let TypedExprKind::Int(i) = index.kind {
                let depth = match &base.kind {
                    TypedExprKind::Local(id) if *id == subject => Some(0usize),
                    _ => list_tail_depth(base, subject),
                };
                if let Some(d) = depth {
                    let pos = usize::try_from(i).ok().and_then(|i| d.checked_add(i))?;
                    return k
                        .is_none_or(|limit| pos < limit)
                        .then(|| vec![ListPrefixStep::Element(pos)]);
                }
            }
            None
        }
        TypedExprKind::Field(base, field) => {
            if base.ty.has_user_drop(types) {
                return None;
            }
            let mut path = list_prefix_path(base, subject, k, types)?;
            path.push(ListPrefixStep::Field(*field));
            Some(path)
        }
        TypedExprKind::UnionPayload {
            value: base,
            case_id,
        } => {
            if base.ty.has_user_drop(types) {
                return None;
            }
            let mut path = list_prefix_path(base, subject, k, types)?;
            path.push(ListPrefixStep::Payload(*case_id));
            Some(path)
        }
        _ => None,
    }
}

/// Returns whether `expr` projects into one of the first `k` elements (or any literal element index
/// when `k` is `None`) of `Local(subject)`, optionally through fields or union payloads that do
/// not step through a type with user `Drop`.
pub(crate) fn is_list_prefix(
    expr: &TypedExpr,
    subject: usize,
    k: Option<usize>,
    types: &TypeContext<'_>,
) -> bool {
    list_prefix_path(expr, subject, k, types).is_some()
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ReadMode {
    Consuming,
    PlaceRead,
}

struct ViewMeta<'a> {
    shared_ref_params: BTreeSet<usize>,
    mut_ref_params: BTreeSet<usize>,
    immutable_ref_aliases: BTreeMap<usize, &'a TypedExpr>,
    origins: BTreeMap<usize, Vec<&'a TypedExpr>>,
}

fn push_origin<'a>(
    origins: &mut BTreeMap<usize, Vec<&'a TypedExpr>>,
    id: usize,
    origin: &'a TypedExpr,
) {
    let list = origins.entry(id).or_default();
    if let TypedExprKind::Local(root) = origin.kind
        && list
            .iter()
            .any(|existing| matches!(existing.kind, TypedExprKind::Local(other) if other == root))
    {
        return;
    }
    list.push(origin);
}

fn projection_origin<'a>(expr: &'a TypedExpr, module: &CheckedModule) -> &'a TypedExpr {
    let mut current = expr;
    loop {
        match &current.kind {
            TypedExprKind::Local(_) => return current,
            TypedExprKind::Borrow(inner, false)
                if !module.is_explicit_rvalue_borrow(current, inner) =>
            {
                current = inner;
            }
            TypedExprKind::Borrow(inner, true)
            | TypedExprKind::BorrowOperand(inner)
            | TypedExprKind::Slice { value: inner, .. }
            | TypedExprKind::Dereference(inner)
            | TypedExprKind::ReferenceOperand(inner) => current = inner,
            TypedExprKind::Field(base, _)
            | TypedExprKind::UnionPayload { value: base, .. }
            | TypedExprKind::Index(base, _)
            | TypedExprKind::ListTail(base, _)
                if is_llvm_place(current, module) =>
            {
                current = base;
            }
            _ => return expr,
        }
    }
}

fn is_packed_field_expr(expr: &TypedExpr, module: &CheckedModule) -> bool {
    matches!(
        &expr.kind,
        TypedExprKind::Field(base, _)
            if matches!(&base.ty, Type::Record(id, _) if module.records[*id].packed.is_some())
    )
}

/// Whether the emitter addresses `expr` in place (`FunctionEmitter::is_place`).
pub(crate) fn is_llvm_place(expr: &TypedExpr, module: &CheckedModule) -> bool {
    !is_packed_field_expr(expr, module) && expr.is_place()
}

fn is_copy_view_candidate(ty: &Type, module: &CheckedModule) -> bool {
    let types = module.types();
    if has_open_type(ty, &types) || !ty.is_copy(&types) || ty.carries_loans(&types) {
        return false;
    }
    ty.needs_drop(&types) || crate::llvm::storage_layout(ty, module).0 > LARGE_COPY_VIEW_THRESHOLD
}

fn binding_projections_viewable(
    arm: &TypedMatchArm,
    binding_id: usize,
    module: &CheckedModule,
) -> bool {
    !arm.alternatives.is_empty()
        && arm.alternatives.iter().all(|alt| {
            alt.bindings
                .iter()
                .find(|(b, _)| b.id == binding_id)
                .is_some_and(|(b, proj)| {
                    !b.mutable
                        && !matches!(
                            proj.kind,
                            TypedExprKind::Borrow(_, true) | TypedExprKind::Slice { .. }
                        )
                        && is_llvm_place(proj, module)
                })
        })
}

fn is_shared_slice_binding(arm: &TypedMatchArm, binding_id: usize, module: &CheckedModule) -> bool {
    arm.alternatives.iter().all(|alt| {
        alt.bindings
            .iter()
            .find(|(b, _)| b.id == binding_id)
            .is_some_and(|(_, proj)| {
                (matches!(proj.kind, TypedExprKind::Slice { .. }) && !proj.ty.is_view())
                    || is_packed_field_expr(proj, module)
            })
    })
}

fn place_root_local_deep(mut expr: &TypedExpr) -> Option<usize> {
    loop {
        match &expr.kind {
            TypedExprKind::Local(id) => return Some(*id),
            TypedExprKind::Field(base, _)
            | TypedExprKind::Index(base, _)
            | TypedExprKind::Dereference(base)
            | TypedExprKind::ReferenceOperand(base)
            | TypedExprKind::ListTail(base, _)
            | TypedExprKind::UnionPayload { value: base, .. }
            | TypedExprKind::Borrow(base, _)
            | TypedExprKind::BorrowOperand(base)
            | TypedExprKind::Slice { value: base, .. } => expr = base,
            _ => return None,
        }
    }
}

fn mentions_local(expr: &TypedExpr, target: usize) -> bool {
    let mut stack = vec![expr];
    while let Some(e) = stack.pop() {
        if matches!(e.kind, TypedExprKind::Local(id) if id == target) {
            return true;
        }
        if let TypedExprKind::Lambda(lam) = &e.kind
            && lam.captures.iter().any(|c| c.id == target)
        {
            return true;
        }
        let _ = e.try_for_each_child(&mut |child| {
            stack.push(child);
            Ok(())
        });
    }
    false
}

fn mutated_place_is_safe(
    mut place: &TypedExpr,
    target: usize,
    meta: &ViewMeta<'_>,
    module: &CheckedModule,
    depth: usize,
) -> bool {
    if depth > crate::syntax::MAX_NESTING {
        return false;
    }
    loop {
        match &place.kind {
            TypedExprKind::Local(id) => return *id != target,
            TypedExprKind::Index(base, index) => {
                if !expr_is_read_only(index, target, ReadMode::Consuming, meta, module, depth + 1) {
                    return false;
                }
                place = base;
            }
            TypedExprKind::Slice { value, start, end } => {
                if start.as_deref().is_some_and(|e| {
                    !expr_is_read_only(e, target, ReadMode::Consuming, meta, module, depth + 1)
                }) || end.as_deref().is_some_and(|e| {
                    !expr_is_read_only(e, target, ReadMode::Consuming, meta, module, depth + 1)
                }) {
                    return false;
                }
                place = value;
            }
            TypedExprKind::Field(base, _)
            | TypedExprKind::Dereference(base)
            | TypedExprKind::ReferenceOperand(base)
            | TypedExprKind::ListTail(base, _)
            | TypedExprKind::UnionPayload { value: base, .. }
            | TypedExprKind::Borrow(base, _)
            | TypedExprKind::BorrowOperand(base) => place = base,
            _ => {
                return expr_is_read_only(
                    place,
                    target,
                    ReadMode::Consuming,
                    meta,
                    module,
                    depth + 1,
                );
            }
        }
    }
}

fn expr_is_read_only(
    expr: &TypedExpr,
    target: usize,
    mode: ReadMode,
    meta: &ViewMeta<'_>,
    module: &CheckedModule,
    depth: usize,
) -> bool {
    if depth > crate::syntax::MAX_NESTING {
        return false;
    }
    let types = module.types();
    let place_mode = |e: &TypedExpr| {
        if is_llvm_place(e, module) {
            ReadMode::PlaceRead
        } else {
            ReadMode::Consuming
        }
    };
    use TypedExprKind::*;
    match &expr.kind {
        Local(id) if *id == target => mode == ReadMode::PlaceRead,
        Local(_)
        | Int(_)
        | Float(_)
        | Rational(_)
        | String(_)
        | ByteString(_)
        | Bool(_)
        | Unit
        | Function(_)
        | Static(_)
        | Break
        | Continue
        | RaisedException
        | Reraise
        | Error
        | Construct { payload: None, .. } => true,
        Assign(place, value) => {
            mutated_place_is_safe(place, target, meta, module, depth + 1)
                && expr_is_read_only(value, target, ReadMode::Consuming, meta, module, depth + 1)
        }
        Borrow(inner, true) => mutated_place_is_safe(inner, target, meta, module, depth + 1),
        Borrow(inner, false) => {
            let child_mode =
                if !module.is_explicit_rvalue_borrow(expr, inner) && is_llvm_place(inner, module) {
                    ReadMode::PlaceRead
                } else {
                    ReadMode::Consuming
                };
            expr_is_read_only(inner, target, child_mode, meta, module, depth + 1)
        }
        BorrowOperand(inner) => match &expr.ty {
            Type::Reference(_, true) => {
                mutated_place_is_safe(inner, target, meta, module, depth + 1)
            }
            Type::Reference(_, false)
                if !module.is_explicit_rvalue_borrow(expr, inner)
                    && is_llvm_place(inner, module) =>
            {
                expr_is_read_only(inner, target, ReadMode::PlaceRead, meta, module, depth + 1)
            }
            _ => expr_is_read_only(inner, target, ReadMode::Consuming, meta, module, depth + 1),
        },
        Slice { value, start, end } => {
            if start.as_deref().is_some_and(|e| {
                !expr_is_read_only(e, target, ReadMode::Consuming, meta, module, depth + 1)
            }) || end.as_deref().is_some_and(|e| {
                !expr_is_read_only(e, target, ReadMode::Consuming, meta, module, depth + 1)
            }) {
                return false;
            }
            if expr.ty.is_view() {
                mutated_place_is_safe(value, target, meta, module, depth + 1)
            } else {
                expr_is_read_only(value, target, place_mode(value), meta, module, depth + 1)
            }
        }
        Length(inner) | StringLength(inner) | UnionTag(inner) => {
            expr_is_read_only(inner, target, place_mode(inner), meta, module, depth + 1)
        }
        Index(base, index) => {
            expr_is_read_only(index, target, ReadMode::Consuming, meta, module, depth + 1)
                && expr_is_read_only(base, target, place_mode(base), meta, module, depth + 1)
        }
        Field(base, _) => {
            let child_mode = if (mode == ReadMode::PlaceRead && is_llvm_place(expr, module))
                || (!expr.ty.needs_drop(&types) && is_llvm_place(base, module))
            {
                ReadMode::PlaceRead
            } else {
                ReadMode::Consuming
            };
            expr_is_read_only(base, target, child_mode, meta, module, depth + 1)
        }
        UnionPayload { value: base, .. } | ListTail(base, _) => {
            let child_mode = if (mode == ReadMode::PlaceRead || !expr.ty.needs_drop(&types))
                && is_llvm_place(expr, module)
            {
                ReadMode::PlaceRead
            } else {
                ReadMode::Consuming
            };
            expr_is_read_only(base, target, child_mode, meta, module, depth + 1)
        }
        Dereference(base) | ReferenceOperand(base) => {
            let child_mode = if mode == ReadMode::PlaceRead || !expr.ty.needs_drop(&types) {
                place_mode(base)
            } else {
                ReadMode::Consuming
            };
            expr_is_read_only(base, target, child_mode, meta, module, depth + 1)
        }
        Binary(op, left, right)
            if left.ty.is_string()
                && matches!(
                    op,
                    BinaryOp::Equal
                        | BinaryOp::NotEqual
                        | BinaryOp::Less
                        | BinaryOp::LessEqual
                        | BinaryOp::Greater
                        | BinaryOp::GreaterEqual
                ) =>
        {
            expr_is_read_only(left, target, place_mode(left), meta, module, depth + 1)
                && expr_is_read_only(right, target, place_mode(right), meta, module, depth + 1)
        }
        ForEach(fe) => {
            expr_is_read_only(
                &fe.source,
                target,
                place_mode(&fe.source),
                meta,
                module,
                depth + 1,
            ) && expr_is_read_only(
                &fe.body,
                target,
                ReadMode::Consuming,
                meta,
                module,
                depth + 1,
            )
        }
        Match(inner) => {
            if is_llvm_place(&inner.value, module) && mentions_local(&inner.value, target) {
                if !expr_is_read_only(
                    &inner.value,
                    target,
                    ReadMode::PlaceRead,
                    meta,
                    module,
                    depth + 1,
                ) {
                    return false;
                }
                for inner_arm in &inner.arms {
                    let Some(first_alt) = inner_arm.alternatives.first() else {
                        continue;
                    };
                    for (binding, _) in &first_alt.bindings {
                        let any_mut_borrow = inner_arm.alternatives.iter().any(|alt| {
                            alt.bindings.iter().any(|(b, p)| {
                                b.id == binding.id
                                    && (matches!(p.kind, TypedExprKind::Borrow(_, true))
                                        || (matches!(p.kind, TypedExprKind::Slice { .. })
                                            && p.ty.is_view()))
                            })
                        });
                        if any_mut_borrow {
                            return false;
                        }
                        if !binding.ty.needs_drop(&types) {
                            continue;
                        }
                        if inner_arm.views(binding, &types)
                            || is_shared_slice_binding(inner_arm, binding.id, module)
                        {
                            continue;
                        }
                        if !(is_copy_view_candidate(&binding.ty, module)
                            && binding_projections_viewable(inner_arm, binding.id, module)
                            && binding_is_read_only_in_arm(
                                inner_arm,
                                binding.id,
                                meta,
                                module,
                                depth + 1,
                            ))
                        {
                            return false;
                        }
                    }
                    if !scrutinee_arm_is_read_only(inner_arm, target, meta, module, depth + 1) {
                        return false;
                    }
                }
                true
            } else {
                let mut ok = expr_is_read_only(
                    &inner.value,
                    target,
                    ReadMode::Consuming,
                    meta,
                    module,
                    depth + 1,
                );
                for inner_arm in &inner.arms {
                    if !ok {
                        break;
                    }
                    ok = scrutinee_arm_is_read_only(inner_arm, target, meta, module, depth + 1);
                }
                ok
            }
        }
        Lambda(lam) => {
            !lam.captures.iter().any(|c| c.id == target)
                && expr_is_read_only(
                    &lam.body,
                    target,
                    ReadMode::Consuming,
                    meta,
                    module,
                    depth + 1,
                )
        }
        _ => {
            let mut ok = true;
            let _ = expr.try_for_each_child(&mut |child| {
                if ok
                    && !expr_is_read_only(
                        child,
                        target,
                        ReadMode::Consuming,
                        meta,
                        module,
                        depth + 1,
                    )
                {
                    ok = false;
                }
                Ok(())
            });
            ok
        }
    }
}

fn binding_is_read_only_in_arm(
    arm: &TypedMatchArm,
    binding_id: usize,
    meta: &ViewMeta<'_>,
    module: &CheckedModule,
    depth: usize,
) -> bool {
    arm.guard.as_ref().is_none_or(|guard| {
        expr_is_read_only(guard, binding_id, ReadMode::Consuming, meta, module, depth)
    }) && expr_is_read_only(
        &arm.body,
        binding_id,
        ReadMode::Consuming,
        meta,
        module,
        depth,
    )
}

fn scrutinee_arm_is_read_only(
    arm: &TypedMatchArm,
    target: usize,
    meta: &ViewMeta<'_>,
    module: &CheckedModule,
    depth: usize,
) -> bool {
    for alt in &arm.alternatives {
        for step in &alt.steps {
            if !expr_is_read_only(
                step.expression(),
                target,
                ReadMode::Consuming,
                meta,
                module,
                depth,
            ) {
                return false;
            }
        }
        for (_, proj) in &alt.bindings {
            if (matches!(proj.kind, TypedExprKind::Borrow(_, true))
                || (matches!(proj.kind, TypedExprKind::Slice { .. }) && proj.ty.is_view()))
                && place_root_local_deep(proj) == Some(target)
            {
                return false;
            }
        }
    }
    binding_is_read_only_in_arm(arm, target, meta, module, depth)
}

fn scrutinee_is_stable_for_arm(
    matched: &TypedExpr,
    arm: &TypedMatchArm,
    meta: &ViewMeta<'_>,
    module: &CheckedModule,
    memo: &mut BTreeMap<usize, Option<bool>>,
    depth: usize,
) -> bool {
    if depth > crate::syntax::MAX_NESTING {
        return false;
    }
    let types = module.types();
    use TypedExprKind::*;
    match &matched.kind {
        Static(_) => true,
        Borrow(inner, false) if !module.is_explicit_rvalue_borrow(matched, inner) => {
            scrutinee_is_stable_for_arm(inner, arm, meta, module, memo, depth + 1)
        }
        Borrow(inner, true) | BorrowOperand(inner) | Slice { value: inner, .. } => {
            scrutinee_is_stable_for_arm(inner, arm, meta, module, memo, depth + 1)
        }
        Tuple(elements) => {
            !matched.ty.carries_loans(&types)
                || elements
                    .iter()
                    .all(|e| scrutinee_is_stable_for_arm(e, arm, meta, module, memo, depth + 1))
        }
        Record(fields) => {
            !matched.ty.carries_loans(&types)
                || fields.iter().all(|(_, e)| {
                    scrutinee_is_stable_for_arm(e, arm, meta, module, memo, depth + 1)
                })
        }
        Construct {
            payload: Some(inner),
            ..
        } => {
            !matched.ty.carries_loans(&types)
                || scrutinee_is_stable_for_arm(inner, arm, meta, module, memo, depth + 1)
        }
        Field(base, _) | UnionPayload { value: base, .. } | Index(base, _) | ListTail(base, _)
            if is_llvm_place(matched, module) =>
        {
            scrutinee_is_stable_for_arm(base, arm, meta, module, memo, depth + 1)
        }
        Dereference(inner) | ReferenceOperand(inner) => {
            scrutinee_is_stable_for_arm(inner, arm, meta, module, memo, depth + 1)
        }
        Local(id) => {
            if let Some(&cached) = memo.get(id) {
                return cached.unwrap_or(false);
            }
            memo.insert(*id, None);
            let answer = if let Some(sources) = meta.origins.get(id) {
                sources.iter().all(|origin| {
                    scrutinee_is_stable_for_arm(origin, arm, meta, module, memo, depth + 1)
                })
            } else if meta.shared_ref_params.contains(id) {
                true
            } else if meta.mut_ref_params.contains(id) {
                scrutinee_arm_is_read_only(arm, *id, meta, module, depth + 1)
            } else if matches!(matched.ty, Type::Reference(..) | Type::ArrayView(..))
                || matched.ty.carries_loans(&types)
            {
                meta.immutable_ref_aliases.get(id).is_some_and(|origin| {
                    scrutinee_is_stable_for_arm(origin, arm, meta, module, memo, depth + 1)
                })
            } else {
                scrutinee_arm_is_read_only(arm, *id, meta, module, depth + 1)
            };
            memo.insert(*id, Some(answer));
            answer
        }
        _ => !matched.ty.carries_loans(&types),
    }
}

fn sibling_bindings_preserve_view(
    arm: &TypedMatchArm,
    binding_id: usize,
    subject: usize,
    moves_bindings: &BTreeSet<SpanKey>,
    module: &CheckedModule,
) -> bool {
    let types = module.types();
    arm.alternatives.iter().all(|alt| {
        let Some((_, target_proj)) = alt.bindings.iter().find(|(b, _)| b.id == binding_id) else {
            return false;
        };
        let target_path = projection(target_proj, subject, module);
        alt.bindings.iter().all(|(other, other_proj)| {
            if other.id == binding_id {
                return true;
            }
            let is_mut_borrow = matches!(other_proj.kind, TypedExprKind::Borrow(_, true))
                || (matches!(other_proj.kind, TypedExprKind::Slice { .. })
                    && other_proj.ty.is_view());
            let is_ref_or_slice = matches!(
                other_proj.kind,
                TypedExprKind::Borrow(_, _) | TypedExprKind::Slice { .. }
            );
            let moves_out = !is_ref_or_slice
                && !arm.views(other, &types)
                && other.ty.needs_drop(&types)
                && (!other.ty.is_copy(&types) || moves_bindings.contains(&key(other.span)));
            if !is_mut_borrow && !moves_out {
                return true;
            }
            let other_base = match &other_proj.kind {
                TypedExprKind::Borrow(inner, _) | TypedExprKind::Slice { value: inner, .. } => {
                    inner
                }
                _ => other_proj,
            };
            let other_path = projection(other_base, subject, module);
            match (&target_path, &other_path) {
                (Some(tp), Some(op)) => !tp.starts_with(op) && !op.starts_with(tp),
                _ => false,
            }
        })
    })
}

fn collect_readonly_copy_views(
    function: &CheckedFunction,
    module: &CheckedModule,
    moves_bindings: &BTreeSet<SpanKey>,
) -> BTreeSet<usize> {
    let mut shared_ref_params = BTreeSet::new();
    let mut mut_ref_params = BTreeSet::new();
    for param in &function.parameters {
        if !param.mutable {
            match param.ty {
                Type::Reference(_, false) => {
                    shared_ref_params.insert(param.id);
                }
                Type::Reference(_, true) => {
                    mut_ref_params.insert(param.id);
                }
                _ => {}
            }
        }
    }
    let types = module.types();
    let mut immutable_ref_aliases: BTreeMap<usize, &TypedExpr> = BTreeMap::new();
    let mut origins: BTreeMap<usize, Vec<&TypedExpr>> = BTreeMap::new();
    let mut matches: Vec<&crate::check::TypedMatch> = Vec::new();
    let mut stack = vec![&function.body];
    while let Some(expr) = stack.pop() {
        match &expr.kind {
            TypedExprKind::Block { bindings, .. } => {
                for (local, init) in bindings {
                    if !local.mutable
                        && matches!(local.ty, Type::Reference(_, false))
                        && match &init.kind {
                            TypedExprKind::Borrow(inner, false)
                                if !module.is_explicit_rvalue_borrow(init, inner) =>
                            {
                                immutable_ref_aliases.insert(local.id, inner);
                                true
                            }
                            TypedExprKind::Local(_) => {
                                immutable_ref_aliases.insert(local.id, init);
                                true
                            }
                            _ => false,
                        }
                    {}
                }
            }
            TypedExprKind::Match(m) => {
                push_origin(&mut origins, m.local.id, &m.value);
                for arm in &m.arms {
                    for alt in &arm.alternatives {
                        for step in &alt.steps {
                            if let PatternStep::Bind(local, value) = step
                                && local.ty.carries_loans(&types)
                            {
                                if let TypedExprKind::Call(_, args) = &value.kind {
                                    for arg in args {
                                        if arg.ty.carries_loans(&types) {
                                            push_origin(&mut origins, local.id, arg);
                                        }
                                    }
                                } else {
                                    push_origin(&mut origins, local.id, value);
                                }
                            }
                        }
                        for (binding, projection) in &alt.bindings {
                            if arm.views(binding, &types) {
                                push_origin(
                                    &mut origins,
                                    binding.id,
                                    projection_origin(projection, module),
                                );
                            }
                        }
                    }
                }
                matches.push(m);
            }
            _ => {}
        }
        let _ = expr.try_for_each_child(&mut |child| {
            stack.push(child);
            Ok(())
        });
    }
    if matches.is_empty() {
        return BTreeSet::new();
    }
    let meta = ViewMeta {
        shared_ref_params,
        mut_ref_params,
        immutable_ref_aliases,
        origins,
    };
    let mut views = BTreeSet::new();
    for m in matches {
        for arm in &m.arms {
            let Some(first_alt) = arm.alternatives.first() else {
                continue;
            };
            if first_alt.bindings.is_empty() {
                continue;
            }
            let mut stable: BTreeMap<usize, Option<bool>> = BTreeMap::new();
            for (binding, _) in &first_alt.bindings {
                if arm.views(binding, &types)
                    || !is_copy_view_candidate(&binding.ty, module)
                    || !binding_projections_viewable(arm, binding.id, module)
                {
                    continue;
                }
                let is_stable = arm.alternatives.iter().all(|alt| {
                    let Some((_, proj)) = alt.bindings.iter().find(|(b, _)| b.id == binding.id)
                    else {
                        return false;
                    };
                    let origin = projection_origin(proj, module);
                    scrutinee_is_stable_for_arm(origin, arm, &meta, module, &mut stable, 0)
                });
                if is_stable
                    && sibling_bindings_preserve_view(
                        arm,
                        binding.id,
                        m.local.id,
                        moves_bindings,
                        module,
                    )
                    && binding_is_read_only_in_arm(arm, binding.id, &meta, module, 0)
                {
                    views.insert(binding.id);
                }
            }
        }
    }
    views
}

fn projection(
    expression: &TypedExpr,
    subject: usize,
    module: &CheckedModule,
) -> Option<Vec<(bool, usize)>> {
    match &expression.kind {
        TypedExprKind::Local(id) if *id == subject => Some(Vec::new()),
        TypedExprKind::Field(value, index) => {
            if value.ty.has_user_drop(&module.types()) {
                return None;
            }
            let mut path = projection(value, subject, module)?;
            path.push((false, *index));
            Some(path)
        }
        TypedExprKind::UnionPayload { value, case_id } => {
            if value.ty.has_user_drop(&module.types()) {
                return None;
            }
            let mut path = projection(value, subject, module)?;
            path.push((true, *case_id));
            Some(path)
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn analysis_is_deterministic_and_budget_failure_is_empty() {
        let module = crate::analyze(
            "def f :: [i64] -> [i64] = \\xs -> if xs.length > 1 then Array.__set 0 9 xs else xs\n0",
        )
        .unwrap();
        let function = module.functions.iter().find(|f| f.name == "f").unwrap();
        let first = LastUses::analyze(function, &module, false);
        assert!(!first.reads.is_empty());
        assert_eq!(first, LastUses::analyze(function, &module, false));
        assert!(LastUses::with_budget(function, &module, false, 1).is_none());
    }

    const RECORDS: &str = "\
record Both { f: i64 -> i64, g: i64 -> i64, data: [i64] }
record Outer { both: Both, size: i64 }
record Fix { step: ref Fix -> i64 -> i64 }
record Curried { step: i64 -> i64 -> i64, data: [i64] }
record Tag { tag: i64 }
def run :: own (i64 -> i64) -> i64 -> i64 = \\g x -> g x
def both :: own (i64 -> i64) -> own (i64 -> i64) -> i64 -> i64 = \\f g x -> f (g x)
def read :: ref i64 -> i64 = \\x -> deref x
def plus :: i64 -> i64 -> i64 = \\a x -> a + x
";

    /// Whether each call in the body of `f` reads its function for the last time, in the order of the
    /// source. `f` takes a value `b` of type `ty`.
    fn last_calls(ty: &str, body: &str, consuming_calls: bool) -> Vec<bool> {
        fn walk(expression: &TypedExpr, see: &mut dyn FnMut(&TypedExpr)) {
            if let TypedExprKind::Call(callee, _) | TypedExprKind::Binary(BinaryOp::Pipe, _, callee) =
                &expression.kind
                && field_root(callee).is_some()
            {
                see(callee);
            }
            for child in expression.children() {
                walk(child, see);
            }
        }
        let source = format!("{RECORDS}def f :: own {ty} -> i64 = \\b ->\n    {body}\n0\n");
        let module = crate::analyze(&source)
            .unwrap_or_else(|error| panic!("{source}\n{}: {}", error.code, error.message));
        let function = module.functions.iter().find(|f| f.name == "f").unwrap();
        let last_uses = LastUses::analyze(function, &module, consuming_calls);
        let mut calls = BTreeMap::new();
        walk(&function.body, &mut |callee| {
            calls.insert(callee.span.start, last_uses.moves_read(callee));
        });
        calls.into_values().collect()
    }

    #[test]
    fn a_call_reads_a_field_last_where_nothing_reads_the_local_again() {
        for (body, last) in [
            ("b.f 1", &[true][..]),
            ("1 |> b.f", &[true]),
            ("b.f 1 + b.g 2", &[false, true]),
            ("b.f 1 + b.data[0]", &[false]),
            ("b.data[0] + b.f 1", &[true]),
            // A call applies its function after the first argument, which therefore leaves the local
            // alone. A pipe reads its function after the left side.
            ("b.f (b.g 2)", &[false, false]),
            ("(b.g 2) |> b.f", &[false, true]),
            ("if b.f 1 > 0 then b.g 2 else 3", &[false, true]),
            ("if 1 > 0 then b.f 2 else b.g 3", &[true, true]),
            ("let c = b\n    b.f 1 + c.g 2", &[true, true]),
            (
                "let mut n = 0\n    for i in 0 ..< 3 do n = n + b.f i\n    n",
                &[false],
            ),
            (
                "let mut n = 0\n    while true do\n        n = n + 1\n        if n == 3 then\n            n = b.f n\n            break\n    n",
                &[true],
            ),
        ] {
            assert_eq!(last_calls("Both", body, true), last, "{body}");
            assert!(
                last_calls("Both", body, false).iter().all(|last| !last),
                "{body}"
            );
        }
        assert_eq!(last_calls("Outer", "b.both.f b.size", true), [false]);
        assert_eq!(last_calls("Outer", "b.size + b.both.f 1", true), [true]);
        // The call still reads the record, of which the function value is a part.
        assert_eq!(last_calls("Fix", "b.step (ref b) 1", true), [false]);
    }

    #[test]
    fn a_call_reads_a_local_last_as_any_expression_does() {
        for (body, last) in [
            ("b 1", &[true][..]),
            ("b 1 + b 2", &[false, true]),
            ("b (b 1)", &[false, false]),
            (
                "let mut n = 0\n    for i in 0 ..< 3 do n = n + b i\n    n + b 3",
                &[false, true],
            ),
        ] {
            for consuming_calls in [false, true] {
                let calls = last_calls("(i64 -> i64)", body, consuming_calls);
                assert_eq!(calls, last, "{body}");
            }
        }
        assert_eq!(last_calls("(i64 -> i64)", "1 |> b", true), [true]);
        assert_eq!(
            last_calls("(i64 -> i64)", "(b 1) |> b", true),
            [false, true]
        );
    }

    #[test]
    fn a_call_is_done_with_its_function_after_the_first_argument() {
        for (body, last) in [
            ("b 1 (b 2 3)", [false, true]),
            ("(b 1) (b 2 3)", [false, true]),
            ("b (b 1 2) 3", [false, false]),
        ] {
            for consuming_calls in [false, true] {
                let calls = last_calls("(i64 -> i64 -> i64)", body, consuming_calls);
                assert_eq!(calls, last, "{body}");
            }
            let body = body.replace("b ", "b.step ");
            assert_eq!(last_calls("Curried", &body, true), last, "{body}");
        }
        // Where an argument may change the function, the call works on a copy. `return` leaves the call.
        for body in [
            "let mut n = 0\n    b ({ n = n + 1; b n })",
            "b (if 1 > 0 then return b 2 else 3)",
        ] {
            for consuming_calls in [false, true] {
                let calls = last_calls("(i64 -> i64)", body, consuming_calls);
                assert_eq!(calls, [false, true], "{body}");
            }
        }
    }

    #[test]
    fn a_call_does_not_consume_out_of_what_an_earlier_argument_lends() {
        for (body, last) in [
            ("run (\\x -> x) (b.g 1)", true),
            ("run (\\x -> b.f x) (b.g 1)", false),
            ("run b.f (b.g 1)", true),
            ("(Array.update 0 b.f [b.g 1])[0]", false),
            // Each argument finds lent what every argument before it lends.
            ("both (\\x -> x) (\\x -> x) (b.g 1)", true),
            ("both (\\x -> b.f x) (\\x -> x) (b.g 1)", false),
            ("both (\\x -> x) (\\x -> b.f x) (b.g 1)", false),
        ] {
            assert_eq!(last_calls("Both", body, true), [last], "{body}");
        }
    }

    /// `copies::sites` analyses a body without `consuming_calls`, the emitter with it. An emitter that gave up
    /// where `copies::sites` did not would copy reads that the inventory lists as moves: a compiler built with
    /// debug assertions panics, and the warnings and `@no_copy` miss the copies of any other build.
    #[test]
    fn the_analysis_of_the_emitter_finishes_wherever_that_of_the_inventory_does() {
        const MANY: &str = "def many :: own i64 -> own i64 -> own i64 -> own i64 -> own i64 -> own i64 -> own i64 -> own i64 -> i64 = \\a _b _c _d _e _f _g h -> a + h\n";
        for (ty, body) in [
            // The earlier arguments of a call are lent to the later ones.
            ("(i64 -> i64)", "many 1 2 3 4 5 6 7 8 + b 1"),
            ("Both", "many 1 2 3 4 5 6 7 8 + b.f 1"),
            ("Both", "many (b.f 1) (b.g 2) 3 4 5 6 7 (b.f 8)"),
            ("Both", "b.f 1 + b.g 2"),
            ("Both", "3 |> b.f"),
            (
                "Both",
                "let mut n = 0\n    for i in 0 ..< 3 do n = n + b.f i\n    n",
            ),
        ] {
            let source =
                format!("{RECORDS}{MANY}def f :: own {ty} -> i64 = \\b ->\n    {body}\n0\n");
            let module = crate::analyze(&source)
                .unwrap_or_else(|error| panic!("{source}\n{}: {}", error.code, error.message));
            let function = module.functions.iter().find(|f| f.name == "f").unwrap();
            let visits = |consuming_calls| {
                (1..BUDGET)
                    .find(|&budget| {
                        LastUses::with_budget(function, &module, consuming_calls, budget).is_some()
                    })
                    .unwrap_or_else(|| panic!("{body}"))
            };
            let (inventory, emitter) = (visits(false), visits(true));
            assert!(
                emitter <= inventory,
                "{body}: {emitter} visits, not {inventory}"
            );
        }
    }

    /// The places where a call is no last use although nothing reads the local after it, which
    /// `_docs/language/01-overview-and-declarations.md` lists.
    #[test]
    fn a_call_in_an_expression_that_does_not_move_is_not_a_last_use() {
        for (body, last) in [
            ("a + b.f 2", true),
            ("a + read (ref (b.f 2))", false),
            ("a + String.len $\"{b.f 2}\"", false),
            ("a + [1, 2, 3, 4][b.f 2 % 4]", false),
            ("a + ((b.f 2) |> plus 1)", true),
            (
                "a + match (try { b.f 2 } with | e -> e) with | Ok n -> n | Error _ -> 6",
                false,
            ),
            (
                "let t = Tag { tag: 0 }\n    a + ({ t with tag = b.f 2 }).tag",
                false,
            ),
            (
                "match a with\n    | 1 when b.f 2 > 0 -> 1\n    | _ -> 0",
                false,
            ),
        ] {
            let body = format!("let a = b.f 1\n    {body}");
            assert_eq!(last_calls("Both", &body, true), [false, last], "{body}");
        }
    }

    #[test]
    fn a_read_at_the_position_of_a_called_field_vetoes_its_last_use() {
        let source = format!(
            "{RECORDS}def f :: own Both -> (i64 * (i64 -> i64)) = \\b -> (b.f 1, b.f)\n0\n"
        );
        let mut module = crate::analyze(&source).unwrap();
        let function = module.functions.iter_mut().find(|f| f.name == "f").unwrap();
        let TypedExprKind::Tuple(values) = &mut function.body.kind else {
            panic!("tuple")
        };
        values.reverse();
        let TypedExprKind::Call(callee, _) = &values[1].kind else {
            panic!("call")
        };
        let (position, callee) = (callee.span, callee.clone());
        let last_use = |module: &CheckedModule| {
            let function = module.functions.iter().find(|f| f.name == "f").unwrap();
            LastUses::analyze(function, module, true).moves_read(&callee)
        };
        assert!(last_use(&module));
        let function = module.functions.iter_mut().find(|f| f.name == "f").unwrap();
        let TypedExprKind::Tuple(values) = &mut function.body.kind else {
            panic!("tuple")
        };
        values[0].span = position;
        assert!(!last_use(&module));
    }

    #[test]
    fn copies_every_read_that_shares_a_position_with_a_copy() {
        let mut module =
            crate::analyze("def f :: [i64] -> ([i64] * [i64]) = \\xs -> (xs, xs)\n0").unwrap();
        let function = module.functions.iter_mut().find(|f| f.name == "f").unwrap();
        let TypedExprKind::Tuple(values) = &mut function.body.kind else {
            panic!("tuple")
        };
        values[1].span = values[0].span;
        let function = module.functions.iter().find(|f| f.name == "f").unwrap();
        assert!(LastUses::analyze(function, &module, false).reads.is_empty());
    }

    #[test]
    fn excessive_expression_depth_has_no_moves() {
        let mut module = crate::analyze("def f :: [i64] -> [i64] = \\xs -> xs\n0").unwrap();
        let function = module.functions.iter_mut().find(|f| f.name == "f").unwrap();
        for _ in 0..=crate::syntax::MAX_NESTING {
            function.body = TypedExpr {
                kind: TypedExprKind::Cast(Box::new(function.body.clone())),
                ty: function.body.ty.clone(),
                span: function.body.span,
            };
        }
        let function = module.functions.iter().find(|f| f.name == "f").unwrap();
        assert_eq!(
            LastUses::analyze(function, &module, false),
            LastUses::default()
        );
    }

    fn tail_move_flags(source: &str, name: &str) -> Vec<(String, bool, bool)> {
        fn walk(expr: &TypedExpr, last_uses: &LastUses, out: &mut Vec<(String, bool, bool)>) {
            if let TypedExprKind::Match(m) = &expr.kind {
                for arm in &m.arms {
                    for (binding, proj) in &arm.alternatives[0].bindings {
                        if list_tail_depth(proj, m.local.id).is_some() {
                            out.push((
                                binding.name.clone(),
                                last_uses.moves_binding(binding.span),
                                last_uses.views_readonly_copy(binding.id),
                            ));
                        }
                    }
                }
            }
            for child in expr.children() {
                walk(child, last_uses, out);
            }
        }
        let module = crate::analyze(source)
            .unwrap_or_else(|error| panic!("{source}\n{}: {}", error.code, error.message));
        let function = module.functions.iter().find(|f| f.name == name).unwrap();
        let last_uses = LastUses::analyze(function, &module, false);
        let mut out = Vec::new();
        walk(&function.body, &last_uses, &mut out);
        out
    }

    #[test]
    fn list_tail_handoff_decisions() {
        assert_eq!(
            tail_move_flags(
                "def rec sum :: own [|i64|] -> own i64 -> i64 = \\xs acc ->\n    match xs with\n    | [||] -> acc\n    | v :: rest -> sum rest (acc + v)\n0",
                "sum",
            ),
            vec![("rest".to_string(), true, false)]
        );
        // Live after the match: keeps the copy.
        assert_eq!(
            tail_move_flags(
                "def live_after :: own [|i64|] -> ([|i64|] * i64) = \\xs ->\n    match xs with\n    | [||] -> (xs, 0)\n    | _ :: rest -> (rest, xs.length)\n0",
                "live_after",
            ),
            vec![("rest".to_string(), false, false)]
        );
        // Live only in the exit arm of a loop: the cons arm still hands off `tail` (PR95).
        assert_eq!(
            tail_move_flags(
                "def loop_live_after :: own [|i64|] -> i64 = \\list ->\n    let mut todo = list\n    let mut total = 0\n    while let head :: tail = todo do\n        total += head\n        todo = tail\n    total + todo.length\n0",
                "loop_live_after",
            ),
            vec![("tail".to_string(), true, false)]
        );
        // Whole subject aliased with `as`: keeps the copy.
        assert_eq!(
            tail_move_flags(
                "def with_as :: own [|i64|] -> ([|i64|] * [|i64|]) = \\xs ->\n    match xs with\n    | [||] -> ([||], [||])\n    | (_ :: rest) as all -> (rest, all)\n0",
                "with_as",
            ),
            vec![("rest".to_string(), false, false)]
        );
        // Multiple alternatives (OR pattern): keeps the copy.
        assert_eq!(
            tail_move_flags(
                "def or_arm :: own [|i64|] -> [|i64|] = \\xs ->\n    match xs with\n    | [||] -> [||]\n    | (0 :: rest) | (1 :: rest) -> rest\n    | _ :: rest -> rest\n0",
                "or_arm",
            ),
            vec![
                ("rest".to_string(), false, false),
                ("rest".to_string(), true, false),
            ]
        );
        // Read-only tail stays a PR56 view (no handoff needed).
        assert_eq!(
            tail_move_flags(
                "def read_only :: own [|i64|] -> i64 = \\xs ->\n    match xs with\n    | [||] -> 0\n    | v :: rest -> v + List.len (ref rest)\n0",
                "read_only",
            ),
            vec![("rest".to_string(), false, true)]
        );
    }
}
