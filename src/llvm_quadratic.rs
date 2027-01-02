//! GE20: the appends, array copies and list indexes that make a loop or a recursion of a user
//! module take quadratic time, for `W1016` (`--warn perf`).
//!
//! Each site costs the length of a value that grows or is walked once per round, and no
//! transformation of an optimized native build takes that cost away:
//!
//! - an append to a `string` or `['a]` local in a loop that the accumulator promotion (PS01)
//!   refuses ([`accumulate::kept_appends`], read from the module that [`lower_std_builders`] lowers
//!   as `-O1`..`-O3` do, where a fold with an inlined folder is the loop that it runs as);
//! - a self call that passes one of its parameters on with something appended, in a function whose
//!   self calls all jump, so that the parameter is the accumulator of a loop that the promotion
//!   does not follow (PS01 D4);
//! - a self call that copies what a fixed number of elements leaves of an owned array parameter,
//!   where no rule passes the part as a view (PS03, [`crate::self_tail::effective_plan`]);
//! - an index into a list, which walks the chunks from the head, that moves with a counter of a loop
//!   or of a self-tail recursion while the list stays the same ([`moves_with`]), excluding unmutated
//!   locals initialized in the same function from a single-chunk constructor (GE31).
//!
//! A starting position is reported once, however many specializations hold the site and however
//! many indexes of a nested list start there (`grid[i][j]`). A build that keeps the exact-size
//! appends of every loop (`-O0`, `-Os`, `-Oz`, a WebAssembly heap with a limit) runs more
//! quadratic appends than the sites say: they describe the optimized native build.

use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet};

use crate::check::{
    Builtin, CheckedFunction, CheckedModule, ModuleOrigin, Type, TypedExpr, TypedExprKind,
};
use crate::diagnostic::Span;
use crate::self_tail::{self, ParamRole, WrapAdoption};
use crate::syntax::BinaryOp;

use super::emitter_expr::GuaranteedTailContext;
use super::{
    FUSION_ROUNDS, Instrumentation, accumulate, call_specialization, escape, facts, fusion_law,
    io_direct, lower_std_builders, tail_scratch,
};

/// What a quadratic site does on every round.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Quadratic {
    /// A loop builds the whole array again to append to it.
    ArrayAppend,
    /// A loop builds the whole string again to append to it.
    StringAppend,
    /// A self call passes its array parameter on with elements appended.
    ArrayAppendInSelfCall,
    /// A self call passes its string parameter on with text appended.
    StringAppendInSelfCall,
    /// A self call copies the rest of its owned array parameter.
    ArrayPartCopy,
    /// A loop or a self-tail recursion indexes one list by what it steps.
    ListIndex,
}

/// One quadratic site of a user module.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Site {
    pub span: Span,
    pub kind: Quadratic,
}

