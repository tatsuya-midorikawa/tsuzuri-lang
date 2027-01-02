//! Per-function self-tail-call plan shared by code generation, range analysis, and the knowledge
//! graph (PR69 D3).
//!
//! Decides once per function body, from the typed IR and signature alone, which tail-position
//! direct self-calls jump back to `%loop`, how each parameter is passed at each call, and whether
//! any other reference to the function exists inside its own body.

use std::collections::{BTreeMap, BTreeSet};

use crate::check::{
    Builtin, CheckedFunction, CheckedModule, FunctionRef, Local, PatternStep, Type, TypeContext,
    TypedExpr, TypedExprKind, TypedMatch,
};
use crate::diagnostic::Span;
use crate::llvm::call_specialization::builtin_wrapper;
use crate::syntax::BinaryOp;

/// Address key identifying an expression node in the body of its function (same scheme as
/// `ranges::address`). Used only for membership lookup, never to order emitted IR.
pub(crate) fn address(expression: &TypedExpr) -> usize {
    std::ptr::from_ref(expression).addr()
}

/// How a single argument of a jumping self-tail call passes its corresponding parameter.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ParamPass {
    /// Evaluated normally (including non-loan-carrying values and resliced views).
    Evaluated,
    /// Rule 2 (captured `let rec` parameter) or rule 3 (PR35 immutable shared borrow `ref T`,
    /// directly or through `&*` reborrows of the same type) forwarded unchanged.
    SharedBorrow,
    /// Rule 4 (PR69 Phase 4, D1): immutable function-value carrier parameter forwarded unchanged
    /// (argument evaluation skipped; kept alive in `borrowed_locals` during sibling evaluations).
    FunctionCarrier,
    /// Rule 5 (PR69 Phase 5, D8): immutable `ref mut T` parameter (where `T` carries no loans)
    /// forwarded unchanged (argument evaluation skipped).
    ExclusiveBorrow,
    /// Rule 7 (PS02): a suffix of the list behind an immutable `ref [|T|]` parameter (`ref rest`
    /// of a `_ :: rest` pattern). The jump copies the suffix descriptor into one slot of the frame
    /// and the next round reads the parameter through that slot.
    ListView,
    /// Rule 8 (PS03): a part of the array of an immutable owned `[T]` parameter that the function
    /// only reads in place (the `rest` of an array pattern, or a slice), copied into that same
    /// parameter. The next round reads the part where it lies; the frame keeps the whole array in
    /// a slot of its own and frees it at its exits.
    ArrayView,
}

/// Whether a parameter stays unchanged across all jumping self-tail calls of its function.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ParamRole {
    Invariant,
    Carried,
}

/// The deferred order-preserving operation family of a `Wrap::Defer` loop (PS25 Phase 2).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum DeferKind {
    /// Binary float (`f16`/`f32`/`f64`) `+`, `*`, `-`, `/`.
    Float,
    /// `@checked` integer `+`, `*`, `-`, `/`.
    Checked,
    /// Overflow-report-enabled integer `+`, `*`.
    Reported,
}

/// Policy flags controlling which `Wrap` shapes `plan_wrapped` accepts (PS25).
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct WrapOptions {
    /// Whether integer `+` and `*` must report per-operation overflow (A23).
    pub(crate) overflow_counted: bool,
    /// Whether Phase 2 heap-spilling deferred operand loops are permitted (`false` for `@no_alloc`
    /// functions or limited-heap WebAssembly).
    pub(crate) allow_defer: bool,
}

/// Inputs for the single shared wrapped self-call adoption predicate (GE25 Phase 1), called by
/// `FunctionEmitter::wrap_plan`, `self_tail::plan_for_kg`, and quadratic-copy analysis (GE31).
#[derive(Clone, Copy)]
pub(crate) struct WrapAdoption<'a> {
    /// Whether the function body contains a guaranteed mutual `musttail` call (PM09).
    pub(crate) has_guaranteed_tail: bool,
    /// `!io_direct::watches(module)`: true when no value in the program can observe drop order or
    /// `Arc`/`Rc` reference counts (PS02 D10).
    pub(crate) consuming_calls: bool,
    /// Whether integer `+` and `*` must report per-operation overflow (A23).
    pub(crate) overflow_counted: bool,
    /// Whether WebAssembly limited-heap mode disables Phase 2 heap-spilling deferred loops (PS25 D1).
    pub(crate) wasm_limited_heap: bool,
    /// Function IDs marked `@no_alloc` or directly reachable from one (PS25 D3).
    pub(crate) no_alloc_functions: &'a BTreeSet<usize>,
    /// Whether to match unspecialized `GenericFunction` self-references (true for KG).
    pub(crate) allow_generic: bool,
    /// Optional traversal node budget (set by KG).
    pub(crate) node_budget: Option<usize>,
}

/// The operation that a function applies to the result of a self call which is the last thing it
/// evaluates (PS02, PS25). The emitter makes a jump of such a call too: every round sets its
/// operands aside, and the exits of the loop apply what the rounds have gathered to the value they
/// return.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Wrap {
    /// `x + f ..` or `f .. + x` of integers with `+`, `*`, `&`, `|` or `^`. The operators wrap, so
    /// they are associative and commutative and the rounds fold their operands in the order they run.
    Accumulate(BinaryOp),
    /// `Int.min x (f ..)` or `Int.min (f ..) x` of integers (PS25 Phase 1).
    IntMin,
    /// `Int.max x (f ..)` or `Int.max (f ..) x` of integers (PS25 Phase 1).
    IntMax,
    /// Order-preserving deferred operand buffer loop (PS25 Phase 2): float `+`/`*`/`-`/`/`,
    /// `@checked` integer `+`/`*`/`-`/`/`, or overflow-report integer `+`/`*`.
    /// `call_on_right` records whether the self-call is the right operand (`x op f(..)`);
    /// `site` carries `(span, left_end, right_start)` for `@checked` and overflow-reported ops.
    Defer {
        kind: DeferKind,
        op: BinaryOp,
        call_on_right: bool,
        site: Option<(Span, usize, usize)>,
    },
    /// `List.cons x (f ..)`: the rounds collect the heads.
    Cons,
    /// `Case (.., f .., ..)` of a recursive union: every round makes its node and leaves the field
    /// of the call open for the next one (tail recursion modulo constructor).
    Construct,
}

/// A wrapped self call (PS02, PS25) and the other operands of the expression that takes its result.
pub(crate) struct Wrapped<'a> {
    pub(crate) wrap: Wrap,
    /// The operands that the expression evaluates before the arguments of the call.
    pub(crate) before: &'a [TypedExpr],
    pub(crate) call: &'a TypedExpr,
    /// The operands that the expression evaluates after the call returns.
    pub(crate) after: &'a [TypedExpr],
}

