//! PB57: where the nodes of an inlined body come from.
//!
//! A pass that copies the body of a function into another body (`llvm_simplify`, `fusion_law`) gives
//! the copy an instance. The spans of the copy keep their offsets, and their `source` names the
//! instance instead of a file. Two things follow:
//!
//! - An analysis that keys its results by span (`last_use`, the drop plan) keeps the copies of one
//!   body apart, and apart from the body that they came from: the key is the span and the instance.
//! - For every node the emitter finds the function that it was written in, its place there, and the
//!   call that the copy replaced. A trap, a debug location, a coverage counter and an overflow site
//!   are the ones that the program has without the copy.
//!
//! Only the passes after the checks make instances, so the spans of a checked module name files.
//! What leaves the emitter (trap sites, debug locations, reports, diagnostics) names files again:
//! [`Inlined::written`] and [`Inlined::trap_position`] turn a span back.

use std::collections::{BTreeMap, BTreeSet};

use crate::check::{Type, TypedExpr, TypedExprKind};
use crate::diagnostic::{Diagnostic, Span};

/// The first `Span::source` that names an instance. A project has far fewer source files.
const FIRST: usize = usize::MAX / 2 + 1;

/// A copy of the body of a function in place of a call of it.
#[derive(Clone, Copy, Debug)]
struct Copy {
    callee: usize,
    /// Whether a trap of the callee reports the position of its caller (`traps::inherits_position`).
    inherits: bool,
    /// The call, as a span of the body that holds the copy.
    site: Span,
}

/// The nodes of one copy that have one source in the body of the callee, or the nodes that a
/// pass made at spans of one source.
#[derive(Clone, Copy, Debug)]
struct Instance {
    /// The copy; `None` for nodes that a pass made.
    copy: Option<usize>,
    /// The source of the spans before the pass: a file, or the instance of an earlier copy.
    inner: Option<usize>,
}

/// The function that a node was written in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Origin {
    /// The function whose body holds the node.
    Body,
    /// Another function, whose body a pass copied.
    Function(usize),
    /// No function: a pass made the node.
    Made,
}

/// A frame of the chain of copies around a node, for a debugger (`DILocation::inlinedAt`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Frame {
    /// The copy, which tells two copies at one call apart.
    pub copy: usize,
    /// The function whose body was copied.
    pub callee: usize,
    /// The call that the copy replaced, with the source that `Inlined::frames` reads on.
    pub site: Span,
}

/// The runtime value or storage of a parameter replaced during inlining without keeping a binding
/// slot of its own (GE35).
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum ParamValue {
    /// Value held by an enclosing local in the caller's local-ID space.
    Local(usize),
    /// Borrow (`ref` / `ref mut`) of an enclosing local in the caller's local-ID space.
    BorrowLocal { id: usize, pointee: Type },
    /// Compile-time integer constant (`Type::Integer`, `Char`, `Utf8Char`, `FixedPoint`).
    Int(u128),
    /// Compile-time floating-point constant (formatted as an LLVM literal).
    Float(String),
    /// Compile-time boolean constant.
    Bool(bool),
    /// Compile-time unit constant.
    Unit,
}

/// A replaced user parameter recorded on an inlined copy chain for `-g` debug info (GE35).
#[derive(Clone, Debug)]
pub(crate) struct InlinedParam {
    /// 1-based parameter position in the callee's parameter list (`DILocalVariable::arg`).
    pub arg: usize,
    pub name: String,
    /// Span of the parameter in the callee's source file.
    pub span: Span,
    pub ty: Type,
    pub value: ParamValue,
}

/// Extracts a zero-cost runtime value or storage reference from `expr` when it already exists at
/// inlined body entry without adding computation or allocation (GE35).
pub(crate) fn param_value_from_expr(expr: &TypedExpr) -> Option<ParamValue> {
    match &expr.kind {
        TypedExprKind::Local(id) => Some(ParamValue::Local(*id)),
        TypedExprKind::Borrow(inner, _) => match &inner.kind {
            TypedExprKind::Local(id) => Some(ParamValue::BorrowLocal {
                id: *id,
                pointee: inner.ty.clone(),
            }),
            _ => None,
        },
        TypedExprKind::Int(value) => Some(ParamValue::Int(*value)),
        TypedExprKind::Float(value) => Some(ParamValue::Float(value.clone())),
        TypedExprKind::Bool(value) => Some(ParamValue::Bool(*value)),
        TypedExprKind::Unit => Some(ParamValue::Unit),
        _ => None,
    }
}