/// The quadratic sites of the user modules of `module`, once per position and in source order.
pub(crate) fn sites(module: &CheckedModule) -> Vec<Site> {
    let users = || {
        module
            .functions
            .iter()
            .enumerate()
            .filter(|(_, function)| function.origin.module == ModuleOrigin::User)
    };
    let sources: BTreeSet<_> = users().map(|(_, function)| function.span.source).collect();
    let mut sites = Vec::new();
    // As `tsuzuri build -O3` lowers: without `--trap-info`, the folds of the standard library are
    // inlined into the loops that they run as.
    let instrumentation = Instrumentation {
        simplify: true,
        ..Instrumentation::default()
    };
    let (lowered, _) = lower_std_builders(module, instrumentation, false, FUSION_ROUNDS);
    for (span, ty) in accumulate::kept_appends(&lowered) {
        // An inlined body is reported where it was written (PB57): a lambda in its user module, and a
        // body of the standard library in no user module.
        let span = lowered.inlined.written(span);
        if span.end > span.start && sources.contains(&span.source) {
            let kind = if ty == Type::String {
                Quadratic::StringAppend
            } else {
                Quadratic::ArrayAppend
            };
            sites.push(Site { span, kind });
        }
    }
    let consuming_calls = !io_direct::watches(module);
    let no_alloc_functions = self_tail::no_alloc_functions(module);
    let tail_groups = escape::tail_groups(module);
    let mut tail_reusable_byval = facts::tail_reusable_byval_params(module, &tail_groups, false);
    let tail_scratch =
        tail_scratch::plan(module, &tail_groups, false, false, &mut tail_reusable_byval);
    let tail_ctx = GuaranteedTailContext {
        module,
        tail_groups: &tail_groups,
        tail_reusable_byval: &tail_reusable_byval,
        tail_scratch: &tail_scratch,
        multiversion: false,
    };
    let types = module.types();
    let mut indexed = BTreeMap::new();
    for (id, function) in users() {
        let mutated = call_specialization::mutated_locals(function);
        let owns_array = function
            .parameters
            .iter()
            .any(|parameter| matches!(parameter.ty, Type::Array(_)));
        let calls = self_calls(id, &function.body, module);
        let passed = |index: usize| calls.iter().map(move |arguments| arguments[index]);
        let mut rounds = Vec::new();
        if owns_array || !calls.is_empty() {
            let plain = self_tail::plan(id, function, &types);
            let no_borrowed = vec![false; function.parameters.len()];
            let has_guaranteed_tail =
                tail_ctx.has_guaranteed_tail_in(id, plain.as_ref(), &no_borrowed, &function.body);
            let adoption = WrapAdoption {
                has_guaranteed_tail,
                consuming_calls,
                overflow_counted: false,
                wasm_limited_heap: false,
                no_alloc_functions: &no_alloc_functions,
                allow_generic: false,
                node_budget: None,
            };
            let plan = self_tail::effective_plan(id, function, module, &mutated, adoption);
            if owns_array {
                sites.extend(plan.copied_parts().iter().copied().map(|span| Site {
                    span,
                    kind: Quadratic::ArrayPartCopy,
                }));
            }
            if plan.has_jumps() {
                let mut varying = BTreeSet::new();
                fusion_law::collect_inner_decls(&function.body, &mut varying);
                let mut stepped = BTreeSet::new();
                for (index, parameter) in function.parameters.iter().enumerate() {
                    if plan.param_role(index) != ParamRole::Carried {
                        continue;
                    }
                    varying.insert(parameter.id);
                    if passed(index).all(|argument| {
                        is_local(argument, parameter.id) || steps(argument, parameter.id)
                    }) {
                        stepped.insert(parameter.id);
                    }
                }
                rounds.push(Round { stepped, varying });
                // Every self call jumps: the function is a loop, and a parameter that every call
                // passes on from its own value is an accumulator of that loop.
                if !plan.has_non_jump_self() {
                    for (index, parameter) in function.parameters.iter().enumerate() {
                        let grows = passed(index).all(|argument| {
                            call_specialization::mentions_local(argument, parameter.id)
                        });
                        if !grows {
                            continue;
                        }
                        for argument in passed(index) {
                            if accumulate::appends_to(argument, parameter.id, module) {
                                let kind = if argument.ty == Type::String {
                                    Quadratic::StringAppendInSelfCall
                                } else {
                                    Quadratic::ArrayAppendInSelfCall
                                };
                                sites.push(Site {
                                    span: argument.span,
                                    kind,
                                });
                            }
                        }
                    }
                }
            }
        }
        let mut reader = Reader {
            module,
            function_id: id,
            mutated: &mutated,
            single_chunk: BTreeSet::new(),
            indexed: &mut indexed,
            sites: &mut sites,
        };
        reader.visit(&function.body, &mut rounds);
    }
    // One site per starting position, which is what a warning shows: the specializations of a
    // function report the same span, and of the indexes `grid[i]` and `grid[i][j]`, which start
    // together, the whole access stays.
    sites.sort_by_key(|site| (site.span.source, site.span.start, Reverse(site.span.end)));
    sites.dedup_by_key(|site| (site.span.source, site.span.start));
    sites
}

/// The arguments of the saturated self calls in the body of the function `id`, by call.
fn self_calls<'a>(
    id: usize,
    body: &'a TypedExpr,
    module: &CheckedModule,
) -> Vec<Vec<&'a TypedExpr>> {
    let mut calls = Vec::new();
    let mut pending = vec![body];
    while let Some(expr) = pending.pop() {
        if let Some(call) = call_specialization::as_saturated_direct_call(expr, module)
            && call.function == id
        {
            calls.push(call.arguments);
        }
        pending.extend(expr.children());
    }
    calls
}

fn is_local(expr: &TypedExpr, local: usize) -> bool {
    matches!(expr.kind, TypedExprKind::Local(id) if id == local)
}

/// Whether `value` is `local` moved by an amount that does not read it: `local + step`,
/// `step + local` or `local - step`, also under `@checked`.
fn steps(value: &TypedExpr, local: usize) -> bool {
    let free = |expr: &TypedExpr| !call_specialization::mentions_local(expr, local);
    match &value.kind {
        TypedExprKind::Checked(inner) => steps(inner, local),
        TypedExprKind::Binary(BinaryOp::Add, left, right) => {
            (is_local(left, local) && free(right)) || (is_local(right, local) && free(left))
        }
        TypedExprKind::Binary(BinaryOp::Subtract, left, right) => {
            is_local(left, local) && free(right)
        }
        _ => false,
    }
}