impl<'a> Wrapped<'a> {
    /// Splits `expression` when it matches the specific `wrap` shape chosen for the function's
    /// plan; `is_call` tells the jumping self call.
    fn split_for(
        expression: &'a TypedExpr,
        wrap: Wrap,
        is_call: impl Fn(&TypedExpr) -> bool,
    ) -> Option<Self> {
        let split_pair =
            |left: &'a TypedExpr, right: &'a TypedExpr, call_on_right: Option<bool>| {
                let (left, right) = (std::slice::from_ref(left), std::slice::from_ref(right));
                if call_on_right != Some(false) && is_call(&right[0]) {
                    Some((left, &right[0], &[][..]))
                } else if call_on_right != Some(true) && is_call(&left[0]) {
                    Some((&[][..], &left[0], right))
                } else {
                    None
                }
            };
        match wrap {
            Wrap::Accumulate(expected) => {
                let TypedExprKind::Binary(operator, left, right) = &expression.kind else {
                    return None;
                };
                if *operator != expected {
                    return None;
                }
                let (before, call, after) = split_pair(left, right, None)?;
                Some(Self {
                    wrap,
                    before,
                    call,
                    after,
                })
            }
            Wrap::IntMin | Wrap::IntMax => {
                let TypedExprKind::Call(_, arguments) = &expression.kind else {
                    return None;
                };
                let [left, right] = arguments.as_slice() else {
                    return None;
                };
                let (before, call, after) = split_pair(left, right, None)?;
                Some(Self {
                    wrap,
                    before,
                    call,
                    after,
                })
            }
            Wrap::Defer {
                kind,
                op: expected,
                call_on_right,
                site,
            } => {
                if site.is_some_and(|(span, _, _)| span != expression.span) {
                    return None;
                }
                let binary = if kind == DeferKind::Checked {
                    let TypedExprKind::Checked(inner) = &expression.kind else {
                        return None;
                    };
                    inner.as_ref()
                } else {
                    expression
                };
                let TypedExprKind::Binary(operator, left, right) = &binary.kind else {
                    return None;
                };
                if *operator != expected {
                    return None;
                }
                let (before, call, after) = split_pair(left, right, Some(call_on_right))?;
                Some(Self {
                    wrap,
                    before,
                    call,
                    after,
                })
            }
            Wrap::Cons => {
                let TypedExprKind::Call(_, arguments) = &expression.kind else {
                    return None;
                };
                match arguments.as_slice() {
                    [_, call] if is_call(call) => Some(Self {
                        wrap,
                        before: &arguments[..1],
                        call,
                        after: &[],
                    }),
                    _ => None,
                }
            }
            Wrap::Construct => {
                let TypedExprKind::Construct {
                    payload: Some(payload),
                    ..
                } = &expression.kind
                else {
                    return None;
                };
                if is_call(payload) {
                    return Some(Self {
                        wrap,
                        before: &[],
                        call: payload,
                        after: &[],
                    });
                }
                let TypedExprKind::Tuple(fields) = &payload.kind else {
                    return None;
                };
                let hole = fields.iter().rposition(is_call)?;
                Some(Self {
                    wrap,
                    before: &fields[..hole],
                    call: &fields[hole],
                    after: &fields[hole + 1..],
                })
            }
        }
    }
}

/// Per-call summary for a tail-position saturated self-call.
#[derive(Clone, Debug)]
pub(crate) struct CallPlan {
    span: Span,
    passes: Vec<ParamPass>,
    forwarded: Vec<bool>,
    is_jump: bool,
    is_pipe: bool,
}

impl CallPlan {
    pub(crate) fn is_jump(&self) -> bool {
        self.is_jump
    }

    pub(crate) fn is_pipe(&self) -> bool {
        self.is_pipe
    }

    pub(crate) fn pass(&self, index: usize) -> ParamPass {
        self.passes[index]
    }

    pub(crate) fn forwards(&self, index: usize) -> bool {
        self.forwarded[index]
    }

    /// Whether a worker that borrows the parameters marked in `borrowed` from its caller can emit
    /// this call as a loop jump. A borrowed parameter whose type needs drop must be forwarded
    /// unchanged so drop responsibility does not shift between round 1 and round 2 (GA30, PR69 D2).
    pub(crate) fn worker_allows(
        &self,
        function: &CheckedFunction,
        types: &TypeContext<'_>,
        borrowed: &[bool],
    ) -> bool {
        self.is_jump
            && self.forwarded.iter().zip(borrowed).enumerate().all(
                |(index, (&forwarded, &is_borrowed))| {
                    !is_borrowed
                        || forwarded
                        || !function.signature.parameters[index].needs_drop(types)
                },
            )
    }
}

/// Self-tail-call plan for a single function body.
#[derive(Clone, Debug)]
pub(crate) struct Plan {
    calls: BTreeMap<usize, CallPlan>,
    params: Vec<ParamRole>,
    skipped: BTreeSet<usize>,
    /// `address(arg) -> param_index` for jumping self-tail arguments classified as
    /// `ParamPass::ArrayView` (PS03, GE25 Phase 2).
    array_view_args: BTreeMap<usize, usize>,
    jump_count: usize,
    has_non_jump_self: bool,
    wrap: Option<Wrap>,
    /// The arguments of the self calls that copy all but a fixed number of the elements of the
    /// owned array parameter that they pass on, where no rule passes the part as a view (GE20).
    copied_parts: Vec<Span>,
}

impl Plan {
    pub(crate) fn has_jumps(&self) -> bool {
        self.jump_count > 0
    }

    pub(crate) fn has_non_jump_self(&self) -> bool {
        self.has_non_jump_self
    }

    pub(crate) fn call(&self, expression: &TypedExpr) -> Option<&CallPlan> {
        self.calls.get(&address(expression))
    }

    pub(crate) fn is_jump(&self, expression: &TypedExpr) -> bool {
        self.call(expression).is_some_and(CallPlan::is_jump)
    }

    pub(crate) fn param_role(&self, index: usize) -> ParamRole {
        self.params[index]
    }

    /// The operation of the wrapped self calls that jump in this plan (`plan_wrapped`).
    pub(crate) fn wrap(&self) -> Option<Wrap> {
        self.wrap
    }