/// The instances of a module, in the order that the passes made them.
#[derive(Clone, Debug, Default)]
pub(crate) struct Inlined {
    copies: Vec<Copy>,
    instances: Vec<Instance>,
    index: BTreeMap<(Option<usize>, Option<usize>), usize>,
    /// By function: the span of the body that it was checked with, where a pass gave the
    /// function a body with another span.
    bodies: BTreeMap<usize, Span>,
    /// With the integer overflow report: by the span of an operation of the checked code, the
    /// end of its left operand and the start of its right one (`llvm_overflow::operands`).
    operands: Operands,
    /// GE35: with `-g`, substituted user parameters keyed by copy chain (`[inner, ..., outer]`)
    /// in the enclosing function's local-ID space. Empty when `-g` is off.
    params: BTreeMap<Vec<usize>, Vec<InlinedParam>>,
}

/// See `Inlined::operands`; `None` for a span that two operations with other operands share.
pub(crate) type Operands = BTreeMap<(Option<usize>, usize, usize), Option<(usize, usize)>>;

impl Inlined {
    /// A new copy of the body of `callee` in place of the call at `site`.
    pub(crate) fn copy(&mut self, callee: usize, inherits: bool, site: Span) -> usize {
        self.copies.push(Copy {
            callee,
            inherits,
            site,
        });
        self.copies.len() - 1
    }

    fn instance(&mut self, copy: Option<usize>, inner: Option<usize>) -> usize {
        let instances = &mut self.instances;
        FIRST
            + *self.index.entry((copy, inner)).or_insert_with(|| {
                instances.push(Instance { copy, inner });
                instances.len() - 1
            })
    }

    /// `span` of the body of the callee, as a span of `copy`.
    pub(crate) fn placed(&mut self, copy: usize, span: Span) -> Span {
        Span {
            source: Some(self.instance(Some(copy), span.source)),
            ..span
        }
    }

    /// The span of a node that a pass makes at `span`: it traps where `span` does, and it belongs
    /// to no function, so no report counts it as code of the program.
    pub(crate) fn made(&mut self, span: Span) -> Span {
        Span {
            source: Some(self.instance(None, span.source)),
            ..span
        }
    }

    /// Gives every node and every binding of `body`, a body of the callee, its span in `copy`.
    pub(crate) fn place(&mut self, copy: usize, body: &mut TypedExpr) {
        body.span = self.placed(copy, body.span);
        match &mut body.kind {
            TypedExprKind::Block { bindings, .. } => {
                for (local, _) in bindings {
                    local.span = self.placed(copy, local.span);
                }
            }
            TypedExprKind::ForRange(range) => {
                range.local.span = self.placed(copy, range.local.span);
            }
            TypedExprKind::ForEach(each) => {
                each.owner.span = self.placed(copy, each.owner.span);
                each.local.span = self.placed(copy, each.local.span);
            }
            TypedExprKind::Match(matched) => {
                matched.local.span = self.placed(copy, matched.local.span);
                for arm in &mut matched.arms {
                    for alternative in &mut arm.alternatives {
                        for step in &mut alternative.steps {
                            if let crate::check::PatternStep::Bind(local, _) = step {
                                local.span = self.placed(copy, local.span);
                            }
                        }
                        for (binding, _) in &mut alternative.bindings {
                            binding.span = self.placed(copy, binding.span);
                        }
                    }
                }
            }
            _ => {}
        }
        body.try_for_each_child_mut(&mut |child| {
            self.place(copy, child);
            Ok(())
        })
        .expect("placing a span does not fail");
    }

    /// Notes that a pass replaces the body of `function`, which had the span `old`, by one with
    /// the span `new`.
    pub(crate) fn keep_body(&mut self, function: usize, old: Span, new: Span) {
        if old != new {
            self.bodies.entry(function).or_insert(old);
        }
    }