/// Whether `index` is a counter of `stepped`, or a sum, a difference or a product of an operand that
/// moves with one and an operand that reads none (`i + 1`, `xs.length - i`, `row * width + i`). Any
/// other index may stay near the head of the list on every round (`i % 2`, `i - i`, `i as i8u`, a table
/// look-up).
fn moves_with(index: &TypedExpr, stepped: &BTreeSet<usize>) -> bool {
    let free = |expr: &TypedExpr| {
        !stepped
            .iter()
            .any(|&local| call_specialization::mentions_local(expr, local))
    };
    match &index.kind {
        TypedExprKind::Local(id) => stepped.contains(id),
        // A cast to fewer bits keeps the index below a bound.
        TypedExprKind::Cast(inner) => {
            let widens = matches!(
                (&inner.ty, &index.ty),
                (Type::Integer(from, _), Type::Integer(to, _)) if to >= from
            );
            widens && moves_with(inner, stepped)
        }
        TypedExprKind::Checked(inner)
        | TypedExprKind::SaturatingIndex(inner)
        | TypedExprKind::FromEnd { offset: inner, .. } => moves_with(inner, stepped),
        TypedExprKind::Binary(
            BinaryOp::Add | BinaryOp::Subtract | BinaryOp::Multiply,
            left,
            right,
        ) => {
            (moves_with(left, stepped) && free(right)) || (moves_with(right, stepped) && free(left))
        }
        _ => false,
    }
}

/// Notes for every local that `expr` assigns as a whole whether all its assignments are [`steps`].
fn assignments(expr: &TypedExpr, stepped: &mut BTreeMap<usize, bool>) {
    if let TypedExprKind::Assign(place, value) = &expr.kind
        && let TypedExprKind::Local(id) = place.kind
    {
        *stepped.entry(id).or_insert(true) &= steps(value, id);
    }
    for child in expr.children() {
        assignments(child, stepped);
    }
}

/// A `for` over a range, a `while`, or the body of a function whose self-tail calls jump: what
/// runs once per round.
struct Round {
    /// The counters that every round moves by a step ([`steps`]): the counter of a `for`, the
    /// locals that a `while` assigns, the parameters that the self calls pass on.
    stepped: BTreeSet<usize>,
    /// The locals that do not hold one value for all the rounds: what the round declares, and
    /// the parameters that a self-tail call changes.
    varying: BTreeSet<usize>,
}

impl Round {
    fn of_loop(expr: &TypedExpr) -> Option<Self> {
        let mut varying = BTreeSet::new();
        fusion_law::collect_inner_decls(expr, &mut varying);
        let stepped = match &expr.kind {
            TypedExprKind::ForRange(range) => BTreeSet::from([range.local.id]),
            TypedExprKind::While { .. } => {
                let mut assigned = BTreeMap::new();
                assignments(expr, &mut assigned);
                assigned
                    .into_iter()
                    .filter_map(|(local, steps)| {
                        (steps && !varying.contains(&local)).then_some(local)
                    })
                    .collect()
            }
            _ => return None,
        };
        Some(Self { stepped, varying })
    }
}

fn is_list(ty: &Type) -> bool {
    match ty {
        Type::Reference(inner, _) => is_list(inner),
        Type::List(_) => true,
        _ => false,
    }
}

/// The local that the list `expr` is, is borrowed from or is a field of.
fn list_root(expr: &TypedExpr) -> Option<usize> {
    match &expr.kind {
        TypedExprKind::Borrow(inner, false) | TypedExprKind::BorrowOperand(inner) => {
            call_specialization::place_root(inner)
        }
        _ => call_specialization::place_root(expr),
    }
}

/// The list and the index of `expr` if it is `list[index]`.
fn list_index(expr: &TypedExpr) -> Option<(&TypedExpr, &TypedExpr)> {
    match &expr.kind {
        TypedExprKind::Index(list, index) if is_list(&list.ty) => Some((list, index)),
        _ => None,
    }
}

/// The parameters `(index, list)` of `function` if its body reads `list[index]`, as `List.item`
/// and `List.try_item` do: a call of the function is an index into the list.
fn indexed_parameters(function: &CheckedFunction) -> Option<(usize, usize)> {
    let position = |local| {
        function
            .parameters
            .iter()
            .position(|parameter| parameter.id == local)
    };
    let mut pending = vec![&function.body];
    while let Some(expr) = pending.pop() {
        if let Some((list, index)) = list_index(expr)
            && let TypedExprKind::Local(index) = index.kind
            && let Some(found) = position(index).zip(list_root(list).and_then(position))
        {
            return Some(found);
        }
        pending.extend(expr.children());
    }
    None
}

/// The local that `expr` names directly (through shared borrows or dereferences, without field or
/// index projections). Used to distinguish a local known to hold a single-chunk list from a field
/// or nested element whose chunk count is unknown (GE31 Phase 3).
fn direct_list_local(expr: &TypedExpr) -> Option<usize> {
    match &expr.kind {
        TypedExprKind::Local(id) => Some(*id),
        TypedExprKind::Borrow(inner, false)
        | TypedExprKind::BorrowOperand(inner)
        | TypedExprKind::Dereference(inner)
        | TypedExprKind::ReferenceOperand(inner) => direct_list_local(inner),
        _ => None,
    }
}