    /// The parts of `expression` if it applies the operation of this plan to a self call that jumps.
    pub(crate) fn wrapped<'a>(&self, expression: &'a TypedExpr) -> Option<Wrapped<'a>> {
        let wrap = self.wrap?;
        Wrapped::split_for(expression, wrap, |call| self.is_jump(call))
    }

    /// Whether a jumping self-tail call passes parameter `index` as `pass`.
    pub(crate) fn passes(&self, index: usize, pass: ParamPass) -> bool {
        self.calls
            .values()
            .any(|call| call.is_jump && call.passes[index] == pass)
    }

    /// Whether every jumping self-tail call in this plan forwards parameter `index` unchanged as
    /// `ParamPass::FunctionCarrier` (PS30).
    pub(crate) fn forwards_carrier_on_all_jumps(&self, index: usize) -> bool {
        self.has_jumps()
            && self
                .calls
                .values()
                .filter(|call| call.is_jump)
                .all(|call| call.passes[index] == ParamPass::FunctionCarrier)
    }

    pub(crate) fn has_jump_for(
        &self,
        function: &CheckedFunction,
        types: &TypeContext<'_>,
        borrowed: &[bool],
    ) -> bool {
        self.calls
            .values()
            .any(|call| call.worker_allows(function, types, borrowed))
    }

    pub(crate) fn is_jump_for(
        &self,
        expression: &TypedExpr,
        function: &CheckedFunction,
        types: &TypeContext<'_>,
        borrowed: &[bool],
    ) -> bool {
        self.call(expression)
            .is_some_and(|call| call.worker_allows(function, types, borrowed))
    }

    /// The arguments of the self calls that copy all but a fixed number of the elements of the
    /// owned array parameter that they pass on, where no rule passes the part as a view (GE20).
    pub(crate) fn copied_parts(&self) -> &[Span] {
        &self.copied_parts
    }

    /// Whether `expression` (an `address`) is the forwarded `FunctionCarrier` argument of a jumping
    /// self-tail call. The emitter passes the parameter on without evaluating it (GD90).
    pub(crate) fn skips_argument(&self, expression: usize) -> bool {
        self.skipped.contains(&expression)
    }

    /// Parameter index of `expression` (an `address`) when it is passed as a zero-copy
    /// `ParamPass::ArrayView` argument of a jumping self-tail call (PS03, GE25 Phase 2).
    pub(crate) fn array_view_param(&self, expression: usize) -> Option<usize> {
        self.array_view_args.get(&expression).copied()
    }

    /// Whether `span` lies within a jumping self-tail call that keeps `local_id` borrowed as a
    /// forwarded `FunctionCarrier` parameter during sibling argument evaluation (PR69 D1).
    /// Forwarded arguments themselves are excluded earlier by [`Self::skips_argument`] (GD90).
    pub(crate) fn borrows_forwarded_carrier(
        &self,
        function: &CheckedFunction,
        span: Span,
        local_id: usize,
    ) -> bool {
        self.calls.values().any(|call| {
            call.is_jump
                && call.span.source == span.source
                && call.span.start <= span.start
                && span.end <= call.span.end
                && function
                    .parameters
                    .iter()
                    .enumerate()
                    .any(|(index, param)| {
                        param.id == local_id && call.passes[index] == ParamPass::FunctionCarrier
                    })
        })
    }

    /// Whether any tail position within `expression` (including `&&` / `||` right-hand sides)
    /// jumps back to `%loop` in the unspecialized plan.
    pub(crate) fn has_jump_in(&self, expression: &TypedExpr) -> bool {
        self.walk_tail_jump(expression, |call| call.is_jump)
    }

    /// Whether any tail position within `expression` (including `&&` / `||` right-hand sides)
    /// jumps back to `%loop` for a worker borrowing `borrowed`.
    pub(crate) fn has_jump_in_for(
        &self,
        expression: &TypedExpr,
        function: &CheckedFunction,
        types: &TypeContext<'_>,
        borrowed: &[bool],
    ) -> bool {
        self.walk_tail_jump(expression, |call| {
            call.worker_allows(function, types, borrowed)
        })
    }

    /// Whether any jumping self-tail call in this plan is a multi-argument pipe call (`lhs |> f a`).
    pub(crate) fn has_multi_arg_pipe_jump(&self) -> bool {
        self.params.len() > 1 && self.calls.values().any(|call| call.is_jump && call.is_pipe)
    }

    fn walk_tail_jump(&self, expression: &TypedExpr, pred: impl Fn(&CallPlan) -> bool) -> bool {
        let mut stack = vec![expression];
        while let Some(expr) = stack.pop() {
            if self.call(expr).is_some_and(&pred) {
                return true;
            }
            match &expr.kind {
                TypedExprKind::Block { result, .. } => stack.push(result),
                TypedExprKind::If {
                    then_branch,
                    else_branch,
                    ..
                } => {
                    stack.push(then_branch);
                    stack.push(else_branch);
                }
                TypedExprKind::Match(m) => {
                    stack.extend(m.arms.iter().map(|arm| &arm.body));
                }
                TypedExprKind::Binary(BinaryOp::And | BinaryOp::Or, _, right) => {
                    stack.push(right);
                }
                _ => {}
            }
        }
        false
    }
}

/// Builds the self-tail-call plan for `function` (identified by `function_id`) in code
/// generation and range analysis. Returns `None` when the function has no jumping self-tail call.
pub(crate) fn plan(
    function_id: usize,
    function: &CheckedFunction,
    types: &TypeContext<'_>,
) -> Option<Plan> {
    let plan = build_plan(function_id, function, types, false, None, None);
    plan.has_jumps().then_some(plan)
}

/// Function IDs in `module` that are marked `@no_alloc` or directly reachable from a `@no_alloc`
/// function (PS25). Phase 2 heap-spilling deferred loops are skipped for these functions so
/// `@no_alloc` callers and callees perform zero heap allocations.
pub(crate) fn no_alloc_functions(module: &CheckedModule) -> BTreeSet<usize> {
    let mut no_alloc = BTreeSet::new();
    let mut queue = Vec::new();
    for (id, function) in module.functions.iter().enumerate() {
        if function
            .origin
            .asserts
            .contains(crate::syntax::EffectKind::NoAlloc)
        {
            no_alloc.insert(id);
            queue.push(id);
        }
    }
    if queue.is_empty() {
        return no_alloc;
    }
    while let Some(id) = queue.pop() {
        let mut stack = vec![&module.functions[id].body];
        while let Some(expression) = stack.pop() {
            match &expression.kind {
                TypedExprKind::Function(FunctionRef::User(callee))
                | TypedExprKind::GenericFunction(callee, _)
                | TypedExprKind::Closure(callee, _)
                    if no_alloc.insert(*callee) =>
                {
                    queue.push(*callee);
                }
                _ => {}
            }
            stack.extend(expression.children());
        }
    }
    no_alloc
}

/// Single source of truth for adopting a wrapped self-call loop plan (PS02, PS30, PS25, GE25).
/// Called by `FunctionEmitter::wrap_plan`, `self_tail::plan_for_kg`, and quadratic-copy analysis
/// (`GE31`). Returns `Some(plan)` iff `function` is eligible to lower its wrapped self-calls into
/// a loop under `adoption`.
pub(crate) fn adopt_wrapped_plan(
    function_id: usize,
    function: &CheckedFunction,
    module: &CheckedModule,
    mutated: &BTreeSet<usize>,
    adoption: WrapAdoption<'_>,
) -> Option<Plan> {
    if adoption.has_guaranteed_tail || crate::ranges::body_has_early_return(&function.body) {
        return None;
    }
    let allow_defer =
        !adoption.wasm_limited_heap && !adoption.no_alloc_functions.contains(&function_id);
    let wraps = Wraps {
        module,
        mutated,
        options: WrapOptions {
            overflow_counted: adoption.overflow_counted,
            allow_defer,
        },
        allow_generic: adoption.allow_generic,
    };
    let types = module.types();
    let plan = build_plan(
        function_id,
        function,
        &types,
        adoption.allow_generic,
        adoption.node_budget,
        Some(&wraps),
    );
    plan.wrap?;
    crate::llvm::io_direct::may_jump_wrapped_plan(function, &types, adoption.consuming_calls, &plan)
        .then_some(plan)
}

/// The plan of `plan` in which the self calls whose result one operation takes (`Wrap`) jump as
/// well (PS02, PS25), or `None` if no such call can jump. `mutated` holds the locals of `function`
/// whose value changes (`call_specialization::mutated_locals`).
pub(crate) fn plan_wrapped(
    function_id: usize,
    function: &CheckedFunction,
    module: &CheckedModule,
    mutated: &BTreeSet<usize>,
    options: WrapOptions,
) -> Option<Plan> {
    let wraps = Wraps {
        module,
        mutated,
        options,
        allow_generic: false,
    };
    let plan = build_plan(
        function_id,
        function,
        &module.types(),
        false,
        None,
        Some(&wraps),
    );
    plan.wrap.is_some().then_some(plan)
}

/// The effective self-tail-call plan for `function` under `adoption` (GE31): the adopted wrapped
/// plan when [`adopt_wrapped_plan`] accepts it, otherwise the plain self-tail plan (even when it
/// has zero jumps, so [`Plan::copied_parts`] still reports non-tail and unadopted wrapped
/// self-calls that copy all but a fixed number of elements of an owned array parameter).
pub(crate) fn effective_plan(
    function_id: usize,
    function: &CheckedFunction,
    module: &CheckedModule,
    mutated: &BTreeSet<usize>,
    adoption: WrapAdoption<'_>,
) -> Plan {
    adopt_wrapped_plan(function_id, function, module, mutated, adoption)
        .unwrap_or_else(|| build_plan(function_id, function, &module.types(), false, None, None))
}