    /// The span of the body that `function` was checked with; `current` is the span of the body
    /// that it has now.
    pub(crate) fn body_span(&self, function: usize, current: Span) -> Span {
        self.bodies.get(&function).copied().unwrap_or(current)
    }

    /// Keeps the operands of the checked code, which the passes after the checks move.
    pub(crate) fn keep_operands(&mut self, operands: Operands) {
        self.operands = operands;
    }

    /// The text between the operands of the operation at `span` in the checked code: the end of
    /// the left operand and the start of the right one. `None` where the passes moved nothing,
    /// or where the span does not tell the operation.
    pub(crate) fn operands(&self, span: Span) -> Option<(usize, usize)> {
        let written = self.written(span);
        *self
            .operands
            .get(&(written.source, written.start, written.end))?
    }

    fn entry(&self, source: Option<usize>) -> Option<Instance> {
        self.instances.get(source?.checked_sub(FIRST)?).copied()
    }

    /// Whether the source of `span` is an instance.
    pub(crate) fn is_instance(&self, span: Span) -> bool {
        self.entry(span.source).is_some()
    }

    /// `span` in the file that the node was written in.
    pub(crate) fn written(&self, mut span: Span) -> Span {
        while let Some(instance) = self.entry(span.source) {
            span.source = instance.inner;
        }
        span
    }

    /// `diagnostic` with its spans in the files that the code was written in: what the emitter
    /// reports about the code of a copy names the file.
    pub(crate) fn written_diagnostic(&self, mut diagnostic: Diagnostic) -> Diagnostic {
        diagnostic.span = self.written(diagnostic.span);
        for related in &mut diagnostic.related {
            related.span = self.written(related.span);
        }
        diagnostic
    }

    /// Whether `body` has a node of a copy of a function that `counted` holds for.
    pub(crate) fn has_copy_of(&self, body: &TypedExpr, counted: impl Fn(usize) -> bool) -> bool {
        if self.copies.is_empty() {
            return false;
        }
        let mut pending = vec![body];
        while let Some(expression) = pending.pop() {
            if let Origin::Function(id) = self.origin(expression.span)
                && counted(id)
            {
                return true;
            }
            pending.extend(expression.children());
        }
        false
    }

    /// The function that the node at `span` was written in.
    pub(crate) fn origin(&self, span: Span) -> Origin {
        let mut origin = Origin::Body;
        let mut source = span.source;
        while let Some(instance) = self.entry(source) {
            match instance.copy {
                Some(copy) => origin = Origin::Function(self.copies[copy].callee),
                None => return Origin::Made,
            }
            source = instance.inner;
        }
        origin
    }

    /// The position that a trap of the node at `span` reports in a body that reports its own
    /// positions, and whether it reports that position in a body that inherits its caller's too.
    pub(crate) fn trap_position(&self, span: Span) -> (Span, bool) {
        if !self.is_instance(span) {
            return (span, false);
        }
        match self.position(span, true) {
            Some(own) => (own, true),
            None => (
                self.position(span, false)
                    .expect("a body that reports its own positions has one for every node"),
                false,
            ),
        }
    }

    /// The position that a trap of the node at `span` reports, `None` for the position of the
    /// caller of the body. `inherits` tells whether the body that holds the node inherits.
    fn position(&self, span: Span, inherits: bool) -> Option<Span> {
        let Some(instance) = self.entry(span.source) else {
            return (!inherits).then_some(span);
        };
        let within = Span {
            source: instance.inner,
            ..span
        };
        let Some(copy) = instance.copy else {
            return self.position(within, inherits);
        };
        let copy = self.copies[copy];
        self.position(within, copy.inherits)
            .or_else(|| self.position(copy.site, inherits))
    }

    /// The copy chain (`[copy, ...outer_copies]`) for a copy inserted at `site`.
    pub(crate) fn copy_chain(&self, copy: usize, site: Span) -> Vec<usize> {
        let mut chain = vec![copy];
        chain.extend(self.frames(site).into_iter().map(|frame| frame.copy));
        chain
    }