/// Whether `expr` evaluates to a single-chunk list whose indexed access is O(1) (GE31 Phase 3):
/// `new [|T|](n, f)`, a list literal `[|...|]`, `Array.to_list`, `List.map`, `List.mapr`,
/// `List.rev`, a standard-library wrapper whose body is directly `NewList` / `List` (such as
/// `List.init` or `List.replicate`), or an unmutated local already known to be single-chunk.
fn is_single_chunk_list(
    expr: &TypedExpr,
    module: &CheckedModule,
    single_chunk: &BTreeSet<usize>,
) -> bool {
    if !is_list(&expr.ty) {
        return false;
    }
    match &expr.kind {
        TypedExprKind::NewList(..) | TypedExprKind::List(..) => true,
        TypedExprKind::NewLiteral(inner)
        | TypedExprKind::Borrow(inner, false)
        | TypedExprKind::BorrowOperand(inner)
        | TypedExprKind::Dereference(inner)
        | TypedExprKind::ReferenceOperand(inner) => {
            is_single_chunk_list(inner, module, single_chunk)
        }
        TypedExprKind::Local(id) => single_chunk.contains(id),
        TypedExprKind::Block { result, .. } => is_single_chunk_list(result, module, single_chunk),
        TypedExprKind::If {
            then_branch,
            else_branch,
            ..
        } => {
            is_single_chunk_list(then_branch, module, single_chunk)
                && is_single_chunk_list(else_branch, module, single_chunk)
        }
        TypedExprKind::Call(..) | TypedExprKind::Binary(BinaryOp::Pipe, _, _) => {
            let mut head = expr;
            loop {
                match &head.kind {
                    TypedExprKind::Call(callee, _) => head = callee,
                    TypedExprKind::Binary(BinaryOp::Pipe, _, rhs) => head = rhs,
                    _ => break,
                }
            }
            if matches!(
                crate::kg::sites::called_builtin(module, head),
                Some(
                    Builtin::ArrayToList
                        | Builtin::ListMap
                        | Builtin::ListMapRef
                        | Builtin::ListReverse
                )
            ) {
                return true;
            }
            if let Some(call) = call_specialization::as_saturated_direct_call(expr, module) {
                let target = &module.functions[call.function];
                if target.origin.module != ModuleOrigin::User
                    && matches!(
                        target.body.kind,
                        TypedExprKind::NewList(..) | TypedExprKind::List(..)
                    )
                {
                    return true;
                }
            }
            false
        }
        _ => false,
    }
}

struct Reader<'a> {
    module: &'a CheckedModule,
    function_id: usize,
    mutated: &'a BTreeSet<usize>,
    /// Unmutated locals of the current function initialized from a single-chunk list constructor.
    single_chunk: BTreeSet<usize>,
    /// [`indexed_parameters`] of the functions that the bodies call, by function.
    indexed: &'a mut BTreeMap<usize, Option<(usize, usize)>>,
    sites: &'a mut Vec<Site>,
}

impl Reader<'_> {
    fn visit(&mut self, expr: &TypedExpr, rounds: &mut Vec<Round>) {
        if let TypedExprKind::Block { bindings, result } = &expr.kind {
            for (local, value) in bindings {
                self.visit(value, rounds);
                if !self.mutated.contains(&local.id)
                    && is_single_chunk_list(value, self.module, &self.single_chunk)
                {
                    self.single_chunk.insert(local.id);
                }
            }
            self.visit(result, rounds);
            return;
        }
        let item = list_index(expr).or_else(|| {
            let call = call_specialization::as_saturated_direct_call(expr, self.module)?;
            if call.function == self.function_id {
                return None;
            }
            let (index, list) = (*self
                .indexed
                .entry(call.function)
                .or_insert_with(|| indexed_parameters(&self.module.functions[call.function])))?;
            Some((call.arguments[list], call.arguments[index]))
        });
        if let Some((list, index)) = item
            && let Some(root) = list_root(list)
            && !self.mutated.contains(&root)
            && !direct_list_local(list).is_some_and(|id| self.single_chunk.contains(&id))
            && rounds
                .iter()
                .any(|round| !round.varying.contains(&root) && moves_with(index, &round.stepped))
        {
            self.sites.push(Site {
                span: expr.span,
                kind: Quadratic::ListIndex,
            });
        }
        let round = Round::of_loop(expr);
        let entered = round.is_some();
        rounds.extend(round);
        for child in expr.children() {
            self.visit(child, rounds);
        }
        if entered {
            rounds.pop();
        }
    }
}