/// Builds the self-tail-call plan for the knowledge graph, matching unspecialized
/// `GenericFunction` self-references, honoring `node_budget`, and consulting the single shared
/// wrapped-plan adoption predicate [`adopt_wrapped_plan`] under build-option-independent default
/// native flags (`overflow_counted: false, wasm_limited_heap: false`) (GE25 Phase 1).
pub(crate) fn plan_for_kg(
    function_id: usize,
    function: &CheckedFunction,
    module: &CheckedModule,
    consuming_calls: bool,
    no_alloc_functions: &BTreeSet<usize>,
    node_budget: usize,
) -> Plan {
    let mutated = crate::llvm::call_specialization::mutated_locals(function);
    if let Some(wrapped) = adopt_wrapped_plan(
        function_id,
        function,
        module,
        &mutated,
        WrapAdoption {
            has_guaranteed_tail: false,
            consuming_calls,
            overflow_counted: false,
            wasm_limited_heap: false,
            no_alloc_functions,
            allow_generic: true,
            node_budget: Some(node_budget),
        },
    ) {
        return wrapped;
    }
    build_plan(
        function_id,
        function,
        &module.types(),
        true,
        Some(node_budget),
        None,
    )
}

/// What tells the wrapped self calls of a function (PS02, PS25).
struct Wraps<'a> {
    module: &'a CheckedModule,
    mutated: &'a BTreeSet<usize>,
    options: WrapOptions,
    allow_generic: bool,
}

fn called_builtin_of(
    callee: &TypedExpr,
    module: &CheckedModule,
    allow_generic: bool,
) -> Option<Builtin> {
    match &callee.kind {
        TypedExprKind::Function(FunctionRef::User(id)) => {
            builtin_wrapper(&module.functions[*id]).map(|instance| instance.builtin)
        }
        TypedExprKind::GenericFunction(id, _) if allow_generic => {
            builtin_wrapper(&module.functions[*id]).map(|instance| instance.builtin)
        }
        TypedExprKind::Function(FunctionRef::Builtin(instance)) => Some(instance.builtin),
        _ => None,
    }
}

impl Wraps<'_> {
    /// The parts of `expression`, a tail position of `function`, if a loop can apply its operation
    /// to the result of the self call in it (PS02, PS25):
    /// - wrapping integer `+`, `*`, `&`, `|`, `^` and `Int.min`/`Int.max` accumulate in a zero-alloc
    ///   slot (under `overflow_counted`, integer `+` and `*` use an order-preserving deferred loop
    ///   when `allow_defer` is set, and stay calls otherwise);
    /// - when `allow_defer` is set, binary float (`f16`/`f32`/`f64`) `+`, `*`, `-`, `/` and
    ///   `@checked` integer `+`, `*`, `-` record operands and replay in reverse order;
    /// - `List.cons` and the constructor of a recursive union store their operands;
    /// - an operand evaluated after the call must be a literal or an unchanged local.
    fn site<'e>(
        &self,
        expression: &'e TypedExpr,
        function_id: usize,
        function: &CheckedFunction,
    ) -> Option<Wrapped<'e>> {
        let is_call = |call: &TypedExpr| {
            matches!(
                &call.kind,
                TypedExprKind::Call(callee, arguments)
                    if is_self_callee(callee, function_id, self.allow_generic)
                        && arguments.len() == function.parameters.len()
            )
        };
        let split_pair = |left: &'e TypedExpr, right: &'e TypedExpr| {
            let (left, right) = (std::slice::from_ref(left), std::slice::from_ref(right));
            if is_call(&right[0]) {
                Some((left, &right[0], &[][..], true))
            } else if is_call(&left[0]) {
                Some((&[][..], &left[0], right, false))
            } else {
                None
            }
        };
        let wrapped = match &expression.kind {
            TypedExprKind::Binary(operator, left, right) => {
                let (before, call, after, call_on_right) = split_pair(left, right)?;
                let wrap = if expression.ty.is_integer() {
                    match operator {
                        BinaryOp::Add | BinaryOp::Multiply if self.options.overflow_counted => {
                            if !self.options.allow_defer {
                                return None;
                            }
                            Wrap::Defer {
                                kind: DeferKind::Reported,
                                op: *operator,
                                call_on_right,
                                site: Some((expression.span, left.span.end, right.span.start)),
                            }
                        }
                        BinaryOp::Add
                        | BinaryOp::Multiply
                        | BinaryOp::BitAnd
                        | BinaryOp::BitOr
                        | BinaryOp::BitXor => Wrap::Accumulate(*operator),
                        _ => return None,
                    }
                } else if self.options.allow_defer
                    && matches!(expression.ty, Type::Binary(16 | 32 | 64))
                    && matches!(
                        operator,
                        BinaryOp::Add | BinaryOp::Multiply | BinaryOp::Subtract | BinaryOp::Divide
                    )
                {
                    Wrap::Defer {
                        kind: DeferKind::Float,
                        op: *operator,
                        call_on_right,
                        site: None,
                    }
                } else {
                    return None;
                };
                Wrapped {
                    wrap,
                    before,
                    call,
                    after,
                }
            }
            TypedExprKind::Checked(inner) => {
                if !self.options.allow_defer || !expression.ty.is_integer() {
                    return None;
                }
                let TypedExprKind::Binary(
                    operator @ (BinaryOp::Add | BinaryOp::Multiply | BinaryOp::Subtract),
                    left,
                    right,
                ) = &inner.kind
                else {
                    return None;
                };
                let (before, call, after, call_on_right) = split_pair(left, right)?;
                Wrapped {
                    wrap: Wrap::Defer {
                        kind: DeferKind::Checked,
                        op: *operator,
                        call_on_right,
                        site: Some((expression.span, left.span.end, right.span.start)),
                    },
                    before,
                    call,
                    after,
                }
            }
            TypedExprKind::Call(callee, arguments) => {
                let builtin = called_builtin_of(callee, self.module, self.allow_generic)?;
                match builtin {
                    Builtin::ListCons => match arguments.as_slice() {
                        [_, call] if is_call(call) => Wrapped {
                            wrap: Wrap::Cons,
                            before: &arguments[..1],
                            call,
                            after: &[],
                        },
                        _ => return None,
                    },
                    Builtin::IntMin | Builtin::IntMax if expression.ty.is_integer() => {
                        let [left, right] = arguments.as_slice() else {
                            return None;
                        };
                        let (before, call, after, _) = split_pair(left, right)?;
                        Wrapped {
                            wrap: if builtin == Builtin::IntMin {
                                Wrap::IntMin
                            } else {
                                Wrap::IntMax
                            },
                            before,
                            call,
                            after,
                        }
                    }
                    _ => return None,
                }
            }
            TypedExprKind::Construct { .. } if self.module.types().recursive(&expression.ty) => {
                Wrapped::split_for(expression, Wrap::Construct, is_call)?
            }
            _ => return None,
        };
        let fixed = |operand: &TypedExpr| match operand.kind {
            TypedExprKind::Int(_)
            | TypedExprKind::Float(_)
            | TypedExprKind::Bool(_)
            | TypedExprKind::Unit => true,
            TypedExprKind::Local(id) => !self.mutated.contains(&id),
            _ => false,
        };
        wrapped.after.iter().all(fixed).then_some(wrapped)
    }
}