    /// Records replaced parameters for `chain` in a `-g` build (GE35).
    pub(crate) fn record_params(&mut self, chain: Vec<usize>, params: Vec<InlinedParam>) {
        if params.is_empty() {
            return;
        }
        let entry = self.params.entry(chain).or_default();
        for param in params {
            if !entry.iter().any(|existing| existing.arg == param.arg) {
                entry.push(param);
            }
        }
    }

    /// Returns any replaced parameters recorded for `chain` (GE35).
    pub(crate) fn params_for(&self, chain: &[usize]) -> Option<&[InlinedParam]> {
        self.params.get(chain).map(Vec::as_slice)
    }

    /// Whether any replaced inlined parameters have been recorded (always `false` without `-g`).
    pub(crate) fn has_params(&self) -> bool {
        !self.params.is_empty()
    }

    /// Propagates recorded parameters of inner copies inside `source_body` (before `place`) into
    /// `outer_copy` at `outer_site`, remapping local IDs through `remap` and `resolve_subst`.
    pub(crate) fn remap_nested_params(
        &mut self,
        outer_copy: usize,
        outer_site: Span,
        source_body: &TypedExpr,
        remap: &BTreeMap<usize, usize>,
        resolve_subst: impl Fn(usize) -> Option<Option<ParamValue>>,
    ) {
        if self.params.is_empty() {
            return;
        }
        let mut seen_instances = BTreeSet::new();
        let mut pending = vec![source_body];
        while let Some(expr) = pending.pop() {
            if let Some(source) = expr.span.source
                && self.entry(Some(source)).is_some()
            {
                seen_instances.insert(source);
            }
            pending.extend(expr.children());
        }
        if seen_instances.is_empty() {
            return;
        }
        let mut inner_chains = BTreeSet::new();
        for inst in seen_instances {
            let frames = self.frames(Span {
                source: Some(inst),
                start: 0,
                end: 0,
            });
            for start in 0..frames.len() {
                let chain: Vec<usize> = frames[start..].iter().map(|frame| frame.copy).collect();
                if self.params.contains_key(&chain) {
                    inner_chains.insert(chain);
                }
            }
        }
        if inner_chains.is_empty() {
            return;
        }
        let outer_chain = self.copy_chain(outer_copy, outer_site);
        let mut additions = Vec::new();
        for inner_chain in inner_chains {
            let mut remapped = Vec::new();
            for param in &self.params[&inner_chain] {
                let value = match &param.value {
                    ParamValue::Local(id) => {
                        let new_id = remap.get(id).copied().unwrap_or(*id);
                        match resolve_subst(new_id) {
                            None => ParamValue::Local(new_id),
                            Some(Some(val)) => val,
                            Some(None) => continue,
                        }
                    }
                    ParamValue::BorrowLocal { id, pointee } => {
                        let new_id = remap.get(id).copied().unwrap_or(*id);
                        match resolve_subst(new_id) {
                            None => ParamValue::BorrowLocal {
                                id: new_id,
                                pointee: pointee.clone(),
                            },
                            Some(Some(ParamValue::Local(outer_id))) => ParamValue::BorrowLocal {
                                id: outer_id,
                                pointee: pointee.clone(),
                            },
                            Some(_) => continue,
                        }
                    }
                    other => other.clone(),
                };
                remapped.push(InlinedParam {
                    arg: param.arg,
                    name: param.name.clone(),
                    span: param.span,
                    ty: param.ty.clone(),
                    value,
                });
            }
            if !remapped.is_empty() {
                let mut combined = inner_chain;
                combined.extend_from_slice(&outer_chain);
                additions.push((combined, remapped));
            }
        }
        for (chain, params) in additions {
            self.record_params(chain, params);
        }
    }

    /// The copies around the node at `span`, from the one that holds it outwards: the node is
    /// code of the first frame's callee, and the call of each frame is code of the callee of the
    /// frame after it, or of the body that holds the node for the last frame.
    pub(crate) fn frames(&self, span: Span) -> Vec<Frame> {
        let mut frames = Vec::new();
        self.push_frames(span, &mut frames);
        frames
    }