/// What the match subjects and the immutable pattern bindings on the way to a call name, by local.
/// A local that several alternatives bind names nothing here. The boolean marks bindings emitted
/// strictly as in-place views (`arm.views(local, types)` or a `ref` match subject) so shared
/// sub-borrow forwarding never aliases a frame-local copy.
#[derive(Default)]
struct Aliases<'a>(BTreeMap<usize, Option<(&'a TypedExpr, bool)>>);

impl<'a> Aliases<'a> {
    fn bind(&mut self, local: &Local, value: &'a TypedExpr, is_view: bool) {
        let named = (!local.mutable).then_some((value, is_view));
        self.0
            .entry(local.id)
            .and_modify(|seen| *seen = None)
            .or_insert(named);
    }

    fn bind_match(&mut self, matched: &'a TypedMatch, types: &TypeContext<'_>) {
        let subject_is_view = matches!(matched.value.ty, Type::Reference(_, false));
        self.bind(&matched.local, &matched.value, subject_is_view);
        for arm in &matched.arms {
            let single_alt = arm.alternatives.len() == 1;
            for alternative in &arm.alternatives {
                for (local, value) in &alternative.bindings {
                    let is_view = single_alt && arm.views(local, types);
                    self.bind(local, value, is_view);
                }
            }
        }
    }

    fn get(&self, id: usize) -> Option<&'a TypedExpr> {
        self.0.get(&id).copied().flatten().map(|(expr, _)| expr)
    }

    fn get_view(&self, id: usize) -> Option<&'a TypedExpr> {
        self.0
            .get(&id)
            .copied()
            .flatten()
            .and_then(|(expr, is_view)| is_view.then_some(expr))
    }
}

fn is_self_callee(callee: &TypedExpr, function_id: usize, allow_generic: bool) -> bool {
    match &callee.kind {
        TypedExprKind::Function(FunctionRef::User(id)) => *id == function_id,
        TypedExprKind::GenericFunction(id, _) if allow_generic => *id == function_id,
        _ => false,
    }
}

/// Extracts `(arguments_in_param_order, is_pipe)` when `expression` is a direct or piped call
/// targeting `function_id` (PS21 / FP-E07: supports multi-argument pipes `lhs |> f a b`).
pub(crate) fn self_call_args(
    expression: &TypedExpr,
    function_id: usize,
) -> Option<(Vec<&TypedExpr>, bool)> {
    extract_self_call_args(expression, function_id, false)
}

/// Extracts `(arguments_in_param_order, is_pipe)` for a direct or piped call expression.
pub(crate) fn call_arguments(expression: &TypedExpr) -> Option<(Vec<&TypedExpr>, bool)> {
    split_call_args(expression).map(|(_, args, is_pipe)| (args, is_pipe))
}

/// Extracts `(callee_id, arguments)` when `expression` is a saturated direct or piped call to a
/// known user function `callee_id` (GE25 Phase 2).
pub(crate) fn saturated_user_call<'a>(
    expression: &'a TypedExpr,
    module: &CheckedModule,
) -> Option<(usize, Vec<&'a TypedExpr>)> {
    let (callee, args, _) = split_call_args(expression)?;
    let TypedExprKind::Function(FunctionRef::User(id)) = callee.kind else {
        return None;
    };
    (args.len() == module.functions[id].parameters.len()).then_some((id, args))
}

fn split_call_args(expression: &TypedExpr) -> Option<(&TypedExpr, Vec<&TypedExpr>, bool)> {
    match &expression.kind {
        TypedExprKind::Call(callee, arguments) => Some((callee, arguments.iter().collect(), false)),
        TypedExprKind::Binary(BinaryOp::Pipe, lhs, rhs) => {
            let mut groups: Vec<&[TypedExpr]> = Vec::new();
            let mut current = rhs.as_ref();
            while let TypedExprKind::Call(callee, arguments) = &current.kind {
                groups.push(arguments.as_slice());
                current = callee;
            }
            let mut args = Vec::new();
            for group in groups.into_iter().rev() {
                args.extend(group.iter());
            }
            args.push(lhs.as_ref());
            Some((current, args, true))
        }
        _ => None,
    }
}

fn extract_self_call_args(
    expression: &TypedExpr,
    function_id: usize,
    allow_generic: bool,
) -> Option<(Vec<&TypedExpr>, bool)> {
    let (callee, args, is_pipe) = split_call_args(expression)?;
    is_self_callee(callee, function_id, allow_generic).then_some((args, is_pipe))
}

fn build_plan(
    function_id: usize,
    function: &CheckedFunction,
    types: &TypeContext<'_>,
    allow_generic: bool,
    node_budget: Option<usize>,
    wraps: Option<&Wraps<'_>>,
) -> Plan {
    let mut calls = BTreeMap::new();
    let mut params = vec![ParamRole::Invariant; function.parameters.len()];
    let mut skipped = BTreeSet::new();
    let mut array_view_args = BTreeMap::new();
    let mut jump_count = 0usize;
    let mut has_non_jump_self = false;
    let mut visited = 0usize;
    let mut aliases = Aliases::default();
    let views = arrays_read_in_place(function, types);
    let mut wrap = None;
    let mut wrapped_calls = Vec::new();
    let mut copied_parts = Vec::new();
    let mut stack = vec![(&function.body, true)];
    while let Some((expression, tail)) = stack.pop() {
        visited += 1;
        if node_budget.is_some_and(|limit| visited > limit) {
            has_non_jump_self = true;
            break;
        }
        if tail
            && let Some(wrapped) =
                wraps.and_then(|wraps| wraps.site(expression, function_id, function))
            && wrap.is_none_or(|first| first == wrapped.wrap)
        {
            // PS02: the call is classified like one in tail position. One loop applies one
            // operation, so a site of another one than the first stays an ordinary expression.
            wrap = Some(wrapped.wrap);
            wrapped_calls.push(address(wrapped.call));
            let operands = wrapped.before.iter().chain(wrapped.after);
            stack.extend(operands.map(|operand| (operand, false)));
            stack.push((wrapped.call, true));
            continue;
        }
        if let Some((arguments, is_pipe)) =
            extract_self_call_args(expression, function_id, allow_generic)
        {
            let mut recorded = false;
            if tail && arguments.len() == function.parameters.len() {
                if let Some((passes, forwarded)) =
                    classify_arguments(function, &arguments, &aliases, &views, types)
                {
                    for (role, &fwd) in params.iter_mut().zip(&forwarded) {
                        if !fwd {
                            *role = ParamRole::Carried;
                        }
                    }
                    for (param_index, (&arg, &pass)) in arguments.iter().zip(&passes).enumerate() {
                        if pass == ParamPass::FunctionCarrier
                            && matches!(arg.kind, TypedExprKind::Local(_))
                        {
                            skipped.insert(address(arg));
                        } else if pass == ParamPass::ArrayView {
                            array_view_args.insert(address(arg), param_index);
                        }
                    }
                    jump_count += 1;
                    calls.insert(
                        address(expression),
                        CallPlan {
                            span: expression.span,
                            passes,
                            forwarded,
                            is_jump: true,
                            is_pipe,
                        },
                    );
                    recorded = true;
                }
            }
            if !recorded {
                has_non_jump_self = true;
            }
            copied_parts.extend(copies_of_parts(
                function,
                &arguments,
                calls.get(&address(expression)),
                &aliases,
            ));
            stack.extend(arguments.into_iter().map(|argument| (argument, false)));
            continue;
        }
        match &expression.kind {
            TypedExprKind::Block { bindings, result } => {
                stack.extend(bindings.iter().map(|(_, value)| (value, false)));
                stack.push((result, tail));
                continue;
            }
            TypedExprKind::Return(value) => {
                stack.push((value, false));
                continue;
            }
            TypedExprKind::Binary(BinaryOp::And | BinaryOp::Or, left, right) => {
                stack.push((left, false));
                stack.push((right, tail));
                continue;
            }
            TypedExprKind::If {
                condition,
                then_branch,
                else_branch,
            } => {
                stack.push((condition, false));
                stack.push((then_branch, tail));
                stack.push((else_branch, tail));
                continue;
            }
            TypedExprKind::Match(m) => {
                aliases.bind_match(m, types);
                stack.push((&m.value, false));
                for arm in &m.arms {
                    for alternative in &arm.alternatives {
                        stack.extend(
                            alternative
                                .steps
                                .iter()
                                .map(|step| (step.expression(), false)),
                        );
                        stack.extend(alternative.bindings.iter().map(|(_, value)| (value, false)));
                    }
                    stack.extend(arm.guard.iter().map(|guard| (guard, false)));
                    stack.push((&arm.body, tail));
                }
                continue;
            }
            _ => {}
        }
        if is_self_callee(expression, function_id, allow_generic)
            || matches!(&expression.kind, TypedExprKind::Closure(id, _) if *id == function_id)
        {
            has_non_jump_self = true;
        }
        stack.extend(
            expression
                .children()
                .into_iter()
                .map(|child| (child, false)),
        );
    }
    let wrap = wrap.filter(|_| wrapped_calls.iter().any(|call| calls.contains_key(call)));
    Plan {
        calls,
        params,
        skipped,
        array_view_args,
        jump_count,
        has_non_jump_self,
        wrap,
        copied_parts,
    }
}

/// The arguments of a self call of `function` that copy a part of the array of the parameter that
/// they pass on, which a fixed number of elements leaves ([`Part::FixedCount`]) and which `call`,
/// the plan of the call if it jumps, does not pass as a view.
fn copies_of_parts<'a>(
    function: &'a CheckedFunction,
    arguments: &'a [&'a TypedExpr],
    call: Option<&'a CallPlan>,
    aliases: &'a Aliases<'_>,
) -> Vec<Span> {
    if arguments.len() != function.parameters.len() {
        return Vec::new();
    }
    arguments
        .iter()
        .zip(&function.parameters)
        .enumerate()
        .filter(|&(index, (argument, parameter))| {
            call.is_none_or(|call| call.passes[index] != ParamPass::ArrayView)
                && array_part(argument, parameter, aliases) == Some(Part::FixedCount)
        })
        .map(|(_, (argument, _))| argument.span)
        .collect()
}

/// Classifies a full tail call of `function` with `arguments`, returning `Some((passes, forwarded))`
/// when reusing the function's frame as a loop cannot let any borrow point into the reused frame:
/// - rule 1: parameters that carry no loans are always safe;
/// - rule 2: borrowed captures of a lifted `let rec` (`index < function.capture_count`) forwarded
///   unchanged point outside `function`'s frame (B09);
/// - rule 3: immutable shared-reference parameters (`!parameter.mutable` and `ref T` where `T`
///   either holds no loans/unknowns or is `is_frozen`) forwarded unchanged (directly or through
///   `&*` shared reborrows of the same type) keep the caller's borrow unchanged (PR35).
fn classify_arguments(
    function: &CheckedFunction,
    arguments: &[&TypedExpr],
    aliases: &Aliases<'_>,
    views: &BTreeSet<usize>,
    types: &TypeContext<'_>,
) -> Option<(Vec<ParamPass>, Vec<bool>)> {
    if arguments.len() != function.parameters.len() {
        return None;
    }
    let mut passes = Vec::with_capacity(arguments.len());
    let mut forwarded = Vec::with_capacity(arguments.len());
    for (index, (ty, parameter)) in function
        .signature
        .parameters
        .iter()
        .zip(&function.parameters)
        .enumerate()
    {
        let argument = arguments[index];
        let same_local = !parameter.mutable
            && matches!(argument.kind, TypedExprKind::Local(id) if id == parameter.id);
        if !ty.carries_loans(types) {
            // Rule 8 (PS03): a copy of a part of the array that this parameter only lends to reads.
            let view = views.contains(&index) && array_part(argument, parameter, aliases).is_some();
            passes.push(if view {
                ParamPass::ArrayView
            } else {
                ParamPass::Evaluated
            });
            forwarded.push(same_local);
            continue;
        }
        if index < function.capture_count {
            if matches!(argument.kind, TypedExprKind::Local(id) if id == parameter.id) {
                passes.push(ParamPass::SharedBorrow);
                forwarded.push(true);
                continue;
            }
            return None;
        }
        if forwards_shared_borrow(ty, argument, parameter, types) {
            passes.push(ParamPass::SharedBorrow);
            forwarded.push(true);
            continue;
        }
        if forwards_function_carrier(ty, argument, parameter, types) {
            passes.push(ParamPass::FunctionCarrier);
            forwarded.push(true);
            continue;
        }
        if forwards_exclusive_borrow(ty, argument, parameter, types) {
            passes.push(ParamPass::ExclusiveBorrow);
            forwarded.push(true);
            continue;
        }
        if !parameter.mutable && is_resliced_shared_view(ty, argument, function, aliases, types) {
            // Rule 6 (PR69 Phase 5, D8): evaluate the slice expression (keeping its bounds check)
            // and treat the parameter as carried so phi/TBAA never assume entry provenance.
            passes.push(ParamPass::Evaluated);
            forwarded.push(false);
            continue;
        }
        if !parameter.mutable && is_list_suffix_view(ty, argument, function, aliases, types) {
            // Rule 7 (PS02): the suffix lies in the chunks that the caller lent, so the reused
            // frame holds only its descriptor; the parameter is carried like a resliced view.
            passes.push(ParamPass::ListView);
            forwarded.push(false);
            continue;
        }
        if !parameter.mutable && is_projected_shared_borrow(ty, argument, function, aliases, types)
        {
            // Rule 9 (PS21 / FP-E02 / FP-E08): a shared borrow of a field, union payload, or
            // element projected from an immutable rule-3 parameter points into caller-owned
            // storage (e.g. a recursive union node on the heap), never into this frame.
            passes.push(ParamPass::Evaluated);
            forwarded.push(false);
            continue;
        }
        return None;
    }
    Some((passes, forwarded))
}

/// Whether `argument` is a shared borrow of a sub-object (field, recursive-union payload, or
/// element) projected strictly through in-place views from an immutable rule-3 parameter of
/// `function` (PS21 / FP-E02 / FP-E08). Because every step stays inside storage owned by the
/// caller, the resulting pointer remains valid across loop iterations after this frame is reused.
fn is_projected_shared_borrow(
    ty: &Type,
    argument: &TypedExpr,
    function: &CheckedFunction,
    aliases: &Aliases<'_>,
    types: &TypeContext<'_>,
) -> bool {
    if argument.ty != *ty || !is_rule3_type(ty, types) {
        return false;
    }
    let mut saw_borrow = false;
    let mut saw_projection = false;
    let mut current = argument;
    loop {
        match &current.kind {
            TypedExprKind::Borrow(inner, false) => {
                saw_borrow = true;
                current = inner;
            }
            TypedExprKind::BorrowOperand(inner)
                if matches!(current.ty, Type::Reference(_, false)) =>
            {
                saw_borrow = true;
                current = inner;
            }
            TypedExprKind::Field(inner, _)
            | TypedExprKind::UnionPayload { value: inner, .. }
            | TypedExprKind::Index(inner, _) => {
                saw_projection = true;
                current = inner;
            }
            TypedExprKind::Dereference(base) | TypedExprKind::ReferenceOperand(base) => {
                if !is_rule3_type(&base.ty, types) {
                    return false;
                }
                current = base;
            }
            TypedExprKind::Local(id) => {
                if let Some(named) = aliases.get_view(*id) {
                    current = named;
                    continue;
                }
                return saw_borrow
                    && saw_projection
                    && function.parameters.iter().any(|param| {
                        param.id == *id && !param.mutable && is_rule3_type(&param.ty, types)
                    });
            }
            _ => return false,
        }
    }
}