    fn push_frames(&self, span: Span, frames: &mut Vec<Frame>) {
        let Some(instance) = self.entry(span.source) else {
            return;
        };
        // The copies that the body of the callee already had are inside this one.
        self.push_frames(
            Span {
                source: instance.inner,
                ..span
            },
            frames,
        );
        if let Some(id) = instance.copy {
            let copy = self.copies[id];
            frames.push(Frame {
                copy: id,
                callee: copy.callee,
                site: copy.site,
            });
            self.push_frames(copy.site, frames);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(start: usize, source: usize) -> Span {
        Span {
            start,
            end: start + 1,
            source: Some(source),
        }
    }

    #[test]
    fn a_copy_keeps_offsets_and_names_its_instance() {
        let mut inlined = Inlined::default();
        let first = inlined.copy(7, true, at(10, 0));
        let second = inlined.copy(7, true, at(20, 0));
        let node = at(3, 1);
        let (a, b) = (inlined.placed(first, node), inlined.placed(second, node));
        assert_eq!((a.start, a.end), (node.start, node.end));
        assert_ne!(a.source, b.source);
        assert_eq!(inlined.placed(first, node), a);
        assert_eq!(inlined.written(a), node);
        assert_eq!(inlined.origin(a), Origin::Function(7));
        assert_eq!(inlined.origin(node), Origin::Body);
        assert!(!inlined.is_instance(node));
    }

    #[test]
    fn a_trap_reports_the_call_of_an_inheriting_callee() {
        let mut inlined = Inlined::default();
        // A user function calls a standard function at 10, whose body calls another one at 3.
        let outer = inlined.copy(1, true, at(10, 0));
        let call = inlined.placed(outer, at(3, 1));
        let inner = inlined.copy(2, true, call);
        let node = inlined.placed(inner, at(5, 2));
        assert_eq!(inlined.trap_position(node), (at(10, 0), false));
        assert_eq!(inlined.trap_position(at(4, 0)), (at(4, 0), false));
        // The body of a callback that the inner body calls reports its own position, also where
        // the body around it inherits.
        let call = inlined.placed(inner, at(6, 2));
        let callback = inlined.copy(3, false, call);
        let body = inlined.placed(callback, at(8, 0));
        assert_eq!(inlined.trap_position(body), (at(8, 0), true));
    }

    #[test]
    fn a_copy_of_a_body_with_copies_keeps_the_inner_calls() {
        let mut inlined = Inlined::default();
        // The user function `wrapper` (source 1) calls a standard function at 3.
        let inner = inlined.copy(2, true, at(3, 1));
        let node = inlined.placed(inner, at(5, 2));
        // A later round copies the body of `wrapper` into its caller, at 10 of source 0.
        let outer = inlined.copy(1, false, at(10, 0));
        let moved = inlined.placed(outer, node);
        assert_eq!(inlined.written(moved), at(5, 2));
        assert_eq!(inlined.origin(moved), Origin::Function(2));
        // The trap is at the call inside `wrapper`, as it is without the copies.
        assert_eq!(inlined.trap_position(moved), (at(3, 1), true));
        assert_eq!(
            inlined.frames(moved),
            [
                Frame {
                    copy: inner,
                    callee: 2,
                    site: at(3, 1)
                },
                Frame {
                    copy: outer,
                    callee: 1,
                    site: at(10, 0)
                },
            ]
        );
    }

    #[test]
    fn a_made_node_traps_where_its_span_does_and_has_no_function() {
        let mut inlined = Inlined::default();
        let copy = inlined.copy(1, true, at(10, 0));
        let base = inlined.placed(copy, at(3, 1));
        let made = inlined.made(base);
        assert_eq!(inlined.origin(made), Origin::Made);
        assert_eq!(inlined.trap_position(made), inlined.trap_position(base));
        assert_eq!(inlined.written(made), at(3, 1));
        let plain = inlined.made(at(4, 0));
        assert_eq!(inlined.trap_position(plain), (at(4, 0), false));
        assert_eq!(inlined.origin(plain), Origin::Made);
    }
}