/// Whether `ty` is an immutable shared reference eligible for PR35 rule 3 forwarding.
pub(crate) fn is_rule3_type(ty: &Type, types: &TypeContext<'_>) -> bool {
    matches!(
        ty,
        Type::Reference(target, false)
            if (!target.carries_loans(types) && !target.contains_unknown())
                || target.is_frozen(types)
    )
}

/// Whether `argument` forwards the immutable `ref mut T` parameter `parameter` unchanged, where
/// `T` carries no loans or unknowns (PR69 Phase 5, rule 5, D8).
fn forwards_exclusive_borrow(
    ty: &Type,
    argument: &TypedExpr,
    parameter: &Local,
    types: &TypeContext<'_>,
) -> bool {
    if parameter.mutable
        || argument.ty != parameter.ty
        || !matches!(
            ty,
            Type::Reference(target, true)
                if !target.carries_loans(types) && !target.contains_unknown()
        )
    {
        return false;
    }
    let mut current = argument;
    while let TypedExprKind::Borrow(inner, true) = &current.kind {
        let (TypedExprKind::Dereference(base) | TypedExprKind::ReferenceOperand(base)) =
            &inner.kind
        else {
            return false;
        };
        if base.ty != parameter.ty {
            return false;
        }
        current = base;
    }
    matches!(current.kind, TypedExprKind::Local(id) if id == parameter.id)
}

/// Whether `argument` is a resliced shared view (`ref q[a..b]`, including `..<`, `<..`, `..`)
/// rooted in an immutable rule-3 parameter `q` of `function` (PR69 Phase 5, rule 6, D8). The
/// `rest` of an array pattern on `q` is such a view (PS03): `aliases` resolves it to its slice.
fn is_resliced_shared_view(
    ty: &Type,
    argument: &TypedExpr,
    function: &CheckedFunction,
    aliases: &Aliases<'_>,
    types: &TypeContext<'_>,
) -> bool {
    if argument.ty != *ty || !is_rule3_type(ty, types) {
        return false;
    }
    let mut saw_slice = false;
    let mut current = argument;
    loop {
        match &current.kind {
            TypedExprKind::Slice { value, .. } => {
                saw_slice = true;
                current = value;
            }
            TypedExprKind::Borrow(inner, false) => {
                let (TypedExprKind::Dereference(base) | TypedExprKind::ReferenceOperand(base)) =
                    &inner.kind
                else {
                    return false;
                };
                current = base;
            }
            TypedExprKind::Dereference(base) | TypedExprKind::ReferenceOperand(base) => {
                if !is_rule3_type(&base.ty, types) {
                    return false;
                }
                current = base;
            }
            TypedExprKind::Local(id) => {
                if let Some(named) = aliases.get(*id) {
                    current = named;
                    continue;
                }
                return saw_slice
                    && function.parameters.iter().any(|param| {
                        param.id == *id && !param.mutable && is_rule3_type(&param.ty, types)
                    });
            }
            _ => return false,
        }
    }
}

/// The indices of the immutable owned `[T]` parameters of `function`, `T` without a drop, that the
/// body only reads in place (PS03).
fn arrays_read_in_place(function: &CheckedFunction, types: &TypeContext<'_>) -> BTreeSet<usize> {
    function
        .parameters
        .iter()
        .enumerate()
        .skip(function.capture_count)
        .filter(|(_, parameter)| {
            !parameter.mutable
                && matches!(&parameter.ty, Type::Array(element) if !element.needs_drop(types))
                && reads_in_place(&function.body, parameter.id)
        })
        .map(|(index, _)| index)
        .collect()
}

/// Whether `body` only reads the array of the local `parameter` in place: every mention of the
/// local, or of the subject local of a `match` on it, is the array of an index, of a length or of
/// a slice, or the subject of a `match`. Nothing then moves, lends or captures the array, so a
/// part of it stays readable until the function drops the parameter.
fn reads_in_place(body: &TypedExpr, parameter: usize) -> bool {
    fn is_named(expression: &TypedExpr, locals: &BTreeSet<usize>) -> bool {
        matches!(expression.kind, TypedExprKind::Local(id) if locals.contains(&id))
    }
    let mut locals = BTreeSet::from([parameter]);
    // With each expression, whether a lambda holds it: a lambda captures what it reads.
    let mut stack = vec![(body, false)];
    while let Some((expression, captured)) = stack.pop() {
        match &expression.kind {
            TypedExprKind::Local(id) if locals.contains(id) => return false,
            TypedExprKind::Index(array, index) if !captured && is_named(array, &locals) => {
                stack.push((index, captured));
            }
            TypedExprKind::Length(array) if !captured && is_named(array, &locals) => {}
            TypedExprKind::Slice { value, start, end } if !captured && is_named(value, &locals) => {
                let bounds = start.iter().chain(end);
                stack.extend(bounds.map(|bound| (bound.as_ref(), captured)));
            }
            TypedExprKind::Match(m) => {
                if !captured && is_named(&m.value, &locals) {
                    locals.insert(m.local.id);
                } else {
                    stack.push((&m.value, captured));
                }
                for arm in &m.arms {
                    for alternative in &arm.alternatives {
                        let steps = alternative.steps.iter().map(PatternStep::expression);
                        let bindings = alternative.bindings.iter().map(|(_, value)| value);
                        stack.extend(steps.chain(bindings).map(|value| (value, captured)));
                    }
                    stack.extend(arm.guard.iter().map(|guard| (guard, captured)));
                    stack.push((&arm.body, captured));
                }
            }
            TypedExprKind::Lambda(_) => {
                stack.extend(expression.children().into_iter().map(|child| (child, true)));
            }
            _ => stack.extend(
                expression
                    .children()
                    .into_iter()
                    .map(|child| (child, captured)),
            ),
        }
    }
    true
}

/// What a part of an array leaves out of it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Part {
    /// A number of elements that the source fixes at each end: the `rest` of an array pattern,
    /// `xs[1..]`, `xs[..<xs.length - 1]`, `xs[..xs.length - 2]`, `xs[..<^0]`, `xs[1..^1]`.
    FixedCount,
    /// What a computed bound says: `xs[..<middle]`.
    Computed,
}

/// The part of the array of `parameter` that `argument` copies (PS03, rule 8), if it does: a
/// `deref`, written or implicit, of the `rest` of an array pattern or of a slice, which `aliases`
/// resolves to that parameter.
fn array_part(argument: &TypedExpr, parameter: &Local, aliases: &Aliases<'_>) -> Option<Part> {
    let (TypedExprKind::Dereference(view) | TypedExprKind::ReferenceOperand(view)) = &argument.kind
    else {
        return None;
    };
    if !view.ty.is_descriptor_ref() {
        return None;
    }
    let mut part = None;
    let mut current = view.as_ref();
    loop {
        match &current.kind {
            TypedExprKind::Slice { value, start, end } => {
                let fixed = start.as_deref().is_none_or(counts_from_start)
                    && end.as_deref().is_none_or(|end| counts_from_end(end, value));
                part = Some(if fixed && part != Some(Part::Computed) {
                    Part::FixedCount
                } else {
                    Part::Computed
                });
                current = value;
            }
            TypedExprKind::Borrow(inner, false)
            | TypedExprKind::Dereference(inner)
            | TypedExprKind::ReferenceOperand(inner) => current = inner,
            TypedExprKind::Local(id) => match aliases.get(*id) {
                Some(named) => current = named,
                None => return part.filter(|_| *id == parameter.id),
            },
            _ => return None,
        }
    }
}

/// Whether `expr` is an integer literal, possibly wrapped in `Cast` or `SaturatingIndex` by
/// `index_operand` / `bound_operand`.
fn is_int_literal(expr: &TypedExpr) -> bool {
    match &expr.kind {
        TypedExprKind::Int(_) => true,
        TypedExprKind::Cast(inner) | TypedExprKind::SaturatingIndex(inner) => is_int_literal(inner),
        _ => false,
    }
}

/// Whether the slice start bound drops a fixed number of elements from the front (`k..` or `k<..`,
/// where `k<..` lowers to `k + 1` via `wrapping_add_one`). A `FromEnd` start such as `^1..` keeps
/// only a fixed tail rather than all-but-k elements, so it is not `Part::FixedCount`.
fn counts_from_start(start: &TypedExpr) -> bool {
    if is_int_literal(start) {
        return true;
    }
    matches!(
        &start.kind,
        TypedExprKind::Binary(BinaryOp::Add, bound, one)
            if is_int_literal(bound) && matches!(one.kind, TypedExprKind::Int(1))
    )
}

/// Whether the slice end bound drops a fixed number of elements from the back: `^k` (`FromEnd` with
/// a literal offset), `xs.length`, `xs.length - k`, or their inclusive `..` form `(bound) + 1`
/// lowered by `wrapping_add_one` (GE31 Phase 2).
fn counts_from_end(end: &TypedExpr, array: &TypedExpr) -> bool {
    if let TypedExprKind::FromEnd { offset, .. } = &end.kind {
        return is_int_literal(offset);
    }
    let bound = match &end.kind {
        TypedExprKind::Binary(BinaryOp::Add, inner, one)
            if matches!(one.kind, TypedExprKind::Int(1)) =>
        {
            inner.as_ref()
        }
        _ => end,
    };
    let same_array = |of: &TypedExpr| {
        matches!(
            (&of.kind, &array.kind),
            (TypedExprKind::Local(length_of), TypedExprKind::Local(sliced))
                if length_of == sliced
        )
    };
    match &bound.kind {
        TypedExprKind::Length(of) => same_array(of),
        TypedExprKind::Binary(BinaryOp::Subtract, length, count) => {
            matches!(&length.kind, TypedExprKind::Length(of) if same_array(of))
                && is_int_literal(count)
        }
        _ => false,
    }
}

/// Whether `argument` is a shared borrow of a suffix (`ref rest` of a `_ :: rest` pattern, to any
/// depth) of the list behind an immutable rule-3 `ref [|T|]` parameter of `function` (PS02, rule 7).
/// `aliases` resolves the pattern bindings and match subjects between the borrow and the parameter.
fn is_list_suffix_view(
    ty: &Type,
    argument: &TypedExpr,
    function: &CheckedFunction,
    aliases: &Aliases<'_>,
    types: &TypeContext<'_>,
) -> bool {
    if argument.ty != *ty
        || !is_rule3_type(ty, types)
        || !matches!(ty, Type::Reference(target, false) if matches!(**target, Type::List(_)))
    {
        return false;
    }
    let mut saw_tail = false;
    let mut current = argument;
    loop {
        match &current.kind {
            TypedExprKind::Borrow(inner, false) => current = inner,
            TypedExprKind::ListTail(value, _) => {
                saw_tail = true;
                current = value;
            }
            TypedExprKind::Dereference(base) | TypedExprKind::ReferenceOperand(base) => {
                if !is_rule3_type(&base.ty, types) {
                    return false;
                }
                current = base;
            }
            TypedExprKind::Local(id) => {
                if let Some(named) = aliases.get(*id) {
                    current = named;
                    continue;
                }
                return saw_tail
                    && function.parameters.iter().any(|param| {
                        param.id == *id && !param.mutable && is_rule3_type(&param.ty, types)
                    });
            }
            _ => return false,
        }
    }
}

/// Whether `ty` is a function-value carrier whose values cannot store a borrow of the current
/// frame through calls made inside the body (PR69 Phase 4, D1).
fn is_function_carrier(ty: &Type, types: &TypeContext<'_>) -> bool {
    match ty {
        Type::Function(parameters, _) => parameters
            .types
            .iter()
            .all(|param| !param.carries_loans(types) && !param.contains_unknown()),
        Type::Reference(target, false) => is_function_carrier(target, types),
        Type::Tuple(elements) if !types.recursive(ty) => elements
            .iter()
            .all(|elem| !elem.carries_loans(types) || is_function_carrier(elem, types)),
        Type::FixedArray(element, _) if !types.recursive(ty) => {
            !element.carries_loans(types) || is_function_carrier(element, types)
        }
        Type::Record(id, args) if !types.recursive(ty) => {
            types.record_fields_all(*id, args, |field| {
                !field.carries_loans(types) || is_function_carrier(field, types)
            })
        }
        _ => false,
    }
}

/// Whether `argument` forwards the immutable function-value carrier parameter `parameter`
/// unchanged (PR69 Phase 4, D1). For shared references to carriers, also accepts `&*` reborrows.
fn forwards_function_carrier(
    ty: &Type,
    argument: &TypedExpr,
    parameter: &Local,
    types: &TypeContext<'_>,
) -> bool {
    if parameter.mutable || argument.ty != parameter.ty || !is_function_carrier(ty, types) {
        return false;
    }
    if matches!(ty, Type::Reference(_, false)) {
        let mut current = argument;
        while let TypedExprKind::Borrow(inner, false) = &current.kind {
            let (TypedExprKind::Dereference(base) | TypedExprKind::ReferenceOperand(base)) =
                &inner.kind
            else {
                return false;
            };
            if base.ty != parameter.ty {
                return false;
            }
            current = base;
        }
        return matches!(current.kind, TypedExprKind::Local(id) if id == parameter.id);
    }
    matches!(argument.kind, TypedExprKind::Local(id) if id == parameter.id)
}

/// Whether `argument` passes the immutable parameter `parameter` of the shared-reference type
/// `ty` on unchanged, directly or through `&*` reborrows of the same type, where no borrow of
/// this frame can have come into what it refers to (PR35).
pub(crate) fn forwards_shared_borrow(
    ty: &Type,
    argument: &TypedExpr,
    parameter: &Local,
    types: &TypeContext<'_>,
) -> bool {
    if parameter.mutable || argument.ty != parameter.ty || !is_rule3_type(ty, types) {
        return false;
    }
    let mut current = argument;
    while let TypedExprKind::Borrow(inner, false) = &current.kind {
        let (TypedExprKind::Dereference(base) | TypedExprKind::ReferenceOperand(base)) =
            &inner.kind
        else {
            return false;
        };
        if base.ty != parameter.ty {
            return false;
        }
        current = base;
    }
    matches!(current.kind, TypedExprKind::Local(id) if id == parameter.id)
}
